//! Character-only surface rules must not weaken rigid-body or checkpoint contracts.
#[allow(dead_code)]
#[path = "../examples/support/fixture.rs"]
mod fixture;
#[allow(dead_code)]
#[path = "../examples/support/platforms.rs"]
mod platforms;
use engine_core::{Engine, InputState, SystemDescriptor, Transform};
use engine_physics2d::*;
use platforms::*;
use serde_json::json;

const OTHER: &str = "c2d00000-0000-4000-8000-000000000004";
const OBSTACLE: &str = "c2d00000-0000-4000-8000-000000000005";

fn make(source: engine_model::Scene) -> Engine {
    builder().unwrap().build(source, 17).unwrap()
}

fn settle(run: &mut Engine, support: &str) {
    run.advance(60, InputState::default()).unwrap();
    assert_eq!(motor(run).support.as_deref(), Some(support));
    assert!(motor(run).grounded);
}

#[test]
fn rises_through_underside_then_lands_when_descending() {
    let mut source = scene(false);
    source
        .entities
        .get_mut(PLAYER)
        .unwrap()
        .components
        .get_mut("engine.transform3d@1")
        .unwrap()["translation"] = json!([0., 1.15, 2.]);
    let mut run = make(source);
    settle(&mut run, LOWER);
    run.step(input(0., true, false, [0., 0.])).unwrap();
    let mut peak = position(&run, PLAYER)[1];
    let mut crossed_while_rising = false;
    for _ in 0..150 {
        run.step(InputState::default()).unwrap();
        peak = peak.max(position(&run, PLAYER)[1]);
        if motor(&run).vertical_velocity > 0. && position(&run, PLAYER)[1] > 3.2 {
            crossed_while_rising = true;
            assert!(!motor(&run).grounded);
            assert!(motor(&run).support.is_none());
        }
    }
    assert!(
        crossed_while_rising && peak > 4.5,
        "Underside stopped ascent: {peak}"
    );
    assert_eq!(motor(&run).support.as_deref(), Some(UPPER));
    assert!((position(&run, PLAYER)[1] - 4.12).abs() < 0.06);
    assert_eq!(position(&run, PLAYER)[2], 2.);
}

#[test]
fn drop_is_consumed_ignores_only_current_surface_and_restores_exactly() {
    let source = scene(false);
    let mut run = make(source.clone());
    settle(&mut run, UPPER);
    run.step(input(0., false, true, [0., 0.])).unwrap();
    assert!(!motor(&run).drop_through);
    assert_eq!(motor(&run).ignored_platform.as_deref(), Some(UPPER));
    assert_ne!(motor(&run).support.as_deref(), Some(UPPER));
    let saved =
        serde_json::from_str(&serde_json::to_string(&run.checkpoint().unwrap()).unwrap()).unwrap();
    let mut restored = builder()
        .unwrap()
        .restore_checkpoint(source, saved)
        .unwrap();
    for _ in 0..90 {
        run.step(InputState::default()).unwrap();
        restored.step(InputState::default()).unwrap();
        assert_eq!(run.snapshot().unwrap(), restored.snapshot().unwrap());
        assert_eq!(run.checkpoint().unwrap(), restored.checkpoint().unwrap());
    }
    assert_eq!(motor(&run).support.as_deref(), Some(LOWER));
    assert!(motor(&run).ignored_platform.is_none());
}

#[test]
fn drop_ignore_clears_on_horizontal_separation_before_the_capsule_is_below() {
    let mut source = scene(false);
    source
        .entities
        .get_mut(UPPER)
        .unwrap()
        .components
        .get_mut("engine.transform3d@1")
        .unwrap()["scale"] = json!([0.8, 0.4, 1.]);
    let mut run = make(source);
    settle(&mut run, UPPER);
    run.step(input(0., false, true, [0., 0.])).unwrap();
    for _ in 0..12 {
        run.step(input(1., false, false, [0., 0.])).unwrap();
    }
    assert!(position(&run, PLAYER)[0] > 0.9);
    assert!(
        position(&run, PLAYER)[1] + 0.9 > 2.8,
        "Fixture already cleared the underside"
    );
    assert!(motor(&run).ignored_platform.is_none());
}

