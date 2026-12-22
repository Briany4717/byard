//! Adapter between a compiled view and the engine's controller dispatcher.
use super::View;
use byard_core::bridge::{
    CallHandle, ControllerRegistry, ControllerReply, Dispatcher, HostValue, StreamEnd, StreamError,
    StreamItem,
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

pub(super) fn check(view: &impl View, registry: &ControllerRegistry) -> Result<(), ByardError> {
    let mut mismatches = Vec::new();
    for need in view.contracts() {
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
    active: HashMap<u64, (usize, CallHandle)>,
}

impl Controllers {
    pub fn new(dispatcher: Dispatcher) -> Self {
        Self {
            dispatcher,
            active: HashMap::new(),
        }
    }

    pub fn dispatch(&mut self, orders: Vec<Order>) {
        for order in orders {
            match order {
                Order::Cancel(id) => {
                    self.active.remove(&id);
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
                    let handle = if stream {
                        self.dispatcher
                            .spawn_stream(target, method.into(), args, id)
                    } else {
                        self.dispatcher.spawn_call(target, method, args, id)
                    };
                    self.active.insert(id, (slot, handle));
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
                if let Some((slot, _)) = self.active.get(&item.continuation_id) {
                    batch.push((item.continuation_id, *slot, Reply::Value(item.item)));
                }
                continue;
            } else if let Some(end) = result.downcast_ref::<StreamEnd>() {
                (end.continuation_id, Reply::Done)
            } else if let Ok(error) = result.downcast::<StreamError>() {
                (error.continuation_id, Reply::Failed(error.error))
            } else {
                continue;
            };
            if let Some((slot, _)) = self.active.remove(&id) {
                batch.push((id, slot, reply));
            }
        }
        batch
    }
}
