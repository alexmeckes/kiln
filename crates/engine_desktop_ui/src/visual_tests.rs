use super::*;
use engine_core::EngineBuilder;
use engine_features::*;
use serde_json::json;
const ID: &str = "d4000000-0000-4000-8000-000000000001";
const FONT: &str = "d4000000-0000-4000-8000-000000000002";
fn engine(control: serde_json::Value) -> engine_core::Engine {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin).unwrap();
    builder.build(serde_json::from_value(json!({"schema_version":1,"id":"d4000000-0000-4000-8000-000000000000","label":"Native widget fixture","entities":{
        ID:{"label":"Control","parent":null,"components":{UI:{"text":"Value","rect":[8,8,200,100]},UI_WIDGET:{"control":control},UI_TEXT:{}}}
    }})).unwrap(),1).unwrap()
}
fn focus(ui: &mut NativeUi, engine: &engine_core::Engine) {
    ui.render(engine.world(), 320, 180).unwrap();
    ui.key("Tab", true, false, false);
}
fn commit(ui: &mut NativeUi, engine: &mut engine_core::Engine) {
    let input = ui.take_input(engine.world()).unwrap();
    assert_eq!(input.messages.len(), 1);
    engine.step(input).unwrap();
    ui.render(engine.world(), 320, 180).unwrap();
}
fn value(engine: &engine_core::Engine) -> UiValue {
    engine
        .world()
        .get::<UiWidgetState>(ID)
        .unwrap()
        .value
        .clone()
}
#[test]
fn text_commits_unicode_clusters_with_original_revision_and_survives_restore() {
    let mut engine = engine(json!({"kind":"text_entry","initial":"","max_bytes":64}));
    let mut ui = NativeUi::new();
    focus(&mut ui, &engine);
    assert!(ui.text_input("Cafe\u{301}"));
    ui.key("Backspace", true, false, false);
    assert!(ui.text_input("é"));
    let pending = ui.take_input(engine.world()).unwrap();
    assert_eq!(pending.messages[0].payload["expected_revision"], 0);
    assert_eq!(
        pending.messages[0].payload["value"],
        json!({"kind":"text","value":"Café"})
    );
    engine.step(pending).unwrap();
    assert_eq!(value(&engine), UiValue::Text("Café".into()));
    let cp = engine.checkpoint().unwrap();
    let mut restored = engine.restored_candidate(cp.clone()).unwrap();
    assert_eq!(
        serde_json::to_value(restored.checkpoint().unwrap()).unwrap(),
        serde_json::to_value(cp).unwrap()
    );
    let mut next = NativeUi::new();
    focus(&mut next, &restored);
    next.text_input("!");
    commit(&mut next, &mut restored);
    assert_eq!(value(&restored), UiValue::Text("Café!".into()));
}
#[test]
fn toggles_sliders_selection_and_lists_use_shared_guarded_messages() {
    for (control, keys, expected) in [
        (
            json!({"kind":"toggle","initial":false}),
            vec!["Space"],
            UiValue::Toggle(true),
        ),
        (
            json!({"kind":"slider","initial":0,"min":0,"max":1,"step":0.25}),
            vec!["ArrowRight", "ArrowRight"],
            UiValue::Number(0.5),
        ),
        (
            json!({"kind":"select","initial":"a","options":[{"id":"a","label":"A"},{"id":"b","label":"B","disabled":true},{"id":"c","label":"C"}]}),
            vec!["ArrowDown"],
            UiValue::Selection("c".into()),
        ),
        (
            json!({"kind":"list","initial":[],"options":[{"id":"a","label":"A"},{"id":"b","label":"B"}],"max_selected":1}),
            vec!["ArrowDown", "Space"],
            UiValue::Selections(vec!["b".into()]),
        ),
    ] {
        let mut engine = engine(control);
        let mut ui = NativeUi::new();
        focus(&mut ui, &engine);
        for key in keys {
            assert!(ui.key(key, true, false, false));
        }
        commit(&mut ui, &mut engine);
        assert_eq!(value(&engine), expected);
        assert!(ui.take_input(engine.world()).unwrap().messages.is_empty());
    }
}
#[test]
fn escape_disable_and_changed_revision_cannot_publish_stale_drafts() {
    let mut engine = engine(json!({"kind":"text_entry","initial":"","max_bytes":64}));
    let mut ui = NativeUi::new();
    focus(&mut ui, &engine);
    ui.text_input("discard");
    ui.key("Escape", true, false, false);
    assert!(ui.take_input(engine.world()).unwrap().messages.is_empty());
    focus(&mut ui, &engine);
    ui.text_input("old");
    engine
        .step(engine_core::InputState {
            messages: vec![engine_core::InputMessage {
                entity: ID.into(),
                channel: UI_EDIT_CHANNEL.into(),
                payload: json!({"expected_revision":0,"value":{"kind":"text","value":"external"}}),
            }],
            ..Default::default()
        })
        .unwrap();
    assert!(ui.take_input(engine.world()).unwrap().messages.is_empty());
    assert_eq!(value(&engine), UiValue::Text("external".into()));
    ui.text_input("pending");
    let engine = engine
        .edited_candidate(|world| {
            world.get_mut::<UiWidget>(ID).unwrap().disabled = true;
            Ok(())
        })
        .unwrap();
    assert!(ui.take_input(engine.world()).unwrap().messages.is_empty());
}
#[test]
fn shaped_font_and_nine_slice_paint_without_advancing_the_world() {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin).unwrap();
    let font = prepare_ui_font(ui_font_bytes(false), "Fixture: bundled Roboto OFL").unwrap();
    let scene=serde_json::from_value(json!({"schema_version":1,"id":"d4000000-0000-4000-8000-000000000000","label":"Native visuals fixture","entities":{
        ID:{"label":"Panel","parent":null,"components":{UI:{"text":"office","rect":[8,8,200,100]},UI_TEXT:{"shaping":{"font":FONT},"vertical_align":"end"},UI_STYLE:{"overrides":{"normal":{"background":[0,0,0,1]},"hover":{"background":[1,0,0,1]}}},UI_IMAGE:{"texture":"a".repeat(64),"size":[4,4],"source":[0,0,4,4],"insets":[1,1,1,1],"tint":[1,0.5,1,0.5]}}},
        FONT:{"label":"Font","parent":null,"components":{UI_FONT:font}}
    }})).unwrap();
    let engine = builder.build(scene, 1).unwrap();
    let before = serde_json::to_value(engine.checkpoint().unwrap()).unwrap();
    let mut ui = NativeUi::new();
    assert!(
        ui.render(engine.world(), 320, 180)
            .unwrap_err()
            .contains("not admitted")
    );
    let images = BTreeMap::from([(
        "a".repeat(64),
        std::sync::Arc::new(NativeUiImage {
            width: 4,
            height: 4,
            rgba: [0, 200, 0, 255].repeat(16),
        }),
    )]);
    let frame = ui
        .render_with_images(engine.world(), 320, 180, &images)
        .unwrap();
    assert!(frame.rgba.iter().any(|v| *v != 0));
    // The green image is tinted to 100 and half blended over opaque black.
    let offset = (10 * 320 + 10) * 4;
    assert_eq!(&frame.rgba[offset..offset + 4], &[0, 50, 0, 255]);
    let shaped = frame.layout.elements[ID]
        .text
        .as_ref()
        .unwrap()
        .shaped
        .as_ref()
        .unwrap();
    assert!(shaped.glyphs[0].position[1] > 50.);
    assert!(
        frame.layout.elements[ID]
            .text
            .as_ref()
            .unwrap()
            .shaped
            .is_some()
    );
    assert_eq!(
        serde_json::to_value(engine.checkpoint().unwrap()).unwrap(),
        before
    );
}

