use engine_features::*;
use engine_model::{EntityDef, Scene};
use serde_json::json;
use std::collections::BTreeMap;
const NODE: &str = "81000000-0000-4000-8000-000000000001";
const CHILD: &str = "81000000-0000-4000-8000-000000000002";
const FONT: &str = "81000000-0000-4000-8000-000000000003";
fn scene() -> Scene {
    Scene {
        schema_version: 1,
        id: "81000000-0000-4000-8000-000000000000".into(),
        label: "Stylized primitives".into(),
        entities: BTreeMap::from([
            (
                NODE.into(),
                EntityDef {
                    label: "Face".into(),
                    parent: None,
                    components: BTreeMap::from([
                        (
                            UI.into(),
                            json!({"kind":"button","text":"A","rect":[10,20,100,40],"action":"confirm"}),
                        ),
                        (UI_LAYOUT.into(), json!({})),
                        (
                            UI_STYLE.into(),
                            json!({"selected":true,"attention":true,"overrides":{"release_ms":60,"normal":{"face_offset":[0,0]},"attention":{"color":[1,0,0,1],"face_offset":[0,-1]},"selected":{"color":[0,1,0,1]},"pressed":{"face_offset":[0,2]},"released":{"face_offset":[0,-2]},"focused":{"border_width":1}}}),
                        ),
                        (UI_MOTION.into(), json!({"offset":[3,-4]})),
                    ]),
                },
            ),
            (
                CHILD.into(),
                EntityDef {
                    label: "Child".into(),
                    parent: None,
                    components: BTreeMap::from([
                        (
                            UI.into(),
                            json!({"kind":"text","text":"A","rect":[0,0,20,12]}),
                        ),
                        (UI_LAYOUT.into(), json!({"parent":NODE})),
                        (UI_MOTION.into(), json!({"offset":[2,1]})),
                    ]),
                },
            ),
        ]),
    }
}
fn resolve(s: &Scene) -> UiLayoutReport {
    resolve_ui_layout(
        s,
        &UiLayoutRequest {
            device: None,
            viewport: [320., 180.],
            scroll: BTreeMap::new(),
        },
    )
    .unwrap()
}
#[test]
fn game_state_cascade_motion_and_device_faces_have_independent_geometry() {
    let s = scene();
    let report = resolve(&s);
    let node = &report.elements[NODE];
    let visual = node.visual.as_ref().unwrap();
    assert_eq!(visual.normal.color, Some([0., 1., 0., 1.]));
    assert_eq!(visual.normal.face_offset, Some([0., -1.]));
    assert_eq!(
        visual.paint_released(true, true, true, true).face_offset,
        Some([0., 2.])
    );
    assert_eq!(
        visual.paint_released(true, false, true, true).face_offset,
        Some([0., -2.])
    );
    assert_eq!(node.rect, [13., 16., 100., 40.]);
    assert_eq!(node.paint_clip, Some([0., 0., 320., 180.]));
    assert_eq!(report.elements[CHILD].face_chain, vec![NODE]);
    assert_eq!(
        report.elements[CHILD].paint_clip,
        Some([0., 0., 320., 180.])
    );
    assert_eq!(report.elements[CHILD].rect[0], 15.);
    assert_eq!(report.elements[CHILD].rect[1], 17.);
    let encoded = serde_json::to_value(UiStyle::default()).unwrap();
    assert!(encoded.get("selected").is_none());
    assert!(encoded.get("attention").is_none());
}
#[test]
fn effects_are_bounded_integer_dilations() {
    let square: UiTextOutline = serde_json::from_value(json!({"color":[0,0,0,1]})).unwrap();
    assert_eq!(square.offsets().len(), 8);
    let diamond: UiTextOutline =
        serde_json::from_value(json!({"color":[0,0,0,1],"width":2,"shape":"diamond"})).unwrap();
    assert_eq!(diamond.offsets().len(), 12);
    assert!(!diamond.offsets().contains(&[2, 2]));
    for value in [
        json!({"normal":{"text_outline":{"color":[0,0,0,1],"width":3}}}),
        json!({"normal":{"text_shadow":{"color":[0,0,0,1],"offset":[5,0]}}}),
        json!({"release_ms":501}),
        json!({"pressed":{"face_offset":[65,0]}}),
    ] {
        let rule: UiStyleRule = serde_json::from_value(value).unwrap();
        assert!(
            validate_ui_style(&UiStyle {
                overrides: rule,
                ..Default::default()
            })
            .is_err()
        );
    }
}
fn font() -> UiBitmapFont {
    serde_json::from_value(json!({"name":"Fixture","texture":"a".repeat(64),"size":[8,8],"line_height":8,"baseline":7,"glyphs":[{"char":" ","source":[0,0,0,0],"offset":[0,0],"advance":2},{"char":"?","source":[0,0,2,3],"offset":[0,-3],"advance":3},{"char":"A","source":[2,0,3,4],"offset":[0,-4],"advance":4},{"char":"V","source":[5,0,3,4],"offset":[0,-4],"advance":4}],"kerning":[{"left":"A","right":"V","adjust":-1}],"fallback":"?","license":"Fixture authored for engine tests"})).unwrap()
}
#[test]
fn bitmap_layout_preserves_glyphs_and_offsets_across_queries() {
    let mut scene = scene();
    let text = UiText {
        bitmap: Some(UiBitmapText {
            font: FONT.into(),
            scale: 2,
        }),
        ..Default::default()
    };
    scene.entities.insert(
        FONT.into(),
        EntityDef {
            label: "Bitmap font".into(),
            parent: None,
            components: BTreeMap::from([(
                UI_BITMAP_FONT.into(),
                serde_json::to_value(font()).unwrap(),
            )]),
        },
    );
    let node = scene.entities.get_mut(NODE).unwrap();
    node.components
        .insert(UI_TEXT.into(), serde_json::to_value(&text).unwrap());
    node.components.get_mut(UI_LAYOUT).unwrap()["padding"] = json!([2, 3, 4, 5]);
    // The fixture's selected style supplies green text, including bitmap glyphs.
    let mut expected = measure_bitmap_text(&text, "A", [0., 1., 0., 1.], 92., &font()).unwrap();
    for glyph in &mut expected.bitmap.as_mut().unwrap().glyphs {
        glyph.position[0] += 5.;
        glyph.position[1] += 2.;
    }
    for fragment in &mut expected.fragments {
        fragment.position[0] += 5.;
        fragment.position[1] += 2.;
    }
    let before = serde_json::to_value(&scene).unwrap();
    let first = resolve(&scene);
    assert_eq!(first.elements[NODE].text.as_ref().unwrap(), &expected);
    assert_eq!(first, resolve(&scene));
    assert_eq!(serde_json::to_value(&scene).unwrap(), before);
}

