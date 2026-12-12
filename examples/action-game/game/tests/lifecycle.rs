//! Authoring/hierarchy fixtures and a real input-only fall/recovery playthrough.
#[path = "../test_support/scene.rs"]
mod scene;

use engine_core::{Engine, EngineBuilder, InputState, SystemDescriptor, Transform};
use engine_model::{EntityDef, Scene};
use engine_physics::CharacterMotor;
use game::{DroneRoster, PLAYER, Phase, RIG, SignalState};
use glam::{Quat, Vec3};
use serde_json::json;
use std::collections::BTreeMap;

fn authored_scene(builder: &EngineBuilder) -> Scene {
    scene::load(builder, "main")
}
fn input(actions: &[(&str, f32)]) -> InputState {
    InputState {
        actions: actions
            .iter()
            .map(|(name, value)| (name.to_string(), *value))
            .collect(),
        messages: Vec::new(),
    }
}
fn state(engine: &Engine) -> &SignalState {
    engine.world().resource::<SignalState>().unwrap()
}
fn anchor(position: [f32; 3], yaw: f32, scale: f32) -> EntityDef {
    EntityDef {
        label: "Nonphysical authored anchor".into(),
        parent: None,
        components: BTreeMap::from([(
            "engine.transform3d@1".into(),
            json!(Transform {
                translation: position,
                rotation: Quat::from_rotation_y(yaw).to_array(),
                scale: [scale; 3],
            }),
        )]),
    }
}
fn assert_near(actual: Vec3, expected: Vec3) {
    assert!(
        (actual - expected).length() < 0.00005,
        "actual {actual:?}; expected {expected:?}"
    );
}

#[test]
fn partial_authoring_scenes_step_without_game_references_or_panics() {
    for with_controller in [false, true] {
        let builder = game::build().unwrap();
        let mut scene = authored_scene(&builder);
        let player = if with_controller {
            scene.entities[PLAYER].clone()
        } else {
            anchor([0., 2., 0.], 0., 1.)
        };
        scene.entities = BTreeMap::from([(PLAYER.into(), player)]);
        let mut engine = builder.build(scene, 17).unwrap();
        for _ in 0..3 {
            engine.step(InputState::default()).unwrap();
        }
        engine.checkpoint().unwrap();
    }
}

#[test]
fn live_rig_overlay_matches_materialized_scene_diagnostics() {
    let builder = game::build().unwrap();
    let scene = authored_scene(&builder);
    let engine = builder.build(scene, 17).unwrap();
    let world = engine.world();
    let original = world.scene().unwrap();
    let registry = world.model_registry();
    let present = original
        .entities
        .values()
        .flat_map(|e| e.components.keys().map(String::as_str))
        .collect();
    assert!(
        registry
            .runtime_validation_components(&present)
            .contains(engine_features::RIG)
    );
    assert!(
        world
            .validate_scene_overlay(&BTreeMap::new())
            .unwrap()
            .is_empty()
    );

    let check_replacement = |id: &str, replacement: EntityDef| {
        let overlay = BTreeMap::from([(id.to_owned(), replacement)]);
        let diagnostics = world.validate_scene_overlay(&overlay).unwrap();
        let mut candidate = original.clone();
        candidate.entities.extend(overlay);
        let expected = candidate.validate_with_registry(registry);
        assert!(!expected.is_empty());
        assert_eq!(diagnostics, expected);
    };

    // An untouched rig must still diagnose references to renamed joints.
    let rig = world.get::<engine_features::Rig>(RIG).unwrap();
    let name = &rig.clips.values().next().unwrap().tracks[0].joint;
    let (id, joint) = original
        .entities
        .iter()
        .find(|(_, e)| {
            e.components
                .get(engine_features::JOINT)
                .is_some_and(|v| v["rig"] == RIG && v["name"] == name.as_str())
        })
        .unwrap();
    let mut renamed = joint.clone();
    renamed.components.get_mut(engine_features::JOINT).unwrap()["name"] = json!("renamed_joint");
    check_replacement(id, renamed);

    // A replaced rig must use the new definition, never the old live tracks.
    let mut changed = original.entities[RIG].clone();
    changed.components.get_mut(engine_features::RIG).unwrap()["clips"] = json!({});
    check_replacement(RIG, changed);
    assert_eq!(world.scene().unwrap(), original);
}