#[test]
fn placeholder_image_paints_nothing_and_keeps_layout() {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin).unwrap();
    let scene=serde_json::from_value(json!({"schema_version":1,"id":"d4000000-0000-4000-8000-000000000000","label":"Placeholder fixture","entities":{
        ID:{"label":"Panel","parent":null,"components":{UI:{"text":"office","rect":[8,8,200,100]},UI_TEXT:{},UI_STYLE:{"overrides":{"normal":{"background":[0,0,0,1]}}},UI_IMAGE:{"texture":"a".repeat(64),"size":[4,4],"source":[0,0,4,4],"insets":[1,1,1,1],"tint":[1,0.5,1,0.5]}}}
    }})).unwrap();
    let engine = builder.build(scene, 1).unwrap();
    let real = BTreeMap::from([(
        "a".repeat(64),
        std::sync::Arc::new(NativeUiImage {
            width: 4,
            height: 4,
            rgba: [0, 200, 0, 255].repeat(16),
        }),
    )]);
    let placeholder = BTreeMap::from([(
        "a".repeat(64),
        std::sync::Arc::new(NativeUiImage::placeholder()),
    )]);
    let mut ui = NativeUi::new();
    let with_image = ui
        .render_with_images(engine.world(), 320, 180, &real)
        .unwrap();
    let mut ui = NativeUi::new();
    let degraded = ui
        .render_with_images(engine.world(), 320, 180, &placeholder)
        .unwrap();
    assert_eq!(
        with_image.layout, degraded.layout,
        "layout and hit rects are unchanged"
    );
    let offset = (10 * 320 + 10) * 4;
    assert_eq!(&with_image.rgba[offset..offset + 4], &[0, 50, 0, 255]);
    assert_eq!(
        &degraded.rgba[offset..offset + 4],
        &[0, 0, 0, 255],
        "background shows"
    );
}

