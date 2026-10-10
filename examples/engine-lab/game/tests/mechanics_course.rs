//! Attack controls exercise public typed inputs and completed physics queries.
//! These scenes are in-memory test fixtures, not persistent authoring edits.
use engine_core::{Engine, InputState, Sprite, Transform};
use engine_model::{EntityDef, Scene};
use engine_physics2d::{
    BodyKind2d, CharacterController2d, CharacterMotor2d, Collider2d, ColliderShape2d, RigidBody2d,
};
use game::mechanics_course::{
    ATTACK_QUERY_GROUP, BOLT, MELEE_TARGET_GROUP, MechanicsState, MechanicsTarget,
    PROJECTILE_TARGET_GROUP, TARGET, WORLD_GROUP,
};
use serde_json::json;
use std::collections::BTreeMap;

const RIDER: &str = "bc000000-0000-4000-8000-000000000001";
const FLOOR: &str = "bc000000-0000-4000-8000-000000000002";
const PROJECTILE: &str = "bc000000-0000-4000-8000-000000000003";
const MELEE: &str = "bc000000-0000-4000-8000-000000000004";
const VISUAL: &str = "bc000000-0000-4000-8000-000000000005";
const WALL: &str = "bc000000-0000-4000-8000-000000000006";

fn physical(
    position: [f32; 3],
    scale: [f32; 3],
    body: RigidBody2d,
    collider: Collider2d,
) -> EntityDef {
    EntityDef {
        label: "Mechanics test body".into(),
        parent: None,
        components: BTreeMap::from([
            (
                "engine.transform3d@1".into(),
                json!(Transform {
                    translation: position,
                    scale,
                    ..Default::default()
                }),
            ),
            (engine_physics2d::RIGID_BODY2D.into(), json!(body)),
            (engine_physics2d::COLLIDER2D.into(), json!(collider)),
        ]),
    }
}
fn scene() -> Scene {
    let fixed = RigidBody2d {
        kind: BodyKind2d::Fixed,
        ..Default::default()
    };
    let mut rider = physical(
        [0., 0.78, 0.],
        [0.7, 1.5, 1.],
        RigidBody2d {
            kind: BodyKind2d::Kinematic,
            lock_rotation: true,
            ..Default::default()
        },
        Collider2d {
            shape: ColliderShape2d::Capsule,
            memberships: WORLD_GROUP,
            ..Default::default()
        },
    );
    rider.components.insert(
        game::platform_course::RIDER.into(),
        json!({"spawn":[0.,0.78]}),
    );
    rider.components.insert(
        engine_physics2d::CHARACTER_CONTROLLER2D.into(),
        json!(CharacterController2d::default()),
    );
    rider.components.insert(
        engine_physics2d::CHARACTER_MOTOR2D.into(),
        json!(CharacterMotor2d::default()),
    );
    let mut entities = BTreeMap::from([
        (RIDER.into(), rider),
        (
            FLOOR.into(),
            physical(
                [0., -0.5, 0.],
                [40., 1., 1.],
                fixed.clone(),
                Collider2d {
                    memberships: WORLD_GROUP,
                    ..Default::default()
                },
            ),
        ),
    ]);
    // The melee sensor is nearer than the thin projectile sensor. Filtering must
    // let a bolt cross it, while the melee volume ignores the projectile sensor.
    for (id, kind, group, x, width) in [
        (PROJECTILE, "projectile", PROJECTILE_TARGET_GROUP, 0.8, 0.03),
        (MELEE, "melee", MELEE_TARGET_GROUP, 0.4, 0.1),
    ] {
        let mut target = physical(
            [x, 0.78, 0.],
            [width, 1.4, 1.],
            fixed.clone(),
            Collider2d {
                sensor: true,
                memberships: group,
                filter: ATTACK_QUERY_GROUP,
                ..Default::default()
            },
        );
        target
            .components
            .insert(TARGET.into(), json!({"kind":kind}));
        entities.insert(id.into(), target);
    }
    entities.insert(
        VISUAL.into(),
        EntityDef {
            label: "Nonphysical bolt".into(),
            parent: None,
            components: BTreeMap::from([
                (BOLT.into(), json!({})),
                ("engine.transform3d@1".into(), json!(Transform::default())),
                (
                    "engine.sprite@1".into(),
                    json!(Sprite {
                        texture: "a".repeat(64),
                        tint: [1., 1., 1., 0.],
                        ..Default::default()
                    }),
                ),
            ]),
        },
    );
    Scene {
        schema_version: 1,
        id: "bc000000-0000-4000-8000-000000000000".into(),
        label: "Mechanics query policy".into(),
        entities,
    }
}
fn build(source: Scene) -> Engine {
    game::build().unwrap().build(source, 17).unwrap()
}
fn input(fire: bool, melee: bool, restart: bool) -> InputState {
    InputState {
        actions: BTreeMap::from([
            ("lab.mechanics_fire".into(), if fire { 1. } else { 0. }),
            ("lab.mechanics_melee".into(), if melee { 1. } else { 0. }),
            ("lab.platform_restart".into(), if restart { 1. } else { 0. }),
        ]),
     messages: Vec::new(),}
}
fn state(run: &Engine) -> &MechanicsState {
    run.world().resource::<MechanicsState>().unwrap()
}
fn hits(run: &Engine, id: &str) -> u32 {
    run.world().get::<MechanicsTarget>(id).unwrap().hits
}

