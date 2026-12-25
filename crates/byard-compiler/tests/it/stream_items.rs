//! When a stream's item is over, and how many may wait for the logic thread.
//!
//! A controller that answers somebody outside the program (a command typed in a
//! terminal) has to know when the view is done with what it was told: when the
//! `each` arm has run, and the calls it made have ended.

use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use byard_compiler::interp::eval::Interpreter;
use byard_compiler::parser::parse;
use byard_core::bridge::{
    BoxFuture, BoxStream, Controller, ControllerRegistry, Dispatcher, HostValue, ItemGuard, Stream,
    StreamItem, feed,
};
use byard_core::relay::Relay;

/// What a test sees of the controller, and what it answers with.
#[derive(Default)]
struct Told {
    given: AtomicUsize,
    over: AtomicUsize,
    calls: AtomicUsize,
    answers: AtomicUsize,
}

struct Over(Arc<Told>);

impl Drop for Over {
    fn drop(&mut self) {
        self.0.over.fetch_add(1, Ordering::SeqCst);
    }
}

/// Always has a newer number.
struct Endless(Arc<Told>);

impl Stream for Endless {
    type Item = Result<HostValue, HostValue>;

    fn poll_next(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let given = self.0.given.fetch_add(1, Ordering::SeqCst);
        Poll::Ready(Some(Ok(HostValue::Int(
            i64::try_from(given).unwrap_or(i64::MAX),
        ))))
    }
}

struct Outside(Arc<Told>);

impl Controller for Outside {
    fn type_name(&self) -> &'static str {
        "Outside"
    }

    fn invoke(
        &self,
        _method: &str,
        _args: Vec<HostValue>,
    ) -> BoxFuture<'static, Result<HostValue, HostValue>> {
        let told = Arc::clone(&self.0);
        Box::pin(async move {
            told.calls.fetch_add(1, Ordering::SeqCst);
            std::future::poll_fn(|cx| {
                // The only reader: nobody takes one between the two.
                if told.answers.load(Ordering::SeqCst) > 0 {
                    told.answers.fetch_sub(1, Ordering::SeqCst);
                    return Poll::Ready(());
                }
                cx.waker().wake_by_ref();
                Poll::Pending
            })
            .await;
            Ok(HostValue::Unit)
        })
    }

    fn stream_methods(&self) -> &'static [&'static str] {
        &["asked", "level", "silent"]
    }

    fn latest_methods(&self) -> &'static [&'static str] {
        &["level"]
    }

    fn invoke_stream(&self, method: &str, _args: Vec<HostValue>) -> Option<BoxStream> {
        match method {
            "asked" => Some(Box::pin(feed(|tx| async move {
                let _ = tx.send(Ok(HostValue::Int(1))).await;
                std::future::pending::<()>().await;
            }))),
            "silent" => Some(Box::pin(feed(|_tx| std::future::pending::<()>()))),
            "level" => Some(Box::pin(Endless(Arc::clone(&self.0)))),
            _ => None,
        }
    }

    fn follow_item(&self, method: &str, _item: &HostValue) -> Option<ItemGuard> {
        (method == "asked").then(|| Arc::new(Over(Arc::clone(&self.0))) as ItemGuard)
    }
}

struct Program {
    interp: Interpreter,
    relay: Relay,
    told: Arc<Told>,
}

impl Program {
    fn new(source: &str) -> Self {
        let parsed = parse(source);
        assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
        let relay = Relay::new().unwrap();
        let told = Arc::new(Told::default());
        let mut registry = ControllerRegistry::new();
        registry.insert(Arc::new(Outside(Arc::clone(&told))));
        let mut interp = Interpreter::new();
        interp.set_dispatcher(Dispatcher::new(
            registry,
            relay.io_handle(),
            relay.io_result_sender(),
        ));
        interp.load_views(&parsed.views);
        let known: Vec<&str> = parsed.views.iter().map(|v| v.name.as_str()).collect();
        let tree = interp.lower_view(&parsed.views[0], &known);
        interp.tick();
        interp.render(
            &tree,
            &mut byard_core::frame::RenderFrame::new(),
            100.0,
            100.0,
        );
        Self {
            interp,
            relay,
            told,
        }
    }

    /// Applies what the pool sends until `done` says so.
    fn until(&mut self, what: &str, done: impl Fn(&Told) -> bool) {
        let limit = Instant::now() + Duration::from_secs(5);
        while !done(&self.told) {
            if let Some(result) = self.relay.try_recv_io_result() {
                let _ = self.interp.apply_io_results(vec![result]);
            }
            assert!(Instant::now() < limit, "{what} did not happen");
            std::thread::yield_now();
        }
    }
}

fn over(told: &Told) -> usize {
    told.over.load(Ordering::SeqCst)
}

fn calls(told: &Told) -> usize {
    told.calls.load(Ordering::SeqCst)
}

#[test]
fn an_item_whose_arm_calls_nothing_is_over_when_the_arm_ends() {
    let mut program = Program::new(
        "View Main() {
            inject Outside as outside
            var n = 0
            on mount => outside.asked() each v => n = v
            Text(\"{n}\")
        }",
    );
    program.until("the end of the item", |told| over(told) == 1);
}

#[test]
fn an_item_lasts_as_long_as_the_calls_it_led_to() {
    let mut program = Program::new(
        "View Main() {
            inject Outside as outside
            on mount => outside.asked() each v => {
                outside.first() ok a => { outside.second() }
            }
            Text(\"x\")
        }",
    );
    program.until("the first call", |told| calls(told) == 1);
    assert_eq!(over(&program.told), 0, "its call has not answered");
    program.told.answers.fetch_add(1, Ordering::SeqCst);
    program.until("the second call", |told| calls(told) == 2);
    assert_eq!(over(&program.told), 0, "the call of its call has not");
    program.told.answers.fetch_add(1, Ordering::SeqCst);
    program.until("the end of the item", |told| over(told) == 1);
}

#[test]
fn a_stream_the_arm_starts_does_not_keep_the_item() {
    let mut program = Program::new(
        "View Main() {
            inject Outside as outside
            on mount => outside.asked() each v => { outside.silent() each s => {} }
            Text(\"x\")
        }",
    );
    program.until("the end of the item", |told| over(told) == 1);
}

#[test]
fn one_item_of_a_latest_stream_waits_for_the_logic_thread() {
    let program = Program::new(
        "View Main() {
            inject Outside as outside
            var n = 0
            on mount => outside.level() each v => n = v
            Text(\"{n}\")
        }",
    );
    let limit = Instant::now() + Duration::from_secs(5);
    let first = loop {
        if let Some(result) = program.relay.try_recv_io_result() {
            break result;
        }
        assert!(Instant::now() < limit, "nothing arrived");
        std::thread::yield_now();
    };
    let given = program.told.given.load(Ordering::SeqCst);
    let item = first.downcast_ref::<StreamItem>().unwrap();
    assert_eq!(
        item.item,
        HostValue::Int(i64::try_from(given).unwrap() - 1),
        "the newest of those that were there"
    );
    // The item is held, as by a logic thread that is busy: nothing more is
    // asked of the stream and nothing more is sent.
    for _ in 0..1_000 {
        std::thread::yield_now();
    }
    assert_eq!(program.told.given.load(Ordering::SeqCst), given);
    assert!(program.relay.try_recv_io_result().is_none());
    drop(first);
    let limit = Instant::now() + Duration::from_secs(30);
    while program.relay.try_recv_io_result().is_none() {
        assert!(Instant::now() < limit, "the next one did not arrive");
        std::thread::yield_now();
    }
}
