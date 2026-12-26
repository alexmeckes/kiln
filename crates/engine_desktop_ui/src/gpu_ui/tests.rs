use super::*;
use crate::canvas::{CachedGlyphMask, GlyphCacheKey};
use crate::*;
use engine_core::EngineBuilder;
use engine_features::{FeaturesPlugin, UI, UI_LAYOUT, UI_MASK, UI_PROGRESS, UI_TEXT};
use serde_json::json;

#[test]
fn gpu_ui_quad_layout_and_glyph_atlas_packing_caching_and_reset() {
    assert_eq!(std::mem::size_of::<GpuUiQuad>(), GPU_UI_QUAD_BYTES);
    let q = GpuUiQuad::rounded_box(
        [10., 20., 200., 60.],
        [0., 0., 1920., 1080.],
        [0.1, 0.2, 0.3, 0.9],
        [0.8, 0.9, 1.0, 1.0],
        8.0,
        2.0,
    );
    assert_eq!(q.flags, GPU_UI_FLAG_ROUNDED | GPU_UI_FLAG_BORDER);
    let mut packed = Vec::new();
    pack_gpu_ui_quads_le(&[q, q], &mut packed);
    assert_eq!(packed.len(), GPU_UI_QUAD_BYTES * 2);

    // Shelf packing, non-overlapping UVs, cache hit reuse, and reset on overflow.
    let mut atlas = GpuGlyphAtlas::new(64, 64);
    let mut uploads = Vec::new();
    let mut uv_rects = Vec::new();
    for gid in 0u16..10 {
        let key = GlyphCacheKey {
            font_id: 0,
            glyph_id: gid,
            scale_bits: 1.0f32.to_bits(),
            bold: false,
            italic: false,
            aliased: false,
            sub_x: 0,
            sub_y: 0,
        };
        let mask = CachedGlyphMask {
            offset_x: 0,
            offset_y: -12,
            width: 12,
            height: 12,
            alpha_bytes: vec![200u8; 12 * 12],
        };
        let entry = atlas.insert_mask(key, &mask).unwrap();
        assert!(!entry.empty);
        assert!(entry.uv_rect[2] > entry.uv_rect[0]);
        assert!(entry.uv_rect[3] > entry.uv_rect[1]);
        for prev in &uv_rects {
            let p: &[f32; 4] = prev;
            let overlaps = entry.uv_rect[0] < p[2]
                && p[0] < entry.uv_rect[2]
                && entry.uv_rect[1] < p[3]
                && p[1] < entry.uv_rect[3];
            assert!(!overlaps, "packed glyph UVs must not overlap");
        }
        uv_rects.push(entry.uv_rect);
    }
    let was_reset = atlas.take_pending(&mut uploads);
    assert!(was_reset);
    assert_eq!(uploads.len(), 10);

    // Repeat lookups hit cache with zero pending uploads.
    for gid in 0u16..10 {
        let key = GlyphCacheKey {
            font_id: 0,
            glyph_id: gid,
            scale_bits: 1.0f32.to_bits(),
            bold: false,
            italic: false,
            aliased: false,
            sub_x: 0,
            sub_y: 0,
        };
        assert!(atlas.lookup(&key).is_some());
    }
    let reset2 = atlas.take_pending(&mut uploads);
    assert!(!reset2);
    assert!(uploads.is_empty());
    assert_eq!(atlas.stats().hits, 10);

    // Force shelf overflow -> atlas resets cleanly.
    let resets_before = atlas.stats().resets;
    for gid in 10u16..40 {
        let key = GlyphCacheKey {
            font_id: 0,
            glyph_id: gid,
            scale_bits: 1.0f32.to_bits(),
            bold: false,
            italic: false,
            aliased: false,
            sub_x: 0,
            sub_y: 0,
        };
        let mask = CachedGlyphMask {
            offset_x: 0,
            offset_y: -12,
            width: 14,
            height: 14,
            alpha_bytes: vec![180u8; 14 * 14],
        };
        atlas.insert_mask(key, &mask).unwrap();
    }
    assert!(atlas.stats().resets > resets_before);
}

