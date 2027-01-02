//! Device-scale painting: layout stays in points, the raster scales exactly, aliased text and
//! nearest images keep their pixels, the paint key follows the painted state.
use super::*;
use engine_core::EngineBuilder;
use engine_features::*;
use serde_json::{Value, json};

const PANEL: &str = "d7000000-0000-4000-8000-000000000001";
const LABEL: &str = "d7000000-0000-4000-8000-000000000002";
const SPRITE: &str = "d7000000-0000-4000-8000-000000000003";
const TEXTURE: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const SPRITE_TEXTURE: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

fn engine(entities: Value) -> engine_core::Engine {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin).unwrap();
    builder
        .build(
            serde_json::from_value(json!({"schema_version":1,
                "id":"d7000000-0000-4000-8000-000000000000","label":"Raster fixture",
                "entities":entities}))
            .unwrap(),
            1,
        )
        .unwrap()
}

/// One admitted set: images are identified by their allocation, as on a device.
fn images() -> NativeUiImages {
    static IMAGES: std::sync::OnceLock<NativeUiImages> = std::sync::OnceLock::new();
    IMAGES.get_or_init(admitted).clone()
}

fn admitted() -> NativeUiImages {
    let panel: Vec<u8> = (0..16u32)
        .flat_map(|i| [(i * 16) as u8, 200 - (i * 8) as u8, 90, 255])
        .collect();
    let sprite = [
        [255, 0, 0, 255],
        [0, 255, 0, 255],
        [0, 0, 255, 255],
        [255, 255, 0, 255],
    ]
    .concat();
    let image = |width, rgba| {
        std::sync::Arc::new(NativeUiImage {
            width,
            height: width,
            rgba,
        })
    };
    NativeUiImages::from([
        (TEXTURE.to_string(), image(4, panel)),
        (SPRITE_TEXTURE.to_string(), image(2, sprite)),
    ])
}

fn ui_fixture() -> engine_core::Engine {
    engine(json!({
        PANEL:{"label":"Panel","parent":null,"components":{
            UI:{"text":"","rect":[8,8,100,60],"background":[0.1,0.2,0.4,1.0]},
            UI_IMAGE:{"texture":TEXTURE,"size":[4,4],"source":[0,0,4,4],"insets":[1,1,1,1]}}},
        LABEL:{"label":"Label","parent":null,"components":{
            UI:{"text":"Hoard","rect":[12,80,100,24],"color":[1,1,1,1],"background":[0,0,0,0]},
            UI_TEXT:{}}}
    }))
}

fn scaled(
    ui: &mut NativeUi,
    engine: &engine_core::Engine,
    scale: f32,
    options: &RasterOptions,
) -> NativeUiFrame {
    ui.render_scaled(
        engine.world(),
        [160, 120],
        scale,
        options,
        &images(),
        &BTreeMap::new(),
    )
    .unwrap()
    .clone()
}

#[test]
fn layout_is_in_points_and_the_raster_scales_exactly() {
    let engine = ui_fixture();
    let plain = NativeUi::new()
        .render_with_images(engine.world(), 160, 120, &images())
        .unwrap()
        .clone();
    let one = scaled(&mut NativeUi::new(), &engine, 1., &RasterOptions::default());
    assert_eq!(
        one.rgba, plain.rgba,
        "scale 1 is byte-identical to render()"
    );
    for scale in [1u32, 2, 3] {
        let frame = &scaled(
            &mut NativeUi::new(),
            &engine,
            scale as f32,
            &RasterOptions::default(),
        );
        assert_eq!([frame.width, frame.height], [160 * scale, 120 * scale]);
        assert_eq!(frame.rgba.len(), (frame.width * frame.height * 4) as usize);
        for id in [PANEL, LABEL] {
            let (a, b) = (&frame.layout.elements[id], &plain.layout.elements[id]);
            assert_eq!((a.rect, a.clip), (b.rect, b.clip));
            assert_eq!(
                a.text.as_ref().map(|t| t.size),
                b.text.as_ref().map(|t| t.size)
            );
        }
        // The panel's inner pixel is the centre of its nine-slice, scaled with the layout.
        let at = |x: u32, y: u32| {
            let offset = ((y * frame.width + x) * 4) as usize;
            frame.rgba[offset..offset + 4].to_vec()
        };
        assert_eq!(at(40 * scale, 40 * scale)[3], 255);
        assert_eq!(at(2 * scale, 2 * scale), [0; 4]);
    }
}

#[test]
fn a_divisor_eight_raster_at_scale_one_paints_at_an_eighth() {
    let engine = ui_fixture();
    let frame = scaled(
        &mut NativeUi::new(),
        &engine,
        0.125,
        &RasterOptions::default(),
    );
    assert_eq!([frame.width, frame.height], [20, 15]);
    assert_eq!(frame.rgba.len(), 20 * 15 * 4);
    assert_eq!(frame.raster_scale, 0.125);
    // Out of range or not a scale at all is still refused.
    for bad in [0., -1., 16.5, f32::NAN, f32::INFINITY] {
        let mut ui = NativeUi::new();
        let refused = ui.render_scaled(
            engine.world(),
            [160, 120],
            bad,
            &RasterOptions::default(),
            &images(),
            &BTreeMap::new(),
        );
        assert!(refused.is_err(), "{bad}");
    }
}

fn alpha_values(frame: &NativeUiFrame, first_row: u32) -> BTreeSet<u8> {
    frame
        .rgba
        .as_chunks::<4>()
        .0
        .iter()
        .skip((first_row * frame.width) as usize)
        .map(|pixel| pixel[3])
        .collect()
}

#[test]
fn aliased_text_has_only_zero_or_full_alpha() {
    let engine = ui_fixture();
    let mut ui = NativeUi::new();
    let font = scaled(&mut ui, &engine, 1., &RasterOptions::default())
        .layout
        .elements[LABEL]
        .text
        .as_ref()
        .unwrap()
        .font
        .clone();
    let aliased = RasterOptions {
        aliased_fonts: BTreeSet::from([font]),
        ..Default::default()
    };
    for scale in [1.5f32, 3.] {
        let row = (76. * scale) as u32;
        let smooth = alpha_values(
            &scaled(
                &mut NativeUi::new(),
                &engine,
                scale,
                &RasterOptions::default(),
            ),
            row,
        );
        assert!(smooth.len() > 2, "smooth text has intermediate alpha");
        let hard = alpha_values(&scaled(&mut NativeUi::new(), &engine, scale, &aliased), row);
        assert_eq!(hard, BTreeSet::from([0, 255]), "scale {scale}");
    }
}

#[test]
fn nearest_images_upscale_in_uniform_blocks() {
    let engine = engine(json!({SPRITE:{"label":"Sprite","parent":null,"components":{
        UI:{"text":"","rect":[4,4,2,2],"background":[0,0,0,0]},
        UI_IMAGE:{"texture":SPRITE_TEXTURE,"size":[2,2],"source":[0,0,2,2],"insets":[0,0,0,0]}}}}));
    let blocks = |options: &RasterOptions| {
        let frame = ui_scaled_sprite(&engine, options);
        let pixel = |x: u32, y: u32| {
            let offset = ((y * frame.width + x) * 4) as usize;
            frame.rgba[offset..offset + 4].to_vec()
        };
        // The sprite covers raster pixels 12..18 in both axes: four texels of 3 x 3.
        (0..2u32)
            .flat_map(|ty| (0..2u32).map(move |tx| (tx, ty)))
            .map(|(tx, ty)| {
                let first = pixel(12 + tx * 3, 12 + ty * 3);
                let uniform =
                    (0..9).all(|i| pixel(12 + tx * 3 + i % 3, 12 + ty * 3 + i / 3) == first);
                (uniform, first)
            })
            .collect::<Vec<_>>()
    };
    let nearest = blocks(&RasterOptions {
        nearest_images: BTreeSet::from([SPRITE_TEXTURE.to_string()]),
        ..Default::default()
    });
    assert!(nearest.iter().all(|(uniform, _)| *uniform));
    assert_eq!(
        nearest
            .iter()
            .map(|(_, color)| color.clone())
            .collect::<Vec<_>>(),
        vec![
            vec![255, 0, 0, 255],
            vec![0, 255, 0, 255],
            vec![0, 0, 255, 255],
            vec![255, 255, 0, 255]
        ]
    );
    assert!(
        blocks(&RasterOptions::default())
            .iter()
            .any(|(uniform, _)| !*uniform),
        "an unlisted image is filtered at scale 3"
    );
}

