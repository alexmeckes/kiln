use engine_core::EngineBuilder;
use engine_features::*;
use engine_model::{EntityDef, Scene};
use serde_json::{Value, json};
use std::collections::BTreeMap;

fn id(index: usize) -> String {
    format!("81000000-0000-4000-8000-{index:012x}")
}

fn scene() -> Scene {
    Scene {
        schema_version: 1,
        id: id(0),
        label: "UI layout fixture".into(),
        entities: BTreeMap::new(),
    }
}

fn add(scene: &mut Scene, index: usize, rect: [f32; 4], layout: Option<Value>) {
    let mut components = BTreeMap::from([(
        UI.into(),
        serde_json::to_value(UiElement {
            kind: UiKind::Panel,
            rect,
            ..Default::default()
        })
        .unwrap(),
    )]);
    if let Some(layout) = layout {
        components.insert(UI_LAYOUT.into(), layout);
    }
    scene.entities.insert(
        id(index),
        EntityDef {
            label: format!("UI {index}"),
            parent: None,
            components,
        },
    );
}

fn component<'a>(scene: &'a mut Scene, index: usize, name: &str) -> &'a mut Value {
    scene
        .entities
        .get_mut(&id(index))
        .unwrap()
        .components
        .get_mut(name)
        .unwrap()
}

fn resolve(scene: &Scene, viewport: [f32; 2]) -> UiLayoutReport {
    resolve_ui_layout(
        scene,
        &UiLayoutRequest {
            device: None,
            viewport,
            scroll: BTreeMap::new(),
        },
    )
    .unwrap()
}

#[test]
fn wrapped_rows_and_columns_keep_exact_fit_boundaries_and_uuid_ties() {
    for direction in ["row", "column"] {
        let mut scene = scene();
        add(
            &mut scene,
            1,
            [0., 0., 100., 100.],
            Some(json!({
                "direction":direction,"wrap":true,"gap":10
            })),
        );
        let empty = resolve(&scene, [200., 200.]);
        assert_eq!(empty.elements.len(), 1);
        assert_eq!(empty.elements[&id(1)].content_size, [100., 100.]);
        for index in [4, 3, 2] {
            add(
                &mut scene,
                index,
                [0., 0., 45., 45.],
                Some(json!({
                    "parent":id(1),"order":if index == 3 { 0 } else { 1 }
                })),
            );
        }
        let before = scene.clone();
        let report = resolve(&scene, [200., 200.]);
        let positions = if direction == "row" {
            [[0., 0.], [55., 0.], [0., 55.]]
        } else {
            [[0., 0.], [0., 55.], [55., 0.]]
        };
        for (index, [x, y]) in [3, 2, 4].into_iter().zip(positions) {
            assert_eq!(report.elements[&id(index)].rect, [x, y, 45., 45.]);
        }
        assert_eq!(report, resolve(&scene, [200., 200.]));
        assert_eq!(scene, before);
    }
}

#[test]
fn legacy_anchors_and_fitting_are_exact_and_query_is_immutable() {
    let mut scene = scene();
    for (index, anchor) in [
        UiAnchor::TopLeft,
        UiAnchor::TopRight,
        UiAnchor::BottomLeft,
        UiAnchor::BottomRight,
        UiAnchor::Center,
    ]
    .into_iter()
    .enumerate()
    {
        for fit in [false, true] {
            let number = index * 2 + usize::from(fit) + 1;
            add(&mut scene, number, [37., 13., 500., 80.], None);
            component(&mut scene, number, UI)["anchor"] = serde_json::to_value(anchor).unwrap();
            component(&mut scene, number, UI)["fit_viewport"] = json!(fit);
        }
    }
    let before = scene.clone();
    for viewport in [[800., 600.], [320., 120.], [1., 1.]] {
        let report = resolve(&scene, viewport);
        for (id, entity) in &scene.entities {
            let element: UiElement = serde_json::from_value(entity.components[UI].clone()).unwrap();
            assert_eq!(
                report.elements[id].rect,
                layout_ui(&element, viewport).unwrap()
            );
        }
    }
    assert_eq!(scene, before);
}

#[test]
fn row_percent_weighted_fill_and_uuid_order_resize_deterministically() {
    let mut scene = scene();
    add(
        &mut scene,
        1,
        [0., 0., 300., 100.],
        Some(
            json!({"direction":"row", "width":{"kind":"percent","value":100},"padding":[10,10,10,10],"gap":10,"align":"stretch"}),
        ),
    );
    // Insert in reverse UUID order: presentation order must remain explicit.
    add(
        &mut scene,
        4,
        [0., 0., 1., 1.],
        Some(json!({"parent":id(1),"width":{"kind":"fill","value":3}})),
    );
    add(
        &mut scene,
        3,
        [0., 0., 1., 1.],
        Some(json!({"parent":id(1),"width":{"kind":"fill","value":1}})),
    );
    add(
        &mut scene,
        2,
        [0., 0., 1., 1.],
        Some(json!({"parent":id(1),"width":{"kind":"percent","value":20}})),
    );
    let report = resolve(&scene, [320., 300.]);
    assert_eq!(report.elements[&id(2)].rect, [10., 10., 60., 80.]);
    assert_eq!(report.elements[&id(3)].rect, [80., 10., 55., 80.]);
    assert_eq!(report.elements[&id(4)].rect, [145., 10., 165., 80.]);
    let wide = resolve(&scene, [520., 300.]);
    assert_eq!(wide.elements[&id(4)].rect, [225., 10., 285., 80.]);
    component(&mut scene, 4, UI_LAYOUT)["order"] = json!(-1);
    assert_eq!(resolve(&scene, [320., 300.]).elements[&id(4)].rect[0], 10.);
}