#[test]
fn horizontal_vertical_and_diagonal_carry_apply_once_and_restore_exactly() {
    for velocity in [[3., 0.], [0., 1.5], [0., -1.5], [1.5, 0.75]] {
        let source = scene(true);
        let mut run = make(source.clone());
        settle(&mut run, UPPER);
        let before = position(&run, PLAYER);
        let platform_before = position(&run, UPPER);
        let controls = input(0., false, false, velocity);
        for _ in 0..15 {
            run.step(controls.clone()).unwrap();
        }
        let cp = serde_json::from_str(&serde_json::to_string(&run.checkpoint().unwrap()).unwrap())
            .unwrap();
        let mut restored = builder().unwrap().restore_checkpoint(source, cp).unwrap();
        for _ in 0..15 {
            run.step(controls.clone()).unwrap();
            restored.step(controls.clone()).unwrap();
            assert_eq!(run.checkpoint().unwrap(), restored.checkpoint().unwrap());
        }
        for (axis, speed) in velocity.iter().enumerate() {
            let moved = position(&run, PLAYER)[axis] - before[axis];
            let carrier = position(&run, UPPER)[axis] - platform_before[axis];
            assert!((carrier - speed * 0.5).abs() < 0.001);
            assert!(
                (moved - carrier).abs() < 0.015,
                "Carry {velocity:?}: actor {moved}, platform {carrier}"
            );
            assert!((motor(&run).requested_carry[axis] - speed / 60.).abs() < 0.00001);
            assert!(
                (motor(&run).applied_carry[axis] - motor(&run).requested_carry[axis]).abs() < 0.001
            );
        }
        assert!(!motor(&run).carry_blocked);
        assert_eq!(motor(&run).support.as_deref(), Some(UPPER));
    }
}

#[test]
fn jumping_detaches_without_inheriting_carrier_velocity() {
    let mut run = make(scene(true));
    settle(&mut run, UPPER);
    run.advance(10, input(0., false, false, [3., 0.])).unwrap();
    let start = position(&run, PLAYER);
    run.step(input(0., true, false, [3., 0.])).unwrap();
    assert!(motor(&run).support.is_none());
    assert!(!motor(&run).grounded && !motor(&run).jump);
    assert_eq!(motor(&run).requested_carry, [0., 0.]);
    assert_eq!(motor(&run).applied_carry, [0., 0.]);
    run.advance(15, input(0., false, false, [3., 0.])).unwrap();
    assert!((position(&run, PLAYER)[0] - start[0]).abs() < 0.001);
    assert!(position(&run, PLAYER)[1] > start[1] + 1.);
}

#[test]
fn solid_support_reports_identity_without_opt_in_carry_or_drop() {
    let mut source = scene(true);
    source
        .entities
        .get_mut(UPPER)
        .unwrap()
        .components
        .remove(CHARACTER_PLATFORM2D);
    source.entities.insert(
        OBSTACLE.into(),
        fixture::entity(
            [1.2, 4.3, 0.],
            [0.3, 3., 1.],
            BodyKind2d::Fixed,
            ColliderShape2d::Box,
        ),
    );
    let mut run = make(source);
    settle(&mut run, UPPER);
    let start = position(&run, PLAYER);
    run.step(input(0., false, true, [3., 0.])).unwrap();
    assert!(!motor(&run).drop_through);
    assert!(motor(&run).ignored_platform.is_none());
    run.advance(10, input(0., false, false, [3., 0.])).unwrap();
    assert_eq!(motor(&run).requested_carry, [0., 0.]);
    assert!((position(&run, PLAYER)[0] - start[0]).abs() < 0.01);
    assert_eq!(motor(&run).support.as_deref(), Some(UPPER));
    // Exercise the contact/slide path with own movement into a wall. Unmarked
    // supports must not inject implicit kinematic friction into displacement.
    for _ in 0..30 {
        let previous = position(&run, PLAYER)[0];
        run.step(input(0.5, false, false, [3., 0.])).unwrap();
        assert!(position(&run, PLAYER)[0] - previous <= 0.0501);
        assert_eq!(motor(&run).requested_carry, [0., 0.]);
    }
    assert!((0.5..0.66).contains(&position(&run, PLAYER)[0]));
}

