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

#[test]
fn an_output_swap_keeps_the_device() {
    let entities = entities();
    let mut renderer = native_renderer();
    renderer.draw_entities(&entities, &[]).expect("draw");
    assert!(renderer.has_output());

    renderer.release_output();
    assert!(!renderer.has_output());
    assert!(renderer.draw_entities(&entities, &[]).is_err());
    assert_eq!(renderer.status(), RenderStatus::Ready);

    assert_eq!(renderer.replace_output(None, [96, 64]), Ok(true));
    renderer
        .draw_entities(&entities, &[])
        .expect("draw on the new output");
    let frame = renderer.capture_rgba().expect("capture");
    assert_eq!((frame.width, frame.height), (96, 64));

    renderer.release_output();
    renderer.simulate_device_loss();
    assert!(renderer.replace_output(None, [96, 64]).is_err());
}

// LUT strips are ordinary texture assets: their references are declared, and the
// renderer checks their dimensions when it admits the configuration.
const IDENTITY32: &[u8] = include_bytes!("../../../test-assets/pixel-art/palette/identity32.png");
const SNAP16: &[u8] = include_bytes!("../../../test-assets/pixel-art/palette/snap16.png");

fn sha256(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    format!("{:x}", Sha256::digest(bytes))
}
fn lut_pipeline(texture: &str, size: u32, blend_to: Option<&str>) -> Value {
    let mut lut = json!({"texture": texture, "size": size});
    if let Some(second) = blend_to {
        lut["blend_to"] = json!(second);
    }
    json!({"hdr": "off", "post": {"tone_mapping": "none", "lut": lut}})
}
fn rejection(renderer: &mut SceneRenderer, pipeline: &Value) -> String {
    match renderer.configure_render_pipeline(&pipeline.to_string()) {
        Ok(_) => panic!("{pipeline} was admitted"),
        Err(message) => message,
    }
}

#[test]
fn lut_admission_requires_loaded_strips_of_exactly_n_squared_by_n_pixels() {
    let mut renderer = native_renderer();
    let (identity, snap) = (sha256(IDENTITY32), sha256(SNAP16));
    let missing = rejection(&mut renderer, &lut_pipeline(&identity, 32, None));
    assert!(missing.contains("is not loaded"), "{missing}");

    renderer
        .import_texture(&identity, IDENTITY32)
        .expect("strip");
    // A 1024x32 strip is a size 32 cube, not a size 16 one.
    let wrong = rejection(&mut renderer, &lut_pipeline(&identity, 16, None));
    assert!(
        wrong.contains("1024x32") && wrong.contains("exactly 256x16"),
        "{wrong}"
    );
    // The second strip is checked too.
    renderer.import_texture(&snap, SNAP16).expect("strip");
    let second = rejection(&mut renderer, &lut_pipeline(&snap, 16, Some(&identity)));
    assert!(
        second.contains(&identity) && second.contains("exactly 256x16"),
        "{second}"
    );

    configure(
        &mut renderer,
        &lut_pipeline(&identity, 32, None).to_string(),
    );
    configure(
        &mut renderer,
        &lut_pipeline(&snap, 16, Some(&snap)).to_string(),
    );
    renderer
        .draw_entities(&entities(), &[])
        .expect("graded draw");
    let tone: Value = serde_json::from_str(&renderer.capabilities_json()).unwrap();
    assert_eq!(tone["tone"]["lut"]["size"], 16);
    assert_eq!(tone["tone"]["tone_mapping"], "none");
}

