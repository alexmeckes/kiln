#[path = "../examples/support/particles.rs"]
mod demo;
#[path = "../examples/support/particle_trails.rs"]
mod fixture;
use engine_core::{InputState, Transform};
use engine_features::*;
use serde_json::json;

#[test]
fn complete_continuation_pause_stop_and_restart() {
    assert_eq!(fixture::run().unwrap().as_array().unwrap().len(), 4);
}

#[test]
fn detached_tail_survives_slot_reuse_without_connecting_births() {
    let mut source = fixture::source();
    source.capacity = 1;
    source.lifetime_ticks = [2, 2];
    source.rate_per_second = 60;
    let mut run = fixture::engine(source).unwrap();
    run.advance(8, InputState::default()).unwrap();
    let tails = fixture::state(&run).trails.as_ref().unwrap();
    assert_eq!(tails.histories.len(), 4);
    assert!(
        tails
            .histories
            .windows(2)
            .all(|p| p[0].particle_serial < p[1].particle_serial)
    );
    let strips = extract_trails(run.world()).unwrap();
    assert!(strips.len() >= 3);
    for strip in strips {
        assert!(strip.points.len() <= 3);
        assert!(strip.particle_serial.is_some());
    }
}

#[test]
fn saturation_drops_trails_only_and_saves_receipts() {
    let mut source = fixture::source();
    source.trail.as_mut().unwrap().capacity = 1;
    source.burst = 2;
    let mut run = fixture::engine(source).unwrap();
    run.advance(4, InputState::default()).unwrap();
    let state = fixture::state(&run);
    assert_eq!(state.particles.len(), 2);
    assert_eq!(state.trails.as_ref().unwrap().dropped, 1);
    assert_eq!(state.trails.as_ref().unwrap().histories.len(), 1);
    assert_eq!(
        run.checkpoint().unwrap(),
        run.restored_candidate(run.checkpoint().unwrap())
            .unwrap()
            .checkpoint()
            .unwrap()
    );
}

#[test]
fn history_bounds_duplicates_breaks_and_local_frames() {
    for space in [ParticleSpace::Local, ParticleSpace::World] {
        let mut source = fixture::source();
        source.space = space;
        source.lifetime_ticks = [60, 60];
        source.trail.as_mut().unwrap().points_per_trail = 3;
        let mut run = fixture::engine(source).unwrap();
        run.advance(8, InputState::default()).unwrap();
        let before = extract_trails(run.world()).unwrap();
        assert_eq!(before[0].points.len(), 3);
        let moved = run
            .edited_candidate(|w| {
                let mut t = w.get::<Transform>(fixture::OWNER).unwrap().clone();
                t.translation[0] += 5.;
                w.insert(fixture::OWNER, t)
            })
            .unwrap();
        let after = extract_trails(moved.world()).unwrap();
        assert_eq!(
            after[0].points[0].position[0],
            before[0].points[0].position[0]
                + if space == ParticleSpace::Local {
                    5.
                } else {
                    0.
                }
        );
        let saved = run.checkpoint().unwrap();
        extract_trails(run.world()).unwrap();
        assert_eq!(run.checkpoint().unwrap(), saved);
    }
    let mut source = fixture::source();
    source.velocity_min = [0.; 3];
    source.velocity_max = [0.; 3];
    source.acceleration = [0.; 3];
    let mut run = fixture::engine(source).unwrap();
    run.advance(5, InputState::default()).unwrap();
    assert_eq!(
        fixture::state(&run).trails.as_ref().unwrap().histories[0]
            .points
            .len(),
        1
    );
    assert!(extract_trails(run.world()).unwrap().is_empty());
    let mut source = fixture::source();
    source.trail.as_mut().unwrap().break_distance = 0.001;
    let mut run = fixture::engine(source).unwrap();
    run.advance(4, InputState::default()).unwrap();
    assert!(extract_trails(run.world()).unwrap().is_empty());
}

