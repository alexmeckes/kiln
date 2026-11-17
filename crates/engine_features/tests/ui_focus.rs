use engine_features::*;
use engine_model::{EntityDef, Scene};
use std::collections::BTreeMap;
fn id(i: u32) -> String {
    format!("81000000-0000-4000-8000-{i:012x}")
}
fn fixture() -> Scene {
    let mut scene = Scene {
        schema_version: 1,
        id: id(0),
        label: "Focus".into(),
        entities: BTreeMap::new(),
    };
    for i in 1..=5 {
        let ui = UiElement {
            kind: UiKind::Button,
            action: Some("test".into()),
            rect: [0., 0., 40., 40.],
            ..Default::default()
        };
        let mut components = BTreeMap::from([(UI.into(), serde_json::to_value(ui).unwrap())]);
        if i >= 3 {
            components.insert(
                UI_LAYOUT.into(),
                serde_json::json!({"parent":id(if i==5 {4}else{2})}),
            );
        }
        scene.entities.insert(
            id(i),
            EntityDef {
                label: id(i),
                parent: None,
                components,
            },
        );
    }
    scene
}
fn resolve(s: &Scene) -> UiLayoutReport {
    resolve_ui_layout(
        s,
        &UiLayoutRequest {
            device: None,
            viewport: [640., 480.],
            scroll: BTreeMap::new(),
        },
    )
    .unwrap()
}
fn scope(s: &mut Scene, i: u32, active: bool, default: u32) {
    s.entities.get_mut(&id(i)).unwrap().components.insert(
        UI_FOCUS_SCOPE.into(),
        serde_json::json!({"active":active,"default_focus":id(default)}),
    );
}
#[test]
fn nested_modal_restores_and_hidden_scope_closes() {
    let mut s = fixture();
    let mut state = UiFocusState::default();
    assert_eq!(
        ui_focus_transition(&resolve(&s), &mut state, UiFocusCommand::Set(id(1))),
        Some(id(1))
    );
    scope(&mut s, 2, true, 3);
    let report = resolve(&s);
    assert!(!report.elements[&id(1)].interactive);
    assert_eq!(report.routing.active_modal, Some(id(2)));
    assert_eq!(
        ui_focus_transition(&report, &mut state, UiFocusCommand::Reconcile),
        Some(id(3))
    );
    scope(&mut s, 4, true, 5);
    assert_eq!(
        ui_focus_transition(&resolve(&s), &mut state, UiFocusCommand::Reconcile),
        Some(id(5))
    );
    scope(&mut s, 4, false, 5);
    assert_eq!(
        ui_focus_transition(&resolve(&s), &mut state, UiFocusCommand::Reconcile),
        Some(id(3))
    );
    s.entities
        .get_mut(&id(2))
        .unwrap()
        .components
        .get_mut(UI)
        .unwrap()["visible"] = false.into();
    assert_eq!(
        ui_focus_transition(&resolve(&s), &mut state, UiFocusCommand::Reconcile),
        Some(id(1))
    );
}

#[test]
fn overlap_diagnostics_use_modal_eligibility_and_keep_same_modal_conflicts() {
    let mut scene = fixture();
    scene
        .entities
        .retain(|entity, _| [id(1), id(2), id(3)].contains(entity));
    let panel = scene
        .entities
        .get_mut(&id(2))
        .unwrap()
        .components
        .get_mut(UI)
        .unwrap();
    panel["kind"] = "panel".into();
    panel["action"] = serde_json::Value::Null;
    scope(&mut scene, 2, true, 3);

    let report = resolve(&scene);
    assert_eq!(report.elements[&id(1)].clip, report.elements[&id(3)].clip);
    assert!(!report.elements[&id(1)].interactive);
    assert!(report.elements[&id(3)].interactive);
    assert!(
        report
            .diagnostics
            .iter()
            .all(|diagnostic| diagnostic.code != "ui_interactive_overlap")
    );

    // A second eligible control in the same modal still competes at this point.
    scene.entities.insert(id(4), scene.entities[&id(3)].clone());
    let report = resolve(&scene);
    let overlaps = report
        .diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.code == "ui_interactive_overlap")
        .map(|diagnostic| (diagnostic.entity.clone(), diagnostic.related.clone()))
        .collect::<Vec<_>>();
    assert_eq!(overlaps, vec![(id(3), Some(id(4)))]);
}
#[test]
fn changed_lifetime_cannot_restore_focus() {
    let mut s = fixture();
    let mut state = UiFocusState::default();
    ui_focus_transition(&resolve(&s), &mut state, UiFocusCommand::Set(id(1)));
    scope(&mut s, 2, true, 3);
    ui_focus_transition(&resolve(&s), &mut state, UiFocusCommand::Reconcile);
    let mut report = resolve(&s);
    report.routing.lifetimes.insert(id(1), 2);
    ui_focus_transition(&report, &mut state, UiFocusCommand::Reconcile);
    scope(&mut s, 2, false, 3);
    let mut report = resolve(&s);
    report.routing.lifetimes.insert(id(1), 2);
    assert_eq!(
        ui_focus_transition(&report, &mut state, UiFocusCommand::Reconcile),
        None
    );
}
#[test]
fn invalid_default_is_rejected() {
    let mut s = fixture();
    scope(&mut s, 2, true, 1);
    assert!(
        resolve_ui_layout(
            &s,
            &UiLayoutRequest {
                device: None,
                viewport: [640., 480.],
                scroll: BTreeMap::new()
            }
        )
        .unwrap_err()
        .contains("descendant")
    );
}

