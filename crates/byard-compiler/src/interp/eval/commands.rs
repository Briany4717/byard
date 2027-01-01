//! Commands on a native view: `page.goBack()` (RFC-0070 §4).
//!
//! A native view is driven by props (state in) and reports through events
//! (state out). A command is the third direction: a method byld calls on the
//! element by its `as` name, which may take arguments and return an answer.
//!
//! # Where a name comes from
//!
//! `declare_state_names` already binds every `as name` in a view body to an
//! element identity in the environment (`@name`), so a state block written
//! before its element can name it. A command call resolves the receiver
//! through that same binding and then through [`command_targets`], which
//! records what the element is: a native view's registered name, and the slot
//! its instance lives in once it is lowered.
//!
//! # Why the call is only queued
//!
//! An action can run during the render walk (a mount effect), and a command
//! takes `&mut self` on a view that walk is drawing. So the action lowers the
//! arguments, captures what its arms will read, and pushes a
//! [`PendingCommand`]; [`Interpreter::drain_commands`] runs them from `tick`,
//! before the pull, when nothing is borrowed. That is also why the reply can be
//! applied in the same tick: the arm runs before the reactive graph is read.

use std::cell::RefCell;
use std::rc::Rc;

use byard_core::bridge::HostValue;

use crate::diagnostics::{CompileError, Span};
use crate::interp::env::Value;
use crate::parser::ast::{Arg, Expr, ResultArm};
use crate::symbol::Symbol;

use super::controller::{CallArms, capture_arm_values};
use super::{Interpreter, Lowered};

/// How many commands one drain runs before leaving the rest for the next
/// tick. A command's arm may call another command; a bound keeps an arm that
/// always does so from hanging the logic thread, and a normal program never
/// comes near it.
const COMMANDS_PER_DRAIN: usize = 1024;

/// One native view an `as` name can reach, recorded when its element is
/// declared or lowered.
#[derive(Clone, Debug)]
pub(super) struct CommandTarget {
    /// The command vocabulary is known even before a conditional view mounts.
    pub(super) declaration: Option<crate::resolve::ViewDeclaration>,
    /// The element name written there: a native view's registered name.
    pub(super) view: Symbol,
    /// The live view's slot, once the element has been lowered.
    pub(super) slot: Option<usize>,
    /// The view table's generation when the slot was recorded, so a name held
    /// across a re-lower finds the door closed rather than another widget.
    pub(super) generation: u64,
}

/// A command raised by an action and not yet run.
pub(super) struct PendingCommand {
    /// The named element, whose slot is looked up as the command runs: a branch
    /// may have shown it since the action was lowered.
    pub(super) uid: u32,
    /// The generation the element belonged to.
    pub(super) generation: u64,
    /// The element's name, for the `not_mounted` message.
    pub(super) view: Symbol,
    /// The byld command name.
    pub(super) method: String,
    /// Arguments, already converted to the boundary type.
    pub(super) args: Vec<HostValue>,
    /// The arms to resume into, or `None` for fire-and-forget.
    pub(super) arms: Option<Rc<RefCell<CallArms>>>,
    /// The effect that owns this command, if it was raised from one.
    pub(super) owner: Option<usize>,
    /// The call site, for diagnostics.
    pub(super) span: Span,
    /// What the enclosing parameters were when the call was placed, for its
    /// arms to read.
    pub(super) captured: Vec<(Symbol, Value)>,
}

