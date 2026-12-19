//! A named pipe (RFC-0077 §1, §8): created with `FILE_FLAG_FIRST_PIPE_INSTANCE`,
//! so a process that made the name first makes the server refuse rather than
//! share it, `PIPE_REJECT_REMOTE_CLIENTS`, and a security descriptor whose
//! DACL grants access to the current user's SID only. A random suffix keeps
//! the name from being guessed ahead of time.

#![allow(unsafe_code)]

use std::hash::{BuildHasher, Hasher};
use std::io;
use std::path::Path;

use std::os::windows::io::AsRawHandle;

use tokio::net::windows::named_pipe::{
    ClientOptions, NamedPipeClient, NamedPipeServer, ServerOptions,
};
use windows::Win32::Foundation::{CloseHandle, HANDLE, HLOCAL, LocalFree};
use windows::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows::Win32::Security::{
    GetTokenInformation, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER,
    TokenUser,
};
use windows::Win32::System::Pipes::GetNamedPipeServerProcessId;
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::core::{HSTRING, PWSTR};

use super::{failed, sddl};

/// A connection the server accepted.
pub type ServerStream = NamedPipeServer;
/// A connection Glowjar opened.
pub type ClientStream = NamedPipeClient;

/// A security descriptor made from SDDL, freed when dropped, and the
/// attributes that point at it.
struct Security {
    descriptor: PSECURITY_DESCRIPTOR,
    attributes: Box<SECURITY_ATTRIBUTES>,
}

// The descriptor is read-only once made, and only the server's thread uses it.
unsafe impl Send for Security {}

impl Security {
    fn current_user_only() -> io::Result<Self> {
        let sid = current_user_sid()?;
        if !sddl::is_sid(&sid) {
            return Err(io::Error::other("the process token's SID did not read"));
        }
        let text = HSTRING::from(sddl::current_user_only(&sid));
        let mut descriptor = PSECURITY_DESCRIPTOR::default();
        // SAFETY: `text` is a valid wide string for the call, and
        // `descriptor` receives an allocation this struct frees with
        // `LocalFree` when dropped.
        unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                &text,
                SDDL_REVISION_1,
                &raw mut descriptor,
                None,
            )
        }
        .map_err(io::Error::other)?;
        let attributes = Box::new(SECURITY_ATTRIBUTES {
            nLength: u32::try_from(std::mem::size_of::<SECURITY_ATTRIBUTES>()).unwrap_or(0),
            lpSecurityDescriptor: descriptor.0,
            bInheritHandle: false.into(),
        });
        Ok(Self {
            descriptor,
            attributes,
        })
    }
}

impl Drop for Security {
    fn drop(&mut self) {
        // SAFETY: allocated by `ConvertStringSecurityDescriptorToSecurityDescriptorW`.
        unsafe {
            LocalFree(Some(HLOCAL(self.descriptor.0)));
        }
    }
}

/// Closes a handle when dropped.
struct Owned(HANDLE);

impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: the handle was opened by `OpenProcessToken` and is closed once.
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// The current user's SID in its string form, from the process token.
fn current_user_sid() -> io::Result<String> {
    let mut token = HANDLE::default();
    // SAFETY: `GetCurrentProcess` is a pseudo-handle; `token` receives a
    // handle closed by `Owned`.
    unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &raw mut token) }
        .map_err(io::Error::other)?;
    let token = Owned(token);
    let mut len = 0u32;
    // SAFETY: asks only for the size; the call fails with
    // ERROR_INSUFFICIENT_BUFFER and sets `len`.
    let _ = unsafe { GetTokenInformation(token.0, TokenUser, None, 0, &raw mut len) };
    if len == 0 {
        return Err(io::Error::other("the process token has no user"));
    }
    // `u64`s, so the buffer is aligned for the `TOKEN_USER` written into it.
    let words = (len as usize).div_ceil(std::mem::size_of::<u64>());
    let mut buf = vec![0u64; words];
    // SAFETY: `buf` holds at least `len` bytes.
    unsafe {
        GetTokenInformation(
            token.0,
            TokenUser,
            Some(buf.as_mut_ptr().cast()),
            len,
            &raw mut len,
        )
    }
    .map_err(io::Error::other)?;
    // SAFETY: the call filled `buf` with a `TOKEN_USER`, and `buf` is aligned
    // for it and outlives the borrow.
    let user = unsafe { &*buf.as_ptr().cast::<TOKEN_USER>() };
    let mut text = PWSTR::null();
    // SAFETY: the SID points into `buf`; `text` receives an allocation freed
    // below with `LocalFree`.
    unsafe { ConvertSidToStringSidW(user.User.Sid, &raw mut text) }.map_err(io::Error::other)?;
    // SAFETY: `text` is a null-terminated wide string from the call above.
    let sid = unsafe { text.to_string() };
    // SAFETY: allocated by `ConvertSidToStringSidW`, freed once.
    unsafe {
        LocalFree(Some(HLOCAL(text.0.cast())));
    }
    sid.map_err(io::Error::other)
}

