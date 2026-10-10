//! Navigation ownership follows admitted scene membership; saved requests retain
//! their continuous clock when a persistent closed group crosses base scenes.
#[allow(dead_code)]
#[path = "../examples/support/layers.rs"]
mod layers;

use engine_core::{InputState, Transform};
use engine_features::{GRID_MAP, NAVIGATION_GRID2D, PERSISTENT_ENTITY, layer_entity_id};
use engine_model::EntityDef;
use engine_physics2d::{
    BodyKind2d, COLLIDER2D, Collider2d, ColliderShape2d, NAVIGATION_AGENT2D,
    NAVIGATION_OWNERSHIP2D, NavigationAgent2d, NavigationAgentState2d, NavigationStatus2d,
    RIGID_BODY2D, RigidBody2d, TOP_DOWN_CONTROLLER2D, TOP_DOWN_MOTOR2D, TopDownController2d,
    TopDownMotor2d,
};
use engine_runtime::session::{WorldBundle, WorldSession};
use serde_json::{Value, json};
use std::collections::BTreeMap;

const GRID: &str = "97000000-0000-4000-8000-000000000101";
const ACTOR: &str = "97000000-0000-4000-8000-000000000102";

fn actors(persistent: bool) -> BTreeMap<String, EntityDef> {
    let mut entities = BTreeMap::from([
        (
            GRID.into(),
            layers::entity(
                "Static world XY grid",
                json!({
                    GRID_MAP:{"width":8,"height":5,"costs":vec![1;40]},
                    NAVIGATION_GRID2D:{"origin":[0,0],"cell_size":[1,1]}
                }),
            ),
        ),
        (
            ACTOR.into(),
            layers::entity(
                "Physical XY follower",
                json!({
                    "engine.transform3d@1":Transform{translation:[1.5,2.5,0.],..Default::default()},
                    RIGID_BODY2D:RigidBody2d{kind:BodyKind2d::Kinematic,lock_rotation:true,..Default::default()},
                    COLLIDER2D:Collider2d{shape:ColliderShape2d::Circle,..Default::default()},
                    TOP_DOWN_CONTROLLER2D:TopDownController2d::default(),
                    TOP_DOWN_MOTOR2D:TopDownMotor2d::default(),
                    NAVIGATION_AGENT2D:NavigationAgent2d{
                        grid:GRID.into(),destination:Some([6.5,2.5]),speed:3.,..Default::default()
                    }
                }),
            ),
        ),
    ]);
    if persistent {
        for entity in entities.values_mut() {
            entity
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

fn state<'a>(session: &'a WorldSession, id: &str) -> &'a NavigationAgentState2d {
    session.active().engine().world().get(id).unwrap()
}

fn ownership(session: &WorldSession) -> Value {
    session.active().engine().snapshot().unwrap().resources[NAVIGATION_OWNERSHIP2D].clone()
}

fn step(session: &mut WorldSession, count: usize) {
    for _ in 0..count {
        session.step(InputState::default()).unwrap();
    }
}

#[test]
fn dormant_layer_installs_bridge_remaps_live_grid_and_releases_unloaded_ownership() {
    let source = bundle(layers::LAYER, false);
    let mut session = WorldSession::new(source.clone(), 41).unwrap();
    let catalog = session.active().engine().catalog();
    assert!(
        catalog["systems"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["name"] == "navigation2d.follow")
    );
    step(&mut session, 3);
    assert_eq!(ownership(&session), json!({"owners":[]}));
    let id = layer_entity_id(layers::LAYER, ACTOR);
    let grid = layer_entity_id(layers::LAYER, GRID);
    for _ in 0..2 {
        let tick = session.active().engine().tick();
        session
            .prepare_layers(layers::request(true), session.status().epoch)
            .unwrap();
        session.activate_pending().unwrap();
        assert_eq!(session.active().engine().catalog(), catalog);
        assert_eq!(state(&session, &id).admitted_tick, tick);
        assert!(state(&session, &id).sample.is_none());
        assert_eq!(
            session
                .active()
                .engine()
                .world()
                .get::<NavigationAgent2d>(&id)
                .unwrap()
                .grid,
            grid
        );
        step(&mut session, 4);
        assert_eq!(state(&session, &id).status, NavigationStatus2d::Following);
        assert_eq!(ownership(&session), json!({"owners":[id]}));
        session
            .prepare_layers(layers::request(false), session.status().epoch)
            .unwrap();
        session.activate_pending().unwrap();
        assert!(
            session
                .active()
                .engine()
                .world()
                .get::<NavigationAgent2d>(&id)
                .is_none()
        );
        assert_eq!(ownership(&session), json!({"owners":[]}));
    }
    let save = session.save_game("unloaded-navigation").unwrap();
    let mut restored = WorldSession::from_save(source, save).unwrap();
    for _ in 0..3 {
        step(&mut session, 1);
        step(&mut restored, 1);
        assert_eq!(session.snapshot().unwrap(), restored.snapshot().unwrap());
    }
}

#[test]
fn persistent_closed_grid_and_follower_keep_requests_receipts_and_exact_continuation() {
    let source = bundle(layers::BASE, true);
    let mut session = WorldSession::new(source.clone(), 23).unwrap();
    step(&mut session, 8);
    let before = state(&session, ACTOR).clone();
    let motor = session
        .active()
        .engine()
        .world()
        .get::<TopDownMotor2d>(ACTOR)
        .unwrap()
        .clone();
    assert_eq!(before.status, NavigationStatus2d::Following);
    for load in [true, false] {
        session
            .prepare_layers(layers::request(load), session.status().epoch)
            .unwrap();
        session.activate_pending().unwrap();
        assert_eq!(state(&session, ACTOR), &before);
        assert_eq!(
            session
                .active()
                .engine()
                .world()
                .get::<TopDownMotor2d>(ACTOR),
            Some(&motor)
        );
    }
    session
        .prepare_transition(layers::OUT, session.status().epoch)
        .unwrap();
    session.activate_pending().unwrap();
    assert_eq!(session.active().engine().tick(), 8);
    assert_eq!(state(&session, ACTOR), &before);
    assert_eq!(ownership(&session), json!({"owners":[ACTOR]}));
    assert_eq!(
        session
            .active()
            .engine()
            .world()
            .get::<TopDownMotor2d>(ACTOR),
        Some(&motor)
    );
    let save = session.save_game("persistent-navigation").unwrap();
    let mut restored = WorldSession::from_save(source, save).unwrap();
    for _ in 0..120 {
        step(&mut session, 1);
        step(&mut restored, 1);
        assert_eq!(session.snapshot().unwrap(), restored.snapshot().unwrap());
        assert_eq!(
            session.active().engine().checkpoint().unwrap(),
            restored.active().engine().checkpoint().unwrap()
        );
    }
    assert_eq!(state(&session, ACTOR).status, NavigationStatus2d::Arrived);
}

#[test]
fn persistent_follower_requires_its_live_grid_in_the_closed_group() {
    let mut source = bundle(layers::BASE, true);
    source
        .scenes
        .get_mut(layers::BASE)
        .unwrap()
        .entities
        .get_mut(GRID)
        .unwrap()
        .components
        .remove(PERSISTENT_ENTITY);
    // Admission rejects the invalid persistent group before any runtime exists.
    let error = match WorldSession::new(source, 17) {
        Ok(_) => panic!("Persistent follower must not outlive its live grid reference"),
        Err(error) => error,
    };
    assert_eq!(error.code, "scene_layers");
    assert!(
        error
            .message
            .contains("Persistent group has outgoing references")
    );
    assert!(error.message.contains(GRID));
}
