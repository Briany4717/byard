//! End-to-end integration tests for `sdks/python` over RFC-0080 §14.

use std::path::{Path, PathBuf};
use std::time::Duration;

use byard_core::bridge::HostValue;
use byard_core::bridge::contract::Interface;
use byard_core::bridge::process::{ProcessSpec, StartMode, describe_process};

use super::{
    TempDir, dispatch_call, dispatch_stream, err_kind, parser, path_arg, recv_call_reply,
    recv_stream_end, recv_stream_item, start_and_attach,
};

fn sdk_root() -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../sdks/python");
    format!("{}", path.display())
}

fn write_py_fixture(dir: &Path) -> String {
    let script = dir.join("fixture_ctrl.py");
    let body = format!(
        r#"import asyncio
import enum
import sys

sys.path.insert(0, {sdk:?})
import byard

@byard.record
class Item:
    sku: str
    name: str
    qty: int
    note: str | None

class Tint(enum.Enum):
    Red = "red"
    Blue = "blue"

class Missing(byard.Error):
    """missing {{sku}}"""
    sku: str

@byard.controller(needs=["files"])
class PyEcho:
    @byard.read
    def echo(self, value: byard.Any) -> byard.Any:
        print("stdout-must-go-to-stderr")
        return value

    @byard.method
    def round_int(self, n: int) -> int:
        return n

    @byard.method
    def round_u8(self, n: byard.U8) -> byard.U8:
        return n

    @byard.method
    def round_float(self, x: float) -> float:
        return x

    @byard.method
    def round_item(self, item: Item) -> Item:
        return item

    @byard.method
    def round_color(self, c: Tint) -> Tint:
        return c

    @byard.method
    def round_map(self, m: dict[str, int]) -> dict[str, int]:
        return m

    @byard.method
    def round_set(self, s: set[str]) -> set[str]:
        return s

    @byard.complete(errors=[Missing])
    async def ordered_write(self, tag: str) -> str:
        if tag == "missing":
            raise Missing(sku=tag)
        await asyncio.sleep(0.01)
        return f"wrote:{{tag}}"

    @byard.method
    def explode(self) -> str:
        raise RuntimeError("kaboom")

    @byard.method
    async def fast_stream(self, n: int) -> byard.Any:
        for i in range(n):
            yield i

    @byard.method
    async def wait_forever(self) -> str:
        await asyncio.sleep(30)
        return "never"

byard.serve(PyEcho())
"#,
        sdk = sdk_root()
    );
    let body = body.replace(
        "def echo(self, value: byard.Any) -> byard.Any:",
        "def echo(self, value: object) -> object:",
    );
    let body = body.replace("-> byard.Any:", "-> object:");
    let body = body.replace("import byard\n", "from typing import Any\nimport byard\n");
    let body = body.replace(
        "def echo(self, value: object) -> object:",
        "def echo(self, value: Any) -> Any:",
    );
    let body = body.replace(
        "async def fast_stream(self, n: int) -> object:",
        "async def fast_stream(self, n: int) -> Any:",
    );
    let _ = std::fs::write(&script, body);
    path_arg(&script)
}

