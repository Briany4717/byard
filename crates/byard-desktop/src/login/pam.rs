//! Asking PAM. Its library is opened the first time and stays open: the modules
//! it loads do not stand being unloaded.

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::path::Path;
use std::ptr;
use std::sync::OnceLock;

use libloading::{Library, Symbol};
use zeroize::Zeroizing;

use crate::ServiceError;

/// What a module says or asks.
#[repr(C)]
struct Message {
    style: c_int,
    text: *const c_char,
}

/// What it is answered, which it frees.
#[repr(C)]
struct Response {
    text: *mut c_char,
    code: c_int,
}

type Converse = extern "C" fn(
    count: c_int,
    messages: *const *const Message,
    responses: *mut *mut Response,
    talk: *mut c_void,
) -> c_int;

#[repr(C)]
struct Conversation {
    converse: Converse,
    talk: *mut c_void,
}

type Start = unsafe extern "C" fn(
    service: *const c_char,
    user: *const c_char,
    conversation: *const Conversation,
    handle: *mut *mut c_void,
) -> c_int;
type Do = unsafe extern "C" fn(handle: *mut c_void, flags: c_int) -> c_int;
type Explain = unsafe extern "C" fn(handle: *mut c_void, code: c_int) -> *const c_char;

// `security/_pam_types.h` of Linux-PAM.
const SUCCESS: c_int = 0;
const BUF_ERR: c_int = 5;
const AUTH_ERR: c_int = 7;
const MAXTRIES: c_int = 11;
const CONV_ERR: c_int = 19;
const PROMPT_ECHO_OFF: c_int = 1;
const PROMPT_ECHO_ON: c_int = 2;
const REFRESH_CRED: c_int = 0x10;

/// What the modules are answered with, and what they said.
struct Talk {
    password: Zeroizing<CString>,
    said: Vec<String>,
}

/// The rules for checking a password: a file for this, if the system was given
/// one, or the ones for logging in, which every system has.
fn rules() -> &'static CStr {
    if Path::new("/etc/pam.d/byard").exists() {
        c"byard"
    } else {
        c"login"
    }
}

fn library() -> Result<&'static Library, ServiceError> {
    static PAM: OnceLock<Option<Library>> = OnceLock::new();
    PAM.get_or_init(open)
        .as_ref()
        .ok_or_else(|| ServiceError::Unavailable {
            service: "PAM".into(),
        })
}

#[allow(unsafe_code)]
fn open() -> Option<Library> {
    // SAFETY: loading it runs the code its constructors have, and libpam has
    // none. The name is the one it has had since its first version.
    unsafe { Library::new("libpam.so.0") }.ok()
}

/// Whether `password` is the one of the person this program runs as.
pub(super) fn check(password: &str) -> Result<(), ServiceError> {
    let password = CString::new(password)
        // No password has a zero in it, so this one is wrong.
        .map_err(|_| wrong(&[]))?;
    ask(rules(), &person()?, password)
}

fn wrong(said: &[String]) -> ServiceError {
    ServiceError::denied(if said.is_empty() {
        String::from("the password is wrong")
    } else {
        said.join(" ")
    })
}

