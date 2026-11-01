//! Small existing-engine fixture, with exact full-state save continuation.
#[path = "navigation_shared.rs"]
#[allow(dead_code)]
mod shared_base;
pub use shared_base::grid;
#[path = "navigation_advanced.rs"]
#[allow(dead_code)]
mod advanced;
#[path = "../../../engine_features/examples/support/navigation_smoothing.rs"]
#[allow(dead_code)]
pub mod pure;
use engine_core::{Engine, InputState, Transform, jobs::RuntimeJobsPlugin};
use engine_features::{NavigationPathSmoothing, NavigationRouteStatus};
use engine_physics::*;
use serde_json::{Value, json};
pub const CASES: &[&str] = &[
    "synchronous",
    "budgeted",
    "shared",
    "moving_blocker",
    "pause",
    "cancel",
    "jump",
    "drop",
];
pub const OBSTACLE: &str = "ef000000-0000-4000-8000-000000000100";
pub fn actor() -> String {
    shared_base::actor(0)
}
pub fn start(kind: &str) -> Result<Engine, String> {
    if matches!(kind, "jump" | "drop") {
        let mut scene = advanced::scene(kind == "drop");
        let mut entity = scene.entities.remove(advanced::ACTOR).unwrap();
        let mut agent: NavigationAgent =
            serde_json::from_value(entity.components[NAV_AGENT].clone()).unwrap();
        agent.smoothing = Some(NavigationPathSmoothing::default());
        entity.components.insert(NAV_AGENT.into(), json!(agent));
        scene.entities.insert(actor(), entity);
        return advanced::builder()?.build(scene, 71);
    }
    let mut b = shared_base::builder(kind == "shared", 16, 8)?;
    if kind == "budgeted" {
        b.add_plugin(RuntimeJobsPlugin::default())?;
        b.add_plugin(PhysicsNavigationBudgetedPlugin)?;
    }
    let mut scene = shared_base::scene(4, 1);
    let entity = scene.entities.get_mut(&actor()).unwrap();
    let mut agent: NavigationAgent =
        serde_json::from_value(entity.components[NAV_AGENT].clone()).unwrap();
    agent.destination = Some([3.5, 0., 3.5]);
    agent.smoothing = Some(NavigationPathSmoothing::default());
    entity.components.insert(NAV_AGENT.into(), json!(agent));
    scene.entities.insert(
        OBSTACLE.into(),
        engine_model::EntityDef {
            label: "Explicit moving blocker".into(),
            parent: None,
            components: std::collections::BTreeMap::from([
                (
                    "engine.transform3d@1".into(),
                    json!(Transform {
                        translation: [20., 1., 20.],
                        scale: [0.2, 2., 0.2],
                        ..Default::default()
                    }),
                ),
                (
                    NAVIGATION_OBSTACLE.into(),
                    json!(NavigationObstacle {
                        mesh: shared_base::MESH.into(),
                        half_extents: [0.5, 0.5, 0.5],
                        enabled: true,
                        carve: false
                    }),
                ),
                (
                    RIGID_BODY.into(),
                    json!(RigidBody {
                        kind: "fixed".into(),
                        ..Default::default()
                    }),
                ),
                (
                    COLLIDER.into(),
                    json!(Collider {
                        shape: "box".into(),
                        sensor: false
                    }),
                ),
            ]),
        },
    );
    b.build(scene, 71)
}
pub fn edit(mut e: Engine, boundary: usize, kind: &str) -> Result<Engine, String> {
    if kind == "moving_blocker" && [20, 50, 75].contains(&boundary) {
        e = e.edited_candidate(|w| {
            w.get_mut::<Transform>(OBSTACLE).unwrap().translation = match boundary {
                20 => [2.5, 1., 2.5],
                50 => [2.5, 1., 1.5],
                _ => [20., 1., 20.],
            };
            Ok(())
        })?;
    }
    if kind == "cancel" && [20, 45].contains(&boundary) {
        e = e.edited_candidate(|w| {
            if boundary == 20 {
                cancel_navigation(w, &actor()).map(|_| ())
            } else {
                move_navigation_to(w, &actor(), [3.5, 0., 3.5]).map(|_| ())
            }
        })?;
    }
    if kind == "pause" && boundary == 30 {
        e.set_player_paused(true)?;
        let before = e.snapshot()?;
        e.advance(10, InputState::default())?;
        assert_eq!(before, e.snapshot()?);
        e.set_player_paused(false)?;
    }
    Ok(e)
}
pub fn observe(e: &Engine) -> Result<Value, String> {
    Ok(json!({"snapshot":e.snapshot()?,"checkpoint":e.checkpoint()?}))
}
pub fn run_case(kind: &str) -> Result<Value, String> {
    if kind == "pure" {
        return pure::run();
    }
    if !CASES.contains(&kind) {
        return Err("Unknown smoothing fixture case".into());
    }
    let mut e = start(kind)?;
    let mut tape = Vec::new();
    let mut saves = Vec::new();
    let mut saw_shorter = false;
    let mut saved_airborne = false;
    let mut sampled_obstacle = false;
    for boundary in 0..180 {
        e = edit(e, boundary, kind)?;
        e.step(InputState::default())?;
        let state = e.world().get::<NavigationAgentState>(&actor()).unwrap();
        if let Some(path) = &state.path {
            assert!(path.distance <= path.original_distance);
            assert!(path.portal_tests <= 4096);
            saw_shorter |= path.distance < path.original_distance;
            let route = state.route.as_ref().unwrap();
            assert_eq!(route.status, NavigationRouteStatus::Found);
            assert_eq!(path.waypoints.len(), route.waypoints.len());
            if let Some(target) = state.sample.as_ref().unwrap().target {
                assert_eq!(target, path.waypoints[state.waypoint]);
            }
        }
        sampled_obstacle |= !state.obstacles.is_empty() && state.obstacles[0].min[0] < 10.;
        if [0, 12, 40, 75].contains(&boundary)
            || (!saved_airborne && state.traversal.as_ref().is_some_and(|t| t.airborne))
        {
            saved_airborne |= state.traversal.as_ref().is_some_and(|t| t.airborne);
            let checkpoint =
                serde_json::from_str(&serde_json::to_string(&e.checkpoint()?).unwrap()).unwrap();
            let restored = e.restored_candidate(checkpoint)?;
            assert_eq!(observe(&e)?, observe(&restored)?);
            saves.push((boundary, restored));
        }
        tape.push(observe(&e)?);
    }
    if matches!(kind, "jump" | "drop") {
        assert!(
            saved_airborne,
            "{kind}: traversal fixture did not save in flight"
        );
    } else {
        assert!(saw_shorter, "Fixture did not use shortened crossing points");
    }
    if kind == "moving_blocker" {
        assert!(sampled_obstacle);
    }
    assert_eq!(
        e.world()
            .get::<NavigationAgentState>(&actor())
            .unwrap()
            .status,
        NavigationStatus::Arrived,
        "{kind}"
    );
    for (boundary, mut restored) in saves {
        for (next, expected) in tape.iter().enumerate().skip(boundary + 1) {
            restored = edit(restored, next, kind)?;
            restored.step(InputState::default())?;
            if observe(&restored)? != *expected {
                return Err(format!("{kind}: continuation differs at {next}"));
            }
        }
    }
    Ok(
        json!({"passed":true,"kind":kind,"tape":tape,"saw_shorter":saw_shorter,"saved_airborne":saved_airborne,"sampled_obstacle":sampled_obstacle}),
    )
}
