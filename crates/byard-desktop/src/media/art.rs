//! Cover-art validation, optional HTTPS fetching, and private disk cache
//! (RFC-0083 §7, §13).

use std::collections::{HashMap, HashSet};
use std::env;
use std::fs::{self, DirBuilder, File};
use std::io::Write;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::os::unix::fs::DirBuilderExt as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use rustix::fs::{FileType, Mode, OFlags, fstat, open};
use sha2::{Digest, Sha256};
use url::{Host, Url};

/// Maximum size of a remotely fetched cover-art image (1 MiB).
pub(super) const MAX_REMOTE_BYTES: usize = 1024 * 1024;

/// Maximum total bytes kept in the private remote cover-art cache (16 MiB).
pub(super) const MAX_CACHE_BYTES: usize = 16 * 1024 * 1024;

/// Maximum size of a local `file://` cover-art file (16 MiB).
pub(super) const MAX_LOCAL_BYTES: u64 = 16 * 1024 * 1024;

/// Maximum number of HTTP redirects followed for a remote cover-art fetch.
const MAX_REDIRECTS: usize = 5;

/// Request timeout for a single remote cover-art fetch.
const FETCH_TIMEOUT: Duration = Duration::from_secs(10);

/// Maximum number of concurrent remote cover-art fetches per store.
const MAX_IN_FLIGHT: usize = 8;

static NEXT_DIR: AtomicU32 = AtomicU32::new(0);
static NEXT_TMP: AtomicU32 = AtomicU32::new(0);

/// Result of inspecting an `mpris:artUrl` value synchronously.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum ArtOutcome {
    /// Already resolved (a local path, a cached remote path, or `None`).
    Immediate(Option<String>),
    /// Allowed `https://` URL that needs to be fetched asynchronously.
    Fetch(String),
}

struct DigestFile {
    path: PathBuf,
    bytes: usize,
    refs: usize,
}

struct CacheEntry {
    digest: Arc<str>,
    last_used: u64,
}

#[derive(Default)]
struct Cache {
    dir: Option<PathBuf>,
    digests: HashMap<Arc<str>, DigestFile>,
    entries: HashMap<Arc<str>, CacheEntry>,
    in_flight: HashSet<Arc<str>>,
    total_bytes: usize,
    tick: u64,
}

struct InFlightGuard<'a> {
    store: &'a ArtStore,
    key: Arc<str>,
}

impl Drop for InFlightGuard<'_> {
    fn drop(&mut self) {
        lock(&self.store.cache).in_flight.remove(self.key.as_ref());
    }
}

/// Per-service cover-art resolver and private cache for validated remote art.
pub(super) struct ArtStore {
    remote_art: bool,
    cache: Mutex<Cache>,
}

impl ArtStore {
    /// Creates a new cover-art store. Remote fetching is only enabled when
    /// `remote_art` is `true` (`[desktop.media] remote_art = true`).
    #[must_use]
    pub(super) fn new(remote_art: bool) -> Self {
        Self {
            remote_art,
            cache: Mutex::new(Cache::default()),
        }
    }

