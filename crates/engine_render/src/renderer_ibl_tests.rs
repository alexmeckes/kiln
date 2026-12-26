use super::*;

#[test]
fn brdf_lut_has_grazing_fresnel_bias_and_conserves_energy() {
    let size = 32u32;
    let lut_a = generate_brdf_lut_rgba8(size);
    let lut_b = generate_brdf_lut_rgba8(size);
    assert_eq!(lut_a, lut_b, "BRDF LUT generation must be deterministic");
    assert_eq!(lut_a.len(), (size * size * 4) as usize);

    let sample = |x: u32, y: u32| -> (f32, f32) {
        let idx = ((y * size + x) * 4) as usize;
        assert_eq!(lut_a[idx + 2], 0);
        assert_eq!(lut_a[idx + 3], 255);
        (
            f32::from(lut_a[idx]) / 255.0,
            f32::from(lut_a[idx + 1]) / 255.0,
        )
    };

    for y in 0..size {
        for x in 0..size {
            let (scale, bias) = sample(x, y);
            assert!(
                scale + bias <= 1.05,
                "energy conservation violated at ({x},{y}): scale={scale}, bias={bias}"
            );
        }
    }

    // Smooth straight-on (NoV near 1, roughness near 0): high scale, low bias.
    let (front_scale, front_bias) = sample(size - 1, 0);
    assert!(
        front_scale > 0.90 && front_bias < 0.05,
        "smooth front-on expected scale>0.90 & bias<0.05, got ({front_scale}, {front_bias})"
    );

    // Smooth grazing (NoV near 0, roughness near 0): elevated Fresnel bias.
    let (grazing_scale, grazing_bias) = sample(0, 0);
    assert!(
        grazing_bias > front_bias + 0.45 && grazing_scale < front_scale,
        "smooth grazing expected strong Fresnel bias: grazing=({grazing_scale},{grazing_bias}), front=({front_scale},{front_bias})"
    );
}

#[test]
fn ggx_prefilter_conserves_constant_energy_and_blurs_monotonically() {
    // 1. Constant HDR radiance must stay energy-conserving across every mip.
    let constant = HdrImage {
        width: 32,
        height: 16,
        rgb: vec![[6.0, 3.0, 1.5]; 32 * 16],
    };
    let prefiltered_const = prefilter_ggx_equirect(&constant);
    assert_eq!(prefiltered_const.levels.len(), 6);
    for (mip_idx, mip) in prefiltered_const.levels.iter().enumerate() {
        for px in &mip.rgb {
            assert!(
                (px[0] - 6.0).abs() < 0.05
                    && (px[1] - 3.0).abs() < 0.05
                    && (px[2] - 1.5).abs() < 0.05,
                "constant HDR energy drifted at mip {mip_idx}: {px:?}"
            );
        }
    }

    // 2. Bright HDR polar sun cap on dark sky: mip 0 is sharpest (highest peak & variance),
    // higher mips smooth monotonically down to the isotropic 1x1 spherical mean.
    let w = 64u32;
    let h = 32u32;
    let mut sky = vec![[0.05f32, 0.05, 0.1]; (w * h) as usize];
    for y in 0..6 {
        for x in 0..w {
            sky[(y * w + x) as usize] = [40.0, 32.0, 20.0];
        }
    }
    let sun_hdr = HdrImage {
        width: w,
        height: h,
        rgb: sky,
    };
    let prefiltered_sun = prefilter_ggx_equirect(&sun_hdr);
    let peaks: Vec<f32> = prefiltered_sun
        .levels
        .iter()
        .map(|mip| mip.rgb.iter().map(|c| c[0]).fold(0.0f32, f32::max))
        .collect();
    let variances: Vec<f32> = prefiltered_sun
        .levels
        .iter()
        .map(|mip| {
            let n = mip.rgb.len() as f32;
            let mean = mip.rgb.iter().map(|c| c[0]).sum::<f32>() / n;
            mip.rgb
                .iter()
                .map(|c| {
                    let d = c[0] - mean;
                    d * d
                })
                .sum::<f32>()
                / n
        })
        .collect();
    assert!(
        (peaks[0] - 40.0).abs() < 1e-3,
        "mip 0 must preserve exact crisp sun peak: {}",
        peaks[0]
    );
    // Across every directional multi-row mip (64x32 -> 32x16 -> 16x8 -> 8x4 -> 4x2),
    // peak radiance and spatial variance decrease monotonically with roughness.
    for i in 1..(peaks.len() - 2) {
        assert!(
            peaks[i] < peaks[i - 1] + 0.05,
            "prefiltered peaks must decrease monotonically across directional mips: {peaks:?}"
        );
        assert!(
            variances[i] <= variances[i - 1] + 1e-3,
            "prefiltered spatial variance must decrease monotonically: {variances:?}"
        );
    }
    let mean_1x1 = prefiltered_sun.levels.last().unwrap().rgb[0][0];
    let expected_mean = sphere_mean_radiance(&sun_hdr)[0];
    assert!(
        (mean_1x1 - expected_mean).abs() < 1e-4 && mean_1x1 > 1.0 && mean_1x1 < peaks[0] * 0.25,
        "1x1 mip must match isotropic spherical mean: got {mean_1x1}, expected {expected_mean}"
    );

    // RGBM round-trip check
    let range = prefiltered_sun.peak_radiance().clamp(1.0, 1024.0);
    let rgbm = prefiltered_sun.to_rgbm_rgba8_mips(range);
    let (_, _, ref base_bytes) = rgbm[0];
    let sun_idx = ((2 * w + 10) * 4) as usize;
    let decoded_r = (f32::from(base_bytes[sun_idx]) / 255.0)
        * (f32::from(base_bytes[sun_idx + 3]) / 255.0)
        * range;
    assert!(
        (decoded_r - 40.0).abs() < 0.5,
        "RGBM encode/decode must preserve HDR radiance: got {decoded_r}"
    );
}

