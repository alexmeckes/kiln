use super::canvas::{
    BandSlice, MaskContext, QuadBlitSpec, blit_quad_band, clear_region_band, fill_rect_band,
};
use super::*;
use engine_core::EngineBuilder;
use engine_features::resolve_world_ui_layout;
use engine_features::{FeaturesPlugin, UI, UI_LAYOUT, UI_TEXT};
use serde_json::json;
const BUTTON: &str = "d2000000-0000-4000-8000-000000000001";
fn engine() -> engine_core::Engine {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin).unwrap();
    builder
        .register_action("confirm", "Confirm", 0., 1.)
        .unwrap();
    builder.register_action("back", "Back", 0., 1.).unwrap();
    builder.build(serde_json::from_value(json!({"schema_version":1,"id":"d2000000-0000-4000-8000-000000000099","label":"Native UI fixture","entities":{
        BUTTON:{"label":"Button","parent":null,"components":{
            UI:{"kind":"button","text":"Native button","rect":[8,8,180,48],"background":[0.1,0.2,0.3,0.8],"action":"confirm"},
            UI_LAYOUT:{"padding":[4,4,4,4]},UI_TEXT:{}
        }}
    }})).unwrap(),1).unwrap()
}

const DRAG_SOURCE: &str = "d2000000-0000-4000-8000-000000000020";
const DROP_TARGET: &str = "d2000000-0000-4000-8000-000000000021";

fn drag_engine() -> engine_core::Engine {
    engine()
        .edited_candidate(|world| {
            for (id, rect, declaration) in [
                (
                    DRAG_SOURCE,
                    [8, 75, 80, 40],
                    (
                        engine_features::UI_DRAG_SOURCE,
                        json!({"payload":{"kind":"fixture","value":"card"},"threshold":8}),
                    ),
                ),
                (
                    DROP_TARGET,
                    [180, 75, 100, 40],
                    (
                        engine_features::UI_DROP_TARGET,
                        json!({"accepts":["fixture"]}),
                    ),
                ),
            ] {
                world.spawn(
                    id,
                    engine_model::EntityDef {
                        label: "Drag surface".into(),
                        parent: None,
                        components: [
                            (UI.into(), json!({"kind":"panel","rect":rect})),
                            (declaration.0.into(), declaration.1),
                        ]
                        .into(),
                    },
                )?;
            }
            Ok(())
        })
        .unwrap()
}

fn drag_kinds(input: &InputState) -> Vec<&str> {
    input
        .messages
        .iter()
        .filter(|message| message.channel == engine_features::UI_DRAG_CHANNEL)
        .map(|message| message.payload["kind"].as_str().unwrap())
        .collect()
}

/// A drag in flight and more pending widget edits than the 23-message cap admits
/// beside a host channel; the capped frame, the capture reset and a full platform batch
/// (8 messages, 16 KiB) fill the 32-message lane exactly and step.
#[test]
fn capped_frame_with_a_drag_leaves_room_for_the_platform_batch() {
    let mut engine = drag_engine()
        .edited_candidate(|world| {
            for n in 0..30u32 {
                world.spawn(
                    &format!("d2000000-0000-4000-8000-0000000001{n:02}"),
                    engine_model::EntityDef {
                        label: "Text".into(),
                        parent: None,
                        components: [
                            (
                                UI.into(),
                                json!({"rect":[(n % 10) * 31, 125 + (n / 10) * 15, 30, 14]}),
                            ),
                            (
                                engine_features::UI_WIDGET.into(),
                                json!({"control":{"kind":"text_entry","initial":"","max_bytes":64}}),
                            ),
                            (UI_TEXT.into(), json!({})),
                        ]
                        .into(),
                    },
                )?;
            }
            Ok(())
        })
        .unwrap();
    let mut ui = NativeUi::new();
    ui.render(engine.world(), 320, 180).unwrap();
    for _ in 0..40 {
        ui.key("Tab", true, false, false);
        ui.text_input("x");
    }
    ui.pointer_move([20., 90.]);
    assert!(ui.pointer_button(true));
    ui.pointer_move([205., 90.]);
    let frame = ui.take_input_capped(engine.world(), 23, 40 * 1024).unwrap();
    let bytes = serde_json::to_vec(&frame.messages).unwrap().len();
    assert_eq!(frame.messages.len(), 23, "more than 23 were pending");
    assert!(bytes <= 40 * 1024, "{bytes}");
    assert!(!drag_kinds(&frame).is_empty(), "the drag rides first");
    let mut lane = vec![engine_core::input_contexts::capture_reset_message()];
    lane.extend((0..8).map(|n| engine_core::InputMessage {
        channel: "engine.platform@1".into(),
        entity: DRAG_SOURCE.into(),
        payload: json!({"pad": "p".repeat(1900), "n": n}),
    }));
    let mut full = frame.clone();
    full.messages.extend(lane);
    assert_eq!(full.messages.len(), 32);
    full.validate().expect("the full lane validates");
    engine.step(frame).expect("the capped frame steps");
}

#[test]
fn pointer_drag_threshold_and_ordered_delivery_are_read_only() {
    let mut engine = drag_engine();
    let checkpoint = engine.checkpoint().unwrap();
    let mut ui = NativeUi::new();
    ui.render(engine.world(), 320, 180).unwrap();
    ui.pointer_move([20., 90.]);
    assert!(ui.pointer_button(true));
    assert!(ui.pointer_captured());
    assert_eq!(ui.focused(), Some(DRAG_SOURCE));
    ui.pointer_move([23., 91.]);
    ui.pointer_button(false);
    assert!(ui.take_input(engine.world()).unwrap().messages.is_empty());
    ui.pointer_move([20., 90.]);
    ui.pointer_button(true);
    ui.pointer_move([205., 90.]);
    ui.pointer_button(false);
    let input = ui.take_input(engine.world()).unwrap();
    assert_eq!(drag_kinds(&input), ["start", "move", "drop"]);
    assert_eq!(input.messages[2].payload["target"], DROP_TARGET);
    assert!(input.actions.is_empty());
    assert!(!ui.pointer_captured());
    assert_eq!(engine.checkpoint().unwrap(), checkpoint);
    engine.step(input).unwrap();
    assert_eq!(
        engine
            .world()
            .resource::<engine_features::UiDragEvents>()
            .unwrap()
            .events
            .len(),
        3
    );
    assert!(ui.take_input(engine.world()).unwrap().messages.is_empty());
}