#[test]
fn python_sdk_values_errors_stdout_and_stream_backpressure() {
    let tmp = TempDir::new("python-sdk");
    let script = write_py_fixture(&tmp.path);
    let run = vec![
        (if cfg!(windows) { "python" } else { "python3" }).to_owned(),
        script,
    ];
    let spec = ProcessSpec::new(
        "PyEcho".to_owned(),
        run,
        PathBuf::from(tmp.path.as_path()),
        StartMode::First,
        "0.2.0-test".to_owned(),
        None,
        parser(),
    );
    let (relay, ctrl) = start_and_attach(spec);

    // 1. print() goes to stderr, never corrupting stdout JSON framing.
    let _h1 = dispatch_call(
        &relay,
        &ctrl,
        1,
        "echo",
        vec![HostValue::Str("ok".to_owned())],
    );
    assert_eq!(
        recv_call_reply(&relay, Duration::from_secs(5)).result,
        Ok(HostValue::Str("ok".to_owned()))
    );

    // 2. Int edge cases (> 2^53, i64::MAX, i64::MIN).
    for n in [9_007_199_254_740_993_i64, i64::MAX, i64::MIN] {
        let _h = dispatch_call(&relay, &ctrl, 2, "roundInt", vec![HostValue::Int(n)]);
        assert_eq!(
            recv_call_reply(&relay, Duration::from_secs(5)).result,
            Ok(HostValue::Int(n))
        );
    }

    // 3. Out-of-range U8 rejected with bad_argument.
    let _h_u8 = dispatch_call(&relay, &ctrl, 3, "roundU8", vec![HostValue::Int(300)]);
    match recv_call_reply(&relay, Duration::from_secs(5)).result {
        Err(e) => assert_eq!(err_kind(&e), Some("bad_argument")),
        Ok(v) => panic!("expected bad_argument, got {v:?}"),
    }

    // 4. Special floats: NaN, +Infinity, -Infinity, -0.0.
    let check_float = |val: f64, id: u64| -> f64 {
        let _h = dispatch_call(&relay, &ctrl, id, "roundFloat", vec![HostValue::Float(val)]);
        match recv_call_reply(&relay, Duration::from_secs(5)).result {
            Ok(HostValue::Float(out)) => out,
            other => panic!("expected float reply, got {other:?}"),
        }
    };
    assert!(check_float(f64::NAN, 4).is_nan());
    assert_eq!(check_float(f64::INFINITY, 5), f64::INFINITY);
    assert_eq!(check_float(f64::NEG_INFINITY, 6), f64::NEG_INFINITY);
    assert!(check_float(-0.0, 7).is_sign_negative());

    // 5. Record roundtrip (including optional None).
    let item = HostValue::Record(vec![
        ("sku".to_owned(), HostValue::Str("A-1".to_owned())),
        ("name".to_owned(), HostValue::Str("Bolt".to_owned())),
        ("qty".to_owned(), HostValue::Int(12)),
        ("note".to_owned(), HostValue::Unit),
    ]);
    let _h_item = dispatch_call(&relay, &ctrl, 8, "roundItem", vec![item]);
    match recv_call_reply(&relay, Duration::from_secs(5)).result {
        Ok(HostValue::Record(fields)) => {
            assert_eq!(fields.len(), 4);
        }
        other => panic!("expected record reply, got {other:?}"),
    }

    // 6. Declared error vs unexpected exception.
    let _h_err = dispatch_call(
        &relay,
        &ctrl,
        9,
        "orderedWrite",
        vec![HostValue::Str("missing".to_owned())],
    );
    match recv_call_reply(&relay, Duration::from_secs(5)).result {
        Err(e) => assert_eq!(err_kind(&e), Some("Missing")),
        Ok(v) => panic!("expected Missing error, got {v:?}"),
    }
    let _h_boom = dispatch_call(&relay, &ctrl, 10, "explode", vec![]);
    match recv_call_reply(&relay, Duration::from_secs(5)).result {
        Err(e) => assert_eq!(err_kind(&e), Some("panicked")),
        Ok(v) => panic!("expected panicked error, got {v:?}"),
    }

    // 7. Stream credit backpressure (> STREAM_QUEUE items).
    let total = 80_i64;
    let stream_h = dispatch_stream(&relay, &ctrl, 11, "fastStream", vec![HostValue::Int(total)]);
    for expected in 0..total {
        let item = recv_stream_item(&relay, Duration::from_secs(5));
        assert_eq!(item.item, HostValue::Int(expected));
        drop(item);
    }
    let end = recv_stream_end(&relay, Duration::from_secs(5));
    assert_eq!(end.continuation_id, 11);
    drop(stream_h);

    // 8. Cancellation keeps controller clean with 0 in-flight entries.
    let cancel_h = dispatch_call(&relay, &ctrl, 12, "waitForever", vec![]);
    drop(cancel_h);
    ctrl.shutdown();
    assert_eq!(ctrl.in_flight_count(), 0);
}

#[test]
fn python_sdk_descriptor_parses_cleanly_in_rust() {
    let tmp = TempDir::new("python-desc");
    let script = write_py_fixture(&tmp.path);
    let run = vec![
        (if cfg!(windows) { "python" } else { "python3" }).to_owned(),
        script,
    ];
    let iface: Interface =
        describe_process("PyEcho", &run, &tmp.path, Duration::from_secs(5), parser())
            .unwrap_or_else(|e| panic!("describe_process failed: {e}"));
    assert_eq!(iface.name.as_ref(), "PyEcho");
    assert!(iface.method("echo").is_some());
    assert!(iface.method("orderedWrite").is_some());
    assert!(iface.method("fastStream").is_some());
}
