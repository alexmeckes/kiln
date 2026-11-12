//! Every integration-test file of this crate that shares one binary (EN-17): one module per
//! file, so the workspace links one executable per crate instead of one per file. Each file keeps
//! its own copy of the support modules it declares. `mobile_abi` stays a separate [[test]] in
//! Cargo.toml.

#[path = "lab_feature_parity.rs"]
pub mod lab_feature_parity;

#[path = "mobile_device_loss.rs"]
pub mod mobile_device_loss;

#[path = "mobile_saves.rs"]
pub mod mobile_saves;

#[path = "mobile_presentation_faults.rs"]
pub mod mobile_presentation_faults;
