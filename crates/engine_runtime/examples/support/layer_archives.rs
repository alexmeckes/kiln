#[path = "layers.rs"]
pub mod layers;
use engine_core::{EngineBuilder, InputState, SystemDescriptor, Transform};
use engine_features::*;
use engine_runtime::session::{WorldBundle, WorldSession};
pub use layers::{BACK, BASE, LAYER, META, OUT};
use serde_json::{Value, json};
use std::collections::BTreeMap;
pub const DOOR: &str = "7f000000-0000-4000-8000-000000000041";
pub const CHILD: &str = "7f000000-0000-4000-8000-000000000042";
pub const SPAWN: &str = "7f000000-0000-4000-8000-000000000043";
pub fn bundle() -> WorldBundle {
    let mut source = layers::bundle();
    source
        .scenes
        .get_mut(BASE)
        .unwrap()
        .entities
        .get_mut(META)
        .unwrap()
        .components
        .insert(WORLD_LAYER_ARCHIVE.into(), json!({"layers":[LAYER]}));
    let entities = &mut source.scenes.get_mut(LAYER).unwrap().entities;
    entities.insert(DOOR.into(), layers::entity("Ordinary door", json!({"engine.transform3d@1":Transform::default(),BEHAVIOR:{"initial":"waiting","states":[{"name":"waiting"}]}})));
    let mut child = layers::entity(
        "Deletable child",
        json!({"engine.transform3d@1":Transform::default()}),
    );
    child.parent = Some(DOOR.into());
    entities.insert(CHILD.into(), child);
    source
}
pub fn builder() -> Result<EngineBuilder, String> {
    let mut builder = layers::builder()?;
    builder.register_action("edit", "Edit retained ordinary layer", 0., 1.)?;
    builder.add_system(
        SystemDescriptor::new("layer_archive.fixture").before("features.behavior"),
        |world, tick| {
            let door = layer_entity_id(LAYER, DOOR);
            if tick.input.action("edit") > 0. && world.contains(&door) {
                world.get_mut::<Transform>(&door).unwrap().translation[0] = 42.;
                let child = layer_entity_id(LAYER, CHILD);
                if world.contains(&child) {
                    world.despawn(&child)?;
                }
                if !world.contains(SPAWN) {
                    let mut entity = layers::entity(
                        "Runtime child",
                        json!({"engine.transform3d@1":Transform::default()}),
                    );
                    entity.parent = Some(door);
                    world.spawn_batch(BTreeMap::from([(SPAWN.into(), entity)]))?;
                }
            }
            Ok(())
        },
    )?;
    Ok(builder)
}
pub fn load(world: &mut WorldSession, load: bool) -> Result<(), String> {
    world
        .prepare_layers(layers::request(load), world.status().epoch)
        .map_err(|e| e.to_string())?;
    world.activate_pending().map_err(|e| e.to_string())
}
pub fn travel(world: &mut WorldSession, edge: &str) -> Result<(), String> {
    world
        .prepare_transition(edge, world.status().epoch)
        .map_err(|e| e.to_string())?;
    world.activate_pending().map_err(|e| e.to_string())
}
pub fn run() -> Result<Value, String> {
    let source = bundle();
    let mut world =
        WorldSession::from_builder(source.clone(), 17, builder()?).map_err(|e| e.to_string())?;
    load(&mut world, true)?;
    world
        .step(InputState {
            actions: BTreeMap::from([("edit".into(), 1.)]),
            ..InputState::default()
        })
        .map_err(|e| e.to_string())?;
    for _ in 0..6 {
        world
            .step(InputState::default())
            .map_err(|e| e.to_string())?;
    }
    let before = world.snapshot()?;
    world
        .prepare_layers(layers::request(false), world.status().epoch)
        .map_err(|e| e.to_string())?;
    assert_eq!(before, world.snapshot()?);
    world
        .cancel(world.status().epoch)
        .map_err(|e| e.to_string())?;
    assert_eq!(before, world.snapshot()?);
    load(&mut world, false)?;
    let dormant = world.snapshot()?;
    let save = world.save_game("layers").map_err(|e| e.to_string())?;
    let mut restored = WorldSession::from_builder_save(
        source,
        serde_json::from_value(json!(save)).unwrap(),
        builder()?,
    )
    .map_err(|e| e.to_string())?;
    for _ in 0..11 {
        world
            .step(InputState::default())
            .map_err(|e| e.to_string())?;
        restored
            .step(InputState::default())
            .map_err(|e| e.to_string())?;
        assert_eq!(world.snapshot()?, restored.snapshot()?);
    }
    for current in [&mut world, &mut restored] {
        load(current, true)?;
    }
    assert_eq!(world.snapshot()?, restored.snapshot()?);
    let returned = world.snapshot()?;
    let door = layer_entity_id(LAYER, DOOR);
    assert_eq!(
        returned.active.scene.entities[&door].components["engine.transform3d@1"],
        before.active.scene.entities[&door].components["engine.transform3d@1"]
    );
    assert_eq!(
        returned.active.scene.entities[&door].components[BEHAVIOR_STATE]["elapsed_ticks"],
        before.active.scene.entities[&door].components[BEHAVIOR_STATE]["elapsed_ticks"]
    );
    assert!(returned.active.scene.entities.contains_key(SPAWN));
    assert!(
        !returned
            .active
            .scene
            .entities
            .contains_key(&layer_entity_id(LAYER, CHILD))
    );
    // Travel retains the base-scoped layer and does not transfer its ordinary
    // entities to the same source layer in another base scene.
    for current in [&mut world, &mut restored] {
        travel(current, OUT)?;
        load(current, true)?;
        assert_eq!(
            current
                .active()
                .engine()
                .world()
                .get::<Transform>(&door)
                .unwrap()
                .translation[0],
            0.
        );
        travel(current, BACK)?;
        load(current, true)?;
        assert_eq!(
            current
                .active()
                .engine()
                .world()
                .get::<Transform>(&door)
                .unwrap()
                .translation[0],
            42.
        );
    }
    for _ in 0..5 {
        world
            .step(InputState::default())
            .map_err(|e| e.to_string())?;
        restored
            .step(InputState::default())
            .map_err(|e| e.to_string())?;
        assert_eq!(
            world
                .save_game("final")
                .map_err(|e| e.to_string())?
                .checksum,
            restored
                .save_game("final")
                .map_err(|e| e.to_string())?
                .checksum
        );
    }
    Ok(
        json!({"before":before,"dormant":dormant,"save":save,"returned":returned,"final":world.snapshot()?,"final_save":world.save_game("final").map_err(|e| e.to_string())?}),
    )
}
