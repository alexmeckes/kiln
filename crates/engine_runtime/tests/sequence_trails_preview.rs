//! Sequence previews consume trail cues without executing the game's schedule.
use engine_core::{Checkpoint, EngineBuilder, InputState, SystemDescriptor, Transform};
use engine_features::{FeaturesPlugin, SEQUENCE, TRAIL_EMITTER, TRAIL_STATE, TrailState};
use engine_model::Scene;
use engine_runtime::Simulation;
use serde_json::json;

const OWNER: &str = "99200000-0000-4000-8000-000000000001";
const EMITTER: &str = "99200000-0000-4000-8000-000000000002";
const TIP: &str = "99200000-0000-4000-8000-000000000003";
const ANCHOR: &str = "99200000-0000-4000-8000-000000000004";
const UNRELATED: &str = "99200000-0000-4000-8000-000000000005";
const OTHER_SEQUENCE: &str = "99200000-0000-4000-8000-000000000006";
const BODY: &str = "99200000-0000-4000-8000-000000000007";

fn factory() -> Result<EngineBuilder, String> {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(engine_physics::PhysicsPlugin)?;
    builder.add_plugin(engine_physics2d::Physics2dPlugin)?;
    builder.add_plugin(FeaturesPlugin)?;
    Ok(builder)
}
fn hostile_factory() -> Result<EngineBuilder, String> {
    let mut builder = factory()?;
    builder.add_startup_system(SystemDescriptor::new("game.forbidden_startup"), |_, _| {
        Err("Game startup ran".into())
    })?;
    builder.add_system(SystemDescriptor::new("game.forbidden_tick"), |_, _| {
        Err("Game tick ran".into())
    })?;
    builder.add_reconcile_system(SystemDescriptor::new("game.forbidden_reconcile"), |_, _| {
        Err("Game reconciliation ran".into())
    })?;
    builder.add_restore_validator(|_| Err("Game restore ran".into()));
    Ok(builder)
}
fn scene() -> Scene {
    serde_json::from_value(json!({
        "schema_version":1,"id":"99200000-0000-4000-8000-000000000000","label":"Trail sequence preview",
        "entities":{
            OWNER:{"label":"Selected","parent":null,"components":{SEQUENCE:{
                "duration_ticks":6,"tracks":[{"target":{"entity_id":TIP,"property":"transform.translation"},
                    "keys":[{"tick":0,"value":{"type":"vec3","value":[0,0,0]}},{"tick":6,"value":{"type":"vec3","value":[3,0,0]}}]}],
                "cues":[{"tick":0,"action":{"kind":"trail","entity_id":EMITTER,"control":"play"}},
                    {"tick":2,"action":{"kind":"trail","entity_id":EMITTER,"control":"pause"}},
                    {"tick":3,"action":{"kind":"trail","entity_id":EMITTER,"control":"play"}},
                    {"tick":4,"action":{"kind":"trail","entity_id":EMITTER,"control":"break"}},
                    {"tick":5,"action":{"kind":"trail","entity_id":EMITTER,"control":"stop"}},
                    {"tick":6,"action":{"kind":"trail","entity_id":EMITTER,"control":"restart"}}]
            }}},
            EMITTER:{"label":"Selected trail","parent":ANCHOR,"components":{
                "engine.transform3d@1":Transform::default(),TRAIL_EMITTER:{"sample_target":TIP,"sample_offset":[0.25,0,0]}}},
            TIP:{"label":"Animated tip","parent":ANCHOR,"components":{"engine.transform3d@1":Transform::default()}},
            ANCHOR:{"label":"World frame","parent":null,"components":{"engine.transform3d@1":Transform{translation:[10.,2.,0.],..Default::default()}}},
            UNRELATED:{"label":"Ambient trail","parent":null,"components":{"engine.transform3d@1":Transform::default(),TRAIL_EMITTER:{"autoplay":true}}},
            OTHER_SEQUENCE:{"label":"Not selected","parent":null,"components":{SEQUENCE:{"duration_ticks":6,
                "cues":[{"tick":0,"action":{"kind":"trail","entity_id":UNRELATED,"control":"play"}}]}}},
            BODY:{"label":"Frozen physical context","parent":null,"components":{
                "engine.transform3d@1":Transform{translation:[5.,8.,0.],..Default::default()},
                "engine.rigid_body@1":engine_physics::RigidBody::default(),"engine.collider@1":{"shape":"sphere","sensor":false}}}
        }
    })).unwrap()
}
fn state(run: &Simulation, id: &str) -> TrailState {
    run.engine().world().get::<TrailState>(id).unwrap().clone()
}
fn resign(checkpoint: &mut Checkpoint) {
    checkpoint.checksum = engine_core::canonical_hash(&(
        checkpoint.format,
        &checkpoint.engine,
        &checkpoint.catalog_hash,
        &checkpoint.scene_revision,
        checkpoint.tick,
        checkpoint.seed,
        &checkpoint.scene,
        &checkpoint.resources,
        &checkpoint.events,
    ))
    .unwrap();
}