#[test]
fn playable_scene_rejects_missing_player_rig_clips_and_relay_audio() {
    for (missing, expected) in [
        ("player", "player character controller"),
        // The imported character's machine validates these dependencies before
        // game startup. Both failures must still identify the missing contract.
        ("rig", "engine.rig@1"),
        ("jump clip", "missing rig clip jump"),
        ("audio", "relay audio source"),
    ] {
        let builder = game::build().unwrap();
        let mut scene = authored_scene(&builder);
        match missing {
            "player" => scene
                .entities
                .get_mut(PLAYER)
                .unwrap()
                .components
                .retain(|name, _| name == "engine.transform3d@1"),
            "rig" => {
                for entity in scene.entities.values_mut() {
                    entity.components.remove("engine.joint@1");
                }
                scene
                    .entities
                    .get_mut(RIG)
                    .unwrap()
                    .components
                    .remove("engine.rig@1");
            }
            "jump clip" => {
                scene
                    .entities
                    .get_mut(RIG)
                    .unwrap()
                    .components
                    .get_mut("engine.rig@1")
                    .unwrap()["clips"]
                    .as_object_mut()
                    .unwrap()
                    .remove("jump");
            }
            "audio" => {
                scene
                    .entities
                    .get_mut(game::SOUND)
                    .unwrap()
                    .components
                    .remove("engine.audio_source@1");
            }
            _ => unreachable!(),
        }
        let error = builder
            .build(scene, 17)
            .err()
            .expect("Incomplete gameplay must fail at startup");
        assert!(error.contains(expected), "{missing}: {error}");
    }
}

#[test]
fn authored_relay_progress_survives_checkpoint_and_restart() {
    let make = || {
        let builder = game::build().unwrap();
        let mut scene = authored_scene(&builder);
        for entity in scene.entities.values_mut() {
            if let Some(relay) = entity.components.get_mut(game::RELAY) {
                relay["activated"] = json!(relay["index"] == 0);
            }
        }
        scene
            .entities
            .get_mut(PLAYER)
            .unwrap()
            .components
            .get_mut("engine.transform3d@1")
            .unwrap()["translation"] = json!([7., 2.95, -1.5]);
        builder.build(scene, 17).unwrap()
    };
    let mut original = make();
    assert_eq!(state(&original).relays, 1);
    assert!(state(&original).status.contains("Restore relay"));
    original.step(input(&[("interact", 1.)])).unwrap();
    assert_eq!(state(&original).relays, 2);
    assert!(state(&original).status.starts_with("Amber relay"));
    let checkpoint = serde_json::to_string(&original.checkpoint().unwrap()).unwrap();
    let mut restored = make();
    restored
        .restore(serde_json::from_str(&checkpoint).unwrap())
        .unwrap();
    for engine in [&mut original, &mut restored] {
        engine.step(input(&[("restart", 1.)])).unwrap();
        assert_eq!(state(engine).relays, 1);
        assert!(state(engine).status.contains("Restore relay"));
        assert_eq!(state(engine).phase, Phase::Playing);
        for id in engine.world().query::<game::Relay>() {
            let relay = engine.world().get::<game::Relay>(&id).unwrap();
            assert_eq!(relay.activated, relay.index == 0);
        }
    }
    assert_eq!(original.snapshot().unwrap(), restored.snapshot().unwrap());
}

#[test]
fn all_authored_relays_allow_normal_input_extraction() {
    let builder = game::build().unwrap();
    let mut scene = authored_scene(&builder);
    for entity in scene.entities.values_mut() {
        if let Some(relay) = entity.components.get_mut(game::RELAY) {
            relay["activated"] = json!(true);
        }
    }
    scene
        .entities
        .get_mut(PLAYER)
        .unwrap()
        .components
        .get_mut("engine.transform3d@1")
        .unwrap()["translation"] = json!(game::EXTRACTION);
    let mut engine = builder.build(scene, 17).unwrap();
    assert_eq!(state(&engine).relays, 3);
    assert!(state(&engine).status.contains("Extract and secure"));
    assert_eq!(state(&engine).phase, Phase::Playing);
    engine.step(input(&[("interact", 1.)])).unwrap();
    assert_eq!(state(&engine).phase, Phase::Complete);
}