#[test]
fn walls_and_ceilings_clip_carried_displacement_and_report_blocking() {
    for ceiling in [false, true] {
        let mut source = scene(true);
        source.entities.insert(
            OBSTACLE.into(),
            fixture::entity(
                if ceiling {
                    [0., 5.45, 0.]
                } else {
                    [1.2, 4.3, 0.]
                },
                if ceiling {
                    [8., 0.25, 1.]
                } else {
                    [0.3, 3., 1.]
                },
                BodyKind2d::Fixed,
                ColliderShape2d::Box,
            ),
        );
        let mut run = make(source);
        settle(&mut run, UPPER);
        let axis = usize::from(ceiling);
        let velocity = if ceiling { [0., 1.5] } else { [3., 0.] };
        let mut blocked = false;
        for _ in 0..40 {
            run.step(input(0., false, false, velocity)).unwrap();
            if motor(&run).carry_blocked {
                blocked = true;
                assert!(motor(&run).applied_carry[axis] < motor(&run).requested_carry[axis]);
                break;
            }
        }
        assert!(blocked, "No blocked carry against ceiling={ceiling}");
        let current = position(&run, PLAYER);
        if ceiling {
            assert!(current[1] + 0.9 < 5.33, "Ceiling penetration {current:?}");
        } else {
            assert!(current[0] + 0.4 < 1.06, "Wall penetration {current:?}");
        }
        for _ in 0..5 {
            run.step(input(0., false, false, velocity)).unwrap();
            let current = position(&run, PLAYER);
            if ceiling {
                assert!(
                    current[1] + 0.9 < 5.33,
                    "Later ceiling penetration: {current:?}"
                );
            } else {
                assert!(
                    current[0] + 0.4 < 1.06,
                    "Later wall penetration: {current:?}"
                );
            }
        }
    }
}

#[test]
fn mutual_masks_exclude_one_way_support() {
    for kind in ["surface_filter", "character_filter", "surface_membership"] {
        let mut source = scene(false);
        match kind {
            "surface_filter" => {
                source
                    .entities
                    .get_mut(UPPER)
                    .unwrap()
                    .components
                    .get_mut(COLLIDER2D)
                    .unwrap()["filter"] = json!(0)
            }
            "character_filter" => {
                source
                    .entities
                    .get_mut(UPPER)
                    .unwrap()
                    .components
                    .get_mut(COLLIDER2D)
                    .unwrap()["memberships"] = json!(2);
                source
                    .entities
                    .get_mut(PLAYER)
                    .unwrap()
                    .components
                    .get_mut(COLLIDER2D)
                    .unwrap()["filter"] = json!(1);
            }
            _ => {
                source
                    .entities
                    .get_mut(UPPER)
                    .unwrap()
                    .components
                    .get_mut(COLLIDER2D)
                    .unwrap()["memberships"] = json!(0)
            }
        }
        let mut run = make(source);
        settle(&mut run, LOWER);
        assert!(position(&run, PLAYER)[1] < 1.2);
    }
}

#[test]
fn support_removal_and_teleports_do_not_carry_from_stale_contact() {
    for mutation in ["remove", "platform_teleport", "character_teleport"] {
        let mut build = builder().unwrap();
        build
            .register_resource("platforms.test_mutation@1", mutation.to_owned(), |_| Ok(()))
            .unwrap();
        build
            .add_system(
                SystemDescriptor::new("platforms.discontinuity").before("platforms.controls"),
                |world, context| {
                    if context.tick == 60 {
                        let mutation = world.resource::<String>().unwrap().clone();
                        if mutation == "remove" {
                            world.despawn(UPPER)?;
                        } else {
                            let id = if mutation == "platform_teleport" {
                                UPPER
                            } else {
                                PLAYER
                            };
                            let mut transform = world.get::<Transform>(id).unwrap().clone();
                            transform.translation[0] = 12.;
                            world.insert(id, transform)?;
                        }
                    }
                    Ok(())
                },
            )
            .unwrap();
        let mut run = build.build(scene(true), 17).unwrap();
        settle(&mut run, UPPER);
        run.step(input(0., false, false, [3., 0.])).unwrap();
        let expected_x = if mutation == "character_teleport" {
            12.
        } else {
            0.
        };
        assert!(
            (position(&run, PLAYER)[0] - expected_x).abs() < 0.001,
            "{mutation}"
        );
        assert!(
            motor(&run).support.is_none(),
            "{mutation}: {:?}",
            motor(&run)
        );
        assert_eq!(motor(&run).requested_carry, [0., 0.]);
    }
}

