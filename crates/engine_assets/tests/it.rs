//! Every integration-test file of this crate, built as one test binary: one
//! module per file, so the workspace links one executable per crate instead of one per
//! file. Each file keeps its own copy of the support modules it declares, as it did as
//! its own crate. Files that must stay separate binaries are the other [[test]]s in Cargo.toml.
#![allow(clippy::duplicate_mod)]

#[path = "audio.rs"]
pub mod audio;
#[path = "audio_compressed.rs"]
pub mod audio_compressed;
#[path = "characters.rs"]
pub mod characters;
#[path = "material_program.rs"]
pub mod material_program;
#[path = "materials.rs"]
pub mod materials;
#[path = "moldpack.rs"]
pub mod moldpack;
#[path = "moldpack_skin.rs"]
pub mod moldpack_skin;
#[path = "morph.rs"]
pub mod morph;
#[path = "resource_loading.rs"]
pub mod resource_loading;
#[path = "retarget.rs"]
pub mod retarget;
#[path = "simplify.rs"]
pub mod simplify;
#[path = "sprite_rig.rs"]
pub mod sprite_rig;
#[path = "validation.rs"]
pub mod validation;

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