#[test]
fn malformed_history_and_source_drift_reject_without_replacing_live_state() {
    let mut run = fixture::engine(fixture::source()).unwrap();
    run.advance(8, InputState::default()).unwrap();
    let good = run.checkpoint().unwrap();
    for mutation in 0..6 {
        let mut bad = good.clone();
        let s = bad
            .scene
            .entities
            .get_mut(fixture::OWNER)
            .unwrap()
            .components
            .get_mut(PARTICLE_STATE)
            .unwrap();
        match mutation {
            0 => s["trails"]["dropped"] = json!(100),
            1 => s["trails"]["histories"][0]["particle_serial"] = json!(999),
            2 => s["trails"]["histories"][0]["points"][0]["age_ticks"] = json!(999),
            3 => s["trails"]["histories"][0]["died_elapsed_ticks"] = json!(null),
            4 => s["trails"]["histories"][0]["points"][1]["strip_age_ticks"] = json!(999),
            _ => s["trails"] = json!(null),
        }
        bad.checksum = engine_core::canonical_hash(&(
            bad.format,
            &bad.engine,
            &bad.catalog_hash,
            &bad.scene_revision,
            bad.tick,
            bad.seed,
            &bad.scene,
            &bad.resources,
            &bad.events,
        ))
        .unwrap();
        assert!(run.restore(bad).is_err(), "mutation {mutation}");
        assert_eq!(run.checkpoint().unwrap(), good);
    }
    assert!(
        run.edited_candidate(|w| {
            let mut source = w.get::<ParticleEmitter>(fixture::OWNER).unwrap().clone();
            source.trail.as_mut().unwrap().lifetime_ticks += 1;
            w.insert(fixture::OWNER, source)
        })
        .is_err()
    );
}

#[test]
fn shared_reservation_and_dormant_assets_are_validated() {
    let mut source = fixture::source();
    source.trail.as_mut().unwrap().capacity = 256;
    source.trail.as_mut().unwrap().points_per_trail = 64;
    assert!(fixture::engine(source).is_err());
    let mut source = fixture::source();
    source.trail.as_mut().unwrap().texture = Some("a".repeat(64));
    let run = fixture::engine(source).unwrap();
    assert_eq!(trail_texture_ids(run.world()), vec!["a".repeat(64)]);
    let mut source = fixture::source();
    source.trail.as_mut().unwrap().capacity = 64;
    source.trail.as_mut().unwrap().points_per_trail = 64;
    let run = fixture::engine(source).unwrap();
    assert!(
        run.edited_candidate(|w| w.insert(fixture::OWNER, TrailEmitter::default()))
            .is_err()
    );
    assert!(
        run.edited_candidate(|w| {
            w.despawn(fixture::OWNER)?;
            Ok(())
        })
        .unwrap()
        .world()
        .query::<ParticleState>()
        .is_empty()
    );
}

#[test]
fn completed_collision_bounce_and_kill_have_exact_saved_continuation() {
    assert_eq!(
        fixture::collision_trial()
            .unwrap()
            .as_array()
            .unwrap()
            .len(),
        2
    );
}
#[test]
fn detached_preview_includes_ribbons_without_mutating_source() {
    let scene = demo::scene(fixture::source());
    let before = scene.clone();
    let preview = preview_particles(&scene, fixture::OWNER, None, 4, None).unwrap();
    assert!(!preview.trails.is_empty());
    assert_eq!(scene, before);
}

#[test]
fn attached_soft_depth_is_independent_from_particle_quad_fade_and_rejects_xy() {
    let source = fixture::source();
    assert_eq!(source.soft_distance, 0.);
    assert_eq!(source.trail.as_ref().unwrap().soft_distance, 0.8);
    let mut run = fixture::engine(source.clone()).unwrap();
    run.advance(4, InputState::default()).unwrap();
    assert!(
        extract_trails(run.world())
            .unwrap()
            .iter()
            .all(|s| s.soft_distance == 0.8)
    );
    assert!(
        extract_particles(run.world())
            .unwrap()
            .iter()
            .all(|p| p.soft_distance == 0.)
    );
    let mut xy = source.clone();
    xy.dimension = ParticleDimension::Xy;
    assert!(validate_particle_emitter(&xy).is_err());
    for invalid in [-1., f32::NAN, 100.1] {
        let mut bad = source.clone();
        bad.trail.as_mut().unwrap().soft_distance = invalid;
        assert!(validate_particle_emitter(&bad).is_err());
    }
    let default = ParticleTrail::default();
    assert!(
        serde_json::to_value(default)
            .unwrap()
            .get("soft_distance")
            .is_none()
    );
}