#[test]
fn touch_drag_keeps_one_pointer_and_cancellation_never_clicks() {
    let engine = drag_engine();
    let mut ui = NativeUi::new();
    ui.render(engine.world(), 320, 180).unwrap();
    assert!(ui.touch(1, TouchPhase::Started, [20., 90.]));
    assert_eq!(ui.focused(), Some(DRAG_SOURCE));
    assert!(ui.touch(2, TouchPhase::Started, [30., 90.]));
    ui.touch(2, TouchPhase::Moved, [205., 90.]);
    ui.touch(2, TouchPhase::Ended, [205., 90.]);
    assert!(ui.take_input(engine.world()).unwrap().messages.is_empty());
    ui.touch(1, TouchPhase::Moved, [205., 90.]);
    ui.touch(1, TouchPhase::Cancelled, [205., 90.]);
    let input = ui.take_input(engine.world()).unwrap();
    assert_eq!(drag_kinds(&input), ["start", "move", "cancel"]);
    assert!(input.actions.is_empty());
    assert!(!ui.touch(1, TouchPhase::Ended, [205., 90.]));
}

#[test]
fn drag_source_keyboard_focus_never_synthesizes_click_or_drag() {
    let engine = drag_engine();
    let before = engine.checkpoint().unwrap();
    let mut ui = NativeUi::new();
    ui.render(engine.world(), 320, 180).unwrap();
    assert!(ui.key("Tab", true, false, false));
    assert_eq!(ui.focused(), Some(BUTTON));
    assert!(ui.key("Tab", true, false, false));
    assert_eq!(ui.focused(), Some(DRAG_SOURCE));
    for code in ["Enter", "Space"] {
        assert!(ui.key(code, true, false, false));
        assert!(ui.key(code, false, false, false));
        assert!(ui.pulses.is_empty());
        let sample = ui.take_input(engine.world()).unwrap();
        assert!(sample.actions.is_empty());
        assert!(sample.messages.is_empty());
        assert!(!ui.pointer_captured());
    }
    assert_eq!(engine.checkpoint().unwrap(), before);
}

#[test]
fn focus_cancel_delivers_once_while_load_discards_old_device_observations() {
    let mut engine = drag_engine();
    let mut ui = NativeUi::new();
    ui.render(engine.world(), 320, 180).unwrap();
    ui.pointer_move([20., 90.]);
    ui.pointer_button(true);
    ui.pointer_move([205., 90.]);
    let started = ui.take_input(engine.world()).unwrap();
    assert_eq!(drag_kinds(&started), ["start", "move"]);
    engine.step(started).unwrap();
    ui.cancel_input();
    let input = ui.take_input(engine.world()).unwrap();
    assert_eq!(drag_kinds(&input), ["cancel"]);
    assert!(!ui.pointer_button(false));
    assert!(ui.take_input(engine.world()).unwrap().messages.is_empty());
    ui.pointer_move([20., 90.]);
    ui.pointer_button(true);
    ui.pointer_move([205., 90.]);
    ui.clear_input();
    assert!(ui.take_input(engine.world()).unwrap().messages.is_empty());
    assert!(!ui.pointer_captured());
}

#[test]
fn pointer_motion_coalesces_and_gesture_queue_stays_bounded() {
    let mut engine = drag_engine();
    let mut ui = NativeUi::new();
    ui.render(engine.world(), 320, 180).unwrap();
    for _ in 0..12 {
        ui.pointer_move([20., 90.]);
        ui.pointer_button(true);
        for x in 30..210 {
            ui.pointer_move([x as f32, 90.]);
        }
        ui.pointer_button(false);
    }
    let input = ui.take_input(engine.world()).unwrap();
    assert!(input.messages.len() <= 16);
    assert!(input.messages.len() >= 3);
    assert!(input.messages.chunks(3).all(|gesture| {
        gesture.len() == 3
            && gesture[0].payload["kind"] == "start"
            && gesture[1].payload["kind"] == "move"
            && gesture[2].payload["kind"] == "drop"
    }));
    engine.step(input).unwrap();
    ui.render(engine.world(), 320, 180).unwrap();
    ui.pointer_move([20., 90.]);
    ui.pointer_button(true);
    ui.pointer_move([205., 90.]);
    ui.pointer_button(false);
    let next = ui.take_input(engine.world()).unwrap();
    assert_eq!(drag_kinds(&next), ["start", "move", "drop"]);
    engine.step(next).unwrap();
    assert_eq!(
        engine
            .world()
            .resource::<engine_features::UiDragEvents>()
            .unwrap()
            .events
            .len(),
        3
    );
}

#[test]
fn source_recreation_before_tick_releases_native_drag_capture() {
    let mut engine = drag_engine();
    let mut ui = NativeUi::new();
    ui.render(engine.world(), 320, 180).unwrap();
    ui.pointer_move([20., 90.]);
    ui.pointer_button(true);
    ui.pointer_move([205., 90.]);
    let started = ui.take_input(engine.world()).unwrap();
    engine.step(started).unwrap();
    let mut recreated = engine
        .edited_candidate(|world| {
            world.despawn(DRAG_SOURCE)?;
            world.spawn(
                DRAG_SOURCE,
                engine_model::EntityDef {
                    label: "Replacement source".into(),
                    parent: None,
                    components: [
                        (UI.into(), json!({"kind":"panel","rect":[8,75,80,40]})),
                        (
                            engine_features::UI_DRAG_SOURCE.into(),
                            json!({"payload":{"kind":"fixture","value":"card"},"threshold":8}),
                        ),
                    ]
                    .into(),
                },
            )?;
            Ok(())
        })
        .unwrap();
    let input = ui.take_input(recreated.world()).unwrap();
    assert!(!ui.pointer_captured());
    assert!(!ui.pointer_button(false));
    recreated.step(input).unwrap();
    assert!(
        recreated
            .world()
            .resource::<engine_features::UiDragEvents>()
            .unwrap()
            .events
            .is_empty()
    );
}
#[test]
fn nested_modal_focus_restores_and_blocks_background_capture() {
    const OUTER: &str = "d2000000-0000-4000-8000-000000000010";
    const INNER: &str = "d2000000-0000-4000-8000-000000000011";
    let engine = engine().edited_candidate(|world| {
        for (id, parent, x) in [(OUTER, None, 200), (INNER, Some(OUTER), 0)] {
            world.spawn(id, engine_model::EntityDef {
                label: "Modal".into(), parent: None,
                components: [
                    (UI.into(), json!({"kind":"button","text":"Modal","rect":[x,70,100,40],"action":"confirm"})),
                    (UI_LAYOUT.into(), json!({"parent":parent})),
                    (engine_features::UI_FOCUS_SCOPE.into(), json!({"active":false,"default_focus":id})),
                ].into(),
            })?;
        }
        Ok(())
    }).unwrap();
    let mut ui = NativeUi::new();
    ui.render(engine.world(), 400, 240).unwrap();
    ui.key("Tab", true, false, false);
    assert_eq!(ui.focused(), Some(BUTTON));
    ui.pointer_move([30., 20.]);
    ui.pointer_button(true);
    ui.pointer_button(false);
    let outer = engine
        .edited_candidate(|world| {
            world
                .get_mut::<engine_features::UiFocusScope>(OUTER)
                .unwrap()
                .active = true;
            Ok(())
        })
        .unwrap();
    assert!(ui.take_input(outer.world()).unwrap().actions.is_empty());
    assert_eq!(ui.focused(), Some(OUTER));
    ui.render(outer.world(), 400, 240).unwrap();
    assert!(ui.pointer_button(true));
    assert_eq!(ui.focused(), Some(OUTER));
    assert!(ui.key("Escape", true, false, false));
    assert_eq!(ui.focused(), Some(OUTER));
    let inner = outer
        .edited_candidate(|world| {
            world
                .get_mut::<engine_features::UiFocusScope>(INNER)
                .unwrap()
                .active = true;
            Ok(())
        })
        .unwrap();
    ui.render(inner.world(), 400, 240).unwrap();
    assert_eq!(ui.focused(), Some(INNER));
    ui.render(outer.world(), 400, 240).unwrap();
    assert_eq!(ui.focused(), Some(OUTER));
    ui.render(engine.world(), 400, 240).unwrap();
    assert_eq!(ui.focused(), Some(BUTTON));
    ui.clear_input();
    ui.render(outer.world(), 400, 240).unwrap();
    ui.render(engine.world(), 400, 240).unwrap();
    assert_eq!(ui.focused(), None);
}

