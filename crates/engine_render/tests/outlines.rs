#![cfg(feature = "native")]
//! Real GPU assertions for internal-pixel outlines; no authoring writes or game.
use engine_core::EngineBuilder;
use engine_render::{CapturedFrame, SceneRenderer};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
const OWNER: &str = "e5000000-0000-4000-8000-000000000001";
const OTHER: &str = "e5000000-0000-4000-8000-000000000002";
fn hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
fn fixture() -> Value {
    serde_json::from_str(include_str!(
        "../../../scripts/fixtures/outline-material.json"
    ))
    .unwrap()
}
fn components(scene: &mut Value) -> &mut Value {
    &mut scene["entities"][OWNER]["components"]
}
fn outline(c: &mut Value, width: u8, color: [f32; 3]) {
    c["engine.material@1"]["outline"] = json!({"color":color,"width":width});
}
fn pixel(frame: &CapturedFrame, x: usize, y: usize) -> &[u8] {
    let index = (y * frame.width as usize + x) * 4;
    &frame.rgba[index..index + 4]
}
fn bounds(frame: &CapturedFrame) -> (usize, usize) {
    let xs: Vec<_> = (0..frame.width as usize)
        .filter(|&x| pixel(frame, x, 96)[..3].iter().any(|v| *v != 0))
        .collect();
    (*xs.first().unwrap(), *xs.last().unwrap())
}
fn dilation_oracle(source: &CapturedFrame, actual: &CapturedFrame, radius: usize) {
    let mask: Vec<_> = (0..4096)
        .map(|index| {
            pixel(source, (index % 64) * 3 + 1, (index / 64) * 3 + 1)[..3]
                .iter()
                .any(|v| *v != 0)
        })
        .collect();
    for y in 0..64usize {
        for x in 0..64usize {
            let ring = !mask[y * 64 + x]
                && (0..64usize).any(|sy| {
                    sy.abs_diff(y) <= radius
                        && (0..64usize).any(|sx| sx.abs_diff(x) <= radius && mask[sy * 64 + sx])
                });
            for dy in 0..3 {
                for dx in 0..3 {
                    let expected = if ring {
                        [255, 0, 255, 255].as_slice()
                    } else {
                        pixel(source, x * 3 + dx, y * 3 + dy)
                    };
                    assert_eq!(
                        pixel(actual, x * 3 + dx, y * 3 + dy),
                        expected,
                        "Chebyshev oracle radius{radius} at{x},{y}"
                    );
                }
            }
        }
    }
}
fn occlude(scene: &mut Value) {
    let mut other = scene["entities"][OWNER].clone();
    other["components"]
        .as_object_mut()
        .unwrap()
        .remove("engine.render_pipeline@1");
    other["components"]["engine.transform3d@1"]["translation"] = json!([0.75, 0, 0.5]);
    other["components"]["engine.transform3d@1"]["scale"] = json!([1, 1, 0.1]);
    other["components"]["engine.material@1"] =
        json!({"color":[0.1,0.1,0.8],"roughness":0.8,"metallic":0,"shading":"unlit"});
    scene["entities"][OTHER] = other;
}
struct Lab {
    renderer: SceneRenderer,
    reports: Vec<Value>,
}
impl Lab {
    fn draw(&mut self, name: &str, scene: Value, instances: bool) -> (CapturedFrame, Value) {
        self.renderer.set_camera(&json!({"projection":"orthographic","target":[0,0,0],"yaw":if instances{0.5}else{0.},"pitch":if instances{0.3}else{0.},"distance":8,"ortho_height":4,"fov_y":0.8,"near":0.05,"far":100}).to_string()).unwrap();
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
        self.renderer.draw_entities(&entities, &[]).unwrap();
        let frame = self.renderer.capture_rgba().unwrap();
        assert_eq!(engine.checkpoint().unwrap(), saved);
        assert_eq!(engine.snapshot().unwrap(), state);
        let pick = self.renderer.pick(&entities, 0.5, 0.5);
        let ray = self.renderer.pointer_ray(0.5, 0.5).unwrap();
        let outside_pick = self.renderer.pick(&entities, 47.5 / 192., 0.5);
        let restored = engine.restored_candidate(saved).unwrap();
        self.renderer
            .draw_entities(&restored.presentation(), &[])
            .unwrap();
        assert_eq!(frame.rgba, self.renderer.capture_rgba().unwrap().rgba);
        let caps: Value = serde_json::from_str(&self.renderer.capabilities_json()).unwrap();
        self.reports.push(json!({"name":name,"pixel_sha256":frame.pixel_sha256(),"capabilities":caps,"pick":pick,"ray":ray,"outside_pick":outside_pick,"complete_checkpoint_snapshot_unchanged":true,"save_restore_pixels_exact":true}));
        if let Some(path) = std::env::var_os("ENGINE_OUTLINE_EVIDENCE") {
            let path = std::path::PathBuf::from(path);
            std::fs::create_dir_all(&path).unwrap();
            std::fs::write(path.join(format!("{name}.png")), frame.png_bytes().unwrap()).unwrap();
        }
        (frame, caps)
    }
}
#[test]
fn widths_depth_mask_blend_instance_policies_and_save() {
    let renderer = pollster::block_on(SceneRenderer::create_native_offscreen([192, 192])).unwrap();
    let mut lab = Lab {
        renderer,
        reports: Vec::new(),
    };
    lab.renderer.set_grid(false);
    lab.renderer.set_gizmos(false);
    let (plain, plain_caps) = lab.draw("plain", fixture(), false);
    let (left, right) = bounds(&plain);
    let mut allocation_count = None;
    for width in [1, 2, 4] {
        let mut scene = fixture();
        outline(components(&mut scene), width, [1., 0., 1.]);
        let (edged, caps) = lab.draw(&format!("width-{width}"), scene, false);
        dilation_oracle(&plain, &edged, usize::from(width));
        assert_eq!(
            bounds(&edged),
            (
                left - usize::from(width) * 3,
                right + usize::from(width) * 3
            )
        );
        for x in left..=right {
            assert_eq!(
                pixel(&edged, x, 96),
                pixel(&plain, x, 96),
                "Outline changed interior"
            );
        }
        for x in left - usize::from(width) * 3..left {
            assert_eq!(pixel(&edged, x, 96), [255, 0, 255, 255]);
        }
        assert_eq!(lab.reports.last().unwrap()["outside_pick"], "");
        assert_eq!(lab.reports.last().unwrap()["pick"], OWNER);
        assert!(
            caps["render_pipeline"]["active_target_bytes"]
                .as_u64()
                .unwrap()
                > plain_caps["render_pipeline"]["active_target_bytes"]
                    .as_u64()
                    .unwrap()
        );
        let count = caps["render_targets"]["target_allocations"]
            .as_u64()
            .unwrap();
        assert_eq!(
            *allocation_count.get_or_insert(count),
            count,
            "Style changed target allocation"
        );
    }
    // Raw presentation admission must count owners before staging GPU resources.
    let previous = lab.renderer.capture_rgba().unwrap();
    let previous_caps: Value = serde_json::from_str(&lab.renderer.capabilities_json()).unwrap();
    let mut valid = fixture();
    outline(components(&mut valid), 4, [1., 0., 1.]);
    let mut builder = EngineBuilder::new();
    builder.add_plugin(engine_features::FeaturesPlugin).unwrap();
    let engine = builder
        .build(serde_json::from_value(valid.clone()).unwrap(), 17)
        .unwrap();
    let reference = engine.presentation();
    let candidate: Vec<_> = (0..513)
        .map(|index| {
            let mut entity = reference[0].clone();
            entity.id = format!("e5000000-0000-4000-8000-{index:012}");
            if index > 0 {
                entity.render_pipeline = None;
            }
            entity
        })
        .collect();
    let rejected = match lab.renderer.prepare_scene_render_pipeline(&candidate) {
        Err(message) => message,
        Ok(admission) => {
            pollster::block_on(admission).expect_err("513 outlined owners must reject")
        }
    };
    assert!(rejected.contains("512"), "Wrong rejection: {rejected}");
    let after: Value = serde_json::from_str(&lab.renderer.capabilities_json()).unwrap();
    assert_eq!(previous_caps["render_targets"], after["render_targets"]);
    assert_eq!(
        previous_caps["render_pipeline"]["active_target_bytes"],
        after["render_pipeline"]["active_target_bytes"]
    );
    let (retained, _) = lab.draw("budget-rejection-retained", valid, false);
    assert_eq!(previous.rgba, retained.rgba);
    lab.reports.last_mut().unwrap()["rejected_outlined_owners"] = json!(513);
    lab.reports.last_mut().unwrap()["rejection"] = json!(rejected);
    let mut scene = fixture();
    occlude(&mut scene);
    let (occluded, _) = lab.draw("occluded-plain", scene.clone(), false);
    outline(components(&mut scene), 4, [1., 0., 1.]);
    let (edged, _) = lab.draw("occluded-edge", scene, false);
    for y in 84..108 {
        for x in 120..144 {
            assert_eq!(
                pixel(&edged, x, y),
                pixel(&occluded, x, y),
                "Outline leaked through opaque occluder"
            );
        }
    }
    // A transparent foreground must compose over the outline, for both solvers.
    assert_eq!(
        pixel(&previous, 150, 96),
        [255, 0, 255, 255],
        "Reference ROI must be outline-only"
    );
    assert!(
        pixel(&occluded, 150, 96)[2] > 200,
        "Reference ROI must lie inside the foreground face"
    );
    for mode in ["sorted", "weighted"] {
        let mut scene = fixture();
        occlude(&mut scene);
        outline(components(&mut scene), 4, [1., 0., 1.]);
        components(&mut scene)["engine.render_pipeline@1"]["transparency"] = json!(mode);
        let material = &mut scene["entities"][OTHER]["components"]["engine.material@1"];
        material["alpha_mode"] = json!("blend");
        material["opacity"] = json!(0.5);
        let (frame, _) = lab.draw(&format!("foreground-blend-{mode}"), scene, false);
        let actual = pixel(&frame, 150, 96);
        let errors:Vec<_>=[0.55f64,0.05,0.9].into_iter().enumerate().map(|(channel,value)|{let expected=255.*if value<=0.0031308{12.92*value}else{1.055*value.powf(1./2.4)-0.055};let error=(f64::from(actual[channel])-expected).abs();assert!(error<=1.6,"{mode} foreground blend channel{channel}: {} vs {expected}",actual[channel]);json!({"actual":actual[channel],"expected":expected,"error":error,"format_bound":1.6})}).collect();
        lab.reports.last_mut().unwrap()["foreground_over_outline_errors"] = json!(errors);
    }
    let mut scene = fixture();
    occlude(&mut scene);
    outline(components(&mut scene), 2, [1., 0., 1.]);
    scene["entities"][OTHER]["components"]["engine.material@1"]["color"] = json!([0.2, 0.4, 0.7]);
    outline(&mut scene["entities"][OTHER]["components"], 2, [0., 1., 1.]);
    let (overlap, _) = lab.draw("overlapping-styles", scene, false);
    for expected in [[255, 0, 255, 255], [0, 255, 255, 255]] {
        assert!(
            overlap.rgba.as_chunks::<4>().0.contains(&expected),
            "Missing per-owner outline color"
        );
    }
    let cutout = include_bytes!("../../../scripts/fixtures/outline-cutout.png");
    let cutout_id = hash(cutout);
    lab.renderer.import_texture(&cutout_id, cutout).unwrap();
    for mode in ["mask", "blend"] {
        let mut scene = fixture();
        let m = &mut components(&mut scene)["engine.material@1"];
        m["color_texture"] = json!(cutout_id);
        m["alpha_mode"] = json!(mode);
        m["alpha_cutoff"] = json!(0.5);
        m["opacity"] = json!(if mode == "blend" { 0.4 } else { 1. });
        let (plain, _) = lab.draw(&format!("{mode}-plain"), scene.clone(), false);
        outline(components(&mut scene), 2, [1., 0., 1.]);
        let (edged, _) = lab.draw(&format!("{mode}-outline"), scene, false);
        if mode == "blend" {
            assert_eq!(plain.rgba, edged.rgba, "Blend style must remain dormant");
        } else {
            assert_ne!(plain.rgba, edged.rgba);
            dilation_oracle(&plain, &edged, 2);
            assert_eq!(
                pixel(&edged, 96, 96),
                pixel(&plain, 96, 96),
                "Mask hole center was filled"
            );
        }
        assert_eq!(lab.reports.last().unwrap()["pick"], OWNER);
    }
    let mut scene = fixture();
    occlude(&mut scene);
    let material = &mut scene["entities"][OTHER]["components"]["engine.material@1"];
    material["alpha_mode"] = json!("mask");
    material["alpha_cutoff"] = json!(0.5);
    material["color_texture"] = json!(cutout_id);
    let (masked_occluder, _) = lab.draw("masked-occluder-plain", scene.clone(), false);
    outline(components(&mut scene), 4, [1., 0., 1.]);
    let (masked_edge, _) = lab.draw("masked-occluder-edge", scene, false);
    for y in 76..80 {
        for x in 144..150 {
            assert!(
                pixel(&masked_occluder, x, y)[2] > 100,
                "Masked reference ROI must contain opaque foreground"
            );
            assert_eq!(
                pixel(&masked_edge, x, y),
                pixel(&masked_occluder, x, y),
                "Outline leaked through masked opaque fragment"
            );
        }
    }
    let mesh = include_bytes!("../../../test-assets/instances/cube.glb");
    lab.renderer.import_glb(&hash(mesh), mesh).unwrap();
    let table = include_bytes!("../../../test-assets/instances/pile.instances");
    lab.renderer
        .import_instance_table(&hash(table), table)
        .unwrap();
    let source: Value = serde_json::from_str(include_str!(
        "../../../test-assets/instances/instances.scene.json"
    ))
    .unwrap();
    let iid = source["entities"]
        .as_object()
        .unwrap()
        .keys()
        .next()
        .unwrap()
        .clone();
    let variant = |mode: &str, width: u8, color: [f32; 3]| {
        let mut scene = source.clone();
        let c = &mut scene["entities"][&iid]["components"];
        c["engine.render_pipeline@1"] =
            components(&mut fixture())["engine.render_pipeline@1"].clone();
        c["engine.material@1"] =
            json!({"color":[0.2,0.4,0.7],"roughness":0.8,"metallic":0,"shading":"unlit"});
        if width > 0 {
            outline(c, width, color);
        }
        c["engine.instance_set@1"]["outline_ids"] = json!(mode);
        scene
    };
    let (instance_plain, _) = lab.draw(
        "instances-plain",
        variant("instance", 0, [1., 0., 1.]),
        true,
    );
    let (one, one_caps) = lab.draw(
        "instances-width1",
        variant("instance", 1, [1., 0., 1.]),
        true,
    );
    let (two, two_caps) = lab.draw(
        "instances-width2-style",
        variant("instance", 2, [0., 1., 1.]),
        true,
    );
    assert_ne!(one.rgba, instance_plain.rgba);
    assert_ne!(one.rgba, two.rgba);
    assert_eq!(
        one_caps["instance_set_uploads"],
        two_caps["instance_set_uploads"]
    );
    assert_eq!(two_caps["mesh_batches"]["draw_batches"], 1);
    let (entity, _) = lab.draw("instances-entity", variant("entity", 2, [0., 1., 1.]), true);
    assert_ne!(entity.rgba, two.rgba);
    let (none, _) = lab.draw("instances-none", variant("none", 2, [1., 0., 1.]), true);
    assert_eq!(none.rgba, instance_plain.rgba);
    lab.renderer.resize(256, 192).unwrap();
    let (resized_plain, _) = lab.draw("resized-plain", fixture(), false);
    let mut scene = fixture();
    outline(components(&mut scene), 2, [1., 0., 1.]);
    let (resized, caps) = lab.draw("resized-low-resolution", scene, false);
    let resized_bounds = bounds(&resized_plain);
    assert_eq!(
        bounds(&resized),
        (resized_bounds.0 - 8, resized_bounds.1 + 8)
    );
    assert_eq!(
        caps["render_pipeline"]["resolved_resolution"]["internal"],
        json!([64, 64])
    );
    // Compare view grids at matched filtering: additional views compose linearly.
    lab.renderer.resize(64, 64).unwrap();
    let mut scene = fixture();
    outline(components(&mut scene), 1, [1., 0., 1.]);
    let (primary64, _) = lab.draw("primary64-grid", scene.clone(), false);
    let view = |size: u32| json!({"id":"proof","size":[size,size],"rect":[0,0,1,1],"opacity":1,"camera":{"projection":"orthographic","target":[0,0,0],"yaw":0,"pitch":0,"distance":8,"ortho_height":4,"fov_y":0.8,"near":0.05,"far":100}});
    components(&mut scene)["engine.render_pipeline@1"]["views"] = json!([view(64)]);
    let (secondary64, _) = lab.draw("secondary64-grid", scene.clone(), false);
    assert_eq!(
        primary64.rgba, secondary64.rgba,
        "Secondary64 must share primary64 outline raster at 1:1 composition"
    );
    let mut primary32_scene = fixture();
    outline(components(&mut primary32_scene), 1, [1., 0., 1.]);
    components(&mut primary32_scene)["engine.render_pipeline@1"]["resolution"] =
        json!({"size":[32,32],"filter":"linear"});
    let (primary32, _) = lab.draw("primary32-linear", primary32_scene, false);
    components(&mut scene)["engine.render_pipeline@1"]["views"] = json!([view(32)]);
    let (secondary32, _) = lab.draw("secondary32-linear", scene, false);
    assert_eq!(
        primary32.rgba, secondary32.rgba,
        "Secondary32 must use its own outline pixel grid with matched linear composition"
    );
    if let Some(path) = std::env::var_os("ENGINE_OUTLINE_EVIDENCE") {
        std::fs::write(std::path::PathBuf::from(path).join("report.json"),serde_json::to_vec_pretty(&json!({"passed":true,"fixture_sha256":hash(include_bytes!("../../../scripts/fixtures/outline-material.json")),"executable_sha256":hash(&std::fs::read(std::env::current_exe().unwrap()).unwrap()),"cases":lab.reports,"scope":"Native GPU outward square-radius outlines measured in internal pixels. Complete unchanged checkpoints/snapshots, exact restored pixels, depth occlusion and geometric picking. No image-quality/performance claim."})).unwrap()).unwrap();
    }
}

