//! The phone-side `engine profile` (SPK-3; spikes.md section 3.5): a `headless_profile` request
//! names a scenario file, and `Lab::run_headless` runs it here instead of opening the event loop.
//!
//! The scenario and its tape are pushed files checked by sha256 (`lab_core::verify_input_file`).
//! Everything that can run on any host (parsing, the reference, warm-up and measured runs, the
//! statistics) is `lab_tape::HeadlessScenario::execute`; this file only builds the fresh
//! simulations from the exported package. No window, renderer, audio or input device is opened,
//! and nothing here starts a clock a tick can see.
use crate::{
    Result, VerifiedPackage,
    lab_core::{self, LabScenario},
    lab_tape::{HeadlessOutcome, HeadlessScenario, InputTape},
    native::PlayerRuntime,
};
use engine_core::{TickProfile, ValidationPolicy};
use std::path::Path;

/// Run the scenario `request` names (in the lab directory `dir`) against `package`. `validation`
/// is the policy of the measured runs. `on_tick`
/// sees every measured tick. An `Err` is the report's `error` code and message.
pub(super) fn run(
    dir: &Path,
    scenario: &LabScenario,
    package: &VerifiedPackage,
    validation: ValidationPolicy,
    on_tick: impl FnMut(&TickProfile),
) -> Result<HeadlessOutcome> {
    let bytes = lab_core::verify_input_file(dir, &scenario.path, &scenario.sha256, "scenario")?;
    let parsed =
        HeadlessScenario::parse(&bytes).map_err(|error| format!("scenario_invalid: {error}"))?;
    let tape = match &parsed.tape {
        Some(tape) => {
            let bytes = lab_core::verify_input_file(dir, &tape.path, &tape.sha256, "tape")?;
            Some(InputTape::parse(&bytes).map_err(|error| format!("tape_invalid: {error}"))?)
        }
        None => None,
    };
    parsed
        .execute(
            tape.as_ref(),
            validation,
            || match PlayerRuntime::from_package_seeded(package, parsed.seed)? {
                PlayerRuntime::Scene(simulation) => Ok(*simulation),
                PlayerRuntime::World(_) | PlayerRuntime::Coop(_) | PlayerRuntime::UdpCoop(_) => {
                    Err("headless_profile supports single scenes".into())
                }
            },
            on_tick,
        )
        .map_err(|error| format!("headless_profile_failed: {error}"))
}
