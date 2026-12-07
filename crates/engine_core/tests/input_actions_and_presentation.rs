use engine_core::{
    ActionDescriptor, EngineBuilder, InputState, PresentationMode, PresentationModifierScope,
    Sprite, SystemDescriptor, Transform,
};
use engine_model::{EntityDef, Scene};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeMap;

const SCENE_ID: &str = "16400000-0000-4000-8000-000000000000";
const ROOT: &str = "16400000-0000-4000-8000-000000000001";
const CHILD: &str = "16400000-0000-4000-8000-000000000002";
const GRAND: &str = "16400000-0000-4000-8000-000000000003";
const FLAT: &str = "16400000-0000-4000-8000-000000000004";

fn empty_scene() -> Scene {
    Scene {
        schema_version: 1,
        id: SCENE_ID.into(),
        label: "Action and presentation tests".into(),
        entities: BTreeMap::from([(
            ROOT.into(),
            EntityDef {
                label: "Root".into(),
                parent: None,
                components: BTreeMap::from([(
                    engine_model::TRANSFORM.into(),
                    json!(Transform::default()),
                )]),
            },
        )]),
    }
}

fn hierarchy_scene() -> Scene {
    Scene {
        schema_version: 1,
        id: SCENE_ID.into(),
        label: "Presentation parity scene".into(),
        entities: BTreeMap::from([
            (
                ROOT.into(),
                EntityDef {
                    label: "Root".into(),
                    parent: None,
                    components: BTreeMap::from([
                        (engine_model::TRANSFORM.into(), json!(Transform::default())),
                        (
                            "engine.sprite@1".into(),
                            json!(Sprite {
                                texture: "a".repeat(64),
                                ..Default::default()
                            }),
                        ),
                    ]),
                },
            ),
            (
                CHILD.into(),
                EntityDef {
                    label: "Child".into(),
                    parent: Some(ROOT.into()),
                    components: BTreeMap::from([
                        (
                            engine_model::TRANSFORM.into(),
                            json!(Transform {
                                translation: [1.5, -0.5, 0.0],
                                ..Default::default()
                            }),
                        ),
                        (
                            "engine.sprite@1".into(),
                            json!(Sprite {
                                texture: "b".repeat(64),
                                ..Default::default()
                            }),
                        ),
                    ]),
                },
            ),
            (
                GRAND.into(),
                EntityDef {
                    label: "Grand".into(),
                    parent: Some(CHILD.into()),
                    components: BTreeMap::from([
                        (
                            engine_model::TRANSFORM.into(),
                            json!(Transform {
                                translation: [0.0, 2.0, 0.0],
                                scale: [0.5, 0.5, 1.0],
                                ..Default::default()
                            }),
                        ),
                        (
                            "engine.sprite@1".into(),
                            json!(Sprite {
                                texture: "c".repeat(64),
                                ..Default::default()
                            }),
                        ),
                    ]),
                },
            ),
            (
                FLAT.into(),
                EntityDef {
                    label: "Flat".into(),
                    parent: None,
                    components: BTreeMap::from([
                        (engine_model::TRANSFORM.into(), json!(Transform::default())),
                        (
                            "engine.sprite@1".into(),
                            json!(Sprite {
                                texture: "d".repeat(64),
                                ..Default::default()
                            }),
                        ),
                    ]),
                },
            ),
        ]),
    }
}