#[test]
fn mixed_min_max_constraints_reallocate_without_false_overflow() {
    let mut scene = scene();
    add(
        &mut scene,
        1,
        [0., 0., 100., 40.],
        Some(json!({"direction":"row"})),
    );
    for index in [2, 3] {
        add(
            &mut scene,
            index,
            [0., 0., 1., 40.],
            Some(json!({"parent":id(1),"width":{"kind":"fill","value":1}})),
        );
    }
    for (first_min, first_max, second_min, second_max, expected) in [
        (0., 40., 80., 100., [20., 80.]),
        (80., 100., 0., 10., [90., 10.]),
        (60., 100., 60., 100., [60., 60.]),
        (0., 30., 0., 30., [30., 30.]),
    ] {
        component(&mut scene, 2, UI_LAYOUT)["min_size"] = json!([first_min, 0]);
        component(&mut scene, 2, UI_LAYOUT)["max_size"] = json!([first_max, 100]);
        component(&mut scene, 3, UI_LAYOUT)["min_size"] = json!([second_min, 0]);
        component(&mut scene, 3, UI_LAYOUT)["max_size"] = json!([second_max, 100]);
        let report = resolve(&scene, [200., 100.]);
        assert_eq!(
            [
                report.elements[&id(2)].rect[2],
                report.elements[&id(3)].rect[2]
            ],
            expected
        );
        assert_eq!(
            report
                .diagnostics
                .iter()
                .any(|d| d.entity == id(1) && d.code == "ui_overflow"),
            expected.iter().sum::<f32>() > 100.
        );
    }
}

#[test]
fn column_justify_cross_alignment_and_nested_overlay_use_padded_space() {
    let mut scene = scene();
    add(
        &mut scene,
        1,
        [10., 10., 200., 200.],
        Some(
            json!({"direction":"column","padding":[10,20,10,20],"justify":"space_between","align":"end"}),
        ),
    );
    add(
        &mut scene,
        2,
        [0., 0., 40., 30.],
        Some(json!({"parent":id(1)})),
    );
    add(
        &mut scene,
        3,
        [0., 0., 60., 50.],
        Some(json!({"parent":id(1)})),
    );
    add(
        &mut scene,
        4,
        [5., 7., 20., 20.],
        Some(json!({"parent":id(3)})),
    );
    component(&mut scene, 4, UI)["anchor"] = json!("bottom_right");
    let report = resolve(&scene, [400., 300.]);
    assert_eq!(report.elements[&id(2)].rect, [150., 20., 40., 30.]);
    assert_eq!(report.elements[&id(3)].rect, [130., 150., 60., 50.]);
    assert_eq!(report.elements[&id(4)].rect, [165., 173., 20., 20.]);
}

#[test]
fn scrolling_clamps_offsets_and_intersects_every_ancestor_clip() {
    let mut scene = scene();
    add(
        &mut scene,
        1,
        [10., 10., 120., 100.],
        Some(json!({"direction":"column","padding":[10,10,10,10],"overflow":"scroll"})),
    );
    for index in 2..=4 {
        add(
            &mut scene,
            index,
            [0., 0., 100., 60.],
            Some(json!({"parent":id(1)})),
        );
        component(&mut scene, index, UI)["kind"] = json!("button");
        component(&mut scene, index, UI)["action"] = json!("select");
    }
    let request = UiLayoutRequest {
        device: None,
        viewport: [300., 200.],
        scroll: BTreeMap::from([(id(1), [999., 999.])]),
    };
    let report = resolve_ui_layout(&scene, &request).unwrap();
    let panel = &report.elements[&id(1)];
    assert_eq!(panel.content_size, [100., 180.]);
    assert!(panel.scrollable);
    assert_eq!(panel.scroll_max, [0., 100.]);
    assert_eq!(panel.scroll, [0., 100.]);
    assert!(!report.elements[&id(2)].visible);
    assert_eq!(report.elements[&id(3)].rect, [20., -20., 100., 60.]);
    assert_eq!(report.elements[&id(3)].clip, [20., 20., 100., 20.]);
    assert_eq!(report.elements[&id(4)].clip, [20., 40., 100., 60.]);
    assert_eq!(report.focus_order, vec![id(3), id(4)]);
    let negative = resolve_ui_layout(
        &scene,
        &UiLayoutRequest {
            device: None,
            scroll: BTreeMap::from([(id(1), [-10., -20.])]),
            ..request
        },
    )
    .unwrap();
    assert_eq!(negative.elements[&id(1)].scroll, [0., 0.]);
}

