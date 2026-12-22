//! The language server Glowjar starts itself (RFC-0079 §6).
//!
//! The language features of the code view come from `byld-lsp`, over the
//! channel. When no editor runs one for the project, Glowjar starts one,
//! playing its editor over its standard streams: it says `initialize` and
//! `initialized`, with Glowjar as the client's name and the project as the
//! workspace, and reads what the server writes there. The server opens its
//! channel as for any editor, and the link connects to it. A server that an
//! editor starts later for the project is preferred: Glowjar's own stops.

use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};

use serde_json::json;

/// The client's name the server is told, which its welcome gives back as
/// the editor's: how the link tells its own server from an editor's.
pub const CLIENT: &str = "Glowjar";

/// The variable naming the directory a server's folder is made in, as
/// [`byard_inspect_protocol::discovery_dir`] reads it: macOS has no
/// `XDG_RUNTIME_DIR` and uses the user's temporary directory.
const RUNTIME_VARIABLE: &str = if cfg!(windows) {
    "LOCALAPPDATA"
} else if cfg!(target_vendor = "apple") {
    "TMPDIR"
} else {
    "XDG_RUNTIME_DIR"
};

/// The folder servers list themselves in, from that directory.
pub(super) const UNDER_RUNTIME: &str = if cfg!(windows) {
    "byard/run/lsp"
} else {
    "byard/lsp"
};

/// The server's program: `byld-lsp` beside Glowjar's own program, else on
/// the `PATH`.
#[must_use]
pub fn find() -> Option<PathBuf> {
    let name = format!("byld-lsp{}", std::env::consts::EXE_SUFFIX);
    let beside = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join(&name)))
        .filter(|p| p.is_file());
    beside.or_else(|| {
        std::env::var_os("PATH").and_then(|paths| {
            std::env::split_paths(&paths)
                .map(|dir| dir.join(&name))
                .find(|p| p.is_file())
        })
    })
}

/// A server Glowjar started, stopped when this is dropped.
#[derive(Debug)]
pub struct OwnServer {
    child: Child,
    stdin: Option<ChildStdin>,
    project: PathBuf,
}

/// One message of the base protocol.
fn frame(body: &serde_json::Value) -> Vec<u8> {
    let body = body.to_string();
    let mut out = format!("Content-Length: {}\r\n\r\n", body.len()).into_bytes();
    out.extend_from_slice(body.as_bytes());
    out
}

impl OwnServer {
    /// Starts `program` for the project at `project`, its channel in
    /// `channel_dir` when that is not where servers write theirs anyway.
    ///
    /// # Errors
    ///
    /// When the program cannot be started or told `initialize`.
    pub fn start(
        program: &Path,
        project: &Path,
        channel_dir: Option<&Path>,
    ) -> std::io::Result<Self> {
        let mut command = Command::new(program);
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        // A link reading another folder than the usual one (a test's) has
        // the server write its file there: the folder is [`UNDER_RUNTIME`]
        // in the directory a variable names.
        if let Some(dir) =
            channel_dir.filter(|d| Some(d.to_path_buf()) != byld_channel::discovery::dir())
        {
            let levels = Path::new(UNDER_RUNTIME).components().count();
            if let Some(runtime) = dir.ancestors().nth(levels) {
                command.env(RUNTIME_VARIABLE, runtime);
            }
        }
        let mut child = command.spawn()?;
        let mut stdin = child.stdin.take();
        if let Some(stdout) = child.stdout.take() {
            // What the server writes to its editor is read and dropped, so
            // its pipe never fills.
            std::thread::Builder::new()
                .name("glowjar language server".to_string())
                .spawn(move || drain(stdout))?;
        }
        let root = byld_channel::text::uri_of(project).map(|u| u.as_str().to_string());
        let initialize = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "processId": std::process::id(),
                "rootUri": root,
                "capabilities": {},
                "clientInfo": { "name": CLIENT, "version": env!("CARGO_PKG_VERSION") },
            }
        });
        let initialized = json!({ "jsonrpc": "2.0", "method": "initialized", "params": {} });
        let said = stdin.as_mut().map(|input| {
            input.write_all(&frame(&initialize))?;
            input.write_all(&frame(&initialized))?;
            input.flush()
        });
        if let Some(Err(e)) = said {
            let _ = child.kill();
            let _ = child.wait();
            return Err(e);
        }
        Ok(Self {
            child,
            stdin,
            project: project.to_path_buf(),
        })
    }

    /// The project it serves.
    #[must_use]
    pub fn project(&self) -> &Path {
        &self.project
    }

    /// Its process id.
    #[must_use]
    pub fn pid(&self) -> u32 {
        self.child.id()
    }
}

impl Drop for OwnServer {
    fn drop(&mut self) {
        // `shutdown` and `exit` let it remove its files; a server that does
        // not go is stopped.
        if let Some(mut input) = self.stdin.take() {
            let shutdown = json!({ "jsonrpc": "2.0", "id": 2, "method": "shutdown" });
            let exit = json!({ "jsonrpc": "2.0", "method": "exit" });
            let _ = input.write_all(&frame(&shutdown));
            let _ = input.write_all(&frame(&exit));
            let _ = input.flush();
        }
        for _ in 0..50 {
            if matches!(self.child.try_wait(), Ok(Some(_))) {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Reads `from` until it ends.
fn drain(from: impl Read) {
    let mut reader = BufReader::new(from);
    loop {
        match reader.fill_buf() {
            Ok([]) | Err(_) => return,
            Ok(read) => {
                let n = read.len();
                reader.consume(n);
            }
        }
    }
}
