//! What the tests of the services share: calling one as a view does, through
//! the boundary, and never waiting longer than something should take.

use std::future::Future;
use std::time::Duration;

use byard_core::bridge::{BoxStream, Controller, HostValue, next_item};

/// Longer than anything here takes on a busy machine.
pub(crate) const LIMIT: Duration = Duration::from_secs(20);

pub(crate) async fn soon<T>(what: &str, work: impl Future<Output = T>) -> T {
    let Ok(done) = tokio::time::timeout(LIMIT, work).await else {
        panic!("{what} did not come");
    };
    done
}

pub(crate) fn text(text: &str) -> HostValue {
    HostValue::Str(text.into())
}

/// Calls `method`, which answers once.
pub(crate) async fn call(
    service: &impl Controller,
    method: &str,
    args: Vec<HostValue>,
) -> Result<HostValue, HostValue> {
    soon(method, service.invoke(method, args)).await
}

/// Subscribes to `method`.
pub(crate) fn open(service: &impl Controller, method: &str, args: Vec<HostValue>) -> Items {
    match service.invoke_stream(method, args) {
        Some(stream) => Items(stream),
        None => panic!("`{method}` is no stream"),
    }
}

/// What a stream gives.
pub(crate) struct Items(BoxStream);

impl Items {
    /// The next item, or what ended the stream.
    pub async fn next(&mut self) -> Option<Result<HostValue, HostValue>> {
        soon("the next item", next_item(&mut self.0)).await
    }

    /// The next item that `wanted` accepts, passing over those before it: a
    /// change may be told in more than one step.
    pub async fn until(&mut self, wanted: impl Fn(&HostValue) -> bool) -> HostValue {
        loop {
            match self.next().await {
                Some(Ok(item)) if wanted(&item) => return item,
                Some(Ok(_)) => {}
                other => panic!("the stream ended: {other:?}"),
            }
        }
    }

    /// Has the stream begin, and whether it has nothing to say yet.
    pub async fn is_quiet(&mut self) -> bool {
        let look = tokio::time::timeout(Duration::from_millis(1), next_item(&mut self.0));
        look.await.is_err()
    }
}

/// The field `name` of `value`, or nothing.
pub(crate) fn field<'a>(value: &'a HostValue, name: &str) -> &'a HostValue {
    value.field(name).unwrap_or(&HostValue::Unit)
}

/// The `kind` of an error.
pub(crate) fn kind(error: &HostValue) -> &str {
    match error.field("kind") {
        Some(HostValue::Str(kind)) => kind,
        _ => panic!("no kind in {error:?}"),
    }
}

/// Whether this is a process with the test `name` and no other. When it is not,
/// one is run, and has to pass: for a test that counts what the process has.
#[cfg(unix)]
pub(crate) fn alone(name: &str) -> bool {
    const ALONE: &str = "BYARD_TEST_ALONE";

    if std::env::var_os(ALONE).is_some() {
        return true;
    }
    let run = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", name, "--nocapture"])
        .env(ALONE, "1")
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&run.stdout);
    let why = String::from_utf8_lossy(&run.stderr);
    assert!(run.status.success(), "{said}{why}");
    assert!(said.contains("1 passed"), "no test has the name `{name}`");
    false
}

/// A ceiling of `[desktop]` in `ci/budgets.toml`.
pub(crate) fn ceiling(key: &str) -> u64 {
    let file = concat!(env!("CARGO_MANIFEST_DIR"), "/../../ci/budgets.toml");
    let budgets = std::fs::read_to_string(file).unwrap();
    let budgets: toml::Table = budgets.parse().unwrap();
    let value = budgets["desktop"][key].as_integer().unwrap();
    value.try_into().unwrap()
}

#[cfg(target_os = "linux")]
/// The memory of this process that is nobody else's, in bytes.
pub(crate) fn private_memory() -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let private = status
        .lines()
        .find_map(|line| line.strip_prefix("RssAnon:")?.strip_suffix("kB"));
    private.unwrap().trim().parse::<u64>().unwrap() * 1024
}
