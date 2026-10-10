#[allow(dead_code)]
#[path = "../examples/support/fixture.rs"]
mod fixture;
#[allow(dead_code)]
#[path = "../examples/support/platforms.rs"]
mod platforms;
#[allow(dead_code)]
#[path = "../examples/support/surfaces.rs"]
mod surfaces;
use engine_core::InputState;
use engine_physics2d::*;
use serde_json::json;

fn checkpoint_with_motor(
    mut checkpoint: engine_core::Checkpoint,
    motor: &CharacterMotor2d,
) -> engine_core::Checkpoint {
    // Keep both registered copies and the outer checksum consistent, so restore
    // must reject the semantic receipt rather than a stale copy or digest.
    checkpoint
        .scene
        .entities
        .get_mut(platforms::PLAYER)
        .unwrap()
        .components
        .insert(CHARACTER_MOTOR2D.into(), json!(motor));
    checkpoint.resources.get_mut(PHYSICS2D_STATE).unwrap()["links"][platforms::PLAYER]["motor"] =
        json!(motor);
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
    checkpoint
}

#[test]
fn mixed_tile_surfaces_keep_solids_and_other_one_way_runs_active() {
    surfaces::run_conformance().unwrap();
}

#[test]
fn tile_support_reports_merged_first_cell_at_an_internal_seam() {
    let mut source = surfaces::scene();
    source
        .entities
        .get_mut(platforms::PLAYER)
        .unwrap()
        .components
        .get_mut("engine.transform3d@1")
        .unwrap()["translation"] = json!([-3., 7.5, 2.]);
    let mut run = platforms::builder().unwrap().build(source, 17).unwrap();
    run.advance(60, InputState::default()).unwrap();
    assert_eq!(platforms::motor(&run).support_tile, Some([2, 0]));
    run.step(platforms::input(0., false, true, [0.; 2]))
        .unwrap();
    run.advance(90, InputState::default()).unwrap();
    assert_eq!(platforms::motor(&run).support_tile, Some([2, 3]));
}

#[test]
fn non_initial_tile_cells_cannot_be_forged_as_ignored_surfaces() {
    let mut run = surfaces::build().unwrap();
    let mut motor = platforms::motor(&run).clone();
    motor.ignored_tile = Some(TileSupport2d {
        entity: surfaces::MAP.into(),
        cell: [3, 0],
    });
    let before = run.checkpoint().unwrap();
    let checkpoint = checkpoint_with_motor(before.clone(), &motor);
    assert!(run.restore(checkpoint).is_err());
    assert_eq!(run.checkpoint().unwrap(), before);
}

#[test]
fn ordinary_rays_still_hit_one_way_tiles_from_below() {
    let run = surfaces::build().unwrap();
    let before = run.checkpoint().unwrap();
    let hit = ray_cast(
        run.world(),
        &RayQuery2d {
            origin: [0., 4.1],
            direction: [0., 1.],
            max_distance: 2.,
            excluded_entities: vec![platforms::PLAYER.into(), surfaces::BALL.into()],
            ..Default::default()
        },
    )
    .unwrap()
    .unwrap();
    assert_eq!(hit.entity_id, surfaces::MAP);
    assert!((hit.distance - 0.9).abs() < 0.001);
    assert_eq!(before, run.checkpoint().unwrap());
}

