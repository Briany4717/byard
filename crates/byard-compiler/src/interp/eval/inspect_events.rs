//! What the interpreter tells an inspect tool that watches telemetry
//! (RFC-0077 §6): each place the program faulted at, and each reload.
//!
//! Both wait on the channel's telemetry flag: while no tool watches it, a
//! fault and a reload cost one relaxed load more than they did, and nothing
//! is built for the tool.

use byard_core::time::Instant;
use std::sync::OnceLock;

use byard_core::inspect::telemetry::{clock_ms, note_reload};
use byard_core::inspect::{Answer, FaultEvent, ReloadEvent};
use byard_core::telemetry::{AttributedScope, Owner, ScopeId, attributed_scope, scope_id};

use super::Interpreter;
use crate::diagnostics::CompileError;
use crate::interp::reload::{ReloadKind, diff_view};
use crate::parser::ast::ViewDecl;

/// Times what the interpreter does for an attached tool as `inspect.logic`,
/// attributed to [`Owner::Inspect`], so the app's own figures never include
/// it (RFC-0030's erratum on self-accounting, RFC-0077 §6). Opened only where
/// there is work for a tool, never on a frame no tool asked anything of.
pub(super) fn tool_scope() -> AttributedScope {
    static SCOPE: OnceLock<ScopeId> = OnceLock::new();
    attributed_scope(
        *SCOPE.get_or_init(|| scope_id("inspect.logic")),
        Owner::Inspect,
    )
}

/// What a tool that watches telemetry has been told.
#[derive(Debug, Default)]
pub(super) struct Told {
    /// Whether a tool watched when faults were last taken, to see one start
    /// watching.
    watched: bool,
}

/// How a reload was applied, as its host knows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AppliedReload {
    /// When applying it began.
    pub started: Instant,
    /// Whether it waited for a press to end.
    pub deferred: bool,
}

/// Hands `faults` to the server, each with where it is written.
fn send_faults(
    channel: &byard_core::inspect::InspectChannel,
    inspect: &super::inspect::Inspect,
    faults: &[CompileError],
) {
    let at_ms = clock_ms();
    for fault in faults {
        channel.answer(Answer::Fault(Box::new(FaultEvent {
            at_ms,
            message: fault.headline(),
            kind: fault.kind().to_owned(),
            span: Some(inspect.locate(fault.span())),
        })));
    }
}

impl Interpreter {
    /// Sends each of `faults`, just taken, to a tool that watches telemetry.
    /// A tool that has just started watching is first told every fault told
    /// since the program was last replaced, so a place that faulted before
    /// it looked is not lost to it.
    pub(super) fn inspect_send_faults(&mut self, faults: &[CompileError]) {
        let Some(channel) = self.inspect.channel.as_ref() else {
            return;
        };
        let watched = channel.telemetry().is_watched();
        let started = watched && !self.inspect.events.watched;
        self.inspect.events.watched = watched;
        if started {
            let _owned = tool_scope();
            self.faults
                .with_told(|told| send_faults(channel, &self.inspect, told));
        } else if watched && !faults.is_empty() {
            let _owned = tool_scope();
            send_faults(channel, &self.inspect, faults);
        }
    }

    /// Tells a tool that watches telemetry that the program went from `old`
    /// to `new`: which views changed, the files they are written in, whether
    /// any was mounted again, and how long applying it took. Call it once the
    /// reload is applied, and after [`set_inspect_sources`] gave the new
    /// program's files. Nothing is worked out while no tool watches.
    ///
    /// [`set_inspect_sources`]: Self::set_inspect_sources
    pub fn inspect_note_reload(&self, old: &[ViewDecl], new: &[ViewDecl], applied: AppliedReload) {
        let Some(channel) = self.inspect.channel.as_ref() else {
            return;
        };
        note_reload(channel, || {
            let _owned = tool_scope();
            self.reload_event(old, new, applied)
        });
    }

    fn reload_event(
        &self,
        old: &[ViewDecl],
        new: &[ViewDecl],
        applied: AppliedReload,
    ) -> ReloadEvent {
        let mut event = ReloadEvent {
            at_ms: clock_ms(),
            deferred: applied.deferred,
            apply_us: u64::try_from(applied.started.elapsed().as_micros()).unwrap_or(u64::MAX),
            ..ReloadEvent::default()
        };
        for view in new {
            let changed = match old.iter().find(|v| v.name == view.name) {
                Some(before) if before == view => continue,
                Some(before) => diff_view(before, view) == ReloadKind::StructureIncompatible,
                None => true,
            };
            event.remount |= changed;
            self.note_view(&mut event, view);
        }
        for view in old {
            if !new.iter().any(|v| v.name == view.name) {
                event.remount = true;
                event.views.push(view.name.as_str().to_owned());
            }
        }
        event
    }

    /// Adds `view` and the file it is written in to `event`.
    fn note_view(&self, event: &mut ReloadEvent, view: &ViewDecl) {
        event.views.push(view.name.as_str().to_owned());
        let at = self.inspect.locate(view.span);
        if let Some(file) = self.inspect.file_path(at.file)
            && !event.files.iter().any(|f| f == file)
        {
            event.files.push(file.to_owned());
        }
    }
}