#[test]
fn lut_strips_are_listed_as_missing_and_retained_even_when_dormant() {
    let (identity, snap) = (sha256(IDENTITY32), sha256(SNAP16));
    let scene = json!({"schema_version":1,"id":"e5000000-0000-4000-8000-000000000000","label":"Grade","entities":{
        "e5000000-0000-4000-8000-000000000001":{"label":"Pipeline","parent":null,"components":{
            "engine.transform3d@1":{"translation":[0,0,0],"rotation":[0,0,0,1],"scale":[1,1,1]},
            // Blend 0: the night strip is dormant but still a declared dependency.
            "engine.render_pipeline@1": lut_pipeline(&snap, 16, Some(&identity))
        }}
    }});
    let mut builder = EngineBuilder::new();
    builder
        .add_plugin(engine_features::FeaturesPlugin)
        .expect("features plugin");
    let entities = builder
        .build(serde_json::from_value(scene).expect("scene"), 17)
        .expect("engine")
        .presentation();
    let mut renderer = native_renderer();
    let listed = |json: String| -> Vec<String> { serde_json::from_str(&json).unwrap() };
    let mut expected = vec![identity.clone(), snap.clone()];
    expected.sort();
    assert_eq!(
        listed(renderer.missing_textures(&entities, vec![])),
        expected
    );
    assert!(!renderer.render_pipeline_ready(&entities));

    renderer.import_texture(&snap, SNAP16).expect("strip");
    assert_eq!(
        listed(renderer.missing_textures(&entities, vec![])),
        vec![identity.clone()]
    );
    renderer
        .import_texture(&identity, IDENTITY32)
        .expect("strip");
    assert!(listed(renderer.missing_textures(&entities, vec![])).is_empty());
    // A 32 cube was declared as a second strip of a size 16 grade: admission refuses it.
    let wrong = match renderer.prepare_scene_render_pipeline(&entities) {
        Ok(_) => panic!("a 1024x32 strip was admitted as a size 16 LUT"),
        Err(message) => message,
    };
    assert!(wrong.contains("exactly 256x16"), "{wrong}");
    let assets: Value =
        serde_json::from_str(&renderer.render_asset_ids(&entities, vec![])).unwrap();
    let retained: Vec<_> = assets["textures"]
        .as_array()
        .unwrap()
        .iter()
        .map(|id| id.as_str().unwrap().to_owned())
        .collect();
    assert_eq!(retained, expected);
}

#[test]
fn weighted_transparency_pipelines_compile_on_first_use_only() {
    let mut renderer = native_renderer();
    configure(&mut renderer, &json!({"hdr": "auto"}).to_string());
    assert_eq!(counters(&renderer)["pipeline_prepares"], 0);
    let weighted = json!({"hdr": "auto", "transparency": "weighted"}).to_string();
    configure(&mut renderer, &weighted);
    assert_eq!(counters(&renderer)["pipeline_prepares"], 8);
    configure(&mut renderer, &json!({"hdr": "auto"}).to_string());
    configure(&mut renderer, &weighted);
    assert_eq!(counters(&renderer)["pipeline_prepares"], 8);
}

#[test]
fn prewarm_compiles_the_lazy_pipelines_once_and_weighted_transparency_is_refused() {
    let mut renderer = native_renderer();
    assert_eq!(counters(&renderer)["pipeline_prepares"], 0);
    let compiled = renderer.prewarm().expect("prewarm");
    // 18 scene pipelines (including the hardware-culled early-Z opaque pipeline,
    // the outline prepass with and without normals and the three cutout
    // pixel-sprite pipelines among them) and the three outline draws (flat,
    // strength, crease) of the sRGB accumulation, then eight for weighted transparency.
    assert_eq!(compiled, 29);
    assert_eq!(counters(&renderer)["pipeline_prepares"], compiled);
    assert_eq!(renderer.prewarm().expect("second prewarm"), 0);
    assert_eq!(counters(&renderer)["pipeline_prepares"], compiled);

    let pixel =
        json!({"pixel_world_size": 0.03125, "min_internal": [64, 64], "max_internal": [64, 64]});
    let weighted = rejection(
        &mut renderer,
        &json!({"hdr": "off", "transparency": "weighted", "pixel": pixel,
            "post": {"tone_mapping": "none"}}),
    );
    assert!(weighted.contains("rgba8unorm_srgb"), "{weighted}");
    let effects = rejection(
        &mut renderer,
        &json!({"hdr":"off", "pixel":pixel,
            "post":{"tone_mapping":"none", "effects":[{"program":"a".repeat(64)}]}}),
    );
    assert!(effects.contains("Custom post effects"), "{effects}");
    // Tone mapping aces keeps the 8-bit linear scene and its weighted resolve.
    configure(
        &mut renderer,
        &json!({"hdr": "off", "transparency": "weighted", "pixel": pixel}).to_string(),
    );
}