#[test]
fn gpu_ui_emitter_quad_parity_scrolling_zero_atlas_uploads_and_fallback_detection() {
    let id = |n: u32| format!("e5000000-0000-4000-8000-{n:012x}");
    let mut entities = serde_json::Map::new();
    entities.insert(
        id(1),
        json!({
            "label": "RoundedBadge",
            "parent": null,
            "components": {
                UI: {
                    "kind": "panel",
                    "text": "",
                    "rect": [16, 16, 220, 48],
                    "background": [0.1, 0.2, 0.35, 0.9]
                },
                UI_MASK: { "kind": "rounded_rect", "radius": 8.0 },
                UI_PROGRESS: {
                    "value": 65.0,
                    "min": 0.0,
                    "max": 100.0,
                    "color": [0.2, 0.85, 0.4, 1.0]
                }
            }
        }),
    );
    entities.insert(
        id(2),
        json!({
            "label": "ScrollContainer",
            "parent": null,
            "components": {
                UI: {
                    "kind": "panel",
                    "text": "",
                    "rect": [16, 80, 400, 120],
                    "background": [0.05, 0.08, 0.12, 0.85]
                },
                UI_LAYOUT: {
                    "direction": "column",
                    "width": {"kind": "px", "value": 400.0},
                    "height": {"kind": "px", "value": 120.0},
                    "padding": [6.0, 6.0, 6.0, 6.0],
                    "gap": 4.0,
                    "overflow": "scroll",
                    "align": "stretch"
                }
            }
        }),
    );
    for row in 0u32..16 {
        entities.insert(
            id(10 + row),
            json!({
                "label": format!("Row{row}"),
                "parent": null,
                "components": {
                    UI: {
                        "kind": "panel",
                        "text": format!("Item {row:02} HP 100"),
                        "rect": [0, 0, 380, 28],
                        "background": [0.12, 0.16, 0.24, 0.9],
                        "font_size": 14.0
                    },
                    UI_LAYOUT: {
                        "parent": id(2),
                        "order": row as i32,
                        "height": {"kind": "px", "value": 28.0},
                        "padding": [4.0, 8.0, 4.0, 8.0]
                    },
                    UI_TEXT: {}
                }
            }),
        );
    }

    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin).unwrap();
    let engine = builder
        .build(
            serde_json::from_value(json!({
                "schema_version": 1,
                "id": id(0),
                "label": "GPU UI Emitter Parity",
                "entities": entities
            }))
            .unwrap(),
            1,
        )
        .unwrap();

    let images = NativeUiImages::new();
    let projections = BTreeMap::new();
    let mut ui = NativeUi::new();

    // 1) Initial 4K GPU draw list emission populates glyph atlas and emits rounded/progress/text quads.
    let view1 = ui
        .emit_gpu_draw_list_cached(engine.world(), 3840, 2160, &images, &projections, Some(1))
        .unwrap();
    assert!(view1.eligible);
    assert_eq!(view1.fallback_reason, None);
    assert!(view1.changed);
    assert!(!view1.quads.is_empty());
    assert!(!view1.atlas_uploads.is_empty());
    assert!(
        view1
            .quads
            .iter()
            .any(|q| (q.flags & GPU_UI_FLAG_ROUNDED) != 0 && q.corner_radius == 8.0),
        "expected rounded-rect SDF quad"
    );
    assert!(
        view1
            .quads
            .iter()
            .any(|q| (q.flags & GPU_UI_FLAG_GLYPH_MASK) != 0),
        "expected glyph atlas quads"
    );
    // Zero 33 MiB CPU RGBA buffer allocation!
    assert_eq!(ui.frame.rgba.len(), 4);

    // 2) Steady-state re-emit: changed == false, 0 atlas uploads.
    let view2 = ui
        .emit_gpu_draw_list_cached(engine.world(), 3840, 2160, &images, &projections, Some(1))
        .unwrap();
    assert!(view2.eligible);
    assert!(!view2.changed);
    assert!(view2.atlas_uploads.is_empty());

    // 3) Scroll the list repeatedly -> quads update cleanly, offscreen items clipped,
    //    and after warming digits, steady-state scrolling triggers 0 atlas uploads!
    ui.pointer_move([100., 120.]);
    assert!(ui.scroll([0., 60.]));
    let _ = ui
        .emit_gpu_draw_list_cached(engine.world(), 3840, 2160, &images, &projections, Some(1))
        .unwrap();
    assert!(ui.scroll([0., 60.]));
    let _ = ui
        .emit_gpu_draw_list_cached(engine.world(), 3840, 2160, &images, &projections, Some(1))
        .unwrap();
    // Scroll back to already-seen rows -> 0 atlas uploads!
    assert!(ui.scroll([0., -30.]));
    let view_scroll = ui
        .emit_gpu_draw_list_cached(engine.world(), 3840, 2160, &images, &projections, Some(1))
        .unwrap();
    assert!(view_scroll.eligible);
    assert!(view_scroll.changed);
    assert!(
        view_scroll.atlas_uploads.is_empty(),
        "scrolling over cached glyphs must upload 0 atlas glyphs"
    );
    assert_eq!(ui.frame.rgba.len(), 4);

    // 4) Non-rounded (ellipse) mask cleanly reports ComplexClipMask fallback and CPU path works.
    let mut builder2 = EngineBuilder::new();
    builder2.add_plugin(FeaturesPlugin).unwrap();
    let fallback_engine = builder2
        .build(
            serde_json::from_value(json!({
                "schema_version": 1,
                "id": id(0),
                "label": "CPU Fallback Fixture",
                "entities": {
                    id(1): {
                        "label": "EllipsePanel",
                        "parent": null,
                        "components": {
                            UI: {
                                "kind": "panel",
                                "text": "",
                                "rect": [10, 10, 64, 64],
                                "background": [1.0, 0.0, 0.0, 1.0]
                            },
                            UI_MASK: { "kind": "ellipse" }
                        }
                    }
                }
            }))
            .unwrap(),
            1,
        )
        .unwrap();
    let fb = ui
        .emit_gpu_draw_list_cached(
            fallback_engine.world(),
            128,
            128,
            &images,
            &projections,
            Some(2),
        )
        .unwrap();
    assert!(!fb.eligible);
    assert_eq!(
        fb.fallback_reason,
        Some(GpuUiFallbackReason::ComplexClipMask)
    );
    let cpu_frame = ui
        .render_with_images(fallback_engine.world(), 128, 128, &images)
        .unwrap();
    assert_eq!(cpu_frame.rgba.len(), 128 * 128 * 4);
    // Center of ellipse is opaque red.
    let center = ((42 * 128 + 42) * 4) as usize;
    assert_eq!(&cpu_frame.rgba[center..center + 4], &[255, 0, 0, 255]);
}