#[test]
fn arena_wgsl_with_ibl_translucency_transmission_translates_to_webgl2_glsl_es_300() {
    let default = engine_assets::default_surface_program_wgsl();
    const FALLBACKS: &str = concat!(
        "@group(2) @binding(12) var _engine_program_texture_0: texture_2d<f32>;\n",
        "@group(2) @binding(13) var _engine_program_sampler_0: sampler;\n",
        "@group(2) @binding(14) var _engine_program_texture_1: texture_2d<f32>;\n",
        "@group(2) @binding(15) var _engine_program_sampler_1: sampler;\n",
        "@group(2) @binding(16) var _engine_program_texture_2: texture_2d<f32>;\n",
        "@group(2) @binding(17) var _engine_program_sampler_2: sampler;\n",
        "@group(2) @binding(18) var _engine_program_texture_3: texture_2d<f32>;\n",
        "@group(2) @binding(19) var _engine_program_sampler_3: sampler;\n",
        "fn _engine_finite(value:f32, fallback:f32, low:f32, high:f32)->f32 { return select(fallback,clamp(value,low,high),value==value && abs(value)<=1e20); }\n",
        "fn _engine_radiance_channel(value:f32)->f32 { return select(0.,clamp(value,0.,65504.),value==value); }\n",
        "fn _engine_radiance(value:vec3<f32>)->vec3<f32> { return vec3<f32>(_engine_radiance_channel(value.r),_engine_radiance_channel(value.g),_engine_radiance_channel(value.b)); }\n",
        "fn _engine_material(input:MaterialInput)->MaterialOutput { return material_default(input); }\n",
        include_str!("oit-output.wgsl"),
    );
    let mut source = include_str!("arena.wgsl").replace(
        "// ENGINE_MATERIAL_PROGRAM",
        &format!("{default}\n{FALLBACKS}"),
    );
    source.push_str(include_str!("toon.wgsl"));
    source.push('\n');
    source.push_str(include_str!("outline_prepass.wgsl"));

    let module = naga::front::wgsl::parse_str(&source)
        .unwrap_or_else(|e| panic!("{}", e.emit_to_string(&source)));
    let info = naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::empty(),
    )
    .validate(&module)
    .expect("arena.wgsl must pass naga validation");

    for entry in &module.entry_points {
        let mut glsl = String::new();
        let options = naga::back::glsl::Options {
            version: naga::back::glsl::Version::Embedded {
                version: 300,
                is_webgl: true,
            },
            writer_flags: naga::back::glsl::WriterFlags::ADJUST_COORDINATE_SPACE,
            binding_map: Default::default(),
            zero_initialize_workgroup_memory: true,
        };
        let pipeline = naga::back::glsl::PipelineOptions {
            shader_stage: entry.stage,
            entry_point: entry.name.clone(),
            multiview: None,
        };
        let mut writer = naga::back::glsl::Writer::new(
            &mut glsl,
            &module,
            &info,
            &options,
            &pipeline,
            naga::proc::BoundsCheckPolicies::default(),
        )
        .expect("naga GLSL ES 300 writer init");
        writer.write().expect("naga GLSL ES 300 translation");
        assert!(
            !glsl.is_empty(),
            "GLSL ES 300 output for {} must be non-empty",
            entry.name
        );
    }
}