fn ui_scaled_sprite(engine: &engine_core::Engine, options: &RasterOptions) -> NativeUiFrame {
    NativeUi::new()
        .render_scaled(
            engine.world(),
            [16, 16],
            3.,
            options,
            &images(),
            &BTreeMap::new(),
        )
        .unwrap()
        .clone()
}

#[test]
fn the_paint_key_follows_the_painted_state() {
    let engine = ui_fixture();
    let mut ui = NativeUi::new();
    let options = RasterOptions::default();
    let first = scaled(&mut ui, &engine, 2., &options).paint_key;
    assert_eq!(scaled(&mut ui, &engine, 2., &options).paint_key, first);
    let changed = engine
        .edited_candidate(|world| {
            world.get_mut::<UiElement>(LABEL).unwrap().background = [1., 0., 0., 1.];
            Ok(())
        })
        .unwrap();
    let second = scaled(&mut ui, &changed, 2., &options).paint_key;
    assert_ne!(second, first);
    assert_eq!(scaled(&mut ui, &changed, 2., &options).paint_key, second);
    assert_ne!(scaled(&mut ui, &changed, 3., &options).paint_key, second);
}

#[test]
fn snapped_borders_paint_exactly_one_raster_pixel_per_ui_pixel() {
    // Raster scale s / d = 3 / 4: a UI pixel is d / s = 4/3 points. At a fractional origin an
    // unsnapped border would straddle pixels with partial coverage.
    let options = RasterOptions {
        snap: true,
        ..Default::default()
    };
    let mut pixels = vec![0u8; 48 * 48 * 4];
    let mut canvas = Canvas {
        masks: &[],
        width: 48,
        height: 48,
        pixels: &mut pixels,
        raster: Raster {
            scale: 0.75,
            options: &options,
        },
        dirty_clip: None,
    };
    let (x, y, w, h, b) = (10.6f32, 7.3f32, 36f32, 24f32, 4. / 3.);
    for rect in [
        [x, y, w, b],
        [x, y + h - b, w, b],
        [x, y + b, b, h - 2. * b],
        [x + w - b, y + b, b, h - 2. * b],
    ] {
        canvas.rect(rect, [0., 0., 64., 64.], [1.; 4]);
    }
    assert!(
        pixels
            .as_chunks::<4>()
            .0
            .iter()
            .all(|p| p[3] == 0 || p[3] == 255)
    );
    let ink = |x: u32, y: u32| pixels[((y * 48 + x) * 4 + 3) as usize] == 255;
    let across = (0..48).filter(|x| ink(*x, 14)).collect::<Vec<_>>();
    let down = (0..48).filter(|y| ink(20, *y)).collect::<Vec<_>>();
    assert_eq!((across, down), (vec![8, 34], vec![5, 22]));
}

#[test]
fn span_blender_matches_scalar_pixel_blending_bit_exact() {
    use super::canvas::{blend_pixel_unchecked, blend_span_constant_alpha};

    let colors: &[[f32; 4]] = &[
        [0.0, 0.0, 0.0, 1.0],
        [1.0, 1.0, 1.0, 1.0],
        [0.2, 0.65, 0.9, 0.55],
        [0.85, 0.35, 0.15, 0.75],
        [0.125, 0.5, 0.875, 0.33],
    ];
    let alphas: &[f32] = &[
        -0.25, 0.0, 0.05, 0.25, 0.33, 0.5, 0.55, 0.75, 0.95, 1.0, 1.25,
    ];

    // 1) Exhaustive 0..=255 destination channels across homogeneous dst_a == 0,
    //    homogeneous dst_a == 255, every intermediate dst_a in 1..=254, and mixed blocks.
    let mut all_zero = vec![[0u8; 4]; 261];
    let mut all_opaque = vec![[0u8; 4]; 261];
    let mut all_translucent = vec![[0u8; 4]; 261];
    let mut mixed = vec![[0u8; 4]; 261];
    for i in 0..261usize {
        let r = (i % 256) as u8;
        let g = ((i * 7 + 13) % 256) as u8;
        let b = ((255 - (i % 256)) % 256) as u8;
        all_zero[i] = [r, g, b, 0];
        all_opaque[i] = [r, g, b, 255];
        all_translucent[i] = [r, g, b, (1 + (i % 254)) as u8];
        mixed[i] = match i % 11 {
            0 | 1 => [r, g, b, 0],
            2..=4 => [r, g, b, 255],
            _ => [r, g, b, (1 + (i * 19) % 254) as u8],
        };
    }

    for &color in colors {
        for &alpha in alphas {
            let packed_on_zero = [
                (color[0] * 255.).round() as u8,
                (color[1] * 255.).round() as u8,
                (color[2] * 255.).round() as u8,
                (alpha.clamp(0., 1.) * 255.).round() as u8,
            ];
            for (kind, base) in [
                ("dst_a=0", &all_zero),
                ("dst_a=255", &all_opaque),
                ("dst_a=1..=254", &all_translucent),
                ("mixed", &mixed),
            ] {
                // Exercise empty, sub-block, exact-block, block+tail, and full-sweep lengths.
                for &len in &[0usize, 1, 7, 8, 9, 15, 16, 17, 256, 261] {
                    let mut fast = base[..len].to_vec();
                    let mut scalar = base[..len].to_vec();
                    blend_span_constant_alpha(&mut fast, color, alpha, packed_on_zero);
                    for px in &mut scalar {
                        blend_pixel_unchecked(px, color, alpha);
                    }
                    assert_eq!(
                        fast, scalar,
                        "span parity mismatch ({kind}, len={len}, color={color:?}, alpha={alpha})"
                    );
                }
            }
        }
    }
}

