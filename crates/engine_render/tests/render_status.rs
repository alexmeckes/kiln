//! Native offscreen checks of the render-target allocation counters and the
//! recoverable device-lost status. They need a GPU adapter, like the runtime
//! rendering example.
use engine_core::{EngineBuilder, RenderEntity};
use engine_render::{RenderStatus, SceneRenderer};
use serde_json::{Value, json};

fn entities() -> Vec<RenderEntity> {
    let scene = json!({"schema_version":1,"id":"e5000000-0000-4000-8000-000000000000","label":"Status","entities":{
        "e5000000-0000-4000-8000-000000000001":{"label":"Subject","parent":null,"components":{
            "engine.transform3d@1":{"translation":[0,0,0],"rotation":[0,0,0,1],"scale":[1.5,1,1]},
            "engine.shape@1":{"kind":"box","color":[1,0.4,0.1]},
            "engine.material@1":{"color":[1,0.4,0.1],"roughness":0.8,"metallic":0}
        }}
    }});
    let mut builder = EngineBuilder::new();
    builder
        .add_plugin(engine_features::FeaturesPlugin)
        .expect("features plugin");
    builder
        .build(serde_json::from_value(scene).expect("scene"), 17)
        .expect("engine")
        .presentation()
}

fn native_renderer() -> SceneRenderer {
    let mut renderer = pollster::block_on(SceneRenderer::create_native_offscreen([160, 120]))
        .expect("a GPU adapter is required");
    renderer.set_grid(false);
    renderer.set_gizmos(false);
    renderer
        .set_camera(
            &json!({"projection":"orthographic","target":[0,0,0],"yaw":0,"pitch":0,"distance":8,"ortho_height":4,"fov_y":0.8,"near":0.05,"far":100})
                .to_string(),
        )
        .expect("camera");
    renderer
}

/// One secondary view; only `size` is an allocation field.
fn pipeline(exposure: f32, yaw: f32, rect: [f32; 4], size: u32) -> String {
    json!({
        "post": {"exposure": exposure},
        "views": [{
            "id": "inset", "size": [size, size], "rect": rect, "opacity": 1.0,
            "camera": {"projection":"orthographic","target":[0,0,0],"yaw":yaw,"pitch":0,"distance":8,"ortho_height":3}
        }]
    })
    .to_string()
}

fn configure(renderer: &mut SceneRenderer, json: &str) {
    pollster::block_on(renderer.configure_render_pipeline(json).expect("admission"))
        .expect("configuration");
}

fn counters(renderer: &SceneRenderer) -> Value {
    let capabilities: Value = serde_json::from_str(&renderer.capabilities_json()).unwrap();
    capabilities["render_targets"].clone()
}

#[test]
fn editing_live_configuration_allocates_nothing_and_takes_effect() {
    let entities = entities();
    let mut renderer = native_renderer();
    configure(&mut renderer, &pipeline(1., 0., [0.55, 0.55, 0.4, 0.4], 64));
    renderer.draw_entities(&entities, &[]).expect("first draw");
    let first = renderer.capture_rgba().expect("capture").pixel_sha256();
    let before = counters(&renderer);
    assert_eq!(before["pipeline_prepares"], 0);
    assert!(before["target_allocations"].as_u64().unwrap() >= 2);

    // The camera, exposure and view rectangle are read live: same allocation.
    configure(
        &mut renderer,
        &pipeline(2., 0.9, [0.05, 0.05, 0.5, 0.5], 64),
    );
    renderer.draw_entities(&entities, &[]).expect("second draw");
    let second = renderer.capture_rgba().expect("capture").pixel_sha256();
    assert_eq!(counters(&renderer), before);
    assert_ne!(first, second, "the edit did not reach the frame");

    // A different view size is a different allocation.
    configure(
        &mut renderer,
        &pipeline(2., 0.9, [0.05, 0.05, 0.5, 0.5], 96),
    );
    renderer.draw_entities(&entities, &[]).expect("third draw");
    let after = counters(&renderer);
    assert_eq!(
        after["target_allocations"].as_u64().unwrap(),
        before["target_allocations"].as_u64().unwrap() + 1
    );
    assert!(after["allocation_bytes"].as_u64() > before["allocation_bytes"].as_u64());
}

#[test]
fn a_lost_device_is_a_recoverable_status_and_draws_nothing() {
    let entities = entities();
    let mut renderer = native_renderer();
    assert_eq!(renderer.status(), RenderStatus::Ready);
    assert_eq!(renderer.status_json(), r#"{"status":"ready"}"#);
    renderer.draw_entities(&entities, &[]).expect("draw");

    renderer.simulate_device_loss();
    assert!(matches!(renderer.status(), RenderStatus::Lost { .. }));
    assert!(
        renderer
            .status_json()
            .starts_with(r#"{"status":"lost","reason":"#)
    );
    let failure = renderer.draw_entities(&entities, &[]).unwrap_err();
    assert!(failure.contains("GPU device lost"), "{failure}");
    assert!(renderer.capture_rgba().is_err());
    // A host replaces the renderer from the same inputs; the new one is Ready.
    let fresh = native_renderer();
    assert_eq!(fresh.status(), RenderStatus::Ready);
}
