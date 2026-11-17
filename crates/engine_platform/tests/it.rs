//! Every integration-test file of this crate, built as one test binary (EN-17): one
//! module per file, so the workspace links one executable per crate instead of one per
//! file. Each file keeps its own copy of the support modules it declares, as it did as
//! its own crate. Files that must stay separate binaries are the other [[test]]s in Cargo.toml.
#![allow(clippy::duplicate_mod)]

#[path = "admission.rs"]
pub mod admission;
#[path = "admission_fuzz.rs"]
pub mod admission_fuzz;
#[path = "audit.rs"]
pub mod audit;
#[path = "clock.rs"]
pub mod clock;
#[path = "crash_windows.rs"]
pub mod crash_windows;
#[path = "desired.rs"]
pub mod desired;
#[path = "durable.rs"]
pub mod durable;
#[path = "effects.rs"]
pub mod effects;
#[path = "ledger.rs"]
pub mod ledger;
#[path = "manifest.rs"]
pub mod manifest;
#[path = "requests.rs"]
pub mod requests;
#[path = "services.rs"]
pub mod services;
#[path = "state_bounds.rs"]
pub mod state_bounds;
#[path = "validation_forced.rs"]
pub mod validation_forced;

#[test]
fn every_test_file_is_built() {
    let declared = [include_str!("it.rs"), include_str!("../Cargo.toml")].concat();
    for entry in std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/tests")).unwrap() {
        let name = entry.unwrap().file_name().into_string().unwrap();
        if name.ends_with(".rs") && name != "it.rs" {
            assert!(
                declared.contains(&format!("\"{name}\""))
                    || declared.contains(&format!("\"tests/{name}\"")),
                "tests/{name} is not built: add it to tests/it.rs or a [[test]] in Cargo.toml"
            );
        }
    }
}