#[test]
fn bitmap_metrics_kerning_fallback_wrapping_and_color_only_spans() {
    let f = font();
    validate_ui_bitmap_font(&f).unwrap();
    let mut text = UiText {
        bitmap: Some(UiBitmapText {
            font: FONT.into(),
            scale: 2,
        }),
        line_height: 1.,
        wrap: UiTextWrap::None,
        ..Default::default()
    };
    let r = measure_bitmap_text(&text, "AV!", [1.; 4], 40., &f).unwrap();
    assert_eq!(r.size, [20., 16.]);
    assert_eq!(r.missing_glyphs, 1);
    let b = r.bitmap.unwrap();
    assert_eq!(b.glyphs[0].position, [0., 6.]);
    assert_eq!(b.glyphs[1].position, [6., 6.]);
    text.wrap = UiTextWrap::Character;
    text.align = UiTextAlign::Center;
    let r = measure_bitmap_text(&text, "AVA", [1.; 4], 16., &f).unwrap();
    assert_eq!(r.line_count, 2);
    assert_eq!(r.bitmap.unwrap().glyphs[2].position, [4., 22.]);
    text.spans.push(UiTextSpan {
        text: "A".into(),
        bold: true,
        ..Default::default()
    });
    assert!(validate_ui_text(&text).is_err());
    let mut bad = f.clone();
    bad.glyphs.swap(0, 1);
    assert!(validate_ui_bitmap_font(&bad).is_err());
    let mut bad = f;
    bad.kerning.push(bad.kerning[0].clone());
    assert!(validate_ui_bitmap_font(&bad).is_err());
}
#[test]
fn ui_grid_uses_device_facts_and_rejects_fractional_authored_lengths() {
    let grid = UiGrid {
        unit: UiGridUnit::World,
        divisor: 1,
        fallback_points: 1.5,
    };
    for (surface, scale, k, viewport) in [
        ([1080, 1920], 2.625, 4, [270., 480.]),
        ([1170, 2532], 3., 4, [292., 633.]),
        ([1320, 2868], 3., 5, [264., 573.]),
        ([750, 1334], 2., 2, [375., 667.]),
        ([1440, 3200], 3.5, 6, [240., 533.]),
    ] {
        let report = grid
            .resolve(
                [1.; 2],
                Some(&UiLayoutDevice {
                    surface,
                    scale,
                    pixel_k: Some(k),
                    align: [0; 2],
                }),
            )
            .unwrap();
        assert_eq!(report.viewport, viewport);
        assert_eq!(report.divisor, k);
    }
    let r = grid
        .resolve(
            [1.; 2],
            Some(&UiLayoutDevice {
                surface: [1170, 2532],
                scale: 3.,
                pixel_k: Some(4),
                align: [-1, 0],
            }),
        )
        .unwrap();
    assert_eq!(r.origin, [3, 0]);
    assert_eq!(r.point([1., 4.], 3.), [0., 3.]);
    let mut s = scene();
    s.entities
        .get_mut(NODE)
        .unwrap()
        .components
        .insert(UI_GRID.into(), serde_json::to_value(grid).unwrap());
    assert_eq!(resolve(&s).grid.unwrap().viewport, [320., 180.]);
    s.entities
        .get_mut(NODE)
        .unwrap()
        .components
        .get_mut(UI)
        .unwrap()["rect"][0] = json!(0.25);
    assert!(
        resolve_ui_layout(
            &s,
            &UiLayoutRequest {
                device: None,
                viewport: [320., 180.],
                scroll: BTreeMap::new()
            }
        )
        .unwrap_err()
        .contains("rect")
    );
}
#[test]
fn bitmap_atlas_and_faces_are_registered_asset_dependencies() {
    use engine_core::EngineBuilder;
    let mut b = EngineBuilder::new();
    b.add_plugin(FeaturesPlugin).unwrap();
    let report = b.catalog();
    let text = report.to_string();
    assert!(text.contains(UI_BITMAP_FONT));
    assert!(text.contains(UI_GRID));
    assert!(text.contains("face_image"));
}