#[test]
fn yard_guidance_tracks_remaining_sentinels_and_the_authored_exit() {
    let builder = game::build().unwrap();
    let mut yard = scene::load(&builder, "relay-yard");
    for entity in yard.entities.values_mut() {
        if let Some(relay) = entity.components.get_mut(game::RELAY) {
            relay["activated"] = json!(true);
        }
    }
    let mut locked = builder.build(yard.clone(), 17).unwrap();
    locked.step(input(&[("interact", 1.)])).unwrap();
    assert_eq!(state(&locked).phase, Phase::Playing);
    assert!(state(&locked).status.contains("4 remaining sentinels"));

    let settings = yard
        .entities
        .values_mut()
        .find_map(|entity| entity.components.get_mut(game::campaign::SETTINGS))
        .unwrap();
    settings["required_kills"] = json!(0);
    settings["extraction"] = json!([0., 0.95, 14.]);
    let mut moved = game::build().unwrap().build(yard, 17).unwrap();
    moved.step(input(&[("interact", 1.)])).unwrap();
    assert_eq!(state(&moved).phase, Phase::Playing);
    assert_eq!(state(&moved).status, "Extraction  ·  behind  ·  6 m");
}

#[test]
fn transformed_player_and_rig_keep_world_feet_facing_and_authored_restart_position() {
    let builder = game::build().unwrap();
    let mut scene = authored_scene(&builder);
    let player_anchor = game::id(950);
    let rig_anchor = game::id(951);
    scene
        .entities
        .insert(player_anchor.clone(), anchor([3., 0., -2.], 0.4, 1.25));
    scene
        .entities
        .insert(rig_anchor.clone(), anchor([-5., 0., 2.], -0.3, 0.75));
    scene.entities.get_mut(PLAYER).unwrap().parent = Some(player_anchor);
    scene.entities.get_mut(RIG).unwrap().parent = Some(rig_anchor);
    let mut engine = builder.build(scene, 17).unwrap();
    let authored_spawn = game::rules::position(engine.world(), PLAYER).unwrap();
    assert_eq!(state(&engine).spawn, authored_spawn.to_array());
    engine.step(InputState::default()).unwrap();
    for _ in 0..8 {
        engine.step(input(&[("move_x", 0.5)])).unwrap();
        let capsule = engine.world().world_matrix(PLAYER).unwrap();
        let foot = capsule.transform_point3(Vec3::ZERO)
            - Vec3::Y * capsule.transform_vector3(Vec3::Y).length() * 0.5;
        assert_near(game::rules::position(engine.world(), RIG).unwrap(), foot);
        let facing = Quat::from_rotation_y(state(&engine).facing);
        let actual = Quat::from_array(engine.world().world_transform(RIG).unwrap().rotation);
        assert!(actual.dot(facing).abs() > 0.99999);
    }
    engine.step(input(&[("restart", 1.)])).unwrap();
    let restarted = game::rules::position(engine.world(), PLAYER).unwrap();
    assert!(
        (restarted.x - authored_spawn.x).abs() < 0.00005
            && (restarted.z - authored_spawn.z).abs() < 0.00005
    );
    // Physics also runs on the restart tick; floor skin correction/gravity can
    // change height. Restart does not reset solver history or the world clock.
    assert!((restarted.y - authored_spawn.y).abs() < 0.05);
    assert_eq!(state(&engine).spawn, authored_spawn.to_array());
    assert_eq!(state(&engine).respawn, authored_spawn.to_array());
    engine.checkpoint().unwrap();
}

