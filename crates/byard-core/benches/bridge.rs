//! What a controller call costs, with and without an inspect tool logging
//! calls (G14, RFC-0077 §5).
//!
//! Run with `cargo bench -p byard-core --bench bridge`.
//!
//! A tool that logs calls has the dispatcher read the clock twice on the
//! pool around each call and send the reply in a `TimedReply`. With no tool
//! the dispatcher places a call as it did before calls could be logged: the
//! two `no tool` lines are the ones the comparison against the base branch
//! watches, and the `tool logging` lines show what a tool adds.
//!
//! Each measurement places a batch of calls from this thread, as the logic
//! thread does, and then waits for every reply: `place` times only the
//! placing, `round trip` the placing and every reply coming back. Each line
//! is the fastest of its batches.

#![allow(clippy::cast_precision_loss)]

use std::hint::black_box;
use std::sync::Arc;
use std::time::{Duration, Instant};

use byard_core::bridge::{
    BoxFuture, CallHandle, Controller, ControllerId, ControllerRegistry, Dispatcher, HostValue,
};
use byard_core::relay::Relay;

/// Calls placed per batch.
const BATCH: usize = 1_000;
/// Batches per measurement, after one to warm up.
const BATCHES: u32 = 200;

/// Answers every call at once with its first argument, so a measurement
/// times the boundary and not the work.
struct Echo;

impl Controller for Echo {
    fn type_name(&self) -> &'static str {
        "Echo"
    }

    fn invoke(
        &self,
        _method: &str,
        args: Vec<HostValue>,
    ) -> BoxFuture<'static, Result<HostValue, HostValue>> {
        let value = args.into_iter().next().unwrap_or(HostValue::Unit);
        Box::pin(async move { Ok(value) })
    }
}

struct Bench {
    relay: Relay,
    dispatcher: Dispatcher,
    echo: ControllerId,
    /// The handles of the calls in flight: dropping one cancels its call.
    handles: Vec<CallHandle>,
}

impl Bench {
    fn new() -> Self {
        let relay = Relay::new().unwrap();
        let mut registry = ControllerRegistry::new();
        let echo = registry.insert(Arc::new(Echo));
        let dispatcher = Dispatcher::new(registry, relay.io_handle(), relay.io_result_sender());
        Self {
            relay,
            dispatcher,
            echo,
            handles: Vec::with_capacity(BATCH),
        }
    }

    /// Places a batch, then takes every reply; answers how long placing took
    /// and how long the whole took.
    fn batch(&mut self) -> (Duration, Duration) {
        let started = Instant::now();
        for n in 0..BATCH {
            let args = vec![HostValue::Int(i64::try_from(n).unwrap())];
            let handle = self
                .dispatcher
                .spawn_call(self.echo, "say", args, n as u64 + 1);
            self.handles.push(handle);
        }
        let placed = started.elapsed();
        let mut replies = 0;
        while replies < BATCH {
            match self.relay.try_recv_io_result() {
                Some(reply) => {
                    black_box(reply);
                    replies += 1;
                }
                None => std::hint::spin_loop(),
            }
        }
        let whole = started.elapsed();
        for handle in self.handles.drain(..) {
            handle.detach();
        }
        (placed, whole)
    }

    /// The fastest batch of [`BATCHES`], per call: on a machine running
    /// other work the fastest is the one least disturbed, which makes two
    /// runs comparable where a mean is not.
    fn measure(&mut self, tool: &str) {
        self.batch();
        let (mut placed, mut whole) = (Duration::MAX, Duration::MAX);
        for _ in 0..BATCHES {
            let (p, w) = self.batch();
            placed = placed.min(p);
            whole = whole.min(w);
        }
        let per = |d: Duration| d.as_nanos() as f64 / BATCH as f64;
        let place = format!("bridge: place a call, {tool}");
        let trip = format!("bridge: call round trip, {tool}");
        println!("{place:55} {:>10.2} ns/op   ({BATCH} iters)", per(placed));
        println!("{trip:55} {:>10.2} ns/op   ({BATCH} iters)", per(whole));
    }
}

fn main() {
    let mut bench = Bench::new();
    bench.measure("no tool");
    bench.dispatcher.time_calls(true);
    bench.measure("tool logging");
    bench.dispatcher.time_calls(false);
    // Off again: the dispatcher is back to placing calls as before.
    bench.measure("no tool again");
    typed(&bench, 1);
    typed(&bench, 10_000);
}

/// A typed list through both directions. Reuse the reply as the next
/// argument so building the list does not dominate the measurement.
fn typed(bench: &Bench, rows: i64) {
    use byard_core::bridge::contract::{AnswerRef, FieldRef, MethodRef, TypeRef};
    use byard_core::bridge::{ControllerReply, FromHostValue, Message};
    static SAY: MethodRef = MethodRef {
        name: "say",
        doc: "",
        params: &[FieldRef {
            name: "rows",
            ty: TypeRef::List(&i64::HOST_TYPE),
        }],
        secret: &[],
        answer: AnswerRef::Once(TypeRef::List(&i64::HOST_TYPE)),
        err: None,
        mode: None,
    };
    let mut value = HostValue::List((0..rows).map(HostValue::Int).collect());
    let mut best = Duration::MAX;
    for _ in 0..BATCHES {
        let start = Instant::now();
        let Ok(arg) = Message::default().argument(&SAY, 0, value) else {
            panic!("invalid argument")
        };
        let _handle = bench.dispatcher.spawn_view(
            bench.echo,
            "say".into(),
            vec![arg],
            1,
            false,
            Ok(Some(&SAY)),
        );
        let reply = loop {
            if let Some(reply) = bench.relay.try_recv_io_result() {
                break reply;
            }
            std::hint::spin_loop();
        };
        let Ok(reply) = reply.downcast::<ControllerReply>() else {
            panic!("expected a reply")
        };
        let Ok(rows) = reply.result else {
            panic!("invalid reply")
        };
        value = rows;
        best = best.min(start.elapsed());
    }
    println!(
        "bridge: typed round trip, {rows} rows  {} ns/op",
        best.as_nanos()
    );
}
