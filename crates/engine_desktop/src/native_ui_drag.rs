//! Device-only ownership and a bounded ordered queue for shared drag transitions.
use engine_core::InputMessage;
use engine_features::{UiDragCommand, UiDragState, UiLayoutReport, ui_drag_transition};
use std::collections::VecDeque;

// Reserve one terminal cancellation beside normal observations. The remaining
// transport capacity belongs to widgets and NativeInput's capture-reset message.
const MAX_NORMAL_MESSAGES: usize = 15;
const MAX_NORMAL_BYTES: usize = 8 * 1024;
const MAX_CANCEL_BYTES: usize = 4 * 1024;

#[derive(Default)]
pub(super) struct Drag {
    state: UiDragState,
    pub feedback: Option<engine_features::UiDragFeedback>,
    tap: Option<String>,
    pending: VecDeque<InputMessage>,
    bytes: usize,
    motion: Option<(String, [f32; 2])>,
    blocked: bool,
    last_drain_tick: Option<u64>,
}

fn message_bytes(message: &InputMessage) -> usize {
    serde_json::to_vec(message)
        .expect("Shared drag output contains serializable finite JSON")
        .len()
}

impl Drag {
    pub fn take_tap(&mut self) -> Option<String> {
        self.tap.take()
    }

    pub fn captured(&self) -> bool {
        self.state.source.is_some()
    }

    pub fn source(&self) -> Option<&String> {
        self.state.source.as_ref()
    }

    pub fn pointer(&self) -> Option<&str> {
        self.state.pointer.as_deref()
    }

    pub fn synchronize(&mut self, report: &UiLayoutReport, tick: u64) {
        // A drained observation may still be held by the caller before step().
        // Only an advanced world can establish its committed source revision.
        if self.pending.is_empty() && self.last_drain_tick.is_none_or(|drained| tick > drained) {
            self.apply(report, UiDragCommand::Synchronize);
        }
    }

    pub fn soft_cancel(&mut self, report: &UiLayoutReport) {
        // Blur must not turn an unsubmitted device point into a fresh drag.
        self.motion = None;
        self.apply(report, UiDragCommand::Cancel);
    }

    pub fn command(&mut self, report: &UiLayoutReport, command: UiDragCommand) {
        match command {
            UiDragCommand::Move { pointer, point } => {
                if self.pointer() == Some(pointer.as_str()) {
                    self.motion = Some((pointer, point));
                }
            }
            UiDragCommand::Down { .. } if self.blocked => {}
            UiDragCommand::Up { .. } | UiDragCommand::Cancel => {
                self.flush(report);
                self.apply(report, command);
            }
            _ => self.apply(report, command),
        }
    }

    pub fn flush(&mut self, report: &UiLayoutReport) {
        if let Some((pointer, point)) = self.motion.take() {
            self.apply(report, UiDragCommand::Move { pointer, point });
        }
    }

    fn apply(&mut self, report: &UiLayoutReport, command: UiDragCommand) {
        self.tap = None;
        let released = matches!(command, UiDragCommand::Up {ref pointer, ..} if self.pointer() == Some(pointer.as_str()));
        let mut candidate = self.state.clone();
        let output = ui_drag_transition(report, &mut candidate, command);
        let bytes: usize = output.messages.iter().map(message_bytes).sum();
        if self.pending.len() + output.messages.len() > MAX_NORMAL_MESSAGES
            || self.bytes + bytes > MAX_NORMAL_BYTES
        {
            // The prospective transition is pure. Cancel the original state so
            // the queued prefix retains a terminal event and coherent revisions.
            let cancelled = ui_drag_transition(report, &mut self.state, UiDragCommand::Cancel);
            let cancel_bytes: usize = cancelled.messages.iter().map(message_bytes).sum();
            assert!(cancelled.messages.len() <= 1 && cancel_bytes <= MAX_CANCEL_BYTES);
            self.feedback = cancelled.feedback;
            self.bytes += cancel_bytes;
            self.pending.extend(cancelled.messages);
            self.motion = None;
            self.blocked = true;
        } else {
            if released && output.events.is_empty() && candidate.source.is_none() {
                self.tap = self.state.source.clone();
            }
            self.feedback = output.feedback;
            self.state = candidate;
            self.bytes += bytes;
            self.pending.extend(output.messages);
        }
        if !self.captured() {
            self.motion = None;
        }
    }

    pub fn messages(&mut self, report: &UiLayoutReport, tick: u64) -> Vec<InputMessage> {
        self.flush(report);
        let messages: Vec<_> = self.pending.drain(..).collect();
        if !messages.is_empty() {
            self.last_drain_tick = Some(tick);
        }
        self.bytes = 0;
        self.blocked = false;
        messages
    }
}
