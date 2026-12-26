#[path = "../examples/support/particles.rs"]
mod demo;

use engine_core::{Engine, InputState, Transform};
use engine_features::*;
use engine_model::Scene;
use glam::Vec3;

fn scene(source: ParticleEmitter) -> Scene {
    let mut scene = demo::scene(source);
    scene
        .entities
        .get_mut(demo::ANCHOR)
        .unwrap()
        .components
        .insert(
            "engine.transform3d@1".into(),
            serde_json::to_value(Transform::default()).unwrap(),
        );
    scene
}

fn engine(source: ParticleEmitter) -> Engine {
    demo::builder().unwrap().build(scene(source), 7).unwrap()
}

fn state(run: &Engine) -> &ParticleState {
    run.world().get::<ParticleState>(demo::EMITTER).unwrap()
}

fn stationary(shape: ParticleShape) -> ParticleEmitter {
    ParticleEmitter {
        autoplay: true,
        capacity: 2048,
        burst: 2048,
        shape,
        velocity_min: [0.; 3],
        velocity_max: [0.; 3],
        acceleration: [0.; 3],
        lifetime_ticks: [120, 120],
        ..Default::default()
    }
}

#[test]
fn disk_and_sphere_sample_shells_with_uniform_area_and_volume() {
    for (shape, dimension) in [
        (
            ParticleShape::Disk {
                inner_radius: 1.,
                outer_radius: 2.,
            },
            2,
        ),
        (
            ParticleShape::Sphere {
                inner_radius: 1.,
                outer_radius: 2.,
            },
            3,
        ),
    ] {
        let mut run = engine(stationary(shape));
        run.step(InputState::default()).unwrap();
        let instances = extract_particles(run.world()).unwrap();
        let mut radial_measure = 0.;
        let mut center = Vec3::ZERO;
        for particle in &instances {
            let position = Vec3::from_array(particle.position);
            let radius = position.length();
            assert!((0.99999..=2.00001).contains(&radius));
            if dimension == 2 {
                assert_eq!(position.z, 0.);
                radial_measure += radius * radius;
            } else {
                radial_measure += radius * radius * radius;
            }
            center += position;
        }
        let expected = if dimension == 2 { 2.5 } else { 4.5 };
        assert!((radial_measure / instances.len() as f32 - expected).abs() < 0.12);
        assert!((center / instances.len() as f32).length() < 0.1);
    }
}

#[test]
fn zero_radius_rings_and_spherical_surfaces_are_finite() {
    for radius in [0., 2., 1000.] {
        for shape in [
            ParticleShape::Disk {
                inner_radius: radius,
                outer_radius: radius,
            },
            ParticleShape::Sphere {
                inner_radius: radius,
                outer_radius: radius,
            },
        ] {
            let mut source = stationary(shape);
            source.burst = 20;
            let mut run = engine(source);
            run.step(InputState::default()).unwrap();
            for particle in extract_particles(run.world()).unwrap() {
                let length = Vec3::from_array(particle.position).length();
                assert!(length.is_finite());
                assert!((length - radius).abs() <= radius * 0.000001 + 0.000001);
            }
        }
    }
}

#[test]
fn cone_velocity_respects_axis_angle_speed_and_full_sphere_boundary() {
    for (axis, angle) in [
        ([0., 1., 0.], 0.),
        ([1., 0., 0.], 0.4),
        ([0.2, -0.5, 0.8], 1.2),
        ([0., 0., -1.], std::f32::consts::PI),
    ] {
        let mut run = engine(ParticleEmitter {
            autoplay: true,
            capacity: 1024,
            burst: 1024,
            velocity_shape: ParticleVelocityShape::Cone {
                axis,
                half_angle_radians: angle,
                speed: [2., 4.],
            },
            acceleration: [0.; 3],
            lifetime_ticks: [120, 120],
            ..Default::default()
        });
        run.advance(61, InputState::default()).unwrap();
        let axis = Vec3::from_array(axis).normalize();
        let mut average_cosine = 0.;
        let particles = extract_particles(run.world()).unwrap();
        for particle in &particles {
            // At exactly one second the position equals sampled local velocity.
            let velocity = Vec3::from_array(particle.position);
            assert!((1.99999..=4.00001).contains(&velocity.length()));
            let cosine = velocity.normalize().dot(axis);
            assert!(cosine >= libm::cosf(angle) - 0.000001);
            average_cosine += cosine;
        }
        let expected_mean = (1. + libm::cosf(angle)) * 0.5;
        assert!((average_cosine / particles.len() as f32 - expected_mean).abs() < 0.04);
    }
}