#[test]
fn rect_and_clear_early_outs_and_clipped_spans_match_scalar_reference() {
    use super::canvas::{
        BandSlice, MaskContext, blend_pixel_unchecked, clear_region_band, fill_rect_band,
    };

    const W: u32 = 40;
    const H: u32 = 24;
    let options = RasterOptions::default();

    let mut seed = vec![0u8; (W * H * 4) as usize];
    for (idx, px) in seed.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        px[0] = ((idx * 29 + 3) % 256) as u8;
        px[1] = ((idx * 53 + 17) % 256) as u8;
        px[2] = ((idx * 97 + 7) % 256) as u8;
        px[3] = match idx % 4 {
            0 => 0,
            1 => 255,
            2 => 128,
            _ => ((idx * 17) % 254 + 1) as u8,
        };
    }

    // 1) Zero-area, negative, NaN, transparent, and off-screen rects/clears must be no-ops.
    let mut untouched = seed.clone();
    {
        let mut canvas = Canvas {
            masks: &[],
            width: W,
            height: H,
            pixels: &mut untouched,
            raster: Raster {
                scale: 1.0,
                options: &options,
            },
            dirty_clip: None,
        };
        let full_clip = [0., 0., W as f32, H as f32];
        // Transparent color is a no-op for rect (does not apply to clear_region).
        canvas.rect([4., 4., 10., 10.], full_clip, [1., 0., 0., 0.]);
        canvas.rect([4., 4., 10., 10.], full_clip, [1., 0., 0., -0.5]);
        for &(rect, clip, color) in &[
            ([4., 4., 0., 10.], full_clip, [1., 0., 0., 1.]),
            ([4., 4., 10., 0.], full_clip, [1., 0., 0., 1.]),
            ([4., 4., -5., 10.], full_clip, [1., 0., 0., 1.]),
            ([4., 4., f32::NAN, 10.], full_clip, [1., 0., 0., 1.]),
            ([4., 4., 10., 10.], [0., 0., 0., 10.], [1., 0., 0., 1.]),
            ([-20., 4., 15., 10.], full_clip, [1., 0., 0., 1.]),
            ([W as f32 + 2., 4., 10., 10.], full_clip, [1., 0., 0., 1.]),
            ([4., -12., 10., 10.], full_clip, [1., 0., 0., 1.]),
            ([4., H as f32 + 1., 10., 10.], full_clip, [1., 0., 0., 1.]),
            ([2., 2., 6., 6.], [10., 10., 10., 10.], [1., 0., 0., 1.]),
        ] {
            canvas.rect(rect, clip, color);
            canvas.clear_region(rect, clip);
        }
        // Direct band early-outs on empty/out-of-range inputs must also be no-ops.
        fill_rect_band(
            BandSlice {
                band: canvas.pixels,
                row_stride: W as usize * 4,
                start_y: 0,
                left: 10,
                right: 10,
            },
            [10., 20., 0., 10.],
            [1., 1., 1., 1.],
            MaskContext {
                masks: &[],
                scale: 1.0,
            },
        );
        fill_rect_band(
            BandSlice {
                band: canvas.pixels,
                row_stride: W as usize * 4,
                start_y: 0,
                left: 0,
                right: W,
            },
            [0., 10., H as f32 + 2., H as f32 + 8.],
            [1., 1., 1., 1.],
            MaskContext {
                masks: &[],
                scale: 1.0,
            },
        );
        clear_region_band(
            BandSlice {
                band: canvas.pixels,
                row_stride: W as usize * 4,
                start_y: 0,
                left: 0,
                right: W,
            },
            [2., 2., 0., 4.],
            full_clip,
            MaskContext {
                masks: &[],
                scale: 1.0,
            },
        );
    }
    assert_eq!(
        untouched, seed,
        "zero-area/off-screen ops must not mutate pixels"
    );

    // 2) Partially clipped integer & fractional rects (opaque + translucent) match scalar reference.
    for &(rect, clip, color) in &[
        (
            [-3., 2., 25., 14.],
            [0., 0., W as f32, H as f32],
            [0.9, 0.2, 0.1, 1.0],
        ),
        (
            [2.25, 1.5, 31.5, 19.25],
            [4.5, 3.0, 28.0, 16.0],
            [0.15, 0.75, 0.55, 0.6],
        ),
        (
            [5., 3., 29., 18.],
            [0., 0., W as f32, H as f32],
            [0.4, 0.3, 0.8, 1.2],
        ),
    ] {
        let mut fast = seed.clone();
        let mut reference = seed.clone();
        {
            let mut canvas = Canvas {
                masks: &[],
                width: W,
                height: H,
                pixels: &mut fast,
                raster: Raster {
                    scale: 1.0,
                    options: &options,
                },
                dirty_clip: None,
            };
            canvas.rect(rect, clip, color);
        }
        let x0 = rect[0].max(clip[0]);
        let x1 = (rect[0] + rect[2]).min(clip[0] + clip[2]);
        let y0 = rect[1].max(clip[1]);
        let y1 = (rect[1] + rect[3]).min(clip[1] + clip[3]);
        for py in 0..H {
            let vertical = ((py as f32 + 1.).min(y1) - (py as f32).max(y0)).clamp(0., 1.);
            if vertical <= 0. {
                continue;
            }
            for px in 0..W {
                let horizontal = ((px as f32 + 1.).min(x1) - (px as f32).max(x0)).clamp(0., 1.);
                let alpha = color[3] * horizontal * vertical;
                if alpha > 0. {
                    let off = ((py * W + px) * 4) as usize;
                    blend_pixel_unchecked(&mut reference[off..off + 4], color, alpha);
                }
            }
        }
        assert_eq!(
            fast, reference,
            "rect rasterization mismatch (rect={rect:?}, clip={clip:?}, color={color:?})"
        );
    }
}

