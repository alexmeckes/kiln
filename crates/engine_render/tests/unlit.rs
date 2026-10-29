#![cfg(feature = "native")]
//! Actual native GPU checks reuse the runtime-rendering procedural triangle.
use engine_core::EngineBuilder;
use engine_render::{CapturedFrame, SceneRenderer};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
const OWNER: &str = "e5000000-0000-4000-8000-000000000001";
fn source() -> Value {
    serde_json::from_str(include_str!(
        "../../../scripts/fixtures/unlit-material.json"
    ))
    .unwrap()
}
fn components(scene: &mut Value) -> &mut Value {
    &mut scene["entities"][OWNER]["components"]
}
fn neutral(scene: &mut Value, shading: &str, hdr: &str) {
    let c = components(scene);
    c["engine.material@1"]["shading"] = json!(shading);
    c["engine.render_pipeline@1"]["hdr"] = json!(hdr);
    c["engine.render_pipeline@1"]["post"] =
        json!({"tone_mapping":"none","exposure":1,"fxaa":false,"bloom":{"enabled":false}});
}
fn encode(v: f64) -> f64 {
    255. * if v <= 0.0031308 {
        12.92 * v
    } else {
        1.055 * v.powf(1. / 2.4) - 0.055
    }
}
fn center(frame: &CapturedFrame) -> [u8; 3] {
    frame.rgba[(96 * 192 + 96) * 4..(96 * 192 + 96) * 4 + 3]
        .try_into()
        .unwrap()
}
fn render(
    renderer: &mut SceneRenderer,
    scene: Value,
    name: &str,
    evidence: &mut Vec<Value>,
) -> CapturedFrame {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(engine_features::FeaturesPlugin).unwrap();
    let engine = builder
        .build(serde_json::from_value(scene).unwrap(), 17)
        .unwrap();
    let checkpoint = engine.checkpoint().unwrap();
    let snapshot = engine.snapshot().unwrap();
    let entities = engine.presentation();
    pollster::block_on(renderer.prepare_scene_render_pipeline(&entities).unwrap()).unwrap();
    renderer.draw_entities(&entities, &[]).unwrap();
    let frame = renderer.capture_rgba().unwrap();
    assert_eq!(engine.checkpoint().unwrap(), checkpoint);
    assert_eq!(engine.snapshot().unwrap(), snapshot);
    assert!(!renderer.pick(&entities, 0.5, 0.5).is_empty());
    let restored = engine.restored_candidate(checkpoint).unwrap();
    renderer
        .draw_entities(&restored.presentation(), &[])
        .unwrap();
    assert_eq!(
        frame.rgba,
        renderer.capture_rgba().unwrap().rgba,
        "Save restoration changes pixels"
    );
    let caps: Value = serde_json::from_str(&renderer.capabilities_json()).unwrap();
    evidence.push(json!({"name":name,"center":center(&frame),"pixel_sha256":frame.pixel_sha256(),"capabilities":caps,"checkpoint_and_snapshot_unchanged":true,"restore_pixels_exact":true}));
    if let Some(path) = std::env::var_os("ENGINE_UNLIT_EVIDENCE") {
        let path = std::path::PathBuf::from(path);
        std::fs::create_dir_all(&path).unwrap();
        std::fs::write(path.join(format!("{name}.png")), frame.png_bytes().unwrap()).unwrap();
    }
    frame
}
#[test]
fn palette_light_independence_explicit_post_and_alpha_contracts() {
    let executable = std::env::current_exe().unwrap();
    let executable_sha256 = format!("{:x}", Sha256::digest(std::fs::read(executable).unwrap()));
    let fixture_sha256 = format!(
        "{:x}",
        Sha256::digest(include_bytes!(
            "../../../scripts/fixtures/unlit-material.json"
        ))
    );
    let mut renderer =
        pollster::block_on(SceneRenderer::create_native_offscreen([192, 192])).unwrap();
    renderer.set_grid(false);
    renderer.set_gizmos(false);
    renderer.set_camera(&json!({"projection":"orthographic","target":[0,0,0],"yaw":0,"pitch":0,"distance":8,"ortho_height":4,"fov_y":0.8,"near":0.05,"far":100}).to_string()).unwrap();
    let mut evidence = Vec::new();
    let omitted = render(&mut renderer, source(), "default-omitted", &mut evidence);
    let mut explicit = source();
    components(&mut explicit)["engine.material@1"]["shading"] = json!("pbr");
    components(&mut explicit)["engine.render_pipeline@1"]["post"] = json!({"tone_mapping":"aces"});
    assert_eq!(
        omitted.rgba,
        render(&mut renderer, explicit, "explicit-defaults", &mut evidence).rgba
    );
    let colors = [
        [0.001, 0.004, 0.01],
        [0.03, 0.18, 0.5],
        [0.8, 0.02, 0.01],
        [0.01, 0.8, 0.02],
        [0.02, 0.01, 0.8],
        [0.2, 0.4, 0.7],
    ];
    for (index, color) in colors.into_iter().enumerate() {
        for hdr in ["required", "off"] {
            let mut scene = source();
            neutral(&mut scene, "unlit", hdr);
            components(&mut scene)["engine.material@1"]["color"] = json!(color);
            let frame = render(
                &mut renderer,
                scene,
                &format!("swatch-{index}-{hdr}"),
                &mut evidence,
            );
            let mut errors = Vec::new();
            for (channel, value) in color.into_iter().enumerate() {
                let linear_error = if hdr == "off" {
                    0.5 / 255.
                } else {
                    (value * 2f64.powi(-10)).max(2f64.powi(-24))
                };
                let bound = (encode((value + linear_error).min(1.)) - encode(value))
                    .max(encode(value) - encode((value - linear_error).max(0.)))
                    + 1.5;
                let error = (f64::from(center(&frame)[channel]) - encode(value)).abs();
                assert!(
                    error <= bound,
                    "{hdr} swatch{index} channel{channel}: {error}>{bound}"
                );
                errors.push(json!({"error":error,"bound":bound}));
            }
            evidence.last_mut().unwrap()["quantization_errors"] = json!(errors);
        }
    }
    let mut unlit_scene = source();
    neutral(&mut unlit_scene, "unlit", "required");
    let unlit = render(&mut renderer, unlit_scene.clone(), "unlit", &mut evidence);
    for shading in ["unlit", "pbr"] {
        let mut scene = source();
        neutral(&mut scene, shading, "required");
        let lit = render(
            &mut renderer,
            scene.clone(),
            &format!("{shading}-lit"),
            &mut evidence,
        );
        let env = &mut components(&mut scene)["engine.render_pipeline@1"]["environment"];
        env["light_color"] = json!([0, 0, 0]);
        env["ambient"] = json!([0, 0, 0]);
        let dark = render(
            &mut renderer,
            scene,
            &format!("{shading}-dark"),
            &mut evidence,
        );
        if shading == "unlit" {
            assert_eq!(lit.rgba, dark.rgba)
        } else {
            assert_ne!(lit.rgba, dark.rgba)
        }
    }
    for name in ["fog", "exposure", "bloom", "aces"] {
        let mut scene = unlit_scene.clone();
        let pipeline = &mut components(&mut scene)["engine.render_pipeline@1"];
        match name {
            "fog" => {
                pipeline["environment"]["fog_density"] = json!(0.15);
                pipeline["environment"]["fog_color"] = json!([1, 0, 0]);
            }
            "exposure" => pipeline["post"]["exposure"] = json!(0.25),
            "bloom" => {
                pipeline["post"]["bloom"] =
                    json!({"enabled":true,"threshold":0,"strength":1,"radius":2})
            }
            _ => pipeline["post"]["tone_mapping"] = json!("aces"),
        };
        assert_ne!(
            unlit.rgba,
            render(&mut renderer, scene, name, &mut evidence).rgba
        );
    }
    for mode in ["opaque", "mask", "blend"] {
        let mut scene = unlit_scene.clone();
        let material = &mut components(&mut scene)["engine.material@1"];
        material["alpha_mode"] = json!(mode);
        material["opacity"] = json!(0.25);
        material["alpha_cutoff"] = json!(0.5);
        let frame = render(
            &mut renderer,
            scene,
            &format!("alpha-{mode}"),
            &mut evidence,
        );
        if mode == "opaque" {
            assert_eq!(frame.rgba, unlit.rgba)
        } else {
            assert_ne!(frame.rgba, unlit.rgba)
        }
    }
    for mode in ["opaque", "mask", "blend"] {
        let mut scene = unlit_scene.clone();
        let material = &mut components(&mut scene)["engine.material@1"];
        material["alpha_mode"] = json!(mode);
        material["opacity"] = json!(0.25);
        material["alpha_cutoff"] = json!(0.5);
        let mut behind = scene["entities"][OWNER].clone();
        behind["components"]
            .as_object_mut()
            .unwrap()
            .remove("engine.render_pipeline@1");
        behind["components"]["engine.transform3d@1"]["translation"] = json!([0, 0, -0.5]);
        behind["components"]["engine.material@1"] =
            json!({"color":[0,1,0],"roughness":0.8,"metallic":0,"shading":"unlit"});
        scene["entities"]["e5000000-0000-4000-8000-000000000002"] = behind;
        let frame = render(
            &mut renderer,
            scene,
            &format!("depth-{mode}"),
            &mut evidence,
        );
        if mode == "opaque" {
            assert_eq!(frame.rgba, unlit.rgba)
        }
        if mode == "mask" {
            assert_eq!(center(&frame), [0, 255, 0])
        }
        if mode == "blend" {
            assert!(center(&frame)[1] > center(&unlit)[1] && center(&frame)[0] < center(&unlit)[0])
        }
    }
    let mut mixed = unlit_scene.clone();
    components(&mut mixed)["engine.render_pipeline@1"]["environment"]["light_color"] =
        json!([0, 0, 0]);
    components(&mut mixed)["engine.render_pipeline@1"]["environment"]["ambient"] = json!([0, 0, 0]);
    let mut foreground = mixed["entities"][OWNER].clone();
    foreground["components"]
        .as_object_mut()
        .unwrap()
        .remove("engine.render_pipeline@1");
    foreground["components"]["engine.material@1"]["shading"] = json!("pbr");
    foreground["components"]["engine.transform3d@1"]["translation"] = json!([0, 0, 0.5]);
    mixed["entities"]["e5000000-0000-4000-8000-000000000002"] = foreground;
    assert_eq!(
        center(&render(
            &mut renderer,
            mixed,
            "mixed-shading",
            &mut evidence
        )),
        [0, 0, 0]
    );
    let cool = include_bytes!("../../../test-assets/environment/cool.png");
    let cool_id = format!("{:x}", Sha256::digest(cool));
    renderer.import_texture(&cool_id, cool).unwrap();
    let mut shape = unlit_scene.clone();
    components(&mut shape)
        .as_object_mut()
        .unwrap()
        .remove("engine.procedural_mesh@1");
    components(&mut shape)["engine.shape@1"] = json!({"kind":"box","color":[1,1,1]});
    let shape_frame = render(&mut renderer, shape.clone(), "shape-unlit", &mut evidence);
    for shading in ["unlit", "pbr"] {
        let mut reference = shape.clone();
        components(&mut reference)["engine.material@1"]["shading"] = json!(shading);
        let basic = render(
            &mut renderer,
            reference.clone(),
            &format!("{shading}-local-reference"),
            &mut evidence,
        );
        let mut occluded = reference.clone();
        components(&mut occluded)["engine.material@1"]["occlusion_texture"] = json!(cool_id);
        components(&mut occluded)["engine.material@1"]["occlusion_strength"] = json!(1);
        let occlusion = render(
            &mut renderer,
            occluded,
            &format!("{shading}-occlusion"),
            &mut evidence,
        );
        reference["entities"]["e5000000-0000-4000-8000-000000000003"] = json!({"label":"Point light","parent":null,"components":{"engine.transform3d@1":{"translation":[0,0,3],"rotation":[0,0,0,1],"scale":[1,1,1]},"engine.light@1":{"kind":"point","color":[1,1,1],"intensity":20,"range":10}}});
        let point = render(
            &mut renderer,
            reference,
            &format!("{shading}-point-light"),
            &mut evidence,
        );
        if shading == "unlit" {
            assert_eq!(basic.rgba, occlusion.rgba);
            assert_eq!(basic.rgba, point.rgba)
        } else {
            assert_ne!(basic.rgba, occlusion.rgba);
            assert_ne!(basic.rgba, point.rgba)
        }
    }
    let c = components(&mut shape);
    c["engine.environment_lighting@1"] = json!({"texture":cool_id,"intensity":8});
    c["engine.lightmap@1"] = json!({"texture":cool_id,"intensity":8});
    c["engine.material@1"]["occlusion_texture"] = json!(cool_id);
    c["engine.material@1"]["occlusion_strength"] = json!(1);
    assert_eq!(
        shape_frame.rgba,
        render(&mut renderer, shape, "shape-lighting-bypass", &mut evidence).rgba
    );
    let mut emissive = unlit_scene.clone();
    components(&mut emissive)["engine.material@1"]["emissive"] = json!([0.2, 0, 0]);
    let emission = render(&mut renderer, emissive, "emission", &mut evidence);
    assert!(center(&emission)[0] > center(&unlit)[0]);
    assert_eq!(center(&emission)[1], center(&unlit)[1]);
    let texture = include_bytes!("../../../test-assets/environment/warm.png");
    let hash = format!("{:x}", Sha256::digest(texture));
    renderer.import_texture(&hash, texture).unwrap();
    let mut textured = unlit_scene.clone();
    components(&mut textured)["engine.material@1"]["color_texture"] = json!(hash);
    let texture_frame = render(&mut renderer, textured.clone(), "textured", &mut evidence);
    assert_ne!(texture_frame.rgba, unlit.rgba);
    components(&mut textured)["engine.render_pipeline@1"]["environment"]["ambient"] =
        json!([0, 0, 0]);
    components(&mut textured)["engine.render_pipeline@1"]["environment"]["light_color"] =
        json!([0, 0, 0]);
    assert_eq!(
        texture_frame.rgba,
        render(&mut renderer, textured, "textured-dark", &mut evidence).rgba
    );
    if let Some(path) = std::env::var_os("ENGINE_UNLIT_EVIDENCE") {
        std::fs::write(std::path::PathBuf::from(path).join("report.json"),serde_json::to_vec_pretty(&json!({"passed":true,"executable_sha256":executable_sha256,"fixture_sha256":fixture_sha256,"cases":evidence,"scope":"Native offscreen GPU pixels. Authored linear factors, sRGB output; error bounds include binary16 or UNORM8 radiance rounding and final output quantization. Draw/checkpoint/save restore exact; no photometry claim."})).unwrap()).unwrap();
    }
}
