//! Host wiring of `engine.ui_grid@1`: the pixel receipt, the oversized fallback,
//! IME points and the device facts kept between paints.
use super::*;
use engine_core::EngineBuilder;
use engine_features::*;
use serde_json::{Value, json};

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

#[test]
fn a_steady_grid_screen_is_solved_once_for_paint_and_input() {
    let engine = grid_scene(json!({}));
    let images = atlas();
    let mut ui = NativeUi::new();
    ui.set_device(Some(device(
        [600, 400],
        1.,
        Some(PixelFit {
            k: 4,
            origin: [0, 0],
        }),
    )));
    ui.render_with_images(engine.world(), 600, 400, &images)
        .unwrap();
    ui.take_input(engine.world()).unwrap();
    // Input asks with the grid's own viewport and painting with the window's.
    assert_ne!(ui.frame.layout.viewport, [600., 400.]);
    let misses = ui.layout_cache_stats().misses;
    for _ in 0..5 {
        ui.render_with_images(engine.world(), 600, 400, &images)
            .unwrap();
        ui.take_input(engine.world()).unwrap();
    }
    assert_eq!(ui.layout_cache_stats().misses, misses);
}