#[test]
fn degraded_bitmap_font_atlas_paints_nothing_and_does_not_fault() {
    const ATLAS: &str = "acc334cff17808fd40f11032eeb504c588acb22340101e2ebb46f655ae307c8e";
    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin).unwrap();
    let scene=serde_json::from_value(json!({"schema_version":1,"id":"d4000000-0000-4000-8000-000000000000","label":"Bitmap fixture","entities":{
        FONT:{"label":"Font","parent":null,"components":{UI_BITMAP_FONT:{"name":"Fixture","texture":ATLAS,"size":[16,8],"line_height":6,"baseline":5,
            "glyphs":[{"char":" ","source":[0,0,0,0],"offset":[0,0],"advance":2},{"char":"A","source":[0,0,3,5],"offset":[0,-5],"advance":4}],
            "kerning":[],"fallback":" ","license":"Fixture authored for engine tests"}}},
        ID:{"label":"Label","parent":null,"components":{UI:{"kind":"text","text":"A","rect":[4,4,40,12]},UI_TEXT:{"bitmap":{"font":FONT,"scale":2},"line_height":1.0}}}
    }})).unwrap();
    let engine = builder.build(scene, 1).unwrap();
    let placeholder = BTreeMap::from([(
        ATLAS.to_owned(),
        std::sync::Arc::new(NativeUiImage::placeholder()),
    )]);
    let mut ui = NativeUi::new();
    let painted = ui
        .render_with_images(engine.world(), 64, 32, &placeholder)
        .expect("a degraded atlas must not fault the handle");
    assert!(
        painted.rgba.iter().all(|&byte| byte == 0),
        "no glyph pixels"
    );
}

#[test]
fn touch_widget_release_commits_and_cancellation_does_not() {
    let mut engine = engine(json!({"kind":"toggle","initial":false}));
    let mut ui = NativeUi::new();
    ui.render(engine.world(), 320, 180).unwrap();
    assert!(ui.touch(1, TouchPhase::Started, [20., 20.]));
    assert!(ui.touch(1, TouchPhase::Cancelled, [20., 20.]));
    assert!(ui.take_input(engine.world()).unwrap().messages.is_empty());
    assert!(ui.touch(2, TouchPhase::Started, [20., 20.]));
    assert!(ui.touch(2, TouchPhase::Ended, [20., 20.]));
    commit(&mut ui, &mut engine);
    assert_eq!(value(&engine), UiValue::Toggle(true));
}