#[test]
fn thin_sensor_is_hit_between_tick_endpoints_and_masks_separate_attack_kinds() {
    let mut run = build(scene());
    run.step(input(true, true, false)).unwrap();
    assert_eq!(state(&run).shots, 1);
    assert_eq!(state(&run).projectile_hits, 1);
    assert_eq!(state(&run).melee_hits, 1);
    assert_eq!(hits(&run, PROJECTILE), 1);
    assert_eq!(hits(&run, MELEE), 1);
    assert!((state(&run).bolt_position[0] - 0.715).abs() < 0.001);
    assert_eq!(state(&run).bolt_ticks, 0);
    assert_eq!(run.world().get::<Sprite>(VISUAL).unwrap().tint[3], 0.);
    run.advance(12, input(true, true, false)).unwrap();
    assert_eq!(state(&run).shots, 1, "Held fire must not repeat");
    assert_eq!(hits(&run, MELEE), 1, "Held melee must not repeat");
    run.step(InputState::default()).unwrap();
    run.step(input(true, true, false)).unwrap();
    assert_eq!(state(&run).projectile_hits, 2);
    assert_eq!(state(&run).melee_hits, 2);
}

#[test]
fn world_obstacles_stop_projectiles_without_becoming_targets() {
    let mut source = scene();
    source.entities.insert(
        WALL.into(),
        physical(
            [0.5, 0.78, 0.],
            [0.02, 1.4, 1.],
            RigidBody2d {
                kind: BodyKind2d::Fixed,
                ..Default::default()
            },
            Collider2d {
                memberships: WORLD_GROUP,
                ..Default::default()
            },
        ),
    );
    let mut run = build(source);
    run.step(input(true, false, false)).unwrap();
    assert_eq!(state(&run).shots, 1);
    assert_eq!(state(&run).projectile_hits, 0);
    assert_eq!(hits(&run, PROJECTILE), 0);
    assert_eq!(state(&run).bolt_ticks, 0);
    assert!((state(&run).bolt_position[0] - 0.42).abs() < 0.001);
}

#[test]
fn active_bolt_and_held_attack_edges_restore_with_exact_future_state() {
    let mut source = scene();
    source
        .entities
        .get_mut(PROJECTILE)
        .unwrap()
        .components
        .get_mut("engine.transform3d@1")
        .unwrap()["translation"] = json!([6.2, 0.78, 0.]);
    let mut run = build(source);
    run.step(input(true, false, false)).unwrap();
    assert!(state(&run).bolt_ticks > 0);
    assert_eq!(state(&run).projectile_hits, 0);
    assert_eq!(run.world().get::<Sprite>(VISUAL).unwrap().tint[3], 1.);
    let checkpoint =
        serde_json::from_str(&serde_json::to_string(&run.checkpoint().unwrap()).unwrap()).unwrap();
    let mut restored = run.restored_candidate(checkpoint).unwrap();
    for _ in 0..30 {
        run.step(input(true, false, false)).unwrap();
        restored.step(input(true, false, false)).unwrap();
        assert_eq!(run.checkpoint().unwrap(), restored.checkpoint().unwrap());
    }
    assert_eq!(state(&run).shots, 1);
    assert_eq!(state(&run).projectile_hits, 1);
    assert_eq!(hits(&run, PROJECTILE), 1);
}