fn text_engine(text: &str, font_size: f32) -> engine_core::Engine {
    let id = |n: u32| format!("f5600000-0000-4000-8000-{n:012x}");
    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin).unwrap();
    builder
        .build(
            serde_json::from_value(json!({
                "schema_version": 1, "id": id(0), "label": "Text", "entities": {
                    id(1): {"label": "Text", "parent": null, "components": {
                        UI: {"kind": "panel", "text": text, "rect": [0, 0, 600, 100],
                            "background": [0.1, 0.1, 0.1, 1.0], "font_size": font_size},
                        UI_TEXT: {}
                    }}
                }
            }))
            .unwrap(),
            1,
        )
        .unwrap()
}

#[test]
fn a_full_glyph_atlas_restarts_the_frame_and_an_impossible_one_uses_the_cpu() {
    let images = NativeUiImages::new();
    let none = BTreeMap::new();
    let first = text_engine("ABCDEFGH", 20.);
    let second = text_engine("AijklmnopqB", 20.);
    let mut ui = NativeUi::new();
    ui.gpu_atlas = GpuGlyphAtlas::new(64, 64);
    let view = ui
        .emit_gpu_draw_list_cached(first.world(), 640, 120, &images, &none, Some(1))
        .unwrap();
    assert!(view.eligible);

    // The second text overflows what the first left: every glyph it draws is uploaded again.
    let view = ui
        .emit_gpu_draw_list_cached(second.world(), 640, 120, &images, &none, Some(2))
        .unwrap();
    assert!(view.eligible && view.atlas_reset);
    let glyphs: Vec<_> = view
        .quads
        .iter()
        .filter(|quad| quad.flags & GPU_UI_FLAG_GLYPH_MASK != 0)
        .collect();
    assert_eq!(glyphs.len(), 11);
    for glyph in glyphs {
        let at = [glyph.uv_rect[0] * 64., glyph.uv_rect[1] * 64.];
        assert!(
            view.atlas_uploads
                .iter()
                .any(|upload| [upload.x as f32, upload.y as f32] == at),
            "glyph at {at:?} was replaced"
        );
    }

    // Too many glyphs for one atlas: the CPU paints the frame instead.
    let crowded = text_engine("ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnop", 20.);
    let view = ui
        .emit_gpu_draw_list_cached(crowded.world(), 640, 120, &images, &none, Some(3))
        .unwrap();
    assert!(!view.eligible);
    assert_eq!(view.fallback_reason, Some(GpuUiFallbackReason::Capacity));
    let expected = NativeUi::new()
        .render_with_images(crowded.world(), 640, 120, &images)
        .unwrap()
        .rgba
        .clone();
    let painted = ui
        .render_with_images(crowded.world(), 640, 120, &images)
        .unwrap();
    assert_eq!(painted.rgba, expected);

    // A single glyph larger than the atlas is refused too, not an error.
    let large = text_engine("W", 96.);
    let view = ui
        .emit_gpu_draw_list_cached(large.world(), 640, 120, &images, &none, Some(4))
        .unwrap();
    assert_eq!(view.fallback_reason, Some(GpuUiFallbackReason::Capacity));
}