    /// Resolves `raw` synchronously when possible, or indicates that an async
    /// remote fetch is needed.
    #[must_use]
    pub(super) fn resolve_art_url(&self, raw: &str) -> ArtOutcome {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return ArtOutcome::Immediate(None);
        }
        let Ok(url) = Url::parse(trimmed) else {
            return ArtOutcome::Immediate(None);
        };
        match url.scheme() {
            "file" => ArtOutcome::Immediate(resolve_local(trimmed)),
            "https" => {
                if !self.remote_art {
                    return ArtOutcome::Immediate(None);
                }
                if let Some(cached) = self.cached(trimmed) {
                    return ArtOutcome::Immediate(Some(cached));
                }
                if check_remote_url(trimmed).is_err() {
                    return ArtOutcome::Immediate(None);
                }
                ArtOutcome::Fetch(String::from(trimmed))
            }
            _ => ArtOutcome::Immediate(None),
        }
    }

    /// Returns the cached local path for `url`, bumping its LRU order.
    #[must_use]
    pub(super) fn cached(&self, url: &str) -> Option<String> {
        let cache = &mut *lock(&self.cache);
        cached_in(cache, url)
    }

    /// Returns whether `url` is already being fetched or the in-flight fetch
    /// limit has been reached.
    #[must_use]
    pub(super) fn is_fetching_or_full(&self, url: &str) -> bool {
        let cache = lock(&self.cache);
        cache.in_flight.contains(url) || cache.in_flight.len() >= MAX_IN_FLIGHT
    }

    /// Fetches a remote `https://` cover-art URL, validates DNS and image
    /// bytes, stores it in the private cache, and returns its local path.
    pub(super) async fn fetch_remote(self: &Arc<Self>, url: String) -> Option<String> {
        if !self.remote_art {
            return None;
        }
        let key: Arc<str> = Arc::from(url.as_str());
        let _guard = {
            let cache = &mut *lock(&self.cache);
            if let Some(cached) = cached_in(cache, &url) {
                return Some(cached);
            }
            if cache.in_flight.len() >= MAX_IN_FLIGHT || !cache.in_flight.insert(Arc::clone(&key)) {
                return None;
            }
            InFlightGuard {
                store: self,
                key: Arc::clone(&key),
            }
        };

        let mut current = url;
        let bytes = fetch_bytes(&mut current).await?;
        let store = Arc::clone(self);
        tokio::task::spawn_blocking(move || store.store_validated_bytes(&key, &bytes))
            .await
            .ok()
            .flatten()
    }

    /// Validates `bytes` as a supported image, writes them into the private
    /// cache under their SHA-256 digest, updates LRU accounting, and returns
    /// the local path.
    pub(super) fn store_validated_bytes(&self, url: &str, bytes: &[u8]) -> Option<String> {
        if bytes.is_empty() || bytes.len() > MAX_REMOTE_BYTES {
            return None;
        }
        byard_core::imaging::decode_blocking(bytes).ok()?;

        let digest: Arc<str> = Arc::from(sha256_hex(bytes));
        let cache = &mut *lock(&self.cache);
        if let Some(entry) = cache.entries.get_mut(url)
            && entry.digest.as_ref() == digest.as_ref()
        {
            entry.last_used = next_tick(&mut cache.tick);
            return cache
                .digests
                .get(digest.as_ref())?
                .path
                .to_str()
                .map(String::from);
        }

        let dir = ensure_cache_dir(&mut cache.dir)?;
        let path = dir.join(format!("{digest}.img"));

        let created_new_file = if cache.digests.contains_key(digest.as_ref()) {
            false
        } else {
            write_atomic(dir, &path, bytes).ok()?;
            true
        };

        if let Some(prev) = cache.entries.remove(url) {
            decrement_digest(cache, prev.digest.as_ref());
        }

        if created_new_file {
            cache.total_bytes = cache.total_bytes.saturating_add(bytes.len());
            cache.digests.insert(
                Arc::clone(&digest),
                DigestFile {
                    path,
                    bytes: bytes.len(),
                    refs: 1,
                },
            );
        } else if let Some(file) = cache.digests.get_mut(digest.as_ref()) {
            file.refs = file.refs.saturating_add(1);
        }

        let tick = next_tick(&mut cache.tick);
        cache.entries.insert(
            Arc::from(url),
            CacheEntry {
                digest: Arc::clone(&digest),
                last_used: tick,
            },
        );

        evict_over_limit(cache);

        cache
            .digests
            .get(digest.as_ref())?
            .path
            .to_str()
            .map(String::from)
    }

    #[cfg(test)]
    pub(super) fn cache_dir(&self) -> Option<PathBuf> {
        lock(&self.cache)
            .dir
            .as_ref()
            .map(|p| PathBuf::from(p.as_os_str()))
    }

    #[cfg(test)]
    pub(super) fn total_bytes(&self) -> usize {
        lock(&self.cache).total_bytes
    }

    #[cfg(test)]
    pub(super) fn entry_count(&self) -> usize {
        lock(&self.cache).entries.len()
    }
}

impl Drop for ArtStore {
    fn drop(&mut self) {
        let dir = lock(&self.cache).dir.take();
        if let Some(dir) = dir {
            let _ = fs::remove_dir_all(dir);
        }
    }
}

/// Validates and canonicalizes a local `file://` cover-art URI.
///
/// Opens the target with `O_NONBLOCK` so a FIFO or device node can never stall
/// the caller, requires a non-empty regular file at most [`MAX_LOCAL_BYTES`],
/// and rejects non-local hostnames.
#[must_use]
pub(super) fn resolve_local(raw: &str) -> Option<String> {
    let url = Url::parse(raw).ok()?;
    if url.scheme() != "file" {
        return None;
    }
    if !matches!(url.host_str(), None | Some("" | "localhost")) {
        return None;
    }
    let path = url.to_file_path().ok()?;
    let fd = open(
        &path,
        OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .ok()?;
    let stat = fstat(&fd).ok()?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile {
        return None;
    }
    let size = u64::try_from(stat.st_size).ok()?;
    if size == 0 || size > MAX_LOCAL_BYTES {
        return None;
    }
    let canonical = fs::canonicalize(&path).ok()?;
    canonical.to_str().map(String::from)
}

/// Async wrapper around [`resolve_local`] that runs blocking filesystem work
/// on tokio's blocking pool.
pub(super) async fn resolve_local_async(raw: String) -> Option<String> {
    tokio::task::spawn_blocking(move || resolve_local(&raw))
        .await
        .ok()
        .flatten()
}

/// Returns whether `ip` is a globally routable unicast address.
#[must_use]
pub(super) fn is_global_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_global_v4(v4),
        IpAddr::V6(v6) => is_global_v6(v6),
    }
}