#[test]
fn public_shape_queries_keep_the_complete_one_way_tile_geometry() {
    let run = surfaces::build().unwrap();
    let before = run.checkpoint().unwrap();
    let query = ShapeQuery2d {
        shape: ConvexShape2d::Circle { diameter: 0.2 },
        position: [0., 4.1],
        filter: QueryFilter2d {
            excluded_entities: vec![platforms::PLAYER.into(), surfaces::BALL.into()],
            ..Default::default()
        },
        ..Default::default()
    };
    let hit = shape_cast(
        run.world(),
        &ShapeCastQuery2d {
            query: query.clone(),
            direction: [0., 1.],
            max_distance: 2.,
        },
    )
    .unwrap()
    .unwrap();
    assert_eq!(hit.entity_id, surfaces::MAP);
    assert!((hit.distance - 0.8).abs() < 0.001);
    assert!((hit.point[1] - 5.).abs() < 0.001);
    assert!(hit.normal[1] < -0.999);
    let result = overlap(
        run.world(),
        &OverlapQuery2d {
            query: ShapeQuery2d {
                position: [0., 5.5],
                ..query
            },
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(result.entity_ids, [surfaces::MAP]);
    assert_eq!(before, run.checkpoint().unwrap());
}

#[test]
fn invalid_tile_receipts_fail_component_validation_and_atomic_restore() {
    let mut run = surfaces::build().unwrap();
    run.advance(60, InputState::default()).unwrap();
    let before = run.checkpoint().unwrap();
    let original = platforms::motor(&run).clone();
    assert_eq!(original.support_tile, Some([2, 0]));
    let builder = platforms::builder().unwrap();
    assert!(
        before
            .scene
            .validate_with_registry(builder.model_registry())
            .is_empty()
    );
    for mutation in [
        "missing_support",
        "airborne_support",
        "support_cell_bound",
        "ignored_cell_bound",
        "malformed_ignored_uuid",
        "uppercase_ignored_uuid",
        "support_is_ignored",
    ] {
        let mut motor = original.clone();
        match mutation {
            "missing_support" => motor.support = None,
            "airborne_support" => {
                motor.support = None;
                motor.grounded = false;
                motor.ground_normal = [0.; 2];
            }
            "support_cell_bound" => motor.support_tile = Some([128, 0]),
            "ignored_cell_bound" => {
                motor.ignored_tile = Some(TileSupport2d {
                    entity: surfaces::MAP.into(),
                    cell: [2, 128],
                })
            }
            "malformed_ignored_uuid" => {
                motor.ignored_tile = Some(TileSupport2d {
                    entity: "not-a-uuid".into(),
                    cell: [2, 3],
                })
            }
            "uppercase_ignored_uuid" => {
                motor.ignored_tile = Some(TileSupport2d {
                    entity: surfaces::MAP.to_uppercase(),
                    cell: [2, 3],
                })
            }
            _ => {
                motor.ignored_tile = Some(TileSupport2d {
                    entity: surfaces::MAP.into(),
                    cell: [2, 0],
                })
            }
        }
        let checkpoint = checkpoint_with_motor(before.clone(), &motor);
        assert!(
            !checkpoint
                .scene
                .validate_with_registry(builder.model_registry())
                .is_empty(),
            "{mutation}"
        );
        assert!(run.restore(checkpoint).is_err(), "{mutation}");
        assert_eq!(before, run.checkpoint().unwrap(), "{mutation}");
    }
}

#[test]
fn forged_tile_receipts_must_resolve_to_existing_one_way_run_starts() {
    let mut run = surfaces::build().unwrap();
    run.advance(60, InputState::default()).unwrap();
    let before = run.checkpoint().unwrap();
    for mutation in [
        "support_middle",
        "ignored_middle",
        "ignored_missing",
        "support_solid",
    ] {
        let mut motor = platforms::motor(&run).clone();
        match mutation {
            "support_middle" => motor.support_tile = Some([3, 0]),
            "ignored_middle" => {
                motor.ignored_tile = Some(TileSupport2d {
                    entity: surfaces::MAP.into(),
                    cell: [3, 3],
                })
            }
            "ignored_missing" => {
                motor.ignored_tile = Some(TileSupport2d {
                    entity: "ffffffff-ffff-4fff-8fff-ffffffffffff".into(),
                    cell: [2, 3],
                })
            }
            _ => motor.support_tile = Some([0, 6]),
        }
        let checkpoint = checkpoint_with_motor(before.clone(), &motor);
        assert!(run.restore(checkpoint).is_err(), "{mutation}");
        assert_eq!(before, run.checkpoint().unwrap(), "{mutation}");
    }
}

#[test]
fn ignoring_a_different_run_on_the_support_map_is_not_a_contradiction() {
    let mut run = surfaces::build().unwrap();
    run.advance(60, InputState::default()).unwrap();
    let mut motor = platforms::motor(&run).clone();
    motor.ignored_tile = Some(TileSupport2d {
        entity: surfaces::MAP.into(),
        cell: [2, 3],
    });
    let checkpoint = checkpoint_with_motor(run.checkpoint().unwrap(), &motor);
    run.restore(checkpoint).unwrap();
    assert_eq!(platforms::motor(&run), &motor);
    run.step(InputState::default()).unwrap();
    assert_eq!(platforms::motor(&run).support_tile, Some([2, 0]));
}

#[test]
fn legacy_motor_json_defaults_new_tile_receipts() {
    let mut value = json!(CharacterMotor2d::default());
    value.as_object_mut().unwrap().remove("support_tile");
    value.as_object_mut().unwrap().remove("ignored_tile");
    let motor: CharacterMotor2d = serde_json::from_value(value).unwrap();
    assert_eq!(motor, CharacterMotor2d::default());
}

#[test]
fn dropping_to_a_close_lower_tier_clears_ignore_before_jumping_back_up() {
    let mut source = surfaces::scene();
    source.entities.remove(surfaces::BALL);
    let mut cells = vec![false; 4 * 5];
    let mut shapes = vec![None; cells.len()];
    for row in [0, 2] {
        for column in 0..4 {
            cells[row * 4 + column] = true;
            shapes[row * 4 + column] = Some(engine_model::TileCollisionShape::OneWayTop {});
        }
    }
    let map = source.entities.get_mut(surfaces::MAP).unwrap();
    map.components.insert(
        TILE_COLLIDER2D.into(),
        json!(TileCollider2d {
            size: [4, 5],
            cell_size: [1.; 2],
            cells,
            shapes: Some(shapes),
        }),
    );
    map.components.get_mut("engine.transform3d@1").unwrap()["translation"] = json!([-2., 4., 0.]);
    source
        .entities
        .get_mut(platforms::PLAYER)
        .unwrap()
        .components
        .get_mut("engine.transform3d@1")
        .unwrap()["translation"] = json!([0., 6., 2.]);
    let mut run = platforms::builder()
        .unwrap()
        .build(source.clone(), 17)
        .unwrap();
    run.advance(60, InputState::default()).unwrap();
    assert_eq!(platforms::motor(&run).support_tile, Some([0, 0]));
    run.step(platforms::input(0., false, true, [0.; 2]))
        .unwrap();
    assert!(platforms::motor(&run).ignored_tile.is_some());
    let checkpoint =
        serde_json::from_str(&serde_json::to_string(&run.checkpoint().unwrap()).unwrap()).unwrap();
    let mut restored = platforms::builder()
        .unwrap()
        .restore_checkpoint(source, checkpoint)
        .unwrap();
    for _ in 0..90 {
        run.step(InputState::default()).unwrap();
        restored.step(InputState::default()).unwrap();
        assert_eq!(run.checkpoint().unwrap(), restored.checkpoint().unwrap());
    }
    assert_eq!(platforms::motor(&run).support_tile, Some([0, 2]));
    let head = platforms::position(&run, platforms::PLAYER)[1] + 0.9;
    assert!(
        (3.0..4.0).contains(&head),
        "Expected head below upper top but above its cell bottom: {head}"
    );
    assert_eq!(platforms::motor(&run).ignored_tile, None);
    for tick in 0..120 {
        let input = platforms::input(0., tick == 0, false, [0.; 2]);
        run.step(input.clone()).unwrap();
        restored.step(input).unwrap();
        assert_eq!(run.checkpoint().unwrap(), restored.checkpoint().unwrap());
    }
    assert_eq!(platforms::motor(&run).support_tile, Some([0, 0]));
    assert_eq!(platforms::motor(&run).ignored_tile, None);
}

#[test]
fn convex_tile_slope_obeys_authored_angle_with_grounded_normal_and_exact_replay() {
    for direction in [-1., 1.] {
        for max_slope_angle in [0.9, 0.5] {
            let mut source = surfaces::scene();
            source.entities.remove(surfaces::BALL);
            let player = source.entities.get_mut(platforms::PLAYER).unwrap();
            player.components.get_mut("engine.transform3d@1").unwrap()["translation"] =
                json!([-direction * 1.2, 1., 2.]);
            player.components.get_mut("engine.transform3d@1").unwrap()["scale"] =
                json!([0.6, 1.5, 1.]);
            player.components.get_mut(CHARACTER_CONTROLLER2D).unwrap()["max_slope_angle"] =
                json!(max_slope_angle);
            let map = source.entities.get_mut(surfaces::MAP).unwrap();
            map.components.get_mut("engine.transform3d@1").unwrap()["translation"] =
                json!([if direction > 0. { -2. } else { -3. }, 1., 0.]);
            let mut shapes = vec![None; 10];
            shapes[2] = Some(engine_model::TileCollisionShape::Polygon {
                vertices: vec![
                    [0., -1.],
                    [1., -1.],
                    [if direction > 0. { 1. } else { 0. }, 0.],
                ],
            });
            map.components.insert(
                TILE_COLLIDER2D.into(),
                json!(TileCollider2d {
                    size: [5, 2],
                    cell_size: [1.; 2],
                    cells: if direction > 0. {
                        vec![false, false, true, true, true, true, true, true, true, true]
                    } else {
                        vec![true, true, true, false, false, true, true, true, true, true]
                    },
                    shapes: Some(shapes),
                }),
            );
            let mut run = platforms::builder()
                .unwrap()
                .build(source.clone(), 17)
                .unwrap();
            run.advance(30, InputState::default()).unwrap();
            let checkpoint =
                serde_json::from_str(&serde_json::to_string(&run.checkpoint().unwrap()).unwrap())
                    .unwrap();
            let mut restored = platforms::builder()
                .unwrap()
                .restore_checkpoint(source, checkpoint)
                .unwrap();
            let mut grounded_on_slope = false;
            for _ in 0..160 {
                let input = platforms::input(direction * 0.25, false, false, [0.; 2]);
                run.step(input.clone()).unwrap();
                restored.step(input).unwrap();
                assert_eq!(run.checkpoint().unwrap(), restored.checkpoint().unwrap());
                let motor = platforms::motor(&run);
                grounded_on_slope |= motor.grounded
                    && (motor.ground_normal[0] * direction + std::f32::consts::FRAC_1_SQRT_2).abs()
                        < 0.01
                    && (motor.ground_normal[1] - std::f32::consts::FRAC_1_SQRT_2).abs() < 0.01;
            }
            let position = platforms::position(&run, platforms::PLAYER);
            if max_slope_angle > std::f32::consts::FRAC_PI_4 {
                assert!(
                    position[0] * direction > 1.5 && position[1] > 1.7,
                    "Walkable slope stopped movement: {position:?}"
                );
                assert!(
                    grounded_on_slope,
                    "Walkable polygon did not report its supporting normal"
                );
            } else {
                assert!(
                    position[0] * direction < 0.6 && position[1] < 1.3,
                    "Steep polygon was climbed: {position:?}"
                );
                assert!(
                    !grounded_on_slope,
                    "Steep polygon was reported as walkable support"
                );
            }
        }
    }
}
