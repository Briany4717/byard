//! Where a language server says Glowjar can reach it (RFC-0077 §8).
//!
//! Each `byld-lsp` writes `lsp-<pid>.json`, a [`Server`], into [`dir`]: the
//! `lsp` folder of the inspect protocol's discovery directory, made and
//! checked by the same rules (`0700`, owned by the user). It is a folder of
//! its own because the apps' folder holds only apps' files, and a reader of
//! it reports any other file as a problem. Glowjar lists the folder with
//! [`list`] and connects to the servers whose workspace holds its project
//! ([`Server::serves`]).

use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::Version;

/// What a server's discovery file says.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Server {
    /// The channel version the server speaks.
    pub channel: Version,
    /// The server's version.
    pub version: String,
    /// The server's process id.
    pub pid: u32,
    /// The folders of the editor's workspace, as absolute paths.
    pub roots: Vec<String>,
    /// The editor, by the name it gave, or the empty text.
    #[serde(default)]
    pub editor: String,
    /// Where to connect: a Unix socket's path, or a named pipe's name.
    pub endpoint: String,
}

impl Server {
    /// Whether the server's workspace holds `project`: one of its folders is
    /// the project's folder or a folder above it.
    #[must_use]
    pub fn serves(&self, project: &Path) -> bool {
        self.roots.iter().any(|root| project.starts_with(root))
    }

    /// Writes this file into `dir` as [`file_name`], through a temporary name
    /// renamed into place, so a reader never sees half of it. Returns its
    /// path.
    ///
    /// # Errors
    ///
    /// The I/O error of writing or renaming it.
    pub fn publish(&self, dir: &Path) -> io::Result<PathBuf> {
        let path = dir.join(file_name(self.pid));
        let partial = dir.join(format!(".{}.partial", file_name(self.pid)));
        let bytes = serde_json::to_vec(self).map_err(io::Error::other)?;
        let written = std::fs::File::create(&partial).and_then(|mut file| {
            file.write_all(&bytes)?;
            file.sync_all()
        });
        if let Err(e) = written.and_then(|()| std::fs::rename(&partial, &path)) {
            let _ = std::fs::remove_file(&partial);
            return Err(e);
        }
        Ok(path)
    }
}

/// The folder servers write their files in: `lsp` under the inspect
/// protocol's discovery directory. `None` where that has none.
#[must_use]
pub fn dir() -> Option<PathBuf> {
    byard_inspect_protocol::discovery::discovery_dir().map(|d| d.join("lsp"))
}

/// `lsp-<pid>`, the stem of a server's file and socket.
#[must_use]
pub fn stem(pid: u32) -> String {
    format!("lsp-{pid}")
}

/// `lsp-<pid>.json`.
#[must_use]
pub fn file_name(pid: u32) -> String {
    format!("{}.json", stem(pid))
}

/// The largest file read: one is a short line of JSON.
const MAX_FILE: u64 = 64 * 1024;

/// A server's file found by [`list`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    /// Where it is.
    pub path: PathBuf,
    /// What it says.
    pub server: Server,
}

/// The servers listed in `dir`, by process id. A file whose process is gone
/// is removed with the socket beside it; a file that does not read, or whose
/// name is not its pid's, is left alone and not listed. A folder that is not
/// there lists nothing.
#[must_use]
pub fn list(dir: &Path) -> Vec<Found> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut found: Vec<Found> = entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let path = entry.path();
            let name = path.file_name()?.to_str()?;
            if name.starts_with('.') || path.extension().is_none_or(|x| x != "json") {
                return None;
            }
            let server = read(&path)?;
            if name != file_name(server.pid) {
                return None;
            }
            if byard_inspect_protocol::discovery::is_alive(server.pid) == Some(false) {
                let _ = std::fs::remove_file(&path);
                let endpoint = Path::new(&server.endpoint);
                if endpoint.parent() == Some(dir) {
                    let _ = std::fs::remove_file(endpoint);
                }
                return None;
            }
            Some(Found { path, server })
        })
        .collect();
    found.sort_by_key(|f| f.server.pid);
    found
}

fn read(path: &Path) -> Option<Server> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    if !meta.file_type().is_file() || meta.len() > MAX_FILE {
        return None;
    }
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server(pid: u32, roots: &[&str]) -> Server {
        Server {
            channel: crate::CHANNEL,
            version: "0.2.0".into(),
            pid,
            roots: roots.iter().map(|r| (*r).to_string()).collect(),
            editor: "Visual Studio Code".into(),
            endpoint: format!("/tmp/{}.sock", stem(pid)),
        }
    }

    #[test]
    fn a_server_serves_the_projects_under_its_folders() {
        let s = server(1, &["/home/ana/work"]);
        assert!(s.serves(Path::new("/home/ana/work")));
        assert!(s.serves(Path::new("/home/ana/work/stockroom")));
        assert!(!s.serves(Path::new("/home/ana/workshop")));
        assert!(!s.serves(Path::new("/home/ana")));
        assert!(!server(2, &[]).serves(Path::new("/home/ana/work")));
    }

    #[test]
    fn listing_reads_live_servers_and_removes_dead_ones() {
        let dir = std::env::temp_dir().join(format!("byld-channel-list-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let me = server(std::process::id(), &["/p"]);
        me.publish(&dir).unwrap();
        // A process id no system hands out stands for one that is gone.
        let mut gone = server(0x7fff_fff0, &["/p"]);
        gone.endpoint = dir
            .join(stem(gone.pid) + ".sock")
            .to_string_lossy()
            .into_owned();
        gone.publish(&dir).unwrap();
        std::fs::write(&gone.endpoint, b"").unwrap();
        // Misnamed, and not JSON: left alone, not listed.
        std::fs::write(dir.join("lsp-1.json"), serde_json::to_vec(&me).unwrap()).unwrap();
        std::fs::write(dir.join("lsp-2.json"), b"{").unwrap();

        let found = list(&dir);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].server, me);
        #[cfg(unix)]
        {
            assert!(!dir.join(file_name(gone.pid)).exists());
            assert!(!Path::new(&gone.endpoint).exists());
        }
        assert!(dir.join("lsp-2.json").exists());
        assert_eq!(list(&dir.join("absent")).len(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