#[test]
fn shaped_births_preserve_world_frames_and_local_following() {
    for space in [ParticleSpace::World, ParticleSpace::Local] {
        let mut source = stationary(ParticleShape::Disk {
            inner_radius: 1.,
            outer_radius: 2.,
        });
        source.space = space;
        source.burst = 16;
        let mut run = engine(source);
        run.step(InputState::default()).unwrap();
        let before = extract_particles(run.world()).unwrap();
        run.step(demo::input("move")).unwrap();
        let after = extract_particles(run.world()).unwrap();
        for (before, after) in before.iter().zip(after) {
            let offset = if space == ParticleSpace::Local {
                2.
            } else {
                0.
            };
            assert_eq!(
                after.position,
                [
                    before.position[0] + offset,
                    before.position[1],
                    before.position[2]
                ]
            );
        }
    }
}

fn scheduled() -> ParticleEmitter {
    ParticleEmitter {
        autoplay: true,
        lifetime_ticks: [120, 120],
        timed_bursts: vec![
            ParticleTimedBurst { tick: 0, count: 2 },
            ParticleTimedBurst { tick: 2, count: 3 },
        ],
        burst_period_ticks: Some(4),
        ..Default::default()
    }
}

#[test]
fn schedule_clock_freezes_on_pause_and_stop_then_resumes_on_play() {
    let mut run = engine(scheduled());
    run.step(InputState::default()).unwrap();
    assert_eq!((state(&run).emitted, state(&run).emission_ticks), (2, 1));
    run.step(demo::input("pause")).unwrap();
    let paused = state(&run).clone();
    run.advance(3, InputState::default()).unwrap();
    assert_eq!(*state(&run), paused);
    run.step(demo::input("play")).unwrap();
    assert_eq!((state(&run).emitted, state(&run).emission_ticks), (2, 2));
    run.step(demo::input("stop")).unwrap();
    run.advance(5, InputState::default()).unwrap();
    assert_eq!((state(&run).emitted, state(&run).emission_ticks), (2, 2));
    assert_eq!(state(&run).elapsed_ticks, 8);
    run.step(demo::input("play")).unwrap();
    assert_eq!((state(&run).emitted, state(&run).emission_ticks), (5, 3));
    run.advance(2, InputState::default()).unwrap();
    assert_eq!((state(&run).emitted, state(&run).emission_ticks), (7, 5));
    run.step(demo::input("restart")).unwrap();
    assert_eq!(
        (
            state(&run).emitted,
            state(&run).emission_ticks,
            state(&run).generation
        ),
        (2, 1, 1)
    );
}

#[test]
fn one_shot_schedule_starts_only_when_played_and_does_not_repeat() {
    let mut source = scheduled();
    source.autoplay = false;
    source.burst_period_ticks = None;
    let mut run = engine(source);
    run.advance(8, InputState::default()).unwrap();
    assert_eq!((state(&run).emitted, state(&run).emission_ticks), (0, 0));
    run.step(demo::input("burst")).unwrap();
    assert_eq!((state(&run).emitted, state(&run).emission_ticks), (12, 0));
    run.step(demo::input("play")).unwrap();
    run.advance(20, InputState::default()).unwrap();
    assert_eq!((state(&run).emitted, state(&run).emission_ticks), (17, 21));
}

#[test]
fn explicit_then_scheduled_then_rate_admission_is_stable_under_saturation() {
    let mut source = scheduled();
    source.capacity = 13;
    source.rate_per_second = 60;
    let mut run = engine(source);
    run.step(demo::input("burst")).unwrap();
    assert_eq!(
        (
            state(&run).emitted,
            state(&run).dropped,
            state(&run).next_serial
        ),
        (13, 2, 15)
    );
    let particles = extract_particles(run.world()).unwrap();
    assert!(
        particles[..12]
            .iter()
            .all(|particle| particle.position == [3., 4., 5.])
    );
    assert_eq!(particles[12].position, [0.; 3]);
    assert_eq!(particles[12].serial, 12);
}

