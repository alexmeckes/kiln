//! Shared fixture: the generic idle-game-shaped manifest and a builder with the plugin
//! (both live in `examples/support/lanes.rs`, which the parity example also uses).
#![allow(dead_code)]
#[path = "../../examples/support/lanes.rs"]
pub mod lanes;
pub use lanes::*;

use engine_core::{Engine, InputMessage};
use engine_platform::state::{PlatformState, Receipt, RequestRecord, RequestState};
use engine_platform::wire::{HostMessage, Outcome, ReceiptCode};
use uuid::Uuid;

pub const SESSION: Uuid = Uuid::from_u128(0x5e55_1011);
pub const INSTANCE: Uuid = Uuid::from_u128(0x1457_a0ce);

/// Step with `messages` and the pressed `actions`; the step must succeed.
pub fn step(engine: &mut Engine, messages: Vec<InputMessage>, actions: &[&str]) {
    engine
        .step(input(messages, actions))
        .unwrap_or_else(|error| panic!("step failed: {error}"));
}

pub fn send(engine: &mut Engine, session: Uuid, message: &HostMessage) {
    step(engine, vec![lanes::message(message, session, None)], &[]);
}

pub fn open_session(engine: &mut Engine) {
    send(
        engine,
        SESSION,
        &HostMessage::Session(session_info(INSTANCE, &[])),
    );
}

pub fn platform(engine: &Engine) -> &PlatformState {
    state(engine)
}

pub fn last_receipt(engine: &Engine) -> Option<&Receipt> {
    state(engine).receipts.ring.last()
}

pub fn receipt_codes(engine: &Engine) -> Vec<ReceiptCode> {
    state(engine).receipts.ring.iter().map(|r| r.code).collect()
}

pub fn record(engine: &Engine, id: u64) -> Option<&RequestRecord> {
    state(engine).requests.records.get(&id)
}

/// The outcome of a finished record.
pub fn outcome(engine: &Engine, id: u64) -> Option<&Outcome> {
    match &record(engine, id)?.state {
        RequestState::Done { outcome } => Some(outcome),
        RequestState::Pending => None,
    }
}

pub fn driver_log(engine: &Engine) -> Vec<String> {
    engine
        .world()
        .resource::<lanes::Driver>()
        .map(|driver| driver.log.clone())
        .unwrap_or_default()
}