#[test]
fn explicit_zero_release_override_disables_theme_and_survives_roundtrip() {
    let mut s = scene();
    let theme = "81000000-0000-4000-8000-000000000009";
    s.entities.insert(
        theme.into(),
        EntityDef {
            label: "Theme".into(),
            parent: None,
            components: BTreeMap::from([(
                UI_THEME.into(),
                json!({"styles":{"test":{"release_ms":80,"released":{"face_offset":[0,-1]}}}}),
            )]),
        },
    );
    s.entities.get_mut(NODE).unwrap().components.insert(
        UI_STYLE.into(),
        json!({"theme":theme,"name":"test","overrides":{"release_ms":0}}),
    );
    let report = resolve(&s);
    let visual = report.elements[NODE].visual.as_ref().unwrap();
    assert_eq!(visual.release_ms, 0);
    assert!(visual.released.is_none());
    let style: UiStyle =
        serde_json::from_value(s.entities[NODE].components[UI_STYLE].clone()).unwrap();
    assert_eq!(
        serde_json::to_value(style).unwrap()["overrides"]["release_ms"],
        json!(0)
    );
}

#[test]
fn grid_motion_tween_keeps_fractional_checkpoint_samples_and_snaps_only_geometry() {
    use engine_core::{EngineBuilder, InputState, scopes::OwnershipScopesPlugin, time::TimePlugin};
    let mut s = scene();
    s.entities
        .get_mut(NODE)
        .unwrap()
        .components
        .insert(UI_GRID.into(), json!({"unit":"world"}));
    let mut builder = EngineBuilder::new();
    builder
        .register_action("confirm", "Fixture action", 0., 1.)
        .unwrap();
    builder.add_plugin(OwnershipScopesPlugin).unwrap();
    builder
        .add_plugin(TimePlugin {
            domains: vec![engine_core::time::TimeDomain {
                name: "ui".into(),
                pause_policy: engine_core::time::PausePolicy::Independent,
                scale: 1024,
            }],
        })
        .unwrap();
    builder.add_plugin(FeaturesPlugin).unwrap();
    let mut engine = builder.build(s, 1).unwrap();
    engine = engine
        .edited_candidate(|world| {
            start_tween(
                world,
                TweenRequest {
                    target: SequenceTarget {
                        entity_id: NODE.into(),
                        property: "ui.offset".into(),
                        parameter: None,
                    },
                    end: SequenceValue::Vec2([0., -10.]),
                    duration_ticks: 8,
                    easing: SequenceEasing::BackOut { overshoot: 1.70158 },
                    conflict: TweenConflict::Reject,
                    clock: TweenClock::Gameplay,
                    scope: None,
                },
            )?;
            Ok(())
        })
        .unwrap();
    engine.advance(3, InputState::default()).unwrap();
    let motion = engine.world().get::<UiMotion>(NODE).unwrap().offset;
    assert!(motion.iter().any(|v| v.fract() != 0.));
    let query = UiLayoutRequest {
        device: None,
        viewport: [320., 180.],
        scroll: BTreeMap::new(),
    };
    let checkpoint = engine.checkpoint().unwrap();
    let report = resolve_world_ui_layout(engine.world(), &query).unwrap();
    assert!(report.elements[NODE].rect.iter().all(|v| v.fract() == 0.));
    assert_eq!(engine.checkpoint().unwrap(), checkpoint);
    let mut restored = engine.restored_candidate(checkpoint).unwrap();
    for _ in 0..6 {
        engine.step(InputState::default()).unwrap();
        restored.step(InputState::default()).unwrap();
        assert_eq!(engine.checkpoint().unwrap(), restored.checkpoint().unwrap());
        assert_eq!(
            resolve_world_ui_layout(engine.world(), &query).unwrap(),
            resolve_world_ui_layout(restored.world(), &query).unwrap()
        );
    }
}

