#![cfg(feature = "native")]
//! Bounded real-GPU toon proof using the existing triangle and instance fixtures.
use engine_core::EngineBuilder;
use engine_render::SceneRenderer;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
fn hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
fn encode(v: f64) -> f64 {
    255. * if v <= 0.0031308 {
        12.92 * v
    } else {
        1.055 * v.powf(1. / 2.4) - 0.055
    }
}
#[test]
fn inline_palette_thresholds_instances_alpha_lights_and_restoration() {
    let fixture: Value =
        serde_json::from_str(include_str!("../../../scripts/fixtures/toon-cases.json")).unwrap();
    let mut renderer =
        pollster::block_on(SceneRenderer::create_native_offscreen([192, 192])).unwrap();
    renderer.set_grid(false);
    renderer.set_gizmos(false);
    for bytes in [
        include_bytes!("../../../scripts/fixtures/toon-palette.png").as_slice(),
        include_bytes!("../../../test-assets/environment/warm.png").as_slice(),
    ] {
        renderer.import_texture(&hash(bytes), bytes).unwrap();
    }
    let mesh = include_bytes!("../../../test-assets/instances/cube.glb");
    renderer.import_glb(&hash(mesh), mesh).unwrap();
    let table = include_bytes!("../../../test-assets/instances/pile.instances");
    renderer.import_instance_table(&hash(table), table).unwrap();
    let mut captures = BTreeMap::<String, (String, [u8; 3])>::new();
    let mut reports = Vec::new();
    let mut uploads = None;
    for case in fixture["cases"].as_array().unwrap() {
        let name = case["name"].as_str().unwrap();
        let instances = case["instances"] == true;
        let burst = case["burst"] == true;
        renderer.set_camera(&json!({"projection":"orthographic","target":if burst {[0,2,0]}else{[0,0,0]},"yaw":if instances||burst{0.5}else{0.},"pitch":if instances||burst{0.3}else{0.},"distance":8,"ortho_height":if burst{8}else{4},"fov_y":0.8,"near":0.05,"far":100}).to_string()).unwrap();
        let mut builder = EngineBuilder::new();
        builder.add_plugin(engine_features::FeaturesPlugin).unwrap();
        let engine = builder
            .build(serde_json::from_value(case["scene"].clone()).unwrap(), 17)
            .unwrap();
        let checkpoint = engine.checkpoint().unwrap();
        let snapshot = engine.snapshot().unwrap();
        let entities = engine.presentation();
        pollster::block_on(renderer.prepare_scene_render_pipeline(&entities).unwrap()).unwrap();
        renderer
            .set_presentation_tick(if burst { 20 } else { 0 }, 0.)
            .unwrap();
        renderer.draw_entities(&entities, &[]).unwrap();
        let frame = renderer.capture_rgba().unwrap();
        let center: [u8; 3] = frame.rgba[(96 * 192 + 96) * 4..(96 * 192 + 96) * 4 + 3]
            .try_into()
            .unwrap();
        let pixels = frame.pixel_sha256();
        assert_eq!(engine.checkpoint().unwrap(), checkpoint);
        assert_eq!(engine.snapshot().unwrap(), snapshot);
        let pick = renderer.pick(&entities, 0.5, 0.5);
        let ray = renderer.pointer_ray(0.5, 0.5).unwrap();
        if !instances && !burst {
            assert_eq!(pick, "e5000000-0000-4000-8000-000000000001");
            assert!(ray.is_some());
        }
        let restored = engine.restored_candidate(checkpoint).unwrap();
        renderer
            .draw_entities(&restored.presentation(), &[])
            .unwrap();
        assert_eq!(frame.rgba, renderer.capture_rgba().unwrap().rgba);
        let expected = case["expected_linear"]
            .as_array()
            .map(|v| {
                v.iter()
                    .map(|v| encode(v.as_f64().unwrap()))
                    .collect::<Vec<_>>()
            })
            .or_else(|| {
                case["expected_srgb"]
                    .as_array()
                    .map(|v| v.iter().map(|v| v.as_f64().unwrap()).collect())
            });
        if let Some(expected) = expected {
            for channel in 0..3 {
                assert!(
                    (f64::from(center[channel]) - expected[channel]).abs() <= 1.6,
                    "{name} channel{channel}: {} vs {}",
                    center[channel],
                    expected[channel]
                );
            }
        }
        if let Some(other) = case["same"].as_str() {
            assert_eq!(pixels, captures[other].0, "{name}");
        }
        if let Some(other) = case["different"].as_str() {
            assert_ne!(pixels, captures[other].0, "{name}");
        }
        if let Some(other) = case["center_different"].as_str() {
            assert_ne!(center, captures[other].1, "{name}");
        }
        let caps: Value = serde_json::from_str(&renderer.capabilities_json()).unwrap();
        if instances {
            assert_eq!(caps["mesh_batches"]["instances"], 1300);
            assert_eq!(caps["mesh_batches"]["draw_batches"], 1);
            let count = caps["instance_set_uploads"].as_u64().unwrap();
            assert_eq!(
                *uploads.get_or_insert(count),
                count,
                "Material palette rows reuploaded immutable transforms"
            );
        }
        if burst {
            assert_eq!(caps["instance_bursts"][0]["live"], 24);
        }
        reports.push(json!({"name":name,"center":center,"pixel_sha256":pixels,"capabilities":caps,"pick":pick,"ray":ray,"checkpoint_snapshot_unchanged":true,"save_restore_pixels_exact":true}));
        captures.insert(name.into(), (pixels, center));
        if let Some(path) = std::env::var_os("ENGINE_TOON_EVIDENCE") {
            let path = std::path::PathBuf::from(path);
            std::fs::create_dir_all(&path).unwrap();
            std::fs::write(path.join(format!("{name}.png")), frame.png_bytes().unwrap()).unwrap();
        }
    }
    assert_ne!(captures["instances-row0"].0, captures["instances-row1"].0);
    if let Some(path) = std::env::var_os("ENGINE_TOON_EVIDENCE") {
        std::fs::write(std::path::PathBuf::from(path).join("report.json"),serde_json::to_vec_pretty(&json!({"passed":true,"executable_sha256":hash(&std::fs::read(std::env::current_exe().unwrap()).unwrap()),"fixture_sha256":hash(include_bytes!("../../../scripts/fixtures/toon-cases.json")),"palette_sha256":fixture["palette"],"static_transform_uploads":uploads,"cases":reports,"scope":"Native GPU triangle/instance fixture; HDR binary16 plus sRGB8 output bound1.6codes. Palette alpha ignored; authored bands linear. No photometry/performance claim."})).unwrap()).unwrap();
    }
}

