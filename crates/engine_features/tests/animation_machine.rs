#[path = "../examples/support/rig_demo.rs"]
mod demo;
use engine_core::{EngineBuilder, InputState, SystemDescriptor};
use engine_features::*;
use serde_json::json;

fn fixture() -> (EngineBuilder, engine_model::Scene) {
    let mut builder = EngineBuilder::new();
    builder
        .register_action("speed", "Machine input", 0., 1.)
        .unwrap();
    builder
        .register_action("attack", "Machine input", 0., 1.)
        .unwrap();
    builder.add_plugin(FeaturesPlugin).unwrap();
    builder
        .add_system(
            SystemDescriptor::new("fixture.parameters").before("features.animation_machine"),
            |world, context| {
                let parameters = world.get_mut::<AnimationParameters>(demo::ROOT).unwrap();
                parameters.values.insert(
                    "speed".into(),
                    AnimationParameter::Number(context.input.action("speed") as f64),
                );
                parameters.values.insert(
                    "attack".into(),
                    AnimationParameter::Bool(context.input.action("attack") > 0.),
                );
                Ok(())
            },
        )
        .unwrap();
    let source_builder = demo::builder().unwrap();
    let mut scene = demo::scene(&source_builder).unwrap();
    scene.entities.remove(demo::CAMERA);
    let root = scene.entities.get_mut(demo::ROOT).unwrap();
    root.components.insert(
        ANIMATION_PARAMETERS.into(),
        json!({"values":{"speed":0,"attack":false}}),
    );
    root.components.insert(ANIMATION_MACHINE.into(), json!({
        "initial":"standing","blend_ticks":3,
        "states":{"standing":{"clip":"idle"},"moving":{"clip":"run"},"striking":{"clip":"strike"}},
        "transitions":[
            {"from":"*","to":"striking","priority":20,"conditions":[{"parameter":"attack","op":"eq","value":true}]},
            {"from":"*","to":"moving","priority":10,"conditions":[{"parameter":"speed","op":"gt","value":0}]},
            {"from":"*","to":"standing","priority":0,"conditions":[]}
        ]
    }));
    (builder, scene)
}
fn engine() -> engine_core::Engine {
    let (builder, scene) = fixture();
    builder.build(scene, 17).unwrap()
}
fn input(speed: f32, attack: f32) -> InputState {
    demo::input(&[("speed", speed), ("attack", attack)])
}
#[test]
fn priority_and_same_state_preserve_playback_with_observable_transition_history() {
    let mut engine = engine();
    engine.step(input(1., 1.)).unwrap();
    let state = engine
        .world()
        .get::<AnimationMachineState>(demo::ROOT)
        .unwrap();
    assert_eq!(state.state, "striking");
    assert_eq!(state.previous.as_deref(), Some("standing"));
    assert_eq!(state.transition, Some(0));
    assert_eq!(state.reason, "transition[0]: standing -> striking");
    engine.advance(5, input(1., 1.)).unwrap();
    assert!(!engine.world().get::<RigState>(demo::ROOT).unwrap().playing);
    assert_eq!(
        engine
            .world()
            .events()
            .iter()
            .filter(|event| event.kind == "animation.transition")
            .count(),
        1
    );
    engine.step(input(1., 0.)).unwrap();
    assert_eq!(
        engine
            .world()
            .get::<AnimationMachineState>(demo::ROOT)
            .unwrap()
            .state,
        "moving"
    );
    engine.step(input(0., 0.)).unwrap();
    assert_eq!(
        engine
            .world()
            .get::<RigState>(demo::ROOT)
            .unwrap()
            .clip
            .as_deref(),
        Some("idle")
    );
}
#[test]
fn equal_priority_uses_authored_order_and_json_restore_resumes_exact_crossfade() {
    let (builder, mut scene) = fixture();
    scene
        .entities
        .get_mut(demo::ROOT)
        .unwrap()
        .components
        .get_mut(ANIMATION_MACHINE)
        .unwrap()["transitions"][1]["priority"] = json!(20);
    let mut original = builder.build(scene, 17).unwrap();
    original.step(input(1., 1.)).unwrap();
    assert_eq!(
        original
            .world()
            .get::<AnimationMachineState>(demo::ROOT)
            .unwrap()
            .state,
        "striking"
    );
    let checkpoint =
        serde_json::from_str(&serde_json::to_string(&original.checkpoint().unwrap()).unwrap())
            .unwrap();
    original.advance(20, input(1., 0.)).unwrap();
    let expected = original.snapshot().unwrap();
    original.restore(checkpoint).unwrap();
    original.advance(20, input(1., 0.)).unwrap();
    assert_eq!(original.snapshot().unwrap(), expected);
}
#[test]
fn unknown_clip_parameter_and_type_invalid_operator_are_rejected_before_startup() {
    for mutation in ["clip", "parameter", "type", "operator"] {
        let (builder, mut scene) = fixture();
        let machine = scene
            .entities
            .get_mut(demo::ROOT)
            .unwrap()
            .components
            .get_mut(ANIMATION_MACHINE)
            .unwrap();
        match mutation {
            "clip" => machine["states"]["moving"]["clip"] = json!("typo"),
            "parameter" => {
                machine["transitions"][0]["conditions"][0]["parameter"] = json!("missing")
            }
            "type" => machine["transitions"][0]["conditions"][0]["value"] = json!(1),
            _ => machine["transitions"][0]["conditions"][0]["op"] = json!("gt"),
        }
        let diagnostics = scene.validate_with_registry(builder.model_registry());
        assert!(
            diagnostics
                .iter()
                .any(|d| d.code == "animation_machine_mapping"),
            "{mutation}: {diagnostics:?}"
        );
        assert!(builder.build(scene, 17).is_err());
    }
}
#[test]
fn direct_clip_mutation_is_rejected_instead_of_silently_desynchronizing_the_machine() {
    let (mut builder, scene) = fixture();
    builder
        .add_system(
            SystemDescriptor::new("fixture.bad_owner")
                .after("features.animation_machine")
                .before("features.rig"),
            |world, _| play_rig(world, demo::ROOT, "run", 0),
        )
        .unwrap();
    let mut engine = builder.build(scene, 17).unwrap();
    assert!(
        engine
            .step(input(0., 0.))
            .unwrap_err()
            .contains("disagrees")
    );
}

