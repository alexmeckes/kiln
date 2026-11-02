use engine_core::{EngineBuilder, Plugin};
use engine_features::*;
use engine_model::{EntityDef, Scene};
use serde_json::json;
use std::collections::BTreeMap;

fn id(n: usize) -> String {
    format!("81000000-0000-4000-9000-{n:012x}")
}
fn text(plain: &str, width: f32) -> UiTextReport {
    measure_ui_text(&UiText::default(), plain, 20., [1.; 4], width).unwrap()
}
fn fixture() -> Scene {
    let ui = UiElement {
        text: "Measured text wraps using actual glyph widths".into(),
        rect: [0., 0., 120., 20.],
        ..Default::default()
    };
    Scene {
        schema_version: 1,
        id: id(0),
        label: "Engine text fixture".into(),
        entities: BTreeMap::from([(
            id(1),
            EntityDef {
                label: "Text".into(),
                parent: None,
                components: BTreeMap::from([
                    (UI.into(), serde_json::to_value(ui).unwrap()),
                    (UI_TEXT.into(), json!({})),
                    (
                        UI_LAYOUT.into(),
                        json!({"width":{"kind":"px","value":120},"height":{"kind":"auto","value":0},"padding":[4,4,4,4]}),
                    ),
                ]),
            },
        )]),
    }
}
fn resolve(scene: &Scene) -> UiLayoutReport {
    resolve_ui_layout(
        scene,
        &UiLayoutRequest {
            device: None,
            viewport: [320., 400.],
            scroll: BTreeMap::new(),
        },
    )
    .unwrap()
}

