//! Measure edit/restore overhead on the existing controls fixture. Validate the resulting checkpoints outside the measured operations.
#[path = "../../engine_core/examples/support/allocation_counter.rs"]
mod allocation_counter;
use engine_core::{EngineBuilder, InputState};
use engine_features::FeaturesPlugin;
use engine_model::Scene;
use serde_json::json;

#[global_allocator]
static ALLOCATOR: allocation_counter::CountingAllocator = allocation_counter::CountingAllocator;

fn main() -> Result<(), String> {
    let scene: Scene = serde_json::from_str(include_str!("../../../examples/ui.scene.json"))
        .map_err(|error| error.to_string())?;
    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin)?;
    builder.register_action("dash", "Dash button", 0., 1.)?;
    builder.register_action("move_x", "Horizontal stick axis", -1., 1.)?;
    builder.register_action("move_z", "Depth stick axis", -1., 1.)?;
    let mut original = builder.build(scene, 31)?;
    original.advance(3, InputState::default())?;
    let checkpoint = original.checkpoint()?;
    let catalog = original.catalog();
    let warm_edit = original.edited_candidate(|_| Ok(()))?;
    let warm_restore = original.restored_candidate(checkpoint.clone())?;
    assert_eq!(warm_edit.checkpoint()?, checkpoint);
    assert_eq!(warm_restore.checkpoint()?, checkpoint);
    let restore_input = checkpoint.clone();
    let (edit, edit_calls, edit_bytes) =
        allocation_counter::measure(|| original.edited_candidate(|_| Ok(())));
    let (restore, restore_calls, restore_bytes) =
        allocation_counter::measure(|| original.restored_candidate(restore_input));
    let mut edit = edit?;
    let mut restore = restore?;
    // The caller owns its catalog. Mutating it must never affect an engine or a later catalog read.
    let mut returned = edit.catalog();
    returned["engine"] = json!("caller modified");
    assert_ne!(returned, catalog);
    let mut invalid = checkpoint.clone();
    invalid.checksum = "invalid".to_owned();
    assert!(original.restored_candidate(invalid).is_err());
    assert!(
        original
            .edited_candidate(|_| Err("rejected edit".to_owned()))
            .is_err()
    );
    for engine in [&original, &edit, &restore] {
        assert_eq!(engine.catalog(), catalog);
        assert_eq!(engine.catalog_hash(), original.catalog_hash());
        assert_eq!(engine.checkpoint()?, checkpoint);
    }
    original.advance(4, InputState::default())?;
    edit.advance(4, InputState::default())?;
    restore.advance(4, InputState::default())?;
    assert_eq!(original.checkpoint()?, edit.checkpoint()?);
    assert_eq!(original.checkpoint()?, restore.checkpoint()?);
    let report = json!({
        "edit_calls": edit_calls,
        "edit_bytes": edit_bytes,
        "restore_calls": restore_calls,
        "restore_bytes": restore_bytes,
        "catalog": original.catalog_hash(),
        "frozen": checkpoint.checksum,
        "continued": original.checkpoint()?.checksum,
    });
    println!("{report}");
    Ok(())
}