#[test]
fn disabled_collection_button_keeps_game_base_separate_from_device_variant() {
    let mut s = scene();
    let components = &mut s.entities.get_mut(NODE).unwrap().components;
    components.remove(UI_STYLE);
    components.get_mut(UI).unwrap()["kind"] = json!("panel");
    components.get_mut(UI).unwrap()["action"] = json!(null);
    components.insert(UI_WIDGET.into(),json!({"control":{"kind":"collection","collection":{"items":[{"id":"row","label":"AV"}],"columns":1,"row_height":32,"max_selected":0,"presentation":{"buttons":[{"id":"buy","width":50,"inset":[0,0,0,0],"style":{"normal":{"color":[1,1,1,1],"text_outline":{"color":[0,0,0,1]}},"selected":{"color":[1,1,0,1]},"disabled":{"color":[0.4,0.4,0.4,1]}}}],"items":{"row":{"buttons":{"buy":{"label":"AV","disabled":true,"selected":true}}}}}}}}));
    let report = resolve(&s);
    let button = &report.elements[NODE].collection.as_ref().unwrap().cells[0].buttons[0];
    let visual = button.visual.as_ref().unwrap();
    assert_eq!(visual.normal.color, Some([1., 1., 0., 1.]));
    assert_eq!(visual.disabled_paint.color, Some([0.4, 0.4, 0.4, 1.]));
    assert_eq!(
        button.presentation.as_ref().unwrap().paint.color,
        visual.disabled_paint.color
    );
    assert_eq!(
        button.presentation.as_ref().unwrap().texts[0]
            .text
            .fragments[0]
            .color,
        [0.4, 0.4, 0.4, 1.]
    );
}

