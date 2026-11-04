//! D9 lane composition and measurement.
//!
//! The platform batch is appended after whatever actions and kernel messages the input
//! already holds and before any UI adapter, at most `budget_messages` (at most 8)
//! messages and 16 KiB of payload. Payload is measured the way `InputState::validate`
//! measures it (`serde_json::to_vec` of each payload), and every append is checked with
//! `validate` itself, so the batch can never make the lane invalid (I11): on mobile a
//! failed step ends the run. A message that `validate` rejects on its own is `Never`,
//! never `Full`, so it cannot block the lane.
use engine_core::{InputMessage, InputState};

/// Platform messages per step, hard cap.
pub const MAX_PLATFORM_MESSAGES: usize = 8;
/// Platform payload per step.
pub const MAX_PLATFORM_BYTES: usize = 16 * 1024;

/// What happened to an offered message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Offer {
    /// Appended.
    Taken,
    /// Does not fit this step; offer it again next step.
    Full,
    /// Could never fit: over the payload bound, or invalid for `InputState::validate`
    /// on its own (a number outside the JS-safe range, a bad channel or entity); drop it.
    Never,
}

pub struct Lane<'a> {
    input: &'a mut InputState,
    max_messages: usize,
    messages: usize,
    bytes: usize,
}

fn payload_bytes(message: &InputMessage) -> usize {
    serde_json::to_vec(&message.payload).map_or(usize::MAX, |bytes| bytes.len())
}

impl<'a> Lane<'a> {
    pub fn new(input: &'a mut InputState, budget_messages: u8) -> Self {
        Self {
            input,
            max_messages: usize::from(budget_messages).min(MAX_PLATFORM_MESSAGES),
            messages: 0,
            bytes: 0,
        }
    }
    pub fn appended(&self) -> usize {
        self.messages
    }
    pub fn offer(&mut self, message: InputMessage) -> Offer {
        let bytes = payload_bytes(&message);
        if bytes > MAX_PLATFORM_BYTES {
            return Offer::Never;
        }
        if self.messages >= self.max_messages || self.bytes + bytes > MAX_PLATFORM_BYTES {
            return Offer::Full;
        }
        self.input.messages.push(message);
        if self.input.validate().is_err() {
            let message = self.input.messages.pop();
            // Full only when the rest of the input is what it does not fit beside; a
            // message that fails on its own would head the outbox forever.
            let alone = InputState {
                actions: Default::default(),
                messages: message.into_iter().collect(),
            };
            return if alone.validate().is_err() {
                Offer::Never
            } else {
                Offer::Full
            };
        }
        self.messages += 1;
        self.bytes += bytes;
        Offer::Taken
    }
}
