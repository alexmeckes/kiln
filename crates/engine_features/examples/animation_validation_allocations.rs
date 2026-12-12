//! Compare dense clip validation work or check live rig digest allocations.
#[path = "../../engine_core/examples/support/allocation_counter.rs"]
mod allocation_counter;
#[global_allocator]
static ALLOCATOR: allocation_counter::CountingAllocator = allocation_counter::CountingAllocator;

use engine_core::{EngineBuilder, Transform};
use engine_features::{
    ANIMATION, AnimationClip, AnimationTypesPlugin, FeaturesPlugin, FeaturesTypesPlugin, JOINT,
    RIG, Rig,
};
use engine_model::{Diagnostic, Scene, TRANSFORM};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::path::Path;
const ENTITY: &str = "70000000-0000-4000-8000-000000000001";

#[derive(Clone, Copy, PartialEq, Eq)]
enum ClipCase {
    Absent,
    Valid,
    MissingTarget,
    InvalidDuration,
    Malformed,
}

impl ClipCase {
    fn name(self) -> &'static str {
        match self {
            Self::Absent => "absent",
            Self::Valid => "valid",
            Self::MissingTarget => "missing_target",
            Self::InvalidDuration => "invalid_duration_missing_target",
            Self::Malformed => "malformed_missing_target",
        }
    }
}

fn builder(focused: bool) -> Result<EngineBuilder, String> {
    let mut builder = EngineBuilder::new();
    if focused {
        builder.add_plugin(AnimationTypesPlugin)?;
    } else {
        builder.add_plugin(FeaturesTypesPlugin)?;
    }
    Ok(builder)
}

fn measure(focused: bool, keys: u32, case: ClipCase) -> Result<Value, String> {
    let builder = builder(focused)?;
    let keys: Vec<_> = (0..keys)
        .map(|tick| json!({"tick":tick,"value":[tick,0,0]}))
        .collect();
    let mut scene: Scene = serde_json::from_value(json!({
        "schema_version":1, "id":"70000000-0000-4000-8000-000000000000", "label":"Clip validation",
        "entities": {ENTITY:{"label":"Target","parent":null,"components":{
            "engine.transform3d@1":Transform::default(), ANIMATION:{"duration_ticks":2048,
            "tracks":[{"property":"translation","keys":keys}]}
        }}}
    }))
    .map_err(|e| e.to_string())?;
    let components = &mut scene.entities.get_mut(ENTITY).unwrap().components;
    if !matches!(case, ClipCase::Valid | ClipCase::Absent) {
        components.remove("engine.transform3d@1");
    }
    match case {
        ClipCase::Absent => {
            components.remove(ANIMATION);
        }
        ClipCase::InvalidDuration => {
            components.get_mut(ANIMATION).unwrap()["duration_ticks"] = json!(0)
        }
        ClipCase::Malformed => {
            components.get_mut(ANIMATION).unwrap()["duration_ticks"] = json!("bad")
        }
        _ => {}
    }
    let check = || -> Vec<Diagnostic> { scene.validate_with_registry(builder.model_registry()) };
    let reference = check();
    let codes: Vec<_> = reference.iter().map(|d| d.code.as_str()).collect();
    assert_eq!(
        codes.contains(&"animation_dependency"),
        matches!(case, ClipCase::MissingTarget | ClipCase::InvalidDuration)
    );
    assert_eq!(
        codes.contains(&"invalid_component"),
        matches!(case, ClipCase::InvalidDuration | ClipCase::Malformed)
    );
    assert_eq!(
        codes.len(),
        usize::from(codes.contains(&"animation_dependency"))
            + usize::from(codes.contains(&"invalid_component"))
    );
    let (diagnostics, calls, bytes) = allocation_counter::measure(check);
    assert_eq!(diagnostics, reference);
    Ok(
        json!({"focused":focused,"keys":keys.len(),"case":case.name(),"calls":calls,"bytes":bytes,"diagnostics":reference}),
    )
}
// Preserve both authored Workshop entities with their original target components.
// Project parsing and selection happen outside the measured validation call.
fn workshop_clips(focused: bool) -> Result<Value, String> {
    let source = include_str!("../../../examples/workshop-game/scenes/main.scene.json");
    let mut scene: Scene = serde_json::from_str(source).map_err(|error| error.to_string())?;
    scene
        .entities
        .retain(|_, entity| entity.components.contains_key(ANIMATION));
    let mut keys = 0;
    for entity in scene.entities.values() {
        let clip: AnimationClip = serde_json::from_value(entity.components[ANIMATION].clone())
            .map_err(|error| error.to_string())?;
        keys += clip
            .tracks
            .iter()
            .map(|track| track.keys.len())
            .sum::<usize>();
    }
    assert!(!scene.entities.is_empty());
    let builder = builder(focused)?;
    let check = || scene.validate_with_registry(builder.model_registry());
    assert!(check().is_empty());
    let (diagnostics, calls, bytes) = allocation_counter::measure(check);
    assert!(diagnostics.is_empty());
    Ok(
        json!({"focused":focused, "keys":keys, "entities":scene.entities.len(),
              "case":"workshop", "calls":calls, "bytes":bytes, "diagnostics":diagnostics}),
    )
}