#[test]
fn visibility_and_focus_follow_ui_tree_not_transform_parent_or_stick() {
    let mut scene = scene();
    add(&mut scene, 1, [0., 0., 200., 100.], None);
    add(
        &mut scene,
        2,
        [0., 0., 50., 40.],
        Some(json!({"parent":id(1),"order":2})),
    );
    add(
        &mut scene,
        3,
        [60., 0., 50., 40.],
        Some(json!({"parent":id(1),"order":1})),
    );
    scene
        .entities
        .get_mut(&id(2))
        .unwrap()
        .components
        .insert(UI_CONTROL.into(), json!({"kind":"hold","action":"jump"}));
    scene.entities.get_mut(&id(3)).unwrap().components.insert(
        UI_CONTROL.into(),
        json!({"kind":"stick","x_action":"x","y_action":"y"}),
    );
    assert_eq!(resolve(&scene, [300., 200.]).focus_order, vec![id(2)]);
    scene
        .entities
        .get_mut(&id(1))
        .unwrap()
        .components
        .insert(UI_STATE.into(), json!({"text":"","visible":false}));
    let hidden = resolve(&scene, [300., 200.]);
    assert!(hidden.focus_order.is_empty());
    assert!(
        hidden
            .elements
            .values()
            .all(|element| !element.visible && !element.interactive)
    );
    // Live state is authoritative and can show an authored hidden element.
    component(&mut scene, 1, UI)["visible"] = json!(false);
    component(&mut scene, 1, UI_STATE)["visible"] = json!(true);
    assert_eq!(resolve(&scene, [300., 200.]).focus_order, vec![id(2)]);
}

#[test]
fn visible_overflow_child_can_appear_outside_offscreen_parent() {
    let mut scene = scene();
    add(&mut scene, 1, [-100., 0., 50., 50.], Some(json!({})));
    add(
        &mut scene,
        2,
        [110., 0., 50., 50.],
        Some(json!({"parent":id(1)})),
    );
    let report = resolve(&scene, [200., 100.]);
    assert!(!report.elements[&id(1)].visible);
    assert!(report.elements[&id(2)].visible);
    assert!(
        report
            .diagnostics
            .iter()
            .any(|d| d.entity == id(1) && d.code == "ui_overflow")
    );
    component(&mut scene, 1, UI_LAYOUT)["overflow"] = json!("clip");
    assert!(!resolve(&scene, [200., 100.]).elements[&id(2)].visible);
}

#[test]
fn zero_inner_space_and_negative_content_are_safe_and_diagnosed() {
    let mut scene = scene();
    add(
        &mut scene,
        1,
        [0., 0., 10., 10.],
        Some(json!({"padding":[20,20,20,20],"overflow":"clip"})),
    );
    add(
        &mut scene,
        2,
        [0., 0., 100., 100.],
        Some(json!({"parent":id(1)})),
    );
    component(&mut scene, 2, UI)["fit_viewport"] = json!(true);
    let report = resolve(&scene, [100., 100.]);
    assert_eq!(report.elements[&id(2)].rect, [20., 20., 0., 0.]);
    assert!(!report.elements[&id(2)].visible);
    assert!(report.diagnostics.iter().any(|d| d.code == "ui_overflow"));
    component(&mut scene, 1, UI_LAYOUT)["padding"] = json!([0, 0, 0, 0]);
    component(&mut scene, 2, UI)["fit_viewport"] = json!(false);
    component(&mut scene, 2, UI)["rect"] = json!([-20, -20, 10, 10]);
    assert!(
        resolve(&scene, [100., 100.])
            .diagnostics
            .iter()
            .any(|d| d.entity == id(1) && d.code == "ui_overflow")
    );
}

#[test]
fn maximum_depth_ui_chain_distinguishes_a_cycle_from_an_extra_parent() {
    let mut scene = scene();
    let request = UiLayoutRequest {
        device: None,
        viewport: [320., 240.],
        scroll: BTreeMap::new(),
    };
    for index in 1..=MAX_UI_DEPTH {
        let parent = (index < MAX_UI_DEPTH).then(|| id(index + 1));
        add(
            &mut scene,
            index,
            [0., 0., 20., 20.],
            Some(json!({ "parent": parent })),
        );
    }
    assert_eq!(
        resolve_ui_layout(&scene, &request).unwrap().elements.len(),
        MAX_UI_DEPTH
    );

    component(&mut scene, MAX_UI_DEPTH, UI_LAYOUT)["parent"] = json!(id(1));
    assert_eq!(
        resolve_ui_layout(&scene, &request).unwrap_err(),
        format!("UI parent cycle at {}", id(1))
    );

    add(&mut scene, MAX_UI_DEPTH + 1, [0., 0., 20., 20.], None);
    component(&mut scene, MAX_UI_DEPTH, UI_LAYOUT)["parent"] = json!(id(MAX_UI_DEPTH + 1));
    assert_eq!(
        resolve_ui_layout(&scene, &request).unwrap_err(),
        format!("UI ancestry for {} exceeds32 levels", id(1))
    );
}

