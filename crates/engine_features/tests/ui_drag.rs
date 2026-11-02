use engine_core::{Engine, EngineBuilder, InputState};
use engine_features::*;
use engine_model::Scene;
use serde_json::json;
const SOURCE: &str = "81000000-0000-4000-8000-000000000001";
const TARGET: &str = "81000000-0000-4000-8000-000000000002";
fn scene() -> Scene {
    serde_json::from_value(json!({"schema_version":1,"id":"81000000-0000-4000-8000-000000000000","label":"Drag","entities":{
SOURCE:{"label":"Source","parent":null,"components":{UI:{"kind":"panel","rect":[10,10,80,80]},UI_DRAG_SOURCE:{"payload":{"kind":"item","value":"map"}}}},
TARGET:{"label":"Target","parent":null,"components":{UI:{"kind":"panel","rect":[200,10,100,100]},UI_DROP_TARGET:{"accepts":["item"]}}}
}})).unwrap()
}
fn engine(scene: Scene) -> Engine {
    let mut b = EngineBuilder::new();
    b.add_plugin(FeaturesPlugin).unwrap();
    b.build(scene, 17).unwrap()
}
fn layout(e: &Engine) -> UiLayoutReport {
    resolve_world_ui_layout(
        e.world(),
        &UiLayoutRequest {
            device: None,
            viewport: [640., 480.],
            scroll: Default::default(),
        },
    )
    .unwrap()
}
fn down() -> UiDragCommand {
    UiDragCommand::Down {
        entity: SOURCE.into(),
        pointer: "mouse".into(),
        point: [20., 20.],
    }
}
fn up() -> UiDragCommand {
    UiDragCommand::Up {
        pointer: "mouse".into(),
        point: [220., 30.],
    }
}

#[test]
fn drag_focus_is_read_only_and_obeys_visibility_and_disabled_state() {
    let e = engine(scene());
    let before = e.checkpoint().unwrap();
    let report = layout(&e);
    assert_eq!(report.focus_order, [SOURCE]);
    assert_eq!(report.routing.restorable_controls, [SOURCE]);
    let mut focus = UiFocusState::default();
    assert_eq!(
        ui_focus_transition(&report, &mut focus, UiFocusCommand::Next),
        Some(SOURCE.into())
    );
    assert_eq!(e.checkpoint().unwrap(), before);

    for (component, field, value) in [
        (UI, "visible", json!(false)),
        (UI, "rect", json!([700, 10, 80, 80])),
        (UI_DRAG_SOURCE, "disabled", json!(true)),
    ] {
        let mut source = scene();
        source
            .entities
            .get_mut(SOURCE)
            .unwrap()
            .components
            .get_mut(component)
            .unwrap()[field] = value;
        let report = layout(&engine(source));
        assert!(report.focus_order.is_empty(), "{component}.{field}");
        assert!(!report.elements[SOURCE].interactive);
        assert!(report.routing.restorable_controls.is_empty());
    }
    let mut source = scene();
    source
        .entities
        .get_mut(SOURCE)
        .unwrap()
        .components
        .insert(UI_STYLE.into(), json!({"disabled":true}));
    let report = layout(&engine(source));
    assert!(report.focus_order.is_empty());
    assert!(!report.elements[SOURCE].interactive);
    assert!(report.routing.restorable_controls.is_empty());
}