#[test]
fn follow_rig_rejects_a_parent_that_cannot_preserve_its_world_facing() {
    let builder = game::build().unwrap();
    let mut scene = authored_scene(&builder);
    let parent = game::id(950);
    let mut definition = anchor([0.; 3], 0.3, 1.);
    definition
        .components
        .get_mut("engine.transform3d@1")
        .unwrap()["scale"] = json!([1., 2., 1.]);
    scene.entities.insert(parent.clone(), definition);
    scene.entities.get_mut(RIG).unwrap().parent = Some(parent);
    assert!(
        scene
            .validate_with_registry(builder.model_registry())
            .iter()
            .any(|error| error.code == "signal_rig_parent")
    );
    assert!(builder.build(scene, 17).is_err());
}

fn drone_group_scene(builder: &EngineBuilder) -> Scene {
    let mut scene = authored_scene(builder);
    let drone = game::id(200);
    let parent = game::id(960);
    let rig = game::id(961);
    let joint = game::id(962);
    let shell = game::id(963);
    scene
        .entities
        .insert(parent.clone(), anchor([0., 0., 0.], 0.2, 1.2));
    scene.entities.get_mut(&drone).unwrap().parent = Some(parent);
    let mut visual = anchor([0., 0.2, 0.], 0., 1.);
    visual.parent = Some(drone);
    visual.components.insert(
        "engine.rig@1".into(),
        json!({
            "autoplay":"hover",
            "clips":{"hover":{"duration_ticks":60,"looped":true,"tracks":[{
                "joint":"lamp","property":"translation","keys":[
                    {"tick":0,"value":[0,0.5,0]},{"tick":60,"value":[0,0.7,0]}
                ]
            }],"markers":[]}}
        }),
    );
    scene.entities.insert(rig.clone(), visual);
    let mut bone = anchor([0., 0.5, 0.], 0., 1.);
    bone.parent = Some(rig.clone());
    bone.components.insert(
        "engine.joint@1".into(),
        json!({
            "rig":rig,"name":"lamp","rest":Transform {translation:[0.,0.5,0.],..Default::default()}
        }),
    );
    scene.entities.insert(joint.clone(), bone);
    let mut lamp = anchor([0.; 3], 0., 0.2);
    lamp.parent = Some(joint);
    lamp.components.insert(
        "engine.shape@1".into(),
        json!({"kind":"sphere","color":[0.1,0.8,0.9]}),
    );
    scene.entities.insert(shell, lamp);
    scene
}

#[test]
fn restart_restores_complete_drone_rig_groups_under_their_external_authored_parent() {
    let mut builder = game::build().unwrap();
    // The fixture removes a group through the public world API, just as a kill does.
    // Restart itself must restore saved authored definitions, not test replacement data.
    builder
        .add_system(
            SystemDescriptor::new("test.remove_drone")
                .after("signal.controls")
                .before("physics.step"),
            |world, context| {
                if context.tick == 3 {
                    world.despawn(&game::id(200))?;
                }
                Ok(())
            },
        )
        .unwrap();
    let scene = drone_group_scene(&builder);
    let make = || builder.clone().build(scene.clone(), 17).unwrap();
    let mut engine = make();
    let expected = game::rules::position(engine.world(), &game::id(200)).unwrap();
    let roster = engine.world().resource::<DroneRoster>().unwrap();
    assert_eq!(roster.roots().len(), 4);
    for number in [200, 961, 962, 963] {
        assert!(roster.entities.contains_key(&game::id(number)));
    }
    assert!(
        !roster.entities.contains_key(&game::id(960)),
        "External anchors must remain in the live world"
    );
    engine.advance(4, InputState::default()).unwrap();
    for number in [200, 961, 962, 963] {
        assert!(!engine.world().contains(&game::id(number)));
    }
    let checkpoint = serde_json::to_string(&engine.checkpoint().unwrap()).unwrap();
    let mut restored = make();
    restored
        .restore(serde_json::from_str(&checkpoint).unwrap())
        .unwrap();
    for engine in [&mut engine, &mut restored] {
        engine.step(input(&[("restart", 1.)])).unwrap();
        for number in [200, 961, 962, 963] {
            assert!(engine.world().contains(&game::id(number)));
        }
        assert_eq!(
            engine.world().parent(&game::id(200)),
            Some(game::id(960).as_str())
        );
        let actual = game::rules::position(engine.world(), &game::id(200)).unwrap();
        assert!((actual.x - expected.x).abs() < 0.00005 && (actual.z - expected.z).abs() < 0.00005);
        assert_eq!(
            engine
                .world()
                .get::<CharacterMotor>(&game::id(200))
                .unwrap()
                .desired_velocity,
            [0., 0.]
        );
        engine.checkpoint().unwrap();
    }
    assert_eq!(engine.snapshot().unwrap(), restored.snapshot().unwrap());
}