fn draw_scene(renderer: &mut SceneRenderer, scene: &Value) -> (Vec<u8>, Value) {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(engine_features::FeaturesPlugin).unwrap();
    let engine = builder
        .build(serde_json::from_value(scene.clone()).unwrap(), 17)
        .unwrap();
    let entities = engine.presentation();
    pollster::block_on(renderer.prepare_scene_render_pipeline(&entities).unwrap()).unwrap();
    renderer.draw_entities(&entities, &[]).unwrap();
    let caps = serde_json::from_str(&renderer.capabilities_json()).unwrap();
    (renderer.capture_rgba().unwrap().rgba, caps)
}
fn fixture_scene(name: &str) -> Value {
    let fixture: Value =
        serde_json::from_str(include_str!("../../../scripts/fixtures/toon-cases.json")).unwrap();
    fixture["cases"]
        .as_array()
        .unwrap()
        .iter()
        .find(|case| case["name"] == name)
        .unwrap()["scene"]
        .clone()
}
fn native_renderer() -> SceneRenderer {
    let mut renderer =
        pollster::block_on(SceneRenderer::create_native_offscreen([192, 192])).unwrap();
    renderer.set_grid(false);
    renderer.set_gizmos(false);
    renderer.set_camera(&json!({"projection":"orthographic","target":[0,0,0],"yaw":0.,"pitch":0.,"distance":8,"ortho_height":4,"fov_y":0.8,"near":0.05,"far":100}).to_string()).unwrap();
    renderer
}