#[test]
fn shaped_scheduled_checkpoint_restores_pause_and_next_burst_exactly() {
    let mut source = scheduled();
    source.shape = ParticleShape::Sphere {
        inner_radius: 0.2,
        outer_radius: 0.8,
    };
    source.velocity_shape = ParticleVelocityShape::Cone {
        axis: [0.3, 0.4, 0.5],
        half_angle_radians: 0.7,
        speed: [1., 3.],
    };
    let mut run = engine(source);
    run.advance(2, InputState::default()).unwrap();
    run.step(demo::input("pause")).unwrap();
    let checkpoint = run.checkpoint().unwrap();
    let continue_run = |run: &mut Engine| {
        run.advance(2, InputState::default()).unwrap();
        run.step(demo::input("play")).unwrap();
        run.step(demo::input("move")).unwrap();
        run.advance(10, InputState::default()).unwrap();
        (
            run.checkpoint().unwrap(),
            extract_particles(run.world()).unwrap(),
        )
    };
    let expected = continue_run(&mut run);
    run.restore(checkpoint).unwrap();
    assert_eq!(continue_run(&mut run), expected);
}

#[test]
fn emitter_validation_rejects_ambiguous_shapes_and_unbounded_schedules() {
    let mut source = scheduled();
    source.shape = ParticleShape::Disk {
        inner_radius: 2.,
        outer_radius: 1.,
    };
    assert!(validate_particle_emitter(&source).is_err());
    source.shape = ParticleShape::Sphere {
        inner_radius: 0.,
        outer_radius: 1.,
    };
    source.position_min = [-1.; 3];
    assert!(
        validate_particle_emitter(&source)
            .unwrap_err()
            .contains("default position")
    );
    source.position_min = [0.; 3];
    source.velocity_shape = ParticleVelocityShape::Cone {
        axis: [0.; 3],
        half_angle_radians: 0.,
        speed: [0., 1.],
    };
    assert!(validate_particle_emitter(&source).is_err());
    source.velocity_shape = ParticleVelocityShape::Cone {
        axis: [0., 1., 0.],
        half_angle_radians: 0.,
        speed: [0., 1.],
    };
    source.velocity_min = [0.; 3];
    assert!(
        validate_particle_emitter(&source)
            .unwrap_err()
            .contains("default velocity")
    );
    source = scheduled();
    source.timed_bursts[1].tick = 0;
    assert!(validate_particle_emitter(&source).is_err());
    source = scheduled();
    source.burst_period_ticks = Some(2);
    assert!(validate_particle_emitter(&source).is_err());
    source = scheduled();
    source.timed_bursts[0].count = 8192;
    assert!(validate_particle_emitter(&source).is_err());
    source = ParticleEmitter {
        burst_period_ticks: Some(1),
        ..Default::default()
    };
    assert!(validate_particle_emitter(&source).is_err());
}

#[test]
fn future_emission_clock_is_rejected_and_preview_keeps_authored_schedule() {
    let source = scheduled();
    let run = engine(source.clone());
    let mut invalid = state(&run).clone();
    invalid.emission_ticks = 1;
    assert!(validate_particle_state(&invalid).is_err());
    let scene = scene(source);
    let before = scene.clone();
    let preview = preview_particles(&scene, demo::EMITTER, None, 5, Some(0)).unwrap();
    assert_eq!(scene, before);
    assert_eq!(
        (preview.state.emitted, preview.state.emission_ticks),
        (7, 5)
    );
}

#[test]
fn malformed_late_schedule_returns_an_error_and_quarantines_without_panicking() {
    let mut empty = scene(ParticleEmitter::default());
    empty.entities.remove(demo::EMITTER);
    let mut builder = demo::builder().unwrap();
    builder
        .add_system(
            engine_core::SystemDescriptor::new("particle_fixture.invalid_schedule")
                .before("features.particles"),
            |world, _| {
                let entity = scene(scheduled()).entities.remove(demo::EMITTER).unwrap();
                world.spawn(demo::EMITTER, entity)?;
                world
                    .get_mut::<ParticleEmitter>(demo::EMITTER)
                    .unwrap()
                    .burst_period_ticks = Some(0);
                Ok(())
            },
        )
        .unwrap();
    let mut run = builder.build(empty, 7).unwrap();
    let error = run.step(InputState::default()).unwrap_err();
    assert!(error.contains("burst period"));
    assert!(
        run.step(InputState::default())
            .unwrap_err()
            .contains("faulted")
    );
}

