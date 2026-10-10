//! Trail histories retain their fixed clock through real world admission. Only
//! the authored sample target is a live entity dependency.
#[allow(dead_code)]
#[path = "../examples/support/layers.rs"]
mod layers;

use engine_core::{EngineBuilder, InputState, SystemDescriptor, Transform};
use engine_features::{
    PERSISTENT_ENTITY, TRAIL_EMITTER, TrailEmitter, TrailState, extract_trails, layer_entity_id,
    pause_trail, play_trail, restart_trail, stop_trail,
};
use engine_model::EntityDef;
use engine_physics::{COLLIDER, Collider, RIGID_BODY, RigidBody};
use engine_runtime::session::{WorldBundle, WorldSession};
use serde_json::json;
use std::collections::BTreeMap;

const ANCHOR: &str = "a8400000-0000-4000-8000-000000000001";
const WORLD_TRAIL: &str = "a8400000-0000-4000-8000-000000000002";
const LOCAL_TRAIL: &str = "a8400000-0000-4000-8000-000000000003";
const TARGET: &str = "a8400000-0000-4000-8000-000000000004";
const LIFETIME: usize = 18;

fn actors(persistent: bool) -> BTreeMap<String, EntityDef> {
    let mut entities = BTreeMap::from([
        (
            ANCHOR.into(),
            layers::entity(
                "Trail frame",
                json!({
                    "engine.transform3d@1":Transform{
                        translation:[-1.,2.,0.], rotation:glam::Quat::from_rotation_z(0.3).to_array(),
                        scale:[1.5,0.75,1.],
                    }
                }),
            ),
        ),
        (
            TARGET.into(),
            layers::entity(
                "Independent moving tip",
                json!({
                    "engine.transform3d@1":Transform{translation:[3.,4.,0.],..Default::default()},
                    RIGID_BODY:RigidBody{kind:"dynamic".into(),velocity:[1.,0.5,0.],gravity_scale:0.,..Default::default()},
                    COLLIDER:Collider{shape:"sphere".into(),sensor:true}
                }),
            ),
        ),
    ]);
    for (id, space) in [(WORLD_TRAIL, "world"), (LOCAL_TRAIL, "local")] {
        let mut emitter = layers::entity(
            "Persistent history",
            json!({
                "engine.transform3d@1":Transform::default(),
                TRAIL_EMITTER:{"autoplay":true,"space":space,"sample_target":TARGET,
                    "sample_offset":[0.25,0.1,0.],"min_distance":0,"lifetime_ticks":LIFETIME}
            }),
        );
        emitter.parent = Some(ANCHOR.into());
        entities.insert(id.into(), emitter);
    }
    if persistent {
        // Descendants are carried by the anchor. The independent live target
        // must be explicitly included in the same closed retained group.
        for id in [ANCHOR, TARGET] {
            entities
                .get_mut(id)
                .unwrap()
                .components
                .insert(PERSISTENT_ENTITY.into(), json!({}));
        }
    }
    entities
}

fn bundle(scene: &str, persistent: bool) -> WorldBundle {
    let mut source = layers::bundle();
    source
        .scenes
        .get_mut(scene)
        .unwrap()
        .entities
        .extend(actors(persistent));
    source
}

fn builder() -> EngineBuilder {
    let mut builder = layers::builder().unwrap();
    for action in ["trails.pause", "trails.stop", "trails.play"] {
        builder
            .register_action(action, "Trail lifecycle test control", 0., 1.)
            .unwrap();
    }
    builder
        .add_system(
            SystemDescriptor::new("trail_world.controls").before("features.trails"),
            |world, context| {
                for id in world.query::<TrailEmitter>() {
                    if context.input.action("trails.pause") > 0. {
                        pause_trail(world, &id)?;
                    }
                    if context.input.action("trails.stop") > 0. {
                        stop_trail(world, &id)?;
                    }
                    if context.input.action("trails.play") > 0. {
                        play_trail(world, &id)?;
                    }
                }
                Ok(())
            },
        )
        .unwrap();
    builder
}

