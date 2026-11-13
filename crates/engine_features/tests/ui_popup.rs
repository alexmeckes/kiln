use engine_features::*;
use engine_model::{EntityDef, Scene};
use serde_json::json;
use std::collections::BTreeMap;
fn id(i: u32) -> String {
    format!("82000000-0000-4000-8000-{i:012x}")
}
fn fixture(mode: &str) -> Scene {
    let mut scene = Scene {
        schema_version: 1,
        id: id(0),
        label: "Popup".into(),
        entities: BTreeMap::new(),
    };
    let declarations = [
        (
            1,
            json!({UI:{"kind":"panel","rect":[0,0,300,200]},UI_LAYOUT:{"direction":"row","overflow":"clip"}}),
        ),
        (
            2,
            json!({UI:{"kind":"button","action":"test","rect":[240,160,40,32]},UI_LAYOUT:{"parent":id(1)}}),
        ),
        (
            3,
            json!({UI:{"kind":"panel","rect":[0,0,120,60],"z_index":100},UI_LAYOUT:{"parent":id(2)},UI_POPUP:{"anchor":id(2),"mode":mode,"delay_ms":100}}),
        ),
        (
            4,
            json!({UI:{"text":"Details","rect":[4,4,100,24],"z_index":101},UI_LAYOUT:{"parent":id(3)}}),
        ),
    ];
    for (i, components) in declarations {
        scene.entities.insert(
            id(i),
            EntityDef {
                label: id(i),
                parent: None,
                components: serde_json::from_value(components).unwrap(),
            },
        );
    }
    scene
}
fn report(scene: &Scene) -> UiLayoutReport {
    resolve_ui_layout(
        scene,
        &UiLayoutRequest {
            device: None,
            viewport: [320., 240.],
            scroll: BTreeMap::new(),
        },
    )
    .unwrap()
}
fn sample(elapsed_ms: u64, hovered: Option<u32>, focused: Option<u32>) -> UiPopupSample {
    UiPopupSample {
        elapsed_ms,
        pointer: None,
        hovered: hovered.map(id),
        focused: focused.map(id),
    }
}
#[test]
fn layout_detaches_from_flow_flips_clamps_and_preserves_local_geometry() {
    let scene = fixture("tooltip");
    let r = report(&scene);
    assert_eq!(r.elements[&id(2)].rect, [240., 160., 40., 32.]);
    // Bottom does not fit, top does. Cross-axis position clamps to right margin.
    assert_eq!(r.elements[&id(3)].rect, [196., 92., 120., 60.]);
    assert_eq!(r.elements[&id(4)].rect, [200., 96., 100., 24.]);
    assert!(!r.elements[&id(3)].visible);
    assert_eq!(r.popups[&id(3)].visible_members, vec![id(3), id(4)]);
    assert_eq!(r.elements[&id(1)].content_size, [300., 200.]);
}
#[test]
fn measured_text_survives_popup_repositioning_and_repeated_observations() {
    let mut scene = fixture("manual");
    let anchor = scene.entities.get_mut(&id(2)).unwrap();
    anchor.components.get_mut(UI).unwrap()["text"] = json!("Anchor");
    anchor.components.insert(UI_TEXT.into(), json!({}));
    let child = scene.entities.get_mut(&id(4)).unwrap();
    child.components.insert(UI_TEXT.into(), json!({}));
    child.components.get_mut(UI_LAYOUT).unwrap()["padding"] = json!([2, 3, 4, 5]);
    let before = serde_json::to_value(&scene).unwrap();
    let first = report(&scene);
    assert_eq!(
        first.elements[&id(2)].text.as_ref().unwrap().plain_text,
        "Anchor"
    );
    let mut expected = measure_ui_text(&UiText::default(), "Details", 16., [1.; 4], 92.).unwrap();
    for fragment in &mut expected.fragments {
        fragment.position[0] += 5.;
        fragment.position[1] += 2.;
    }
    assert_eq!(
        serde_json::to_value(first.elements[&id(4)].text.as_ref().unwrap()).unwrap(),
        serde_json::to_value(expected).unwrap()
    );
    resolve_ui_layout(
        &scene,
        &UiLayoutRequest {
            device: None,
            viewport: [200., 180.],
            scroll: BTreeMap::new(),
        },
    )
    .unwrap();
    assert_eq!(
        serde_json::to_value(report(&scene)).unwrap(),
        serde_json::to_value(first).unwrap()
    );
    assert_eq!(serde_json::to_value(&scene).unwrap(), before);
}

