//! The way to a mail server: what is written, and its replies whole.

use std::io;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use tokio::io::{
    AsyncBufReadExt as _, AsyncRead, AsyncWrite, AsyncWriteExt as _, BufReader, ReadHalf,
    WriteHalf, split,
};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tokio_rustls::rustls::crypto::ring;
use tokio_rustls::rustls::pki_types::ServerName;
use tokio_rustls::rustls::{ClientConfig, RootCertStore};

use super::accounts::Account;
use super::reply::{End, Reply, ahead, reply};

/// How long a server has to begin, and to say the next thing of an answer.
const PATIENCE: Duration = Duration::from_secs(60);

/// The largest reply that is read. A piece of a letter is asked for in less.
const LARGEST: usize = 8 << 20;

/// How much room is kept between replies.
const ROOM: usize = 16 << 10;

/// Why a session is over.
#[derive(Debug)]
pub(super) enum Lost {
    /// The server does not let this person in, and why.
    Refused(String),
    /// Anything that may not be so later.
    Broken(String),
}

impl Lost {
    pub fn broken(why: impl std::fmt::Display) -> Self {
        Self::Broken(why.to_string())
    }
}

impl From<io::Error> for Lost {
    fn from(error: io::Error) -> Self {
        Self::broken(error)
    }
}

/// How an order ended, in the server's words.
#[derive(Debug)]
pub(super) struct Ended {
    pub end: End,
    pub code: String,
    pub text: String,
}

impl Ended {
    pub fn well(self) -> Result<(), Lost> {
        match self.end {
            End::Ok => Ok(()),
            End::No | End::Bad => Err(Lost::broken(format_args!("the server said: {}", self.text))),
        }
    }
}

trait Both: AsyncRead + AsyncWrite + Send + Unpin {}

impl<T: AsyncRead + AsyncWrite + Send + Unpin> Both for T {}

pub(super) struct Wire {
    from: BufReader<ReadHalf<Box<dyn Both>>>,
    to: WriteHalf<Box<dyn Both>>,
    /// The reply that is coming. What came of it stays when nobody waits for
    /// the rest any more.
    coming: Vec<u8>,
    /// Where the line that is coming begins in it, after the texts before.
    line: usize,
    /// How many bytes of a text are still to come, whatever they are.
    text: usize,
    /// Whether `coming` was whole, and read.
    read: bool,
    orders: u32,
}

/// The roots that programs agree on, as every other connection of Byard's has.
static TLS: LazyLock<Arc<ClientConfig>> = LazyLock::new(|| {
    let roots = RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let config = ClientConfig::builder_with_provider(Arc::new(ring::default_provider()));
    let config = config
        .with_safe_default_protocol_versions()
        .unwrap_or_else(|_| unreachable!("ring has the suites of both versions"));
    Arc::new(config.with_root_certificates(roots).with_no_client_auth())
});

impl Wire {
    /// Goes to the server of `account`.
    pub async fn open(account: &Account) -> Result<Self, Lost> {
        let going = async {
            let stream = TcpStream::connect((account.server.as_str(), account.port)).await?;
            stream.set_nodelay(true)?;
            stay(&stream)?;
            if !account.tls {
                return Ok(Self::over(Box::new(stream)));
            }
            let name = ServerName::try_from(account.server.as_str()).map_err(Lost::broken)?;
            let tls = TlsConnector::from(Arc::clone(&TLS));
            let stream = tls.connect(name.to_owned(), stream).await?;
            Ok(Self::over(Box::new(stream)))
        };
        tokio::time::timeout(PATIENCE, going)
            .await
            .map_err(|_| Lost::broken("the server does not answer"))?
    }

    fn over(stream: Box<dyn Both>) -> Self {
        let (from, to) = split(stream);
        Self {
            from: BufReader::new(from),
            to,
            coming: Vec::new(),
            line: 0,
            text: 0,
            read: false,
            orders: 0,
        }
    }

    /// The next reply, whenever it comes. Nothing is lost when this is dropped
    /// before it does.
    pub async fn next(&mut self) -> Result<Reply<'_>, Lost> {
        if self.read {
            self.read = false;
            self.line = 0;
            self.coming.clear();
            // A large one is rare, and its room is not kept.
            self.coming.shrink_to(ROOM);
        }
        loop {
            let some = self.from.fill_buf().await?;
            if some.is_empty() {
                return Err(Lost::broken("the server hung up"));
            }
            if self.coming.len() + self.text > LARGEST {
                return Err(Lost::broken("the server says too much at once"));
            }
            if self.text > 0 {
                let count = self.text.min(some.len());
                self.coming.extend_from_slice(&some[..count]);
                self.from.consume(count);
                self.text -= count;
                self.line = self.coming.len();
                continue;
            }
            let end = some.iter().position(|b| *b == b'\n');
            let count = end.map_or(some.len(), |at| at + 1);
            self.coming.extend_from_slice(&some[..count]);
            self.from.consume(count);
            if end.is_some() {
                match ahead(&self.coming[self.line..]) {
                    Some(text) => self.text = text as usize,
                    None => break,
                }
            }
        }
        self.read = true;
        reply(&self.coming).ok_or_else(|| Lost::broken("the server says what no mail server does"))
    }

    /// The next reply, when the server owes one.
    pub async fn owed(&mut self) -> Result<Reply<'_>, Lost> {
        tokio::time::timeout(PATIENCE, self.next())
            .await
            .map_err(|_| Lost::broken("the server does not answer"))?
    }

    /// Writes `bytes`, which no order is made of.
    pub async fn write(&mut self, bytes: &[u8]) -> Result<(), Lost> {
        self.to.write_all(bytes).await?;
        self.to.flush().await?;
        Ok(())
    }

    /// Writes an order, and gives its tag.
    pub async fn order(&mut self, order: &str) -> Result<String, Lost> {
        self.orders += 1;
        let tag = format!("b{}", self.orders);
        self.write(format!("{tag} {order}\r\n").as_bytes()).await?;
        Ok(tag)
    }

    /// Waits for the end of the order `tag`, giving `hear` what comes before.
    pub async fn end(
        &mut self,
        tag: &str,
        mut hear: impl FnMut(&Reply<'_>),
    ) -> Result<Ended, Lost> {
        loop {
            match self.owed().await? {
                Reply::Done {
                    tag: of,
                    end,
                    code,
                    text,
                } if of == tag.as_bytes() => {
                    return Ok(Ended {
                        end,
                        code: String::from_utf8_lossy(code).into_owned(),
                        text: String::from_utf8_lossy(text).into_owned(),
                    });
                }
                said => hear(&said),
            }
        }
    }

    /// An order from its first word to its end.
    pub async fn ask(&mut self, order: &str, hear: impl FnMut(&Reply<'_>)) -> Result<Ended, Lost> {
        let tag = self.order(order).await?;
        self.end(&tag, hear).await
    }
}

/// Has the system ask whether the other end is still there, which is how a
/// session that waits for hours learns that the network went, without waking.
fn stay(stream: &TcpStream) -> io::Result<()> {
    #[cfg(unix)]
    {
        use rustix::net::sockopt;
        sockopt::set_socket_keepalive(stream, true)?;
        #[cfg(any(target_os = "linux", target_os = "android"))]
        sockopt::set_tcp_keepidle(stream, Duration::from_secs(120))?;
        sockopt::set_tcp_keepintvl(stream, Duration::from_secs(20))?;
        sockopt::set_tcp_keepcnt(stream, 4)?;
    }
    #[cfg(not(unix))]
    let _ = stream;
    Ok(())
}