const BACK_MODAL: &str = "d2000000-0000-4000-8000-000000000030";

fn back_modal(
    engine: &engine_core::Engine,
    scope: serde_json::Value,
    drag: bool,
) -> engine_core::Engine {
    engine
        .edited_candidate(|world| {
            world.spawn(
                BACK_MODAL,
                engine_model::EntityDef {
                    label: "Back modal".into(),
                    parent: None,
                    components: [
                        (UI.into(), if drag { json!({"kind":"panel","rect":[0,0,320,180]}) } else { json!({"kind":"button","text":"Modal","rect":[0,0,320,180],"action":"confirm"}) }),
                        (engine_features::UI_FOCUS_SCOPE.into(), scope),
                    ]
                    .into(),
                },
            )?;
            if drag {
                for (id, rect, declaration) in [
                    (DRAG_SOURCE, [8, 75, 80, 40], (engine_features::UI_DRAG_SOURCE, json!({"payload":{"kind":"fixture","value":"card"},"threshold":8}))),
                    (DROP_TARGET, [180, 75, 100, 40], (engine_features::UI_DROP_TARGET, json!({"accepts":["fixture"]}))),
                ] {
                    world.spawn(
                        id,
                        engine_model::EntityDef {
                            label: "Drag surface".into(),
                            parent: None,
                            components: [
                                (UI.into(), json!({"kind":"panel","rect":rect})),
                                (UI_LAYOUT.into(), json!({"parent":BACK_MODAL})),
                                (declaration.0.into(), declaration.1),
                            ]
                            .into(),
                        },
                    )?;
                }
            }
            Ok(())
        })
        .unwrap()
}

fn esc(ui: &mut NativeUi) -> bool {
    let down = ui.key("Escape", true, false, false);
    ui.key("Escape", false, false, false) && down
}

#[test]
fn modal_back_pulses_its_action_for_one_tick_and_clear_drops_it() {
    let modal = back_modal(&engine(), json!({"back_action":"back"}), false);
    let mut ui = NativeUi::new();
    ui.render(modal.world(), 400, 240).unwrap();
    assert!(esc(&mut ui));
    assert_eq!(ui.take_input(modal.world()).unwrap().actions["back"], 1.);
    assert!(
        !ui.take_input(modal.world())
            .unwrap()
            .actions
            .contains_key("back")
    );
    assert!(ui.key("Escape", true, true, false));
    assert!(ui.key("Escape", false, false, false));
    assert!(
        !ui.take_input(modal.world())
            .unwrap()
            .actions
            .contains_key("back")
    );
    assert!(ui.key("Escape", true, false, false));
    ui.clear_input();
    assert!(
        !ui.take_input(modal.world())
            .unwrap()
            .actions
            .contains_key("back")
    );
}

#[test]
fn modal_back_with_focused_control_pulses_and_keeps_focus() {
    let modal = back_modal(
        &engine(),
        json!({"back_action":"back","default_focus":BACK_MODAL}),
        false,
    );
    let mut ui = NativeUi::new();
    ui.render(modal.world(), 400, 240).unwrap();
    assert_eq!(ui.focused(), Some(BACK_MODAL));
    assert!(esc(&mut ui));
    assert_eq!(ui.focused(), Some(BACK_MODAL));
    assert_eq!(ui.take_input(modal.world()).unwrap().actions["back"], 1.);
}

#[test]
fn modal_back_never_pulses_for_a_captured_drag_or_a_modal_without_back_action() {
    let modal = back_modal(&engine(), json!({"back_action":"back"}), true);
    let mut ui = NativeUi::new();
    ui.render(modal.world(), 320, 180).unwrap();
    ui.pointer_move([20., 90.]);
    ui.pointer_button(true);
    ui.pointer_move([205., 90.]);
    let started = ui.take_input(modal.world()).unwrap();
    assert!(drag_kinds(&started).contains(&"start"));
    assert!(ui.drag.captured());
    assert!(esc(&mut ui));
    let input = ui.take_input(modal.world()).unwrap();
    assert!(drag_kinds(&input).contains(&"cancel"));
    assert!(!input.actions.contains_key("back"));
    let plain = back_modal(&engine(), json!({}), false);
    ui.render(plain.world(), 400, 240).unwrap();
    assert!(esc(&mut ui));
    assert!(ui.take_input(plain.world()).unwrap().actions.is_empty());
}

#[test]
fn modal_back_is_dropped_when_the_modal_changes_and_works_before_a_repaint() {
    let base = engine();
    let modal = back_modal(&base, json!({"back_action":"back"}), false);
    let mut ui = NativeUi::new();
    ui.render(modal.world(), 400, 240).unwrap();
    assert!(esc(&mut ui));
    let closed = modal
        .edited_candidate(|world| {
            world
                .get_mut::<engine_features::UiFocusScope>(BACK_MODAL)
                .unwrap()
                .active = false;
            Ok(())
        })
        .unwrap();
    assert!(
        !ui.take_input(closed.world())
            .unwrap()
            .actions
            .contains_key("back")
    );
    assert!(!ui.modal_active());
    ui.render(modal.world(), 400, 240).unwrap();
    assert!(esc(&mut ui));
    let replaced = modal
        .edited_candidate(|world| {
            world.despawn(BACK_MODAL)?;
            world.spawn(
                BACK_MODAL,
                engine_model::EntityDef {
                    label: "Back modal".into(),
                    parent: None,
                    components: [
                        (UI.into(), json!({"kind":"button","text":"Modal","rect":[0,0,320,180],"action":"confirm"})),
                        (engine_features::UI_FOCUS_SCOPE.into(), json!({"back_action":"back"})),
                    ]
                    .into(),
                },
            )?;
            Ok(())
        })
        .unwrap();
    assert!(
        !ui.take_input(replaced.world())
            .unwrap()
            .actions
            .contains_key("back")
    );
    // The modal became active in a take_input with no paint after it.
    let mut ui = NativeUi::new();
    ui.render(base.world(), 400, 240).unwrap();
    ui.take_input(modal.world()).unwrap();
    assert!(esc(&mut ui));
    assert_eq!(ui.take_input(modal.world()).unwrap().actions["back"], 1.);
}

