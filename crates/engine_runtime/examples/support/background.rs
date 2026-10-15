#[allow(dead_code)]
#[path = "layers.rs"]
mod layers;
use engine_core::{EngineBuilder, InputState, Plugin, SystemDescriptor};
use engine_features::{FeaturesPlugin, WORLD_ARCHIVE, background::*};
use engine_runtime::session::{WorldBundle, WorldSession};
pub use layers::{BACK, BASE, LAYER, META, OTHER, OUT};
use serde_json::{Value, json};
pub fn bundle() -> WorldBundle {
    let mut bundle = layers::bundle();
    // No physics or persistent entities: this isolates reduced offscreen state.
    bundle
        .scenes
        .get_mut(BASE)
        .unwrap()
        .entities
        .retain(|id, _| id == META);
    bundle.scenes.get_mut(LAYER).unwrap().entities.clear();
    let meta = &mut bundle
        .scenes
        .get_mut(BASE)
        .unwrap()
        .entities
        .get_mut(META)
        .unwrap()
        .components;
    meta.get_mut(engine_features::SCENE_LAYERS)
        .unwrap()
        .as_object_mut()
        .unwrap()
        .remove("focus");
    meta.insert(WORLD_BACKGROUND.into(), json!({"regions": {
        BASE:{"model":"engine.rates@1","period_ticks":4,"initial":{"channels":{"stock":{"value":0,"per_tick":2,"minimum":0,"maximum":1000}}}},
        OTHER:{"model":"engine.rates@1","period_ticks":4,"initial":{"channels":{"stock":{"value":0,"per_tick":2,"minimum":0,"maximum":1000}}}},
        LAYER:{"model":"engine.rates@1","period_ticks":4,"initial":{"channels":{"stock":{"value":0,"per_tick":3,"minimum":0,"maximum":1000}}}}
    }}));
    meta.insert(WORLD_ARCHIVE.into(), json!({"scenes":[BASE,OTHER]}));
    bundle
}
pub fn builder() -> Result<EngineBuilder, String> {
    let mut b = EngineBuilder::new();
    FeaturesPlugin.build(&mut b)?;
    b.enable_player_controls("pause")?;
    b.register_action("capture", "Capture loaded coarse stock", 0., 1.)?;
    b.add_system(
        SystemDescriptor::new("fixture.capture").after("background.update"),
        |world, context| {
            if context.input.action("capture") > 0. {
                let region = world
                    .resource::<engine_features::SessionContext>()
                    .unwrap()
                    .scene_id
                    .clone();
                let record = world.resource::<BackgroundState>().unwrap().regions[&region].clone();
                let mut value: RateModel = serde_json::from_value(record.value).unwrap();
                value.channels.get_mut("stock").unwrap().value = 100;
                replace_loaded(world, &region, record.revision, &value)?;
                if replace_loaded(world, &region, record.revision, &value).is_ok() {
                    return Err("Stale model revision admitted".into());
                }
            }
            Ok(())
        },
    )?;
    Ok(b)
}
pub fn state(world: &WorldSession) -> BackgroundState {
    world
        .active()
        .engine()
        .world()
        .resource::<BackgroundState>()
        .unwrap()
        .clone()
}
fn step(world: &mut WorldSession, ticks: u32) -> Result<(), String> {
    for _ in 0..ticks {
        world
            .step(InputState::default())
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}
fn travel(world: &mut WorldSession, edge: &str) -> Result<(), String> {
    world
        .prepare_transition(edge, world.status().epoch)
        .map_err(|e| e.to_string())?;
    world.activate_pending().map_err(|e| e.to_string())?;
    Ok(())
}
pub fn run() -> Result<Value, String> {
    let bundle = bundle();
    let factory = builder()?;
    let mut world = WorldSession::from_builder(bundle.clone(), 91, factory.clone())
        .map_err(|e| e.to_string())?;
    step(&mut world, 3)?;
    let pending = state(&world);
    assert_eq!(pending.regions[OTHER].pending_ticks, 3);
    assert_eq!(
        pending.regions[OTHER].value["channels"]["stock"]["value"],
        0
    );
    assert_eq!(pending.regions[BASE].simulated_ticks, 0);
    world
        .prepare_transition(OUT, world.status().epoch)
        .map_err(|e| e.to_string())?;
    let prepared = world
        .take_prepared(world.status().epoch)
        .map_err(|e| e.to_string())?;
    let entered = prepared
        .simulation()
        .engine()
        .world()
        .resource::<BackgroundState>()
        .unwrap()
        .clone();
    assert_eq!(
        entered.regions[OTHER].value["channels"]["stock"]["value"],
        6
    );
    assert_eq!(entered.regions[OTHER].pending_ticks, 0);
    assert_eq!(state(&world), pending);
    world
        .cancel(world.status().epoch)
        .map_err(|e| e.to_string())?;
    assert_eq!(state(&world), pending);
    assert!(world.activate(prepared).is_err());
    world.set_player_paused(true).map_err(|e| e.to_string())?;
    step(&mut world, 5)?;
    assert_eq!(state(&world), pending);
    let save = world
        .save_game("pending coarse ticks")
        .map_err(|e| e.to_string())?;
    let mut restored = WorldSession::from_builder_save(bundle.clone(), save.clone(), factory)
        .map_err(|e| e.to_string())?;
    world.set_player_paused(false).map_err(|e| e.to_string())?;
    restored
        .set_player_paused(false)
        .map_err(|e| e.to_string())?;
    for session in [&mut world, &mut restored] {
        step(session, 1)?;
        assert_eq!(
            state(session).regions[OTHER].value["channels"]["stock"]["value"],
            8
        );
        session
            .step(InputState {
                actions: [("capture".into(), 1.)].into(),
                ..Default::default()
            })
            .map_err(|e| e.to_string())?;
        travel(session, OUT)?;
        step(session, 5)?;
        travel(session, BACK)?; // archived base resumes, session model replaces archived copy
        assert_eq!(
            state(session).regions[BASE].value["channels"]["stock"]["value"],
            110
        );
        session
            .prepare_layers(layers::request(true), session.status().epoch)
            .map_err(|e| e.to_string())?;
        session.activate_pending().map_err(|e| e.to_string())?;
        assert_eq!(
            state(session).regions[LAYER].value["channels"]["stock"]["value"],
            30
        );
        step(session, 3)?;
        assert_eq!(
            state(session).regions[LAYER].value["channels"]["stock"]["value"],
            30
        );
        session
            .prepare_layers(layers::request(false), session.status().epoch)
            .map_err(|e| e.to_string())?;
        session.activate_pending().map_err(|e| e.to_string())?;
        step(session, 4)?;
        assert_eq!(
            state(session).regions[LAYER].value["channels"]["stock"]["value"],
            42
        );
    }
    assert_eq!(world.snapshot().unwrap(), restored.snapshot().unwrap());
    Ok(
        json!({"cases":["cadence","loaded_handoff","original_revision","candidate_cancel","pause","save_pending","archive_reentry","layer_membership"],"pending":pending,"candidate":entered,"save":save,"final":world.snapshot().unwrap()}),
    )
}
