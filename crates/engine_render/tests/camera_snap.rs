#![cfg(feature = "native")]
//! Camera-only snapping never quantizes authored transforms or camera sources.
use engine_core::EngineBuilder;
use engine_render::{CapturedFrame, SceneRenderer};
use serde_json::{Value, json};
fn camera(target: f32, projection: &str) -> String {
    json!({"projection":projection,"target":[target,0,0],"yaw":0,"pitch":0,"distance":8,"ortho_height":4,"fov_y":0.8,"near":0.05,"far":100}).to_string()
}
#[test]
fn snap_camera_pan_pixels_projection_resize_and_save() {
    let mut scene: Value = serde_json::from_str(include_str!(
        "../../../scripts/fixtures/unlit-material.json"
    ))
    .unwrap();
    let id = "e5000000-0000-4000-8000-000000000001";
    let c = &mut scene["entities"][id]["components"];
    c["engine.material@1"]["shading"] = json!("unlit");
    c["engine.render_pipeline@1"] = json!({"hdr":"required","resolution":{"size":[48,48],"filter":"nearest","fit":"contain","snap_camera":true},"post":{"tone_mapping":"none","fxaa":false},"environment":{"clear_color":[0,0,0],"fog_density":0}});
    let mut builder = EngineBuilder::new();
    builder.add_plugin(engine_features::FeaturesPlugin).unwrap();
    let engine = builder
        .build(serde_json::from_value(scene).unwrap(), 17)
        .unwrap();
    let saved = engine.checkpoint().unwrap();
    let snapshot = engine.snapshot().unwrap();
    let entities = engine.presentation();
    let mut renderer =
        pollster::block_on(SceneRenderer::create_native_offscreen([192, 192])).unwrap();
    renderer.set_grid(false);
    renderer.set_gizmos(false);
    pollster::block_on(renderer.prepare_scene_render_pipeline(&entities).unwrap()).unwrap();
    let mut allocation_counts = Vec::new();
    let mut frames: Vec<(String, CapturedFrame, Value)> = Vec::new();
    for (name, target) in [("origin", 0.), ("subpixel", 0.01), ("one-pixel", 0.09)] {
        let source = camera(target, "orthographic");
        renderer.set_camera(&source).unwrap();
        let raw: Value = serde_json::from_str(&renderer.camera_json()).unwrap();
        assert_eq!(raw["target"][0], json!(target));
        renderer.draw_entities(&entities, &[]).unwrap();
        let frame = renderer.capture_rgba().unwrap();
        let mapping: Value = serde_json::from_str(&renderer.viewport_mapping_json()).unwrap();
        assert_eq!(mapping["camera_snap"]["applied"], true);
        assert!((mapping["camera_snap"]["world_step"].as_f64().unwrap() - 4. / 48.).abs() < 1e-6);
        let capabilities: Value = serde_json::from_str(&renderer.capabilities_json()).unwrap();
        allocation_counts.push(capabilities["render_targets"].clone());
        frames.push((name.into(), frame, mapping));
        assert_eq!(engine.checkpoint().unwrap(), saved);
        assert_eq!(engine.snapshot().unwrap(), snapshot);
    }
    assert_eq!(frames[0].1.rgba, frames[1].1.rgba);
    assert_eq!(allocation_counts[0], allocation_counts[1]);
    assert_eq!(allocation_counts[1], allocation_counts[2]);
    for y in 0..192 {
        for x in 0..188 {
            let a = (y * 192 + x) * 4;
            let b = (y * 192 + x + 4) * 4;
            assert_eq!(
                &frames[2].1.rgba[a..a + 4],
                &frames[0].1.rgba[b..b + 4],
                "Camera boundary must move exactly one internal pixel"
            );
        }
    }
    let project = |renderer: &SceneRenderer| -> Value {
        serde_json::from_str(&renderer.project_world_points("[[0,0,0]]").unwrap()).unwrap()
    };
    let p = project(&renderer);
    assert!((p[0][0].as_f64().unwrap() - (0.5 - 1. / 48.)).abs() < 1e-6);
    renderer.resize(240, 192).unwrap();
    renderer.draw_entities(&entities, &[]).unwrap();
    let p = project(&renderer);
    let x = p[0][0].as_f64().unwrap() as f32;
    let y = p[0][1].as_f64().unwrap() as f32;
    assert_eq!(renderer.pick(&entities, x, y), id);
    let ray = renderer.pointer_ray(x, y).unwrap().unwrap();
    assert!(ray.origin[0].abs() < 1e-5);
    assert!(ray.origin[1].abs() < 1e-5);
    let restored = engine.restored_candidate(saved).unwrap();
    let before = renderer.capture_rgba().unwrap();
    renderer
        .draw_entities(&restored.presentation(), &[])
        .unwrap();
    assert_eq!(before.rgba, renderer.capture_rgba().unwrap().rgba);
    // An authored object move remains continuous even while the camera is snapped.
    let mut moved = entities.clone();
    moved[0].world_matrix =
        Some(glam::Mat4::from_translation(glam::Vec3::new(0.013, 0., 0.)).to_cols_array_2d());
    let original = moved[0].world_matrix;
    renderer.draw_entities(&moved, &[]).unwrap();
    assert_eq!(moved[0].world_matrix, original);
    renderer.set_camera(&camera(0.013, "perspective")).unwrap();
    renderer.draw_entities(&entities, &[]).unwrap();
    let perspective = renderer.capture_rgba().unwrap();
    let mapping: Value = serde_json::from_str(&renderer.viewport_mapping_json()).unwrap();
    assert_eq!(mapping["camera_snap"]["applied"], false);
    assert_eq!(mapping["camera_snap"]["reason"], "unsupported_projection");
    let raw: Value = serde_json::from_str(&renderer.camera_json()).unwrap();
    assert_eq!(raw["target"][0], json!(0.013f32));
    let perspective_projection = project(&renderer);
    let perspective_ray = renderer.pointer_ray(0.5, 0.5).unwrap();
    let mut disabled = entities.clone();
    disabled[0]
        .render_pipeline
        .as_mut()
        .unwrap()
        .resolution
        .as_mut()
        .unwrap()
        .snap_camera = false;
    pollster::block_on(renderer.prepare_scene_render_pipeline(&disabled).unwrap()).unwrap();
    renderer.draw_entities(&disabled, &[]).unwrap();
    assert_eq!(perspective.rgba, renderer.capture_rgba().unwrap().rgba);
    assert_eq!(perspective_projection, project(&renderer));
    assert_eq!(perspective_ray, renderer.pointer_ray(0.5, 0.5).unwrap());

    if let Some(path) = std::env::var_os("ENGINE_SNAP_EVIDENCE") {
        let path = std::path::PathBuf::from(path);
        std::fs::create_dir_all(&path).unwrap();
        for (name, frame, _) in &frames {
            std::fs::write(path.join(format!("{name}.png")), frame.png_bytes().unwrap()).unwrap();
        }
        std::fs::write(
            path.join("perspective.png"),
            perspective.png_bytes().unwrap(),
        )
        .unwrap();
        std::fs::write(path.join("report.json"),serde_json::to_vec_pretty(&json!({"passed":true,"snapshots":frames.iter().map(|(name,frame,mapping)|json!({"name":name,"pixel_sha256":frame.pixel_sha256(),"mapping":mapping})).collect::<Vec<_>>(),"perspective_mapping":mapping,"resize_projection":p,"camera_only":true,"executable_sha256":format!("{:x}",<sha2::Sha256 as sha2::Digest>::digest(std::fs::read(std::env::current_exe().unwrap()).unwrap())),"fixture_sha256":format!("{:x}",<sha2::Sha256 as sha2::Digest>::digest(include_bytes!("../../../scripts/fixtures/unlit-material.json"))),"perspective_noop":true,"allocation_counters_unchanged":true,"save_pixels_exact":true})).unwrap()).unwrap();
    }
}