#[test]
fn ibl_prefilter_wgsl_validates_with_strict_naga_caps() {
    let module = naga::front::wgsl::parse_str(IBL_PREFILTER_WGSL)
        .unwrap_or_else(|e| panic!("{}", e.emit_to_string(IBL_PREFILTER_WGSL)));
    let _info = naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::empty(),
    )
    .validate(&module)
    .expect("ibl_prefilter.wgsl must validate under strict WebGPU 1.0 capabilities");
    let names: Vec<&str> = module
        .entry_points
        .iter()
        .map(|e| e.name.as_str())
        .collect();
    assert!(names.contains(&"blit_linear_mip"));
    assert!(names.contains(&"prefilter_ggx_mip"));
    assert!(names.contains(&"integrate_sh_64x32"));
}

#[cfg(all(feature = "native", not(target_arch = "wasm32")))]
mod gpu_tests {
    use crate::SceneRenderer;
    use engine_assets::hdr::{HdrImage, encode_hdr_uncompressed};
    use engine_core::RenderEntity;
    use serde_json::json;

    fn sha256_hex(bytes: &[u8]) -> String {
        use sha2::Digest;
        let digest = sha2::Sha256::digest(bytes);
        let mut out = String::with_capacity(64);
        for byte in digest {
            out.push_str(&format!("{byte:02x}"));
        }
        out
    }

    fn luma_at(frame: &crate::CapturedFrame, x: usize, y: usize) -> f32 {
        let idx = (y * frame.width as usize + x) * 4;
        0.2126 * f32::from(frame.rgba[idx])
            + 0.7152 * f32::from(frame.rgba[idx + 1])
            + 0.0722 * f32::from(frame.rgba[idx + 2])
    }

    fn mean_sphere_luma(frame: &crate::CapturedFrame) -> f32 {
        let w = frame.width as usize;
        let h = frame.height as usize;
        let mut sum = 0.0f32;
        let mut count = 0.0f32;
        for y in (h / 2 - 14)..=(h / 2 + 14) {
            for x in (w / 2 - 14)..=(w / 2 + 14) {
                sum += luma_at(frame, x, y);
                count += 1.0;
            }
        }
        sum / count
    }

    fn make_sphere(
        material_features: Option<serde_json::Value>,
        color: [f32; 3],
        roughness: f32,
        metallic: f32,
    ) -> RenderEntity {
        let mut value = json!({
            "id": "w1700000-0000-4000-8000-000000000001",
            "label": "sphere",
            "kind": "sphere",
            "translation": [0.0, 0.0, 0.0],
            "rotation": [0.0, 0.0, 0.0, 1.0],
            "scale": [1.8, 1.8, 1.8],
            "color": color,
            "roughness": roughness,
            "metallic": metallic,
            "role": "object",
            "active": true
        });
        if let Some(features) = material_features {
            value["material_features"] = features;
        }
        serde_json::from_value(value).expect("valid sphere RenderEntity")
    }