#[test]
fn wave44_cached_glyph_blitting_matches_uncached_outline_bit_exact() {
    use super::canvas::{
        EmbeddedFaces, Outline, clear_glyph_cache, glyph_cache_stats, split_subpixel,
    };

    const W: u32 = 140;
    const H: u32 = 64;

    let mut translucent_bg = vec![0u8; (W * H * 4) as usize];
    for (idx, px) in translucent_bg.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        px[0] = ((idx * 37 + 11) % 256) as u8;
        px[1] = ((idx * 61 + 29) % 256) as u8;
        px[2] = ((idx * 83 + 7) % 256) as u8;
        px[3] = match idx % 3 {
            0 => 0,
            1 => 255,
            _ => 128,
        };
    }

    let mask_circle = [engine_features::UiResolvedMask {
        rect: [10., 6., 96., 48.],
        shape: engine_features::UiMask::Ellipse,
    }];

    struct GlyphCase<'a> {
        sample: &'a str,
        size: f32,
        bold: bool,
        italic: bool,
        aliased: bool,
        color: [f32; 4],
        clip: [f32; 4],
        use_mask: bool,
        use_bg: bool,
    }
    let options = RasterOptions::default();
    let cases = [
        GlyphCase {
            sample: "Hamburgefonts 0123",
            size: 14.0,
            bold: false,
            italic: false,
            aliased: false,
            color: [1.0, 1.0, 1.0, 1.0],
            clip: [0., 0., W as f32, H as f32],
            use_mask: false,
            use_bg: false,
        },
        GlyphCase {
            sample: "Bold Heading!!",
            size: 18.0,
            bold: true,
            italic: false,
            aliased: false,
            color: [0.95, 0.72, 0.25, 0.75],
            clip: [0., 0., W as f32, H as f32],
            use_mask: false,
            use_bg: true,
        },
        GlyphCase {
            sample: "Italic Style?",
            size: 15.0,
            bold: false,
            italic: true,
            aliased: false,
            color: [0.25, 0.85, 0.95, 0.85],
            clip: [8., 4., 110., 46.],
            use_mask: true,
            use_bg: true,
        },
        GlyphCase {
            sample: "BoldItalic 24px",
            size: 24.0,
            bold: true,
            italic: true,
            aliased: false,
            color: [0.9, 0.3, 0.6, 0.65],
            clip: [6.4, 5.3, 102.3, 44.2], // fractional clip triggers exact fallback
            use_mask: false,
            use_bg: true,
        },
        GlyphCase {
            sample: "Aliased Crisp",
            size: 12.0,
            bold: false,
            italic: false,
            aliased: true,
            color: [0.2, 1.0, 0.4, 1.0],
            clip: [0., 0., W as f32, H as f32],
            use_mask: false,
            use_bg: true,
        },
    ];

    clear_glyph_cache();
    let mut faces = EmbeddedFaces::default();
    let mut outline = Outline::new([0.; 2], 1.);

    for case in &cases {
        let GlyphCase {
            sample,
            size,
            bold,
            italic,
            aliased,
            color,
            clip,
            use_mask,
            use_bg,
        } = *case;
        let base = if use_bg {
            translucent_bg.clone()
        } else {
            vec![0u8; (W * H * 4) as usize]
        };
        let masks: &[engine_features::UiResolvedMask] = if use_mask { &mask_circle } else { &[] };

        let render_uncached = |faces: &mut EmbeddedFaces, outline: &mut Outline| -> Vec<u8> {
            let mut pixels = base.clone();
            let mut canvas = Canvas {
                masks,
                width: W,
                height: H,
                pixels: &mut pixels,
                raster: Raster {
                    scale: 1.0,
                    options: &options,
                },
                dirty_clip: None,
            };
            let face = faces.get(italic, bold).unwrap();
            let scale = size / f32::from(face.units_per_em());
            let mut x = 12.25f32;
            let y = 38.0f32;
            for ch in sample.chars() {
                let glyph = face.glyph_index(ch).unwrap();
                let (ax, _, fx) = split_subpixel(x);
                let (ay, _, fy) = split_subpixel(y);
                outline.reset([fx, fy], scale);
                face.outline_glyph(glyph, outline);
                canvas.outline_at(outline, [ax, ay], clip, color, aliased);
                x += f32::from(face.glyph_hor_advance(glyph).unwrap_or(0)) * scale;
            }
            pixels
        };

        let render_cached = |faces: &mut EmbeddedFaces, outline: &mut Outline| -> Vec<u8> {
            let mut pixels = base.clone();
            let mut canvas = Canvas {
                masks,
                width: W,
                height: H,
                pixels: &mut pixels,
                raster: Raster {
                    scale: 1.0,
                    options: &options,
                },
                dirty_clip: None,
            };
            let face = faces.get(italic, bold).unwrap();
            let font_id = u64::from(italic);
            let scale = size / f32::from(face.units_per_em());
            let mut x = 12.25f32;
            let y = 38.0f32;
            for ch in sample.chars() {
                let glyph = face.glyph_index(ch).unwrap();
                canvas
                    .draw_glyph_cached(
                        super::canvas::GlyphDrawArgs {
                            face,
                            font_id,
                            glyph,
                            raster_origin: [x, y],
                            glyph_scale: scale,
                            bold,
                            italic,
                            aliased,
                            clip,
                            color,
                            overflow_error: "overflow",
                        },
                        outline,
                    )
                    .unwrap();
                x += f32::from(face.glyph_hor_advance(glyph).unwrap_or(0)) * scale;
            }
            pixels
        };

        let reference = render_uncached(&mut faces, &mut outline);
        let miss_pass = render_cached(&mut faces, &mut outline);
        let stats_after_miss = glyph_cache_stats();
        let hit_pass = render_cached(&mut faces, &mut outline);
        let stats_after_hit = glyph_cache_stats();

        struct PixelDiffSummary {
            count: usize,
            max_channel_diff: u8,
            first: Option<(usize, [u8; 4], [u8; 4])>,
        }
        let diff_summary = |a: &[u8], b: &[u8]| -> PixelDiffSummary {
            let mut count = 0usize;
            let mut max_channel_diff = 0u8;
            let mut first = None;
            for (idx, (pa, pb)) in a
                .as_chunks::<4>()
                .0
                .iter()
                .zip(b.as_chunks::<4>().0.iter())
                .enumerate()
            {
                if pa != pb {
                    count += 1;
                    for c in 0..4 {
                        max_channel_diff = max_channel_diff.max(pa[c].abs_diff(pb[c]));
                    }
                    if first.is_none() {
                        first = Some((idx, *pa, *pb));
                    }
                }
            }
            PixelDiffSummary {
                count,
                max_channel_diff,
                first,
            }
        };
        let miss_diff = diff_summary(&miss_pass, &reference);
        assert_eq!(
            miss_diff.count, 0,
            "cached miss-pass differed from uncached outline ({sample}, bold={bold}, italic={italic}, aliased={aliased}): diff_pixels={}, max_channel_diff={}, first={:?}",
            miss_diff.count, miss_diff.max_channel_diff, miss_diff.first
        );
        let hit_diff = diff_summary(&hit_pass, &reference);
        assert_eq!(
            hit_diff.count, 0,
            "cached hit-pass differed from uncached outline ({sample}, bold={bold}, italic={italic}, aliased={aliased}): diff_pixels={}, max_channel_diff={}, first={:?}",
            hit_diff.count, hit_diff.max_channel_diff, hit_diff.first
        );
        assert_eq!(
            stats_after_hit.misses, stats_after_miss.misses,
            "second pass over identical glyphs must incur zero cache misses ({sample})"
        );
        assert!(
            stats_after_hit.hits >= stats_after_miss.hits + sample.chars().count() as u64,
            "second pass must record a cache hit for every glyph ({sample})"
        );
    }
}

#[test]
fn wave44_glyph_cache_bounded_lru_eviction_and_caps_are_deterministic() {
    use super::canvas::{CachedGlyphMask, GlyphCache, GlyphCacheKey};

    let key = |id: u16| GlyphCacheKey {
        font_id: 0,
        glyph_id: id,
        scale_bits: 1.0f32.to_bits(),
        bold: false,
        italic: false,
        aliased: false,
        sub_x: 0,
        sub_y: 0,
    };
    let mask = |bytes: usize| CachedGlyphMask {
        offset_x: 0,
        offset_y: 0,
        width: bytes as u32,
        height: 1,
        alpha_bytes: vec![128u8; bytes],
    };

    // 1) Entry-count cap with deterministic LRU eviction.
    let mut cache = GlyphCache::with_limits(3, 1024);
    for id in 0..3u16 {
        assert!(cache.insert(key(id), mask(16)));
    }
    // Touch key 0 so key 1 becomes the least-recently used entry.
    assert!(cache.get(&key(0)).is_some());
    assert!(cache.insert(key(3), mask(16)));
    let s = cache.stats();
    assert_eq!(s.entries, 3);
    assert_eq!(s.bytes, 48);
    assert_eq!(s.evictions, 1);
    assert!(
        cache.get(&key(1)).is_none(),
        "LRU victim key 1 must be evicted"
    );
    assert!(
        cache.get(&key(0)).is_some(),
        "recently touched key 0 must stay cached"
    );

    // 2) Byte cap strictly enforced without exceeding max_bytes.
    let mut byte_cache = GlyphCache::with_limits(16, 100);
    assert!(byte_cache.insert(key(10), mask(40)));
    assert!(byte_cache.insert(key(11), mask(40)));
    assert_eq!(byte_cache.stats().bytes, 80);
    assert!(byte_cache.insert(key(12), mask(40)));
    assert!(byte_cache.stats().bytes <= 100);
    assert_eq!(byte_cache.stats().entries, 2);
    assert_eq!(byte_cache.stats().evictions, 1);
    assert!(byte_cache.get(&key(10)).is_none());

    // 3) Oversized mask (> max_bytes) is rejected without disturbing existing entries.
    assert!(!byte_cache.insert(key(99), mask(120)));
    assert_eq!(byte_cache.stats().entries, 2);
    assert_eq!(byte_cache.stats().bytes, 80);
}

