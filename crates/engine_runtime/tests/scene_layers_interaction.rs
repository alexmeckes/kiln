//! Additive membership retains the solver and pending observations; replacement
//! travel retains persistent behavior components but starts a new local solver.
#[allow(dead_code)]
#[path = "../../engine_physics2d/examples/support/behavior_interaction.rs"]
mod interaction2d;
#[allow(dead_code)]
#[path = "../../engine_physics/examples/support/behavior_interaction.rs"]
mod interaction3d;
#[allow(dead_code)]
#[path = "../examples/support/layers.rs"]
mod layers;

use engine_core::{EngineBuilder, InputState};
use engine_features::{
    BehaviorRegistry, BehaviorState, FeaturesPlugin, PERSISTENT_ENTITY,
    behavior::interaction::InteractionFrame,
};
use engine_runtime::session::{WorldBundle, WorldSession};
use serde_json::json;

fn builder() -> EngineBuilder {
    let mut builder = EngineBuilder::new();
    let mut registry = BehaviorRegistry::builtin();
    engine_physics::register_physics_behaviors(&mut registry).unwrap();
    engine_physics2d::register_physics2d_behaviors(&mut registry).unwrap();
    registry.install(&mut builder).unwrap();
    builder.add_plugin(engine_physics::PhysicsPlugin).unwrap();
    builder
        .add_plugin(engine_physics2d::Physics2dPlugin)
        .unwrap();
    builder.add_plugin(FeaturesPlugin).unwrap();
    builder
        .add_plugin(engine_physics::PhysicsBehaviorPlugin)
        .unwrap();
    builder
        .add_plugin(engine_physics2d::Physics2dBehaviorPlugin)
        .unwrap();
    builder
}

fn bundle(planar: bool) -> WorldBundle {
    let mut bundle = layers::bundle();
    let mut actors = if planar {
        interaction2d::scene(true).entities
    } else {
        interaction3d::scene(true).entities
    };
    for actor in actors.values_mut() {
        actor.components.insert(PERSISTENT_ENTITY.into(), json!({}));
    }
    bundle
        .scenes
        .get_mut(layers::BASE)
        .unwrap()
        .entities
        .extend(actors);
    bundle
}

fn frame(session: &WorldSession, planar: bool) -> &InteractionFrame {
    let world = session.active().engine().world();
    if planar {
        engine_physics2d::inspect_physics2d_interactions(world).unwrap()
    } else {
        engine_physics::inspect_physics_interactions(world).unwrap()
    }
}

fn active(session: &WorldSession) -> &str {
    // The two dimension fixtures intentionally share stable IDs, and each test
    // session installs only one fixture's actors.
    &session
        .active()
        .engine()
        .world()
        .get::<BehaviorState>(interaction3d::OBSERVER)
        .unwrap()
        .state
}

#[test]
fn additive_loading_preserves_pending_physics_edges_in_both_dimensions() {
    for planar in [false, true] {
        let mut session = WorldSession::from_builder(bundle(planar), 19, builder()).unwrap();
        session.step(InputState::default()).unwrap();
        let pending = frame(&session, planar).clone();
        assert!(pending.observations[0].touching);
        assert!(!pending.observations[0].previous);
        assert_eq!(active(&session), "waiting");
        for load in [true, false] {
            session
                .prepare_layers(layers::request(load), session.status().epoch)
                .unwrap();
            session.activate_pending().unwrap();
            assert_eq!(session.active().engine().tick(), 1);
            assert_eq!(frame(&session, planar), &pending);
        }
        session.step(InputState::default()).unwrap();
        assert_eq!(active(&session), "entered");
    }
}

#[test]
fn generic_bundle_factory_installs_declared_physics_behavior_capabilities() {
    for planar in [false, true] {
        // Exercise the public generic composition, not this test's custom
        // builder. Dormant/current world members share one capability registry.
        let mut session = WorldSession::new(bundle(planar), 19).unwrap();
        session.step(InputState::default()).unwrap();
        assert_eq!(active(&session), "waiting");
        session.step(InputState::default()).unwrap();
        assert_eq!(active(&session), "entered");
    }
}

#[test]
fn replacement_travel_resets_local_physics_frames_and_restores_the_new_boundary_exactly() {
    for planar in [false, true] {
        let source = bundle(planar);
        let mut session = WorldSession::from_builder(source.clone(), 19, builder()).unwrap();
        session.step(InputState::default()).unwrap();
        assert!(frame(&session, planar).observations[0].touching);
        let before = session
            .active()
            .engine()
            .world()
            .get::<BehaviorState>(interaction3d::OBSERVER)
            .unwrap()
            .clone();
        session
            .prepare_transition(layers::OUT, session.status().epoch)
            .unwrap();
        session.activate_pending().unwrap();
        assert_eq!(session.active().engine().tick(), 1);
        let destination = frame(&session, planar);
        assert_eq!(destination.initialized_tick, 1);
        assert_eq!(destination.tick, None);
        assert!(
            destination
                .observations
                .iter()
                .all(|entry| !entry.touching && !entry.previous)
        );
        assert_eq!(
            session
                .active()
                .engine()
                .world()
                .get::<BehaviorState>(interaction3d::OBSERVER),
            Some(&before)
        );
        let save = session.save_game("new-physics-boundary").unwrap();
        let mut restored = WorldSession::from_builder_save(source, save, builder()).unwrap();
        for expected in ["waiting", "entered", "held"] {
            session.step(InputState::default()).unwrap();
            restored.step(InputState::default()).unwrap();
            assert_eq!(active(&session), expected);
            assert_eq!(session.snapshot().unwrap(), restored.snapshot().unwrap());
        }
    }
}