    fn make_env_entity(texture_id: &str) -> RenderEntity {
        serde_json::from_value(json!({
            "id": "w1700000-0000-4000-8000-000000000002",
            "label": "hdr_env",
            "kind": "none",
            "translation": [0.0, 0.0, 0.0],
            "rotation": [0.0, 0.0, 0.0, 1.0],
            "scale": [1.0, 1.0, 1.0],
            "color": [1.0, 1.0, 1.0],
            "role": "object",
            "active": true,
            "environment_lighting": {
                "texture": texture_id,
                "intensity": 1.0,
                "rotation": 0.0,
                "enabled": true
            }
        }))
        .expect("valid environment RenderEntity")
    }

    fn configure_renderer(
        renderer: &mut SceneRenderer,
        light_dir: [f32; 3],
        light_color: [f32; 3],
        ambient: [f32; 3],
        shadows: bool,
    ) {
        renderer.set_grid(false);
        renderer.set_gizmos(false);
        renderer
            .set_camera(
                &json!({
                    "projection": "perspective",
                    "target": [0.0, 0.0, 0.0],
                    "yaw": 0.0,
                    "pitch": 0.0,
                    "distance": 4.2,
                    "ortho_height": 4.0,
                    "fov_y": std::f32::consts::FRAC_PI_4,
                    "near": 0.1,
                    "far": 100.0
                })
                .to_string(),
            )
            .unwrap();
        renderer
            .set_environment(
                &json!({
                    "light_direction": light_dir,
                    "light_color": light_color,
                    "ambient": ambient,
                    "fog_color": [0.0, 0.0, 0.0],
                    "fog_density": 0.0,
                    "exposure": 1.0,
                    "shadows": shadows
                })
                .to_string(),
            )
            .unwrap();
    }

    #[test]
    fn wave17_hdr_radiance_environment_illuminates_metallic_sphere_brighter_than_ldr_on_gpu() {
        let mut renderer = pollster::block_on(SceneRenderer::create_native_offscreen([128, 128]))
            .expect("native offscreen renderer");
        // Zero directional & ambient light so 100% of illumination comes from the HDR IBL,
        // with exposure 0.25 so maximum LDR (1.0) stays mid-grey while HDR (> 1.0) shines brightly!
        configure_renderer(
            &mut renderer,
            [0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0],
            [0.0, 0.0, 0.0],
            false,
        );
        renderer
            .set_environment(&json!({ "exposure": 0.15 }).to_string())
            .unwrap();

        let ldr_hdr = HdrImage {
            width: 32,
            height: 16,
            rgb: vec![[1.0, 1.0, 1.0]; 32 * 16],
        };
        let bright_hdr = HdrImage {
            width: 32,
            height: 16,
            rgb: vec![[12.0, 10.0, 8.0]; 32 * 16],
        };
        let ldr_bytes = encode_hdr_uncompressed(&ldr_hdr);
        let bright_bytes = encode_hdr_uncompressed(&bright_hdr);
        let ldr_id = sha256_hex(&ldr_bytes);
        let bright_id = sha256_hex(&bright_bytes);

        renderer
            .admit_hdr_environment(&ldr_id, &ldr_bytes)
            .expect("admit LDR-range HDR env");
        renderer
            .admit_hdr_environment(&bright_id, &bright_bytes)
            .expect("admit high-radiance HDR env");

        let sphere = make_sphere(None, [0.95, 0.95, 0.95], 0.15, 1.0);
        renderer
            .draw_entities(&[make_env_entity(&ldr_id), sphere.clone()], &[])
            .unwrap();
        let frame_ldr = renderer.capture_rgba().unwrap();

        renderer
            .draw_entities(&[make_env_entity(&bright_id), sphere], &[])
            .unwrap();
        let frame_hdr = renderer.capture_rgba().unwrap();

        let luma_ldr = mean_sphere_luma(&frame_ldr);
        let luma_hdr = mean_sphere_luma(&frame_hdr);
        assert!(
            luma_hdr > luma_ldr + 70.0 && luma_hdr > 220.0,
            "HDR radiance (> 1.0) environment must reflect significantly brighter on metallic sphere than max LDR 1.0: ldr={luma_ldr:.2}, hdr={luma_hdr:.2}"
        );
    }