/// sRGB byte to the linear value an outline style carries.
fn linear(byte: u8) -> f32 {
    let c = f32::from(byte) / 255.;
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

/// Palette-exact pixel scene (EI-284): `Rgba8UnormSrgb` accumulation with `hdr: off` and
/// `tone_mapping: none`. The outline pipeline must target that format, and its pixels must be
/// the sRGB byte triple of the style colour; `hdr: auto` accumulates in float and must agree.
#[test]
fn palette_exact_pixel_scene_outlines_equal_the_srgb_bytes_with_and_without_hdr() {
    // A colour of test-assets/pixel-art/palette/palette48.json.
    let bytes = [0xf1u8, 0x2b, 0xea];
    let mut frames = Vec::new();
    for hdr in ["off", "auto"] {
        let renderer =
            pollster::block_on(SceneRenderer::create_native_offscreen([256, 256])).unwrap();
        let mut lab = Lab {
            renderer,
            reports: Vec::new(),
        };
        lab.renderer.set_grid(false);
        lab.renderer.set_gizmos(false);
        let mut scene = fixture();
        outline(components(&mut scene), 1, bytes.map(linear));
        let pipeline = &mut components(&mut scene)["engine.render_pipeline@1"];
        pipeline.as_object_mut().unwrap().remove("resolution");
        pipeline["hdr"] = json!(hdr);
        pipeline["pixel"] =
            json!({"pixel_world_size":0.0625,"min_internal":[64,64],"max_internal":[64,64]});
        let (frame, caps) = lab.draw(&format!("palette-exact-hdr-{hdr}"), scene, false);
        assert_eq!(
            caps["tone"]["accumulation"],
            if hdr == "off" {
                "rgba8unorm_srgb"
            } else {
                "rgba16float"
            }
        );
        // k = 4: the 2 m box spans 32 internal pixels (surface x 64..192) and the one-pixel
        // outline the four surface columns on each side.
        let row = 128;
        for x in 60..64 {
            assert_eq!(
                pixel(&frame, x, row)[..3],
                bytes,
                "hdr {hdr} left outline x{x}"
            );
            assert_eq!(
                pixel(&frame, x + 132, row)[..3],
                bytes,
                "hdr {hdr} right outline x{x}"
            );
        }
        assert_ne!(
            pixel(&frame, 59, row)[..3],
            bytes,
            "hdr {hdr}: outline wider than one pixel"
        );
        frames.push(frame);
    }
    assert_eq!(
        frames[0].rgba, frames[1].rgba,
        "hdr auto must give the same bytes as the sRGB scene"
    );
}

/// The strength style multiplies the linear scene colour (`DstColor x Src`) in every
/// accumulation format: `Rgba8Unorm`, `Rgba16Float` and the palette-exact `Rgba8UnormSrgb`.
/// A strength of 1 leaves the frame untouched and 0 draws black.
#[test]
fn strength_multiplies_the_scene_colour_in_every_accumulation_format() {
    fn srgb(linear: f64) -> u8 {
        let c = linear.clamp(0., 1.);
        let encoded = if c <= 0.0031308 {
            c * 12.92
        } else {
            1.055 * c.powf(1. / 2.4) - 0.055
        };
        (encoded * 255.).round() as u8
    }
    for (name, hdr, pixel, format) in [
        ("ldr", "off", false, "rgba8unorm"),
        ("hdr", "required", false, "rgba16float"),
        ("srgb", "off", true, "rgba8unorm_srgb"),
    ] {
        let renderer =
            pollster::block_on(SceneRenderer::create_native_offscreen([192, 192])).unwrap();
        let mut lab = Lab {
            renderer,
            reports: Vec::new(),
        };
        lab.renderer.set_grid(false);
        lab.renderer.set_gizmos(false);
        let scene = |strength: Option<f64>| {
            let mut scene = fixture();
            let c = components(&mut scene);
            if let Some(strength) = strength {
                c["engine.material@1"]["outline"] = json!({"strength": strength, "width": 1});
            }
            let pipeline = &mut c["engine.render_pipeline@1"];
            pipeline["hdr"] = json!(hdr);
            pipeline["environment"]["clear_color"] = json!([0.8, 0.8, 0.8]);
            if pixel {
                pipeline.as_object_mut().unwrap().remove("resolution");
                pipeline["pixel"] = json!({"pixel_world_size":0.0625,"min_internal":[64,64],"max_internal":[64,64]});
            }
            scene
        };
        let (plain, caps) = lab.draw(&format!("{name}-plain"), scene(None), false);
        assert_eq!(caps["tone"]["accumulation"], format);
        let (unit, _) = lab.draw(&format!("{name}-unit"), scene(Some(1.)), false);
        assert_eq!(unit.rgba, plain.rgba, "{name}: strength 1 draws nothing");
        for strength in [0.5, 0.] {
            let (frame, _) = lab.draw(&format!("{name}-{strength}"), scene(Some(strength)), false);
            let differing: Vec<_> = (0..frame.rgba.len() / 4)
                .filter(|at| frame.rgba[at * 4..at * 4 + 3] != plain.rgba[at * 4..at * 4 + 3])
                .collect();
            assert!(!differing.is_empty(), "{name} strength {strength}: no edge");
            for at in differing {
                let dst = &plain.rgba[at * 4..at * 4 + 3];
                for (channel, byte) in dst.iter().enumerate() {
                    let want = srgb(f64::from(linear(*byte)) * strength);
                    let got = frame.rgba[at * 4 + channel];
                    assert!(
                        want.abs_diff(got) <= if pixel { 1 } else { 3 },
                        "{name} strength {strength} pixel {at}: {got} for {want}"
                    );
                }
            }
        }
    }
}