fn actions(pairs: &[(&str, f32)]) -> InputState {
    InputState {
        actions: pairs.iter().map(|(k, v)| ((*k).to_owned(), *v)).collect(),
        messages: Vec::new(),
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
struct ObservedCount {
    last: f32,
}

#[test]
fn issue_164_registered_action_ranges_are_honored_and_enforced() {
    let mut builder = EngineBuilder::new();
    // Invalid registrations must fail cleanly.
    assert!(
        builder
            .register_action("bad_order", "min > max", 10., 5.)
            .is_err()
    );
    assert!(
        builder
            .register_action("nan_min", "NaN", f32::NAN, 1.)
            .is_err()
    );
    assert!(
        builder
            .register_action("inf_max", "Inf", 0., f32::INFINITY)
            .is_err()
    );
    assert!(builder.register_action("", "empty", 0., 1.).is_err());

    // Custom ranges beyond [-1, 1] and non-zero-containing ranges register cleanly.
    builder
        .register_action("enemies", "Enemy spawn count", 0., 2048.)
        .unwrap()
        .register_action("offset_x", "Signed world offset", -500., 500.)
        .unwrap()
        .register_action("tier", "Difficulty tier", 1., 10.)
        .unwrap()
        .register_action("unit", "Unit range", -1., 1.)
        .unwrap();

    builder
        .register_resource("test.observed@1", ObservedCount::default(), |_| Ok(()))
        .unwrap()
        .add_system(SystemDescriptor::new("record"), |world, ctx| {
            world.resource_mut::<ObservedCount>().unwrap().last = ctx.input.action("enemies");
            Ok(())
        })
        .unwrap();

    // Standalone `validate_with_actions` enforces registered ranges and defaults
    // unregistered names to [-1, 1].
    let registry_map = BTreeMap::from([(
        "enemies".to_owned(),
        ActionDescriptor {
            description: "Enemy spawn count".into(),
            minimum: 0.,
            maximum: 2048.,
            default: 0.,
        },
    )]);
    assert!(
        actions(&[("enemies", 2048.)])
            .validate_with_actions(&registry_map)
            .is_ok()
    );
    assert!(
        actions(&[("enemies", 2049.)])
            .validate_with_actions(&registry_map)
            .is_err()
    );
    assert!(
        actions(&[("unregistered", 1.0)])
            .validate_with_actions(&registry_map)
            .is_ok()
    );
    assert!(
        actions(&[("unregistered", 1.5)])
            .validate_with_actions(&registry_map)
            .is_err()
    );

    let mut engine = builder.build(empty_scene(), 7).unwrap();

    // Values inside custom registered ranges succeed in both `step` and `advance`.
    engine
        .step(actions(&[
            ("enemies", 1500.),
            ("offset_x", -425.5),
            ("tier", 7.),
        ]))
        .unwrap();
    assert_eq!(
        engine.world().resource::<ObservedCount>().unwrap().last,
        1500.
    );
    engine.advance(2, actions(&[("enemies", 2048.)])).unwrap();
    assert_eq!(
        engine.world().resource::<ObservedCount>().unwrap().last,
        2048.
    );

    // Out-of-range values for custom and unit actions are rejected without faulting the session.
    assert!(
        engine
            .step(actions(&[("enemies", 2049.)]))
            .unwrap_err()
            .contains("outside its registered range")
    );
    assert!(
        engine
            .step(actions(&[("enemies", -0.5)]))
            .unwrap_err()
            .contains("outside its registered range")
    );
    assert!(
        engine
            .step(actions(&[("tier", 0.5)]))
            .unwrap_err()
            .contains("outside its registered range")
    );
    assert!(
        engine
            .step(actions(&[("unit", 1.25)]))
            .unwrap_err()
            .contains("outside its registered range")
    );
    assert!(
        engine
            .advance(0, actions(&[("enemies", 3000.)]))
            .unwrap_err()
            .contains("outside its registered range")
    );
    assert!(
        engine
            .step(actions(&[("unknown_action", 0.5)]))
            .unwrap_err()
            .contains("Unknown input action")
    );
    // Non-finite action values remain rejected.
    assert!(actions(&[("enemies", f32::NAN)]).validate().is_err());
    assert!(actions(&[("enemies", f32::INFINITY)]).validate().is_err());
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
struct EdgeLog {
    entries: Vec<(u64, f32, bool, bool)>,
}

#[test]
fn issue_167_previous_action_and_edges_are_deterministic_across_checkpoint_restore() {
    let mut builder = EngineBuilder::new();
    builder
        .enable_action_edges()
        .unwrap()
        .register_action("fire", "Fire weapon", 0., 1.)
        .unwrap()
        .register_action("throttle", "Analog throttle", 0., 10.)
        .unwrap()
        .register_resource("test.edges@1", EdgeLog::default(), |_| Ok(()))
        .unwrap()
        .add_system(SystemDescriptor::new("track_edges"), |world, ctx| {
            let prev = world.previous_action("fire");
            let pressed = world.action_pressed(&ctx.input, "fire");
            let released = world.action_released(&ctx.input, "fire");
            world
                .resource_mut::<EdgeLog>()
                .unwrap()
                .entries
                .push((ctx.tick, prev, pressed, released));
            Ok(())
        })
        .unwrap();

    // Pure InputState helpers match EngineWorld edge rules.
    let prev_map = BTreeMap::from([("fire".to_owned(), 0.5_f32)]);
    assert!(actions(&[("fire", 0.51)]).pressed_since(&prev_map, "fire"));
    assert!(!actions(&[("fire", 0.5)]).pressed_since(&prev_map, "fire"));
    let held_map = BTreeMap::from([("fire".to_owned(), 1.0_f32)]);
    assert!(actions(&[("fire", 0.5)]).released_since(&held_map, "fire"));
    assert!(!actions(&[("fire", 0.51)]).released_since(&held_map, "fire"));

    let tape = [
        actions(&[("fire", 1.0), ("throttle", 4.0)]), // tick 0: 0.0 -> 1.0 (pressed)
        actions(&[("fire", 1.0), ("throttle", 4.0)]), // tick 1: 1.0 -> 1.0 (held)
        actions(&[("fire", 1.0), ("throttle", 2.0)]), // tick 2: 1.0 -> 1.0 (checkpoint right before here!)
        actions(&[("fire", 0.5)]),                    // tick 3: 1.0 -> 0.5 (released at <= 0.5)
        actions(&[("fire", 0.75)]),                   // tick 4: 0.5 -> 0.75 (pressed)
        actions(&[]),                                 // tick 5: 0.75 -> 0.0 (released)
        actions(&[]),                                 // tick 6: 0.0 -> 0.0 (idle)
    ];

    let mut continuous = builder.clone().build(empty_scene(), 42).unwrap();
    let mut split = builder.build(empty_scene(), 42).unwrap();

    for frame in &tape[..2] {
        continuous.step(frame.clone()).unwrap();
        split.step(frame.clone()).unwrap();
    }
    assert_eq!(split.world().previous_action("fire"), 1.0);
    assert_eq!(split.world().previous_action("throttle"), 4.0);

    // Checkpoint mid-hold, restore into a fresh engine, and verify held button does NOT re-trigger `pressed`.
    let cp = split.checkpoint().unwrap();
    let mut restored = split.restored_candidate(cp).unwrap();
    assert_eq!(restored.world().previous_action("fire"), 1.0);
    assert_eq!(restored.world().previous_action("throttle"), 4.0);

    for frame in &tape[2..] {
        continuous.step(frame.clone()).unwrap();
        restored.step(frame.clone()).unwrap();
    }

    let expected = vec![
        (0, 0.0, true, false),
        (1, 1.0, false, false),
        (2, 1.0, false, false),
        (3, 1.0, false, true),
        (4, 0.5, true, false),
        (5, 0.75, false, true),
        (6, 0.0, false, false),
    ];
    assert_eq!(
        continuous.world().resource::<EdgeLog>().unwrap().entries,
        expected
    );
    assert_eq!(
        restored.world().resource::<EdgeLog>().unwrap().entries,
        expected
    );
    assert!(restored.world().previous_actions().is_empty());
    assert_eq!(
        continuous.state_hash().unwrap(),
        restored.state_hash().unwrap()
    );
}

#[test]
fn issue_167_pause_preserves_previous_actions_without_false_edges() {
    let mut builder = EngineBuilder::new();
    builder
        .enable_player_controls("pause")
        .unwrap()
        .register_action("fire", "Fire", 0., 1.)
        .unwrap()
        .register_resource("test.edges@1", EdgeLog::default(), |_| Ok(()))
        .unwrap()
        .add_system(SystemDescriptor::new("track"), |world, ctx| {
            let entry = (
                ctx.tick,
                world.previous_action("fire"),
                world.action_pressed(&ctx.input, "fire"),
                world.action_released(&ctx.input, "fire"),
            );
            world.resource_mut::<EdgeLog>().unwrap().entries.push(entry);
            Ok(())
        })
        .unwrap();

    let mut engine = builder.build(empty_scene(), 1).unwrap();
    // Tick 0: press fire.
    engine.step(actions(&[("fire", 1.0)])).unwrap();
    // Pause (tick does not advance; previous_action("fire") must stay 1.0).
    engine.step(actions(&[("pause", 1.0)])).unwrap();
    engine.step(actions(&[])).unwrap();
    assert_eq!(engine.world().previous_action("fire"), 1.0);
    // Unpause while still holding fire -> must NOT re-fire `pressed`!
    engine
        .step(actions(&[("pause", 1.0), ("fire", 1.0)]))
        .unwrap();
    assert_eq!(
        engine.world().resource::<EdgeLog>().unwrap().entries,
        vec![(0, 0.0, true, false), (1, 1.0, false, false)]
    );
}

#[test]
fn issue_152_transform_only_patch_matches_per_tick_for_flat_parented_and_modifier_entities() {
    let mut builder = EngineBuilder::new();
    builder
        .register_action("step_kind", "Step kind", 0., 10.)
        .unwrap()
        .add_system(SystemDescriptor::new("animate"), |world, ctx| {
            match ctx.input.action("step_kind") as u32 {
                1 => {
                    // Pure transform updates on root (cascading to child + grandchild) and flat.
                    let root = world.get_mut::<Transform>(ROOT).unwrap();
                    root.translation[0] += 2.0;
                    root.rotation = [0.0, 0.0, 0.70710677, 0.70710677];
                    world.get_mut::<Transform>(FLAT).unwrap().translation[1] += 3.25;
                }
                2 => {
                    // Scale change on child cascades to grandchild; flat stays clean.
                    world.get_mut::<Transform>(CHILD).unwrap().scale = [2.0, 1.5, 1.0];
                }
                3 => {
                    // Mixed: transform change on ROOT + sprite change on FLAT.
                    world.get_mut::<Transform>(ROOT).unwrap().translation[2] -= 1.0;
                    world.get_mut::<Sprite>(FLAT).unwrap().tint = [0.5, 0.25, 0.75, 1.0];
                }
                _ => {}
            }
            Ok(())
        })
        .unwrap();

    // Verify with no presentation modifiers (zero-clone TransformPatch path).
    let mut dirty_plain = builder.clone().build(hierarchy_scene(), 3).unwrap();
    let mut full_plain = builder.clone().build(hierarchy_scene(), 3).unwrap();
    full_plain.set_presentation_mode(PresentationMode::PerTick);

    // Also verify with a RowLocal modifier that inspects `row.translation` and mutates `row.sprite`.
    builder
        .add_scoped_presentation_modifier(
            "test.row_local_flip@1",
            PresentationModifierScope::RowLocal,
            |_world, rows| {
                for row in rows {
                    if let Some(sprite) = row.sprite.as_mut()
                        && row.translation[0] > 0.5
                    {
                        sprite.flip_x ^= true;
                    }
                }
                Ok(())
            },
        )
        .unwrap();
    let mut dirty_mod = builder.clone().build(hierarchy_scene(), 3).unwrap();
    let mut full_mod = builder.build(hierarchy_scene(), 3).unwrap();
    full_mod.set_presentation_mode(PresentationMode::PerTick);

    for step_kind in [1.0, 2.0, 3.0, 1.0] {
        let input = actions(&[("step_kind", step_kind)]);
        dirty_plain.step(input.clone()).unwrap();
        full_plain.step(input.clone()).unwrap();
        assert_eq!(
            dirty_plain.presentation_ref(),
            full_plain.presentation_ref()
        );

        dirty_mod.step(input.clone()).unwrap();
        full_mod.step(input).unwrap();
        assert_eq!(dirty_mod.presentation_ref(), full_mod.presentation_ref());
    }
}