#[test]
fn decoded_semantic_failures_still_produce_all_ordered_cross_component_diagnostics() {
    let (builder, mut scene) = fixture();
    let root = scene.entities.get_mut(demo::ROOT).unwrap();
    let rig = root.components.get_mut(RIG).unwrap();
    rig["autoplay"] = json!("no_autoplay");
    rig["clips"]["idle"]["tracks"][0]["joint"] = json!("missing_joint");
    root.components.get_mut(ANIMATION_MACHINE).unwrap()["states"]["moving"]["clip"] =
        json!("no_clip");
    assert_eq!(
        scene.validate_with_registry(builder.model_registry()),
        vec![
            engine_model::Diagnostic::new(
                "invalid_component",
                format!("/entities/{}/components/{RIG}", demo::ROOT),
                "Autoplay must name an existing rig clip"
            ),
            engine_model::Diagnostic::new(
                "animation_machine_mapping",
                format!("/entities/{}/components/{ANIMATION_MACHINE}", demo::ROOT),
                "Animation state moving maps to unknown rig clip no_clip"
            ),
            engine_model::Diagnostic::new(
                "rig_track_target",
                format!("/entities/{}/components/{RIG}", demo::ROOT),
                "Missing joint missing_joint"
            ),
        ]
    );
}

#[test]
fn later_system_mutation_cannot_reuse_the_previous_ticks_validated_rig() {
    let (mut builder, scene) = fixture();
    builder
        .add_system(
            SystemDescriptor::new("fixture.late_rig_edit").after("features.rig"),
            |world, context| {
                if context.tick == 1 {
                    world
                        .get_mut::<Rig>(demo::ROOT)
                        .unwrap()
                        .clips
                        .get_mut("run")
                        .unwrap()
                        .tracks[0]
                        .joint = "missing_joint".into();
                }
                Ok(())
            },
        )
        .unwrap();
    let mut engine = builder.build(scene, 17).unwrap();
    engine.step(input(0., 0.)).unwrap();
    let failure = engine.step(input(0., 0.)).unwrap_err();
    assert!(failure.contains("rig_track_target"), "{failure}");
    assert!(failure.contains("Missing joint missing_joint"), "{failure}");
    assert_eq!(
        engine.tick(),
        1,
        "World validation still precedes the tick commit"
    );
    assert!(engine.step(input(0., 0.)).unwrap_err().contains("faulted"));
}