#[test]
fn malformed_tree_bounds_controls_and_scroll_requests_fail_before_layout() {
    let mut scene = scene();
    add(
        &mut scene,
        1,
        [0., 0., 100., 100.],
        Some(json!({"parent":id(2)})),
    );
    assert!(
        resolve_ui_layout(
            &scene,
            &UiLayoutRequest {
                device: None,
                viewport: [100., 100.],
                scroll: BTreeMap::new()
            }
        )
        .unwrap_err()
        .contains("missing")
    );
    add(
        &mut scene,
        2,
        [0., 0., 100., 100.],
        Some(json!({"parent":id(1)})),
    );
    assert!(
        resolve_ui_layout(
            &scene,
            &UiLayoutRequest {
                device: None,
                viewport: [100., 100.],
                scroll: BTreeMap::new()
            }
        )
        .unwrap_err()
        .contains("cycle")
    );
    scene.entities.remove(&id(2));
    component(&mut scene, 1, UI_LAYOUT)["parent"] = Value::Null;
    for request in [
        UiLayoutRequest {
            device: None,
            viewport: [f32::NAN, 100.],
            scroll: BTreeMap::new(),
        },
        UiLayoutRequest {
            device: None,
            viewport: [100., 100.],
            scroll: BTreeMap::from([(id(1), [0., 0.])]),
        },
    ] {
        assert!(resolve_ui_layout(&scene, &request).is_err());
    }
    scene
        .entities
        .get_mut(&id(1))
        .unwrap()
        .components
        .insert(UI_CONTROL.into(), json!({"kind":"hold","action":"jump"}));
    component(&mut scene, 1, UI)["kind"] = json!("button");
    component(&mut scene, 1, UI)["action"] = json!("jump");
    assert!(
        resolve_ui_layout(
            &scene,
            &UiLayoutRequest {
                device: None,
                viewport: [100., 100.],
                scroll: BTreeMap::new()
            }
        )
        .is_err()
    );
    scene
        .entities
        .get_mut(&id(1))
        .unwrap()
        .components
        .remove(UI);
    assert!(
        resolve_ui_layout(
            &scene,
            &UiLayoutRequest {
                device: None,
                viewport: [100., 100.],
                scroll: BTreeMap::new()
            }
        )
        .unwrap_err()
        .contains("requires")
    );
    assert!(
        validate_ui_layout(&UiLayout {
            width: Some(UiLength {
                kind: UiLengthKind::Fill,
                value: 0.
            }),
            ..Default::default()
        })
        .is_err()
    );
    assert!(serde_json::from_value::<UiLayout>(json!({"maxwidth":100})).is_err());
}

#[test]
fn ancestry_limit_and_registered_scene_validation_are_enforced() {
    let mut scene = scene();
    for index in 1..=32 {
        add(
            &mut scene,
            index,
            [0., 0., 100., 100.],
            Some(json!({"parent":if index==1 {Value::Null} else {json!(id(index-1))}})),
        );
    }
    resolve(&scene, [100., 100.]);
    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesTypesPlugin).unwrap();
    assert!(builder.build(scene.clone(), 1).is_ok());
    add(
        &mut scene,
        33,
        [0., 0., 100., 100.],
        Some(json!({"parent":id(32)})),
    );
    assert!(
        resolve_ui_layout(
            &scene,
            &UiLayoutRequest {
                device: None,
                viewport: [100., 100.],
                scroll: BTreeMap::new()
            }
        )
        .unwrap_err()
        .contains("32")
    );
    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesTypesPlugin).unwrap();
    assert!(builder.build(scene, 1).is_err());
}

#[test]
fn diagnostic_and_element_counts_are_bounded() {
    let mut scene = scene();
    for index in 1..=MAX_UI_ELEMENTS {
        add(&mut scene, index, [0., 0., 20., 20.], None);
        component(&mut scene, index, UI)["kind"] = json!("button");
        component(&mut scene, index, UI)["action"] = json!("select");
    }
    let report = resolve(&scene, [100., 100.]);
    assert_eq!(report.elements.len(), MAX_UI_ELEMENTS);
    assert_eq!(report.diagnostics.len(), MAX_UI_DIAGNOSTICS);
    assert_eq!(
        report.diagnostics.last().unwrap().code,
        "ui_diagnostics_truncated"
    );
    add(&mut scene, MAX_UI_ELEMENTS + 1, [0., 0., 20., 20.], None);
    assert!(
        resolve_ui_layout(
            &scene,
            &UiLayoutRequest {
                device: None,
                viewport: [100., 100.],
                scroll: BTreeMap::new()
            }
        )
        .unwrap_err()
        .contains("1024")
    );
}

#[test]
fn fractional_geometry_survives_json_transport_without_rounding() {
    let mut scene = scene();
    add(
        &mut scene,
        1,
        [0., 0., 100., 40.],
        Some(json!({"width":{"kind":"percent","value":33.3}})),
    );
    let expected = resolve(&scene, [317., 121.]);
    let transported: UiLayoutReport =
        serde_json::from_str(&serde_json::to_string(&expected).unwrap()).unwrap();
    assert_eq!(expected, transported);
    assert_eq!(
        expected.elements[&id(1)].rect[2].to_bits(),
        (317_f32 * (33.3_f32 / 100.)).to_bits()
    );
}