/// A dormant `texture_mode: "row_index"` on a PBR or unlit material reads nothing: the
/// colour map keeps its decoded sRGB view and the frame equals the one without toon.
#[test]
fn dormant_row_index_keeps_the_srgb_colour_view_on_pbr_and_unlit() {
    let palette = include_bytes!("../../../scripts/fixtures/toon-palette.png").as_slice();
    let warm = include_bytes!("../../../test-assets/environment/warm.png").as_slice();
    let mut renderer = native_renderer();
    for bytes in [palette, warm] {
        renderer.import_texture(&hash(bytes), bytes).unwrap();
    }
    let subject = "e5000000-0000-4000-8000-000000000001";
    for shading in ["pbr", "unlit"] {
        let mut plain = fixture_scene("below");
        let material = &mut plain["entities"][subject]["components"]["engine.material@1"];
        material["shading"] = json!(shading);
        material["color"] = json!([1, 1, 1]);
        material["color_texture"] = json!(hash(warm));
        material.as_object_mut().unwrap().remove("toon");
        let mut dormant = plain.clone();
        dormant["entities"][subject]["components"]["engine.material@1"]["toon"] = json!({
            "thresholds": [0, 0.5, 1], "palette": hash(palette), "texture_mode": "row_index"
        });
        let (expected, _) = draw_scene(&mut renderer, &plain);
        let (got, _) = draw_scene(&mut renderer, &dormant);
        let centre = (96 * 192 + 96) * 4;
        assert_eq!(
            &got[centre..centre + 3],
            &expected[centre..centre + 3],
            "{shading} centre"
        );
        assert!(
            got == expected,
            "{shading}: dormant row_index changed pixels"
        );
    }
}

/// `row_clamped` counts each emitted toon-shaded draw once per view: an instance set on a
/// transform-cache miss and on the next hit report the same count, a plain entity counts
/// once, and dormant toon settings on a PBR material are not counted.
#[test]
fn row_clamped_counts_each_toon_draw_once_and_skips_dormant_settings() {
    let palette = include_bytes!("../../../scripts/fixtures/toon-palette.png").as_slice();
    let mesh = include_bytes!("../../../test-assets/instances/cube.glb");
    let table = include_bytes!("../../../test-assets/instances/pile.instances");
    let mut renderer = native_renderer();
    renderer.import_texture(&hash(palette), palette).unwrap();
    renderer.import_glb(&hash(mesh), mesh).unwrap();
    renderer.import_instance_table(&hash(table), table).unwrap();
    let clamped = |caps: &Value| caps["toon_shading"]["row_clamped"].clone();
    let instances = fixture_scene("instances-clamp");
    let (_, miss) = draw_scene(&mut renderer, &instances);
    let (_, hit) = draw_scene(&mut renderer, &instances);
    assert_eq!(clamped(&miss), json!(1), "transform-cache miss");
    assert_eq!(clamped(&hit), json!(1), "transform-cache hit");
    let (_, entity) = draw_scene(&mut renderer, &fixture_scene("atlas-clamp"));
    assert_eq!(clamped(&entity), json!(1), "plain entity");
    for scene in [instances, fixture_scene("atlas-clamp")] {
        let mut dormant = scene.clone();
        for entity in dormant["entities"].as_object_mut().unwrap().values_mut() {
            if let Some(material) = entity["components"].get_mut("engine.material@1") {
                material["shading"] = json!("pbr");
            }
        }
        let (_, caps) = draw_scene(&mut renderer, &dormant);
        assert_eq!(clamped(&caps), json!(0), "dormant settings");
    }
}