#[test]
fn manual_burst_resumes_an_enabled_paused_schedule_without_changing_emitting() {
    let mut run = engine(scheduled());
    run.advance(2, InputState::default()).unwrap();
    run.step(demo::input("pause")).unwrap();
    assert_eq!(state(&run).emission_ticks, 2);
    run.step(demo::input("burst")).unwrap();
    assert!(state(&run).emitting);
    // The manual twelve births admit before the three due scheduled births.
    assert_eq!((state(&run).emitted, state(&run).emission_ticks), (17, 3));
}

fn resign(checkpoint: &mut engine_core::Checkpoint) {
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
fn restored_emission_clock_must_match_rate_remainder() {
    let mut run = engine(ParticleEmitter {
        autoplay: true,
        rate_per_second: 7,
        ..Default::default()
    });
    run.advance(9, InputState::default()).unwrap();
    assert_eq!(
        (state(&run).emission_ticks, state(&run).rate_remainder),
        (9, 3)
    );
    let saved = run.checkpoint().unwrap();
    for (field, value) in [("emission_ticks", 8), ("rate_remainder", 4)] {
        let mut forged = saved.clone();
        forged
            .scene
            .entities
            .get_mut(demo::EMITTER)
            .unwrap()
            .components
            .get_mut(PARTICLE_STATE)
            .unwrap()[field] = serde_json::json!(value);
        resign(&mut forged);
        assert!(
            run.restore(forged)
                .unwrap_err()
                .contains("continuous-rate remainder")
        );
        assert_eq!(run.checkpoint().unwrap(), saved);
    }
}

#[test]
fn restored_serials_must_include_all_continuous_and_scheduled_requests() {
    for source in [
        ParticleEmitter {
            autoplay: true,
            rate_per_second: 60,
            ..Default::default()
        },
        scheduled(),
        ParticleEmitter {
            burst_period_ticks: None,
            ..scheduled()
        },
    ] {
        let mut run = engine(source);
        run.advance(5, InputState::default()).unwrap();
        let saved = run.checkpoint().unwrap();
        let mut forged = saved.clone();
        let claimed_serials = state(&run).next_serial - 1;
        let value = forged
            .scene
            .entities
            .get_mut(demo::EMITTER)
            .unwrap()
            .components
            .get_mut(PARTICLE_STATE)
            .unwrap();
        // These counters are internally consistent with a completely saturated
        // pool, but cannot account for the source's automatic requests by tick5.
        value["next_serial"] = serde_json::json!(claimed_serials);
        value["emitted"] = serde_json::json!(0);
        value["expired"] = serde_json::json!(0);
        value["dropped"] = serde_json::json!(claimed_serials);
        value["particles"] = serde_json::json!([]);
        resign(&mut forged);
        assert!(
            run.restore(forged)
                .unwrap_err()
                .contains("automatic births")
        );
        assert_eq!(run.checkpoint().unwrap(), saved);
    }
}

#[test]
fn billboard_velocity_is_the_trajectory_derivative_and_survives_restoration() {
    for space in [ParticleSpace::Local, ParticleSpace::World] {
        let source = ParticleEmitter {
            autoplay: true,
            capacity: 1,
            burst: 1,
            lifetime_ticks: [120, 120],
            space,
            velocity_min: [1., 2., 0.],
            velocity_max: [1., 2., 0.],
            acceleration: [0., 3., 0.],
            billboard: Some(ParticleBillboard {
                velocity_aligned: true,
                stretch_seconds: 0.2,
                ..Default::default()
            }),
            ..Default::default()
        };
        let mut scene = scene(source);
        let frame = Transform {
            rotation: glam::Quat::from_rotation_z(0.7).to_array(),
            scale: [2., 0.5, 1.],
            ..Default::default()
        };
        scene
            .entities
            .get_mut(demo::EMITTER)
            .unwrap()
            .components
            .insert(
                "engine.transform3d@1".into(),
                serde_json::to_value(&frame).unwrap(),
            );
        let mut run = demo::builder().unwrap().build(scene, 7).unwrap();
        run.advance(25, InputState::default()).unwrap();
        let particle = state(&run).particles.get(0).unwrap();
        let time = particle.age_ticks as f32 / 60.;
        let m = run.world().world_matrix(demo::EMITTER).unwrap();
        let expected = if space == ParticleSpace::World {
            m.transform_vector3(Vec3::new(1., 2., 0.)) + Vec3::new(0., 3., 0.) * time
        } else {
            m.transform_vector3(Vec3::new(1., 2., 0.) + Vec3::new(0., 3., 0.) * time)
        };
        let rendered = extract_particles(run.world()).unwrap();
        assert!((Vec3::from_array(rendered[0].velocity.unwrap()) - expected).length() < 1e-5);
        run = run
            .edited_candidate(|world| {
                let mut frame = world.get::<Transform>(demo::EMITTER).unwrap().clone();
                frame.rotation = glam::Quat::from_rotation_z(1.2).to_array();
                frame.scale = [1., 3., 1.];
                frame.translation = [2., 0., 0.];
                world.insert(demo::EMITTER, frame)
            })
            .unwrap();
        let moved = extract_particles(run.world()).unwrap()[0].velocity.unwrap();
        if space == ParticleSpace::World {
            assert_eq!(Some(moved), rendered[0].velocity);
        } else {
            assert_ne!(Some(moved), rendered[0].velocity);
        }
        let saved = run.checkpoint().unwrap();
        let mut restored = run.restored_candidate(saved).unwrap();
        run.advance(11, InputState::default()).unwrap();
        restored.advance(11, InputState::default()).unwrap();
        assert_eq!(run.checkpoint().unwrap(), restored.checkpoint().unwrap());
        assert_eq!(
            extract_particles(run.world()).unwrap(),
            extract_particles(restored.world()).unwrap()
        );
    }
}

#[test]
fn billboard_limits_and_mesh_incompatibility_reject_at_admission() {
    for style in [
        ParticleBillboard {
            aspect_ratio: 0.,
            ..Default::default()
        },
        ParticleBillboard {
            stretch_seconds: -1.,
            ..Default::default()
        },
        ParticleBillboard {
            max_length: 0.01,
            ..Default::default()
        },
        ParticleBillboard {
            max_length: f32::NAN,
            ..Default::default()
        },
    ] {
        let source = ParticleEmitter {
            billboard: Some(style),
            ..Default::default()
        };
        assert!(validate_particle_emitter(&source).is_err());
    }
    let source = ParticleEmitter {
        mesh: Some("a".repeat(64)),
        billboard: Some(ParticleBillboard::default()),
        ..Default::default()
    };
    assert!(validate_particle_emitter(&source).is_err());
}

#[test]
fn billboard_uses_completed_collision_velocity_instead_of_birth_velocity() {
    let source = ParticleEmitter {
        autoplay: true,
        capacity: 1,
        burst: 1,
        lifetime_ticks: [120, 120],
        space: ParticleSpace::World,
        velocity_min: [1., -2., 0.],
        velocity_max: [1., -2., 0.],
        acceleration: [0.; 3],
        billboard: Some(ParticleBillboard {
            velocity_aligned: true,
            ..Default::default()
        }),
        collision: Some(ParticleCollision {
            dimension: PerceptionDimension::Xyz,
            response: ParticleCollisionResponse::Bounce,
            restitution: 0.5,
            friction: 0.,
            max_hits: 4,
            memberships: u32::MAX,
            filter: u32::MAX,
        }),
        ..Default::default()
    };
    let mut builder = demo::builder().unwrap();
    builder
        .register_extension(
            "test.particle_query@1",
            serde_json::json!({}),
            ParticleQuery3d {
                cast: |_, query| {
                    Ok(Some(ParticleCollisionHit {
                        distance: query.distance * 0.5,
                        normal: [0., 1., 0.],
                    }))
                },
            },
        )
        .unwrap();
    let mut run = builder.build(scene(source), 7).unwrap();
    run.advance(2, InputState::default()).unwrap();
    let motion = state(&run).particles.motion(0).unwrap();
    assert_eq!(motion.hits, 1);
    assert!(motion.velocity[1] > 0.);
    assert_eq!(
        extract_particles(run.world()).unwrap()[0].velocity,
        Some(motion.velocity)
    );
    let saved = run.checkpoint().unwrap();
    assert_eq!(
        extract_particles(run.restored_candidate(saved).unwrap().world()).unwrap(),
        extract_particles(run.world()).unwrap()
    );
}