fn live(s: Scene) -> engine_core::Engine {
    let mut builder = engine_core::EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin).unwrap();
    builder
        .register_action("test", "Focus fixture action", -1., 1.)
        .unwrap();
    builder.build(s, 17).unwrap()
}
fn live_report(e: &engine_core::Engine) -> UiLayoutReport {
    resolve_world_ui_layout(
        e.world(),
        &UiLayoutRequest {
            device: None,
            viewport: [640., 480.],
            scroll: BTreeMap::new(),
        },
    )
    .unwrap()
}
#[test]
fn live_entity_batch_replacement_invalidates_target_history() {
    let source = fixture();
    let replacement = source.entities[&id(1)].clone();
    let mut engine = live(source);
    let mut state = UiFocusState::default();
    ui_focus_transition(
        &live_report(&engine),
        &mut state,
        UiFocusCommand::Set(id(1)),
    );
    engine = engine
        .edited_candidate(|w| {
            w.apply_entity_batch(engine_core::EntityBatch {
                despawn: [id(1)].into(),
                ..Default::default()
            })?;
            w.apply_entity_batch(engine_core::EntityBatch {
                spawn: BTreeMap::from([(id(1), replacement)]),
                ..Default::default()
            })?;
            Ok(())
        })
        .unwrap();
    assert_ne!(engine.world().entity_generation(&id(1)), Some(0));
    assert_eq!(
        ui_focus_transition(&live_report(&engine), &mut state, UiFocusCommand::Reconcile),
        None
    );
}
#[test]
fn covered_hidden_or_disabled_target_cannot_restore() {
    for disabled in [false, true] {
        let mut s = fixture();
        let mut state = UiFocusState::default();
        ui_focus_transition(&resolve(&s), &mut state, UiFocusCommand::Set(id(1)));
        scope(&mut s, 2, true, 3);
        ui_focus_transition(&resolve(&s), &mut state, UiFocusCommand::Reconcile);
        if disabled {
            s.entities
                .get_mut(&id(1))
                .unwrap()
                .components
                .insert(UI_STYLE.into(), serde_json::json!({"disabled":true}));
        } else {
            s.entities
                .get_mut(&id(1))
                .unwrap()
                .components
                .get_mut(UI)
                .unwrap()["visible"] = false.into();
        }
        ui_focus_transition(&resolve(&s), &mut state, UiFocusCommand::Reconcile);
        scope(&mut s, 2, false, 3);
        assert_eq!(
            ui_focus_transition(&resolve(&s), &mut state, UiFocusCommand::Reconcile),
            None
        );
    }
}
#[test]
fn unrelated_nonmodal_cannot_steal_modal_keyboard_and_empty_modal_blocks() {
    let mut s = fixture();
    scope(&mut s, 2, true, 3);
    s.entities.get_mut(&id(1)).unwrap().components.insert(
        UI_FOCUS_SCOPE.into(),
        serde_json::json!({"modal":false,"order":100}),
    );
    let report = resolve(&s);
    assert_eq!(report.routing.active_modal, Some(id(2)));
    assert!(report.focus_order.iter().all(|v| v != &id(1)));
    s.entities
        .get_mut(&id(2))
        .unwrap()
        .components
        .get_mut(UI_FOCUS_SCOPE)
        .unwrap()["default_focus"] = serde_json::Value::Null;
    for i in 2..=5 {
        s.entities
            .get_mut(&id(i))
            .unwrap()
            .components
            .get_mut(UI)
            .unwrap()["action"] = serde_json::Value::Null;
    }
    let report = resolve(&s);
    assert!(report.focus_order.is_empty());
    assert!(!report.elements[&id(1)].interactive);
    assert_eq!(
        ui_focus_transition(&report, &mut UiFocusState::default(), UiFocusCommand::Next),
        None
    );
}
#[test]
fn malformed_direction_reference_and_oversized_reports_are_bounded() {
    let mut report = resolve(&fixture());
    let mut state = UiFocusState::default();
    ui_focus_transition(&report, &mut state, UiFocusCommand::Set(id(1)));
    report.focus_order.push(id(999));
    ui_focus_transition(&report, &mut state, UiFocusCommand::Direction([1., 0.]));
    report.focus_order = vec![id(1); MAX_UI_ELEMENTS + 1];
    assert_eq!(
        ui_focus_transition(&report, &mut state, UiFocusCommand::Next),
        None
    );
}

