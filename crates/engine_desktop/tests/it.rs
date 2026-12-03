//! Every integration-test file of this crate that shares one binary (EN-17): one module per
//! file, so the workspace links one executable per crate instead of one per file. Each file keeps
//! its own copy of the support modules it declares. `mobile_abi` stays a separate [[test]] in
//! Cargo.toml.

#[path = "lab_feature_parity.rs"]
pub mod lab_feature_parity;

#[path = "mobile_device_loss.rs"]
pub mod mobile_device_loss;

// REL-9a: `last-fault.json`; it needs no lab request.
#[path = "mobile_crash.rs"]
pub mod mobile_crash;

#[path = "mobile_platform_audit.rs"]
pub mod mobile_platform_audit;

#[path = "mobile_saves.rs"]
pub mod mobile_saves;

// REL-5: the lab injection it drives is compiled out of store builds, so the module needs `lab`.
#[cfg(feature = "lab")]
#[path = "mobile_presentation_faults.rs"]
pub mod mobile_presentation_faults;

// EN-34: lab requests and their reports exist only in lab builds.
#[cfg(feature = "lab")]
#[path = "lab_pacing.rs"]
pub mod lab_pacing;

// EN-35: launch and resume pacing; it needs no lab request.
#[path = "launch_pacing.rs"]
pub mod launch_pacing;