#[test]
fn hover_focus_delay_and_departure_are_transient_and_do_not_tick() {
    let mut r = report(&fixture("tooltip"));
    let original = serde_json::to_value(&r).unwrap();
    let mut state = UiPopupState::default();
    ui_popup_transition(&mut r, &mut state, sample(1000, Some(2), None));
    ui_popup_transition(&mut r, &mut state, sample(1099, Some(2), None));
    assert!(!r.elements[&id(3)].visible);
    // Focus and hover form one activation condition, without restarting delay.
    ui_popup_transition(&mut r, &mut state, sample(1100, None, Some(2)));
    assert!(r.elements[&id(3)].visible);
    assert!(r.elements[&id(4)].visible);
    assert!(!r.elements[&id(3)].interactive);
    assert!(!r.focus_order.contains(&id(3)));
    ui_popup_transition(&mut r, &mut state, sample(1101, None, None));
    assert!(!r.elements[&id(3)].visible);
    assert_eq!(serde_json::to_value(&r).unwrap(), original);
}
#[test]
fn tooltip_lifetime_source_and_backwards_clock_restart_delay() {
    let mut r = report(&fixture("tooltip"));
    let mut state = UiPopupState::default();
    ui_popup_transition(&mut r, &mut state, sample(100, Some(2), None));
    ui_popup_transition(&mut r, &mut state, sample(200, Some(2), None));
    assert!(r.elements[&id(3)].visible);
    r.popups.get_mut(&id(3)).unwrap().anchor_generation += 1;
    ui_popup_transition(&mut r, &mut state, sample(201, Some(2), None));
    assert!(!r.elements[&id(3)].visible);
    ui_popup_transition(&mut r, &mut state, sample(301, Some(2), None));
    assert!(r.elements[&id(3)].visible);
    r.popups.get_mut(&id(3)).unwrap().declaration.gap += 1.;
    ui_popup_transition(&mut r, &mut state, sample(302, Some(2), None));
    assert!(!r.elements[&id(3)].visible);
    ui_popup_transition(&mut r, &mut state, sample(402, Some(2), None));
    ui_popup_transition(&mut r, &mut state, sample(1, Some(2), None));
    assert!(!r.elements[&id(3)].visible);
    ui_popup_transition(&mut r, &mut state, sample(2, Some(2), None));
    ui_popup_transition(&mut r, &mut state, sample(102, Some(2), None));
    assert!(r.elements[&id(3)].visible);
    let observation = UiPopupObservation::default();
    ui_popup_observation_transition(&observation, &mut state, sample(103, Some(2), None));
    ui_popup_transition(&mut r, &mut state, sample(104, Some(2), None));
    assert!(!r.elements[&id(3)].visible);
}
#[test]
fn anchor_visibility_clipping_disabled_and_modal_suppress_subtree() {
    for mode in ["tooltip", "manual"] {
        let mut scene = fixture(mode);
        let root = scene.entities.get_mut(&id(1)).unwrap();
        root.components
            .insert(UI_FOCUS_SCOPE.into(), json!({"active":true,"modal":true}));
        let mut modal = EntityDef {
            label: "Unrelated modal".into(),
            parent: None,
            components: BTreeMap::new(),
        };
        modal.components.insert(UI.into(), json!({"kind":"panel"}));
        modal.components.insert(
            UI_FOCUS_SCOPE.into(),
            json!({"active":true,"modal":true,"order":10}),
        );
        scene.entities.insert(id(5), modal);
        let r = report(&scene);
        assert!(!r.popups[&id(3)].available);
        assert!(!r.elements[&id(4)].visible);
        scene.entities.remove(&id(5));
        scene
            .entities
            .get_mut(&id(2))
            .unwrap()
            .components
            .get_mut(UI)
            .unwrap()["visible"] = false.into();
        assert!(!report(&scene).popups[&id(3)].available);
        scene
            .entities
            .get_mut(&id(2))
            .unwrap()
            .components
            .get_mut(UI)
            .unwrap()["visible"] = true.into();
        scene
            .entities
            .get_mut(&id(2))
            .unwrap()
            .components
            .get_mut(UI)
            .unwrap()["rect"] = json!([400, 0, 40, 32]);
        assert!(!report(&scene).popups[&id(3)].available);
    }
}
#[test]
fn manual_popup_remains_interactive_and_tooltip_rejects_controls_and_scopes() {
    let mut scene = fixture("manual");
    scene.entities.get_mut(&id(4)).unwrap().components.insert(
        UI.into(),
        json!({"kind":"button","action":"test","rect":[4,4,100,24]}),
    );
    let r = report(&scene);
    assert!(r.elements[&id(4)].interactive);
    assert!(r.focus_order.contains(&id(4)));
    scene
        .entities
        .get_mut(&id(3))
        .unwrap()
        .components
        .get_mut(UI_POPUP)
        .unwrap()["mode"] = "tooltip".into();
    assert!(
        resolve_ui_layout(
            &scene,
            &UiLayoutRequest {
                device: None,
                viewport: [320., 240.],
                scroll: BTreeMap::new()
            }
        )
        .unwrap_err()
        .contains("noninteractive")
    );
    scene = fixture("manual");
    scene
        .entities
        .get_mut(&id(4))
        .unwrap()
        .components
        .insert(UI_FOCUS_SCOPE.into(), json!({}));
    assert!(
        resolve_ui_layout(
            &scene,
            &UiLayoutRequest {
                device: None,
                viewport: [320., 240.],
                scroll: BTreeMap::new()
            }
        )
        .unwrap_err()
        .contains("focus scopes")
    );
}
#[test]
fn rejects_missing_anchor_nested_popups_and_parent_mismatch() {
    for (anchor, parent) in [(id(9), id(9)), (id(4), id(4)), (id(2), id(1))] {
        let mut scene = fixture("tooltip");
        let entity = scene.entities.get_mut(&id(3)).unwrap();
        entity.components.get_mut(UI_POPUP).unwrap()["anchor"] = anchor.into();
        entity.components.get_mut(UI_LAYOUT).unwrap()["parent"] = parent.into();
        assert!(
            resolve_ui_layout(
                &scene,
                &UiLayoutRequest {
                    device: None,
                    viewport: [320., 240.],
                    scroll: BTreeMap::new()
                }
            )
            .is_err()
        );
    }
}
#[test]
fn viewport_sizing_oversize_clip_offsets_and_ancestral_clip_breakout() {
    let mut scene = fixture("manual");
    scene
        .entities
        .get_mut(&id(1))
        .unwrap()
        .components
        .get_mut(UI)
        .unwrap()["rect"] = json!([0, 0, 300, 180]);
    let r = report(&scene);
    // Anchor remains partly clipped at y180, popup still uses viewport clip.
    assert_eq!(r.elements[&id(2)].clip[3], 20.);
    assert_eq!(r.elements[&id(3)].clip, r.elements[&id(3)].rect);
    let entity = scene.entities.get_mut(&id(3)).unwrap();
    entity.components.get_mut(UI_LAYOUT).unwrap()["width"] = json!({"kind":"percent","value":100});
    entity.components.get_mut(UI_LAYOUT).unwrap()["height"] = json!({"kind":"px","value":400});
    entity.components.get_mut(UI).unwrap()["rect"] = json!([10, 12, 120, 60]);
    let r = report(&scene);
    assert_eq!(r.elements[&id(3)].rect, [4., 4., 320., 400.]);
    assert_eq!(r.elements[&id(3)].clip, [4., 4., 316., 236.]);
}
#[test]
fn live_save_keeps_declaration_without_device_delay_and_validates_sources() {
    let mut builder = engine_core::EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin).unwrap();
    builder.register_action("test", "test", -1., 1.).unwrap();
    let mut engine = builder.build(fixture("tooltip"), 7).unwrap();
    let before = serde_json::to_value(engine.checkpoint().unwrap()).unwrap();
    let mut r = resolve_world_ui_layout(
        engine.world(),
        &UiLayoutRequest {
            device: None,
            viewport: [320., 240.],
            scroll: BTreeMap::new(),
        },
    )
    .unwrap();
    let projection = ui_scene(engine.world()).unwrap();
    assert_eq!(
        resolve_ui_layout(
            &projection,
            &UiLayoutRequest {
                device: None,
                viewport: [320., 240.],
                scroll: BTreeMap::new()
            }
        )
        .unwrap(),
        r,
        "Compatibility UI projection must retain popup declarations and geometry",
    );
    let mut state = UiPopupState::default();
    ui_popup_transition(&mut r, &mut state, sample(100, Some(2), None));
    ui_popup_transition(&mut r, &mut state, sample(200, Some(2), None));
    assert!(r.elements[&id(3)].visible);
    assert_eq!(
        serde_json::to_value(engine.checkpoint().unwrap()).unwrap(),
        before
    );
    let checkpoint = engine.checkpoint().unwrap();
    engine.restore(checkpoint).unwrap();
    let restored = resolve_world_ui_layout(
        engine.world(),
        &UiLayoutRequest {
            device: None,
            viewport: [320., 240.],
            scroll: BTreeMap::new(),
        },
    )
    .unwrap();
    assert_eq!(restored.popups[&id(3)].declaration.anchor, id(2));
    assert!(!restored.elements[&id(3)].visible);
}