fn input(action: Option<&str>) -> InputState {
    InputState {
        actions: action.into_iter().map(|name| (name.into(), 1.)).collect(),
        messages: vec![],
    }
}

fn step(session: &mut WorldSession, count: usize) {
    for _ in 0..count {
        session.step(InputState::default()).unwrap();
    }
}

fn state<'a>(session: &'a WorldSession, id: &str) -> &'a TrailState {
    session.active().engine().world().get(id).unwrap()
}

#[test]
fn dormant_layer_remaps_target_and_restarts_only_newly_admitted_histories() {
    let source = bundle(layers::LAYER, false);
    let mut session = WorldSession::from_builder(source.clone(), 41, builder()).unwrap();
    step(&mut session, 3);
    let owner = layer_entity_id(layers::LAYER, WORLD_TRAIL);
    let target = layer_entity_id(layers::LAYER, TARGET);
    for _ in 0..2 {
        let tick = session.active().engine().tick();
        session
            .prepare_layers(layers::request(true), session.status().epoch)
            .unwrap();
        session.activate_pending().unwrap();
        let emitter = session
            .active()
            .engine()
            .world()
            .get::<TrailEmitter>(&owner)
            .unwrap();
        assert_eq!(emitter.sample_target.as_deref(), Some(target.as_str()));
        assert_eq!(state(&session, &owner).admitted_tick, tick);
        assert_eq!(state(&session, &owner).elapsed_ticks, 0);
        assert!(state(&session, &owner).points.is_empty());
        step(&mut session, 3);
        assert_eq!(state(&session, &owner).points.len(), 3);
        session
            .prepare_layers(layers::request(false), session.status().epoch)
            .unwrap();
        session.activate_pending().unwrap();
        assert!(!session.active().engine().world().contains(&owner));
        assert!(!session.active().engine().world().contains(&target));
        assert!(
            extract_trails(session.active().engine().world())
                .unwrap()
                .is_empty()
        );
    }
    let save = session.save_game("unloaded-trails").unwrap();
    let restored = WorldSession::from_builder_save(source, save, builder()).unwrap();
    assert_eq!(session.snapshot().unwrap(), restored.snapshot().unwrap());
}

#[test]
fn persistent_paused_and_draining_histories_survive_travel_and_exact_continuation() {
    for control in ["trails.pause", "trails.stop"] {
        let source = bundle(layers::BASE, true);
        let mut session = WorldSession::from_builder(source.clone(), 23, builder()).unwrap();
        step(&mut session, 4);
        session.step(input(Some(control))).unwrap();
        let saved_states = [WORLD_TRAIL, LOCAL_TRAIL].map(|id| state(&session, id).clone());
        assert!(
            saved_states
                .iter()
                .all(|state| state.break_pending && !state.points.is_empty())
        );
        for load in [true, false] {
            let before = session.snapshot().unwrap();
            session
                .prepare_layers(layers::request(load), session.status().epoch)
                .unwrap();
            assert_eq!(
                session.snapshot().unwrap(),
                before,
                "Preparation is read-only"
            );
            session.activate_pending().unwrap();
            for (id, expected) in [WORLD_TRAIL, LOCAL_TRAIL].into_iter().zip(&saved_states) {
                assert_eq!(
                    state(&session, id),
                    expected,
                    "Zero time must not age/sample history"
                );
            }
        }
        session
            .prepare_transition(layers::OUT, session.status().epoch)
            .unwrap();
        session.activate_pending().unwrap();
        assert!(session.active().engine().world().contains(TARGET));
        for (id, expected) in [WORLD_TRAIL, LOCAL_TRAIL].into_iter().zip(&saved_states) {
            assert_eq!(state(&session, id), expected);
        }
        let save = session.save_game("retained-trail-history").unwrap();
        let mut restored = WorldSession::from_builder_save(source, save, builder()).unwrap();
        for tick in 0..LIFETIME + 3 {
            let action = (control == "trails.pause" && tick == 2).then_some("trails.play");
            session.step(input(action)).unwrap();
            restored.step(input(action)).unwrap();
            assert_eq!(session.snapshot().unwrap(), restored.snapshot().unwrap());
            assert_eq!(
                session.active().engine().checkpoint().unwrap(),
                restored.active().engine().checkpoint().unwrap()
            );
            assert_eq!(
                extract_trails(session.active().engine().world()).unwrap(),
                extract_trails(restored.active().engine().world()).unwrap()
            );
            if control == "trails.pause" && tick < 2 {
                for (id, expected) in [WORLD_TRAIL, LOCAL_TRAIL].into_iter().zip(&saved_states) {
                    assert_eq!(state(&session, id), expected);
                }
            }
            if action.is_some() {
                for (id, expected) in [WORLD_TRAIL, LOCAL_TRAIL].into_iter().zip(&saved_states) {
                    let resumed = state(&session, id).points.last().unwrap();
                    assert_eq!(
                        resumed.strip_serial, expected.next_serial,
                        "Resume must break the old tail"
                    );
                }
            }
        }
        if control == "trails.stop" {
            for id in [WORLD_TRAIL, LOCAL_TRAIL] {
                assert!(state(&session, id).points.is_empty());
            }
            assert!(
                extract_trails(session.active().engine().world())
                    .unwrap()
                    .is_empty()
            );
        }
    }
}

