//! Builtin behavior commands control a bound trail through the ordinary schedule.
use engine_core::{
    Engine, EngineBuilder, EngineWorld, InputState, SystemDescriptor, TickContext, Transform,
};
use engine_features::{
    BEHAVIOR, BehaviorState, FeaturesPlugin, TRAIL_EMITTER, TrailEmitter, TrailState,
    extract_trails,
};
use engine_model::Scene;
use serde_json::{Value, json};

const OWNER: &str = "99100000-0000-4000-8000-000000000001";
const RECIPIENT: &str = "99100000-0000-4000-8000-000000000002";
const TIP: &str = "99100000-0000-4000-8000-000000000003";
const CONTROLS: [&str; 5] = ["play", "pause", "break", "stop", "restart"];

fn move_tip(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    let mut transform = world.get::<Transform>(TIP).unwrap().clone();
    transform.translation[0] += 0.25;
    world.insert(TIP, transform)
}

fn builder() -> EngineBuilder {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin).unwrap();
    for action in CONTROLS {
        builder
            .register_action(action, "Bound trail behavior input", 0., 1.)
            .unwrap();
    }
    builder
        .add_system(
            SystemDescriptor::new("trail_behavior_fixture.move_tip")
                .before("features.trails")
                .writes("engine.transform3d@1"),
            move_tip,
        )
        .unwrap();
    builder
}

fn scene() -> Scene {
    let transitions: Vec<Value> = CONTROLS
        .iter()
        .map(|action| {
            json!({"to":action,"trigger":{"kind":"input","action":action,"edge":"pressed"}})
        })
        .collect();
    let mut states = vec![json!({"name":"idle","transitions":transitions})];
    for command in CONTROLS {
        states.push(json!({
            "name":command,
            "enter":[{"capability":format!("trails.{command}"),"target":"wake"}],
            "transitions":transitions
        }));
    }
    serde_json::from_value(json!({
        "schema_version":1,
        "id":"99100000-0000-4000-8000-000000000000",
        "label":"Bound trail behavior controls",
        "entities":{
            OWNER:{"label":"Behavior owner with independent dormant trail","parent":null,
                "components":{
                    "engine.transform3d@1":Transform::default(),
                    TRAIL_EMITTER:TrailEmitter::default(),
                    BEHAVIOR:{"initial":"idle","bindings":[{"name":"wake","entity_id":RECIPIENT}],"states":states}
                }},
            RECIPIENT:{"label":"Bound trail recipient","parent":null,"components":{
                "engine.transform3d@1":Transform::default(),
                TRAIL_EMITTER:TrailEmitter{
                    capacity:16,
                    lifetime_ticks:8,
                    sample_target:Some(TIP.into()),
                    ..Default::default()
                }
            }},
            TIP:{"label":"Moving sample point","parent":null,
                "components":{"engine.transform3d@1":Transform::default()}}
        }
    }))
    .unwrap()
}

fn input(action: Option<&str>) -> InputState {
    InputState {
        actions: action.into_iter().map(|name| (name.into(), 1.)).collect(),
        messages: Vec::new(),
    }
}

fn state(run: &Engine) -> &TrailState {
    run.world().get::<TrailState>(RECIPIENT).unwrap()
}

fn step_pair(
    run: &mut Engine,
    restored: &mut Engine,
    action: Option<&str>,
    untouched_owner: &TrailState,
) {
    run.step(input(action)).unwrap();
    restored.step(input(action)).unwrap();
    assert_eq!(run.checkpoint().unwrap(), restored.checkpoint().unwrap());
    assert_eq!(
        run.world().get::<TrailState>(OWNER).unwrap(),
        untouched_owner,
        "A named binding must not control the behavior owner's own trail"
    );
    if let Some(action) = action {
        assert_eq!(
            run.world().get::<BehaviorState>(OWNER).unwrap().state,
            action
        );
    }
}