#[test]
fn preview_samples_ancestry_once_and_preserves_exact_paused_continuation() {
    std::thread::spawn(|| {
        engine_runtime::install_application(hostile_factory).unwrap();
        let source = scene();
        let original = source.clone();
        assert!(Simulation::new(source.clone(), 11).is_err());
        let mut run = Simulation::sequence_preview(source.clone(), OWNER, 0, 11).unwrap();
        let catalog = run.engine().catalog();
        let systems = catalog["systems"].as_array().unwrap();
        assert_eq!(
            systems.len(),
            1,
            "No game, physics or rig update survives isolation"
        );
        assert_eq!(systems[0]["name"], "sequence_preview.step");
        assert!(state(&run, EMITTER).points.is_empty());
        let ambient = state(&run, UNRELATED);
        assert!(!ambient.playing);
        run.engine_mut().step(InputState::default()).unwrap();
        assert_eq!(state(&run, EMITTER).points[0].position, [10.75, 2., 0.]);
        run.engine_mut().step(InputState::default()).unwrap();
        assert!(!state(&run, EMITTER).playing);
        assert_eq!(state(&run, EMITTER).elapsed_ticks, 1);
        let saved = run.engine().checkpoint().unwrap();
        let mut expected = Vec::new();
        for _ in 0..4 {
            run.engine_mut().step(InputState::default()).unwrap();
            assert_eq!(state(&run, UNRELATED), ambient);
            assert_eq!(
                run.engine()
                    .world()
                    .get::<Transform>(BODY)
                    .unwrap()
                    .translation,
                [5., 8., 0.]
            );
            expected.push(run.engine().checkpoint().unwrap());
        }
        let restarted = state(&run, EMITTER);
        assert_eq!(
            (
                restarted.generation,
                restarted.points.len(),
                restarted.elapsed_ticks
            ),
            (1, 1, 1)
        );
        assert_eq!(restarted.points[0].position, [13.25, 2., 0.]);
        run.engine_mut().restore(saved).unwrap();
        for checkpoint in expected {
            run.engine_mut().step(InputState::default()).unwrap();
            assert_eq!(run.engine().checkpoint().unwrap(), checkpoint);
        }
        assert_eq!(source, original);
    })
    .join()
    .unwrap();
}

#[test]
fn restored_preview_cannot_change_or_remove_its_selected_sequence() {
    std::thread::spawn(|| {
        engine_runtime::install_application(factory).unwrap();
        let mut run = Simulation::sequence_preview(scene(), OWNER, 2, 11).unwrap();
        let saved = run.engine().checkpoint().unwrap();
        let key = saved
            .resources
            .keys()
            .find(|key| key.starts_with("engine.sequence_preview_selection."))
            .unwrap()
            .clone();
        for owner in [OTHER_SEQUENCE, "99200000-0000-4000-8000-000000000099"] {
            let mut forged = saved.clone();
            forged.resources.get_mut(&key).unwrap()["owner"] = json!(owner);
            resign(&mut forged);
            assert!(run.engine_mut().restore(forged).is_err());
            assert_eq!(run.engine().checkpoint().unwrap(), saved);
        }
        let mut forged = saved.clone();
        forged.scene.entities.remove(OWNER);
        resign(&mut forged);
        assert!(run.engine_mut().restore(forged).is_err());
        assert_eq!(run.engine().checkpoint().unwrap(), saved);
    })
    .join()
    .unwrap();
}

#[test]
fn fresh_preview_rejects_nonzero_history_and_preserves_tick_zero_generation() {
    std::thread::spawn(|| {
        engine_runtime::install_application(factory).unwrap();
        let source = scene();
        let mut normal = factory().unwrap().build(source.clone(), 11).unwrap();
        normal.step(InputState::default()).unwrap();
        let mut retained = source.clone();
        retained
            .entities
            .get_mut(EMITTER)
            .unwrap()
            .components
            .insert(
                TRAIL_STATE.into(),
                serde_json::to_value(normal.world().get::<TrailState>(EMITTER).unwrap()).unwrap(),
            );
        let error = Simulation::sequence_preview(retained, OWNER, 0, 11)
            .err()
            .unwrap();
        assert!(error.contains("nonzero trail clocks"), "{error}");

        let initial = factory().unwrap().build(source.clone(), 11).unwrap();
        let mut retained = source;
        let mut retained_state = initial.world().get::<TrailState>(EMITTER).unwrap().clone();
        retained_state.generation = u32::MAX;
        retained
            .entities
            .get_mut(EMITTER)
            .unwrap()
            .components
            .insert(
                TRAIL_STATE.into(),
                serde_json::to_value(retained_state).unwrap(),
            );
        let mut preview = Simulation::sequence_preview(retained, OWNER, 0, 11).unwrap();
        assert_eq!(state(&preview, EMITTER).generation, u32::MAX);
        preview
            .engine_mut()
            .advance(5, InputState::default())
            .unwrap();
        let error = preview
            .engine_mut()
            .step(InputState::default())
            .unwrap_err();
        assert!(error.to_lowercase().contains("generation"), "{error}");
    })
    .join()
    .unwrap();
}