/// A pipe instance waiting for its client, and what makes the next one.
pub struct Listener {
    next: NamedPipeServer,
    name: String,
    security: Security,
}

fn create(name: &str, first: bool, security: &mut Security) -> io::Result<NamedPipeServer> {
    let mut options = ServerOptions::new();
    options
        .first_pipe_instance(first)
        .reject_remote_clients(true)
        .access_inbound(true)
        .access_outbound(true);
    let attributes: *mut SECURITY_ATTRIBUTES = &raw mut *security.attributes;
    // SAFETY: `attributes` points at a `SECURITY_ATTRIBUTES` whose descriptor
    // lives as long as `security`, which outlives the call.
    unsafe { options.create_with_security_attributes_raw(name, attributes.cast()) }
}

/// A name no other process can know ahead of time: the pid and 64 bits from
/// the standard library's randomly keyed hasher.
fn pipe_name() -> String {
    let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
    hasher.write_u32(std::process::id());
    if let Ok(now) = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
        hasher.write_u128(now.as_nanos());
    }
    format!(
        r"\\.\pipe\byld-lsp-{}-{:016x}",
        std::process::id(),
        hasher.finish()
    )
}

/// Creates the pipe's first instance. Needs the runtime it will be polled on.
/// Returns the listener and its endpoint, the pipe's name.
///
/// # Errors
///
/// When the security descriptor cannot be made, or the name is taken.
pub fn bind(_dir: &Path, _stem: &str) -> io::Result<(Listener, String)> {
    let name = pipe_name();
    let mut security = Security::current_user_only()
        .map_err(|e| failed("make the pipe's security descriptor", &name, &e))?;
    let next =
        create(&name, true, &mut security).map_err(|e| failed("create the pipe", &name, &e))?;
    Ok((
        Listener {
            next,
            name: name.clone(),
            security,
        },
        name,
    ))
}

impl Listener {
    /// The next connection. The pipe's DACL and its refusal of remote
    /// clients keep everyone but this user out.
    ///
    /// # Errors
    ///
    /// The pipe's own error.
    pub async fn accept(&mut self) -> io::Result<ServerStream> {
        self.next.connect().await?;
        let next = create(&self.name, false, &mut self.security)?;
        Ok(std::mem::replace(&mut self.next, next))
    }
}

impl std::fmt::Debug for Listener {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Listener")
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

/// How long [`connect`] waits for a pipe instance while every instance is
/// busy: the server makes the next one as soon as a client takes one.
const PIPE_BUSY_WAIT: std::time::Duration = std::time::Duration::from_secs(2);

/// Opens the pipe `endpoint` and checks that process `pid` serves it, so a
/// process that took the name first is never spoken to.
///
/// # Errors
///
/// When the pipe cannot be opened, or another process serves it.
pub async fn connect(endpoint: &str, pid: u32) -> io::Result<ClientStream> {
    /// `ERROR_PIPE_BUSY`.
    const PIPE_BUSY: i32 = 231;
    let start = std::time::Instant::now();
    let client = loop {
        match ClientOptions::new().open(endpoint) {
            Err(e) if e.raw_os_error() == Some(PIPE_BUSY) && start.elapsed() < PIPE_BUSY_WAIT => {
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
            opened => break opened.map_err(|e| failed("connect", endpoint, &e))?,
        }
    };
    let mut server = 0u32;
    // SAFETY: the handle is the open pipe `client` owns, which outlives the
    // call, and `server` outlives it too.
    unsafe { GetNamedPipeServerProcessId(HANDLE(client.as_raw_handle()), &raw mut server) }
        .map_err(|e| failed("ask who serves the pipe", endpoint, &io::Error::other(e)))?;
    if server != pid {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("{endpoint} is served by process {server}, not by byld-lsp ({pid})"),
        ));
    }
    Ok(client)
}
