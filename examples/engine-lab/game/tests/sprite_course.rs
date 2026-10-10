use engine_core::{Engine, InputState, Transform};
use engine_physics2d::CharacterMotor2d;
use game::sprite_course::CourseState;

const HERO: &str = "89000000-0000-4000-8000-000000000002";

fn engine() -> Engine {
    let builder = game::build().unwrap();
    let source = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../scenes/sprites.scene.json"
    ))
    .unwrap();
    let scene = serde_json::from_str(&source).unwrap();
    builder.build(scene, 17).unwrap()
}

fn course_input(engine: &Engine, avoid_hazard: bool) -> InputState {
    let world = engine.world();
    let state = world.resource::<CourseState>().unwrap();
    let position = world.get::<Transform>(HERO).unwrap().translation;
    let target = if state.collected.is_empty() {
        -9.
    } else if state.collected.len() == 1 {
        -3.5
    } else if state.collected.len() == 2 {
        8.
    } else {
        12.5
    };
    let move_x = if position[0] < target - 0.12 {
        1.
    } else if position[0] > target + 0.12 {
        -1.
    } else {
        0.
    };
    let grounded = world.get::<CharacterMotor2d>(HERO).unwrap().grounded;
    let jump = grounded
        && ((-6.2..-4.8).contains(&position[0])
            || (avoid_hazard && (1.1..3.1).contains(&position[0])));
    InputState {
        actions: [
            ("lab.move".into(), move_x),
            ("lab.jump".into(), if jump { 1. } else { 0. }),
        ]
        .into(),
     messages: Vec::new(),}
}

#[test]
fn logical_inputs_complete_course_and_airborne_save_continues_exactly() {
    let mut engine = engine();
    let mut restored = None;
    let mut saved_airborne = false;
    for tick in 0..900 {
        let input = course_input(&engine, true);
        engine.step(input.clone()).unwrap();
        if let Some(copy) = restored.as_mut() {
            let copy: &mut Engine = copy;
            copy.step(input).unwrap();
            assert_eq!(
                copy.checkpoint().unwrap(),
                engine.checkpoint().unwrap(),
                "restored tick {tick}"
            );
        }
        if restored.is_none()
            && tick > 40
            && !engine
                .world()
                .get::<CharacterMotor2d>(HERO)
                .unwrap()
                .grounded
        {
            restored = Some(
                engine
                    .restored_candidate(engine.checkpoint().unwrap())
                    .unwrap(),
            );
            saved_airborne = true;
        }
        if engine.world().resource::<CourseState>().unwrap().won {
            break;
        }
    }
    let state = engine.world().resource::<CourseState>().unwrap();
    assert!(saved_airborne);
    assert!(state.won, "course incomplete: {state:?}");
    assert_eq!(state.collected.len(), 3);
    assert_eq!(state.deaths, 0);
}

#[test]
fn hazard_respawns_and_held_restart_is_an_edge() {
    let mut engine = engine();
    for _ in 0..900 {
        let input = course_input(&engine, false);
        engine.step(input).unwrap();
        if engine.world().resource::<CourseState>().unwrap().deaths > 0 {
            break;
        }
    }
    let state = engine.world().resource::<CourseState>().unwrap();
    assert_eq!(state.deaths, 1);
    assert_eq!(state.collected.len(), 2, "respawn keeps collected energy");
    assert!(state.respawn_pending);
    let mut restored = engine
        .restored_candidate(engine.checkpoint().unwrap())
        .unwrap();
    engine.step(InputState::default()).unwrap();
    restored.step(InputState::default()).unwrap();
    assert_eq!(restored.checkpoint().unwrap(), engine.checkpoint().unwrap());
    assert!(
        !engine
            .world()
            .resource::<CourseState>()
            .unwrap()
            .respawn_pending
    );
    let held = InputState {
        actions: [("lab.restart_course".into(), 1.), ("lab.move".into(), 1.)].into(),
     messages: Vec::new(),};
    for _ in 0..8 {
        engine.step(held.clone()).unwrap();
    }
    let state = engine.world().resource::<CourseState>().unwrap();
    assert!(state.collected.is_empty());
    assert_eq!(state.deaths, 0);
    assert!(
        engine.world().get::<Transform>(HERO).unwrap().translation[0] > -12.7,
        "held R must not respawn every tick"
    );
}

#[test]
fn authored_course_rejects_multiple_couriers_and_parented_local_coordinates() {
    let builder = game::build().unwrap();
    let source = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../scenes/sprites.scene.json"
    ))
    .unwrap();
    let scene: engine_model::Scene = serde_json::from_str(&source).unwrap();
    let mut duplicate = scene.clone();
    duplicate.entities.insert(
        "89000000-0000-4000-8000-000000000099".into(),
        scene.entities[HERO].clone(),
    );
    assert!(
        duplicate
            .validate_with_registry(builder.model_registry())
            .iter()
            .any(|d| d.code == "course_capacity")
    );
    let mut parented = scene;
    parented.entities.get_mut(HERO).unwrap().parent =
        Some("89000000-0000-4000-8000-000000000001".into());
    assert!(
        parented
            .validate_with_registry(builder.model_registry())
            .iter()
            .any(|d| d.code == "course_root_required")
    );
}
