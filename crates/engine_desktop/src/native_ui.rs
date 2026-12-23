//! Backwards-compatible re-export facade over [`engine_desktop_ui`].
pub use engine_desktop_ui::*;

#[cfg(all(test, feature = "native"))]
mod gamepad_integration_tests {
    use super::NativeUi;
    use engine_core::EngineBuilder;
    use engine_features::{FeaturesPlugin, UI, UI_LAYOUT, UI_TEXT};
    use serde_json::json;

    const BUTTON: &str = "d2000000-0000-4000-8000-000000000001";

    fn engine() -> engine_core::Engine {
        let mut builder = EngineBuilder::new();
        builder.add_plugin(FeaturesPlugin).unwrap();
        builder
            .register_action("confirm", "Confirm", 0., 1.)
            .unwrap();
        builder.register_action("back", "Back", 0., 1.).unwrap();
        builder
            .build(
                serde_json::from_value(json!({
                    "schema_version": 1,
                    "id": "d2000000-0000-4000-8000-000000000099",
                    "label": "Native UI fixture",
                    "entities": {
                        BUTTON: {
                            "label": "Button",
                            "parent": null,
                            "components": {
                                UI: {
                                    "kind": "button",
                                    "text": "Native button",
                                    "rect": [8, 8, 180, 48],
                                    "background": [0.1, 0.2, 0.3, 0.8],
                                    "action": "confirm"
                                },
                                UI_LAYOUT: { "padding": [4, 4, 4, 4] },
                                UI_TEXT: {}
                            }
                        }
                    }
                }))
                .unwrap(),
                1,
            )
            .unwrap()
    }

    #[test]
    fn controller_confirm_and_cancel_keep_ui_ownership_until_release() {
        let engine = engine();
        let mut ui = NativeUi::new();
        ui.render(engine.world(), 320, 180).unwrap();
        let mut navigation = crate::native_gamepad::ControllerUi::default();
        let mut input = crate::native_input::NativeInput::default();
        let pad = |button: Option<usize>| {
            let mut buttons = vec![0.; 17];
            if let Some(button) = button {
                buttons[button] = 1.;
            }
            vec![engine_features::GamepadSample {
                buttons,
                axes: vec![0.; 4],
            }]
        };
        navigation.update(&pad(Some(9)), &mut ui);
        assert!(ui.focused().is_some());
        input.set_keyboard_captured(true);
        navigation.update(&pad(None), &mut ui);
        navigation.update(&pad(Some(0)), &mut ui);
        assert_eq!(
            ui.take_input(engine.world()).unwrap().actions["confirm"],
            1.
        );
        navigation.update(&pad(None), &mut ui);
        navigation.update(&pad(Some(1)), &mut ui);
        assert!(ui.focused().is_none());
        input.set_keyboard_captured(false);
        input.gamepads(pad(Some(1))).unwrap();
        // The cancel press cannot become gameplay input on focus exit.
        assert!(
            input
                .sample(engine.world(), Default::default(), false)
                .unwrap()
                .actions
                .is_empty()
        );
        assert!(ui.take_input(engine.world()).unwrap().actions.is_empty());
        input.gamepads(pad(None)).unwrap();
        navigation.update(&pad(None), &mut ui);
    }
}

#[cfg(all(test, feature = "capture"))]
mod grid_renderer_tests {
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
            ui.set_device(Some(PixelFit::device(Some(fit), surface, 1.)));
            let frame = ui
                .render_with_images(engine.world(), surface[0], surface[1], &images)
                .unwrap();
            let grid = frame.layout.grid.clone().unwrap();
            assert_eq!(grid.divisor, k);
            for axis in 0..2 {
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
}