#[test]
fn touch_cancel_reset_and_release_do_not_retarget_or_replay_clicks() {
    let engine = engine();
    let mut ui = NativeUi::new();
    ui.render(engine.world(), 320, 180).unwrap();
    assert!(ui.touch(1, TouchPhase::Started, [20., 20.]));
    assert!(!ui.touch(2, TouchPhase::Started, [20., 20.]));
    assert!(ui.touch(1, TouchPhase::Cancelled, [20., 20.]));
    assert!(ui.take_input(engine.world()).unwrap().actions.is_empty());
    assert!(!ui.touch(1, TouchPhase::Ended, [20., 20.]));
    ui.touch(3, TouchPhase::Started, [20., 20.]);
    ui.clear_input();
    assert!(!ui.touch(3, TouchPhase::Moved, [30., 20.]));
    assert!(!ui.touch(3, TouchPhase::Ended, [30., 20.]));
    assert!(ui.take_input(engine.world()).unwrap().actions.is_empty());
    ui.touch(4, TouchPhase::Started, [20., 20.]);
    ui.touch(4, TouchPhase::Ended, [20., 20.]);
    assert_eq!(
        ui.take_input(engine.world()).unwrap().actions["confirm"],
        1.
    );
    assert!(ui.take_input(engine.world()).unwrap().actions.is_empty());
}

#[test]
fn simultaneous_touch_controls_keep_independent_ownership() {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin).unwrap();
    builder.register_action("left", "Left", 0., 1.).unwrap();
    builder.register_action("right", "Right", 0., 1.).unwrap();
    let second = "d2000000-0000-4000-8000-000000000002";
    let scene = serde_json::from_value(json!({"schema_version":1,
        "id":"d2000000-0000-4000-8000-000000000099","label":"Touch fixture","entities":{
        BUTTON:{"label":"Left","parent":null,"components":{
            UI:{"kind":"button","rect":[0,0,100,100]},
            engine_features::UI_CONTROL:{"kind":"hold","action":"left"}}},
        second:{"label":"Right","parent":null,"components":{
            UI:{"kind":"button","rect":[120,0,100,100]},
            engine_features::UI_CONTROL:{"kind":"hold","action":"right"}}}
    }}))
    .unwrap();
    let engine = builder.build(scene, 1).unwrap();
    let mut ui = NativeUi::new();
    ui.render(engine.world(), 320, 180).unwrap();
    assert!(ui.touch(1, TouchPhase::Started, [20., 20.]));
    assert!(ui.touch(2, TouchPhase::Started, [140., 20.]));
    let sample = ui.take_input(engine.world()).unwrap();
    assert_eq!(sample.actions["left"], 1.);
    assert_eq!(sample.actions["right"], 1.);
    ui.touch(1, TouchPhase::Cancelled, [20., 20.]);
    let sample = ui.take_input(engine.world()).unwrap();
    assert_eq!(sample.actions.get("left").copied().unwrap_or(0.), 0.);
    assert_eq!(sample.actions["right"], 1.);
    ui.touch(2, TouchPhase::Ended, [20., 20.]);
    assert!(
        ui.take_input(engine.world())
            .unwrap()
            .actions
            .values()
            .all(|v| *v == 0.)
    );
}

#[test]
fn shared_report_pixels_focus_and_one_sample_click_are_read_only() {
    let engine = engine();
    let checkpoint = engine.checkpoint().unwrap();
    let mut ui = NativeUi::new();
    let frame = ui.render(engine.world(), 320, 180).unwrap();
    assert_eq!(
        frame.layout,
        resolve_world_ui_layout(
            engine.world(),
            &UiLayoutRequest {
                device: None,
                viewport: [320., 180.],
                scroll: BTreeMap::new()
            }
        )
        .unwrap()
    );
    assert!(
        frame
            .rgba
            .as_chunks::<4>()
            .0
            .iter()
            .any(|pixel| pixel[0] > 200 && pixel[3] > 200)
    );
    assert!(ui.key("Tab", true, false, false));
    assert_eq!(ui.focused(), Some(BUTTON));
    ui.key("Enter", true, false, false);
    ui.key("Enter", true, true, false);
    assert_eq!(
        ui.take_input(engine.world()).unwrap().actions["confirm"],
        1.
    );
    assert!(ui.take_input(engine.world()).unwrap().actions.is_empty());
    ui.pointer_move([30., 20.]);
    assert!(ui.pointer_button(true));
    assert!(ui.pointer_button(false));
    assert_eq!(
        ui.take_input(engine.world()).unwrap().actions["confirm"],
        1.
    );
    ui.clear_input();
    assert!(ui.take_input(engine.world()).unwrap().actions.is_empty());
    assert_eq!(engine.checkpoint().unwrap(), checkpoint);
}
#[test]
fn progress_fill_paints_shared_rectangle_without_changing_checkpoint() {
    let engine = engine()
        .edited_candidate(|world| {
            let ui = world.get_mut::<UiElement>(BUTTON).unwrap();
            ui.text.clear();
            ui.background = [0., 0., 1., 1.];
            world.insert(
                BUTTON,
                UiState {
                    text: String::new(),
                    visible: true,
                },
            )?;
            world.insert(
                BUTTON,
                engine_features::UiProgress {
                    value: 0.5,
                    color: [1., 0., 0., 1.],
                    ..Default::default()
                },
            )?;
            Ok(())
        })
        .unwrap();
    let before = engine.checkpoint().unwrap();
    let mut ui = NativeUi::new();
    let frame = ui.render(engine.world(), 320, 180).unwrap();
    let pixel = |x: usize, y: usize| &frame.rgba[(y * 320 + x) * 4..(y * 320 + x) * 4 + 4];
    assert_eq!(pixel(20, 20), [255, 0, 0, 255]);
    assert_eq!(pixel(120, 20), [0, 0, 255, 255]);
    assert_eq!(engine.checkpoint().unwrap(), before);
}

#[test]
fn pixels_and_hits_share_clipping_and_overlay_has_hard_bounds() {
    let engine = engine();
    let mut ui = NativeUi::new();
    let frame = ui.render(engine.world(), 80, 40).unwrap();
    assert_eq!(frame.layout.elements[BUTTON].clip, [8., 8., 72., 32.]);
    assert_eq!(&frame.rgba[..4], &[0, 0, 0, 0]);
    ui.pointer_move([100., 20.]);
    assert!(!ui.pointer_button(true));
    assert!(ui.render(engine.world(), 4097, 10).is_err());
    assert!(ui.render(engine.world(), 4096, 4096).is_err());
}