// Keep the imported rig and its transform hierarchy without installing game rules.
fn rig_digest() -> Result<Value, String> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples/action-game/scenes/main.scene.json");
    let source = std::fs::read(&path).map_err(|error| format!("{}: {error}", path.display()))?;
    let mut scene: Scene = serde_json::from_slice(&source).map_err(|error| error.to_string())?;
    let mut keep = BTreeSet::new();
    for (id, entity) in &scene.entities {
        if entity.components.contains_key(RIG) || entity.components.contains_key(JOINT) {
            let mut next = Some(id);
            while let Some(id) = next {
                if !keep.insert(id.clone()) {
                    break;
                }
                next = scene.entities[id].parent.as_ref();
            }
        }
    }
    scene.entities.retain(|id, _| keep.contains(id));
    for entity in scene.entities.values_mut() {
        entity
            .components
            .retain(|name, _| matches!(name.as_str(), RIG | JOINT | TRANSFORM));
    }
    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin)?;
    let mut engine = builder.build(scene, 17)?;
    let keys = engine
        .world()
        .iter::<Rig>()
        .flat_map(|(_, rig)| rig.clips.values())
        .flat_map(|clip| &clip.tracks)
        .map(|track| track.keys.len())
        .sum::<usize>();
    assert_eq!(keys, 17_300, "Expected the dense imported rig fixture");

    let mut rows = Vec::new();
    for tick in 0..=3 {
        if tick > 0 {
            engine.step(Default::default())?;
        }
        assert_eq!(engine.tick(), tick);
        // Keep the independent snapshot, warmup and reporting outside the counter.
        let reference = engine.snapshot()?.state_hash;
        assert_eq!(engine.state_hash()?, reference, "Warmup at tick {tick}");
        let (hash, calls, bytes) = allocation_counter::measure(|| engine.state_hash());
        let hash = hash?;
        assert_eq!(hash, reference, "Measured digest at tick {tick}");
        if calls >= keys {
            return Err(format!(
                "Rig digest allocated {calls} times for {keys} keys at tick {tick}"
            ));
        }
        rows.push(json!({"tick":tick,"keys":keys,"calls":calls,"bytes":bytes,"hash":hash}));
    }
    Ok(json!({"entity_count":keep.len(),"rows":rows}))
}

fn main() -> Result<(), String> {
    let mut rows = Vec::new();
    let check_growth = match std::env::args().skip(1).collect::<Vec<_>>().as_slice() {
        [] => false,
        [flag] if flag == "--check" => true,
        [flag] if flag == "--rig-digest" => {
            println!("{}", rig_digest()?);
            return Ok(());
        }
        _ => return Err("Usage: animation_validation_allocations [--check | --rig-digest]".into()),
    };
    for focused in [true, false] {
        let mut valid_calls = Vec::new();
        rows.push(workshop_clips(focused)?);
        rows.push(measure(focused, 0, ClipCase::Absent)?);
        for keys in [2, 2048] {
            for case in [
                ClipCase::Valid,
                ClipCase::MissingTarget,
                ClipCase::InvalidDuration,
                ClipCase::Malformed,
            ] {
                let row = measure(focused, keys, case)?;
                if case == ClipCase::Valid {
                    valid_calls.push(row["calls"].as_u64().unwrap());
                }
                rows.push(row);
            }
        }
        if check_growth {
            // Each additional key owns one value vector. Allow 16 extra
            // reallocations for growing containers across the two samples.
            let additional_keys = 2048 - 2;
            if valid_calls[1] > valid_calls[0] + additional_keys + 16 {
                return Err(format!(
                    "Clip validation allocations grew from {} to {} (focused={focused})",
                    valid_calls[0], valid_calls[1]
                ));
            }
        }
    }
    println!("{}", json!(rows));
    Ok(())
}
