//! Every integration-test file of this crate, built as one test binary (EN-17): one
//! module per file, so the workspace links one executable per crate instead of one per
//! file. Each file keeps its own copy of the support modules it declares, as it did as
//! its own crate. Files that must stay separate binaries are the other [[test]]s in Cargo.toml.
#![allow(clippy::duplicate_mod)]

#[path = "audit.rs"]
pub mod audit;
#[path = "bindings.rs"]
pub mod bindings;
#[path = "budget.rs"]
pub mod budget;
#[path = "consent.rs"]
pub mod consent;
#[path = "crash_windows.rs"]
pub mod crash_windows;
#[path = "driver.rs"]
pub mod driver;
#[path = "exactly_once.rs"]
pub mod exactly_once;
#[path = "journal.rs"]
pub mod journal;
#[path = "port_fuzz.rs"]
pub mod port_fuzz;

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