#[test]
fn wave49_masked_row_span_and_rect_clear_match_scalar_reference_bit_exact() {
    use super::canvas::{
        BandSlice, MaskContext, blend_pixel_unchecked, clear_region_band, fill_rect_band,
        masked_row_span,
    };

    const W: u32 = 96;
    const H: u32 = 64;

    let mut seed = vec![0u8; (W * H * 4) as usize];
    for (idx, px) in seed.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        px[0] = ((idx * 31 + 7) % 256) as u8;
        px[1] = ((idx * 59 + 19) % 256) as u8;
        px[2] = ((idx * 89 + 3) % 256) as u8;
        px[3] = match idx % 4 {
            0 => 0,
            1 => 255,
            2 => 128,
            _ => ((idx * 13) % 254 + 1) as u8,
        };
    }

    let mask_sets: Vec<(&str, Vec<UiResolvedMask>)> = vec![
        (
            "rounded_r0",
            vec![UiResolvedMask {
                rect: [8., 6., 60., 36.],
                shape: UiMask::RoundedRect { radius: 0.0 },
            }],
        ),
        (
            "rounded_r2.5",
            vec![UiResolvedMask {
                rect: [6.25, 4.5, 68.5, 42.25],
                shape: UiMask::RoundedRect { radius: 2.5 },
            }],
        ),
        (
            "rounded_r8",
            vec![UiResolvedMask {
                rect: [10., 8., 72., 44.],
                shape: UiMask::RoundedRect { radius: 8.0 },
            }],
        ),
        (
            "rounded_pill",
            vec![UiResolvedMask {
                rect: [12., 18., 60., 20.],
                shape: UiMask::RoundedRect { radius: 50.0 },
            }],
        ),
        (
            "ellipse_wide",
            vec![UiResolvedMask {
                rect: [8., 10., 76., 38.],
                shape: UiMask::Ellipse,
            }],
        ),
        (
            "ellipse_sliver",
            vec![UiResolvedMask {
                rect: [20.3, 14.7, 9.4, 31.2],
                shape: UiMask::Ellipse,
            }],
        ),
        (
            "polygon_diamond",
            vec![UiResolvedMask {
                rect: [10., 6., 70., 50.],
                shape: UiMask::Polygon {
                    points: vec![[0.5, 0.0], [1.0, 0.5], [0.5, 1.0], [0.0, 0.5]],
                },
            }],
        ),
        (
            "polygon_octagon",
            vec![UiResolvedMask {
                rect: [6., 4., 80., 54.],
                shape: UiMask::Polygon {
                    points: vec![
                        [0.3, 0.0],
                        [0.7, 0.0],
                        [1.0, 0.3],
                        [1.0, 0.7],
                        [0.7, 1.0],
                        [0.3, 1.0],
                        [0.0, 0.7],
                        [0.0, 0.3],
                    ],
                },
            }],
        ),
        (
            "stacked_rounded_ellipse_poly",
            vec![
                UiResolvedMask {
                    rect: [8., 6., 76., 48.],
                    shape: UiMask::RoundedRect { radius: 14.0 },
                },
                UiResolvedMask {
                    rect: [14., 8., 64., 44.],
                    shape: UiMask::Ellipse,
                },
                UiResolvedMask {
                    rect: [10., 4., 72., 52.],
                    shape: UiMask::Polygon {
                        points: vec![[0.5, 0.0], [1.0, 0.85], [0.0, 0.85]],
                    },
                },
            ],
        ),
    ];

    for (label, masks) in &mask_sets {
        for &scale in &[0.75f32, 1.0, 1.5, 2.0] {
            // 1) Exhaustive scanline interval parity against per-pixel `ui_masks_contain`.
            for py in 0..H {
                let expected: Vec<u32> = (0..W)
                    .filter(|&px| {
                        ui_masks_contain(
                            masks,
                            [(px as f32 + 0.5) / scale, (py as f32 + 0.5) / scale],
                        )
                    })
                    .collect();
                let got: Vec<u32> = masked_row_span(masks, py, 0, W, scale)
                    .map(|(l, r)| (l..r).collect())
                    .unwrap_or_default();
                assert_eq!(
                    got, expected,
                    "masked_row_span mismatch ({label}, scale={scale}, py={py})"
                );
            }

            // 2) Masked fill_rect_band (opaque + translucent + fractional clip) and border strips.
            let rects = [
                (
                    [4.25f32, 3.5, 84.5, 55.25],
                    [6.5, 5.0, 80.0, 52.0],
                    [0.85, 0.35, 0.2, 1.0],
                ),
                (
                    [2.0, 2.0, 90.0, 58.0],
                    [0.0, 0.0, W as f32, H as f32],
                    [0.2, 0.65, 0.9, 0.55],
                ),
                (
                    [8.0, 6.0, 76.0, 3.0],
                    [0.0, 0.0, W as f32, H as f32],
                    [0.95, 0.85, 0.15, 0.72],
                ),
            ];
            for &(rect, clip, color) in &rects {
                let x0 = rect[0].max(clip[0]);
                let x1 = (rect[0] + rect[2]).min(clip[0] + clip[2]);
                let y0 = rect[1].max(clip[1]);
                let y1 = (rect[1] + rect[3]).min(clip[1] + clip[3]);
                let mut fast = seed.clone();
                let mut reference = seed.clone();
                fill_rect_band(
                    BandSlice {
                        band: &mut fast,
                        row_stride: W as usize * 4,
                        start_y: 0,
                        left: 0,
                        right: W,
                    },
                    [x0, x1, y0, y1],
                    color,
                    MaskContext { masks, scale },
                );
                for py in 0..H {
                    let vertical = ((py as f32 + 1.).min(y1) - (py as f32).max(y0)).clamp(0., 1.);
                    if vertical <= 0. {
                        continue;
                    }
                    for px in 0..W {
                        if !ui_masks_contain(
                            masks,
                            [(px as f32 + 0.5) / scale, (py as f32 + 0.5) / scale],
                        ) {
                            continue;
                        }
                        let horizontal =
                            ((px as f32 + 1.).min(x1) - (px as f32).max(x0)).clamp(0., 1.);
                        let alpha = color[3] * horizontal * vertical;
                        if alpha > 0. {
                            let off = ((py * W + px) * 4) as usize;
                            blend_pixel_unchecked(&mut reference[off..off + 4], color, alpha);
                        }
                    }
                }
                assert_eq!(
                    fast, reference,
                    "masked fill_rect_band mismatch ({label}, scale={scale}, color={color:?})"
                );
            }

            // 3) Masked clear_region_band parity.
            let rect = [6.25f32, 4.5, 82.0, 52.5];
            let clip = [10.5f32, 8.0, 74.0, 46.0];
            let mut fast = seed.clone();
            let mut reference = seed.clone();
            clear_region_band(
                BandSlice {
                    band: &mut fast,
                    row_stride: W as usize * 4,
                    start_y: 0,
                    left: 0,
                    right: W,
                },
                rect,
                clip,
                MaskContext { masks, scale },
            );
            for py in 0..H {
                for px in 0..W {
                    let pt = [px as f32 + 0.5, py as f32 + 0.5];
                    if contains(rect, pt)
                        && contains(clip, pt)
                        && ui_masks_contain(masks, [pt[0] / scale, pt[1] / scale])
                    {
                        let off = ((py * W + px) * 4) as usize;
                        reference[off..off + 4].fill(0);
                    }
                }
            }
            assert_eq!(
                fast, reference,
                "masked clear_region_band mismatch ({label}, scale={scale})"
            );
        }
    }
}