#[test]
fn contained_fractional_spans_preserve_bits_without_false_clipping() {
    let mut scene = scene();
    add(
        &mut scene,
        1,
        [12., 62., 280., 220.],
        Some(json!({"width":{"kind":"percent","value":55},"height":{"kind":"percent","value":45}})),
    );
    let report = resolve(&scene, [320., 568.]);
    let list = &report.elements[&id(1)];
    assert_eq!(list.rect, [12., 62., 176., 568_f32 * 0.45_f32]);
    assert_eq!(list.clip, list.rect);
    assert!(
        !report
            .diagnostics
            .iter()
            .any(|item| item.code == "ui_clipped")
    );

    // Clip only X. The unchanged Y span must still retain its original bits;
    // a full-rectangle containment shortcut alone would not protect this case.
    component(&mut scene, 1, UI_LAYOUT)["width"] = json!({"kind":"px","value":400});
    let report = resolve(&scene, [320., 568.]);
    let list = &report.elements[&id(1)];
    assert_eq!(list.clip[2], 308.);
    assert_eq!(list.clip[3].to_bits(), list.rect[3].to_bits());
    assert!(
        report
            .diagnostics
            .iter()
            .any(|item| item.code == "ui_clipped")
    );
}

#[test]
fn intrinsic_containers_measure_nested_hidden_children_and_padding() {
    let mut scene = scene();
    let auto = json!({"kind":"auto","value":0});
    add(
        &mut scene,
        1,
        [0., 0., 1., 1.],
        Some(json!({"direction":"column","width":auto,"height":auto,"padding":[2,3,4,5],"gap":7})),
    );
    add(
        &mut scene,
        2,
        [0., 0., 1., 1.],
        Some(json!({"parent":id(1),"direction":"row","width":auto,"height":auto,"gap":3})),
    );
    add(
        &mut scene,
        3,
        [0., 0., 20., 10.],
        Some(json!({"parent":id(2)})),
    );
    add(
        &mut scene,
        4,
        [0., 0., 30., 15.],
        Some(json!({"parent":id(2)})),
    );
    component(&mut scene, 4, UI)["visible"] = json!(false);
    add(
        &mut scene,
        5,
        [0., 0., 40., 8.],
        Some(json!({"parent":id(1),"order":1})),
    );
    let report = resolve(&scene, [320., 240.]);
    assert_eq!(report.elements[&id(1)].rect, [0., 0., 61., 36.]);
    assert_eq!(report.elements[&id(2)].rect, [5., 2., 53., 15.]);
    assert!(!report.elements[&id(4)].visible);
}

#[test]
fn intrinsic_height_remeasures_nested_wrapped_text_at_final_width() {
    let mut scene = scene();
    let auto = json!({"kind":"auto","value":0});
    add(
        &mut scene,
        1,
        [0., 0., 1., 1.],
        Some(
            json!({"direction":"column","width":{"kind":"px","value":90},"height":auto,"align":"stretch","padding":[4,5,4,5]}),
        ),
    );
    add(
        &mut scene,
        2,
        [0., 0., 1., 1.],
        Some(json!({"parent":id(1),"direction":"column","height":auto,"align":"stretch"})),
    );
    add(
        &mut scene,
        3,
        [0., 0., 1., 1.],
        Some(json!({"parent":id(2),"height":auto})),
    );
    component(&mut scene, 3, UI)["text"] = json!("A long line that wraps across several lines");
    scene
        .entities
        .get_mut(&id(3))
        .unwrap()
        .components
        .insert(UI_TEXT.into(), json!({"wrap":"word"}));
    let report = resolve(&scene, [320., 240.]);
    let text = &report.elements[&id(3)];
    assert_eq!(text.rect[2], 80.);
    assert!(text.text.as_ref().unwrap().line_count > 1);
    assert_eq!(report.elements[&id(2)].rect[3], text.rect[3]);
    assert_eq!(report.elements[&id(1)].rect[3], text.rect[3] + 8.);
}

#[test]
fn intrinsic_grid_overlay_and_wrapped_row_have_bounded_natural_sizes() {
    for (direction, expected) in [
        ("grid", [64., 34.]),
        ("overlay", [30., 15.]),
        ("row", [68., 15.]),
    ] {
        let mut scene = scene();
        let auto = json!({"kind":"auto","value":0});
        add(
            &mut scene,
            1,
            [0., 0., 1., 1.],
            Some(json!({"direction":direction,"width":auto,"height":auto,"gap":4,"columns":[1,2]})),
        );
        for (index, width) in [(2, 20.), (3, 30.), (4, 10.)] {
            add(
                &mut scene,
                index,
                [0., 0., width, 15.],
                Some(json!({"parent":id(1)})),
            );
        }
        let report = resolve(&scene, [320., 240.]);
        assert_eq!(&report.elements[&id(1)].rect[2..], &expected, "{direction}");
    }
    let mut scene = scene();
    add(
        &mut scene,
        1,
        [0., 0., 1., 1.],
        Some(
            json!({"direction":"row","wrap":true,"width":{"kind":"px","value":50},"height":{"kind":"auto","value":0},"gap":4}),
        ),
    );
    for index in 2..5 {
        add(
            &mut scene,
            index,
            [0., 0., 30., 10.],
            Some(json!({"parent":id(1)})),
        );
    }
    assert_eq!(resolve(&scene, [320., 240.]).elements[&id(1)].rect[3], 38.);
}

