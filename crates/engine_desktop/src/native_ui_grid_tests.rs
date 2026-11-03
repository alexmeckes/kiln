//! Host wiring of `engine.ui_grid@1`: the pixel receipt, the oversized fallback,
//! IME points and the device facts kept between paints.
use super::*;
use engine_core::EngineBuilder;
use engine_features::*;
use serde_json::{Value, json};
use std::collections::BTreeSet;

const GRID: &str = "d6000000-0000-4000-8000-000000000001";
const FONT: &str = "d6000000-0000-4000-8000-000000000002";
const LABEL: &str = "d6000000-0000-4000-8000-000000000003";
const BUTTON: &str = "d6000000-0000-4000-8000-000000000004";
const ENTRY: &str = "d6000000-0000-4000-8000-000000000005";
const ATLAS: &str = "acc334cff17808fd40f11032eeb504c588acb22340101e2ebb46f655ae307c8e";
/// The 'A' of `scripts/fixtures/ui-stylized-atlas.png` (its glyph cell [0, 0, 3, 5]).
const A: [&str; 5] = [".#.", "#.#", "###", "#.#", "#.#"];

fn atlas() -> NativeUiImages {
    let mut rgba = vec![0u8; 16 * 8 * 4];
    for (y, row) in A.iter().enumerate() {
        for (x, cell) in row.bytes().enumerate() {
            if cell == b'#' {
                let at = (y * 16 + x) * 4;
                rgba[at..at + 4].copy_from_slice(&[255; 4]);
            }
        }
    }
    NativeUiImages::from([(
        ATLAS.to_string(),
        std::sync::Arc::new(NativeUiImage {
            width: 16,
            height: 8,
            rgba,
        }),
    )])
}

fn font() -> Value {
    json!({"name":"Grid fixture","texture":ATLAS,"size":[16,8],"line_height":6,"baseline":5,
        "glyphs":[{"char":" ","source":[0,0,0,0],"offset":[0,0],"advance":2},
            {"char":"A","source":[0,0,3,5],"offset":[0,-5],"advance":4}],
        "kerning":[],"fallback":" ","license":"Fixture authored for engine tests"})
}

fn grid_scene(extra: Value) -> engine_core::Engine {
    let mut entities = json!({
        GRID:{"label":"Grid","parent":null,"components":{UI_GRID:{"unit":"world"}}},
        FONT:{"label":"Font","parent":null,"components":{UI_BITMAP_FONT:font()}},
        LABEL:{"label":"Label","parent":null,"components":{
            UI:{"kind":"text","text":"A","rect":[4,4,40,12]},
            UI_TEXT:{"bitmap":{"font":FONT,"scale":2},"line_height":1.0}
        }},
        BUTTON:{"label":"Button","parent":null,"components":{
            UI:{"kind":"button","text":"","rect":[4,40,24,12],"background":[0.9,0.1,0.1,1.0],"action":"confirm"}
        }},
        ENTRY:{"label":"Entry","parent":null,"components":{
            UI:{"text":"","rect":[8,60,100,24]},
            UI_WIDGET:{"control":{"kind":"text_entry","initial":"","max_bytes":64}},UI_TEXT:{}
        }}
    });
    for (id, entity) in extra.as_object().into_iter().flatten() {
        entities[id] = entity.clone();
    }
    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin).unwrap();
    builder
        .register_action("confirm", "Confirm", 0., 1.)
        .unwrap();
    builder
        .build(
            serde_json::from_value(
                json!({"schema_version":1,"id":"d6000000-0000-4000-8000-000000000000",
                "label":"Native grid host","entities":entities}),
            )
            .unwrap(),
            1,
        )
        .unwrap()
}

fn device(surface: [u32; 2], scale: f32, fit: Option<PixelFit>) -> UiLayoutDevice {
    PixelFit::device(fit, surface, scale)
}