#[test]
fn wave49_masked_and_nine_slice_blit_quad_and_glyph_match_scalar_reference_bit_exact() {
    use super::canvas::{
        BandSlice, CachedGlyphMask, MaskContext, QuadBlitSpec, blend_pixel_unchecked,
        blit_quad_band,
    };

    const W: u32 = 80;
    const H: u32 = 48;
    let mut seed = vec![0u8; (W * H * 4) as usize];
    for (idx, px) in seed.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        px[0] = ((idx * 41 + 5) % 256) as u8;
        px[1] = ((idx * 67 + 13) % 256) as u8;
        px[2] = ((idx * 97 + 23) % 256) as u8;
        px[3] = match idx % 4 {
            0 => 0,
            1 => 255,
            2 => 100,
            _ => 210,
        };
    }

    // 4x4 nine-slice atlas with opaque, translucent, and transparent texels.
    let mut atlas_rgba = Vec::with_capacity(4 * 4 * 4);
    for i in 0..16u32 {
        atlas_rgba.extend_from_slice(&[
            ((i * 17 + 10) % 256) as u8,
            ((240 - i * 11) % 256) as u8,
            ((i * 29 + 50) % 256) as u8,
            match i % 4 {
                0 => 255,
                1 => 180,
                2 => 0,
                _ => 96,
            },
        ]);
    }
    let image = NativeUiImage {
        width: 4,
        height: 4,
        rgba: atlas_rgba,
    };

    let rounded_mask = [UiResolvedMask {
        rect: [8., 6., 64., 36.],
        shape: UiMask::RoundedRect { radius: 10.0 },
    }];

    // Exercise 1-texel nine-slice stretch (constant-sx span path) and multi-texel quads,
    // both unmasked and masked, unit-tint, custom-tint, and solid silhouette modes.
    let cases = [
        (
            [1.0f32, 0.0, 1.0, 4.0],
            [1.0f32, 1.0, 1.0, 1.0],
            false,
            false,
        ),
        ([0.0, 0.0, 1.0, 4.0], [1.0, 1.0, 1.0, 1.0], false, true),
        ([1.0, 1.0, 1.0, 2.0], [0.8, 0.4, 0.9, 0.65], false, true),
        ([1.0, 0.0, 1.0, 4.0], [0.2, 0.9, 0.5, 0.8], true, true),
        ([0.0, 0.0, 4.0, 4.0], [1.0, 1.0, 1.0, 1.0], false, true),
        ([0.0, 0.0, 4.0, 4.0], [0.9, 0.6, 0.3, 0.7], false, false),
    ];
    let rect = [6.25f32, 4.5, 66.5, 38.25];
    let clip = [8.5f32, 6.0, 62.0, 35.0];
    let x0 = rect[0].max(clip[0]);
    let x1 = (rect[0] + rect[2]).min(clip[0] + clip[2]);
    let y0 = rect[1].max(clip[1]);
    let y1 = (rect[1] + rect[3]).min(clip[1] + clip[3]);
    for &(source, tint, solid, use_mask) in &cases {
        let masks: &[UiResolvedMask] = if use_mask { &rounded_mask } else { &[] };
        let mut fast = seed.clone();
        let mut reference = seed.clone();
        blit_quad_band(
            BandSlice {
                band: &mut fast,
                row_stride: W as usize * 4,
                start_y: 0,
                left: 0,
                right: W,
            },
            [x0, x1, y0, y1],
            QuadBlitSpec {
                image: &image,
                source,
                rect,
                tint,
                linear: false,
                solid,
            },
            MaskContext { masks, scale: 1.0 },
        );
        let inv_w = 1. / rect[2];
        let inv_h = 1. / rect[3];
        let inv_255 = 1. / 255.;
        let tint_inv255 = [
            tint[0] * inv_255,
            tint[1] * inv_255,
            tint[2] * inv_255,
            tint[3] * inv_255,
        ];
        for py in 0..H {
            let vertical = ((py as f32 + 1.).min(y1) - (py as f32).max(y0)).clamp(0., 1.);
            if vertical <= 0. {
                continue;
            }
            let v = ((py as f32 + 0.5 - rect[1]) * inv_h).clamp(0., 0.999999);
            let sy = ((source[1] + v * source[3]).floor() as u32).min(image.height - 1);
            for px in 0..W {
                if !masks.is_empty() && !ui_masks_contain(masks, [px as f32 + 0.5, py as f32 + 0.5])
                {
                    continue;
                }
                let u = ((px as f32 + 0.5 - rect[0]) * inv_w).clamp(0., 0.999999);
                let sx = ((source[0] + u * source[2]).floor() as u32).min(image.width - 1);
                let src_off = ((sy * image.width + sx) * 4) as usize;
                let src_a = image.rgba[src_off + 3];
                if src_a == 0 {
                    continue;
                }
                let alpha_f = src_a as f32 * tint_inv255[3];
                let color = if solid {
                    [tint[0], tint[1], tint[2], alpha_f]
                } else {
                    [
                        image.rgba[src_off] as f32 * tint_inv255[0],
                        image.rgba[src_off + 1] as f32 * tint_inv255[1],
                        image.rgba[src_off + 2] as f32 * tint_inv255[2],
                        alpha_f,
                    ]
                };
                let horizontal = ((px as f32 + 1.).min(x1) - (px as f32).max(x0)).clamp(0., 1.);
                let alpha = color[3] * horizontal * vertical;
                if alpha > 0. {
                    let off = ((py * W + px) * 4) as usize;
                    blend_pixel_unchecked(&mut reference[off..off + 4], color, alpha);
                }
            }
        }
        assert_eq!(
            fast, reference,
            "blit_quad_band mismatch (source={source:?}, tint={tint:?}, solid={solid}, masked={use_mask})"
        );
    }

    // Exercise blit_glyph_mask precomputed fast path (opaque + translucent, masked + unmasked).
    let glyph = CachedGlyphMask {
        offset_x: 12,
        offset_y: 8,
        width: 32,
        height: 24,
        alpha_bytes: (0..32 * 24)
            .map(|i| match i % 5 {
                0 => 0,
                1 => 255,
                2 => 64,
                3 => 173,
                _ => 250,
            })
            .collect(),
    };
    let options = RasterOptions::default();
    for &(color, use_mask) in &[
        ([1.0f32, 0.9, 0.2, 1.0], false),
        ([0.3, 0.8, 0.95, 0.65], false),
        ([0.95, 0.35, 0.55, 1.0], true),
        ([0.4, 0.95, 0.6, 0.5], true),
    ] {
        let masks: &[UiResolvedMask] = if use_mask { &rounded_mask } else { &[] };
        let mut fast = seed.clone();
        let mut reference = seed.clone();
        {
            let mut canvas = Canvas {
                masks,
                width: W,
                height: H,
                pixels: &mut fast,
                raster: Raster {
                    scale: 1.0,
                    options: &options,
                },
                dirty_clip: None,
            };
            canvas.blit_glyph_mask(&glyph, [0, 0], [0., 0., W as f32, H as f32], color);
        }
        for my in 0..glyph.height {
            let py = (glyph.offset_y + my as i32) as u32;
            for mx in 0..glyph.width {
                let px = (glyph.offset_x + mx as i32) as u32;
                let cov_byte = glyph.alpha_bytes[(my * glyph.width + mx) as usize];
                if cov_byte == 0 {
                    continue;
                }
                if !masks.is_empty() && !ui_masks_contain(masks, [px as f32 + 0.5, py as f32 + 0.5])
                {
                    continue;
                }
                let alpha = if cov_byte == 255 {
                    color[3]
                } else {
                    color[3] * (f32::from(cov_byte) * (1. / 255.))
                };
                let off = ((py * W + px) * 4) as usize;
                blend_pixel_unchecked(&mut reference[off..off + 4], color, alpha);
            }
        }
        assert_eq!(
            fast, reference,
            "blit_glyph_mask mismatch (color={color:?}, masked={use_mask})"
        );
    }
}

#[test]
fn wave49_grid_expansion_matches_scalar_reference_across_divisors_and_clipping() {
    let src_w = 11u32;
    let src_h = 7u32;
    let src_rgba: Vec<u8> = (0..(src_w * src_h))
        .flat_map(|i| {
            [
                ((i * 23 + 5) % 256) as u8,
                ((i * 47 + 17) % 256) as u8,
                ((i * 71 + 31) % 256) as u8,
                255,
            ]
        })
        .collect();
    for &(divisor, origin, surface) in &[
        (1u32, [0u32, 0u32], [11u32, 7u32]),
        (1, [3, 2], [12, 8]),
        (2, [1, 1], [20, 14]),
        (3, [2, 1], [36, 24]),
        (4, [5, 3], [40, 26]),
    ] {
        let frame = NativeUiFrame {
            bitmap_text: false,
            width: src_w,
            height: src_h,
            rgba: src_rgba.clone(),
            raster_scale: 1.,
            paint_key: [0; 32],
            bleed: None,
            layout: UiLayoutReport {
                grid: Some(engine_features::UiGridReport {
                    divisor,
                    viewport: [src_w as f32, src_h as f32],
                    origin,
                    points_per_unit: 1.,
                }),
                viewport: [src_w as f32, src_h as f32],
                elements: BTreeMap::new(),
                focus_order: vec![],
                diagnostics: vec![],
                routing: Default::default(),
                popups: BTreeMap::new(),
                popup_hover_surfaces: BTreeMap::new(),
            },
        };
        let fast = frame.surface_rgba(surface).unwrap();
        let mut reference = vec![0u8; surface[0] as usize * surface[1] as usize * 4];
        for y in 0..src_h {
            for x in 0..src_w {
                let source = ((y * src_w + x) * 4) as usize;
                for dy in 0..divisor {
                    for dx in 0..divisor {
                        let px = origin[0] + x * divisor + dx;
                        let py = origin[1] + y * divisor + dy;
                        if px < surface[0] && py < surface[1] {
                            let target = ((py * surface[0] + px) * 4) as usize;
                            reference[target..target + 4]
                                .copy_from_slice(&src_rgba[source..source + 4]);
                        }
                    }
                }
            }
        }
        assert_eq!(
            fast, reference,
            "grid expansion mismatch (divisor={divisor}, origin={origin:?}, surface={surface:?})"
        );
    }
}