#[test]
fn gpu_ui_stays_eligible_with_hud_images_nine_slice_and_bitmap_fonts() {
    use engine_features::{UI_BITMAP_FONT, UI_IMAGE, UI_STYLE};

    let id = |n: u32| format!("f5700000-0000-4000-8000-{n:012x}");
    let icon_tex = "a".repeat(64);
    let font_tex = "b".repeat(64);
    let font_entity = id(99);

    let scene = json!({
        "schema_version": 1,
        "id": id(0),
        "label": "HUD Icons + Bitmap Font GPU Eligibility",
        "entities": {
            font_entity.clone(): {
                "label": "HudBitmapFont",
                "parent": null,
                "components": {
                    UI_BITMAP_FONT: {
                        "name": "PixelHud",
                        "texture": font_tex,
                        "size": [16, 8],
                        "line_height": 6,
                        "baseline": 5,
                        "glyphs": [
                            {"char": " ", "source": [0, 0, 0, 0], "advance": 3, "offset": [0, 0]},
                            {"char": "A", "source": [0, 0, 4, 6], "advance": 5, "offset": [0, -5]},
                            {"char": "B", "source": [4, 0, 4, 6], "advance": 5, "offset": [0, -5]}
                        ],
                        "kerning": [],
                        "fallback": " ",
                        "license": "Fixture authored for engine tests"
                    }
                }
            },
            id(1): {
                "label": "IconBadge",
                "parent": null,
                "components": {
                    UI: {
                        "kind": "panel",
                        "text": "",
                        "rect": [10, 10, 48, 48],
                        "background": [0.05, 0.08, 0.12, 0.8]
                    },
                    UI_IMAGE: {
                        "texture": icon_tex,
                        "size": [4, 4],
                        "source": [0, 0, 4, 4],
                        "insets": [1, 1, 1, 1],
                        "tint": [1.0, 0.9, 0.8, 1.0]
                    },
                    UI_MASK: { "kind": "rounded_rect", "radius": 6.0 }
                }
            },
            id(2): {
                "label": "BitmapScore",
                "parent": null,
                "components": {
                    UI: {
                        "kind": "panel",
                        "text": "AB",
                        "rect": [70, 12, 120, 32],
                        "background": [0.0, 0.0, 0.0, 0.5],
                        "color": [1.0, 1.0, 0.2, 1.0]
                    },
                    UI_TEXT: {
                        "bitmap": { "font": font_entity, "scale": 2 }
                    },
                    UI_STYLE: {
                        "overrides": {
                            "normal": {
                                "background": [0.0, 0.0, 0.0, 0.5],
                                "text_shadow": { "offset": [1, 1], "color": [0.0, 0.0, 0.0, 0.8] }
                            }
                        }
                    }
                }
            }
        }
    });

    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin).unwrap();
    let engine = builder
        .build(serde_json::from_value(scene).unwrap(), 1)
        .unwrap();

    let mut images = NativeUiImages::new();
    images.insert(
        icon_tex.clone(),
        std::sync::Arc::new(NativeUiImage {
            width: 4,
            height: 4,
            rgba: vec![255u8; 4 * 4 * 4],
        }),
    );
    images.insert(
        font_tex.clone(),
        std::sync::Arc::new(NativeUiImage {
            width: 16,
            height: 8,
            rgba: vec![255u8; 16 * 8 * 4],
        }),
    );

    let mut ui = NativeUi::new();
    let view = ui
        .emit_gpu_draw_list_cached(engine.world(), 320, 180, &images, &BTreeMap::new(), Some(1))
        .unwrap();
    assert!(
        view.eligible,
        "HUD with icon image + nine-slice + bitmap font must stay GPU-eligible, got {:?}",
        view.fallback_reason
    );
    assert_eq!(view.fallback_reason, None);
    assert!(view.bitmap_text);
    assert_eq!(view.textures.len(), 2);
    assert!(
        view.quads
            .iter()
            .any(|q| (q.flags & GPU_UI_FLAG_TEXTURED) != 0 && (q.flags & GPU_UI_FLAG_MASKED) != 0),
        "expected rounded-masked textured nine-slice quads"
    );
    assert!(
        view.quads
            .iter()
            .any(|q| (q.flags & GPU_UI_FLAG_TEXTURE_ALPHA_SOLID) != 0),
        "expected solid-alpha bitmap text shadow quad"
    );
    assert_eq!(ui.frame.rgba.len(), 4, "zero CPU RGBA buffer allocation");
}
