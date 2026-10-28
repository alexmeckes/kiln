use engine_core::{Engine, EngineBuilder, EntityBatch, InputState};
use engine_features::*;
use engine_model::Scene;
use serde_json::json;
const SOURCE: &str = "d7000000-0000-4000-8000-000000000001";
const TARGET: &str = "d7000000-0000-4000-8000-000000000002";
fn scene(axis: UiDropAxis) -> Scene {
    let widget = json!({"control":{"kind":"collection","collection":{"items":[
        {"id":"first","label":"First"},{"id":"second","label":"Second"},{"id":"disabled","label":"Disabled","disabled":true}
    ],"columns":1,"row_height":32,"max_selected":1}}});
    serde_json::from_value(json!({"schema_version":1,"id":"d7000000-0000-4000-8000-000000000000","label":"Item targets","entities":{
        SOURCE:{"label":"Source","parent":null,"components":{UI:{"rect":[10,10,100,100]},UI_WIDGET:widget,UI_DRAG_SOURCE:{"payload":{"kind":"item","value":""}},UI_DROP_TARGET:{"accepts":["item"],"item_axis":axis}}},
        TARGET:{"label":"Target","parent":null,"components":{UI:{"rect":[200,10,100,100]},UI_WIDGET:widget,UI_DROP_TARGET:{"accepts":["item"],"item_axis":axis}}}
    }})).unwrap()
}
fn engine(scene: Scene) -> Engine {
    let mut b = EngineBuilder::new();
    b.add_plugin(FeaturesPlugin).unwrap();
    b.build(scene, 7).unwrap()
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
fn gesture(e: &Engine, point: [f32; 2]) -> UiDragOutput {
    let report = layout(e);
    let mut state = UiDragState::default();
    ui_drag_transition(
        &report,
        &mut state,
        UiDragCommand::Down {
            entity: SOURCE.into(),
            pointer: "mouse".into(),
            point: [20., 20.],
        },
    );
    ui_drag_transition(
        &report,
        &mut state,
        UiDragCommand::Up {
            pointer: "mouse".into(),
            point,
        },
    )
}
fn delivered(e: &Engine) -> &[UiDragEvent] {
    &e.world().resource::<UiDragEvents>().unwrap().events
}
#[test]
fn axes_sample_three_placements_and_same_collection_destination() {
    for axis in [UiDropAxis::Horizontal, UiDropAxis::Vertical] {
        for (fraction, placement) in [
            (0.1, UiDropPlacement::Before),
            (0.25, UiDropPlacement::Onto),
            (0.5, UiDropPlacement::Onto),
            (0.75, UiDropPlacement::After),
            (0.9, UiDropPlacement::After),
        ] {
            let mut e = engine(scene(axis));
            let point = match axis {
                UiDropAxis::Horizontal => [200. + fraction * 100., 26.],
                UiDropAxis::Vertical => [250., 10. + fraction * 32.],
            };
            let out = gesture(&e, point);
            let destination = out.events.last().unwrap().destination.as_ref().unwrap();
            assert_eq!(destination.placement, placement);
            assert_eq!(destination.item.id, "first");
            assert_eq!(destination.axis, axis);
            e.step(InputState {
                messages: out.messages,
                ..Default::default()
            })
            .unwrap();
            assert_eq!(delivered(&e).last().unwrap().kind, UiDragEventKind::Drop);
        }
    }
    let mut e = engine(scene(UiDropAxis::Vertical));
    let out = gesture(&e, [60., 58.]);
    assert_eq!(
        out.events
            .last()
            .unwrap()
            .destination
            .as_ref()
            .unwrap()
            .item
            .id,
        "second"
    );
    e.step(InputState {
        messages: out.messages,
        ..Default::default()
    })
    .unwrap();
    assert_eq!(
        delivered(&e).last().unwrap().target.as_deref(),
        Some(SOURCE)
    );
    let UiValue::Collection(value) = &e.world().get::<UiWidgetState>(SOURCE).unwrap().value else {
        panic!()
    };
    assert!(value.selected.is_empty()); // Recognition has no inventory or selection policy.
}
#[test]
fn empty_disabled_same_item_clipped_and_blocked_destinations_cancel() {
    let e = engine(scene(UiDropAxis::Vertical));
    for point in [[250., 90.], [250., 108.], [80., 26.]] {
        assert_eq!(
            gesture(&e, point).events.last().unwrap().kind,
            UiDragEventKind::Cancel
        );
    }
    let mut report = layout(&e);
    report.elements.get_mut(TARGET).unwrap().clip = [200., 10., 100., 10.];
    let mut state = UiDragState::default();
    ui_drag_transition(
        &report,
        &mut state,
        UiDragCommand::Down {
            entity: SOURCE.into(),
            pointer: "mouse".into(),
            point: [20., 20.],
        },
    );
    assert_eq!(
        ui_drag_transition(
            &report,
            &mut state,
            UiDragCommand::Up {
                pointer: "mouse".into(),
                point: [250., 26.]
            }
        )
        .events
        .last()
        .unwrap()
        .kind,
        UiDragEventKind::Cancel
    );
    // An incompatible top surface blocks the lower collection rather than falling through.
    let mut s = scene(UiDropAxis::Vertical);
    s.entities.insert("d7000000-0000-4000-8000-000000000003".into(),serde_json::from_value(json!({"label":"Blocker","parent":null,"components":{UI:{"rect":[200,10,100,100],"z_index":5},UI_DROP_TARGET:{"accepts":["other"]}}})).unwrap());
    assert_eq!(
        gesture(&engine(s), [250., 26.]).events.last().unwrap().kind,
        UiDragEventKind::Cancel
    );
}
#[test]
fn queued_drops_reject_changed_destination_policy_contents_and_lifetime() {
    for change in [
        "reorder",
        "remove",
        "disabled_item",
        "readonly",
        "disabled_widget",
        "axis",
        "remove_owner",
        "recreate",
    ] {
        let original = scene(UiDropAxis::Vertical);
        let mut e = engine(original.clone());
        let out = gesture(&e, [250., 26.]);
        e = e
            .edited_candidate(|w| {
                if change == "remove_owner" || change == "recreate" {
                    w.apply_entity_batch(EntityBatch {
                        despawn: [TARGET.into()].into(),
                        ..Default::default()
                    })?;
                    if change == "recreate" {
                        w.apply_entity_batch(EntityBatch {
                            spawn: [(TARGET.into(), original.entities[TARGET].clone())].into(),
                            ..Default::default()
                        })?;
                    }
                    return Ok(());
                }
                if change == "axis" {
                    w.get_mut::<UiDropTarget>(TARGET).unwrap().item_axis =
                        Some(UiDropAxis::Horizontal);
                    return Ok(());
                }
                let widget = w.get::<UiWidget>(TARGET).unwrap().clone();
                if change == "readonly" || change == "disabled_widget" {
                    let mut widget = widget;
                    widget.read_only = change == "readonly";
                    widget.disabled = change == "disabled_widget";
                    return w.insert(TARGET, widget);
                }
                let UiWidgetKind::Collection { collection } = &widget.control else {
                    panic!()
                };
                let mut items = collection.items.clone();
                match change {
                    "reorder" => items.reverse(),
                    "remove" => {
                        items.remove(0);
                    }
                    _ => items[0].disabled = true,
                }
                let (widget, state) = replace_ui_collection_items(
                    &widget,
                    w.get::<UiWidgetState>(TARGET).unwrap(),
                    items,
                    w.tick(),
                )?;
                w.insert(TARGET, widget)?;
                w.insert(TARGET, state)
            })
            .unwrap();
        e.step(InputState {
            messages: out.messages,
            ..Default::default()
        })
        .unwrap();
        assert!(
            delivered(&e)
                .iter()
                .all(|event| event.kind != UiDragEventKind::Drop),
            "{change}"
        );
    }
}
#[test]
fn destination_save_replay_retains_history_and_rejects_corruption() {
    let s = scene(UiDropAxis::Vertical);
    let mut e = engine(s.clone());
    let out = gesture(&e, [250., 26.]);
    let before = e.checkpoint().unwrap();
    let input = InputState {
        messages: out.messages,
        ..Default::default()
    };
    e.step(input.clone()).unwrap();
    let expected = e.checkpoint().unwrap();
    e.restore(before).unwrap();
    e.step(input).unwrap();
    assert_eq!(e.checkpoint().unwrap(), expected);
    // A retained event remains historical even after its target is gone.
    e = e
        .edited_candidate(|w| {
            w.apply_entity_batch(EntityBatch {
                despawn: [TARGET.into()].into(),
                ..Default::default()
            })?;
            Ok(())
        })
        .unwrap();
    let historical = e.checkpoint().unwrap();
    e.restore(historical.clone()).unwrap();
    assert_eq!(e.checkpoint().unwrap(), historical);
    for field in ["source", "id"] {
        let mut corrupt = serde_json::to_value(&historical).unwrap();
        corrupt["resources"][UI_DRAG_EVENTS]["events"][1]["destination"]["item"][field] = json!("");
        assert!(e.restore(serde_json::from_value(corrupt).unwrap()).is_err());
        assert_eq!(e.checkpoint().unwrap(), historical);
    }
}
#[test]
fn item_target_requires_collection_and_forged_destinations_reject() {
    let mut invalid = scene(UiDropAxis::Vertical);
    invalid
        .entities
        .get_mut(TARGET)
        .unwrap()
        .components
        .remove(UI_WIDGET);
    let mut b = EngineBuilder::new();
    b.add_plugin(FeaturesPlugin).unwrap();
    assert!(b.build(invalid, 7).is_err());
    for field in ["missing", "id", "source", "axis", "non_drop"] {
        let mut e = engine(scene(UiDropAxis::Vertical));
        let mut out = gesture(&e, [250., 26.]);
        match field {
            "missing" => {
                out.messages
                    .last_mut()
                    .unwrap()
                    .payload
                    .as_object_mut()
                    .unwrap()
                    .remove("destination");
            }
            "non_drop" => {
                let d = out.messages[1].payload["destination"].clone();
                out.messages[0].payload["destination"] = d;
            }
            "axis" => out.messages[1].payload["destination"]["axis"] = json!("horizontal"),
            _ => out.messages[1].payload["destination"]["item"][field] = json!("forged"),
        }
        e.step(InputState {
            messages: out.messages,
            ..Default::default()
        })
        .unwrap();
        assert!(
            delivered(&e)
                .iter()
                .all(|event| event.kind != UiDragEventKind::Drop),
            "{field}"
        );
    }
}

#[test]
fn feedback_is_read_only_matches_release_and_clears_on_cancellation() {
    let e = engine(scene(UiDropAxis::Vertical));
    let before = e.checkpoint().unwrap();
    let report = layout(&e);
    for (y, placement, height) in [
        (12., UiDropPlacement::Before, 3.),
        (26., UiDropPlacement::Onto, 32.),
        (40., UiDropPlacement::After, 3.),
    ] {
        let mut state = UiDragState::default();
        assert!(
            ui_drag_transition(
                &report,
                &mut state,
                UiDragCommand::Down {
                    entity: SOURCE.into(),
                    pointer: "mouse".into(),
                    point: [20., 20.]
                }
            )
            .feedback
            .is_none()
        );
        let moved = ui_drag_transition(
            &report,
            &mut state,
            UiDragCommand::Move {
                pointer: "mouse".into(),
                point: [220., y],
            },
        );
        let feedback = moved.feedback.unwrap();
        assert_eq!(feedback.caption, "first");
        let target = feedback.target.unwrap();
        assert_eq!(target.destination.as_ref().unwrap().placement, placement);
        assert_eq!(target.marker[3], height);
        let refreshed = ui_drag_transition(&report, &mut state, UiDragCommand::Reconcile);
        assert!(refreshed.messages.is_empty());
        assert_eq!(refreshed.feedback.unwrap().target, Some(target.clone()));
        let released = ui_drag_transition(
            &report,
            &mut state,
            UiDragCommand::Up {
                pointer: "mouse".into(),
                point: [220., y],
            },
        );
        assert_eq!(
            released.events.last().unwrap().destination,
            target.destination
        );
        assert!(released.feedback.is_none());
        assert!(
            ui_drag_transition(&report, &mut state, UiDragCommand::Cancel)
                .feedback
                .is_none()
        );
    }
    assert_eq!(e.checkpoint().unwrap(), before);
}

#[test]
fn feedback_reconciles_target_scroll_and_source_lifetime_without_input() {
    let e = engine(scene(UiDropAxis::Vertical));
    let mut report = layout(&e);
    let mut state = UiDragState::default();
    ui_drag_transition(
        &report,
        &mut state,
        UiDragCommand::Down {
            entity: SOURCE.into(),
            pointer: "mouse".into(),
            point: [20., 20.],
        },
    );
    ui_drag_transition(
        &report,
        &mut state,
        UiDragCommand::Move {
            pointer: "mouse".into(),
            point: [220., 20.],
        },
    );
    let target = report.elements.get_mut(TARGET).unwrap();
    let cells = &mut target.collection.as_mut().unwrap().cells;
    cells.remove(0);
    for cell in cells {
        cell.rect[1] -= 32.;
    }
    let out = ui_drag_transition(&report, &mut state, UiDragCommand::Reconcile);
    assert!(out.messages.is_empty());
    assert_eq!(
        out.feedback
            .unwrap()
            .target
            .unwrap()
            .destination
            .unwrap()
            .item
            .id,
        "second"
    );
    report
        .elements
        .get_mut(TARGET)
        .unwrap()
        .drop_target
        .as_mut()
        .unwrap()
        .disabled = true;
    assert!(
        ui_drag_transition(&report, &mut state, UiDragCommand::Reconcile)
            .feedback
            .unwrap()
            .target
            .is_none()
    );
    report.routing.lifetimes.insert(SOURCE.into(), 999);
    assert!(
        ui_drag_transition(&report, &mut state, UiDragCommand::Reconcile)
            .feedback
            .is_none()
    );
    assert!(state.source.is_none());
}
