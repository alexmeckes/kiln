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