#[test]
fn a_pixel_receipt_yields_k_and_align_and_any_other_yields_none() {
    let active = json!({"pixel": {"active": true, "k": 3, "origin": [650, -1]}});
    let fit = PixelFit::from_capabilities(&active);
    assert_eq!(
        fit,
        Some(PixelFit {
            k: 3,
            origin: [650, -1]
        })
    );
    let facts = device([1950, 1080], 1., fit);
    assert_eq!((facts.pixel_k, facts.align), (Some(3), [650, -1]));
    // The world-pixel grid starts at the receipt's origin, which is rarely a multiple
    // of k: 650 mod 3 = 2 and -1 mod 3 = 2.
    let report = UiGrid {
        unit: UiGridUnit::World,
        divisor: 1,
        fallback_points: 1.5,
    }
    .resolve([1.; 2], Some(&facts))
    .unwrap();
    assert_eq!((report.divisor, report.origin), (3, [2, 2]));
    // Pixel mode off, or no frame drawn yet: no k, no alignment.
    for none in [
        json!({"pixel": {"active": false, "k": null, "origin": null}}),
        json!({"backend": "metal"}),
        json!({"pixel": {"active": true, "k": null, "origin": null}}),
    ] {
        assert_eq!(PixelFit::from_capabilities(&none), None);
    }
    let facts = device([1950, 1080], 2., None);
    assert_eq!((facts.pixel_k, facts.align), (None, [0, 0]));
}

#[test]
fn a_surface_above_the_expansion_budget_degrades_to_the_unexpanded_raster() {
    let engine = grid_scene(json!({}));
    let images = atlas();
    for (surface, scale, k) in [([5120, 2880], 2., 4), ([3840, 2200], 2., 3)] {
        let mut ui = NativeUi::new();
        ui.set_device(Some(device(
            surface,
            scale,
            Some(PixelFit { k, origin: [0, 0] }),
        )));
        let logical = [surface[0] / 2, surface[1] / 2];
        let frame = ui
            .render_with_images(engine.world(), logical[0], logical[1], &images)
            .unwrap();
        let grid = frame.layout.grid.clone().unwrap();
        assert_eq!(grid.divisor, k);
        assert_eq!([frame.width, frame.height], grid.viewport.map(|v| v as u32));
        let overlay = frame.surface_overlay(surface);
        assert!(overlay.oversized, "{surface:?}");
        assert_eq!(overlay.size, [frame.width, frame.height]);
        assert_eq!(overlay.rgba.len(), frame.rgba.len());
        assert!(frame.surface_rgba(surface).is_err());
        assert_eq!(ui.stats()["grid_frame_oversized"], true);
        assert!(ui.oversized_warned);
    }
    // d = 1 leaves the unexpanded raster as large as the surface: the window still
    // gets a raster within the overlay limits.
    let engine = grid_scene(json!({GRID: {"label":"Grid","parent":null,
        "components":{UI_GRID:{"unit":"divisor"}}}}));
    let surface = [5120, 2880];
    let mut ui = NativeUi::new();
    ui.set_device(Some(device(
        surface,
        2.,
        Some(PixelFit {
            k: 4,
            origin: [0, 0],
        }),
    )));
    let frame = ui
        .render_with_images(engine.world(), surface[0] / 2, surface[1] / 2, &images)
        .unwrap();
    assert_eq!(frame.layout.grid.as_ref().unwrap().divisor, 1);
    assert_eq!([frame.width, frame.height], surface);
    let overlay = frame.surface_overlay(surface);
    assert!(overlay.oversized);
    assert!(overlay.size.iter().all(|side| (1..=4096).contains(side)));
    assert!(overlay.size[0] as usize * overlay.size[1] as usize <= 8 * 1024 * 1024);
    assert_eq!(
        overlay.rgba.len(),
        overlay.size[0] as usize * overlay.size[1] as usize * 4
    );
    assert_eq!(ui.stats()["grid_frame_oversized"], true);
    assert!(ui.oversized_warned);
    // Within the budget the raster is expanded and the flag is clear.
    let engine = grid_scene(json!({}));
    let mut ui = NativeUi::new();
    ui.set_device(Some(device(
        [960, 540],
        2.,
        Some(PixelFit {
            k: 2,
            origin: [0, 0],
        }),
    )));
    let frame = ui
        .render_with_images(engine.world(), 480, 270, &images)
        .unwrap();
    let overlay = frame.surface_overlay([960, 540]);
    assert!(!overlay.oversized && overlay.size == [960, 540]);
    assert_eq!(ui.stats()["grid_frame_oversized"], false);
}