#[test]
fn invalid_saved_external_parent_is_rejected_without_replacing_the_running_world() {
    let builder = game::build().unwrap();
    let mut engine = builder
        .clone()
        .build(drone_group_scene(&builder), 17)
        .unwrap();
    let before = engine.snapshot().unwrap();
    let mut checkpoint = engine.checkpoint().unwrap();
    checkpoint
        .resources
        .get_mut("signal.drone_roster@1")
        .unwrap()["entities"][game::id(200)]["parent"] = json!(game::id(999));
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
    assert!(
        engine
            .restore(checkpoint)
            .unwrap_err()
            .contains("Saved drone groups")
    );
    assert_eq!(before, engine.snapshot().unwrap());
}

#[test]
fn walking_into_the_gap_preserves_the_pending_respawn_across_an_exact_checkpoint() {
    let builder = game::build().unwrap();
    let scene = authored_scene(&builder);
    let make = || builder.clone().build(scene.clone(), 17).unwrap();
    let mut engine = make();
    engine.advance(5, InputState::default()).unwrap();
    // Reach the clear west-side path, then deliberately stop inside the open gap.
    // The test never edits poses, motors, health or resources.
    for _ in 0..180 {
        if game::rules::position(engine.world(), PLAYER).unwrap().x <= -9.45 {
            break;
        }
        engine.step(input(&[("move_x", -1.)])).unwrap();
    }
    let mut reached_gap = false;
    for _ in 0..360 {
        let position = game::rules::position(engine.world(), PLAYER).unwrap();
        if position.z <= -4.9 {
            reached_gap = true;
            break;
        }
        let attack = state(&engine).pulse_cooldown == 0 && !state(&engine).attack_held;
        let direction = Vec3::new(-9.5 - position.x, 0., -1.).normalize();
        engine
            .step(input(&[
                ("move_x", direction.x),
                ("move_z", direction.z),
                ("attack", f32::from(attack)),
            ]))
            .unwrap();
    }
    assert!(
        reached_gap,
        "Player failed to walk to the gap: {:?}",
        game::rules::position(engine.world(), PLAYER).unwrap()
    );
    let prior_damage = state(&engine).damage_taken;
    for _ in 0..120 {
        if state(&engine).respawn_pending {
            break;
        }
        engine.step(InputState::default()).unwrap();
    }
    assert!(
        state(&engine).respawn_pending,
        "Fall must queue a respawn before the next physics step"
    );
    assert_eq!(state(&engine).phase, Phase::Playing);
    assert_eq!(state(&engine).damage_taken, prior_damage + 25);
    assert!(game::rules::position(engine.world(), PLAYER).unwrap().y < -5.);
    let checkpoint = serde_json::to_string(&engine.checkpoint().unwrap()).unwrap();
    let mut restored = make();
    restored
        .restore(serde_json::from_str(&checkpoint).unwrap())
        .unwrap();
    for tick in 0..90 {
        engine.step(InputState::default()).unwrap();
        restored.step(InputState::default()).unwrap();
        assert_eq!(engine.snapshot().unwrap(), restored.snapshot().unwrap());
        if tick == 0 {
            assert!(!state(&engine).respawn_pending);
            let actual = game::rules::position(engine.world(), PLAYER).unwrap();
            let expected = Vec3::from_array(state(&engine).respawn);
            assert!(
                (actual.x - expected.x).abs() < 0.00005 && (actual.z - expected.z).abs() < 0.00005,
                "Respawn must use saved world coordinates: {actual:?}, {expected:?}"
            );
            // The same tick applies floor skin/ground snap after the teleport.
            assert!((actual.y - expected.y).abs() < 0.05);
        }
    }
}