#[test]
fn real_font_metrics_distinguish_glyphs_and_scale_exactly() {
    assert!(text("WWW", 320.).size[0] > text("iii", 320.).size[0] * 2.);
    let small = text("Readable", 320.);
    let large = measure_ui_text(&UiText::default(), "Readable", 40., [1.; 4], 640.).unwrap();
    assert_eq!(large.size[0], small.size[0] * 2.);
    assert_eq!(large.size[1], small.size[1] * 2.);
    assert_eq!(large.missing_glyphs, 0);
    assert!(large.font.starts_with("EngineRoboto-"));
}
#[test]
fn wrapping_newlines_and_truncation_are_bounded_and_observable() {
    let wide = text("one two three four", 1000.);
    let narrow = text("one two three four", 60.);
    assert_eq!(wide.line_count, 1);
    assert!(narrow.line_count >= 3);
    assert!(narrow.fragments.iter().all(|r| r.size[0] <= 60.));
    assert_eq!(text("one\n", 1000.).line_count, 2);
    let limited = measure_ui_text(
        &UiText {
            max_lines: 2,
            ..Default::default()
        },
        "a\nb\nc",
        20.,
        [1.; 4],
        100.,
    )
    .unwrap();
    assert_eq!(limited.line_count, 2);
    assert!(limited.truncated);
    assert_eq!(
        limited
            .fragments
            .iter()
            .map(|f| f.text.as_str())
            .collect::<String>(),
        "ab"
    );
    assert_eq!(text("a\u{10ffff}b", 100.).missing_glyphs, 1);
    assert!(measure_ui_text(&UiText::default(), "\0", 20., [1.; 4], 100.).is_err());
    assert!(measure_ui_text(&UiText::default(), "text", 20., [1.; 4], f32::NAN).is_err());
}
#[test]
fn rich_runs_are_literal_text_and_retain_style_across_wraps() {
    let rich = UiText {
        spans: vec![
            UiTextSpan {
                text: "<b>safe</b> ".into(),
                bold: true,
                color: Some([1., 0., 0., 1.]),
                ..Default::default()
            },
            UiTextSpan {
                text: "italic words on another line".into(),
                italic: true,
                underline: true,
                font_size: Some(24.),
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    let report = measure_ui_text(&rich, "ignored", 20., [1.; 4], 100.).unwrap();
    assert!(report.plain_text.starts_with("<b>safe</b>"));
    assert!(
        report
            .fragments
            .iter()
            .any(|s| s.bold && s.color == [1., 0., 0., 1.])
    );
    assert!(
        report
            .fragments
            .iter()
            .any(|s| s.italic && s.underline && s.font_size == 24.)
    );
    assert!(report.line_count > 2);
}
#[test]
fn intrinsic_height_matches_wrapped_content_and_live_query_is_read_only() {
    let scene = fixture();
    let report = resolve(&scene);
    let element = &report.elements[&id(1)];
    assert_eq!(element.rect[3], element.text.as_ref().unwrap().size[1] + 8.);
    assert!(element.rect[3] > 40.);
    let mut builder = EngineBuilder::new();
    FeaturesPlugin.build(&mut builder).unwrap();
    let engine = builder.build(scene.clone(), 0).unwrap();
    let before = engine.checkpoint().unwrap();
    let live = resolve_world_ui_layout(
        engine.world(),
        &UiLayoutRequest {
            device: None,
            viewport: [320., 400.],
            scroll: BTreeMap::new(),
        },
    )
    .unwrap();
    assert_eq!(live, report);
    assert_eq!(engine.checkpoint().unwrap(), before);
    let mut unmeasured = scene;
    unmeasured
        .entities
        .get_mut(&id(1))
        .unwrap()
        .components
        .remove(UI_TEXT);
    let report = resolve(&unmeasured);
    assert_eq!(report.elements[&id(1)].rect[3], 8.);
    assert!(report.elements[&id(1)].text.is_none());
    let mut builder = EngineBuilder::new();
    FeaturesPlugin.build(&mut builder).unwrap();
    let engine = builder.build(unmeasured, 0).unwrap();
    let before = engine.checkpoint().unwrap();
    assert_eq!(
        resolve_world_ui_layout(
            engine.world(),
            &UiLayoutRequest {
                device: None,
                viewport: [320., 400.],
                scroll: BTreeMap::new(),
            }
        )
        .unwrap(),
        report
    );
    assert_eq!(engine.checkpoint().unwrap(), before);
}
#[test]
fn grid_and_wrapped_rows_place_children_without_browser_layout() {
    let mut scene = fixture();
    let parent = scene.entities.get_mut(&id(1)).unwrap();
    parent.components.remove(UI_TEXT);
    parent.components.insert(
        UI_LAYOUT.into(),
        json!({"direction":"grid","columns":[1,2],"gap":10,"align":"stretch"}),
    );
    parent.components.get_mut(UI).unwrap()["rect"] = json!([0, 0, 310, 200]);
    for n in 2..=5 {
        scene.entities.insert(
            id(n),
            EntityDef {
                label: "cell".into(),
                parent: None,
                components: BTreeMap::from([
                    (UI.into(), json!({"rect":[0,0,80,20]})),
                    (UI_LAYOUT.into(), json!({"parent":id(1)})),
                ]),
            },
        );
    }
    let grid = resolve(&scene);
    assert_eq!(grid.elements[&id(2)].rect, [0., 0., 100., 20.]);
    assert_eq!(grid.elements[&id(3)].rect, [110., 0., 200., 20.]);
    assert_eq!(grid.elements[&id(4)].rect, [0., 30., 100., 20.]);
    scene.entities.get_mut(&id(1)).unwrap().components.insert(
        UI_LAYOUT.into(),
        json!({"direction":"row","wrap":true,"gap":10,"width":{"kind":"px","value":180}}),
    );
    let rows = resolve(&scene);
    assert_eq!(rows.elements[&id(2)].rect, [0., 0., 80., 20.]);
    assert_eq!(rows.elements[&id(3)].rect, [90., 0., 80., 20.]);
    assert_eq!(rows.elements[&id(4)].rect, [0., 30., 80., 20.]);
}

#[test]
fn terminal_empty_lines_count_toward_truncation_and_keep_font_metrics() {
    for source in ["\n", "a\n\n", "\n\n\n"] {
        let full = text(source, 100.);
        let max_lines = full.line_count - 1;
        let short = measure_ui_text(
            &UiText {
                max_lines,
                ..Default::default()
            },
            source,
            20.,
            [1.; 4],
            100.,
        )
        .unwrap();
        assert!(
            short.truncated,
            "terminal empty line for {source:?} must be observable"
        );
    }
    let options = UiText {
        line_height: 1.,
        ..Default::default()
    };
    let empty = measure_ui_text(&options, "", 20., [1.; 4], 100.).unwrap();
    let glyph = measure_ui_text(&options, "a", 20., [1.; 4], 100.).unwrap();
    assert_eq!(empty.size[1], glyph.size[1]);
}

#[test]
fn wrapped_columns_measure_auto_height_at_their_actual_unstretched_width() {
    let mut scene = fixture();
    let parent = scene.entities.get_mut(&id(1)).unwrap();
    parent.components.remove(UI_TEXT);
    parent.components.insert(
        UI_LAYOUT.into(),
        json!({"direction":"column","wrap":true,"align":"stretch","gap":8}),
    );
    parent.components.get_mut(UI).unwrap()["rect"] = json!([0, 0, 300, 200]);
    scene.entities.insert(id(2), EntityDef {label:"narrow text".into(), parent:None,
        components:BTreeMap::from([
            (UI.into(),json!({"text":"A narrow measured label wraps across multiple lines","rect":[0,0,60,20]})),
            (UI_TEXT.into(),json!({})),
            (UI_LAYOUT.into(),json!({"parent":id(1),"height":{"kind":"auto","value":0}})),
        ])});
    let report = resolve(&scene);
    let child = &report.elements[&id(2)];
    assert_eq!(child.rect[2], 60.);
    assert_eq!(child.rect[3], child.text.as_ref().unwrap().size[1]);
}

#[test]
fn scene_validation_rejects_ambiguous_text_sources_and_invalid_intrinsic_contracts() {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin).unwrap();
    let reject = |scene: Scene| {
        assert!(
            Scene::from_json_with_registry(
                &serde_json::to_string(&scene).unwrap(),
                builder.model_registry(),
            )
            .is_err()
        );
    };
    let mut missing_ui = fixture();
    missing_ui
        .entities
        .get_mut(&id(1))
        .unwrap()
        .components
        .remove(UI);
    reject(missing_ui);
    let mut unmeasured_auto = fixture();
    unmeasured_auto
        .entities
        .get_mut(&id(1))
        .unwrap()
        .components
        .remove(UI_TEXT);
    let unmeasured_auto = Scene::from_json_with_registry(
        &serde_json::to_string(&unmeasured_auto).unwrap(),
        builder.model_registry(),
    )
    .unwrap();
    let report = resolve(&unmeasured_auto);
    assert_eq!(report.elements[&id(1)].rect[3], 8.);
    assert!(report.elements[&id(1)].text.is_none());
    let mut ambiguous = fixture();
    let components = &mut ambiguous.entities.get_mut(&id(1)).unwrap().components;
    components.get_mut(UI).unwrap()["binding"] = json!({
        "resource":"test.text@1", "pointer":"/value", "format":"{value}"
    });
    components.get_mut(UI_TEXT).unwrap()["spans"] = json!([{"text":"authored replacement"}]);
    reject(ambiguous);
    for columns in [json!([]), json!([1, 0]), json!(vec![1; 33])] {
        let mut invalid_grid = fixture();
        invalid_grid
            .entities
            .get_mut(&id(1))
            .unwrap()
            .components
            .insert(
                UI_LAYOUT.into(),
                json!({"direction":"grid","columns":columns}),
            );
        reject(invalid_grid);
    }
}

#[test]
fn vertical_alignment_uses_padded_space_without_changing_size_or_overflow() {
    let mut scene = fixture();
    let components = &mut scene.entities.get_mut(&id(1)).unwrap().components;
    components.get_mut(UI).unwrap()["text"] = json!("Hello");
    components.get_mut(UI_LAYOUT).unwrap()["height"] = json!({"kind":"px","value":100});
    components.get_mut(UI_LAYOUT).unwrap()["padding"] = json!([10, 4, 20, 4]);
    let start = resolve(&scene);
    let start_text = start.elements[&id(1)].text.as_ref().unwrap();
    for (align, factor) in [("center", 0.5), ("end", 1.)] {
        scene
            .entities
            .get_mut(&id(1))
            .unwrap()
            .components
            .get_mut(UI_TEXT)
            .unwrap()["vertical_align"] = json!(align);
        let report = resolve(&scene);
        let element = &report.elements[&id(1)];
        let text = element.text.as_ref().unwrap();
        assert_eq!(element.rect, start.elements[&id(1)].rect);
        assert_eq!(element.content_size, start.elements[&id(1)].content_size);
        assert_eq!(text.size, start_text.size);
        assert_eq!(
            text.fragments[0].position[1],
            start_text.fragments[0].position[1] + (70. - text.size[1]).max(0.) * factor
        );
    }
    // An overflowing block must remain reachable from its leading edge.
    scene
        .entities
        .get_mut(&id(1))
        .unwrap()
        .components
        .get_mut(UI_LAYOUT)
        .unwrap()["height"] = json!({"kind":"px","value":35});
    let report = resolve(&scene);
    assert_eq!(
        report.elements[&id(1)].text.as_ref().unwrap().fragments[0].position[1],
        start_text.fragments[0].position[1]
    );
}