#[test]
fn intrinsic_parent_dependencies_fail_with_entity_and_axis() {
    for length in [
        json!({"kind":"percent","value":50}),
        json!({"kind":"fill","value":1}),
        Value::Null,
    ] {
        let mut scene = scene();
        add(
            &mut scene,
            1,
            [0., 0., 1., 1.],
            Some(json!({"direction":"column","align":"stretch","width":{"kind":"auto","value":0}})),
        );
        add(
            &mut scene,
            2,
            [0., 0., 10., 10.],
            Some(json!({"parent":id(1),"width":length})),
        );
        let error = resolve_ui_layout(
            &scene,
            &UiLayoutRequest {
                device: None,
                viewport: [320., 240.],
                scroll: BTreeMap::new(),
            },
        )
        .unwrap_err();
        assert!(
            error.contains(&id(1)) && error.contains(&id(2)) && error.contains("axis 0"),
            "{error}"
        );
    }
}

#[test]
fn wrapped_columns_reject_auto_width_with_definite_height() {
    let mut scene = scene();
    add(
        &mut scene,
        1,
        [0., 0., 1., 1.],
        Some(
            json!({"direction":"column","wrap":true,"width":{"kind":"auto","value":0},"height":{"kind":"px","value":24},"gap":4}),
        ),
    );
    for index in 2..5 {
        add(
            &mut scene,
            index,
            [0., 0., 30., 10.],
            Some(json!({"parent":id(1)})),
        );
    }
    let error = resolve_ui_layout(
        &scene,
        &UiLayoutRequest {
            device: None,
            viewport: [320., 240.],
            scroll: BTreeMap::new(),
        },
    )
    .unwrap_err();
    assert!(
        error.contains(&id(1)) && error.contains("explicit width and height"),
        "{error}"
    );
}

#[test]
fn nested_masks_share_point_geometry_and_preserve_checkpoint_reports() {
    let mut scene = scene();
    add(&mut scene, 1, [10., 10., 100., 100.], None);
    add(
        &mut scene,
        2,
        [0., 0., 100., 100.],
        Some(json!({"parent":id(1)})),
    );
    scene
        .entities
        .get_mut(&id(1))
        .unwrap()
        .components
        .insert(UI_MASK.into(), json!({"kind":"ellipse"}));
    scene.entities.get_mut(&id(2)).unwrap().components.insert(
        UI_MASK.into(),
        json!({"kind":"polygon","points":[[0,0],[1,0],[0.5,1]]}),
    );
    let report = resolve(&scene, [320., 240.]);
    let child = &report.elements[&id(2)];
    assert_eq!(child.clip_masks.len(), 2);
    assert!(!child.contains_point([11., 11.]));
    assert!(child.contains_point([60., 50.]));
    assert!(!child.contains_point([90., 90.]));
    let mut b = EngineBuilder::new();
    b.add_plugin(FeaturesPlugin).unwrap();
    let e = b.build(scene, 17).unwrap();
    let checkpoint =
        serde_json::from_str(&serde_json::to_string(&e.checkpoint().unwrap()).unwrap()).unwrap();
    let restored = e.restored_candidate(checkpoint).unwrap();
    let request = UiLayoutRequest {
        device: None,
        viewport: [320., 240.],
        scroll: Default::default(),
    };
    assert_eq!(
        resolve_world_ui_layout(e.world(), &request).unwrap(),
        resolve_world_ui_layout(restored.world(), &request).unwrap()
    );
}

#[test]
fn mask_admission_rejects_concavity_degenerate_shapes_and_deep_chains() {
    for points in [
        json!([[0, 0], [1, 0], [0.4, 0.4], [1, 1], [0, 1]]),
        json!([[0, 0], [1, 0], [0.5, 0]]),
        json!([[0, 0], [1, 0]]),
    ] {
        let shape: UiMask =
            serde_json::from_value(json!({"kind":"polygon","points":points})).unwrap();
        assert!(validate_ui_mask(&shape).is_err());
    }
    assert!(
        !UiResolvedMask {
            rect: [0., 0., 10., 10.],
            shape: UiMask::Polygon { points: vec![] }
        }
        .contains([5., 5.])
    );
    let mut s = scene();
    for i in 1..=9 {
        add(
            &mut s,
            i,
            [0., 0., 100., 100.],
            if i == 1 {
                None
            } else {
                Some(json!({"parent":id(i-1)}))
            },
        );
        s.entities
            .get_mut(&id(i))
            .unwrap()
            .components
            .insert(UI_MASK.into(), json!({"kind":"ellipse"}));
    }
    assert!(
        resolve_ui_layout(
            &s,
            &UiLayoutRequest {
                device: None,
                viewport: [320., 240.],
                scroll: Default::default()
            }
        )
        .unwrap_err()
        .contains("eight")
    );
    s.entities
        .get_mut(&id(9))
        .unwrap()
        .components
        .remove(UI_MASK);
    assert_eq!(
        resolve(&s, [320., 240.]).elements[&id(9)].clip_masks.len(),
        8
    );
}

