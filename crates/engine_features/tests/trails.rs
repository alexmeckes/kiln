#[path = "../examples/support/trails.rs"]
mod demo;
use engine_core::{Checkpoint, Engine, InputState, Transform};
use engine_features::*;
use serde_json::json;

fn engine(source: TrailEmitter) -> Engine {
    demo::builder()
        .unwrap()
        .build(demo::scene(source), 17)
        .unwrap()
}
fn active() -> TrailEmitter {
    TrailEmitter {
        autoplay: true,
        ..Default::default()
    }
}
fn state(run: &Engine) -> &TrailState {
    run.world().get::<TrailState>(demo::EMITTER).unwrap()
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
fn stationary_samples_skip_exact_duplicates_and_capacity_keeps_newest_suffix() {
    let mut run = engine(TrailEmitter {
        capacity: 3,
        min_distance: 0.,
        ..active()
    });
    run.advance(5, InputState::default()).unwrap();
    assert_eq!((state(&run).recorded, state(&run).skipped), (1, 4));
    assert!(extract_trails(run.world()).unwrap().is_empty());
    run.advance(5, demo::input(&["move"])).unwrap();
    assert_eq!((state(&run).recorded, state(&run).trimmed), (6, 3));
    assert_eq!(
        state(&run)
            .points
            .iter()
            .map(|point| point.serial)
            .collect::<Vec<_>>(),
        vec![3, 4, 5]
    );
    assert!(
        state(&run)
            .points
            .iter()
            .all(|point| point.strip_serial == 0)
    );
}

#[test]
fn first_due_sample_cannot_be_forged_as_skipped_or_clear_its_initial_break() {
    let mut run = engine(active());
    let initial = run.checkpoint().unwrap();
    let mut forged = initial.clone();
    forged
        .scene
        .entities
        .get_mut(demo::EMITTER)
        .unwrap()
        .components
        .get_mut(TRAIL_STATE)
        .unwrap()["break_pending"] = json!(false);
    resign(&mut forged);
    assert!(run.restore(forged).is_err());
    assert_eq!(run.checkpoint().unwrap(), initial);

    run.advance(3, InputState::default()).unwrap();
    let saved = run.checkpoint().unwrap();
    let mut forged = saved.clone();
    let state = forged
        .scene
        .entities
        .get_mut(demo::EMITTER)
        .unwrap()
        .components
        .get_mut(TRAIL_STATE)
        .unwrap();
    state["points"] = json!([]);
    state["recorded"] = json!(0);
    state["next_serial"] = json!(0);
    state["skipped"] = json!(3);
    state["break_pending"] = json!(true);
    resign(&mut forged);
    assert!(run.restore(forged).is_err());
    assert_eq!(run.checkpoint().unwrap(), saved);
}

#[test]
fn source_accounting_rejects_trim_before_capacity_and_expiry_before_birth_lifetime() {
    let mut run = engine(active());
    run.advance(3, InputState::default()).unwrap();
    let saved = run.checkpoint().unwrap();
    for removal in ["trimmed", "expired"] {
        let mut forged = saved.clone();
        let state = forged
            .scene
            .entities
            .get_mut(demo::EMITTER)
            .unwrap()
            .components
            .get_mut(TRAIL_STATE)
            .unwrap();
        state["points"] = json!([]);
        state[removal] = json!(1);
        assert!(
            !forged
                .scene
                .validate_with_registry(demo::builder().unwrap().model_registry())
                .is_empty()
        );
        resign(&mut forged);
        assert!(run.restore(forged).is_err(), "accepted premature {removal}");
        assert_eq!(run.checkpoint().unwrap(), saved);
    }

    let mut run = engine(TrailEmitter {
        lifetime_ticks: 10,
        sample_interval_ticks: 3,
        ..active()
    });
    run.advance(4, demo::input(&["move"])).unwrap();
    run.advance(8, demo::input(&["stop"])).unwrap();
    assert_eq!(
        (
            state(&run).elapsed_ticks,
            state(&run).expired,
            state(&run).points.len()
        ),
        (12, 1, 1)
    );
    let saved = run.checkpoint().unwrap();
    let mut forged = saved.clone();
    let state = forged
        .scene
        .entities
        .get_mut(demo::EMITTER)
        .unwrap()
        .components
        .get_mut(TRAIL_STATE)
        .unwrap();
    state["points"] = json!([]);
    state["expired"] = json!(2);
    // One lifetime has elapsed, but the second accepted sample was born later.
    assert!(
        !forged
            .scene
            .validate_with_registry(demo::builder().unwrap().model_registry())
            .is_empty()
    );
    resign(&mut forged);
    assert!(run.restore(forged).is_err());
    assert_eq!(run.checkpoint().unwrap(), saved);
}
#[test]
fn pause_freezes_history_stop_drains_and_resume_never_bridges_unobserved_motion() {
    let mut run = engine(TrailEmitter {
        lifetime_ticks: 8,
        sample_interval_ticks: 2,
        ..active()
    });
    run.advance(3, demo::input(&["move"])).unwrap();
    run.step(demo::input(&["pause", "move"])).unwrap();
    let paused = state(&run).clone();
    run.advance(10, demo::input(&["move"])).unwrap();
    assert_eq!(*state(&run), paused);
    run.advance(2, demo::input(&["play", "move"])).unwrap();
    let points = &state(&run).points;
    assert_eq!(
        points.last().unwrap().strip_serial,
        points.last().unwrap().serial
    );
    let phase = state(&run).emission_ticks;
    run.advance(10, demo::input(&["stop"])).unwrap();
    assert!(state(&run).points.is_empty());
    assert_eq!(state(&run).emission_ticks, phase);
    run.advance(2, demo::input(&["play", "move"])).unwrap();
    assert_eq!(
        state(&run).points[0].serial,
        state(&run).points[0].strip_serial
    );
}
#[test]
fn explicit_break_and_teleport_preserve_separate_strips() {
    let mut run = engine(active());
    run.advance(3, demo::input(&["move"])).unwrap();
    run.step(demo::input(&["break", "move"])).unwrap();
    run.advance(2, demo::input(&["move"])).unwrap();
    run.step(demo::input(&["teleport"])).unwrap();
    run.step(demo::input(&["move"])).unwrap();
    let strips = extract_trails(run.world()).unwrap();
    assert_eq!(
        strips
            .iter()
            .map(|strip| strip.strip_serial)
            .collect::<Vec<_>>(),
        vec![0, 3, 6]
    );
    for strip in strips {
        assert_eq!(strip.points[0].u, 0.);
        assert_eq!(strip.points.last().unwrap().u, 1.);
        assert!(strip.points.windows(2).all(|pair| pair[0].u < pair[1].u));
    }
}
#[test]
fn local_history_follows_composed_affine_owner_world_history_does_not() {
    for space in [TrailSpace::Local, TrailSpace::World] {
        let mut scene = demo::scene(TrailEmitter { space, ..active() });
        scene
            .entities
            .get_mut(demo::ANCHOR)
            .unwrap()
            .components
            .insert(
                "engine.transform3d@1".into(),
                serde_json::to_value(Transform {
                    rotation: glam::Quat::from_rotation_z(0.7).to_array(),
                    scale: [2., 3., 1.],
                    ..Default::default()
                })
                .unwrap(),
            );
        let mut run = demo::builder().unwrap().build(scene, 17).unwrap();
        run.advance(3, demo::input(&["move"])).unwrap();
        run.step(demo::input(&["pause"])).unwrap();
        let before = extract_trails(run.world()).unwrap();
        let history = state(&run).points.clone();
        run.step(demo::input(&["owner"])).unwrap();
        let after = extract_trails(run.world()).unwrap();
        assert_eq!(state(&run).points, history);
        for (a, b) in before[0].points.iter().zip(&after[0].points) {
            let expected = if space == TrailSpace::Local { 2. } else { 0. };
            assert!((b.position[0] - a.position[0] - expected).abs() < 0.00001);
            assert_eq!(a.width, b.width);
        }
    }
}
#[test]
fn restored_break_pause_and_draining_continuations_are_exact_and_observation_is_read_only() {
    for control in ["pause", "stop", "break"] {
        let mut run = engine(TrailEmitter {
            capacity: 7,
            lifetime_ticks: 15,
            sample_interval_ticks: 2,
            ..active()
        });
        run.advance(12, demo::input(&["move"])).unwrap();
        run.step(demo::input(&[control])).unwrap();
        let checkpoint = run.checkpoint().unwrap();
        for _ in 0..3 {
            extract_trails(run.world()).unwrap();
            inspect_trails(run.world()).unwrap();
            trail_texture_ids(run.world());
        }
        assert_eq!(run.checkpoint().unwrap(), checkpoint);
        run.advance(9, demo::input(&["play", "move"])).unwrap();
        let expected = run.checkpoint().unwrap();
        run.restore(checkpoint).unwrap();
        run.advance(9, demo::input(&["play", "move"])).unwrap();
        assert_eq!(run.checkpoint().unwrap(), expected);
    }
}
#[test]
fn forged_history_clocks_serials_strips_and_attempts_are_rejected_without_mutating_live_run() {
    let mut run = engine(TrailEmitter {
        capacity: 5,
        sample_interval_ticks: 2,
        ..active()
    });
    run.advance(12, demo::input(&["move"])).unwrap();
    let saved = run.checkpoint().unwrap();
    let mutations: Vec<(&str, serde_json::Value)> = vec![
        ("/elapsed_ticks", json!(100)),
        ("/sample_attempts", json!(5)),
        ("/skipped", json!(1)),
        ("/points/1/serial", json!(0)),
        ("/points/1/strip_serial", json!(1)),
        ("/points/4/born_elapsed_tick", json!(10)),
        ("/points/4/born_emission_tick", json!(9)),
        ("/points/4/born_tick", json!(12)),
        ("/points/0/position/0", json!(10000001.)),
    ];
    for (path, value) in mutations {
        let mut forged = saved.clone();
        *forged
            .scene
            .entities
            .get_mut(demo::EMITTER)
            .unwrap()
            .components
            .get_mut(TRAIL_STATE)
            .unwrap()
            .pointer_mut(path)
            .unwrap() = value;
        resign(&mut forged);
        assert!(run.restore(forged).is_err(), "accepted {path}");
        assert_eq!(run.checkpoint().unwrap(), saved);
    }
}
#[test]
fn relative_birth_clock_deltas_reject_impossible_age_after_recent_birth() {
    let mut run = engine(TrailEmitter {
        lifetime_ticks: 200,
        ..active()
    });
    run.advance(100, InputState::default()).unwrap();
    let mut saved = run.checkpoint().unwrap();
    let state = saved
        .scene
        .entities
        .get_mut(demo::EMITTER)
        .unwrap()
        .components
        .get_mut(TRAIL_STATE)
        .unwrap();
    // The retained sample is made recent without changing its old playing age.
    state["points"][0]["born_tick"] = json!(99);
    resign(&mut saved);
    assert!(run.restore(saved).unwrap_err().contains("clock"));
}
#[test]
fn source_change_requires_explicit_restart_and_resets_admission_clock() {
    let mut run = engine(active());
    run.advance(4, demo::input(&["move"])).unwrap();
    let change = |world: &mut engine_core::EngineWorld| {
        let mut source = world.get::<TrailEmitter>(demo::EMITTER).unwrap().clone();
        source.capacity = 32;
        world.insert(demo::EMITTER, source)
    };
    assert!(run.edited_candidate(change).is_err());
    let restarted = run
        .edited_candidate(|world| {
            change(world)?;
            restart_trail(world, demo::EMITTER)
        })
        .unwrap();
    assert_eq!(state(&restarted).admitted_tick, 4);
    assert_eq!(state(&restarted).generation, 1);
    assert!(state(&restarted).points.is_empty());
    assert_eq!(
        run.edited_candidate(|_| Ok(()))
            .unwrap()
            .checkpoint()
            .unwrap(),
        run.checkpoint().unwrap()
    );
}
#[test]
fn preview_preserves_source_ancestry_and_returns_motion_separately() {
    let scene = demo::scene(TrailEmitter::default());
    let before = scene.clone();
    let request = TrailPreviewRequest {
        ticks: 6,
        motion: Some(TrailPreviewMotion {
            keys: vec![
                TrailPreviewKey {
                    tick: 0,
                    local_translation: [0.; 3],
                },
                TrailPreviewKey {
                    tick: 6,
                    local_translation: [3., 2., 0.],
                },
            ],
        }),
        break_ticks: vec![4],
    };
    let preview = preview_trails(&scene, demo::EMITTER, &request).unwrap();
    assert_eq!(scene, before);
    assert_eq!(preview.request, request);
    assert_eq!(preview.state.recorded, 6);
    assert_eq!(preview.state.points.last().unwrap().position, [3., 2., 0.]);
    assert_eq!(preview.strips.len(), 2);
    assert_eq!(preview.scene.entities.len(), 3);
    assert_ne!(
        preview.preview_identity,
        preview_trails(
            &scene,
            demo::EMITTER,
            &TrailPreviewRequest {
                ticks: 0,
                ..request
            }
        )
        .unwrap()
        .preview_identity
    );
}
#[test]
fn late_invalid_source_quarantines_before_modulo_and_dormant_targets_are_live() {
    let mut scene = demo::scene(TrailEmitter::default());
    scene.entities.remove(demo::TARGET);
    assert!(demo::builder().unwrap().build(scene, 1).is_err());
    let mut builder = demo::builder().unwrap();
    builder
        .add_system(
            engine_core::SystemDescriptor::new("trail_fixture.invalid").before("features.trails"),
            |world, _| {
                world
                    .get_mut::<TrailEmitter>(demo::EMITTER)
                    .unwrap()
                    .sample_interval_ticks = 0;
                Ok(())
            },
        )
        .unwrap();
    let mut run = builder.build(demo::scene(active()), 1).unwrap();
    assert!(
        run.step(InputState::default())
            .unwrap_err()
            .contains("interval")
    );
    assert!(
        run.step(InputState::default())
            .unwrap_err()
            .contains("faulted")
    );
}
#[test]
fn bounds_and_degenerate_owner_frames_reject_at_admission() {
    for source in [
        TrailEmitter {
            capacity: 129,
            ..active()
        },
        TrailEmitter {
            sample_interval_ticks: 0,
            ..active()
        },
        TrailEmitter {
            min_distance: 10.,
            break_distance: 10.,
            ..active()
        },
        TrailEmitter {
            lifetime_ticks: 1,
            ..active()
        },
    ] {
        assert!(validate_trail_emitter(&source).is_err());
    }
    let mut scene = demo::scene(TrailEmitter::default());
    scene
        .entities
        .get_mut(demo::ANCHOR)
        .unwrap()
        .components
        .get_mut("engine.transform3d@1")
        .unwrap()["scale"] = json!([0., 1., 1.]);
    assert!(demo::builder().unwrap().build(scene, 1).is_err());
}

#[test]
fn preview_builder_restores_motion_and_rejects_stimulus_tampering() {
    let scene = demo::scene(active());
    let request = TrailPreviewRequest {
        ticks: 20,
        motion: Some(TrailPreviewMotion {
            keys: vec![
                TrailPreviewKey {
                    tick: 0,
                    local_translation: [0.; 3],
                },
                TrailPreviewKey {
                    tick: 20,
                    local_translation: [4., 1., 0.],
                },
            ],
        }),
        break_ticks: vec![12],
    };
    let mut preview = build_trail_preview(&scene, demo::EMITTER, &request).unwrap();
    preview.engine.advance(9, InputState::default()).unwrap();
    let checkpoint = preview.engine.checkpoint().unwrap();
    preview.engine.advance(11, InputState::default()).unwrap();
    let expected = preview.engine.checkpoint().unwrap();
    let mut restored = build_trail_preview(&scene, demo::EMITTER, &request).unwrap();
    restored.engine.restore(checkpoint.clone()).unwrap();
    restored.engine.advance(11, InputState::default()).unwrap();
    assert_eq!(restored.engine.checkpoint().unwrap(), expected);
    let mut forged = checkpoint;
    let key = forged
        .resources
        .keys()
        .find(|key| key.starts_with("engine.trail_preview_stimulus."))
        .unwrap()
        .clone();
    forged.resources.get_mut(&key).unwrap()["request"]["motion"]["keys"][1]["local_translation"] =
        json!([9., 9., 9.]);
    resign(&mut forged);
    assert!(restored.engine.restore(forged).is_err());
    assert_eq!(restored.engine.checkpoint().unwrap(), expected);
}

#[test]
fn moving_local_preview_requires_relative_target_and_motion_bounds_are_exact() {
    let mut scene = demo::scene(TrailEmitter {
        space: TrailSpace::Local,
        ..active()
    });
    let request = TrailPreviewRequest {
        ticks: 2,
        motion: Some(TrailPreviewMotion {
            keys: vec![
                TrailPreviewKey {
                    tick: 0,
                    local_translation: [0.; 3],
                },
                TrailPreviewKey {
                    tick: 2,
                    local_translation: [2., 0., 0.],
                },
            ],
        }),
        break_ticks: Vec::new(),
    };
    assert!(preview_trails(&scene, demo::EMITTER, &request).is_ok());
    scene
        .entities
        .get_mut(demo::EMITTER)
        .unwrap()
        .components
        .get_mut(TRAIL_EMITTER)
        .unwrap()["sample_target"] = json!(null);
    assert!(
        preview_trails(&scene, demo::EMITTER, &request)
            .unwrap_err()
            .contains("distinct sample_target")
    );
    let mut invalid = request;
    invalid.motion.as_mut().unwrap().keys[0].tick = 1;
    assert!(preview_trails(&scene, demo::EMITTER, &invalid).is_err());
}

#[test]
fn soft_depth_is_billboard_only_and_zero_preserves_source_serialization() {
    let base = TrailEmitter::default();
    assert!(
        serde_json::to_value(&base)
            .unwrap()
            .get("soft_distance")
            .is_none()
    );
    for distance in [-1., f32::NAN, f32::INFINITY, 100.1] {
        assert!(
            validate_trail_emitter(&TrailEmitter {
                soft_distance: distance,
                ..base.clone()
            })
            .is_err()
        );
    }
    assert!(
        validate_trail_emitter(&TrailEmitter {
            dimension: TrailDimension::Xy,
            soft_distance: 1.,
            ..base.clone()
        })
        .is_err()
    );
    let source = TrailEmitter {
        soft_distance: 0.8,
        ..active()
    };
    let mut run = engine(source);
    run.advance(4, demo::input(&["move"])).unwrap();
    let strips = extract_trails(run.world()).unwrap();
    assert!(!strips.is_empty());
    assert!(strips.iter().all(|s| s.soft_distance == 0.8));
    let saved = run.checkpoint().unwrap();
    assert_eq!(
        extract_trails(run.restored_candidate(saved.clone()).unwrap().world()).unwrap(),
        strips
    );
    assert!(
        run.edited_candidate(|w| {
            let mut s = w.get::<TrailEmitter>(demo::EMITTER).unwrap().clone();
            s.soft_distance = 0.4;
            w.insert(demo::EMITTER, s)
        })
        .is_err()
    );
    assert_eq!(run.checkpoint().unwrap(), saved);
}

#[test]
fn effect_surface_owners_keep_history_and_reject_misleading_detached_previews() {
    let mut scene = demo::scene(active());
    let owner = scene.entities.get_mut(demo::EMITTER).unwrap();
    owner.components.insert(
        "engine.surface@1".into(),
        json!({"program":"a".repeat(64),"parameters":{"amount":0.5}}),
    );
    let mut run = demo::builder().unwrap().build(scene.clone(), 17).unwrap();
    run.advance(3, InputState::default()).unwrap();
    let before = state(&run).clone();
    run = run
        .edited_candidate(|world| {
            let mut surface = world
                .get::<engine_core::Surface>(demo::EMITTER)
                .unwrap()
                .clone();
            surface.0.parameters.insert("amount".into(), json!(0.8));
            world.insert(demo::EMITTER, surface)
        })
        .unwrap();
    let saved = run.checkpoint().unwrap();
    run.restore(saved.clone()).unwrap();
    assert_eq!(run.checkpoint().unwrap(), saved);
    assert_eq!(state(&run), &before, "Surface edits cannot restart a trail");
    assert!(
        build_trail_preview(&scene, demo::EMITTER, &Default::default())
            .err()
            .unwrap()
            .contains("complete-scene")
    );
    scene
        .entities
        .get_mut(demo::EMITTER)
        .unwrap()
        .components
        .insert(PARTICLE_EMITTER.into(), json!({}));
    assert!(
        preview_particles(&scene, demo::EMITTER, None, 1, None)
            .unwrap_err()
            .contains("complete-scene")
    );
    scene
        .entities
        .get_mut(demo::EMITTER)
        .unwrap()
        .components
        .get_mut(PARTICLE_EMITTER)
        .unwrap()["mesh"] = json!("b".repeat(64));
    assert!(
        demo::builder().unwrap().build(scene, 17).is_err(),
        "Mesh particles must reject effect surfaces"
    );
}