#[test]
fn decorative_and_focusable_anchor_descendants_share_activation_and_exclude_popups() {
    let mut scene = fixture("tooltip");
    scene.entities.insert(
        id(5),
        EntityDef {
            label: "Decoration".into(),
            parent: None,
            components: BTreeMap::from([
                (UI.into(), json!({"text":"Decoration","rect":[0,0,40,16]})),
                (UI_LAYOUT.into(), json!({"parent":id(2)})),
            ]),
        },
    );
    let mut r = report(&scene);
    assert_eq!(r.popups[&id(3)].trigger_members, vec![id(2), id(5)]);
    let mut state = UiPopupState::default();
    ui_popup_transition(&mut r, &mut state, sample(100, Some(2), None));
    ui_popup_transition(&mut r, &mut state, sample(200, Some(5), None));
    assert!(r.elements[&id(3)].visible);
    ui_popup_transition(&mut r, &mut state, sample(201, None, Some(5)));
    assert!(r.elements[&id(3)].visible);
    ui_popup_transition(&mut r, &mut state, sample(202, Some(4), None));
    assert!(!r.elements[&id(3)].visible);
}

#[test]
fn shared_pointer_hit_supports_passive_anchors_and_passes_decorations() {
    let mut scene = fixture("tooltip");
    scene
        .entities
        .get_mut(&id(2))
        .unwrap()
        .components
        .insert(UI.into(), json!({"kind":"panel","rect":[240,160,40,32]}));
    scene.entities.insert(
        id(5),
        EntityDef {
            label: "Unrelated decoration".into(),
            parent: None,
            components: BTreeMap::from([(
                UI.into(),
                json!({"text":"Overlay","rect":[240,160,40,32],"z_index":900}),
            )]),
        },
    );
    let mut r = report(&scene);
    assert!(!r.popup_hover_surfaces.contains_key(&id(5)));
    assert!(r.popup_hover_surfaces.contains_key(&id(2)));
    assert!(!r.popup_hover_surfaces.contains_key(&id(3)));
    let pointer_sample = |elapsed_ms| UiPopupSample {
        elapsed_ms,
        pointer: Some([250., 170.]),
        hovered: Some(id(9)),
        focused: None,
    };
    let mut state = UiPopupState::default();
    ui_popup_transition(&mut r, &mut state, pointer_sample(1));
    ui_popup_transition(&mut r, &mut state, pointer_sample(101));
    assert!(r.elements[&id(3)].visible);
    scene.entities.get_mut(&id(5)).unwrap().components.insert(
        UI.into(),
        json!({"kind":"button","action":"test","rect":[240,160,40,32],"z_index":900}),
    );
    let mut r = report(&scene);
    ui_popup_transition(&mut r, &mut state, pointer_sample(102));
    assert!(!r.elements[&id(3)].visible);
}

#[test]
fn tooltip_rejects_scroll_and_unbounded_device_clock_resets() {
    let mut scene = fixture("tooltip");
    scene
        .entities
        .get_mut(&id(4))
        .unwrap()
        .components
        .get_mut(UI_LAYOUT)
        .unwrap()["overflow"] = "scroll".into();
    assert!(
        resolve_ui_layout(
            &scene,
            &UiLayoutRequest {
                device: None,
                viewport: [320., 240.],
                scroll: BTreeMap::new()
            }
        )
        .unwrap_err()
        .contains("noninteractive")
    );
    let mut r = report(&fixture("tooltip"));
    let mut state = UiPopupState::default();
    ui_popup_transition(&mut r, &mut state, sample(1, Some(2), None));
    ui_popup_transition(&mut r, &mut state, sample(101, Some(2), None));
    assert!(r.elements[&id(3)].visible);
    ui_popup_transition(
        &mut r,
        &mut state,
        sample(MAX_UI_POPUP_ELAPSED_MS + 1, Some(2), None),
    );
    assert!(!r.elements[&id(3)].visible);
}