#[test]
fn modal_drag_default_and_opener_restoration_share_focus_routing() {
    const OPENER: &str = "81000000-0000-4000-8000-000000000003";
    let mut source = scene();
    let opener = source.entities[SOURCE].clone();
    source.entities.insert(OPENER.into(), opener);
    source
        .entities
        .get_mut(SOURCE)
        .unwrap()
        .components
        .insert(UI_LAYOUT.into(), json!({"parent":TARGET}));
    source.entities.get_mut(TARGET).unwrap().components.insert(
        UI_FOCUS_SCOPE.into(),
        json!({"active":false,"default_focus":SOURCE}),
    );
    let mut e = engine(source);
    let mut focus = UiFocusState::default();
    assert_eq!(
        ui_focus_transition(&layout(&e), &mut focus, UiFocusCommand::Set(OPENER.into())),
        Some(OPENER.into())
    );
    e = e
        .edited_candidate(|world| {
            world.get_mut::<UiFocusScope>(TARGET).unwrap().active = true;
            Ok(())
        })
        .unwrap();
    let report = layout(&e);
    assert_eq!(report.focus_order, [SOURCE]);
    assert_eq!(report.routing.default_focus.as_deref(), Some(SOURCE));
    assert!(!report.elements[OPENER].interactive);
    assert_eq!(
        ui_focus_transition(&report, &mut focus, UiFocusCommand::Reconcile),
        Some(SOURCE.into())
    );
    assert_eq!(
        ui_focus_transition(&report, &mut focus, UiFocusCommand::Set(OPENER.into())),
        Some(SOURCE.into())
    );
    e = e
        .edited_candidate(|world| {
            world.get_mut::<UiFocusScope>(TARGET).unwrap().active = false;
            Ok(())
        })
        .unwrap();
    assert_eq!(
        ui_focus_transition(&layout(&e), &mut focus, UiFocusCommand::Reconcile),
        Some(OPENER.into())
    );
    e = e
        .edited_candidate(|world| {
            world.get_mut::<UiElement>(TARGET).unwrap().visible = false;
            Ok(())
        })
        .unwrap();
    // Layout samples completed UiState presentation. Changing visibility intent
    // closes scopes immediately, but features.ui must commit the hidden sample
    // before ordinary descendant visibility and focus eligibility change.
    e.step(InputState::default()).unwrap();
    let report = layout(&e);
    assert!(!report.elements[TARGET].visible);
    assert!(!report.elements[SOURCE].visible);
    assert!(!report.elements[SOURCE].interactive);
    assert!(!report.focus_order.iter().any(|id| id == SOURCE));
}
fn gesture(e: &Engine, state: &mut UiDragState) -> UiDragOutput {
    let report = layout(e);
    assert!(
        ui_drag_transition(&report, state, down())
            .messages
            .is_empty()
    );
    ui_drag_transition(&report, state, up())
}
#[test]
fn threshold_commit_duplicate_restore_and_read_only_queries() {
    let mut e = engine(scene());
    let mut state = UiDragState::default();
    let before = e.checkpoint().unwrap();
    ui_drag_transition(&layout(&e), &mut state, down());
    assert!(
        ui_drag_transition(
            &layout(&e),
            &mut state,
            UiDragCommand::Move {
                pointer: "mouse".into(),
                point: [22., 20.]
            }
        )
        .messages
        .is_empty()
    );
    let out = ui_drag_transition(&layout(&e), &mut state, up());
    assert_eq!(
        out.events.iter().map(|e| &e.kind).collect::<Vec<_>>(),
        vec![&UiDragEventKind::Start, &UiDragEventKind::Drop]
    );
    assert_eq!(e.checkpoint().unwrap(), before);
    e.step(InputState {
        messages: out.messages.clone(),
        ..Default::default()
    })
    .unwrap();
    assert_eq!(
        e.world().get::<UiDragSourceState>(SOURCE).unwrap().revision,
        2
    );
    assert_eq!(
        e.world().resource::<UiDragEvents>().unwrap().events,
        out.events
    );
    let checkpoint = e.checkpoint().unwrap();
    let mut restored = engine(scene());
    restored.restore(checkpoint.clone()).unwrap();
    assert_eq!(restored.checkpoint().unwrap(), checkpoint);
    let duplicate = InputState {
        messages: out.messages,
        ..Default::default()
    };
    e.step(duplicate.clone()).unwrap();
    restored.step(duplicate).unwrap();
    assert!(
        e.world()
            .resource::<UiDragEvents>()
            .unwrap()
            .events
            .is_empty()
    );
    assert_eq!(
        e.world().get::<UiDragSourceState>(SOURCE).unwrap().revision,
        2
    );
    assert_eq!(e.checkpoint().unwrap(), restored.checkpoint().unwrap());
}
#[test]
fn clipped_incompatible_and_foreign_pointer_never_drop() {
    let e = engine(scene());
    let mut state = UiDragState::default();
    let mut report = layout(&e);
    ui_drag_transition(&report, &mut state, down());
    assert!(
        ui_drag_transition(
            &report,
            &mut state,
            UiDragCommand::Up {
                pointer: "touch:3".into(),
                point: [220., 30.]
            }
        )
        .messages
        .is_empty()
    );
    assert!(state.source.is_some());
    report.elements.get_mut(TARGET).unwrap().clip = [200., 10., 10., 10.];
    let out = ui_drag_transition(&report, &mut state, up());
    assert_eq!(out.events.last().unwrap().kind, UiDragEventKind::Cancel);
    ui_drag_transition(&report, &mut state, down());
    report.elements.get_mut(TARGET).unwrap().clip = [200., 10., 100., 100.];
    report
        .elements
        .get_mut(TARGET)
        .unwrap()
        .drop_target
        .as_mut()
        .unwrap()
        .accepts = vec!["other".into()];
    let out = ui_drag_transition(&report, &mut state, up());
    assert_eq!(out.events.last().unwrap().kind, UiDragEventKind::Cancel);
}
#[test]
fn commit_rechecks_target_and_sync_recovers_rejection() {
    let mut e = engine(scene());
    let mut state = UiDragState::default();
    let out = gesture(&e, &mut state);
    e = e
        .edited_candidate(|w| {
            w.get_mut::<UiDropTarget>(TARGET).unwrap().disabled = true;
            Ok(())
        })
        .unwrap();
    e.step(InputState {
        messages: out.messages,
        ..Default::default()
    })
    .unwrap();
    assert_eq!(
        e.world().get::<UiDragSourceState>(SOURCE).unwrap().revision,
        1
    );
    assert_eq!(
        e.world().resource::<UiDragEvents>().unwrap().events.len(),
        1
    );
    e = e
        .edited_candidate(|w| {
            w.get_mut::<UiDropTarget>(TARGET).unwrap().disabled = false;
            Ok(())
        })
        .unwrap();
    ui_drag_transition(&layout(&e), &mut state, UiDragCommand::Synchronize);
    let out = gesture(&e, &mut state);
    assert_eq!(out.events[0].expected_revision, 1);
    e.step(InputState {
        messages: out.messages,
        ..Default::default()
    })
    .unwrap();
    assert_eq!(
        e.world()
            .resource::<UiDragEvents>()
            .unwrap()
            .events
            .last()
            .unwrap()
            .kind,
        UiDragEventKind::Drop
    );
}
#[test]
fn reconciliation_and_generations_cancel_capture_and_reset_reservations() {
    let e = engine(scene());
    let mut report = layout(&e);
    let mut state = UiDragState::default();
    ui_drag_transition(&report, &mut state, down());
    ui_drag_transition(
        &report,
        &mut state,
        UiDragCommand::Move {
            pointer: "mouse".into(),
            point: [40., 20.],
        },
    );
    report.routing.eligible_controls.retain(|v| v != SOURCE);
    let out = ui_drag_transition(&report, &mut state, UiDragCommand::Reconcile);
    assert_eq!(out.events.last().unwrap().kind, UiDragEventKind::Cancel);
    assert!(state.source.is_none());
    report = layout(&e);
    report.routing.lifetimes.insert(SOURCE.into(), 7);
    ui_drag_transition(&report, &mut state, down());
    let out = ui_drag_transition(&report, &mut state, up());
    assert_eq!(out.events[0].expected_revision, 0);
    assert_eq!(out.events[0].source_generation, 7);
}
#[test]
fn invalid_payload_ownership_and_restore_frame_reject() {
    let mut s = scene();
    s.entities.get_mut(SOURCE).unwrap().components.insert(
        UI_WIDGET.into(),
        json!({"control":{"kind":"toggle","initial":false}}),
    );
    let mut b = EngineBuilder::new();
    b.add_plugin(FeaturesPlugin).unwrap();
    assert!(b.build(s, 17).is_err());
    assert!(
        validate_ui_drag_source(&UiDragSource {
            payload: UiDragPayload {
                kind: "invalid tag".into(),
                value: "x".into()
            },
            threshold: 8.,
            disabled: false
        })
        .is_err()
    );
    let mut e = engine(scene());
    assert!(
        e.edited_candidate(|w| {
            w.resource_mut::<UiDragEvents>().unwrap().tick = 99;
            Ok(())
        })
        .is_err()
    );
    // Multi-tick input pulses deliver once, rather than repeating the drop.
    let out = gesture(&e, &mut UiDragState::default());
    e.advance(
        3,
        InputState {
            messages: out.messages,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(
        e.world().get::<UiDragSourceState>(SOURCE).unwrap().revision,
        2
    );
    assert!(
        e.world()
            .resource::<UiDragEvents>()
            .unwrap()
            .events
            .is_empty()
    );
}
#[test]
fn style_disabled_applies_to_device_and_commit_and_malformed_observations_reset() {
    let mut e = engine(scene());
    let mut state = UiDragState::default();
    let out = gesture(&e, &mut state);
    e = e
        .edited_candidate(|w| {
            w.insert(
                SOURCE,
                UiStyle {
                    disabled: true,
                    ..Default::default()
                },
            )?;
            Ok(())
        })
        .unwrap();
    let report = layout(&e);
    assert!(
        report.elements[SOURCE]
            .drag_source
            .as_ref()
            .unwrap()
            .source
            .disabled
    );
    assert!(!report.elements[SOURCE].interactive);
    e.step(InputState {
        messages: out.messages,
        ..Default::default()
    })
    .unwrap();
    assert!(
        e.world()
            .resource::<UiDragEvents>()
            .unwrap()
            .events
            .is_empty()
    );
    let e = engine(scene());
    let mut observation = UiDragObservation::from_layout(&layout(&e));
    ui_drag_observation_transition(&observation, &mut state, UiDragCommand::Synchronize);
    ui_drag_observation_transition(&observation, &mut state, down());
    observation
        .elements
        .get_mut(SOURCE)
        .unwrap()
        .source
        .as_mut()
        .unwrap()
        .source
        .threshold = f32::NAN;
    assert!(
        ui_drag_observation_transition(&observation, &mut state, up())
            .messages
            .is_empty()
    );
    assert!(state.source.is_none());
    let mut forged: UiDragState = serde_json::from_value(
        json!({"source":SOURCE,"pointer":"mouse","dragging":true,"point":[null,0]}),
    )
    .unwrap_or_default();
    assert!(
        ui_drag_observation_transition(&observation, &mut forged, UiDragCommand::Cancel)
            .messages
            .is_empty()
    );
}
#[test]
fn recreated_source_rejects_old_queue_then_accepts_new_gesture() {
    let source = scene();
    let mut e = engine(source.clone());
    let mut state = UiDragState::default();
    let stale = gesture(&e, &mut state);
    e = e
        .edited_candidate(|w| {
            w.apply_entity_batch(engine_core::EntityBatch {
                despawn: [SOURCE.into()].into(),
                ..Default::default()
            })?;
            w.apply_entity_batch(engine_core::EntityBatch {
                spawn: std::collections::BTreeMap::from([(
                    SOURCE.into(),
                    source.entities[SOURCE].clone(),
                )]),
                ..Default::default()
            })?;
            Ok(())
        })
        .unwrap();
    e.step(InputState {
        messages: stale.messages,
        ..Default::default()
    })
    .unwrap();
    assert_eq!(
        e.world().get::<UiDragSourceState>(SOURCE).unwrap().revision,
        0
    );
    assert!(
        e.world()
            .resource::<UiDragEvents>()
            .unwrap()
            .events
            .is_empty()
    );
    let new = gesture(&e, &mut state);
    assert_eq!(new.events[0].expected_revision, 0);
    e.step(InputState {
        messages: new.messages,
        ..Default::default()
    })
    .unwrap();
    assert_eq!(
        e.world()
            .resource::<UiDragEvents>()
            .unwrap()
            .events
            .last()
            .unwrap()
            .kind,
        UiDragEventKind::Drop
    );
    let before = e.checkpoint().unwrap();
    e = e.edited_candidate(|_| Ok(())).unwrap();
    assert_eq!(e.checkpoint().unwrap(), before);
}
#[test]
fn source_press_uses_topmost_interactive_surface_and_ignores_noninteractive_labels() {
    let e = engine(scene());
    let mut report = layout(&e);
    let overlay = report.elements.get_mut(TARGET).unwrap();
    overlay.rect = [10., 10., 80., 80.];
    overlay.clip = overlay.rect;
    overlay.z_index = 1;
    overlay.interactive = true;
    let mut state = UiDragState::default();
    ui_drag_transition(&report, &mut state, down());
    assert!(state.source.is_none());

    // Match native hit routing: equal z indices resolve by stable UUID order.
    report.elements.get_mut(TARGET).unwrap().z_index = 0;
    ui_drag_transition(&report, &mut state, down());
    assert!(state.source.is_none());
    report.elements.get_mut(TARGET).unwrap().z_index = -1;
    ui_drag_transition(&report, &mut state, down());
    assert_eq!(state.source.as_deref(), Some(SOURCE));
    ui_drag_transition(&report, &mut state, UiDragCommand::Cancel);

    // A decorative label or noninteractive target does not own the down event.
    let overlay = report.elements.get_mut(TARGET).unwrap();
    overlay.z_index = 1;
    overlay.interactive = false;
    ui_drag_transition(&report, &mut state, down());
    assert_eq!(state.source.as_deref(), Some(SOURCE));
}

fn collection_scene() -> Scene {
    let mut scene = scene();
    scene.entities.get_mut(SOURCE).unwrap().components.insert(UI_WIDGET.into(), json!({"control":{"kind":"collection","collection":{
        "items":[{"id":"sword","label":"Sword"},{"id":"locked","label":"Locked","disabled":true}],"columns":1,"row_height":32,"max_selected":1
    }}}));
    scene
}
#[test]
fn collection_capture_rejects_disabled_cells_and_noneditable_widgets() {
    for flag in ["disabled", "read_only"] {
        let mut scene = collection_scene();
        scene
            .entities
            .get_mut(SOURCE)
            .unwrap()
            .components
            .get_mut(UI_WIDGET)
            .unwrap()[flag] = json!(true);
        let e = engine(scene);
        let mut state = UiDragState::default();
        ui_drag_transition(&layout(&e), &mut state, down());
        assert!(state.source.is_none());
    }
    let e = engine(collection_scene());
    let mut state = UiDragState::default();
    ui_drag_transition(
        &layout(&e),
        &mut state,
        UiDragCommand::Down {
            entity: SOURCE.into(),
            pointer: "mouse".into(),
            point: [20., 50.],
        },
    );
    assert!(state.source.is_none());
}
#[test]
fn collection_tick_rechecks_item_provenance_and_widget_policy() {
    for change in ["missing", "disabled", "read_only", "hash", "forged_id"] {
        let mut e = engine(collection_scene());
        let mut state = UiDragState::default();
        ui_drag_transition(&layout(&e), &mut state, down());
        let mut messages = ui_drag_transition(&layout(&e), &mut state, up()).messages;
        if change == "hash" {
            for m in &mut messages {
                m.payload["item"]["source"] = json!("0".repeat(64));
            }
        } else if change == "forged_id" {
            for m in &mut messages {
                m.payload["item"]["id"] = json!("locked");
            }
        } else {
            e = e
                .edited_candidate(|world| {
                    let mut widget = world.get::<UiWidget>(SOURCE).unwrap().clone();
                    if change == "read_only" {
                        widget.read_only = true;
                        world.insert(SOURCE, widget)
                    } else {
                        let UiWidgetKind::Collection { collection } = &widget.control else {
                            panic!()
                        };
                        let mut items = collection.items.clone();
                        if change == "missing" {
                            items.remove(0);
                        } else {
                            items[0].disabled = true;
                        }
                        let (widget, state) = replace_ui_collection_items(
                            &widget,
                            world.get::<UiWidgetState>(SOURCE).unwrap(),
                            items,
                            world.tick(),
                        )?;
                        world.insert(SOURCE, widget)?;
                        world.insert(SOURCE, state)
                    }
                })
                .unwrap();
        }
        e.step(InputState {
            messages,
            ..Default::default()
        })
        .unwrap();
        assert!(
            e.world()
                .resource::<UiDragEvents>()
                .unwrap()
                .events
                .is_empty(),
            "{change}"
        );
    }
}
#[test]
fn collection_events_carry_item_identity_and_load_discards_device_capture() {
    let mut e = engine(collection_scene());
    let mut state = UiDragState::default();
    ui_drag_transition(&layout(&e), &mut state, down());
    let messages = ui_drag_transition(&layout(&e), &mut state, up()).messages;
    assert_eq!(
        messages.last().unwrap().payload["payload"]["value"],
        "sword"
    );
    e.step(InputState {
        messages,
        ..Default::default()
    })
    .unwrap();
    let saved = e.checkpoint().unwrap();
    let mut corrupt = serde_json::to_value(&saved).unwrap();
    corrupt["resources"][UI_DRAG_EVENTS]["events"][0]["item"]["source"] =
        json!("not-a-content-hash");
    assert!(e.restore(serde_json::from_value(corrupt).unwrap()).is_err());
    assert_eq!(e.checkpoint().unwrap(), saved);
    ui_drag_transition(&layout(&e), &mut state, down());
    e.restore(saved).unwrap();
    state = UiDragState::default(); // Host load discards ownership, never restores it.
    assert!(
        ui_drag_transition(&layout(&e), &mut state, up())
            .messages
            .is_empty()
    );
}