#[test]
fn live_scope_replacement_does_not_reuse_scope_history() {
    let mut source = fixture();
    let mut panel = source.entities[&id(1)].clone();
    panel.components.get_mut(UI).unwrap()["action"] = serde_json::Value::Null;
    panel
        .components
        .insert(UI_FOCUS_SCOPE.into(), serde_json::json!({"active":false}));
    source.entities.insert(id(6), panel.clone());
    let mut engine = live(source);
    let mut state = UiFocusState::default();
    ui_focus_transition(
        &live_report(&engine),
        &mut state,
        UiFocusCommand::Set(id(1)),
    );
    engine = engine
        .edited_candidate(|w| {
            w.get_mut::<UiFocusScope>(&id(6)).unwrap().active = true;
            Ok(())
        })
        .unwrap();
    ui_focus_transition(&live_report(&engine), &mut state, UiFocusCommand::Reconcile);
    panel.components.get_mut(UI_FOCUS_SCOPE).unwrap()["active"] = true.into();
    engine = engine
        .edited_candidate(|w| {
            w.apply_entity_batch(engine_core::EntityBatch {
                despawn: [id(6)].into(),
                ..Default::default()
            })?;
            w.apply_entity_batch(engine_core::EntityBatch {
                spawn: BTreeMap::from([(id(6), panel)]),
                ..Default::default()
            })?;
            Ok(())
        })
        .unwrap();
    ui_focus_transition(&live_report(&engine), &mut state, UiFocusCommand::Reconcile);
    engine = engine
        .edited_candidate(|w| {
            w.get_mut::<UiFocusScope>(&id(6)).unwrap().active = false;
            Ok(())
        })
        .unwrap();
    assert_eq!(
        ui_focus_transition(&live_report(&engine), &mut state, UiFocusCommand::Reconcile),
        None
    );
}

fn back_scope(s: &mut Scene, modal: bool, back: &str) {
    s.entities.get_mut(&id(2)).unwrap().components.insert(
        UI_FOCUS_SCOPE.into(),
        serde_json::json!({"modal":modal,"back_action":back}),
    );
}
#[test]
fn back_action_is_modal_only_registered_and_absent_when_unset() {
    let mut s = fixture();
    back_scope(&mut s, false, "test");
    let mut builder = engine_core::EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin).unwrap();
    builder
        .register_action("test", "Focus fixture action", -1., 1.)
        .unwrap();
    assert!(builder.build(s.clone(), 17).is_err());
    back_scope(&mut s, true, "missing");
    let mut builder = engine_core::EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin).unwrap();
    builder
        .register_action("test", "Focus fixture action", -1., 1.)
        .unwrap();
    assert!(
        builder
            .build(s.clone(), 17)
            .err()
            .unwrap()
            .to_string()
            .contains("unregistered back action")
    );
    back_scope(&mut s, true, "test");
    assert!(live(s).world().has_action("test"));
    let json = serde_json::to_value(UiFocusScope::default()).unwrap();
    assert!(json.get("back_action").is_none());
    let back: UiFocusScope = serde_json::from_value(json.clone()).unwrap();
    assert_eq!(serde_json::to_value(back).unwrap(), json);
}