fn is_global_v4(ip: Ipv4Addr) -> bool {
    let octets = ip.octets();
    let [a, b, c, _] = octets;
    if ip.is_loopback()
        || ip.is_private()
        || ip.is_link_local()
        || ip.is_broadcast()
        || ip.is_multicast()
        || ip.is_unspecified()
    {
        return false;
    }
    // 0.0.0.0/8 ("this host on this network")
    if a == 0 {
        return false;
    }
    // 100.64.0.0/10 (shared address space / CGNAT)
    if a == 100 && (64..=127).contains(&b) {
        return false;
    }
    // 192.0.0.0/24 (IETF protocol assignments)
    if a == 192 && b == 0 && c == 0 {
        return false;
    }
    // 192.0.2.0/24 (TEST-NET-1)
    if a == 192 && b == 0 && c == 2 {
        return false;
    }
    // 198.18.0.0/15 (benchmarking)
    if a == 198 && (18..=19).contains(&b) {
        return false;
    }
    // 198.51.100.0/24 (TEST-NET-2)
    if a == 198 && b == 51 && c == 100 {
        return false;
    }
    // 203.0.113.0/24 (TEST-NET-3)
    if a == 203 && b == 0 && c == 113 {
        return false;
    }
    // 240.0.0.0/4 (reserved for future use)
    if a >= 240 {
        return false;
    }
    true
}

fn is_global_v6(ip: Ipv6Addr) -> bool {
    let [s0, s1, s2, s3, s4, s5, s6, s7] = ip.segments();
    let v4 = |high: u16, low: u16| Ipv4Addr::from(u32::from(high) << 16 | u32::from(low));
    // Two kinds stand for an IPv4 address, which is where they lead: the mapped
    // ones, and those of a network that reaches IPv4 through NAT64.
    if let Some(v4) = ip.to_ipv4_mapped() {
        return is_global_v4(v4);
    }
    if [s0, s1, s2, s3, s4, s5] == [0x64, 0xff9b, 0, 0, 0, 0] {
        return is_global_v4(v4(s6, s7));
    }
    // 2000::/3 is all that is given out. In it, 2001::/23 is for protocols (Teredo
    // among them), 2001:db8::/32 for documentation, and 2002::/16 (6to4) has an
    // IPv4 address inside.
    s0 & 0xe000 == 0x2000 && !(s0 == 0x2001 && (s1 < 0x0200 || s1 == 0x0db8)) && s0 != 0x2002
}

/// Parses and validates a remote cover-art URL before DNS resolution.
///
/// Returns `(url, host_without_brackets, port)`.
pub(super) fn check_remote_url(raw: &str) -> Result<(Url, String, u16), &'static str> {
    let url = Url::parse(raw).map_err(|_| "invalid url")?;
    if url.scheme() != "https" {
        return Err("only https is allowed");
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("credentials are not allowed");
    }
    let host_raw = url.host_str().ok_or("missing host")?;
    if host_raw.is_empty() {
        return Err("missing host");
    }
    let lower = host_raw.to_ascii_lowercase();
    let host = lower.trim_end_matches('.');
    if host == "localhost"
        || host.ends_with(".localhost")
        || std::path::Path::new(host)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("local"))
        || host.ends_with(".internal")
    {
        return Err("local hostnames are rejected");
    }
    match url.host() {
        Some(Host::Ipv4(ip)) => {
            if !is_global_ip(IpAddr::V4(ip)) {
                return Err("non-global ipv4 address");
            }
        }
        Some(Host::Ipv6(ip)) => {
            if !is_global_ip(IpAddr::V6(ip)) {
                return Err("non-global ipv6 address");
            }
        }
        Some(Host::Domain(_)) => {}
        None => return Err("missing host"),
    }
    let host = host_raw
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
        .unwrap_or(host_raw);
    let host = String::from(host);
    let port = url.port().unwrap_or(443);
    Ok((url, host, port))
}