#[test]
fn approved_easing_curves_match_immutable_k_over_64_bits() {
    let expected: std::collections::BTreeMap<String, Vec<u32>> =
        serde_json::from_str(include_str!("../../../test-assets/ui/easing-bits.json")).unwrap();
    let curves = [
        ("back_in", SequenceEasing::BackIn { overshoot: 1.70158 }),
        ("back_out", SequenceEasing::BackOut { overshoot: 1.70158 }),
        (
            "back_in_out",
            SequenceEasing::BackInOut { overshoot: 1.70158 },
        ),
        (
            "spring",
            SequenceEasing::Spring {
                oscillations: 2,
                damping: 3,
            },
        ),
    ];
    for (name, curve) in curves {
        let actual = (0..=64)
            .map(|k| curve.sample(k as f32 / 64.).to_bits())
            .collect::<Vec<_>>();
        assert_eq!(actual, expected[name], "{name}");
    }
}

fn uid(n: u32) -> String {
    format!("82000000-0000-4000-8000-{n:012}")
}
const FONT_ONE: u32 = 1;
const FONT_TWO: u32 = 2;
const THEME_ONE: u32 = 3;
const THEME_TWO: u32 = 4;
const ROOT_ID: u32 = 5;
const TEXT_ONE: u32 = 6;
const TEXT_TWO: u32 = 7;
const TEXT_THREE: u32 = 8;
const MISSING: u32 = 99;
fn font_entity(texture: char) -> EntityDef {
    let mut value = serde_json::to_value(font()).unwrap();
    value["texture"] = json!(texture.to_string().repeat(64));
    EntityDef {
        label: "Font".into(),
        parent: None,
        components: BTreeMap::from([(UI_BITMAP_FONT.into(), value)]),
    }
}
fn theme_entity() -> EntityDef {
    EntityDef {
        label: "Theme".into(),
        parent: None,
        components: BTreeMap::from([(
            UI_THEME.into(),
            json!({"styles":{"one":{"normal":{"color":[1,0,0,1]},"padding":[0,0,0,0]},"two":{"normal":{"color":[0,1,0,1]},"padding":[0,0,0,0]}}}),
        )]),
    }
}
fn label_entity(text: &str, rect: [u32; 4], extra: Vec<(&str, serde_json::Value)>) -> EntityDef {
    let mut components = BTreeMap::from([
        (UI.into(), json!({"kind":"text","text":text,"rect":rect})),
        (UI_LAYOUT.into(), json!({"parent":uid(ROOT_ID)})),
    ]);
    components.extend(extra.into_iter().map(|(k, v)| (k.to_string(), v)));
    EntityDef {
        label: "Label".into(),
        parent: None,
        components,
    }
}
fn bitmap_text(font: u32, scale: u8) -> serde_json::Value {
    json!({"bitmap":{"font":uid(font),"scale":scale},"line_height":1.0,"wrap":"none"})
}
fn style(theme: u32, name: &str) -> serde_json::Value {
    json!({"theme":uid(theme),"name":name})
}
/// Two fonts, two themes, an auto-height column root and three labels; the first label is always good.
fn shared_scene() -> Scene {
    let mut entities = BTreeMap::new();
    entities.insert(uid(FONT_ONE), font_entity('a'));
    entities.insert(uid(FONT_TWO), font_entity('b'));
    entities.insert(uid(THEME_ONE), theme_entity());
    entities.insert(uid(THEME_TWO), theme_entity());
    entities.insert(
        uid(ROOT_ID),
        EntityDef {
            label: "Root".into(),
            parent: None,
            components: BTreeMap::from([
                (
                    UI.into(),
                    json!({"kind":"panel","text":"","rect":[0,0,64,32]}),
                ),
                (
                    UI_LAYOUT.into(),
                    json!({"direction":"column","height":{"kind":"auto","value":0}}),
                ),
            ]),
        },
    );
    entities.insert(
        uid(TEXT_ONE),
        label_entity(
            "AV AV A",
            [0, 0, 64, 8],
            vec![
                (UI_TEXT, bitmap_text(FONT_ONE, 1)),
                (UI_STYLE, style(THEME_ONE, "one")),
            ],
        ),
    );
    entities.insert(
        uid(TEXT_TWO),
        label_entity(
            "VA A?",
            [0, 0, 64, 8],
            vec![
                (UI_TEXT, bitmap_text(FONT_ONE, 1)),
                (UI_STYLE, style(THEME_ONE, "two")),
            ],
        ),
    );
    entities.insert(
        uid(TEXT_THREE),
        label_entity(
            "AAA",
            [0, 0, 64, 8],
            vec![
                (UI_TEXT, bitmap_text(FONT_TWO, 1)),
                (UI_STYLE, style(THEME_TWO, "one")),
            ],
        ),
    );
    Scene {
        schema_version: 1,
        id: "82000000-0000-4000-8000-000000000000".into(),
        label: "Shared bitmap fonts".into(),
        entities,
    }
}
fn request() -> UiLayoutRequest {
    UiLayoutRequest {
        device: None,
        viewport: [320., 180.],
        scroll: BTreeMap::new(),
    }
}
#[test]
fn bitmap_tree_reports_match_public_measure() {
    let mut s = shared_scene();
    s.entities.get_mut(&uid(ROOT_ID)).unwrap().components.insert(
        UI_LAYOUT.into(),
        json!({"direction":"column","width":{"kind":"px","value":40},"height":{"kind":"auto","value":0},"padding":[0,0,0,0]}),
    );
    for (id, text, wrap, scale, width) in [
        (TEXT_ONE, "AV AV A", "none", 2, 20),
        (TEXT_TWO, "VA AV?A VA", "word", 1, 16),
        (TEXT_THREE, "AAA AVA", "word", 2, 30),
    ] {
        let components = &mut s.entities.get_mut(&uid(id)).unwrap().components;
        components.remove(UI_STYLE);
        components.get_mut(UI).unwrap()["text"] = json!(text);
        components.get_mut(UI).unwrap()["color"] = json!([0.5, 0.25, 1, 1]);
        components.get_mut(UI).unwrap()["rect"] = json!([0, 0, width, 8]);
        let mut options = bitmap_text(if id == TEXT_THREE { FONT_TWO } else { FONT_ONE }, scale);
        options["wrap"] = json!(wrap);
        if id == TEXT_TWO {
            options["spans"] = json!([
                {"text":"VA ","color":[1,0,0,1]},
                {"text":"AV?A VA"}
            ]);
        }
        components.insert(UI_TEXT.into(), options);
    }
    let report = resolve_ui_layout(&s, &request()).unwrap();
    assert_eq!(report, {
        let mut engine = engine_from(s.clone());
        engine.step(engine_core::InputState::default()).unwrap();
        resolve_world_ui_layout(engine.world(), &request()).unwrap()
    });
    for id in [TEXT_ONE, TEXT_TWO, TEXT_THREE] {
        let id = uid(id);
        let element = &report.elements[&id];
        let text: UiText =
            serde_json::from_value(s.entities[&id].components[UI_TEXT].clone()).unwrap();
        let ui: UiElement = serde_json::from_value(s.entities[&id].components[UI].clone()).unwrap();
        let font_id = uid(if id == uid(TEXT_THREE) {
            FONT_TWO
        } else {
            FONT_ONE
        });
        let font: UiBitmapFont =
            serde_json::from_value(s.entities[&font_id].components[UI_BITMAP_FONT].clone())
                .unwrap();
        let expected =
            measure_bitmap_text(&text, &ui.text, ui.color, element.rect[2], &font).unwrap();
        assert!(expected.font.starts_with("bitmap:"));
        assert_eq!(element.text.as_ref().unwrap(), &expected, "{id}");
    }
}
fn engine_from(scene: Scene) -> engine_core::Engine {
    let mut builder = engine_core::EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin).unwrap();
    builder.build(scene, 7).unwrap()
}
#[test]
fn world_and_scene_ui_reports_match_with_shared_fonts_and_theme() {
    let s = shared_scene();
    let mut engine = engine_from(s.clone());
    engine.step(engine_core::InputState::default()).unwrap();
    let from_scene = resolve_ui_layout(&s, &request()).unwrap();
    assert_eq!(
        resolve_world_ui_layout(engine.world(), &request()).unwrap(),
        from_scene
    );
    for id in [TEXT_ONE, TEXT_TWO, TEXT_THREE] {
        let element = &from_scene.elements[&uid(id)];
        assert!(element.text.as_ref().unwrap().font.starts_with("bitmap:"));
        assert!(element.visual.is_some());
    }
}
type Edit = fn(&mut Scene);
type DecodeError = fn(&serde_json::Value) -> String;
fn component<'a>(scene: &'a mut Scene, id: u32, name: &str) -> &'a mut serde_json::Value {
    scene
        .entities
        .get_mut(&uid(id))
        .unwrap()
        .components
        .get_mut(name)
        .unwrap()
}
fn font_decode_error(value: &serde_json::Value) -> String {
    serde_json::from_value::<UiBitmapFont>(value.clone())
        .unwrap_err()
        .to_string()
}
fn theme_decode_error(value: &serde_json::Value) -> String {
    serde_json::from_value::<UiTheme>(value.clone())
        .unwrap_err()
        .to_string()
}
const FONT_BOUNDS: &str =
    "Bitmap font exceeds name, atlas, metric, glyph, kerning or license bounds";