impl Interpreter {
    /// Lowers `name.method(args)` when `name` is an `as` name of a native
    /// view, with optional result arms (RFC-0070 §4). Returns `None` when the
    /// receiver is not one, so the caller falls through to the ordinary
    /// member-call paths.
    ///
    /// `payload_name` is the payload of the action the call is written in,
    /// read by the arguments as by any other expression there.
    pub(super) fn lower_command_call(
        &mut self,
        callee: &Expr,
        args: &[Arg],
        payload_name: Option<&Symbol>,
        ok: Option<&ResultArm>,
        err: Option<&ResultArm>,
        span: Span,
    ) -> Option<Lowered> {
        let Expr::Member {
            base,
            field,
            span: field_span,
        } = callee
        else {
            return None;
        };
        let Expr::Ident(receiver, _) = base.as_ref() else {
            return None;
        };
        // A variable of the same name is a value, and its method call is the
        // ordinary one: an element's name is a name, not a new namespace.
        if self.env.lookup(receiver).is_some() {
            return None;
        }
        let anchor = Symbol::intern(&format!("@{}", receiver.as_str()));
        let uid = match self.env.lookup(&anchor) {
            Some(Value::Int(uid)) => u32::try_from(*uid).ok()?,
            _ => return None,
        };
        let target = self.command_targets.get(&uid).cloned()?;

        // A command is an effect, like a controller call: it may run only
        // from an action, never from a value a pull re-reads.
        if self.bridge.action_depth == 0 {
            self.errors.push(CompileError::EffectInPureContext {
                span,
                context: "a value position".to_string(),
            });
            return Some(Box::new(|_| Value::Unit));
        }

        let view = target.view.as_str().to_string();
        let method = field.as_str().to_string();
        let Some(contract) =
            super::intrinsics::Contract::resolve(&view, target.declaration.as_ref())
        else {
            self.errors.push(CompileError::NotACommandTarget {
                span: *field_span,
                name: receiver.as_str().to_string(),
                element: view,
            });
            return Some(Box::new(|_| Value::Unit));
        };
        let is_platform = contract.platform();
        let Some((_, expected_args)) = contract.commands().find(|(name, _)| *name == method) else {
            let hint =
                crate::util::closest_match(&method, contract.commands().map(|(name, _)| name))
                    .map(str::to_string);
            self.errors.push(CompileError::UnknownCommand {
                span: *field_span,
                view,
                name: method,
                hint,
            });
            return Some(Box::new(|_| Value::Unit));
        };

        if is_platform && (ok.is_some() || err.is_some()) {
            self.errors.push(CompileError::PlatformCommandHasNoReply {
                span,
                view: view.clone(),
                command: method.clone(),
            });
        }

        if args.len() != expected_args.len() {
            self.errors.push(CompileError::ArityMismatch {
                span,
                name: format!("{}.{}", receiver.as_str(), field.as_str()),
                expected: expected_args.len(),
                found: args.len(),
            });
        }
        for (arg, expected) in args.iter().zip(expected_args) {
            let wanted = super::intrinsics::native_value_type(*expected);
            if let Some(CompileError::AttributeTypeMismatch {
                span,
                expected: says,
            }) = super::intrinsics::check_value_type(wanted, &arg.value)
            {
                self.errors.push(CompileError::CommandArgumentTypeMismatch {
                    span,
                    view: view.clone(),
                    command: method.clone(),
                    expected: says,
                });
            }
        }

        if is_platform {
            return Some(self.lower_platform_command(receiver, method, args, payload_name, span));
        }

        let mut arg_computes: Vec<Lowered> = args
            .iter()
            .map(|a| self.lower_expr(&a.value, payload_name))
            .collect();
        let (arms, capture) = self.lower_result_arms(super::controller::WrittenArms {
            ok,
            err,
            ..Default::default()
        });
        let queue = Rc::clone(&self.command_queue);
        let diagnostics = Rc::clone(&self.bridge.diagnostics);
        let running_effect = Rc::clone(&self.bridge.running_effect);
        let generation = target.generation;
        let target_view = target.view;
        Some(Box::new(move |ctx| {
            let mut host_args = Vec::with_capacity(arg_computes.len());
            for compute in &mut arg_computes {
                let value = compute(ctx);
                let Some(host) = super::bridge::value_to_host(&value) else {
                    // The boundary carries data only, as it does for a
                    // controller: a signal or callback is abandoned, not sent
                    // as `Unit` the command never asked for.
                    diagnostics
                        .borrow_mut()
                        .push(CompileError::NonDataCommandArg {
                            span,
                            command: method.clone(),
                        });
                    return Value::Unit;
                };
                host_args.push(host);
            }
            let captured = capture_arm_values(ctx, &capture);
            queue.borrow_mut().push(PendingCommand {
                uid,
                generation,
                view: target_view.clone(),
                method: method.clone(),
                args: host_args,
                arms: arms.clone(),
                owner: running_effect.get(),
                span,
                captured,
            });
            Value::Unit
        }))
    }

    /// Runs the commands actions raised since the last drain (RFC-0070 §4).
    ///
    /// Called from [`tick`](Interpreter::tick) before the pull, so an arm's
    /// writes are part of the tick that applied them, and from
    /// [`apply_io_results`](Interpreter::apply_io_results), whose arms may
    /// raise one in turn.
    ///
    /// Under `byard check` nothing runs: the call was lowered and checked
    /// against the declaration, and the stand-in has no view behind it.
    pub(super) fn drain_commands(&mut self) {
        if self.expanded_calls.is_some() {
            self.command_queue.borrow_mut().clear();
            return;
        }
        for _ in 0..COMMANDS_PER_DRAIN {
            let pending: Vec<PendingCommand> =
                std::mem::take(&mut *self.command_queue.borrow_mut());
            if pending.is_empty() {
                break;
            }
            for command in pending {
                let continuation = command.arms.map(|arms| {
                    self.bridge.open(
                        arms,
                        super::controller::CallOrigin::command(command.owner, command.span),
                        false,
                        command.captured.clone(),
                    )
                });
                let answer = match self.mounted_view(command.uid, command.generation) {
                    // Between frames the view is idle and owned, so `&mut self`
                    // is sound without a lock.
                    Some(entry) => entry.view.invoke_command(&command.method, command.args),
                    // Its `when` turned it off, it never lowered, or the tree
                    // was lowered again under the name: an ordinary answer the
                    // `err` arm reads, never a panic.
                    None => Err(not_mounted(&command.view, &command.method)),
                };
                if let Some(id) = continuation {
                    self.resume(id, answer);
                }
            }
        }
    }

    /// The live view of the element `uid`, when a surface drew it last.
    fn mounted_view(&mut self, uid: u32, generation: u64) -> Option<&mut super::NativeEntry> {
        if self.native_generation != generation {
            return None;
        }
        let slot = self.command_targets.get(&uid)?.slot?;
        let drawn =
            |targets: &[super::wiring::NativeTarget]| targets.iter().any(|t| t.slot == slot);
        // Between frames every window's targets are its own, and the ones here
        // are those of the window of a program that opens none.
        let shown = drawn(&self.native_targets)
            || self.surfaces.as_ref().is_some_and(|surfaces| {
                let states = surfaces.live.iter().filter_map(|live| live.state.as_ref());
                states.into_iter().any(|state| drawn(&state.native_targets))
            });
        self.native_views.get_mut(slot)?.as_mut().filter(|_| shown)
    }
}

/// The `err` payload of a command whose element is not mounted: a record with
/// `kind` and `message`, as a controller error is read.
fn not_mounted(view: &Symbol, method: &str) -> HostValue {
    HostValue::Record(vec![
        (
            "kind".to_string(),
            HostValue::Str("not_mounted".to_string()),
        ),
        (
            "message".to_string(),
            HostValue::Str(format!(
                "`{}.{method}()`: the element is not mounted",
                view.as_str()
            )),
        ),
    ])
}