    #[test]
    fn wave17_backlit_translucency_brightens_shadow_side_and_stays_bit_exact_at_zero_on_gpu() {
        let mut renderer = pollster::block_on(SceneRenderer::create_native_offscreen([128, 128]))
            .expect("native offscreen renderer");
        // Camera sits on +Z looking at origin; light direction -Z points BEHIND the sphere!
        configure_renderer(
            &mut renderer,
            [0.0, 0.0, -1.0],
            [6.0, 5.5, 4.5],
            [0.05, 0.05, 0.06],
            true,
        );

        let base_sphere = make_sphere(None, [0.25, 0.85, 0.2], 0.6, 0.0);
        let zero_sphere = make_sphere(
            Some(json!({ "translucency": 0.0, "transmission": 0.0, "ior": 1.5 })),
            [0.25, 0.85, 0.2],
            0.6,
            0.0,
        );
        let sss_sphere = make_sphere(
            Some(json!({ "translucency": 0.85 })),
            [0.25, 0.85, 0.2],
            0.6,
            0.0,
        );

        renderer.draw_entities(&[base_sphere], &[]).unwrap();
        let frame_omitted = renderer.capture_rgba().unwrap();

        renderer.draw_entities(&[zero_sphere], &[]).unwrap();
        let frame_zero = renderer.capture_rgba().unwrap();
        assert_eq!(
            frame_omitted.rgba, frame_zero.rgba,
            "translucency=0, transmission=0, ior=1.5 must be 100% pixel-identical to legacy PBR"
        );

        renderer.draw_entities(&[sss_sphere], &[]).unwrap();
        let frame_sss = renderer.capture_rgba().unwrap();

        let luma_zero = mean_sphere_luma(&frame_zero);
        let luma_sss = mean_sphere_luma(&frame_sss);
        assert!(
            luma_sss > luma_zero + 30.0,
            "backlit translucency=0.85 sphere must be measurably brighter on camera-facing shadow side: zero={luma_zero:.2}, sss={luma_sss:.2}"
        );
    }

    #[test]
    fn wave17_refractive_glass_transmission_refracts_environment_and_stays_bit_exact_at_zero_on_gpu()
     {
        let mut renderer = pollster::block_on(SceneRenderer::create_native_offscreen([128, 128]))
            .expect("native offscreen renderer");
        configure_renderer(
            &mut renderer,
            [0.3, 0.8, 0.5],
            [1.5, 1.5, 1.5],
            [0.08, 0.08, 0.1],
            false,
        );

        // Distinct directional HDR environment (bright warm sky behind the sphere on -Z)
        let w = 32u32;
        let h = 16u32;
        let mut rgb = vec![[0.15f32, 0.25, 0.5]; (w * h) as usize];
        for y in 4..12 {
            for x in 4..12 {
                rgb[(y * w + x) as usize] = [8.0, 5.0, 1.5];
            }
        }
        let env_hdr = HdrImage {
            width: w,
            height: h,
            rgb,
        };
        let env_bytes = encode_hdr_uncompressed(&env_hdr);
        let env_id = sha256_hex(&env_bytes);
        renderer
            .admit_hdr_environment(&env_id, &env_bytes)
            .expect("admit HDR env for glass test");
        let env_entity = make_env_entity(&env_id);

        let legacy = make_sphere(None, [0.75, 0.92, 1.0], 0.05, 0.0);
        let explicit_default = make_sphere(
            Some(json!({ "translucency": 0.0, "transmission": 0.0, "ior": 1.5 })),
            [0.75, 0.92, 1.0],
            0.05,
            0.0,
        );
        let glass = make_sphere(
            Some(json!({ "transmission": 0.9, "ior": 1.5 })),
            [0.75, 0.92, 1.0],
            0.05,
            0.0,
        );

        renderer
            .draw_entities(&[env_entity.clone(), legacy], &[])
            .unwrap();
        let frame_legacy = renderer.capture_rgba().unwrap();

        renderer
            .draw_entities(&[env_entity.clone(), explicit_default], &[])
            .unwrap();
        let frame_default = renderer.capture_rgba().unwrap();
        assert_eq!(
            frame_legacy.rgba, frame_default.rgba,
            "explicit default translucency/transmission/ior must be 100% pixel-identical to legacy PBR"
        );

        renderer.draw_entities(&[env_entity, glass], &[]).unwrap();
        let frame_glass = renderer.capture_rgba().unwrap();

        assert_ne!(
            frame_glass.rgba, frame_default.rgba,
            "refractive glass sphere (transmission=0.9, ior=1.5) must differ visibly from opaque transmission=0.0"
        );
        let mut diff_sum = 0u64;
        for (&a, &b) in frame_glass.rgba.iter().zip(&frame_default.rgba) {
            diff_sum += u64::from(a.abs_diff(b));
        }
        assert!(
            diff_sum > 25_000,
            "refractive glass transmission must produce substantial pixel delta against opaque base: diff_sum={diff_sum}"
        );
    }