const TEXT_BOUNDS: &str = "Bitmap text requires font UUID, scale 1..8, integer spacing and color-only spans; excludes shaping";
const THEME_BOUNDS: &str = "UI theme requires 1..64 bounded named styles";
const FONT_FIELDS: &str = "expected one of `name`, `texture`, `size`, `line_height`, `baseline`, `glyphs`, `kerning`, `fallback`, `license`";
fn tree(message: &str) -> String {
    format!("ui_layout_tree|/entities|{message}")
}
fn invalid(id: u32, name: &str, message: &str) -> String {
    format!(
        "invalid_component|/entities/{}/components/{name}|{message}",
        uid(id)
    )
}
struct Rejection {
    name: &'static str,
    edit: Edit,
    error: String,
    diagnostics: Vec<String>,
    /// Entity and component whose decode error must equal the reported message.
    decoded: Option<(u32, &'static str, DecodeError)>,
}
/// Messages are pinned from main before the shared-decode change; the first failing entity is never
/// the first entity that uses the shared font or theme, so a memo cannot hide a later failure.
fn rejections() -> Vec<Rejection> {
    let mut cases = Vec::new();
    let mut case = |name, edit: Edit, error: String, diagnostics: Vec<String>| {
        cases.push(Rejection {
            name,
            edit,
            error,
            diagnostics,
            decoded: None,
        });
    };
    case(
        "missing font entity on a second font",
        |s| component(s, TEXT_TWO, UI_TEXT)["bitmap"]["font"] = json!(uid(MISSING)),
        "Bitmap font entity missing".into(),
        vec![tree("Bitmap font entity missing")],
    );
    case(
        "second font fails validate_ui_bitmap_font",
        |s| {
            component(s, FONT_TWO, UI_BITMAP_FONT)["kerning"] =
                json!([{"left":"A","right":"V","adjust":99}])
        },
        FONT_BOUNDS.into(),
        vec![
            invalid(FONT_TWO, UI_BITMAP_FONT, FONT_BOUNDS),
            tree(FONT_BOUNDS),
        ],
    );
    case(
        "second font conflicts on atlas dimensions",
        |s| {
            let font = component(s, FONT_TWO, UI_BITMAP_FONT);
            font["texture"] = json!("a".repeat(64));
            font["size"] = json!([16, 16]);
        },
        "Conflicting bitmap atlas dimensions".into(),
        vec![tree("Conflicting bitmap atlas dimensions")],
    );
    case(
        "invalid ui text on the second entity sharing a good font",
        |s| component(s, TEXT_TWO, UI_TEXT)["bitmap"]["scale"] = json!(9),
        TEXT_BOUNDS.into(),
        vec![invalid(TEXT_TWO, UI_TEXT, TEXT_BOUNDS), tree(TEXT_BOUNDS)],
    );
    case(
        "theme entity missing on a second theme",
        |s| component(s, TEXT_THREE, UI_STYLE)["theme"] = json!(uid(MISSING)),
        "UI theme entity missing".into(),
        vec![tree("UI theme entity missing")],
    );
    case(
        "second theme fails validate_ui_theme",
        |s| component(s, THEME_TWO, UI_THEME)["styles"] = json!({}),
        THEME_BOUNDS.into(),
        vec![
            invalid(THEME_TWO, UI_THEME, THEME_BOUNDS),
            tree(THEME_BOUNDS),
        ],
    );
    case(
        "named style missing after the theme resolved for an earlier entity",
        |s| component(s, TEXT_TWO, UI_STYLE)["name"] = json!("absent"),
        "Named UI style missing from theme".into(),
        vec![tree("Named UI style missing from theme")],
    );
    let unknown_font = format!("unknown field `bogus`, {FONT_FIELDS}");
    cases.push(Rejection {
        name: "second font has an unknown field",
        edit: |s| component(s, FONT_TWO, UI_BITMAP_FONT)["bogus"] = json!(1),
        diagnostics: vec![
            invalid(FONT_TWO, UI_BITMAP_FONT, &unknown_font),
            tree(&unknown_font),
        ],
        error: unknown_font,
        decoded: Some((FONT_TWO, UI_BITMAP_FONT, font_decode_error)),
    });
    let wrong_type = "invalid type: string \"tall\", expected u16";
    cases.push(Rejection {
        name: "second font has a wrong type",
        edit: |s| component(s, FONT_TWO, UI_BITMAP_FONT)["line_height"] = json!("tall"),
        diagnostics: vec![
            invalid(FONT_TWO, UI_BITMAP_FONT, wrong_type),
            tree(wrong_type),
        ],
        error: wrong_type.into(),
        decoded: Some((FONT_TWO, UI_BITMAP_FONT, font_decode_error)),
    });
    let unknown_theme = "unknown field `bogus`, expected `styles`";
    cases.push(Rejection {
        name: "second theme has an unknown field",
        edit: |s| component(s, THEME_TWO, UI_THEME)["bogus"] = json!(1),
        diagnostics: vec![
            invalid(THEME_TWO, UI_THEME, unknown_theme),
            tree(unknown_theme),
        ],
        error: unknown_theme.into(),
        decoded: Some((THEME_TWO, UI_THEME, theme_decode_error)),
    });
    let theme_type = "invalid type: sequence, expected a map";
    cases.push(Rejection {
        name: "second theme has a wrong type",
        edit: |s| component(s, THEME_TWO, UI_THEME)["styles"] = json!([1]),
        diagnostics: vec![
            invalid(THEME_TWO, UI_THEME, theme_type),
            format!(
                "asset_reference_shape|/entities/{}/components/{UI_THEME}/styles|Declared asset reference requires an object.",
                uid(THEME_TWO)
            ),
            tree(theme_type),
        ],
        error: theme_type.into(),
        decoded: Some((THEME_TWO, UI_THEME, theme_decode_error)),
    });
    cases
}
#[test]
fn shared_font_and_theme_rejections_keep_their_text() {
    let mut builder = engine_core::EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin).unwrap();
    let registry = builder.model_registry();
    resolve_ui_layout(&shared_scene(), &request()).unwrap();
    assert!(shared_scene().validate_with_registry(registry).is_empty());
    for case in rejections() {
        let mut s = shared_scene();
        (case.edit)(&mut s);
        let error = resolve_ui_layout(&s, &request()).unwrap_err();
        assert_eq!(error, case.error, "{}", case.name);
        let diagnostics: Vec<String> = s
            .validate_with_registry(registry)
            .into_iter()
            .map(|d| format!("{}|{}|{}", d.code, d.path, d.message))
            .collect();
        assert_eq!(diagnostics, case.diagnostics, "{}", case.name);
        if let Some((id, name, decode)) = case.decoded {
            assert_eq!(
                error,
                decode(&s.entities[&uid(id)].components[name]),
                "{}",
                case.name
            );
        }
    }
}