#[test]
fn persistent_emitter_cannot_retain_an_outgoing_target_even_when_dormant() {
    for autoplay in [false, true] {
        let mut source = bundle(layers::BASE, true);
        let actors = &mut source.scenes.get_mut(layers::BASE).unwrap().entities;
        actors
            .get_mut(TARGET)
            .unwrap()
            .components
            .remove(PERSISTENT_ENTITY);
        for id in [WORLD_TRAIL, LOCAL_TRAIL] {
            actors
                .get_mut(id)
                .unwrap()
                .components
                .get_mut(TRAIL_EMITTER)
                .unwrap()["autoplay"] = json!(autoplay);
        }
        let error = match WorldSession::from_builder(source, 17, builder()) {
            Ok(_) => panic!("Authored live target must be inside the persistent group"),
            Err(error) => error.to_string(),
        };
        assert!(
            error.contains("Persistent group has outgoing references"),
            "{error}"
        );
    }
}

#[test]
fn no_op_reconcile_preserves_exact_history_and_target_removal_requires_explicit_restart() {
    let source = bundle(layers::BASE, false);
    let mut session = WorldSession::from_builder(source, 17, builder()).unwrap();
    step(&mut session, 4);
    session.step(input(Some("trails.stop"))).unwrap();
    let engine = session.active().engine();
    let checkpoint = engine.checkpoint().unwrap();
    let candidate = engine.edited_candidate(|_| Ok(())).unwrap();
    assert_eq!(candidate.checkpoint().unwrap(), checkpoint);
    assert!(
        engine
            .edited_candidate(|world| {
                world.despawn(TARGET)?;
                Ok(())
            })
            .is_err()
    );
    assert_eq!(
        engine.checkpoint().unwrap(),
        checkpoint,
        "Rejected removal must leave source untouched"
    );
    let mut detached = engine
        .edited_candidate(|world| {
            for id in [WORLD_TRAIL, LOCAL_TRAIL] {
                world.get_mut::<TrailEmitter>(id).unwrap().sample_target = None;
                restart_trail(world, id)?;
            }
            world.despawn(TARGET)?;
            Ok(())
        })
        .unwrap();
    assert!(!detached.world().contains(TARGET));
    for id in [WORLD_TRAIL, LOCAL_TRAIL] {
        let history = detached.world().get::<TrailState>(id).unwrap();
        assert_eq!(history.generation, 1);
        assert!(
            history.points.is_empty(),
            "Rebinding explicitly discards the old tail"
        );
    }
    detached.step(InputState::default()).unwrap();
    detached.checkpoint().unwrap();
}