/// Asks the rules of `service` whether `password` is the one of `person`.
#[allow(unsafe_code)]
fn ask(service: &CStr, person: &CStr, password: CString) -> Result<(), ServiceError> {
    let pam = library()?;
    let missing = |e: libloading::Error| ServiceError::refused(e.to_string());
    // SAFETY: the types are the ones `security/pam_appl.h` declares these with.
    let (start, authenticate, set_credentials, end, explain) = unsafe {
        let start: Symbol<'_, Start> = pam.get(b"pam_start\0").map_err(missing)?;
        let authenticate: Symbol<'_, Do> = pam.get(b"pam_authenticate\0").map_err(missing)?;
        let set: Symbol<'_, Do> = pam.get(b"pam_setcred\0").map_err(missing)?;
        let end: Symbol<'_, Do> = pam.get(b"pam_end\0").map_err(missing)?;
        let explain: Symbol<'_, Explain> = pam.get(b"pam_strerror\0").map_err(missing)?;
        (start, authenticate, set, end, explain)
    };
    let mut talk = Talk {
        password: Zeroizing::new(password),
        said: Vec::new(),
    };
    let conversation = Conversation {
        converse,
        talk: (&raw mut talk).cast(),
    };
    let mut handle = ptr::null_mut();
    // SAFETY: the texts and the conversation outlive the handle, which ends
    // below, and nothing else touches `talk` while PAM may.
    let (code, why) = unsafe {
        let mut code = start(
            service.as_ptr(),
            person.as_ptr(),
            &raw const conversation,
            &raw mut handle,
        );
        if code == SUCCESS {
            code = authenticate(handle, 0);
        }
        if code == SUCCESS {
            // For what runs out while the screen is locked, as the tickets of
            // Kerberos do. Having none is no reason to keep a person out.
            set_credentials(handle, REFRESH_CRED);
        }
        let why = explain(handle, code);
        let why = (!why.is_null()).then(|| CStr::from_ptr(why).to_string_lossy().into_owned());
        if !handle.is_null() {
            end(handle, code);
        }
        (code, why)
    };
    match code {
        SUCCESS => Ok(()),
        AUTH_ERR | MAXTRIES => Err(wrong(&talk.said)),
        _ => Err(ServiceError::refused(why.unwrap_or_default())),
    }
}

/// Answers every question with the password, and keeps what is said.
#[allow(unsafe_code)]
extern "C" fn converse(
    count: c_int,
    messages: *const *const Message,
    responses: *mut *mut Response,
    talk: *mut c_void,
) -> c_int {
    let Ok(count) = usize::try_from(count) else {
        return CONV_ERR;
    };
    // SAFETY: `talk` is the one `ask` gave, which waits for this to return. PAM
    // gives `count` messages, and a place for as many responses, from `calloc`
    // because it frees them and each text.
    unsafe {
        let talk = &mut *talk.cast::<Talk>();
        let all = libc::calloc(count, size_of::<Response>()).cast::<Response>();
        if all.is_null() {
            return BUF_ERR;
        }
        for i in 0..count {
            let message = &**messages.add(i);
            if matches!(message.style, PROMPT_ECHO_OFF | PROMPT_ECHO_ON) {
                // One it has no room for is no answer, which is a wrong one.
                (*all.add(i)).text = libc::strdup(talk.password.as_ptr());
            } else if !message.text.is_null() {
                let said = CStr::from_ptr(message.text).to_string_lossy();
                talk.said.push(said.trim().into());
            }
        }
        *responses = all;
    }
    SUCCESS
}

/// The name of the person this program runs as.
#[allow(unsafe_code)]
fn person() -> Result<CString, ServiceError> {
    let mut room = vec![0; 1024];
    loop {
        // SAFETY: all zeros is an entry with no texts.
        let mut entry: libc::passwd = unsafe { std::mem::zeroed() };
        let mut found = ptr::null_mut();
        // SAFETY: the entry, the room with its length and the place for the
        // answer are all this function's.
        let code = unsafe {
            libc::getpwuid_r(
                libc::getuid(),
                &raw mut entry,
                room.as_mut_ptr(),
                room.len(),
                &raw mut found,
            )
        };
        if code == libc::ERANGE {
            room.resize(room.len() * 2, 0);
            continue;
        }
        if found.is_null() {
            return Err(ServiceError::refused("this user has no name"));
        }
        // SAFETY: it was found, so its name is a text in `room`.
        return Ok(unsafe { CStr::from_ptr(entry.pw_name) }.into());
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    /// Asks with the rules of `service`, for the person of this test.
    pub fn by(service: &CStr, password: &str) -> Result<(), ServiceError> {
        ask(service, &person()?, CString::new(password).unwrap())
    }
}