#[test]
fn dirty_rect_incremental_rasterization_matches_full_repaint_bit_exact() {
    const BG_PANEL: &str = "d7000000-0000-4000-8000-000000000010";
    const SCORE: &str = "d7000000-0000-4000-8000-000000000011";
    const HEALTH: &str = "d7000000-0000-4000-8000-000000000012";
    const AMMO: &str = "d7000000-0000-4000-8000-000000000013";
    const OVERLAP: &str = "d7000000-0000-4000-8000-000000000014";

    let base_engine = engine(json!({
        BG_PANEL: {"label":"Sidebar","parent":null,"components":{
            UI:{"text":"","rect":[8,8,200,120],"background":[0.08,0.12,0.2,0.85]},
            UI_IMAGE:{"texture":TEXTURE,"size":[4,4],"source":[0,0,4,4],"insets":[1,1,1,1]}}},
        OVERLAP: {"label":"TranslucentOverlay","parent":null,"components":{
            UI:{"text":"","rect":[16,12,180,90],"background":[0.2,0.5,0.8,0.35]}}},
        SCORE: {"label":"Score","parent":null,"components":{
            UI:{"text":"SCORE 0000","rect":[20,16,140,24],"color":[1,0.95,0.6,1],"background":[0,0,0,0]},
            UI_TEXT:{}}},
        HEALTH: {"label":"Health","parent":null,"components":{
            UI:{"text":"","rect":[20,52,160,18],"background":[0.15,0.15,0.15,0.9]},
            UI_PROGRESS:{"value":0.85,"color":[0.2,0.9,0.35,1.0]}}},
        AMMO: {"label":"Ammo","parent":null,"components":{
            UI:{"text":"AMMO 30/90","rect":[440,300,140,24],"color":[0.9,0.95,1,1],"background":[0.1,0.1,0.15,0.8]},
            UI_TEXT:{}}}
    }));

    for &(scale, snap) in &[(1.0f32, false), (2.0, false), (2.0, true)] {
        let opts = RasterOptions {
            snap,
            ..Default::default()
        };
        let mut inc_ui = NativeUi::new();
        let imgs = images();
        let proj = BTreeMap::new();

        // 1) Initial full paint
        let f0 = inc_ui
            .render_scaled(base_engine.world(), [640, 360], scale, &opts, &imgs, &proj)
            .unwrap()
            .clone();
        assert!(inc_ui.last_dirty_rects().is_none(), "initial paint is full");

        // 2) Unchanged frame -> zero dirty rects, identical paint_key
        let f0_again = inc_ui
            .render_scaled(base_engine.world(), [640, 360], scale, &opts, &imgs, &proj)
            .unwrap()
            .clone();
        assert_eq!(f0_again.paint_key, f0.paint_key);
        assert_eq!(inc_ui.last_dirty_rects(), Some(&[][..]));
        assert_eq!(
            inc_ui.last_dirty_rects_from(Some(f0.paint_key)),
            Some(&[][..])
        );

        // 3) Update score text over translucent panel -> tight single dirty rect, bit-exact RGBA!
        let e1 = base_engine
            .edited_candidate(|world| {
                world.get_mut::<UiElement>(SCORE).unwrap().text = "SCORE 1337".into();
                Ok(())
            })
            .unwrap();
        let f1 = inc_ui
            .render_scaled(e1.world(), [640, 360], scale, &opts, &imgs, &proj)
            .unwrap()
            .clone();
        let dirty1 = inc_ui
            .last_dirty_rects_from(Some(f0.paint_key))
            .expect("incremental dirty rect from f0 -> f1");
        assert_eq!(dirty1.len(), 1, "expected 1 dirty rect, got {dirty1:?}");
        let dirty1_area = u64::from(dirty1[0][2]) * u64::from(dirty1[0][3]);
        let total_area = u64::from(f1.width) * u64::from(f1.height);
        assert!(
            dirty1_area * 10 < total_area,
            "score dirty rect should be <10% of screen: {dirty1:?} vs {}x{}",
            f1.width,
            f1.height
        );
        let full1 = NativeUi::new()
            .render_scaled(e1.world(), [640, 360], scale, &opts, &imgs, &proj)
            .unwrap()
            .clone();
        assert_eq!(
            f1.rgba, full1.rgba,
            "incremental score repaint diverged from full repaint (scale={scale}, snap={snap})"
        );

        // 4) Dual opposite-corner update (health progress + bottom-right ammo text) -> 2 disjoint rects!
        let e2 = e1
            .edited_candidate(|world| {
                world.get_mut::<UiProgress>(HEALTH).unwrap().value = 0.42;
                world.get_mut::<UiElement>(AMMO).unwrap().text = "AMMO 29/90".into();
                Ok(())
            })
            .unwrap();
        let f2 = inc_ui
            .render_scaled(e2.world(), [640, 360], scale, &opts, &imgs, &proj)
            .unwrap()
            .clone();
        let dirty2 = inc_ui
            .last_dirty_rects_from(Some(f1.paint_key))
            .expect("incremental dirty rects from f1 -> f2");
        assert_eq!(
            dirty2.len(),
            2,
            "expected 2 disjoint dirty rects for opposite-corner HUD changes, got {dirty2:?}"
        );
        let full2 = NativeUi::new()
            .render_scaled(e2.world(), [640, 360], scale, &opts, &imgs, &proj)
            .unwrap()
            .clone();
        assert_eq!(
            f2.rgba, full2.rgba,
            "incremental dual-HUD repaint diverged from full repaint (scale={scale}, snap={snap})"
        );

        // 5) Hide ammo element -> restores clean background bit-exact!
        let e3 = e2
            .edited_candidate(|world| {
                world.get_mut::<UiElement>(AMMO).unwrap().visible = false;
                Ok(())
            })
            .unwrap();
        let f3 = inc_ui
            .render_scaled(e3.world(), [640, 360], scale, &opts, &imgs, &proj)
            .unwrap()
            .clone();
        let full3 = NativeUi::new()
            .render_scaled(e3.world(), [640, 360], scale, &opts, &imgs, &proj)
            .unwrap()
            .clone();
        assert_eq!(
            f3.rgba, full3.rgba,
            "incremental hide repaint diverged from full repaint (scale={scale}, snap={snap})"
        );
    }
}