#[test]
fn one_way_tag_does_not_change_dynamic_bodies_or_ray_queries() {
    for rising in [false, true] {
        let mut source = scene(false);
        source.entities.remove(PLAYER);
        let mut ball = fixture::entity(
            [1., if rising { 1.8 } else { 6. }, 0.],
            [0.6, 0.6, 1.],
            BodyKind2d::Dynamic,
            ColliderShape2d::Circle,
        );
        if rising {
            ball.components.get_mut(RIGID_BODY2D).unwrap()["velocity"] = json!([0., 10.]);
            ball.components.get_mut(RIGID_BODY2D).unwrap()["gravity_scale"] = json!(0);
        }
        source.entities.insert(OTHER.into(), ball);
        let mut run = fixture::builder().unwrap().build(source, 17).unwrap();
        let hit = ray_cast(
            run.world(),
            &RayQuery2d {
                origin: [2., 2.],
                direction: [0., 1.],
                max_distance: 2.,
                ..Default::default()
            },
        )
        .unwrap()
        .unwrap();
        assert_eq!(hit.entity_id, UPPER);
        run.advance(90, InputState::default()).unwrap();
        let y = position(&run, OTHER)[1];
        if rising {
            assert!(y < 2.53, "Rigid body passed through underside: {y}");
        } else {
            assert!((y - 3.5).abs() < 0.06, "Rigid body failed to land: {y}");
        }
    }
}

#[test]
fn equal_height_support_tie_uses_uuid_even_after_allocation_order_changes() {
    for late_lower_uuid in [false, true] {
        let mut source = scene(false);
        source.entities.insert(
            UPPER.into(),
            platform([-1., 3., 0.], [2., 0.4, 1.], false, true),
        );
        source.entities.insert(
            OTHER.into(),
            platform([1., 3., 0.], [2., 0.4, 1.], false, true),
        );
        let mut build = builder().unwrap();
        if late_lower_uuid {
            source.entities.remove(UPPER).unwrap();
            build
                .add_system(
                    SystemDescriptor::new("platforms.late_support").before("platforms.controls"),
                    |world, context| {
                        if context.tick == 1 {
                            world.spawn(
                                UPPER,
                                platform([-1., 3., 0.], [2., 0.4, 1.], false, true),
                            )?;
                        }
                        Ok(())
                    },
                )
                .unwrap();
        }
        let mut run = build.build(source, 17).unwrap();
        settle(&mut run, UPPER);
        assert_eq!(motor(&run).support.as_deref(), Some(UPPER));
    }
}

#[test]
fn malformed_platform_authority_is_rejected_before_solver_startup() {
    for mutation in [
        "dynamic",
        "sensor",
        "circle",
        "tilted",
        "unlocked",
        "tiles",
        "missing_body",
    ] {
        let mut source = scene(false);
        let entity = source.entities.get_mut(UPPER).unwrap();
        match mutation {
            "dynamic" => {
                entity.components.get_mut(RIGID_BODY2D).unwrap()["kind"] = json!("dynamic")
            }
            "sensor" => entity.components.get_mut(COLLIDER2D).unwrap()["sensor"] = json!(true),
            "circle" => entity.components.get_mut(COLLIDER2D).unwrap()["shape"] = json!("circle"),
            "tilted" => {
                entity.components.get_mut("engine.transform3d@1").unwrap()["rotation"] =
                    json!(glam::Quat::from_rotation_z(0.1).to_array())
            }
            "unlocked" => {
                entity.components.get_mut(RIGID_BODY2D).unwrap()["lock_rotation"] = json!(false)
            }
            "tiles" => {
                entity.components.insert(
                    TILE_COLLIDER2D.into(),
                    json!(TileCollider2d {
                        shapes: None,
                        size: [1, 1],
                        cell_size: [1., 1.],
                        cells: vec![true]
                    }),
                );
            }
            _ => {
                entity.components.remove(RIGID_BODY2D);
            }
        }
        assert!(
            builder().unwrap().build(source, 17).is_err(),
            "Accepted {mutation} platform"
        );
    }
}

#[test]
fn complete_shared_platform_workload_asserts_both_restore_modes() {
    let report = run_conformance().unwrap();
    assert_eq!(report["drop"]["checkpoint_roundtrip"], true);
    assert_eq!(report["carry"]["checkpoint_roundtrip"], true);
}