    #[test]
    fn phase5a_lazy_2to1_non_ibl_import_gpu_hdr_ibl_parity_and_batched_mipmaps() {
        let mut gpu_renderer =
            pollster::block_on(SceneRenderer::create_native_offscreen([128, 128]))
                .expect("native offscreen gpu_renderer");
        let mut cpu_renderer =
            pollster::block_on(SceneRenderer::create_native_offscreen([128, 128]))
                .expect("native offscreen cpu_renderer");
        cpu_renderer.set_gpu_ibl_enabled(false);

        configure_renderer(
            &mut gpu_renderer,
            [0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0],
            [0.0, 0.0, 0.0],
            false,
        );
        configure_renderer(
            &mut cpu_renderer,
            [0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0],
            [0.0, 0.0, 0.0],
            false,
        );
        gpu_renderer
            .set_environment(&json!({ "exposure": 0.4 }).to_string())
            .unwrap();
        cpu_renderer
            .set_environment(&json!({ "exposure": 0.4 }).to_string())
            .unwrap();

        // 1. Import a 2:1 non-IBL PNG texture (64x32 banner) -> MUST trigger 0 GGX prefilters
        //    and batch mipmap generation into 1 batched submit!
        let mut banner_img = image::RgbaImage::new(64, 32);
        for (x, y, px) in banner_img.enumerate_pixels_mut() {
            let r = ((x * 4) % 256) as u8;
            let g = ((y * 8) % 256) as u8;
            let b = if y < 16 { 220 } else { 40 };
            *px = image::Rgba([r, g, b, 255]);
        }
        let mut banner_png = Vec::new();
        banner_img
            .write_to(
                &mut std::io::Cursor::new(&mut banner_png),
                image::ImageFormat::Png,
            )
            .unwrap();
        let banner_id = sha256_hex(&banner_png);
        gpu_renderer
            .import_texture(&banner_id, &banner_png)
            .expect("import 2:1 non-IBL banner texture");

        let caps_after_import: serde_json::Value =
            serde_json::from_str(&gpu_renderer.capabilities_json()).unwrap();
        assert_eq!(
            caps_after_import["environment_lighting"]["prefilters_executed"], 0,
            "importing a 2:1 non-IBL texture must trigger 0 GGX prefilters"
        );
        assert!(
            caps_after_import["gpu_mipmaps"]["batched_submits"]
                .as_u64()
                .unwrap()
                >= 1,
            "texture upload with GPU mipmaps must record batched_submits >= 1"
        );

        // Rendering the 2:1 texture as a regular color_texture MUST STILL trigger 0 GGX prefilters!
        let mut textured_sphere = make_sphere(None, [1.0, 1.0, 1.0], 0.5, 0.0);
        textured_sphere.color_texture = Some(banner_id.clone());
        gpu_renderer.draw_entities(&[textured_sphere], &[]).unwrap();
        let caps_after_albedo: serde_json::Value =
            serde_json::from_str(&gpu_renderer.capabilities_json()).unwrap();
        assert_eq!(
            caps_after_albedo["environment_lighting"]["prefilters_executed"], 0,
            "using a 2:1 texture as color_texture must NOT trigger GGX IBL prefiltering"
        );

        // 2. Now bind the 2:1 LDR texture to `environment_lighting` -> lazy prefilter triggers ONCE!
        let reflective_sphere = make_sphere(None, [0.95, 0.95, 0.95], 0.35, 1.0);
        gpu_renderer
            .draw_entities(
                &[make_env_entity(&banner_id), reflective_sphere.clone()],
                &[],
            )
            .unwrap();
        let caps_after_env: serde_json::Value =
            serde_json::from_str(&gpu_renderer.capabilities_json()).unwrap();
        assert_eq!(
            caps_after_env["environment_lighting"]["prefilters_executed"], 1,
            "binding 2:1 LDR texture to environment_lighting must lazily run 1 prefilter"
        );
        if caps_after_env["environment_lighting"]["gpu_prefilter_supported"]
            .as_bool()
            .unwrap()
        {
            assert_eq!(caps_after_env["environment_lighting"]["gpu_prefilters"], 1);
        }
        let ldr_env_frame = gpu_renderer.capture_rgba().unwrap();
        assert!(
            mean_sphere_luma(&ldr_env_frame) > 15.0,
            "lazily prefiltered LDR environment must illuminate reflective sphere"
        );

        // 3. GPU compute HDR IBL prefilter vs CPU GGX prefilter parity!
        let w = 64u32;
        let h = 32u32;
        let mut rgb = vec![[0.2f32, 0.3, 0.5]; (w * h) as usize];
        for y in 0..8 {
            for x in 0..w {
                rgb[(y * w + x) as usize] = [6.0, 4.5, 3.0];
            }
        }
        let hdr = HdrImage {
            width: w,
            height: h,
            rgb,
        };
        let hdr_bytes = encode_hdr_uncompressed(&hdr);
        let hdr_id = sha256_hex(&hdr_bytes);
        gpu_renderer
            .admit_hdr_environment(&hdr_id, &hdr_bytes)
            .expect("GPU compute HDR env admission");
        cpu_renderer
            .admit_hdr_environment(&hdr_id, &hdr_bytes)
            .expect("CPU fallback HDR env admission");

        let caps_gpu: serde_json::Value =
            serde_json::from_str(&gpu_renderer.capabilities_json()).unwrap();
        let caps_cpu: serde_json::Value =
            serde_json::from_str(&cpu_renderer.capabilities_json()).unwrap();
        if caps_gpu["environment_lighting"]["gpu_prefilter_supported"]
            .as_bool()
            .unwrap()
        {
            assert_eq!(caps_gpu["environment_lighting"]["gpu_prefilters"], 2);
        }
        assert_eq!(caps_cpu["environment_lighting"]["cpu_prefilters"], 1);

        for roughness in [0.15f32, 0.55f32] {
            let sphere = make_sphere(None, [0.95, 0.95, 0.95], roughness, 1.0);
            let env = make_env_entity(&hdr_id);
            gpu_renderer
                .draw_entities(&[env.clone(), sphere.clone()], &[])
                .unwrap();
            cpu_renderer.draw_entities(&[env, sphere], &[]).unwrap();

            let f_gpu = gpu_renderer.capture_rgba().unwrap();
            let f_cpu = cpu_renderer.capture_rgba().unwrap();
            let luma_gpu = mean_sphere_luma(&f_gpu);
            let luma_cpu = mean_sphere_luma(&f_cpu);
            assert!(
                (luma_gpu - luma_cpu).abs() <= 4.0,
                "GPU compute HDR IBL (roughness={roughness}) must closely match CPU GGX prefilter: gpu={luma_gpu:.2}, cpu={luma_cpu:.2}"
            );
            let max_diff = f_gpu
                .rgba
                .iter()
                .zip(&f_cpu.rgba)
                .map(|(&a, &b)| a.abs_diff(b))
                .max()
                .unwrap_or(0);
            assert!(
                max_diff <= 14,
                "GPU vs CPU HDR IBL max channel delta at roughness={roughness} should stay tightly bounded, got {max_diff}"
            );
        }
    }
}