#[test]
fn wheel_and_page_events_accumulate_before_repainting() {
    let engine = engine()
        .edited_candidate(|world| {
            *world.get_mut::<UiLayout>(BUTTON).unwrap() = serde_json::from_value(json!({
                "direction":"column","overflow":"scroll"
            }))
            .unwrap();
            world.spawn(
                "d2000000-0000-4000-8000-000000000002",
                engine_model::EntityDef {
                    label: "Tall scroll content".into(),
                    parent: None,
                    components: [
                        (UI.into(), json!({"kind":"panel","rect":[0,0,160,400]})),
                        (UI_LAYOUT.into(), json!({"parent":BUTTON})),
                    ]
                    .into(),
                },
            )?;
            Ok(())
        })
        .unwrap();
    let mut ui = NativeUi::new();
    ui.render(engine.world(), 320, 180).unwrap();
    ui.pointer_move([30., 20.]);
    assert!(ui.scroll([0., 10.]));
    assert!(ui.scroll([0., 15.]));
    assert_eq!(ui.scroll[BUTTON], [0., 25.]);
    assert_eq!(
        ui.render(engine.world(), 320, 180).unwrap().layout.elements[BUTTON].scroll,
        [0., 25.]
    );
    assert!(ui.key("Tab", true, false, false));
    assert!(ui.key("PageDown", true, false, false));
    assert!(ui.key("PageDown", true, true, false));
    let expected = 25. + ui.nodes[BUTTON].resolved.rect[3] * 1.6;
    assert!((ui.scroll[BUTTON][1] - expected).abs() < 0.001);
    ui.render(engine.world(), 320, 180).unwrap();
    assert!((ui.frame.layout.elements[BUTTON].scroll[1] - expected).abs() < 0.001);
    assert!(ui.key("Home", true, false, false));
    assert_eq!(ui.scroll[BUTTON], [0., 0.]);
}

#[test]
fn removed_scroll_container_discards_stale_offsets_and_capture_before_paint() {
    const CONTENT: &str = "d2000000-0000-4000-8000-000000000002";
    let engine = engine()
        .edited_candidate(|world| {
            *world.get_mut::<UiLayout>(BUTTON).unwrap() = serde_json::from_value(json!({
                "direction":"column","overflow":"scroll"
            }))
            .unwrap();
            world.spawn(
                CONTENT,
                engine_model::EntityDef {
                    label: "Tall scroll content".into(),
                    parent: None,
                    components: [
                        (UI.into(), json!({"kind":"panel","rect":[0,0,160,400]})),
                        (UI_LAYOUT.into(), json!({"parent":BUTTON})),
                    ]
                    .into(),
                },
            )?;
            Ok(())
        })
        .unwrap();
    let mut ui = NativeUi::new();
    ui.render(engine.world(), 320, 180).unwrap();
    ui.pointer_move([30., 20.]);
    assert!(ui.scroll([0., 25.]));
    assert_eq!(ui.scroll[BUTTON], [0., 25.]);
    assert!(ui.pointer_button(true));
    assert!(ui.pointer_button(false));
    assert!(ui.pointer_button(true));
    assert!(ui.pointer_captured());
    assert!(ui.pulses.contains(BUTTON));
    let removed = engine
        .edited_candidate(|world| {
            world.despawn(CONTENT)?;
            world.despawn(BUTTON)?;
            Ok(())
        })
        .unwrap();
    // No intervening render: stale device scroll must not enter the fresh
    // layout request, and the deleted button cannot retain its queued click.
    let input = ui.take_input(removed.world()).unwrap();
    assert!(input.actions.is_empty());
    assert!(!ui.pointer_captured());
    assert!(ui.pulses.is_empty());
    assert!(ui.pending_controls.is_empty());
    assert_eq!(ui.focused(), None);
}

#[test]
fn stale_click_does_not_reach_recreated_entity_before_next_paint() {
    let engine = engine();
    let mut ui = NativeUi::new();
    ui.render(engine.world(), 320, 180).unwrap();
    ui.pointer_move([30., 20.]);
    ui.pointer_button(true);
    ui.pointer_button(false);
    let replacement = engine_model::EntityDef {
        label: "Replacement button".into(),
        parent: None,
        components: [(
            UI.into(),
            json!({"kind":"button","text":"Replacement","rect":[8,8,180,48],"action":"confirm"}),
        )]
        .into(),
    };
    let changed = engine
        .edited_candidate(|world| {
            world.despawn(BUTTON)?;
            world.spawn(BUTTON, replacement)?;
            Ok(())
        })
        .unwrap();
    assert!(ui.take_input(changed.world()).unwrap().actions.is_empty());
    assert!(!ui.pointer_captured());
}

#[test]
fn hidden_control_cancels_a_queued_click_without_redraw() {
    let engine = engine();
    let mut ui = NativeUi::new();
    ui.render(engine.world(), 320, 180).unwrap();
    ui.pointer_move([30., 20.]);
    ui.pointer_button(true);
    ui.pointer_button(false);
    let changed = engine
        .edited_candidate(|world| {
            world.get_mut::<UiState>(BUTTON).unwrap().visible = false;
            Ok(())
        })
        .unwrap();
    assert!(ui.take_input(changed.world()).unwrap().actions.is_empty());
}

#[test]
fn steady_state_cache_and_in_place_rgba_reuse_avoid_reallocs() {
    let mut ui = NativeUi::new();
    let images = NativeUiImages::default();
    let projections = engine_features::UiWorldProjections::default();

    // 1) Zero-UI scene hits the O(1) blank-frame fast path with stable RGBA backing pointer.
    let empty_scene = engine_model::Scene {
        schema_version: 1,
        id: "55000000-0000-4000-8000-000000000001".into(),
        label: "Empty UI".into(),
        entities: BTreeMap::new(),
    };
    let empty_engine = engine_core::EngineBuilder::new()
        .build(empty_scene, 1)
        .unwrap();
    let f0 = ui
        .render_with_projected_images(empty_engine.world(), 120, 80, &images, &projections)
        .unwrap();
    let empty_ptr = f0.rgba.as_ptr();
    let empty_key = f0.paint_key;
    let f1 = ui
        .render_with_projected_images(empty_engine.world(), 120, 80, &images, &projections)
        .unwrap();
    assert_eq!(f1.rgba.as_ptr(), empty_ptr);
    assert_eq!(f1.paint_key, empty_key);
    assert!(
        ui.take_input(empty_engine.world())
            .unwrap()
            .actions
            .is_empty()
    );

    // 2) UI scene with cached world key reuses layout/frame on identical key, invalidates on
    // key bump, and reuses the same RGBA Vec allocation in-place when text repaints.
    let base = engine();
    let f2 = ui
        .render_with_projected_images_cached(base.world(), 320, 200, &images, &projections, 1)
        .unwrap();
    let ptr_before = f2.rgba.as_ptr();
    let key_before = f2.paint_key;
    let f3 = ui
        .render_with_projected_images_cached(base.world(), 320, 200, &images, &projections, 1)
        .unwrap();
    assert_eq!(f3.paint_key, key_before);
    assert_eq!(f3.rgba.as_ptr(), ptr_before);

    // Mutate text + bump world_cache_key: repaints into the exact same RGBA Vec allocation!
    let updated = base
        .edited_candidate(|world| {
            world.get_mut::<UiElement>(BUTTON).unwrap().text = "Changed Score 999".into();
            Ok(())
        })
        .unwrap();
    let f4 = ui
        .render_with_projected_images_cached(updated.world(), 320, 200, &images, &projections, 2)
        .unwrap();
    assert_ne!(f4.paint_key, key_before);
    assert_eq!(f4.rgba.as_ptr(), ptr_before);
}