#[test]
fn the_ime_position_is_in_points_in_a_grid_scene() {
    let engine = grid_scene(json!({}));
    let images = atlas();
    let mut ui = NativeUi::new();
    // d = 3 at scale 2 with a 2 pixel origin: UI pixel p lands at (3p + o) / 2 points.
    ui.set_device(Some(device(
        [1203, 802],
        2.,
        Some(PixelFit {
            k: 3,
            origin: [2, 5],
        }),
    )));
    ui.render_with_images(engine.world(), 602, 401, &images)
        .unwrap();
    ui.focused = Some(ENTRY.into());
    assert!(ui.text_input("AA"));
    ui.render_with_images(engine.world(), 602, 401, &images)
        .unwrap();
    let grid = ui.frame.layout.grid.clone().unwrap();
    assert_eq!((grid.divisor, grid.origin), (3, [2, 2]));
    let node = &ui.nodes[ENTRY];
    let caret = caret_position(&node.text, node.selection.unwrap().0).unwrap();
    let pixels = [
        node.resolved.rect[0] + caret[0],
        node.resolved.rect[1] + caret[1] + caret[2],
    ];
    assert!(
        pixels[0] > node.resolved.rect[0],
        "the caret is past the text"
    );
    let [x, y] = ui.ime_position().unwrap();
    assert_eq!(
        [x, y],
        [(pixels[0] * 3. + 2.) / 2., (pixels[1] * 3. + 2.) / 2.]
    );
}

#[test]
fn take_input_keeps_the_device_facts_the_last_paint_used() {
    let engine = grid_scene(json!({}));
    let images = atlas();
    let mut ui = NativeUi::new();
    ui.set_device(Some(device(
        [1200, 800],
        2.,
        Some(PixelFit {
            k: 4,
            origin: [3, 0],
        }),
    )));
    ui.render_with_images(engine.world(), 600, 400, &images)
        .unwrap();
    let painted = ui.frame.layout.grid.clone().unwrap();
    assert_eq!((painted.divisor, painted.origin), (4, [3, 0]));
    ui.take_input(engine.world()).unwrap();
    assert_eq!(ui.frame.layout.grid, Some(painted));
}