#[test]
fn bench_dirty_ui_canvas_rasterization_before_vs_after_1440p() {
    use std::time::Instant;

    const SCORE: &str = "d7000000-0000-4000-8000-000000000020";
    let mut entities = serde_json::Map::new();
    // 12 static HUD panels across a 2560x1440 screen + 1 dynamic score counter.
    for i in 0..12u32 {
        let id = format!("d7000000-0000-4000-8000-0000000001{:02}", i);
        let x = 20 + (i % 4) * 620;
        let y = 120 + (i / 4) * 420;
        entities.insert(
            id,
            json!({
                "label": format!("Panel{i}"),
                "parent": null,
                "components": {
                    UI: {
                        "text": format!("HUD MODULE {i} STATUS: ONLINE"),
                        "rect": [x, y, 540, 260],
                        "color": [0.9, 0.95, 1.0, 1.0],
                        "background": [0.08, 0.11, 0.16, 0.85]
                    },
                    UI_TEXT: {}
                }
            }),
        );
    }
    entities.insert(
        SCORE.into(),
        json!({
            "label": "Score",
            "parent": null,
            "components": {
                UI: {
                    "text": "SCORE 00000",
                    "rect": [16, 16, 120, 24],
                    "color": [1.0, 0.92, 0.3, 1.0],
                    "background": [0.05, 0.08, 0.12, 0.9]
                },
                UI_TEXT: {}
            }
        }),
    );
    let e_a = engine(Value::Object(entities));
    let e_b = e_a
        .edited_candidate(|world| {
            world.get_mut::<UiElement>(SCORE).unwrap().text = "SCORE 00001".into();
            Ok(())
        })
        .unwrap();

    let imgs = NativeUiImages::new();
    let proj = BTreeMap::new();
    let iters = 6u32;

    // Before: full-frame clear + repaint of all 13 nodes every score update (fresh NativeUi per change).
    let t_full = Instant::now();
    let mut full_last_rgba = Vec::new();
    for i in 0..iters {
        let eng = if i % 2 == 0 { &e_a } else { &e_b };
        let mut fresh = NativeUi::new();
        let frame = fresh
            .render_with_projected_images(eng.world(), 2560, 1440, &imgs, &proj)
            .unwrap();
        if i + 1 == iters {
            full_last_rgba = frame.rgba.clone();
        }
    }
    let full_ms = t_full.elapsed().as_secs_f64() * 1000.0 / f64::from(iters);

    // After: incremental dirty-rect clear + clipped repaint on persistent NativeUi.
    let mut dirty_ui = NativeUi::new();
    dirty_ui
        .render_with_projected_images(e_b.world(), 2560, 1440, &imgs, &proj)
        .unwrap();
    let t_dirty = Instant::now();
    let mut dirty_pixels_total = 0u64;
    for i in 0..iters {
        let eng = if i % 2 == 0 { &e_a } else { &e_b };
        let prev_key = dirty_ui.frame.paint_key;
        dirty_ui
            .render_with_projected_images(eng.world(), 2560, 1440, &imgs, &proj)
            .unwrap();
        let rects = dirty_ui
            .last_dirty_rects_from(Some(prev_key))
            .expect("incremental dirty rect");
        dirty_pixels_total += rects
            .iter()
            .map(|r| u64::from(r[2]) * u64::from(r[3]))
            .sum::<u64>();
    }
    let dirty_ms = t_dirty.elapsed().as_secs_f64() * 1000.0 / f64::from(iters);

    assert_eq!(dirty_ui.frame.rgba, full_last_rgba);
    let dirty_bytes_per_frame = (dirty_pixels_total * 4) / u64::from(iters);
    let full_bytes_per_frame = 2560u64 * 1440 * 4;
    assert!(
        dirty_bytes_per_frame < 64 * 1024,
        "1440p score dirty raster bytes should be < 64 KB, got {dirty_bytes_per_frame}"
    );
    eprintln!(
        "[native_ui raster bench 1440p] before full: {full_bytes_per_frame} B/frame ({full_ms:.3} ms) | after dirty: {dirty_bytes_per_frame} B/frame ({dirty_ms:.3} ms)"
    );
}

const BACKDROP: &str = "d7000000-0000-4000-8000-000000000004";
const OVER: &str = "d7000000-0000-4000-8000-000000000005";

/// A 100% x 100% element of the given colour.
fn backdrop(background: [f32; 4], z_index: i32) -> Value {
    let full = json!({"kind":"percent","value":100});
    json!({"label":"Backdrop","parent":null,"components":{
        UI:{"kind":"button","text":"","background":background,"z_index":z_index},
        UI_LAYOUT:{"width":full,"height":full}}})
}

fn bleeding() -> RasterOptions {
    RasterOptions {
        bleed: true,
        ..Default::default()
    }
}

#[test]
fn a_full_viewport_backdrop_fills_the_raster_and_reports_its_colour() {
    let one = engine(json!({BACKDROP: backdrop([0., 0., 0., 0.55], 0)}));
    // 160x120 points at 1.31: 209.6x157.2, so the last column and row are partial.
    let frame = scaled(&mut NativeUi::new(), &one, 1.31, &bleeding());
    assert_eq!([frame.width, frame.height], [210, 158]);
    let color = frame.bleed.expect("a bleeding backdrop");
    assert!(frame.rgba.as_chunks::<4>().0.iter().all(|p| *p == color));

    let plain = scaled(&mut NativeUi::new(), &one, 1.31, &RasterOptions::default());
    assert_eq!(plain.bleed, None);
    assert!(plain.rgba[209 * 4 + 3] < color[3]);

    let two = engine(json!({
        BACKDROP: backdrop([0.8, 0.2, 0.1, 0.4], 2),
        OVER: backdrop([0.1, 0.3, 0.9, 0.5], 1)}));
    let frame = scaled(&mut NativeUi::new(), &two, 1.31, &bleeding());
    assert_eq!(frame.bleed.unwrap(), frame.rgba[..4]);
}

#[test]
fn only_an_uncut_solid_backdrop_bleeds() {
    let solid = backdrop([0., 0., 0., 0.55], 0);
    let with = |component: &str, field: &str, value: Value| {
        let mut entity = solid.clone();
        entity["components"][component][field] = value;
        json!({BACKDROP: entity})
    };
    // A child as large as the viewport, cut by a smaller parent only while that parent clips.
    let clipped = |overflow: &str| {
        let px = |value: u32| json!({"kind":"px","value":value});
        let mut parent = backdrop([0.; 4], 0);
        parent["components"][UI_LAYOUT] =
            json!({"width":px(100),"height":px(100),"overflow":overflow});
        let mut child = solid.clone();
        child["components"][UI_LAYOUT] = json!({"parent":PANEL,"width":px(160),"height":px(120)});
        json!({PANEL: parent, BACKDROP: child})
    };
    let uncut = scaled(
        &mut NativeUi::new(),
        &engine(clipped("visible")),
        1.31,
        &bleeding(),
    );
    assert!(uncut.bleed.is_some());
    let mut image = solid.clone();
    image["components"][UI_IMAGE] =
        json!({"texture":TEXTURE,"size":[4,4],"source":[0,0,4,4],"insets":[1,1,1,1]});
    let mut bordered = solid.clone();
    bordered["components"][UI_STYLE] =
        json!({"overrides":{"normal":{"border_width":2,"border_color":[1,1,1,1]}}});
    let narrow = json!({"kind":"px","value":159});
    for (case, entities) in [
        ("hidden", with(UI, "visible", json!(false))),
        ("alpha 0", with(UI, "background", json!([0, 0, 0, 0]))),
        ("narrower", with(UI_LAYOUT, "width", narrow)),
        ("clipped", clipped("clip")),
        ("image", json!({BACKDROP: image})),
        ("border", json!({BACKDROP: bordered})),
    ] {
        let frame = scaled(&mut NativeUi::new(), &engine(entities), 1.31, &bleeding());
        assert_eq!(frame.bleed, None, "{case}");
    }

    let ordinary = ui_fixture();
    let on = scaled(&mut NativeUi::new(), &ordinary, 1.31, &bleeding());
    let off = scaled(
        &mut NativeUi::new(),
        &ordinary,
        1.31,
        &RasterOptions::default(),
    );
    assert_eq!((on.rgba, on.bleed), (off.rgba, None));
}