#[test]
fn parallel_canvas_rasterization_matches_sequential_bit_exact() {
    const W: u32 = 512;
    const H: u32 = 256;
    let row_stride = W as usize * 4;
    let pixel_bytes = W as usize * H as usize * 4;

    // 1) Parallel full-buffer clear.
    let mut cleared = vec![0xA5_u8; pixel_bytes];
    clear_rgba_buffer(&mut cleared);
    assert!(cleared.iter().all(|&b| b == 0));

    // Seed deterministic non-uniform background to verify alpha blending parity.
    let mut seed_buf = vec![0_u8; pixel_bytes];
    for (idx, px) in seed_buf.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        px[0] = ((idx * 37) % 256) as u8;
        px[1] = ((idx * 73 + 11) % 256) as u8;
        px[2] = ((idx * 19 + 41) % 256) as u8;
        px[3] = ((idx * 53 + 97) % 256) as u8;
    }

    let options = RasterOptions::default();
    let rect = [10.25_f32, 8.5, 480.5, 232.25];
    let clip = [0.0_f32, 0.0, W as f32, H as f32];
    let mask = engine_features::UiResolvedMask {
        rect: [24.0, 16.0, 448.0, 216.0],
        shape: engine_features::UiMask::RoundedRect { radius: 18.0 },
    };
    let masks = [mask];

    // 2) Rect fills: opaque, alpha-blended, and masked.
    for &(color, use_mask) in &[
        ([0.85_f32, 0.35, 0.2, 1.0], false),
        ([0.2, 0.65, 0.9, 0.55], false),
        ([0.95, 0.85, 0.15, 0.7], true),
    ] {
        let mut par_buf = seed_buf.clone();
        let mut seq_buf = seed_buf.clone();
        let active_masks: &[engine_features::UiResolvedMask] = if use_mask { &masks } else { &[] };
        let mut canvas = Canvas {
            width: W,
            height: H,
            pixels: &mut par_buf,
            masks: active_masks,
            raster: Raster {
                scale: 1.0,
                options: &options,
            },
            dirty_clip: None,
        };
        canvas.rect(rect, clip, color);

        let [x, y, end_x, end_y] = canvas.bounds(rect, clip);
        let x0 = rect[0].max(clip[0]);
        let x1 = (rect[0] + rect[2]).min(clip[0] + clip[2]);
        let y0 = rect[1].max(clip[1]);
        let y1 = (rect[1] + rect[3]).min(clip[1] + clip[3]);
        fill_rect_band(
            BandSlice {
                band: &mut seq_buf[(y as usize * row_stride)..(end_y as usize * row_stride)],
                row_stride,
                start_y: y,
                left: x,
                right: end_x,
            },
            [x0, x1, y0, y1],
            color,
            MaskContext {
                masks: active_masks,
                scale: 1.0,
            },
        );
        assert_eq!(
            par_buf, seq_buf,
            "parallel rect mismatch (alpha={}, masked={use_mask})",
            color[3]
        );
    }

    // 3) Clear region (masked).
    {
        let mut par_buf = seed_buf.clone();
        let mut seq_buf = seed_buf.clone();
        let mut canvas = Canvas {
            width: W,
            height: H,
            pixels: &mut par_buf,
            masks: &masks,
            raster: Raster {
                scale: 1.0,
                options: &options,
            },
            dirty_clip: None,
        };
        canvas.clear_region(rect, clip);

        let left = rect[0].max(clip[0]).max(0.).floor() as u32;
        let top = rect[1].max(clip[1]).max(0.).floor() as u32;
        let right = (rect[0] + rect[2])
            .min(clip[0] + clip[2])
            .min(W as f32)
            .max(0.)
            .ceil() as u32;
        let bottom = (rect[1] + rect[3])
            .min(clip[1] + clip[3])
            .min(H as f32)
            .max(0.)
            .ceil() as u32;
        clear_region_band(
            BandSlice {
                band: &mut seq_buf[(top as usize * row_stride)..(bottom as usize * row_stride)],
                row_stride,
                start_y: top,
                left,
                right,
            },
            rect,
            clip,
            MaskContext {
                masks: &masks,
                scale: 1.0,
            },
        );
        assert_eq!(par_buf, seq_buf, "parallel clear_region mismatch");
    }

    // 4) Blit quad: nearest & bilinear, textured & solid, masked & unmasked.
    let mut tex_rgba = vec![0_u8; 64 * 64 * 4];
    for (i, px) in tex_rgba.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        px[0] = ((i * 13) % 256) as u8;
        px[1] = ((i * 29 + 5) % 256) as u8;
        px[2] = ((i * 47 + 17) % 256) as u8;
        px[3] = if i % 11 == 0 {
            0
        } else {
            ((i * 31 + 128) % 256) as u8
        };
    }
    let image = NativeUiImage {
        width: 64,
        height: 64,
        rgba: tex_rgba,
    };
    let source = [0.0_f32, 0.0, 64.0, 64.0];
    let tint = [0.9_f32, 0.75, 0.6, 0.85];
    for &(linear, solid, use_mask) in &[
        (false, false, false),
        (true, false, false),
        (false, true, false),
        (true, true, true),
    ] {
        let mut par_buf = seed_buf.clone();
        let mut seq_buf = seed_buf.clone();
        let active_masks: &[engine_features::UiResolvedMask] = if use_mask { &masks } else { &[] };
        let mut canvas = Canvas {
            width: W,
            height: H,
            pixels: &mut par_buf,
            masks: active_masks,
            raster: Raster {
                scale: 1.0,
                options: &options,
            },
            dirty_clip: None,
        };
        let quad = QuadBlitSpec {
            image: &image,
            source,
            rect,
            tint,
            linear,
            solid,
        };
        canvas.blit_quad(quad, clip);

        let [x, y, ex, ey] = canvas.bounds(rect, clip);
        let x0 = rect[0].max(clip[0]);
        let x1 = (rect[0] + rect[2]).min(clip[0] + clip[2]);
        let y0 = rect[1].max(clip[1]);
        let y1 = (rect[1] + rect[3]).min(clip[1] + clip[3]);
        blit_quad_band(
            BandSlice {
                band: &mut seq_buf[(y as usize * row_stride)..(ey as usize * row_stride)],
                row_stride,
                start_y: y,
                left: x,
                right: ex,
            },
            [x0, x1, y0, y1],
            quad,
            MaskContext {
                masks: active_masks,
                scale: 1.0,
            },
        );
        assert_eq!(
            par_buf, seq_buf,
            "parallel blit_quad mismatch (linear={linear}, solid={solid}, masked={use_mask})"
        );
    }
}

