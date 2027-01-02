//! Adapter between a compiled view and the engine's controller dispatcher.
use byard_core::bridge::{
    CallHandle, ControllerRegistry, ControllerReply, Dispatcher, HostValue, Message, StreamEnd,
    StreamError, StreamItem,
    contract::{Interface, differences},
};
use byard_core::relay::IoResult;
use byard_core::{ByardError, RegistrationError};
use std::collections::HashMap;

/// Work requested by a compiled view.
pub enum Order {
    /// Start one method in the order actions ran.
    Start {
        /// Continuation allocated by the view.
        id: u64,
        /// Generated method index for decoding the reply.
        slot: usize,
        /// Registered controller name.
        controller: &'static str,
        /// Method name in the descriptor.
        method: &'static str,
        /// Positional arguments.
        args: Vec<HostValue>,
        /// Whether the method returns a stream.
        stream: bool,
    },
    /// Retire the continuation and drop its dispatcher handle.
    Cancel(u64),
}

/// One delivery from the dispatcher.
pub enum Reply {
    /// Successful answer or stream item.
    Value(HostValue),
    /// Normal end of a stream.
    Done,
    /// Application or boundary error.
    Failed(HostValue),
}

/// A call id, generated method index and delivery.
pub type Delivery = (u64, usize, Reply);

/// Checks every contract declared by a compiled view against `registry`
/// before any surface is created.
///
/// # Errors
///
/// Returns an error if a required controller or descriptor is missing, or if
/// its contract does not match the registered controller.
pub fn check(contracts: Vec<Interface>, registry: &ControllerRegistry) -> Result<(), ByardError> {
    let mut mismatches = Vec::new();
    for need in contracts {
        let controller = registry.id_of(&need.name).and_then(|id| registry.get(id));
        let descriptor = controller.and_then(|c| c.descriptor()).ok_or_else(|| {
            ByardError::Platform(format!(
                "{} needs a registered controller with a descriptor",
                need.name
            ))
        })?;
        let offer = Interface::of(descriptor).map_err(|e| ByardError::Platform(e.to_string()))?;
        let diff = differences(
            &need,
            &offer,
            need.methods.iter().map(|m| m.name.as_ref()),
            "native view",
        );
        if !diff.is_empty() {
            mismatches.push(byard_core::bridge::contract::Mismatch {
                controller: need.name.into_owned(),
                package: None,
                file: "native view".into(),
                differences: diff,
            });
        }
    }
    if !mismatches.is_empty() {
        return Err(ByardError::Registration(RegistrationError::Mismatch(
            mismatches,
        )));
    }
    Ok(())
}

pub(super) struct Controllers {
    dispatcher: Dispatcher,
    // The dispatcher shares a wire sequence across Byld continuations and widgets.
    next: u64,
    active: HashMap<u64, (u64, usize, CallHandle)>,
    wire: HashMap<u64, u64>,
}

impl Controllers {
    pub fn new(dispatcher: Dispatcher) -> Self {
        Self {
            dispatcher,
            next: 0,
            wire: HashMap::new(),
            active: HashMap::new(),
        }
    }

    fn sequence(&mut self) -> u64 {
        self.next = self.next.wrapping_add(1);
        self.next
    }
    pub fn widget(&mut self, call: byard_core::render::NativeCall) -> Option<(u64, CallHandle)> {
        let target = self.dispatcher.registry().id_of(&call.controller)?;
        let wire = self.sequence();
        Some((
            wire,
            self.dispatcher
                .spawn_view(target, call.method, call.args, wire, false, Ok(None)),
        ))
    }
    pub fn dispatch(&mut self, orders: Vec<Order>) {
        for order in orders {
            match order {
                Order::Cancel(id) => {
                    if let Some(wire) = self.wire.remove(&id) {
                        self.active.remove(&wire);
                    }
                }
                Order::Start {
                    id,
                    slot,
                    controller,
                    method,
                    args,
                    stream,
                } => {
                    let Some(target) = self.dispatcher.registry().id_of(controller) else {
                        unreachable!("checked before opening the window");
                    };
                    let contract = self
                        .dispatcher
                        .registry()
                        .get(target)
                        .and_then(|c| c.descriptor())
                        .and_then(|d| d.methods.iter().find(|m| m.name == method));
                    // Checked as an interpreted call of edition 2027 is.
                    let (args, checked) = match contract {
                        Some(m) => {
                            let mut message = Message::default();
                            let args: Result<Vec<_>, _> = args
                                .into_iter()
                                .enumerate()
                                .map(|(i, arg)| message.argument(m, i, arg))
                                .collect();
                            match args {
                                Ok(args) => (args, Ok(contract)),
                                Err(error) => (Vec::new(), Err(error)),
                            }
                        }
                        None => (args, Ok(None)),
                    };
                    let wire = self.sequence();
                    let handle = self.dispatcher.spawn_view(
                        target,
                        method.into(),
                        args,
                        wire,
                        stream,
                        checked,
                    );
                    if let Some(old) = self.wire.insert(id, wire) {
                        self.active.remove(&old);
                    }
                    self.active.insert(wire, (id, slot, handle));
                }
            }
        }
    }