#[test]
fn restart_resets_counters_once_and_does_not_create_attack_edges() {
    let mut run = build(scene());
    run.step(input(true, true, false)).unwrap();
    assert_eq!(state(&run).shots, 1);
    run.step(input(true, true, true)).unwrap();
    assert_eq!(state(&run).shots, 0);
    assert_eq!(state(&run).projectile_hits, 0);
    assert_eq!(state(&run).melee_hits, 0);
    assert_eq!(hits(&run, PROJECTILE), 0);
    assert_eq!(hits(&run, MELEE), 0);
    assert_eq!(state(&run).bolt_ticks, 0);
    let mut restored = run.restored_candidate(run.checkpoint().unwrap()).unwrap();
    for controls in [
        input(true, true, true),
        input(false, false, true),
        input(true, true, true),
        input(true, true, true),
    ] {
        run.step(controls.clone()).unwrap();
        restored.step(controls).unwrap();
        assert_eq!(run.checkpoint().unwrap(), restored.checkpoint().unwrap());
    }
    assert_eq!(
        state(&run).shots,
        1,
        "Holding restart must not erase a later new fire edge"
    );
    assert_eq!(hits(&run, PROJECTILE), 1);
    assert_eq!(hits(&run, MELEE), 1);
}

#[test]
fn absent_course_is_inert_and_malformed_authority_or_target_filters_reject() {
    let mut empty = scene();
    empty.entities.clear();
    let mut run = build(empty);
    run.step(input(true, true, true)).unwrap();
    assert_eq!(state(&run).shots, 0);
    for invalid in [
        "missing_rider",
        "missing_bolt",
        "parented_bolt",
        "physical_bolt",
        "nonsensor",
        "wrong_group",
        "excluded_query",
        "moving_target",
        "multiple_bolts",
    ] {
        let mut source = scene();
        match invalid {
            "missing_rider" => {
                source.entities.remove(RIDER);
            }
            "missing_bolt" => {
                source.entities.remove(VISUAL);
            }
            "parented_bolt" => source.entities.get_mut(VISUAL).unwrap().parent = Some(FLOOR.into()),
            "physical_bolt" => {
                source.entities.get_mut(VISUAL).unwrap().components.insert(
                    engine_physics2d::RIGID_BODY2D.into(),
                    json!(RigidBody2d::default()),
                );
            }
            "nonsensor" => {
                source
                    .entities
                    .get_mut(PROJECTILE)
                    .unwrap()
                    .components
                    .get_mut(engine_physics2d::COLLIDER2D)
                    .unwrap()["sensor"] = json!(false)
            }
            "wrong_group" => {
                source
                    .entities
                    .get_mut(PROJECTILE)
                    .unwrap()
                    .components
                    .get_mut(engine_physics2d::COLLIDER2D)
                    .unwrap()["memberships"] = json!(MELEE_TARGET_GROUP)
            }
            "excluded_query" => {
                source
                    .entities
                    .get_mut(PROJECTILE)
                    .unwrap()
                    .components
                    .get_mut(engine_physics2d::COLLIDER2D)
                    .unwrap()["filter"] = json!(1)
            }
            "moving_target" => {
                source
                    .entities
                    .get_mut(PROJECTILE)
                    .unwrap()
                    .components
                    .get_mut(engine_physics2d::RIGID_BODY2D)
                    .unwrap()["kind"] = json!("dynamic")
            }
            "multiple_bolts" => {
                source
                    .entities
                    .insert(WALL.into(), source.entities[VISUAL].clone());
            }
            _ => unreachable!(),
        }
        assert!(
            game::build().unwrap().build(source, 17).is_err(),
            "accepted {invalid}"
        );
    }
}