#[test]
fn authored_focus_paint_is_not_overwritten_by_legacy_focus_chrome() {
    let engine = engine(json!({"kind":"toggle","initial":false}))
        .edited_candidate(|world| {
            world.insert(
                ID,
                UiStyle {
                    overrides: UiStyleRule {
                        focused: UiPaint {
                            border_width: Some(4.),
                            border_color: Some([1., 1., 0., 1.]),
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
    focus(&mut ui, &engine);
    let frame = ui.render(engine.world(), 320, 180).unwrap();
    let offset = (8 * 320 + 8) * 4;
    assert_eq!(&frame.rgba[offset..offset + 4], &[255, 255, 0, 255]);
}

#[test]
fn long_lists_keep_keyboard_focus_visible_and_use_source_indices() {
    let options: Vec<_> = (0..128).map(|i|json!({"id":format!("id{i}"),"label":format!("Row{i}: {}", "a".repeat(200)),"disabled":i==126})).collect();
    let mut engine = engine(json!({"kind":"list","initial":[],"options":options,"max_selected":2}));
    let mut ui = NativeUi::new();
    focus(&mut ui, &engine);
    ui.key("End", true, false, false);
    ui.render(engine.world(), 320, 180).unwrap();
    assert!(ui.nodes[ID].text.plain_text.contains("Row127:"));
    assert!(!ui.nodes[ID].text.plain_text.contains("Row0:"));
    ui.key("ArrowUp", true, false, false);
    ui.key("Space", true, false, false);
    commit(&mut ui, &mut engine);
    assert_eq!(value(&engine), UiValue::Selections(vec!["id125".into()]));
}

#[test]
fn masked_toggle_paint_and_pointer_hits_use_the_same_shape() {
    let engine = engine(json!({"kind":"toggle","initial":false}))
        .edited_candidate(|w| {
            w.insert(ID, UiMask::Ellipse)?;
            let mut element = w.get::<UiElement>(ID).unwrap().clone();
            element.background = [1., 0., 0., 1.];
            element.text.clear();
            w.insert(ID, element)?;
            Ok(())
        })
        .unwrap();
    let mut ui = NativeUi::new();
    let frame = ui.render(engine.world(), 320, 180).unwrap();
    let pixel = |x: usize, y: usize| &frame.rgba[(y * 320 + x) * 4..(y * 320 + x) * 4 + 4];
    assert_eq!(pixel(9, 9), [0, 0, 0, 0]);
    assert!(pixel(100, 50)[3] > 0);
    assert!(ui.hit([9., 9.], true).is_none());
    assert_eq!(ui.hit([100., 50.], true), Some(ID.into()));
    ui.pointer_move([9., 9.]);
    ui.pointer_button(true);
    ui.pointer_button(false);
    assert!(ui.take_input(engine.world()).unwrap().messages.is_empty());
}

#[path = "../../engine_features/examples/support/presentation_surfaces.rs"]
mod surfaces;
#[test]
fn view_images_erase_lower_panels_only_within_their_shared_mask() {
    let mut b = EngineBuilder::new();
    b.add_plugin(FeaturesPlugin).unwrap();
    let e = b.build(surfaces::scene([1., 0., 0.]), 17).unwrap();
    let mut ui = NativeUi::new();
    let frame = ui.render(e.world(), 320, 240).unwrap();
    let pixel = |x: usize, y: usize| &frame.rgba[(y * 320 + x) * 4..(y * 320 + x) * 4 + 4];
    assert_eq!(pixel(84, 84), [0, 0, 0, 0]);
    assert_eq!(pixel(21, 21)[3], 255);
    assert!(pixel(240, 70)[1] > 100);
    assert_eq!(ui.hit([181., 21.], true), None);
    assert_eq!(ui.hit([240., 70.], true), Some(surfaces::BUTTON.into()));
}

#[test]
fn nine_slice_image_paints_over_background_and_under_progress_fill_and_text() {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin).unwrap();
    let texture = "b".repeat(64);
    let scene = serde_json::from_value(json!({
        "schema_version": 1,
        "id": "d4000000-0000-4000-8000-000000000000",
        "label": "Framed progress bar fixture",
        "entities": {
            ID: {
                "label": "HpBar",
                "parent": null,
                "components": {
                    UI: {
                        "text": "HP",
                        "rect": [10, 10, 100, 30],
                        "color": [1, 1, 1, 1],
                        "background": [0, 0, 1, 1]
                    },
                    UI_IMAGE: {
                        "texture": texture,
                        "size": [4, 4],
                        "source": [0, 0, 4, 4],
                        "insets": [1, 1, 1, 1],
                        "tint": [1, 1, 1, 1]
                    },
                    "engine.ui_progress@1": {
                        "value": 0.5,
                        "color": [1, 0, 0, 1]
                    }
                }
            }
        }
    }))
    .unwrap();
    let engine = builder.build(scene, 1).unwrap();
    // 4x4 nine-slice with opaque green outer border and transparent center.
    let mut rgba = vec![0u8; 4 * 4 * 4];
    for y in 0..4 {
        for x in 0..4 {
            let i = (y * 4 + x) * 4;
            if x == 0 || y == 0 || x == 3 || y == 3 {
                rgba[i..i + 4].copy_from_slice(&[0, 200, 0, 255]);
            }
        }
    }
    let images = BTreeMap::from([(
        texture,
        std::sync::Arc::new(NativeUiImage {
            width: 4,
            height: 4,
            rgba,
        }),
    )]);
    let mut ui = NativeUi::new();
    let frame = ui
        .render_with_images(engine.world(), 160, 60, &images)
        .unwrap();
    let pixel = |x: usize, y: usize| &frame.rgba[(y * 160 + x) * 4..(y * 160 + x) * 4 + 4];
    // Left half (progress fill): red fill paints OVER the nine-slice image.
    assert_eq!(pixel(30, 25), [255, 0, 0, 255]);
    // Right half center (unfilled, transparent nine-slice center): blue background acts as plate.
    assert_eq!(pixel(80, 25), [0, 0, 255, 255]);
    // Right half top edge (unfilled, opaque nine-slice border): green border paints OVER background.
    assert_eq!(pixel(80, 10), [0, 200, 0, 255]);
}

#[test]
fn ui_image_overlays_paint_in_order_over_base_and_under_progress_and_text() {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin).unwrap();
    let frame_tex = "c".repeat(64);
    let icon_tex = "d".repeat(64);
    let badge_tex = "e".repeat(64);
    let scene = serde_json::from_value(json!({
        "schema_version": 1,
        "id": "d4000000-0000-4000-8000-000000000000",
        "label": "Multi-layer UI image slot fixture",
        "entities": {
            ID: {
                "label": "WeaponSlot",
                "parent": null,
                "components": {
                    UI: {
                        "text": "",
                        "rect": [10, 10, 100, 40],
                        "background": [0, 0, 0, 1]
                    },
                    UI_IMAGE: {
                        "texture": frame_tex,
                        "size": [4, 4],
                        "source": [0, 0, 4, 4],
                        "insets": [1, 1, 1, 1],
                        "tint": [1, 1, 1, 1],
                        "overlays": [
                            {
                                "texture": icon_tex,
                                "size": [2, 2],
                                "source": [0, 0, 2, 2],
                                "rect": [20, 10, 60, 20],
                                "tint": [1, 1, 1, 1]
                            },
                            {
                                "texture": badge_tex,
                                "size": [2, 2],
                                "source": [0, 0, 2, 2],
                                "rect": [60, 15, 20, 10],
                                "tint": [1, 1, 1, 1]
                            }
                        ]
                    },
                    "engine.ui_progress@1": {
                        "value": 0.4,
                        "color": [1, 0, 0, 1]
                    }
                }
            }
        }
    }))
    .unwrap();
    let engine = builder.build(scene, 1).unwrap();
    // All 3 textures are reported by ui_texture_ids for admission.
    let declared = engine_features::ui_texture_ids(engine.world());
    assert!(declared.contains(&frame_tex));
    assert!(declared.contains(&icon_tex));
    assert!(declared.contains(&badge_tex));

    let mut ui = NativeUi::new();
    // Missing overlay texture must fail admission.
    let partial = BTreeMap::from([(
        frame_tex.clone(),
        std::sync::Arc::new(NativeUiImage {
            width: 4,
            height: 4,
            rgba: [20, 20, 200, 255].repeat(16),
        }),
    )]);
    assert!(
        ui.render_with_images(engine.world(), 160, 60, &partial)
            .unwrap_err()
            .contains("not admitted")
    );

    let images = BTreeMap::from([
        (
            frame_tex,
            std::sync::Arc::new(NativeUiImage {
                width: 4,
                height: 4,
                rgba: [20, 20, 200, 255].repeat(16),
            }),
        ),
        (
            icon_tex,
            std::sync::Arc::new(NativeUiImage {
                width: 2,
                height: 2,
                rgba: [0, 220, 0, 255].repeat(4),
            }),
        ),
        (
            badge_tex,
            std::sync::Arc::new(NativeUiImage {
                width: 2,
                height: 2,
                rgba: [250, 240, 0, 255].repeat(4),
            }),
        ),
    ]);
    let frame = ui
        .render_with_images(engine.world(), 160, 60, &images)
        .unwrap();
    let pixel = |x: usize, y: usize| &frame.rgba[(y * 160 + x) * 4..(y * 160 + x) * 4 + 4];
    // (15, 25) is inside element [10..110, 10..50] and progress [10..50]: red progress paints over base & overlays.
    assert_eq!(pixel(35, 25), [255, 0, 0, 255]);
    // (55, 25) is outside progress [10..50], inside icon overlay [30..90, 20..40], outside badge [70..90, 25..35]: green icon.
    assert_eq!(pixel(55, 25), [0, 220, 0, 255]);
    // (75, 30) is inside both icon and badge overlays: badge (overlay 1) paints over icon (overlay 0): yellow.
    assert_eq!(pixel(75, 30), [250, 240, 0, 255]);
    // (95, 15) is outside progress and overlays: base blue frame paints over background.
    assert_eq!(pixel(95, 15), [20, 20, 200, 255]);
}

#[test]
fn ui_progress_fill_inset_preserves_underlying_nine_slice_frame() {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin).unwrap();
    let texture = "f".repeat(64);
    let scene = serde_json::from_value(json!({
        "schema_version": 1,
        "id": "d4000000-0000-4000-8000-000000000002",
        "label": "Progress fill_inset fixture (#220)",
        "entities": {
            ID: {
                "label": "FramedBar",
                "parent": null,
                "components": {
                    UI: {
                        "text": "",
                        "rect": [10, 10, 100, 30],
                        "background": [0, 0, 1, 1]
                    },
                    UI_IMAGE: {
                        "texture": texture,
                        "size": [6, 6],
                        "source": [0, 0, 6, 6],
                        "insets": [2, 2, 2, 2],
                        "tint": [1, 1, 1, 1]
                    },
                    "engine.ui_progress@1": {
                        "value": 0.5,
                        "color": [1, 0, 0, 1],
                        "fill_inset": [2, 2, 2, 2]
                    }
                }
            }
        }
    }))
    .unwrap();
    let engine = builder.build(scene, 1).unwrap();
    // 6x6 nine-slice with a 2px opaque green border and transparent 2x2 center.
    let mut rgba = vec![0u8; 6 * 6 * 4];
    for y in 0..6 {
        for x in 0..6 {
            let i = (y * 6 + x) * 4;
            if x < 2 || y < 2 || x >= 4 || y >= 4 {
                rgba[i..i + 4].copy_from_slice(&[0, 200, 0, 255]);
            }
        }
    }
    let images = BTreeMap::from([(
        texture,
        std::sync::Arc::new(NativeUiImage {
            width: 6,
            height: 6,
            rgba,
        }),
    )]);
    let mut ui = NativeUi::new();
    let frame = ui
        .render_with_images(engine.world(), 160, 60, &images)
        .unwrap();
    let pixel = |x: usize, y: usize| &frame.rgba[(y * 160 + x) * 4..(y * 160 + x) * 4 + 4];
    // Element rect is [10..110, 10..40]; with fill_inset=[2,2,2,2], inner rect is [12..108, 12..38]
    // (width 96, height 26) so 50% fill covers [12..60, 12..38].
    // Top, bottom, and left edges on the filled half stay green because fill_inset leaves the frame uncovered.
    assert_eq!(pixel(20, 10), [0, 200, 0, 255]);
    assert_eq!(pixel(20, 39), [0, 200, 0, 255]);
    assert_eq!(pixel(10, 25), [0, 200, 0, 255]);
    // Inside the filled half: red progress fill.
    assert_eq!(pixel(30, 25), [255, 0, 0, 255]);
    // Inside the unfilled half: blue background plate behind transparent nine-slice center.
    assert_eq!(pixel(80, 25), [0, 0, 255, 255]);
    // Right frame border remains green.
    assert_eq!(pixel(109, 25), [0, 200, 0, 255]);
}