#[test]
fn viewport_binding_pointer_mapping_resize_and_source_validation() {
    let mut s = scene();
    add(&mut s, 1, [10., 10., 100., 100.], None);
    let c = &mut s.entities.get_mut(&id(1)).unwrap().components;
    c.insert(UI_VIEWPORT.into(), json!({"view":"portrait"}));
    c.insert(UI_MASK.into(), json!({"kind":"rounded_rect","radius":20}));
    c.insert("engine.render_pipeline@1".into(),json!({"views":[{"id":"portrait","size":[64,64],"camera":{"projection":"orthographic","target":[0,0,0],"yaw":0,"pitch":0,"distance":8,"ortho_height":2},"rect":[0,0,1,1],"opacity":0}]}));
    for scale in [1., 2., 8.] {
        let report = resolve(&s, [320., 240.]);
        let views = report.view_surfaces(scale).unwrap();
        assert_eq!(views.len(), 1);
        assert_eq!(views[0].point([60. * scale, 60. * scale]), Some([0.5, 0.5]));
        assert_eq!(views[0].point([10. * scale, 10. * scale]), None);
    }
    component(&mut s, 1, UI)["anchor"] = json!("bottom_right");
    let first = resolve(&s, [320., 240.]).view_surfaces(1.).unwrap();
    let resized = resolve(&s, [640., 480.]).view_surfaces(1.).unwrap();
    assert_ne!(first[0].rect, resized[0].rect);
    component(&mut s, 1, UI_VIEWPORT)["view"] = json!("missing");
    assert!(
        resolve_ui_layout(
            &s,
            &UiLayoutRequest {
                device: None,
                viewport: [320., 240.],
                scroll: Default::default()
            }
        )
        .unwrap_err()
        .contains("missing named view")
    );
}

#[test]
fn horizontal_row_auto_height_stretch_matches_tallest_auto_sibling() {
    let mut s = scene();
    let auto = json!({"kind":"auto","value":0});
    let fill = json!({"kind":"fill","value":1});
    // Row with auto height + stretch padding [6, 6, 6, 6] and gap 10.
    add(
        &mut s,
        1,
        [0., 0., 1., 1.],
        Some(json!({
            "direction": "row",
            "width": {"kind": "px", "value": 320},
            "height": auto,
            "align": "stretch",
            "padding": [6, 6, 6, 6],
            "gap": 10
        })),
    );
    // Card 2: short 1-line text.
    add(
        &mut s,
        2,
        [0., 0., 1., 1.],
        Some(json!({"parent": id(1), "width": fill, "height": auto, "padding": [4, 4, 4, 4]})),
    );
    component(&mut s, 2, UI)["text"] = json!("Short");
    s.entities
        .get_mut(&id(2))
        .unwrap()
        .components
        .insert(UI_TEXT.into(), json!({"wrap": "word"}));
    // Card 3: long wrapped text (tallest sibling).
    add(
        &mut s,
        3,
        [0., 0., 1., 1.],
        Some(json!({"parent": id(1), "width": fill, "height": auto, "padding": [4, 4, 4, 4]})),
    );
    component(&mut s, 3, UI)["text"] = json!(
        "This card has several wrapped lines of description text so it is much taller than its siblings"
    );
    s.entities
        .get_mut(&id(3))
        .unwrap()
        .components
        .insert(UI_TEXT.into(), json!({"wrap": "word"}));
    // Card 4: medium text.
    add(
        &mut s,
        4,
        [0., 0., 1., 1.],
        Some(json!({"parent": id(1), "width": fill, "height": auto, "padding": [4, 4, 4, 4]})),
    );
    component(&mut s, 4, UI)["text"] = json!("Medium card description");
    s.entities
        .get_mut(&id(4))
        .unwrap()
        .components
        .insert(UI_TEXT.into(), json!({"wrap": "word"}));

    let report = resolve(&s, [400., 300.]);
    let tallest = report.elements[&id(3)].rect[3];
    assert!(tallest > 40., "expected wrapped tall card, got {tallest}");
    assert_eq!(report.elements[&id(2)].rect[3], tallest);
    assert_eq!(report.elements[&id(4)].rect[3], tallest);
    assert_eq!(report.elements[&id(1)].rect[3], tallest + 12.);

    // Respect child max_size when stretching.
    component(&mut s, 2, UI_LAYOUT)["max_size"] = json!([32768, 30]);
    let clamped = resolve(&s, [400., 300.]);
    assert_eq!(clamped.elements[&id(2)].rect[3], 30.);
    assert_eq!(clamped.elements[&id(3)].rect[3], tallest);
    assert_eq!(clamped.elements[&id(4)].rect[3], tallest);
}

