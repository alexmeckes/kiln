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
    use super::canvas::{blend_pixel_unchecked, clear_region_band, fill_rect_band};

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
            canvas.pixels,
            W as usize * 4,
            0,
            10,
            10,
            10.,
            20.,
            0.,
            10.,
            [1., 1., 1., 1.],
            &[],
            1.0,
        );
        fill_rect_band(
            canvas.pixels,
            W as usize * 4,
            0,
            0,
            W,
            0.,
            10.,
            H as f32 + 2.,
            H as f32 + 8.,
            [1., 1., 1., 1.],
            &[],
            1.0,
        );
        clear_region_band(
            canvas.pixels,
            W as usize * 4,
            0,
            0,
            W,
            [2., 2., 0., 4.],
            full_clip,
            &[],
            1.0,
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
                        face,
                        font_id,
                        glyph,
                        [x, y],
                        scale,
                        bold,
                        italic,
                        aliased,
                        clip,
                        color,
                        outline,
                        "overflow",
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
