//! Being let in: the lines both sides exchange before any message.

use std::io::ErrorKind;
use std::os::unix::fs::MetadataExt;

use tokio::net::UnixStream;

use crate::address::hex;

/// The longest line of a bus that is read.
const LONGEST: usize = 1024;

/// Proves to the bus who this is, with the `EXTERNAL` mechanism: the kernel
/// tells it which user is at the other end of the socket. Ends after `BEGIN`,
/// when the next byte is a message's.
///
/// File descriptors are not negotiated, so the bus never sends one.
pub(crate) async fn authenticate(stream: &UnixStream) -> Result<(), String> {
    // The specification prefers the user's number to be said. In a container
    // with its own numbers it is not the one the bus sees, and then the bus is
    // asked to go by the socket alone, which is what an empty answer means.
    let mut line = if let Ok(own) = std::fs::metadata("/proc/self") {
        let user = hex(own.uid().to_string().as_bytes());
        send(stream, &format!("\0AUTH EXTERNAL {user}\r\n")).await?;
        read(stream).await?
    } else {
        send(stream, "\0").await?;
        String::from("REJECTED")
    };
    if line.starts_with("REJECTED") {
        send(stream, "AUTH EXTERNAL\r\n").await?;
        line = read(stream).await?;
        if line.starts_with("DATA") {
            send(stream, "DATA\r\n").await?;
            line = read(stream).await?;
        }
    }
    if !line.starts_with("OK") {
        return Err(format!("the bus did not let this program in: {line}"));
    }
    send(stream, "BEGIN\r\n").await
}

async fn send(stream: &UnixStream, line: &str) -> Result<(), String> {
    let mut rest = line.as_bytes();
    while !rest.is_empty() {
        stream.writable().await.map_err(|e| e.to_string())?;
        match stream.try_write(rest) {
            Ok(sent) => rest = &rest[sent..],
            Err(e) if e.kind() == ErrorKind::WouldBlock => {}
            Err(e) => return Err(e.to_string()),
        }
    }
    Ok(())
}

/// The next line, without its end. The bus sends nothing after a line until it
/// is answered, so no byte of a message can be read here.
async fn read(stream: &UnixStream) -> Result<String, String> {
    let mut line = [0; LONGEST];
    let mut length = 0;
    loop {
        stream.readable().await.map_err(|e| e.to_string())?;
        match stream.try_read(&mut line[length..]) {
            Ok(0) => return Err("the bus closed the connection before letting it in".into()),
            Ok(read) => length += read,
            Err(e) if e.kind() == ErrorKind::WouldBlock => continue,
            Err(e) => return Err(e.to_string()),
        }
        if let Some(text) = line[..length].strip_suffix(b"\r\n") {
            return Ok(String::from_utf8_lossy(text).into_owned());
        }
        if length == LONGEST {
            return Err("the bus does not speak D-Bus".into());
        }
    }
}