#[test]
fn bound_commands_control_same_tick_sampling_and_restore_paused_continuation() {
    let source = scene();
    let mut run = builder().build(source.clone(), 41).unwrap();
    let untouched_owner = run.world().get::<TrailState>(OWNER).unwrap().clone();
    assert!(!state(&run).playing);
    assert!(state(&run).points.is_empty());

    let (result, trace) = run.step_traced(input(Some("play")));
    result.unwrap();
    let position = |name| trace.iter().position(|entry| entry.system == name).unwrap();
    assert!(position("features.behavior") < position("features.trails"));
    assert_eq!(
        (state(&run).elapsed_ticks, state(&run).emission_ticks),
        (1, 1)
    );
    assert_eq!(state(&run).points[0].position, [0.25, 0., 0.]);
    assert_eq!(state(&run).points[0].born_tick, 0);
    run.step(input(None)).unwrap();
    let before_pause = state(&run).clone();
    assert_eq!(before_pause.points.len(), 2);

    run.step(input(Some("pause"))).unwrap();
    let paused = state(&run).clone();
    assert!(!paused.playing);
    assert!(paused.emitting && paused.break_pending);
    assert_eq!(paused.points, before_pause.points);
    assert_eq!((paused.elapsed_ticks, paused.emission_ticks), (2, 2));
    assert_eq!(
        run.world().get::<TrailState>(OWNER).unwrap(),
        &untouched_owner
    );

    let checkpoint = run.checkpoint().unwrap();
    let mut restored = builder().restore_checkpoint(source, checkpoint).unwrap();
    step_pair(&mut run, &mut restored, None, &untouched_owner);
    assert_eq!(
        state(&run),
        &paused,
        "Pause freezes history while the tip moves"
    );
    assert_eq!(
        run.world().get::<Transform>(TIP).unwrap().translation[0],
        1.
    );

    step_pair(&mut run, &mut restored, Some("play"), &untouched_owner);
    assert_eq!(
        (state(&run).elapsed_ticks, state(&run).emission_ticks),
        (3, 3)
    );
    assert_eq!(state(&run).points[2].position, [1.25, 0., 0.]);
    assert_eq!(state(&run).points[2].strip_serial, 2);
    step_pair(&mut run, &mut restored, None, &untouched_owner);

    step_pair(&mut run, &mut restored, Some("break"), &untouched_owner);
    assert_eq!(state(&run).points[4].strip_serial, 4);
    assert!(!state(&run).break_pending);
    step_pair(&mut run, &mut restored, None, &untouched_owner);
    let strips = extract_trails(run.world()).unwrap();
    assert_eq!(
        strips
            .iter()
            .map(|strip| strip.strip_serial)
            .collect::<Vec<_>>(),
        vec![0, 2, 4]
    );
    assert!(
        strips
            .iter()
            .all(|strip| strip.emitter == RECIPIENT && strip.points.len() == 2)
    );
    assert_eq!((state(&run).sample_attempts, state(&run).recorded), (6, 6));

    step_pair(&mut run, &mut restored, Some("stop"), &untouched_owner);
    assert!(state(&run).playing && !state(&run).emitting);
    assert_eq!(
        (state(&run).elapsed_ticks, state(&run).emission_ticks),
        (7, 6)
    );
    assert_eq!(state(&run).points.len(), 6);
    for _ in 0..8 {
        step_pair(&mut run, &mut restored, None, &untouched_owner);
    }
    assert!(state(&run).points.is_empty());
    assert_eq!((state(&run).expired, state(&run).recorded), (6, 6));
    assert_eq!(
        (state(&run).emission_ticks, state(&run).sample_attempts),
        (6, 6)
    );
    assert!(extract_trails(run.world()).unwrap().is_empty());

    // Restart must discard a live tail as well as resetting the drained counters.
    step_pair(&mut run, &mut restored, Some("play"), &untouched_owner);
    step_pair(&mut run, &mut restored, None, &untouched_owner);
    assert_eq!(state(&run).points.len(), 2);
    assert_eq!(state(&run).points[0].serial, 6);
    assert_eq!(state(&run).points[0].strip_serial, 6);

    let restart_tick = run.tick();
    step_pair(&mut run, &mut restored, Some("restart"), &untouched_owner);
    let restarted = state(&run);
    assert_eq!(
        (restarted.generation, restarted.admitted_tick),
        (1, restart_tick)
    );
    assert_eq!((restarted.elapsed_ticks, restarted.emission_ticks), (1, 1));
    assert_eq!(
        (
            restarted.sample_attempts,
            restarted.recorded,
            restarted.expired
        ),
        (1, 1, 0)
    );
    assert_eq!(
        (restarted.points[0].serial, restarted.points[0].strip_serial),
        (0, 0)
    );
    assert_eq!(restarted.points[0].born_tick, restart_tick);
    assert_eq!(
        restarted.points[0].position,
        run.world().get::<Transform>(TIP).unwrap().translation
    );
    step_pair(&mut run, &mut restored, None, &untouched_owner);
    assert_eq!(extract_trails(run.world()).unwrap().len(), 1);
}

#[test]
fn bound_commands_reject_missing_bindings_entities_and_nonemitter_recipients() {
    for invalid in ["binding", "entity", "component"] {
        let mut source = scene();
        match invalid {
            "binding" => {
                source
                    .entities
                    .get_mut(OWNER)
                    .unwrap()
                    .components
                    .get_mut(BEHAVIOR)
                    .unwrap()["states"][1]["enter"][0]["target"] = json!("missing");
            }
            "entity" => {
                source.entities.remove(RECIPIENT);
            }
            "component" => {
                source
                    .entities
                    .get_mut(RECIPIENT)
                    .unwrap()
                    .components
                    .remove(TRAIL_EMITTER);
            }
            _ => unreachable!(),
        }
        assert!(
            builder().build(source, 41).is_err(),
            "Accepted invalid {invalid}"
        );
    }
}
