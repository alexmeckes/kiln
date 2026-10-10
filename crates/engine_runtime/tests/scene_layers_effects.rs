//! New feature state must survive real world admission, not just local restore.
#[allow(dead_code)]
#[path = "../examples/support/layers.rs"]
mod layers;
#[allow(dead_code)]
#[path = "../../engine_physics2d/examples/support/top_down.rs"]
mod movement;
#[allow(dead_code)]
#[path = "../../engine_features/examples/support/tile_animation.rs"]
mod tiles;

use engine_core::{InputState, Transform};
use engine_features::{PARTICLE_EMITTER, PERSISTENT_ENTITY, ParticleState, TileAnimationState};
use engine_physics2d::{TOP_DOWN_MOTOR2D, TopDownMotor2d};
use engine_runtime::session::WorldSession;
use serde_json::json;

const EFFECT: &str = "a7000000-0000-4000-8000-000000000003";

#[test]
fn persistent_tile_and_emission_clocks_survive_admission_and_saved_continuation() {
    let mut source = layers::bundle();
    let mut actors = tiles::scene().entities;
    actors
        .get_mut(tiles::ANCHOR)
        .unwrap()
        .components
        .insert(PERSISTENT_ENTITY.into(), json!({}));
    actors.insert(EFFECT.into(), layers::entity("Persistent shaped schedule", json!({
        "engine.transform3d@1":Transform::default(), PERSISTENT_ENTITY:{},
        PARTICLE_EMITTER:{"capacity":32,"autoplay":true,"lifetime_ticks":[20,30],
            "shape":{"kind":"sphere","inner_radius":0.2,"outer_radius":0.5},
            "velocity_shape":{"kind":"cone","axis":[0,1,0],"half_angle_radians":0.5,"speed":[1,2]},
            "timed_bursts":[{"tick":0,"count":3},{"tick":5,"count":2}],"burst_period_ticks":9}
    })));
    source
        .scenes
        .get_mut(layers::BASE)
        .unwrap()
        .entities
        .extend(actors);
    let mut session =
        WorldSession::from_builder(source.clone(), 43, layers::builder().unwrap()).unwrap();
    for _ in 0..4 {
        session.step(InputState::default()).unwrap();
    }
    let world = session.active().engine().world();
    let tile_state = world.get::<TileAnimationState>(tiles::MAP).unwrap().clone();
    let particle_state = world.get::<ParticleState>(EFFECT).unwrap().clone();
    assert_eq!(tile_state.position_ticks, 4);
    assert_eq!(particle_state.emission_ticks, 4);
    for load in [true, false] {
        session
            .prepare_layers(layers::request(load), session.status().epoch)
            .unwrap();
        session.activate_pending().unwrap();
        assert_eq!(
            session
                .active()
                .engine()
                .world()
                .get::<TileAnimationState>(tiles::MAP),
            Some(&tile_state)
        );
        assert_eq!(
            session
                .active()
                .engine()
                .world()
                .get::<ParticleState>(EFFECT),
            Some(&particle_state)
        );
    }
    session
        .prepare_transition(layers::OUT, session.status().epoch)
        .unwrap();
    session.activate_pending().unwrap();
    assert_eq!(
        session
            .active()
            .engine()
            .world()
            .get::<TileAnimationState>(tiles::MAP),
        Some(&tile_state)
    );
    assert_eq!(
        session
            .active()
            .engine()
            .world()
            .get::<ParticleState>(EFFECT),
        Some(&particle_state)
    );
    let save = session.save_game("retained-effects").unwrap();
    let mut restored =
        WorldSession::from_builder_save(source, save, layers::builder().unwrap()).unwrap();
    for _ in 0..18 {
        session.step(InputState::default()).unwrap();
        restored.step(InputState::default()).unwrap();
        assert_eq!(session.snapshot().unwrap(), restored.snapshot().unwrap());
        assert_eq!(
            session.active().engine().checkpoint().unwrap(),
            restored.active().engine().checkpoint().unwrap()
        );
    }
}

#[test]
fn persistent_top_down_motor_keeps_historical_hits_without_retaining_old_walls() {
    let mut source = layers::bundle();
    let mut actors = movement::scene().entities;
    let player = actors.get_mut(movement::PLAYER).unwrap();
    player
        .components
        .insert(PERSISTENT_ENTITY.into(), json!({}));
    player.components.get_mut(TOP_DOWN_MOTOR2D).unwrap()["desired_velocity"] = json!([100, 0]);
    source
        .scenes
        .get_mut(layers::BASE)
        .unwrap()
        .entities
        .extend(actors);
    let mut session =
        WorldSession::from_builder(source.clone(), 19, layers::builder().unwrap()).unwrap();
    session.step(InputState::default()).unwrap();
    let motor = session
        .active()
        .engine()
        .world()
        .get::<TopDownMotor2d>(movement::PLAYER)
        .unwrap()
        .clone();
    assert_eq!(motor.receipt.as_ref().unwrap().hits, [movement::WALL]);
    assert!(motor.receipt.as_ref().unwrap().blocked);
    session
        .prepare_transition(layers::OUT, session.status().epoch)
        .unwrap();
    session.activate_pending().unwrap();
    assert_eq!(
        session
            .active()
            .engine()
            .world()
            .get::<TopDownMotor2d>(movement::PLAYER),
        Some(&motor)
    );
    assert!(
        session
            .active()
            .engine()
            .world()
            .get::<Transform>(movement::WALL)
            .is_none()
    );
    let save = session.save_game("historical-movement-hit").unwrap();
    let mut restored =
        WorldSession::from_builder_save(source, save, layers::builder().unwrap()).unwrap();
    for _ in 0..8 {
        session.step(InputState::default()).unwrap();
        restored.step(InputState::default()).unwrap();
        assert_eq!(session.snapshot().unwrap(), restored.snapshot().unwrap());
    }
    assert!(
        !session
            .active()
            .engine()
            .world()
            .get::<TopDownMotor2d>(movement::PLAYER)
            .unwrap()
            .receipt
            .as_ref()
            .unwrap()
            .blocked
    );
}