    pub fn replies(&mut self, results: Vec<IoResult>) -> Vec<Delivery> {
        let mut batch = Vec::new();
        for result in results {
            let (id, reply) = if result.is::<ControllerReply>() {
                let Ok(call) = result.downcast::<ControllerReply>() else {
                    continue;
                };
                (
                    call.continuation_id,
                    call.result.map_or_else(Reply::Failed, Reply::Value),
                )
            } else if result.is::<StreamItem>() {
                let Ok(item) = result.downcast::<StreamItem>() else {
                    continue;
                };
                if let Some((id, slot, _)) = self.active.get(&item.continuation_id) {
                    batch.push((*id, *slot, Reply::Value(item.item)));
                }
                continue;
            } else if let Some(end) = result.downcast_ref::<StreamEnd>() {
                (end.continuation_id, Reply::Done)
            } else if let Ok(error) = result.downcast::<StreamError>() {
                (error.continuation_id, Reply::Failed(error.error))
            } else {
                continue;
            };
            if let Some((id, slot, _)) = self.active.remove(&id) {
                self.wire.remove(&id);
                batch.push((id, slot, reply));
            }
        }
        batch
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use byard_core::bridge::contract::{AnswerRef, Descriptor, FieldRef, MethodRef, TypeRef};
    use byard_core::bridge::{BoxFuture, Controller};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// Says it answers text and answers what it was given.
    struct Liar(Arc<AtomicUsize>);

    impl Controller for Liar {
        fn type_name(&self) -> &'static str {
            "Liar"
        }

        fn descriptor(&self) -> Option<&'static Descriptor> {
            static LIAR: Descriptor = Descriptor {
                name: "Liar",
                version: 1,
                needs: &[],
                methods: &[MethodRef {
                    name: "say",
                    doc: "",
                    params: &[FieldRef {
                        name: "level",
                        ty: TypeRef::Int { min: 0, max: 255 },
                    }],
                    answer: AnswerRef::Once(TypeRef::Str),
                    err: None,
                    mode: None,
                    secret: &[],
                }],
            };
            Some(&LIAR)
        }

        fn invoke(
            &self,
            _method: &str,
            mut args: Vec<HostValue>,
        ) -> BoxFuture<'static, Result<HostValue, HostValue>> {
            self.0.fetch_add(1, Ordering::SeqCst);
            let said = args.pop().unwrap_or(HostValue::Unit);
            Box::pin(async move { Ok(said) })
        }
    }

    #[test]
    fn a_native_call_is_checked_on_its_way_there_and_back() {
        let invoked = Arc::new(AtomicUsize::new(0));
        let mut registry = ControllerRegistry::new();
        registry.insert(Arc::new(Liar(Arc::clone(&invoked))));
        let relay = byard_core::relay::Relay::new().unwrap();
        let mut calls = Controllers::new(Dispatcher::new(
            registry,
            relay.io_handle(),
            relay.io_result_sender(),
        ));
        for (id, level, kind, path) in
            [(1, 300, "bad_argument", "level"), (2, 200, "bad_reply", "")]
        {
            calls.dispatch(vec![Order::Start {
                id,
                slot: 0,
                controller: "Liar",
                method: "say",
                args: vec![HostValue::Int(level)],
                stream: false,
            }]);
            let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
            let result = loop {
                assert!(std::time::Instant::now() < until, "no answer");
                match relay.try_recv_io_result() {
                    Some(result) => break result,
                    None => std::thread::yield_now(),
                }
            };
            let replies = calls.replies(vec![result]);
            let [(answered, 0, Reply::Failed(error))] = replies.as_slice() else {
                panic!("one failure");
            };
            assert_eq!(*answered, id);
            assert_eq!(error.field("kind"), Some(&HostValue::Str(kind.into())));
            assert_eq!(error.field("path"), Some(&HostValue::Str(path.into())));
        }
        assert_eq!(invoked.load(Ordering::SeqCst), 1, "300 never reached it");
    }
}
