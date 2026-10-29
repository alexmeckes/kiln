#![cfg(feature = "native")]
//! Real GPU compensated camera pans; authored state and overlays remain untouched.
use engine_core::EngineBuilder;
use engine_render::{CapturedFrame, SceneRenderer};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
const OWNER: &str = "e5000000-0000-4000-8000-000000000001";
fn fixture() -> Value {
    serde_json::from_str(include_str!(
        "../../../scripts/fixtures/camera-compensation.json"
    ))
    .unwrap()
}
fn pipeline(scene: &mut Value) -> &mut Value {
    &mut scene["entities"][OWNER]["components"]["engine.render_pipeline@1"]
}
fn hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
fn pixel(frame: &CapturedFrame, x: usize, y: usize) -> &[u8] {
    let i = (y * frame.width as usize + x) * 4;
    &frame.rgba[i..i + 4]
}
struct Lab {
    renderer: SceneRenderer,
    reports: Vec<Value>,
    target_y: f32,
    target_z: f32,
    yaw: f32,
    pitch: f32,
    ortho_height: f32,
}
impl Lab {
    fn render(
        &mut self,
        name: &str,
        scene: Value,
        target: f32,
        projection: &str,
        surface: [u32; 2],
        ui: bool,
    ) -> (CapturedFrame, Value) {
        self.renderer.resize(surface[0], surface[1]).unwrap();
        self.renderer.clear_ui_overlay();
        let mut builder = EngineBuilder::new();
        builder.add_plugin(engine_features::FeaturesPlugin).unwrap();
        let engine = builder
            .build(serde_json::from_value(scene).unwrap(), 17)
            .unwrap();
        let saved = engine.checkpoint().unwrap();
        let state = engine.snapshot().unwrap();
        let entities = engine.presentation();
        pollster::block_on(
            self.renderer
                .prepare_scene_render_pipeline(&entities)
                .unwrap(),
        )
        .unwrap();
        self.renderer.set_camera(&json!({"projection":projection,"target":[target,self.target_y,self.target_z],"yaw":self.yaw,"pitch":self.pitch,"distance":8,"ortho_height":self.ortho_height,"fov_y":0.8,"near":0.05,"far":100}).to_string()).unwrap();
        if ui {
            let mut rgba = vec![0; surface[0] as usize * surface[1] as usize * 4];
            for y in 1..21 {
                let i = (y * surface[0] as usize + 1) * 4;
                rgba[i..i + 4].copy_from_slice(&[0, 255, 0, 255]);
            }
            self.renderer
                .set_ui_overlay(surface[0], surface[1], &rgba)
                .unwrap();
            self.renderer.set_ui_overlay_nearest(true);
        }
        self.renderer.draw_entities(&entities, &[]).unwrap();
        let frame = self.renderer.capture_rgba().unwrap();
        let query = if target.abs() > 1000. {
            json!([[target, self.target_y, self.target_z]])
        } else {
            json!([[0, 0, 0]])
        };
        let projected: Value = serde_json::from_str(
            &self
                .renderer
                .project_world_points(&query.to_string())
                .unwrap(),
        )
        .unwrap();
        let x = projected[0][0].as_f64().unwrap() as f32;
        let y = projected[0][1].as_f64().unwrap() as f32;
        let pick = self.renderer.pick(&entities, x, y);
        let ray = self.renderer.pointer_ray(x, y).unwrap();
        assert_eq!(engine.checkpoint().unwrap(), saved);
        assert_eq!(engine.snapshot().unwrap(), state);
        let restored = engine.restored_candidate(saved).unwrap();
        self.renderer
            .draw_entities(&restored.presentation(), &[])
            .unwrap();
        assert_eq!(
            frame.rgba,
            self.renderer.capture_rgba().unwrap().rgba,
            "Save restore changed compensated pixels"
        );
        let caps: Value = serde_json::from_str(&self.renderer.capabilities_json()).unwrap();
        let mapping: Value = serde_json::from_str(&self.renderer.viewport_mapping_json()).unwrap();
        let camera: Value = serde_json::from_str(&self.renderer.camera_json()).unwrap();
        assert_eq!(camera["target"][0], json!(target));
        self.reports.push(json!({"name":name,"target":target,"projection":projection,"pixel_sha256":frame.pixel_sha256(),"camera":camera,"mapping":mapping,"capabilities":caps,"projected":projected,"pick":pick,"ray":ray,"complete_checkpoint_snapshot_unchanged":true,"save_restore_pixels_exact":true}));
        if let Some(path) = std::env::var_os("ENGINE_COMPENSATION_EVIDENCE") {
            let path = std::path::PathBuf::from(path);
            std::fs::create_dir_all(&path).unwrap();
            std::fs::write(path.join(format!("{name}.png")), frame.png_bytes().unwrap()).unwrap();
        }
        (frame, caps)
    }
}
#[test]
fn compensated_pans_guard_edges_queries_defaults_secondary_and_ui() {
    let renderer = pollster::block_on(SceneRenderer::create_native_offscreen([192, 192])).unwrap();
    let mut lab = Lab {
        renderer,
        reports: Vec::new(),
        target_y: 0.,
        target_z: 0.,
        yaw: 0.,
        pitch: 0.,
        ortho_height: 4.,
    };
    lab.renderer.set_grid(false);
    lab.renderer.set_gizmos(false);
    let (origin, origin_caps) =
        lab.render("origin", fixture(), 0., "orthographic", [192, 192], false);
    let background = pixel(&origin, 0, 0).to_vec();
    assert!(background[1] > background[0] && background[1] > background[2]);
    for step in -6i32..=6 {
        let target = step as f32 / 48.;
        let (frame, caps) = lab.render(
            &format!("pan-{step}"),
            fixture(),
            target,
            "orthographic",
            [192, 192],
            false,
        );
        for y in 0..192 {
            for x in 0..192 {
                let sx = x as i32 + step;
                if (0..192).contains(&sx) {
                    assert_eq!(
                        pixel(&frame, x, y),
                        pixel(&origin, sx as usize, y),
                        "Pan{step} must translate exactly one surface pixel per step at{x},{y}"
                    );
                }
            }
        }
        for (x, y) in [(0, 0), (191, 0), (0, 191), (191, 191)] {
            assert_eq!(
                pixel(&frame, x, y),
                background,
                "Overscan exposed an empty edge"
            );
        }
        assert_eq!(
            caps["render_targets"], origin_caps["render_targets"],
            "Camera movement allocated targets"
        );
        let report = lab.reports.last().unwrap();
        assert_eq!(report["mapping"]["internal"], json!([48, 48]));
        assert_eq!(report["mapping"]["target"], json!([52, 52]));
        assert!(
            (report["projected"][0][0].as_f64().unwrap() - (0.5 - f64::from(target) / 4.)).abs()
                < 1e-6
        );
        assert_eq!(report["pick"], OWNER);
        let ray = report["ray"]["origin"].as_array().unwrap();
        assert!(ray[0].as_f64().unwrap().abs() < 1e-5 && ray[1].as_f64().unwrap().abs() < 1e-5);
    }
    for step in -3i32..=3 {
        lab.target_y = step as f32 / 48.;
        let (frame, caps) = lab.render(
            &format!("pan-y-{step}"),
            fixture(),
            0.,
            "orthographic",
            [192, 192],
            false,
        );
        for y in 0..192 {
            let sy = y as i32 - step;
            if (0..192).contains(&sy) {
                for x in 0..192 {
                    assert_eq!(
                        pixel(&frame, x, y),
                        pixel(&origin, x, sy as usize),
                        "Y pan{step} sign/translation"
                    );
                }
            }
        }
        assert_eq!(caps["render_targets"], origin_caps["render_targets"]);
    }
    lab.target_y = 0.;
    lab.yaw = 0.5;
    lab.pitch = 0.3;
    let (rotated, rotated_caps) = lab.render(
        "rotated-origin",
        fixture(),
        0.,
        "orthographic",
        [192, 192],
        false,
    );
    let right = glam::Vec3::new(lab.yaw.cos(), 0., -lab.yaw.sin());
    let up = glam::Vec3::new(
        -lab.yaw.sin() * lab.pitch.sin(),
        lab.pitch.cos(),
        -lab.yaw.cos() * lab.pitch.sin(),
    );
    for (axis, basis) in [("right", right), ("up", up)] {
        for step in [-3, 3] {
            let target = basis * (step as f32 / 48.);
            lab.target_y = target.y;
            lab.target_z = target.z;
            let (frame, caps) = lab.render(
                &format!("rotated-{axis}-{step}"),
                fixture(),
                target.x,
                "orthographic",
                [192, 192],
                false,
            );
            for y in 0..192 {
                for x in 0..192 {
                    let sx = x as i32 + if axis == "right" { step } else { 0 };
                    let sy = y as i32 - if axis == "up" { step } else { 0 };
                    if (0..192).contains(&sx) && (0..192).contains(&sy) {
                        assert_eq!(
                            pixel(&frame, x, y),
                            pixel(&rotated, sx as usize, sy as usize),
                            "Rotated view-plane translation {axis}{step}"
                        );
                    }
                }
            }
            assert_eq!(caps["render_targets"], rotated_caps["render_targets"]);
            let r = lab.reports.last().unwrap();
            assert_eq!(r["pick"], OWNER);
            let vector = |key: &str| {
                glam::Vec3::new(
                    r["ray"][key][0].as_f64().unwrap() as f32,
                    r["ray"][key][1].as_f64().unwrap() as f32,
                    r["ray"][key][2].as_f64().unwrap() as f32,
                )
            };
            assert!(vector("origin").cross(vector("direction")).length() < 1e-4);
        }
    }
    lab.target_y = 0.;
    lab.target_z = 0.;
    lab.yaw = 0.;
    lab.pitch = 0.;
    let mut linear = fixture();
    pipeline(&mut linear)["resolution"]["filter"] = json!("linear");
    let (linear_origin, _) = lab.render(
        "linear-origin",
        linear.clone(),
        0.,
        "orthographic",
        [192, 192],
        false,
    );
    let (linear_pan, _) = lab.render(
        "linear-pan",
        linear,
        1. / 48.,
        "orthographic",
        [192, 192],
        false,
    );
    assert_ne!(
        linear_origin.rgba, origin.rgba,
        "Linear sampling must differ at visible edges"
    );
    for y in 0..192 {
        for x in 0..191 {
            for channel in 0..4 {
                assert!(
                    pixel(&linear_pan, x, y)[channel]
                        .abs_diff(pixel(&linear_origin, x + 1, y)[channel])
                        <= 1,
                    "Linear shifted reference exceeds output8 rounding"
                );
            }
        }
    }
    let mut outlined = fixture();
    pipeline(&mut outlined)["resolution"]["overscan"] = json!(1);
    outlined["entities"][OWNER]["components"]["engine.material@1"]["outline"] =
        json!({"width":2,"color":[1,0,1]});
    let mut outlined_frames = Vec::new();
    let mut outlined_caps = Vec::new();
    for step in [1, 2] {
        let (frame, caps) = lab.render(
            &format!("outlined-guard-step{step}"),
            outlined.clone(),
            step as f32 / 48.,
            "orthographic",
            [192, 192],
            false,
        );
        assert_eq!(lab.reports.last().unwrap()["pick"], OWNER);
        outlined_frames.push(frame);
        outlined_caps.push(caps);
    }
    for y in 0..192 {
        for x in 0..191 {
            assert_eq!(
                pixel(&outlined_frames[1], x, y),
                pixel(&outlined_frames[0], x + 1, y),
                "Outlined guard1 must move exactly one surface pixel across the snap boundary"
            );
        }
    }
    assert_eq!(
        outlined_caps[0]["render_targets"],
        outlined_caps[1]["render_targets"]
    );
    let mut integer = fixture();
    pipeline(&mut integer)["resolution"]["fit"] = json!("integer");
    let (fallback, _) = lab.render(
        "integer-fallback",
        integer,
        1. / 48.,
        "orthographic",
        [36, 32],
        false,
    );
    let r = lab.reports.last().unwrap();
    assert_eq!(r["mapping"]["integer_fallback"], true);
    assert_eq!(r["mapping"]["viewport"], json!([2, 0, 32, 32]));
    assert_eq!(r["pick"], OWNER);
    for (x, y) in [(2, 0), (33, 0), (2, 31), (33, 31)] {
        assert_eq!(pixel(&fallback, x, y), background);
    }
    let mut guard1 = fixture();
    pipeline(&mut guard1)["resolution"]["overscan"] = json!(1);
    let (one_guard, _) = lab.render(
        "one-guard",
        guard1,
        1. / 48.,
        "orthographic",
        [192, 192],
        false,
    );
    let (two_guard, _) = lab.render(
        "two-guard",
        fixture(),
        1. / 48.,
        "orthographic",
        [192, 192],
        false,
    );
    assert_eq!(one_guard.rgba, two_guard.rgba);
    let mut disabled = fixture();
    pipeline(&mut disabled)["resolution"]["subpixel_compensation"] = json!(false);
    let (padded_disabled, _) = lab.render(
        "disabled-padded",
        disabled.clone(),
        0.01,
        "orthographic",
        [192, 192],
        false,
    );
    pipeline(&mut disabled)["resolution"]["overscan"] = json!(0);
    let (zero_guard, _) = lab.render(
        "disabled-zero-guard",
        disabled.clone(),
        0.01,
        "orthographic",
        [192, 192],
        false,
    );
    assert_eq!(padded_disabled.rgba, zero_guard.rgba);
    pipeline(&mut disabled)["resolution"]
        .as_object_mut()
        .unwrap()
        .remove("subpixel_compensation");
    pipeline(&mut disabled)["resolution"]
        .as_object_mut()
        .unwrap()
        .remove("overscan");
    let (omitted, _) = lab.render(
        "omitted-default",
        disabled,
        0.01,
        "orthographic",
        [192, 192],
        false,
    );
    assert_eq!(omitted.rgba, zero_guard.rgba);
    let (perspective, _) = lab.render(
        "perspective-padded",
        fixture(),
        0.013,
        "perspective",
        [192, 192],
        false,
    );
    let mut perspective_off = fixture();
    pipeline(&mut perspective_off)["resolution"]["subpixel_compensation"] = json!(false);
    pipeline(&mut perspective_off)["resolution"]["overscan"] = json!(0);
    let (perspective_zero, _) = lab.render(
        "perspective-zero-guard",
        perspective_off,
        0.013,
        "perspective",
        [192, 192],
        false,
    );
    assert_eq!(
        perspective.rgba, perspective_zero.rgba,
        "Perspective padded central viewport must be a no-op"
    );
    let (_, _) = lab.render(
        "resized",
        fixture(),
        3. / 48.,
        "orthographic",
        [240, 192],
        false,
    );
    let report = lab.reports.last().unwrap();
    assert_eq!(report["mapping"]["viewport"], json!([24, 0, 192, 192]));
    assert_eq!(report["pick"], OWNER);
    assert!(report["ray"]["origin"][0].as_f64().unwrap().abs() < 1e-5);
    let mut secondary = fixture();
    pipeline(&mut secondary)["views"] = json!([{"id":"fixed","size":[48,48],"rect":[0,0,1,1],"opacity":1,"camera":{"projection":"orthographic","target":[0.01,0,0],"yaw":0,"pitch":0,"distance":8,"ortho_height":4,"fov_y":0.8,"near":0.05,"far":100}}]);
    let (secondary_a, _) = lab.render(
        "secondary-origin",
        secondary.clone(),
        0.,
        "orthographic",
        [192, 192],
        false,
    );
    let (secondary_b, _) = lab.render(
        "secondary-panned",
        secondary,
        6. / 48.,
        "orthographic",
        [192, 192],
        false,
    );
    assert_eq!(
        secondary_a.rgba, secondary_b.rgba,
        "Primary compensation moved an authored secondary camera"
    );
    let previous = lab.renderer.capture_rgba().unwrap();
    let previous_caps: Value = serde_json::from_str(&lab.renderer.capabilities_json()).unwrap();
    let mut invalid = fixture();
    pipeline(&mut invalid)["resolution"]["size"] = json!([4096, 4096]);
    pipeline(&mut invalid)["resolution"]["overscan"] = json!(4);
    let mut builder = EngineBuilder::new();
    builder.add_plugin(engine_features::FeaturesPlugin).unwrap();
    let candidate = builder
        .build(serde_json::from_value(invalid).unwrap(), 17)
        .unwrap();
    let rejected = match lab
        .renderer
        .prepare_scene_render_pipeline(&candidate.presentation())
    {
        Err(error) => error,
        Ok(admission) => {
            pollster::block_on(admission).expect_err("Overscanned4096 target budget must reject")
        }
    };
    let after: Value = serde_json::from_str(&lab.renderer.capabilities_json()).unwrap();
    assert_eq!(previous_caps["render_targets"], after["render_targets"]);
    assert_eq!(
        previous_caps["render_pipeline"]["active_target_bytes"],
        after["render_pipeline"]["active_target_bytes"]
    );
    let mut retained_secondary = fixture();
    pipeline(&mut retained_secondary)["views"] = json!([{"id":"fixed","size":[48,48],"rect":[0,0,1,1],"opacity":1,"camera":{"projection":"orthographic","target":[0.01,0,0],"yaw":0,"pitch":0,"distance":8,"ortho_height":4,"fov_y":0.8,"near":0.05,"far":100}}]);
    let (retained, _) = lab.render(
        "budget-rejection-retained",
        retained_secondary,
        6. / 48.,
        "orthographic",
        [192, 192],
        false,
    );
    assert_eq!(previous.rgba, retained.rgba);
    lab.reports.last_mut().unwrap()["rejection"] = json!(rejected);
    lab.ortho_height = 0.11;
    let mut extreme = fixture();
    pipeline(&mut extreme)["resolution"]["size"] = json!([180, 180]);
    lab.render(
        "precision-limit",
        extreme,
        99999.,
        "orthographic",
        [192, 192],
        false,
    );
    lab.ortho_height = 4.;
    let precision = lab.reports.last().unwrap();
    assert_eq!(
        precision["mapping"]["camera_snap"]["reason"],
        "precision_limit"
    );
    assert_eq!(precision["mapping"]["camera_snap"]["applied"], false);
    assert_eq!(
        precision["mapping"]["crop_offset_internal"],
        json!([0.0, 0.0])
    );
    for step in [1, 3] {
        let (frame, _) = lab.render(
            &format!("ui-pan-{step}"),
            fixture(),
            step as f32 / 48.,
            "orthographic",
            [192, 192],
            true,
        );
        for y in 1..21 {
            assert_eq!(pixel(&frame, 1, y), [0, 255, 0, 255]);
            assert_ne!(pixel(&frame, 2, y), [0, 255, 0, 255]);
        }
    }
    if let Some(path) = std::env::var_os("ENGINE_COMPENSATION_EVIDENCE") {
        std::fs::write(std::path::PathBuf::from(path).join("report.json"),serde_json::to_vec_pretty(&json!({"passed":true,"executable_sha256":hash(&std::fs::read(std::env::current_exe().unwrap()).unwrap()),"fixture_sha256":hash(include_bytes!("../../../scripts/fixtures/camera-compensation.json")),"cases":lab.reports,"scope":"Native offscreen GPU exact integer4x surface-pixel translations across positive/negative snap boundaries, overscan coverage, unchanged simulation/checkpoints and restored pixels. UI remains in surface space; secondary and perspective behavior explicit. No performance claim."})).unwrap()).unwrap();
    }
}
