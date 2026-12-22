//! The channel's endpoint (RFC-0077 §1, §8): a Unix socket of mode `0600`
//! in a directory of mode `0700` the user owns, with every peer's uid
//! checked, or a named pipe whose security descriptor admits the user alone,
//! made as the first instance of its name and refusing remote clients.
//!
//! Both sides run on a tokio runtime: [`bind`] and [`Listener::accept`] for
//! the server, [`connect`] for Glowjar. A stream is read and written at once
//! from two tasks (`tokio::io::split`).

#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub use unix::{ClientStream, Listener, ServerStream, bind, connect};

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::{ClientStream, Listener, ServerStream, bind, connect};

// Built and tested on every platform, used only by the pipe.
#[cfg_attr(not(windows), allow(dead_code))]
mod sddl;

/// An I/O error that says what was being done, and where.
fn failed(what: &str, place: &str, e: &std::io::Error) -> std::io::Error {
    std::io::Error::new(e.kind(), format!("could not {what} ({place}): {e}"))
}

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use lsp_server::{Message, Notification};
    use tokio::io::{AsyncWriteExt, BufReader};

    use super::*;
    use crate::frame;

    #[test]
    fn a_message_crosses_the_endpoint_and_the_socket_goes_with_its_listener() {
        let dir = std::env::temp_dir().join(format!("byld-channel-ep-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        byard_inspect_protocol::discovery::prepare_dir(&dir).unwrap();
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let (mut listener, endpoint) = bind(&dir, "lsp-test").unwrap();
            let mode = std::fs::metadata(&endpoint).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
            let (client, server) = tokio::join!(connect(&endpoint, 0), listener.accept());
            let (mut client, server) = (client.unwrap(), server.unwrap());
            let note = Message::Notification(Notification::new(
                "byld/cursor".into(),
                serde_json::json!({ "x": 1 }),
            ));
            frame::write(&mut client, &note).await.unwrap();
            client.shutdown().await.unwrap();
            let mut from = BufReader::new(server);
            match frame::read(&mut from).await.unwrap() {
                Some(Message::Notification(n)) => assert_eq!(n.method, "byld/cursor"),
                other => panic!("{other:?}"),
            }
            assert!(frame::read(&mut from).await.unwrap().is_none());
            // A second server on the same name is refused while this one
            // answers (its probe is a connection this listener never reads).
            assert_eq!(
                bind(&dir, "lsp-test").unwrap_err().kind(),
                std::io::ErrorKind::AddrInUse
            );
            drop(listener);
            assert!(!std::path::Path::new(&endpoint).exists());
        });
        let _ = std::fs::remove_dir_all(&dir);
    }
}