#[test]
fn horizontal_row_auto_height_stretch_supports_unstated_child_height_and_wrapped_lines() {
    // Unwrapped auto-height stretched row with unstated (None) child heights.
    let mut s = scene();
    let auto = json!({"kind":"auto","value":0});
    add(
        &mut s,
        1,
        [0., 0., 1., 1.],
        Some(json!({
            "direction": "row",
            "width": {"kind": "px", "value": 200},
            "height": auto,
            "align": "stretch",
            "gap": 4
        })),
    );
    add(
        &mut s,
        2,
        [0., 0., 60., 20.],
        Some(json!({"parent": id(1)})),
    );
    add(
        &mut s,
        3,
        [0., 0., 60., 50.],
        Some(json!({"parent": id(1)})),
    );
    let report = resolve(&s, [320., 240.]);
    assert_eq!(report.elements[&id(1)].rect[3], 50.);
    assert_eq!(report.elements[&id(2)].rect[3], 50.);
    assert_eq!(report.elements[&id(3)].rect[3], 50.);

    // Wrapped auto-height stretched row stretches each line to that line's max height.
    let mut w = scene();
    add(
        &mut w,
        1,
        [0., 0., 1., 1.],
        Some(json!({
            "direction": "row",
            "wrap": true,
            "width": {"kind": "px", "value": 100},
            "height": auto,
            "align": "stretch",
            "gap": 4
        })),
    );
    add(
        &mut w,
        2,
        [0., 0., 45., 18.],
        Some(json!({"parent": id(1)})),
    );
    add(
        &mut w,
        3,
        [0., 0., 45., 40.],
        Some(json!({"parent": id(1)})),
    );
    add(
        &mut w,
        4,
        [0., 0., 45., 12.],
        Some(json!({"parent": id(1)})),
    );
    add(
        &mut w,
        5,
        [0., 0., 45., 24.],
        Some(json!({"parent": id(1)})),
    );
    let wrapped = resolve(&w, [320., 240.]);
    assert_eq!(wrapped.elements[&id(1)].rect[3], 40. + 4. + 24.);
    assert_eq!(wrapped.elements[&id(2)].rect[3], 40.);
    assert_eq!(wrapped.elements[&id(3)].rect[3], 40.);
    assert_eq!(wrapped.elements[&id(4)].rect[3], 24.);
    assert_eq!(wrapped.elements[&id(5)].rect[3], 24.);

    // Percent and fill heights inside an auto-height row remain rejected as circular.
    for circular in [
        json!({"kind": "percent", "value": 50}),
        json!({"kind": "fill", "value": 1}),
    ] {
        let mut c = scene();
        add(
            &mut c,
            1,
            [0., 0., 1., 1.],
            Some(json!({"direction": "row", "height": auto, "align": "stretch"})),
        );
        add(
            &mut c,
            2,
            [0., 0., 40., 20.],
            Some(json!({"parent": id(1), "height": circular})),
        );
        let err = resolve_ui_layout(
            &c,
            &UiLayoutRequest {
                device: None,
                viewport: [320., 240.],
                scroll: BTreeMap::new(),
            },
        )
        .unwrap_err();
        assert!(err.contains(&id(1)) && err.contains("axis 1"), "{err}");
    }
}

#[test]
fn layout_skips_unrelated_entities_but_still_reports_the_first_orphan() {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesTypesPlugin).unwrap();
    let mut source = scene();
    add(&mut source, 1, [0., 0., 10., 10.], None);
    for index in 2..=4 {
        source.entities.insert(
            id(index),
            EntityDef {
                label: format!("Other {index}"),
                parent: None,
                components: BTreeMap::from([(
                    engine_model::TRANSFORM.into(),
                    json!(engine_core::Transform::default()),
                )]),
            },
        );
    }
    assert!(
        source
            .validate_with_registry(builder.model_registry())
            .is_empty()
    );
    for (index, key) in [(4, UI_MASK), (3, UI_VIEWPORT)] {
        source
            .entities
            .get_mut(&id(index))
            .unwrap()
            .components
            .insert(key.into(), json!({}));
    }
    let errors = source.validate_with_registry(builder.model_registry());
    let tree = errors
        .iter()
        .find(|error| error.code == "ui_layout_tree")
        .unwrap();
    assert_eq!(
        tree.message,
        format!("UI layout/control {} requires {UI}", id(3))
    );
}

#[test]
fn fractional_fill_weights_do_not_trigger_false_overflow() {
    let mut s = scene();
    add(
        &mut s,
        1,
        [0., 0., 720., 40.],
        Some(json!({
            "direction": "row",
            "width": {"kind": "px", "value": 720},
            "height": {"kind": "px", "value": 40},
            "gap": 8,
            "align": "stretch"
        })),
    );
    for (idx, weight) in [(2, 1.35_f32), (3, 1.0), (4, 1.0), (5, 1.0), (6, 1.0)] {
        add(
            &mut s,
            idx,
            [0., 0., 1., 40.],
            Some(json!({
                "parent": id(1),
                "order": idx,
                "width": {"kind": "fill", "value": weight},
                "height": {"kind": "fill", "value": 1}
            })),
        );
    }
    let report = resolve(&s, [1280., 720.]);
    let overflows: Vec<_> = report
        .diagnostics
        .iter()
        .filter(|d| d.code == "ui_overflow")
        .collect();
    assert!(
        overflows.is_empty(),
        "expected no false ui_overflow from f32 fill rounding, got: {overflows:?}"
    );
}