/// The default focus outline's color in either painter.
const OUTLINE: [f32; 4] = [0.3, 0.8, 1., 1.];

/// Whether the CPU raster and the GPU painter draw the default focus outline, which
/// both painters must agree on. `key` drives the CPU frame through the steady cache.
fn outlines(ui: &mut NativeUi, engine: &engine_core::Engine, left_edge: [usize; 2]) -> bool {
    let (images, projections) = Default::default();
    let frame = ui
        .render_with_projected_images_cached(engine.world(), 320, 180, &images, &projections, 1)
        .unwrap();
    let offset = (left_edge[1] * 320 + left_edge[0]) * 4;
    let cpu = frame.rgba[offset..offset + 4] == [77, 204, 255, 255];
    let gpu = ui
        .emit_gpu_draw_list_cached(engine.world(), 320, 180, &images, &projections, Some(1))
        .unwrap()
        .quads
        .iter()
        .any(|quad| quad.border_width > 0. && quad.border_color == OUTLINE);
    assert_eq!(cpu, gpu, "painters disagree");
    cpu
}

#[test]
fn press_focuses_without_an_outline_until_a_key_uses_focus() {
    let engine = engine();
    let mut ui = NativeUi::new();
    let edge = [8, 30];
    assert!(!outlines(&mut ui, &engine, edge));
    ui.pointer_move([30., 20.]);
    ui.pointer_button(true);
    ui.pointer_button(false);
    assert_eq!(ui.focused(), Some(BUTTON));
    assert!(!outlines(&mut ui, &engine, edge));
    ui.key("Tab", true, false, false);
    assert!(outlines(&mut ui, &engine, edge));
    ui.touch(1, TouchPhase::Started, [30., 20.]);
    ui.touch(1, TouchPhase::Ended, [30., 20.]);
    assert_eq!(ui.focused(), Some(BUTTON));
    assert!(!outlines(&mut ui, &engine, edge));
    ui.key("Enter", true, false, false);
    assert!(outlines(&mut ui, &engine, edge));
    // A press on empty surface clears focus; the next default or restored focus stays quiet.
    ui.pointer_move([300., 170.]);
    ui.pointer_button(true);
    assert_eq!(ui.focused(), None);
    assert!(!outlines(&mut ui, &engine, edge));
}

#[test]
fn visibility_change_alone_repaints_incrementally() {
    let engine = engine();
    let mut ui = NativeUi::new();
    ui.render(engine.world(), 320, 180).unwrap();
    ui.pointer_move([30., 20.]);
    ui.pointer_button(true);
    ui.pointer_button(false);
    let pressed = ui.render(engine.world(), 320, 180).unwrap().rgba.clone();
    ui.key("Tab", true, false, false);
    assert_eq!(ui.focused(), Some(BUTTON), "only visibility changes");
    let keyed = ui.render(engine.world(), 320, 180).unwrap().rgba.clone();
    assert_ne!(pressed, keyed);
    assert!(ui.last_dirty_rects().is_some_and(|rects| !rects.is_empty()));
    ui.pointer_button(true);
    ui.pointer_button(false);
    assert_eq!(ui.render(engine.world(), 320, 180).unwrap().rgba, pressed);
    assert!(ui.last_dirty_rects().is_some_and(|rects| !rects.is_empty()));
}

#[test]
fn modal_default_focus_paints_nothing_before_a_key_or_after_a_reset() {
    let engine = engine()
        .edited_candidate(|world| {
            world.insert(
                BUTTON,
                engine_features::UiFocusScope {
                    active: true,
                    modal: true,
                    order: 0,
                    default_focus: Some(BUTTON.into()),
                    back_action: None,
                },
            )
        })
        .unwrap();
    let mut ui = NativeUi::new();
    let edge = [8, 30];
    assert!(!outlines(&mut ui, &engine, edge));
    assert_eq!(ui.focused(), Some(BUTTON));
    ui.key("ArrowDown", true, false, false);
    assert!(outlines(&mut ui, &engine, edge));
    ui.clear_input();
    assert!(!outlines(&mut ui, &engine, edge));
    assert_eq!(ui.focused(), Some(BUTTON));
}

#[test]
fn styled_button_takes_its_focused_paint_only_after_a_key() {
    let engine = engine()
        .edited_candidate(|world| {
            world.insert(
                BUTTON,
                engine_features::UiStyle {
                    overrides: engine_features::UiStyleRule {
                        focused: engine_features::UiPaint {
                            background: Some([1., 1., 0., 1.]),
                            ..Default::default()
                        },
                        ..Default::default()
                    },
                    ..Default::default()
                },
            )
        })
        .unwrap();
    let mut ui = NativeUi::new();
    let pixel = |ui: &mut NativeUi| {
        let frame = ui.render(engine.world(), 320, 180).unwrap();
        frame.rgba[(10 * 320 + 100) * 4..][..4] == [255, 255, 0, 255]
    };
    assert!(!pixel(&mut ui));
    // The pointer rests away from the button, so only focus or press could restyle it.
    ui.touch(1, TouchPhase::Started, [30., 20.]);
    ui.touch(1, TouchPhase::Ended, [30., 20.]);
    assert_eq!(ui.focused(), Some(BUTTON));
    assert!(!pixel(&mut ui));
    ui.key("Tab", true, false, false);
    assert!(pixel(&mut ui));
}

#[test]
fn a_pressed_text_input_paints_as_focused() {
    let engine = engine()
        .edited_candidate(|world| {
            world.get_mut::<UiElement>(BUTTON).unwrap().action = None;
            world.insert(
                BUTTON,
                serde_json::from_value::<engine_features::UiWidget>(
                    json!({"control":{"kind":"text_entry","initial":"","max_bytes":8}}),
                )
                .map_err(|error| error.to_string())?,
            )
        })
        .unwrap();
    let mut ui = NativeUi::new();
    let edge = [8, 30];
    assert!(!outlines(&mut ui, &engine, edge));
    ui.pointer_move([30., 20.]);
    ui.pointer_button(true);
    ui.pointer_button(false);
    assert!(ui.text_focused());
    assert!(outlines(&mut ui, &engine, edge));
}