async fn fetch_bytes(current: &mut String) -> Option<Vec<u8>> {
    for _ in 0..=MAX_REDIRECTS {
        let (url, host, port) = check_remote_url(current).ok()?;
        let addrs: Vec<std::net::SocketAddr> = tokio::net::lookup_host((host.as_str(), port))
            .await
            .ok()?
            .collect();
        if addrs.is_empty() || !addrs.iter().all(|addr| is_global_ip(addr.ip())) {
            return None;
        }
        let chosen = addrs[0];
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            // A proxy would look the name up itself, and reach what was refused.
            .no_proxy()
            .timeout(FETCH_TIMEOUT)
            .resolve(&host, chosen)
            .build()
            .ok()?;
        let mut response = client.get(url.as_str()).send().await.ok()?;
        let status = response.status();
        if status.is_redirection() {
            let location = response.headers().get(reqwest::header::LOCATION)?;
            let location = location.to_str().ok()?;
            let next = url.join(location).ok()?;
            *current = next.into();
            continue;
        }
        if !status.is_success() {
            return None;
        }
        if let Some(len) = response.content_length()
            && len > MAX_REMOTE_BYTES as u64
        {
            return None;
        }
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await.ok()? {
            if body.len().saturating_add(chunk.len()) > MAX_REMOTE_BYTES {
                return None;
            }
            body.extend_from_slice(&chunk);
        }
        return Some(body);
    }
    None
}

fn cached_in(cache: &mut Cache, url: &str) -> Option<String> {
    let tick = next_tick(&mut cache.tick);
    let entry = cache.entries.get_mut(url)?;
    entry.last_used = tick;
    let file = cache.digests.get(entry.digest.as_ref())?;
    file.path.to_str().map(String::from)
}

fn ensure_cache_dir(slot: &mut Option<PathBuf>) -> Option<&Path> {
    if slot.is_none() {
        let dir = new_cache_dir_path();
        if let Some(parent) = dir.parent() {
            fs::create_dir_all(parent).ok()?;
        }
        DirBuilder::new().mode(0o700).create(&dir).ok()?;
        *slot = Some(dir);
    }
    slot.as_deref()
}

fn new_cache_dir_path() -> PathBuf {
    let pid = std::process::id();
    let nth = NEXT_DIR.fetch_add(1, Ordering::Relaxed);
    if let Some(runtime) = env::var_os("XDG_RUNTIME_DIR") {
        let runtime = PathBuf::from(runtime);
        if runtime.is_absolute() {
            return runtime.join("byard").join(format!("media-art-{pid}-{nth}"));
        }
    }
    let uid = rustix::process::getuid().as_raw();
    env::temp_dir().join(format!("byard-media-art-{uid}-{pid}-{nth}"))
}

fn write_atomic(dir: &Path, target: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let nth = NEXT_TMP.fetch_add(1, Ordering::Relaxed);
    let tmp = dir.join(format!(".tmp-{nth}"));
    let mut file = File::create(&tmp)?;
    let write_res = file.write_all(bytes).and_then(|()| file.flush());
    drop(file);
    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    if let Err(err) = fs::rename(&tmp, target) {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    Ok(())
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut hex = String::with_capacity(64);
    for byte in digest {
        let hi = nibble_hex(byte >> 4);
        let lo = nibble_hex(byte & 0x0f);
        hex.push(hi);
        hex.push(lo);
    }
    hex
}

fn nibble_hex(nibble: u8) -> char {
    match nibble {
        0..=9 => char::from(b'0' + nibble),
        _ => char::from(b'a' + (nibble - 10)),
    }
}

fn next_tick(tick: &mut u64) -> u64 {
    *tick = tick.saturating_add(1);
    *tick
}

fn decrement_digest(cache: &mut Cache, digest: &str) {
    let remove = if let Some(file) = cache.digests.get_mut(digest) {
        file.refs = file.refs.saturating_sub(1);
        file.refs == 0
    } else {
        false
    };
    if remove && let Some(file) = cache.digests.remove(digest) {
        cache.total_bytes = cache.total_bytes.saturating_sub(file.bytes);
        let _ = fs::remove_file(file.path);
    }
}

fn evict_over_limit(cache: &mut Cache) {
    while cache.total_bytes > MAX_CACHE_BYTES {
        let oldest_url = cache
            .entries
            .iter()
            .min_by_key(|(_, entry)| entry.last_used)
            .map(|(url, _)| Arc::clone(url));
        let Some(oldest_url) = oldest_url else {
            break;
        };
        if let Some(entry) = cache.entries.remove(oldest_url.as_ref()) {
            decrement_digest(cache, entry.digest.as_ref());
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
