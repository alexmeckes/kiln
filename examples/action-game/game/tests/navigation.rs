//! Input-only navigation acceptance. Path selection and capsule movement remain
//! engine-owned; tests never move bodies or edit runtime route observations.
use engine_core::{Engine, InputState};
use engine_physics::{NavigationAgentState, NavigationStatus};

const ACTOR: &str = "30000000-0000-4000-8000-000000000980";

fn scene_engine(name: &str) -> Engine {
    let builder = game::build().unwrap();
    // Early integration can exercise prepared scratch candidates before their
    // guarded publication. Normal checks always load the authored project scenes.
    let directory = std::env::var_os("SIGNAL_NAVIGATION_FIXTURE_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../scenes"));
    let source = std::fs::read_to_string(directory.join(format!("{name}.scene.json"))).unwrap();
    let mut scene =
        engine_model::Scene::from_json_with_registry(&source, builder.model_registry()).unwrap();
    let assets_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../assets");
    engine_features::rig::hydrate_scene_rig_clips(&mut scene, |id| {
        std::fs::read(assets_dir.join(format!("{id}.rig")))
    })
    .unwrap();
    builder.build(scene, 17).unwrap()
}

fn demo() -> Engine {
    scene_engine("navigation")
}

fn step(engine: &mut Engine, action: Option<&str>) {
    engine
        .step(InputState {
            actions: action.into_iter().map(|name| (name.into(), 1.)).collect(),
            messages: Vec::new(),
        })
        .unwrap();
}

fn observation(engine: &Engine) -> &NavigationAgentState {
    engine.world().get::<NavigationAgentState>(ACTOR).unwrap()
}

#[test]
fn reachable_goal_routes_around_the_wall_through_physical_displacements() {
    let mut engine = demo();
    step(&mut engine, Some("nav_detour"));
    let route = observation(&engine).route.as_ref().unwrap();
    assert!(
        route.waypoints.len() > 2,
        "A direct segment intersects the authored wall"
    );
    let mut crossed = false;
    for _ in 0..600 {
        let position = game::rules::position(engine.world(), ACTOR).unwrap();
        if position.x.abs() < 0.9 {
            assert!(
                position.z < -4.4,
                "Capsule crossed the physical wall footprint: {position:?}"
            );
            crossed = true;
        }
        if observation(&engine).status == NavigationStatus::Arrived {
            break;
        }
        step(&mut engine, None);
    }
    assert!(
        crossed,
        "The capsule must reach the opposite side of the wall"
    );
    assert_eq!(observation(&engine).status, NavigationStatus::Arrived);
    let position = game::rules::position(engine.world(), ACTOR).unwrap();
    assert!((position.x - 5.).abs() < 0.25 && (position.z + 5.).abs() < 0.25);
}

#[test]
fn disconnected_goal_and_physical_blockage_have_distinct_observable_outcomes() {
    let mut disconnected = demo();
    step(&mut disconnected, Some("nav_unreachable"));
    assert_eq!(
        observation(&disconnected).status,
        NavigationStatus::Unreachable
    );
    assert_eq!(
        observation(&disconnected).route.as_ref().unwrap().status,
        engine_features::NavigationRouteStatus::Disconnected
    );
    let mut blocked = demo();
    step(&mut blocked, Some("nav_block"));
    step(&mut blocked, Some("nav_detour"));
    for _ in 0..600 {
        if observation(&blocked).status == NavigationStatus::Blocked {
            break;
        }
        step(&mut blocked, None);
    }
    let state = observation(&blocked);
    assert_eq!(state.status, NavigationStatus::Blocked, "{state:?}");
    assert!(state.replan_count <= 2);
    assert!(game::rules::position(blocked.world(), ACTOR).unwrap().x < 0.5);
}

#[test]
fn halfway_route_restores_exact_physics_and_continues_to_the_same_goal() {
    let mut original = demo();
    step(&mut original, Some("nav_detour"));
    for _ in 0..79 {
        step(&mut original, None);
    }
    assert_eq!(observation(&original).status, NavigationStatus::Following);
    assert!(observation(&original).waypoint > 0);
    let saved = serde_json::to_string(&original.checkpoint().unwrap()).unwrap();
    let mut restored = demo();
    restored
        .restore(serde_json::from_str(&saved).unwrap())
        .unwrap();
    for tick in 0..400 {
        step(&mut original, None);
        step(&mut restored, None);
        assert_eq!(
            original.snapshot().unwrap(),
            restored.snapshot().unwrap(),
            "Full snapshot at continuation tick {tick}"
        );
        assert_eq!(
            serde_json::to_string(&original.checkpoint().unwrap()).unwrap(),
            serde_json::to_string(&restored.checkpoint().unwrap()).unwrap(),
            "Full checkpoint at continuation tick {tick}"
        );
        if observation(&original).status == NavigationStatus::Arrived {
            break;
        }
    }
    assert_eq!(observation(&original).status, NavigationStatus::Arrived);
}

#[test]
fn campaign_sentinels_patrol_and_pursue_through_the_reusable_follower() {
    use game::navigation::{DroneNavigation, DroneNavigationMode, DroneNavigationState};
    let mut engine = scene_engine("main");
    assert_eq!(engine.world().query::<DroneNavigation>().len(), 4);
    for _ in 0..5 {
        step(&mut engine, None);
    }
    let sentinel = game::id(200);
    assert_eq!(
        engine
            .world()
            .get::<DroneNavigationState>(&sentinel)
            .unwrap()
            .mode,
        DroneNavigationMode::Patrol
    );
    for _ in 0..60 {
        engine
            .step(InputState {
                actions: std::collections::BTreeMap::from([("move_x".into(), -1.)]),
                messages: Vec::new(),
            })
            .unwrap();
    }
    for _ in 0..70 {
        engine
            .step(InputState {
                actions: std::collections::BTreeMap::from([("move_z".into(), -1.)]),
                messages: Vec::new(),
            })
            .unwrap();
    }
    assert_eq!(
        engine
            .world()
            .get::<DroneNavigationState>(&sentinel)
            .unwrap()
            .mode,
        DroneNavigationMode::Pursuit
    );
    let follower = engine
        .world()
        .get::<NavigationAgentState>(&sentinel)
        .unwrap();
    assert!(follower.route.is_some());
    assert_eq!(
        engine
            .world()
            .get::<engine_physics::CharacterMotor>(&sentinel)
            .unwrap()
            .desired_velocity,
        [0.; 2],
        "Game policy must not also write legacy velocity"
    );
    assert!(
        engine
            .world()
            .get::<engine_physics::CharacterMotion>(&sentinel)
            .unwrap()
            .receipt
            .is_some()
    );
    let mut returned = false;
    for _ in 0..210 {
        engine
            .step(InputState {
                actions: std::collections::BTreeMap::from([("move_x".into(), 1.)]),
                messages: Vec::new(),
            })
            .unwrap();
        returned |= engine
            .world()
            .get::<DroneNavigationState>(&sentinel)
            .unwrap()
            .mode
            == DroneNavigationMode::Return;
    }
    assert!(
        returned,
        "A sentinel returns home when pursuit loses its target"
    );
    for _ in 0..600 {
        if engine
            .world()
            .get::<DroneNavigationState>(&sentinel)
            .unwrap()
            .mode
            == DroneNavigationMode::Patrol
        {
            break;
        }
        step(&mut engine, None);
    }
    assert_eq!(
        engine
            .world()
            .get::<DroneNavigationState>(&sentinel)
            .unwrap()
            .mode,
        DroneNavigationMode::Patrol,
        "The sentinel resumes its patrol after returning home"
    );
}
