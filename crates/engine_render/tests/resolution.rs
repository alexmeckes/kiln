#![cfg(feature = "native")]
//! Real GPU resolution checks reuse the existing immutable instance fixture.
use engine_core::{EngineBuilder, RenderEntity};
use engine_render::SceneRenderer;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::time::Instant;

fn renderer() -> SceneRenderer {
    let mut renderer =
        pollster::block_on(SceneRenderer::create_native_offscreen([240, 180])).unwrap();
    renderer.set_grid(false);
    renderer.set_gizmos(false);
    renderer.set_camera(&json!({"projection":"orthographic","target":[0,0,0],"yaw":0.5,"pitch":0.3,"distance":8,"ortho_height":4,"fov_y":0.8,"near":0.05,"far":100}).to_string()).unwrap();
    for (kind, bytes) in [
        (
            "mesh",
            include_bytes!("../../../test-assets/instances/cube.glb").as_slice(),
        ),
        (
            "table",
            include_bytes!("../../../test-assets/instances/pile.instances").as_slice(),
        ),
    ] {
        let hash = format!("{:x}", Sha256::digest(bytes));
        if kind == "mesh" {
            renderer.import_glb(&hash, bytes).unwrap();
        } else {
            renderer.import_instance_table(&hash, bytes).unwrap();
        }
    }
    renderer
}
fn configure(renderer: &mut SceneRenderer, resolution: Value) {
    let config = json!({"hdr":"off","post":{"fxaa":false},"resolution":resolution});
    pollster::block_on(
        renderer
            .configure_render_pipeline(&config.to_string())
            .unwrap(),
    )
    .unwrap();
}
fn draw(renderer: &mut SceneRenderer, entities: &[RenderEntity]) -> Vec<u8> {
    renderer.draw_entities(entities, &[]).unwrap();
    renderer.capture_rgba().unwrap().rgba
}
fn caps(renderer: &SceneRenderer) -> Value {
    serde_json::from_str(&renderer.capabilities_json()).unwrap()
}
#[test]
fn nearest_blocks_linear_counterfactual_letterbox_resize_and_measurements() {
    let scene = serde_json::from_str(include_str!(
        "../../../test-assets/instances/instances.scene.json"
    ))
    .unwrap();
    let engine = EngineBuilder::new().build(scene, 7).unwrap();
    let entities = engine.presentation();
    let mut renderer = renderer();
    let mut measurements = Vec::new();
    for resolution in [
        json!({"scale":1}),
        json!({"size":[80,60],"filter":"nearest"}),
    ] {
        configure(&mut renderer, resolution.clone());
        for _ in 0..5 {
            renderer.draw_entities(&entities, &[]).unwrap();
        }
        let mut ms = Vec::new();
        for _ in 0..20 {
            let start = Instant::now();
            renderer.draw_entities(&entities, &[]).unwrap();
            ms.push(start.elapsed().as_secs_f64() * 1000.);
        }
        measurements.push(json!({"resolution":resolution,"cpu_draw_submission_ms":ms,"capabilities":caps(&renderer)}));
    }
    assert!(
        measurements[1]["capabilities"]["render_pipeline"]["active_target_bytes"]
            .as_u64()
            .unwrap()
            < measurements[0]["capabilities"]["render_pipeline"]["active_target_bytes"]
                .as_u64()
                .unwrap()
    );
    let nearest = draw(&mut renderer, &entities);
    let pixel =
        |bytes: &[u8], x: usize, y: usize| bytes[(y * 240 + x) * 4..(y * 240 + x + 1) * 4].to_vec();
    for y in (0..180).step_by(3) {
        for x in (0..240).step_by(3) {
            for dy in 0..3 {
                for dx in 0..3 {
                    assert_eq!(
                        pixel(&nearest, x, y),
                        pixel(&nearest, x + dx, y + dy),
                        "Nearest must replicate internal pixels exactly"
                    );
                }
            }
        }
    }
    configure(&mut renderer, json!({"size":[80,60],"filter":"linear"}));
    assert_ne!(
        nearest,
        draw(&mut renderer, &entities),
        "Linear must interpolate visible edges"
    );
    configure(
        &mut renderer,
        json!({"size":[80,80],"fit":"contain","filter":"nearest","backdrop":[1,0,1]}),
    );
    let admitted_mapping = renderer.viewport_mapping_json();
    assert_eq!(
        serde_json::from_str::<Value>(&admitted_mapping).unwrap()["viewport"],
        json!([30, 0, 180, 180])
    );
    assert!(renderer.pointer_ray(0.01, 0.5).unwrap().is_none());
    let contain = draw(&mut renderer, &entities);
    assert_eq!(admitted_mapping, renderer.viewport_mapping_json());
    for invalid in [json!({"scale":0}), json!({"size":[4096,4096]})] {
        let config = json!({"hdr":"off","resolution":invalid}).to_string();
        let rejected = match renderer.configure_render_pipeline(&config) {
            Err(_) => true,
            Ok(admission) => pollster::block_on(admission).is_err(),
        };
        assert!(rejected, "Invalid candidate must be rejected");
        assert_eq!(admitted_mapping, renderer.viewport_mapping_json());
        assert_eq!(
            contain,
            draw(&mut renderer, &entities),
            "Rejected candidate must retain pixels"
        );
    }

    assert_eq!(pixel(&contain, 0, 90), vec![255, 0, 255, 255]);
    assert!(renderer.pointer_ray(0.01, 0.5).unwrap().is_none());
    assert!(renderer.pick(&entities, 0.01, 0.5).is_empty());
    assert!(renderer.pointer_ray(0.5, 0.5).unwrap().is_some());
    let picked = (1..20)
        .flat_map(|y| (1..20).map(move |x| (x as f32 / 20., y as f32 / 20.)))
        .find_map(|(x, y)| {
            let id = renderer.pick(&entities, x, y);
            (!id.is_empty()).then_some((x, y, id))
        })
        .expect("Fixture geometry must remain pickable inside world viewport");
    let projected_ray = renderer.pointer_ray(picked.0, picked.1).unwrap().unwrap();
    assert!(projected_ray.origin.iter().all(|v| v.is_finite()));
    let center_ray = renderer.pointer_ray(0.5, 0.5).unwrap();
    renderer.resize(320, 180).unwrap();
    draw(&mut renderer, &entities);
    assert_eq!(center_ray, renderer.pointer_ray(0.5, 0.5).unwrap());
    configure(
        &mut renderer,
        json!({"size":[80,80],"fit":"integer","filter":"nearest"}),
    );
    draw(&mut renderer, &entities);
    assert!(renderer.pointer_ray(0.01, 0.5).unwrap().is_none());
    renderer.resize(1024, 768).unwrap();
    for scale in [1., 0.5] {
        configure(&mut renderer, json!({"scale":scale}));
        for _ in 0..5 {
            renderer.draw_entities(&entities, &[]).unwrap();
        }
        let mut ms = Vec::new();
        for _ in 0..20 {
            let start = Instant::now();
            renderer.draw_entities(&entities, &[]).unwrap();
            ms.push(start.elapsed().as_secs_f64() * 1000.);
        }
        measurements.push(json!({"surface":[1024,768],"scale":scale,"cpu_draw_submission_ms":ms,"capabilities":caps(&renderer)}));
    }
    renderer.resize(320, 180).unwrap();
    configure(
        &mut renderer,
        json!({"size":[80,80],"fit":"integer","filter":"nearest"}),
    );
    // A surface-resolution UI stripe remains one pixel wide over a reduced world.
    let mut ui = vec![0; 320 * 180 * 4];
    for y in 1..21 {
        ui[(y * 320 + 1) * 4..(y * 320 + 2) * 4].copy_from_slice(&[0, 255, 0, 255]);
    }
    renderer.set_ui_overlay(320, 180, &ui).unwrap();
    renderer.set_ui_overlay_nearest(true);
    let overlay = draw(&mut renderer, &entities);
    for y in 1..21 {
        assert_eq!(
            &overlay[(y * 320 + 1) * 4..(y * 320 + 2) * 4],
            &[0, 255, 0, 255]
        );
        assert_ne!(
            &overlay[(y * 320 + 2) * 4..(y * 320 + 3) * 4],
            &[0, 255, 0, 255]
        );
    }
    if let Some(path) = std::env::var_os("ENGINE_RESOLUTION_EVIDENCE") {
        let path = std::path::PathBuf::from(path);
        std::fs::create_dir_all(&path).unwrap();
        std::fs::write(path.join("native.json"),serde_json::to_vec_pretty(&json!({"passed":true,"measurements":measurements,"scope":"Native offscreen GPU pixel tests. Warm CPU wall draw/submission durations include host work and possible queue pressure; no GPU timestamps or driver residency measurement."})).unwrap()).unwrap();
        std::fs::write(
            path.join("native-integer.png"),
            renderer.capture_rgba().unwrap().png_bytes().unwrap(),
        )
        .unwrap();
    }
}