#[test]
fn an_unchanged_screen_is_solved_once_for_paint_and_input() {
    let engine = engine();
    let mut ui = NativeUi::new();
    ui.render(engine.world(), 320, 180).unwrap();
    ui.take_input(engine.world()).unwrap();
    let misses = ui.layout_cache_stats().misses;
    for _ in 0..5 {
        ui.render(engine.world(), 320, 180).unwrap();
        ui.take_input(engine.world()).unwrap();
    }
    assert_eq!(ui.layout_cache_stats().misses, misses);
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct Tally {
    count: u32,
}

/// A `NativeUi` that shares its solve between paint and input behaves like one
/// that solves afresh every time.
#[test]
fn cached_input_matches_a_fresh_solve_over_a_script() {
    const TALLY: &str = "test.tally@1";
    const ACTION: &str = "d8000000-0000-4000-8000-000000000001";
    const LABEL: &str = "d8000000-0000-4000-8000-000000000002";
    const PANEL: &str = "d8000000-0000-4000-8000-000000000003";
    const LIST: &str = "d8000000-0000-4000-8000-000000000004";
    const TALL: &str = "d8000000-0000-4000-8000-000000000005";
    const MODAL: &str = "d8000000-0000-4000-8000-000000000006";
    const POPUP: &str = "d8000000-0000-4000-8000-000000000007";

    fn definition(components: serde_json::Value) -> engine_model::EntityDef {
        serde_json::from_value(json!({"label":"Parity","parent":null,"components":components}))
            .unwrap()
    }
    let button = || {
        definition(json!({
            UI:{"kind":"button","text":"Go","rect":[8,8,100,40],"action":"confirm"},
            UI_TEXT:{}
        }))
    };
    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin).unwrap();
    builder
        .register_action("confirm", "Confirm", 0., 1.)
        .unwrap();
    builder
        .register_resource::<Tally>(TALLY, Tally { count: 1 }, |_| Ok(()))
        .unwrap();
    let entities: BTreeMap<&str, engine_model::EntityDef> = [
        (ACTION, button()),
        (
            LABEL,
            definition(json!({
                UI:{"kind":"text","rect":[120,8,120,24]},
                UI_TEXT:{"spans":[{"binding":{"resource":TALLY,"pointer":"/count","format":"{value}"}}]}
            })),
        ),
        (
            PANEL,
            definition(json!({
                UI:{"rect":[8,60,160,120]},
                engine_features::UI_MOTION:{"offset":[12,6]}
            })),
        ),
        (
            LIST,
            definition(json!({
                UI:{"rect":[0,0,160,100]},
                UI_LAYOUT:{"parent":PANEL,"overflow":"scroll"}
            })),
        ),
        (
            TALL,
            definition(json!({
                UI:{"text":"Tall","rect":[0,0,140,400],"background":[0.2,0.4,0.6,1]},
                UI_LAYOUT:{"parent":LIST}
            })),
        ),
    ]
    .into();
    let mut engine = builder
        .build(
            serde_json::from_value(json!({"schema_version":1,
                "id":"d8000000-0000-4000-8000-000000000000","label":"Parity",
                "entities":entities}))
            .unwrap(),
            1,
        )
        .unwrap();

    type Edit = Box<dyn Fn(&mut engine_core::EngineWorld) -> Result<(), String>>;
    type Event = Box<dyn Fn(&mut NativeUi)>;
    fn edit(
        f: impl Fn(&mut engine_core::EngineWorld) -> Result<(), String> + 'static,
    ) -> Option<Edit> {
        Some(Box::new(f))
    }
    fn event(f: impl Fn(&mut NativeUi) + 'static) -> Option<Event> {
        Some(Box::new(f))
    }
    let respawned = button();
    let rows: Vec<(&str, Option<Edit>, Option<Event>)> = vec![
        ("start", None, None),
        (
            "text",
            edit(|world| {
                world.get_mut::<UiState>(ACTION).unwrap().text = "Stop".into();
                Ok(())
            }),
            None,
        ),
        (
            "bound resource",
            edit(|world| {
                world.resource_mut::<Tally>().unwrap().count = 2;
                Ok(())
            }),
            None,
        ),
        (
            "hidden",
            edit(|world| {
                world.get_mut::<UiState>(LABEL).unwrap().visible = false;
                Ok(())
            }),
            None,
        ),
        (
            "shown",
            edit(|world| {
                world.get_mut::<UiState>(LABEL).unwrap().visible = true;
                Ok(())
            }),
            None,
        ),
        (
            "scroll",
            None,
            event(|ui| {
                ui.pointer_move([60., 100.]);
                assert!(ui.scroll([0., 30.5]));
            }),
        ),
        (
            "focus",
            None,
            event(|ui| {
                assert!(ui.key("Tab", true, false, false));
                assert_eq!(ui.focused(), Some(ACTION));
            }),
        ),
        (
            "respawn",
            edit(move |world| {
                let state = world.get::<UiState>(ACTION).unwrap().clone();
                world.despawn(ACTION)?;
                world.spawn(ACTION, respawned.clone())?;
                world.insert(ACTION, state)
            }),
            None,
        ),
        (
            "modal",
            edit(|world| {
                world
                    .spawn(
                        MODAL,
                        definition(json!({
                            UI:{"kind":"button","text":"Modal","rect":[180,60,100,40],"action":"confirm"},
                            engine_features::UI_FOCUS_SCOPE:{"active":true,"modal":true}
                        })),
                    )
                    .map(|_| ())
            }),
            None,
        ),
        (
            "popup",
            edit(|world| {
                world
                    .spawn(
                        POPUP,
                        definition(json!({
                            UI:{"text":"Details","rect":[0,0,100,40],"z_index":10},
                            UI_LAYOUT:{"parent":ACTION},
                            "engine.ui_popup@1":{"anchor":ACTION,"mode":"manual"}
                        })),
                    )
                    .map(|_| ())
            }),
            None,
        ),
    ];

    let (mut shared, mut fresh) = (NativeUi::new(), NativeUi::new());
    for (name, edit, event) in rows {
        if let Some(edit) = edit {
            engine = engine.edited_candidate(|world| edit(world)).unwrap();
        }
        let world = engine.world();
        if let Some(event) = event {
            event(&mut shared);
            event(&mut fresh);
        }
        let input = shared.take_input(world).unwrap();
        fresh.layout_cache_mut().clear();
        assert_eq!(input, fresh.take_input(world).unwrap(), "{name}");
        assert_eq!(shared.frame.layout, fresh.frame.layout, "{name}");
        assert_eq!(shared.focused(), fresh.focused(), "{name}");
        if name == "respawn" {
            assert_eq!(shared.focused(), None);
        }

        let request = UiLayoutRequest {
            device: shared.device.clone(),
            viewport: shared.frame.layout.viewport,
            scroll: shared.scroll.clone(),
        };
        let uncached = engine_features::resolve_world_ui_layout_projected(
            world,
            &request,
            &shared.world_projections,
        )
        .unwrap();
        assert_eq!(
            shared
                .layout_cache
                .resolve_world_projected(world, &request, &shared.world_projections)
                .unwrap(),
            &uncached,
            "{name}"
        );

        shared.render(world, 320, 240).unwrap();
        fresh.layout_cache_mut().clear();
        fresh.render(world, 320, 240).unwrap();
        assert_eq!(shared.frame.layout, fresh.frame.layout, "{name}");
        assert_eq!(shared.focused(), fresh.focused(), "{name}");
    }
    let stats = shared.layout_cache_stats();
    assert!(stats.scroll_fast_hits >= 1, "{stats:?}");
}