/// The grid frame over a real pixel-mode frame: the divisor and alignment come from
/// the renderer's receipt, and the overlay lands on the surface 1:1, so every font
/// pixel stays a uniform `scale x k` block in the composed capture. Set
/// `HK_GRID_CAPTURE_DIR` to keep the captures as PNGs.
#[test]
fn a_grid_label_over_a_pixel_mode_frame_is_exact_at_k_two_three_and_four() {
    const TABLE: &str = include_str!("../../../test-assets/pixel-art/fit/fit-table.json");
    let table: Value = serde_json::from_str(TABLE).unwrap();
    let images = atlas();
    for surface in [[750u32, 1334], [828, 1792], [1080, 1920]] {
        let row = table["rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["surface"] == json!(surface))
            .unwrap();
        let expected_k = row["k"].as_u64().unwrap() as u32;
        let pipeline = "d6000000-0000-4000-8000-000000000011";
        let engine = grid_scene(json!({
            "d6000000-0000-4000-8000-000000000010":{"label":"Box","parent":null,"components":{
                "engine.transform3d@1":{"translation":[0,0,0],"rotation":[0,0,0,1],"scale":[4,4,1]},
                "engine.shape@1":{"kind":"box","color":[0.2,0.4,0.8]},
                "engine.material@1":{"color":[0.2,0.4,0.8],"roughness":0.9,"metallic":0}
            }},
            pipeline:{"label":"Pipeline","parent":null,"components":{
                "engine.transform3d@1":{"translation":[0,0,0],"rotation":[0,0,0,1],"scale":[1,1,1]},
                "engine.render_pipeline@1":{"hdr":"off","post":{"exposure":1,"fxaa":false},
                    "environment":{"light_direction":[-0.35,0.55,0.75],"light_color":[3.2,3.0,2.8],
                        "ambient":[0.45,0.5,0.6],"fog_density":0,"shadows":false,"clear_color":[0.02,0.02,0.04]},
                    "pixel":table["settings"].clone(),"views":[]}
            }}
        }));
        let mut renderer = pollster::block_on(
            engine_render::SceneRenderer::create_native_offscreen(surface),
        )
        .unwrap();
        renderer.set_grid(false);
        renderer.set_gizmos(false);
        renderer
            .set_camera(
                &json!({"projection":"orthographic","target":[0,0,0],"yaw":0,"pitch":0,
                    "distance":30,"ortho_height":12.5,"fov_y":0.8,"near":0.05,"far":100})
                .to_string(),
            )
            .unwrap();
        let entities = engine.presentation();
        pollster::block_on(renderer.prepare_scene_render_pipeline(&entities).unwrap()).unwrap();
        renderer.set_presentation_time(0.).unwrap();
        // The receipt reports the fit once a frame has been drawn.
        renderer.draw_entities(&entities, &[]).unwrap();
        let capabilities: Value = serde_json::from_str(&renderer.capabilities_json()).unwrap();
        let fit = PixelFit::from_capabilities(&capabilities).unwrap();
        assert_eq!(fit.k, expected_k, "{surface:?}");
        assert_eq!(
            fit.origin,
            serde_json::from_value::<[i32; 2]>(row["origin"].clone()).unwrap()
        );
        let k = fit.k;

        let mut ui = NativeUi::new();
        ui.set_device(Some(device(surface, 1., Some(fit))));
        let frame = ui
            .render_with_images(engine.world(), surface[0], surface[1], &images)
            .unwrap();
        let grid = frame.layout.grid.clone().unwrap();
        assert_eq!(grid.divisor, k);
        for axis in 0..2 {
            // The UI pixel grid sits on the world pixel grid.
            assert_eq!(
                (grid.origin[axis] as i32 - fit.origin[axis]).rem_euclid(k as i32),
                0
            );
        }
        let overlay = frame.surface_overlay(surface);
        assert!(!overlay.oversized);
        renderer
            .set_ui_overlay(overlay.size[0], overlay.size[1], &overlay.rgba)
            .unwrap();
        renderer.draw_entities(&entities, &[]).unwrap();
        let captured = renderer.capture_rgba().unwrap();
        assert_eq!((captured.width, captured.height), (surface[0], surface[1]));
        if let Ok(directory) = std::env::var("HK_GRID_CAPTURE_DIR") {
            std::fs::create_dir_all(&directory).unwrap();
            std::fs::write(
                format!(
                    "{directory}/grid-label-k{k}-{}x{}.png",
                    surface[0], surface[1]
                ),
                captured.png_bytes().unwrap(),
            )
            .unwrap();
        }
        let seen: BTreeSet<(u32, u32)> = (0..captured.height)
            .flat_map(|y| (0..captured.width).map(move |x| (x, y)))
            .filter(|(x, y)| {
                let at = ((y * captured.width + x) * 4) as usize;
                captured.rgba[at..at + 4] == [255, 255, 255, 255]
            })
            .collect();
        let x0 = seen.iter().map(|p| p.0).min().unwrap();
        let y0 = seen.iter().map(|p| p.1).min().unwrap();
        assert_eq!(
            ((x0 - grid.origin[0]) % k, (y0 - grid.origin[1]) % k),
            (0, 0),
            "{surface:?}: the label sits on UI pixels"
        );
        // Every pixel of the 'A' at bitmap scale 2 is a 2k x 2k block, nothing else is white.
        let block = 2 * k;
        let expected: BTreeSet<(u32, u32)> = A
            .iter()
            .enumerate()
            .flat_map(|(gy, row)| {
                row.bytes()
                    .enumerate()
                    .filter(|(_, cell)| *cell == b'#')
                    .map(move |(gx, _)| (gx as u32, gy as u32))
            })
            .flat_map(|(gx, gy)| {
                (0..block).flat_map(move |dy| {
                    (0..block).map(move |dx| (x0 + gx * block + dx, y0 + gy * block + dy))
                })
            })
            .collect();
        assert_eq!(
            seen, expected,
            "{surface:?}: uniform {block} px font blocks at k = {k}"
        );
    }
}
