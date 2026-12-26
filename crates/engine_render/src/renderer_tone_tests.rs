use super::*;

#[test]
fn tone_mapping_selection_changes_only_reserved_uniform_lane() {
    let default = PostProcessSettings::default();
    let aces = ToneSettings::new(&ToneParams {
        post: &default,
        exposure: 1.,
        hdr: true,
        time_seconds: 0.,
        grade: None,
        ssao_camera: None,
    });
    assert_eq!(aces.tone, [1., 1., 1., 0.]);
    assert_eq!(aces.feel, [0., 0., 0., 0.]);
    assert_eq!(aces.ssao, [0., 0., 0., 0.]);
    let none_post = PostProcessSettings {
        tone_mapping: engine_model::ToneMapping::None,
        ..default.clone()
    };
    let none = ToneSettings::new(&ToneParams {
        post: &none_post,
        exposure: 1.,
        hdr: true,
        time_seconds: 0.,
        grade: None,
        ssao_camera: None,
    });
    assert_eq!(&none.tone[..3], &aces.tone[..3]);
    assert_eq!(none.tone[3], 1.);
    assert_eq!(none.tint, aces.tint);
    assert_eq!(none.bloom, aces.bloom);
    assert_eq!(none.feel, aces.feel);
    assert_eq!(none.ssao, aces.ssao);
    // Presentation time and camera state only enter the uniform when film_grain / SSAO are
    // active so static non-grain/non-SSAO frames continue skipping redundant uniform uploads.
    let idle = ToneSettings::new(&ToneParams {
        post: &default,
        exposure: 1.,
        hdr: true,
        time_seconds: 12.5,
        grade: None,
        ssao_camera: Some(SsaoCamera {
            inverse_view_projection: glam::Mat4::IDENTITY.to_cols_array_2d(),
            eye: [1., 2., 3.],
            forward: [0., 0., -1.],
            pixels_per_meter: 120.,
            perspective: true,
        }),
    });
    assert_eq!(idle.view[1], 0.);
    assert_eq!(idle.view[2], 0.);
    assert_eq!(idle.ssao, [0.; 4]);
    let feel_post = PostProcessSettings {
        vignette: 0.5,
        chromatic_aberration: 0.3,
        film_grain: 0.4,
        crt_scanlines: 0.7,
        ssao: engine_model::SsaoSettings {
            enabled: true,
            radius: 0.9,
            bias: 0.03,
            intensity: 1.3,
        },
        ..default
    };
    let feel = ToneSettings::new(&ToneParams {
        post: &feel_post,
        exposure: 1.,
        hdr: true,
        time_seconds: 12.5,
        grade: None,
        ssao_camera: Some(SsaoCamera {
            inverse_view_projection: glam::Mat4::IDENTITY.to_cols_array_2d(),
            eye: [1., 2., 3.],
            forward: [0., 0., -1.],
            pixels_per_meter: 120.,
            perspective: true,
        }),
    });
    assert_eq!(feel.feel, [0.5, 0.3, 0.4, 0.7]);
    assert_eq!(feel.view[1], 12.5);
    assert_eq!(feel.view[2], 120.);
    assert_eq!(feel.view[3], 1.);
    assert_eq!(feel.ssao, [0.9, 0.03, 1.3, 1.]);
}

#[test]
fn wave32_post_sharpen_packs_into_ssao_eye_w_with_and_without_ssao() {
    let mut post = PostProcessSettings {
        sharpen: 0.75,
        ..Default::default()
    };
    let without_ssao = ToneSettings::new(&ToneParams {
        post: &post,
        exposure: 1.,
        hdr: true,
        time_seconds: 0.,
        grade: None,
        ssao_camera: None,
    });
    assert_eq!(without_ssao.ssao, [0.; 4]);
    assert_eq!(without_ssao.ssao_eye, [0., 0., 0., 0.75]);

    post.ssao.enabled = true;
    post.ssao.intensity = 1.0;
    let with_ssao = ToneSettings::new(&ToneParams {
        post: &post,
        exposure: 1.,
        hdr: true,
        time_seconds: 0.,
        grade: None,
        ssao_camera: Some(SsaoCamera {
            inverse_view_projection: glam::Mat4::IDENTITY.to_cols_array_2d(),
            eye: [4., 5., 6.],
            forward: [0., 0., -1.],
            pixels_per_meter: 100.,
            perspective: true,
        }),
    });
    assert_eq!(with_ssao.ssao_eye, [4., 5., 6., 0.75]);
}

#[test]
fn wave33_post_dither_packs_into_ssao_forward_w_with_and_without_ssao() {
    let mut post = PostProcessSettings {
        dither: true,
        ..Default::default()
    };
    let without_ssao = ToneSettings::new(&ToneParams {
        post: &post,
        exposure: 1.,
        hdr: true,
        time_seconds: 0.,
        grade: None,
        ssao_camera: None,
    });
    assert_eq!(without_ssao.ssao, [0.; 4]);
    assert_eq!(without_ssao.ssao_forward, [0., 0., 0., 1.]);

    post.ssao.enabled = true;
    post.ssao.intensity = 1.0;
    let with_ssao = ToneSettings::new(&ToneParams {
        post: &post,
        exposure: 1.,
        hdr: true,
        time_seconds: 0.,
        grade: None,
        ssao_camera: Some(SsaoCamera {
            inverse_view_projection: glam::Mat4::IDENTITY.to_cols_array_2d(),
            eye: [4., 5., 6.],
            forward: [0., 0., -1.],
            pixels_per_meter: 100.,
            perspective: true,
        }),
    });
    assert_eq!(with_ssao.ssao_forward, [0., 0., -1., 1.]);

    let disabled = ToneSettings::new(&ToneParams {
        post: &PostProcessSettings::default(),
        exposure: 1.,
        hdr: true,
        time_seconds: 0.,
        grade: None,
        ssao_camera: None,
    });
    assert_eq!(disabled.ssao_forward, [0.; 4]);
}

#[test]
fn wave34_bloom_knee_packs_into_tint_w() {
    let mut post = PostProcessSettings::default();
    let default_settings = ToneSettings::new(&ToneParams {
        post: &post,
        exposure: 1.,
        hdr: true,
        time_seconds: 0.,
        grade: None,
        ssao_camera: None,
    });
    assert_eq!(default_settings.tint, [1., 1., 1., 0.]);

    post.tint = [0.9, 0.8, 0.7];
    post.bloom.knee = 0.5;
    let soft_settings = ToneSettings::new(&ToneParams {
        post: &post,
        exposure: 1.,
        hdr: true,
        time_seconds: 0.,
        grade: None,
        ssao_camera: None,
    });
    assert_eq!(soft_settings.tint, [0.9, 0.8, 0.7, 0.5]);
}

#[test]
fn wave17_dof_and_contact_shadow_settings_packing_and_bypass() {
    let vp = glam::Mat4::perspective_rh(60_f32.to_radians(), 1.0, 0.5, 100.0)
        * glam::Mat4::look_at_rh(glam::Vec3::new(0., 2., 5.), glam::Vec3::ZERO, glam::Vec3::Y);
    let cam = SsaoCamera {
        inverse_view_projection: vp.inverse().to_cols_array_2d(),
        eye: [0., 2., 5.],
        forward: (glam::Vec3::ZERO - glam::Vec3::new(0., 2., 5.))
            .normalize()
            .to_array(),
        pixels_per_meter: 120.,
        perspective: true,
    };

    // Disabled DoF + contact shadows keep camera/uniform lanes zeroed (bit-exact bypass).
    let default_post = PostProcessSettings::default();
    let bypassed = ToneSettings::new(&ToneParams {
        post: &default_post,
        exposure: 1.,
        hdr: true,
        time_seconds: 0.,
        grade: None,
        ssao_camera: Some(cam),
    });
    assert_eq!(bypassed.dof, [0.; 4]);
    assert_eq!(bypassed.contact, [0.; 4]);
    assert_eq!(bypassed.contact_sun, [0.; 4]);
    assert_eq!(bypassed.ssao_vp, [[0.; 4]; 4]);
    assert_eq!(bypassed.ssao_inv_vp, [[0.; 4]; 4]);

    // Enabling DoF alone packs dof + camera without activating SSAO or contact shadows.
    let mut dof_post = PostProcessSettings::default();
    dof_post.dof.enabled = true;
    dof_post.dof.focus_distance = 10.0;
    dof_post.dof.focus_range = 3.5;
    dof_post.dof.max_blur = 5.0;
    let dof_settings = ToneSettings::new(&ToneParams {
        post: &dof_post,
        exposure: 1.,
        hdr: true,
        time_seconds: 0.,
        grade: None,
        ssao_camera: Some(cam),
    });
    assert_eq!(dof_settings.dof, [10.0, 3.5, 5.0, 1.0]);
    assert_eq!(dof_settings.ssao, [0.; 4]);
    assert_eq!(dof_settings.contact, [0.; 4]);
    assert_eq!(dof_settings.ssao_eye, [0., 2., 5., 0.]);
    assert_eq!(dof_settings.ssao_inv_vp, cam.inverse_view_projection);

    // Enabling contact shadows alone recovers VP from inv_vp by default and normalizes sun_dir.
    let mut contact_post = PostProcessSettings::default();
    contact_post.contact_shadows.enabled = true;
    contact_post.contact_shadows.length = 0.6;
    contact_post.contact_shadows.thickness = 0.1;
    contact_post.contact_shadows.intensity = 0.8;
    let contact_default_sun = ToneSettings::new(&ToneParams {
        post: &contact_post,
        exposure: 1.,
        hdr: true,
        time_seconds: 0.,
        grade: None,
        ssao_camera: Some(cam),
    });
    assert_eq!(contact_default_sun.contact, [0.6, 0.1, 0.8, 1.0]);
    assert_eq!(contact_default_sun.ssao, [0.; 4]);
    assert_eq!(contact_default_sun.dof, [0.; 4]);
    let sun_len = glam::Vec3::from_slice(&contact_default_sun.contact_sun[..3]).length();
    assert!((sun_len - 1.0).abs() < 1e-5);
    let recovered_vp = glam::Mat4::from_cols_array_2d(&contact_default_sun.ssao_vp);
    for (a, b) in recovered_vp
        .to_cols_array()
        .iter()
        .zip(vp.to_cols_array().iter())
    {
        assert!((a - b).abs() < 1e-4, "recovered VP mismatch: {a} vs {b}");
    }

    // Explicit sun_dir and VP override defaults cleanly.
    let explicit = ToneSettings::new_with_lighting(
        &ToneParams {
            post: &contact_post,
            exposure: 1.,
            hdr: true,
            time_seconds: 0.,
            grade: None,
            ssao_camera: Some(cam),
        },
        [3.0, 4.0, 0.0],
        Some(vp.to_cols_array_2d()),
    );
    assert!((explicit.contact_sun[0] - 0.6).abs() < 1e-5);
    assert!((explicit.contact_sun[1] - 0.8).abs() < 1e-5);
    assert!((explicit.contact_sun[2]).abs() < 1e-5);
    assert_eq!(explicit.ssao_vp, vp.to_cols_array_2d());

    // Zero max_blur / zero intensity remain bypassed.
    let mut zero_post = PostProcessSettings::default();
    zero_post.dof.enabled = true;
    zero_post.dof.max_blur = 0.0;
    zero_post.contact_shadows.enabled = true;
    zero_post.contact_shadows.intensity = 0.0;
    let zero_settings = ToneSettings::new(&ToneParams {
        post: &zero_post,
        exposure: 1.,
        hdr: true,
        time_seconds: 0.,
        grade: None,
        ssao_camera: Some(cam),
    });
    assert_eq!(zero_settings.dof, [0.; 4]);
    assert_eq!(zero_settings.contact, [0.; 4]);
}

#[test]
fn wave17_tone_wgsl_validates_for_webgpu_and_webgl2_glsl_es_300() {
    let filtered = program_shader::tone_filtered();
    assert!(
        filtered.contains("textureSampleLevel(image, linear_sampler,"),
        "filtered tone shader must use hardware linear sampling"
    );
    assert!(
        filtered.contains("1.38461538") && filtered.contains("3.23076923"),
        "filtered tone shader must use 5-tap hardware-bilinear Gaussian bloom weights"
    );
    // Verify fast depth-only bilateral SSAO blur eliminates all normal/world reconstructions.
    let blur_start = program_shader::TONE
        .find("fn ssao_bilateral_blur(")
        .expect("ssao_bilateral_blur must exist");
    let blur_end = program_shader::TONE[blur_start..]
        .find("\n@fragment fn ssao_blur_horizontal")
        .map_or(program_shader::TONE.len(), |off| blur_start + off);
    let blur_body = &program_shader::TONE[blur_start..blur_end];
    assert!(
        blur_body.contains("unpack_linear_depth("),
        "ssao_bilateral_blur must read packed linear view-Z directly from ssao target"
    );
    assert!(
        !blur_body.contains("reconstruct_normal(") && !blur_body.contains("reconstruct_world("),
        "ssao_bilateral_blur must execute 0 reconstruct_normal and 0 reconstruct_world mat4 ops"
    );

    for (label, source) in [
        ("tone_webgl2_fallback", program_shader::TONE),
        ("tone_hw_bilinear", filtered.as_str()),
        ("compose", program_shader::COMPOSE),
    ] {
        let module = naga::front::wgsl::parse_str(source)
            .unwrap_or_else(|err| panic!("{label}: {}", err.emit_to_string(source)));
        let info = naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .unwrap_or_else(|err| panic!("{label} must validate under WebGPU/WebGL2: {err:?}"));
        if label != "compose" {
            assert!(
                module
                    .entry_points
                    .iter()
                    .any(|e| e.name == "ssao_raw_fragment")
            );
            assert!(
                module
                    .entry_points
                    .iter()
                    .any(|e| e.name == "tone_fragment")
            );
            assert!(
                module
                    .entry_points
                    .iter()
                    .any(|e| e.name == "tone_graded_fragment")
            );
        }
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
            .unwrap_or_else(|err| panic!("{label} GLSL ES 300 writer init failed: {err:?}"));
            writer
                .write()
                .unwrap_or_else(|err| panic!("{label} GLSL ES 300 write failed: {err:?}"));
            assert!(
                !glsl.is_empty(),
                "GLSL ES 300 output for {label}::{} was empty",
                entry.name
            );
        }
    }
}

#[cfg(feature = "native")]
fn native_test_device() -> (wgpu::Device, wgpu::Queue) {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        compatible_surface: None,
        force_fallback_adapter: false,
        apply_limit_buckets: false,
    }))
    .expect("native GPU adapter required for tone Metal tests");
    pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("Tone native test device"),
        required_features: wgpu::Features::empty(),
        required_limits:
            wgpu::Limits::downlevel_webgl2_defaults().using_resolution(adapter.limits()),
        memory_hints: wgpu::MemoryHints::default(),
        trace: wgpu::Trace::Off,
        experimental_features: wgpu::ExperimentalFeatures::disabled(),
    }))
    .expect("native GPU device creation failed")
}

#[cfg(feature = "native")]
fn pack_depth_rgba8(depth: f32) -> [u8; 4] {
    let q = (depth.clamp(0.0, 1.0) * 16_777_215.0).round() as u32;
    [
        ((q >> 16) & 0xff) as u8,
        ((q >> 8) & 0xff) as u8,
        (q & 0xff) as u8,
        255,
    ]
}

#[cfg(feature = "native")]
fn run_tone_test_pass(
    size: u32,
    scene_rgba: &[u8],
    depth_rgba: &[u8],
    params: &ToneParams<'_>,
    sun_dir: [f32; 3],
    vp: Option<[[f32; 4]; 4]>,
) -> (Vec<u8>, usize) {
    let (device, queue) = native_test_device();
    let make_tex = |label, dim, format, extra: wgpu::TextureUsages| {
        device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d {
                width: dim,
                height: dim,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::RENDER_ATTACHMENT
                | extra,
            view_formats: &[],
        })
    };
    let half = (size / 2).max(1);
    let scene = make_tex(
        "scene",
        size,
        wgpu::TextureFormat::Rgba8Unorm,
        wgpu::TextureUsages::COPY_DST,
    );
    let depth = make_tex(
        "depth",
        size,
        wgpu::TextureFormat::Rgba8Unorm,
        wgpu::TextureUsages::COPY_DST,
    );
    let bloom_a = make_tex(
        "bloom_a",
        half,
        wgpu::TextureFormat::Rgba8Unorm,
        wgpu::TextureUsages::empty(),
    );
    let bloom_b = make_tex(
        "bloom_b",
        half,
        wgpu::TextureFormat::Rgba8Unorm,
        wgpu::TextureUsages::empty(),
    );
    let ssao_a = make_tex(
        "ssao_a",
        half,
        wgpu::TextureFormat::Rgba8Unorm,
        wgpu::TextureUsages::empty(),
    );
    let ssao_b = make_tex(
        "ssao_b",
        half,
        wgpu::TextureFormat::Rgba8Unorm,
        wgpu::TextureUsages::empty(),
    );
    let tone_tex = make_tex("tone", size, DISPLAY_FORMAT, wgpu::TextureUsages::COPY_SRC);
    let aa_tex = make_tex("aa", size, DISPLAY_FORMAT, wgpu::TextureUsages::COPY_SRC);

    let upload = |tex: &wgpu::Texture, data: &[u8]| {
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            data,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(size * 4),
                rows_per_image: Some(size),
            },
            wgpu::Extent3d {
                width: size,
                height: size,
                depth_or_array_layers: 1,
            },
        );
    };
    upload(&scene, scene_rgba);
    upload(&depth, depth_rgba);

    let scene_view = scene.create_view(&Default::default());
    let depth_view = depth.create_view(&Default::default());
    let bloom_a_view = bloom_a.create_view(&Default::default());
    let bloom_b_view = bloom_b.create_view(&Default::default());
    let ssao_a_view = ssao_a.create_view(&Default::default());
    let ssao_b_view = ssao_b.create_view(&Default::default());
    let tone_view = tone_tex.create_view(&Default::default());
    let aa_view = aa_tex.create_view(&Default::default());

    let tone = Tone::new(&device, DISPLAY_FORMAT, false, true, None);
    let bindings = tone.bind(
        &device,
        Textures {
            scene: &scene_view,
            bloom_a: &bloom_a_view,
            bloom_b: &bloom_b_view,
            ssao_a: &ssao_a_view,
            ssao_b: &ssao_b_view,
            depth: &depth_view,
            tone: &tone_view,
            antialiased: &aa_view,
        },
    );
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("Tone GPU test encoder"),
    });
    let passes = tone.process_with_lighting(&queue, &mut encoder, &bindings, params, sun_dir, vp);

    let readback_bytes = (size * size * 4) as u64;
    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("Tone GPU test readback"),
        size: readback_bytes,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture: &tone_tex,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &readback,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(size * 4),
                rows_per_image: Some(size),
            },
        },
        wgpu::Extent3d {
            width: size,
            height: size,
            depth_or_array_layers: 1,
        },
    );
    queue.submit(Some(encoder.finish()));

    let slice = readback.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |res| {
        let _ = tx.send(res);
    });
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    rx.recv().unwrap().unwrap();
    let data = slice.get_mapped_range().unwrap().to_vec();
    readback.unmap();
    (data, passes)
}

#[cfg(feature = "native")]
#[test]
fn wave17_live_gpu_bokeh_dof_blurs_out_of_focus_and_preserves_sharp_focus() {
    const SIZE: u32 = 64;
    let eye = glam::Vec3::ZERO;
    let forward = glam::Vec3::NEG_Z;
    let vp = glam::Mat4::perspective_rh(60_f32.to_radians(), 1.0, 0.5, 100.0)
        * glam::Mat4::look_at_rh(eye, eye + forward, glam::Vec3::Y);
    let ndc_depth_at = |dist: f32| {
        let clip = vp * glam::Vec4::new(0.0, 0.0, -dist, 1.0);
        clip.z / clip.w
    };
    let near_focus_depth = pack_depth_rgba8(ndc_depth_at(8.0));
    let far_blur_depth = pack_depth_rgba8(ndc_depth_at(30.0));

    let mut scene_rgba = vec![0u8; (SIZE * SIZE * 4) as usize];
    let mut depth_rgba = vec![0u8; (SIZE * SIZE * 4) as usize];
    for y in 0..SIZE {
        for x in 0..SIZE {
            let idx = ((y * SIZE + x) * 4) as usize;
            let color = if x < SIZE / 2 {
                [10, 10, 10, 255]
            } else {
                [240, 240, 240, 255]
            };
            scene_rgba[idx..idx + 4].copy_from_slice(&color);
            let packed = if y < SIZE / 2 {
                near_focus_depth
            } else {
                far_blur_depth
            };
            depth_rgba[idx..idx + 4].copy_from_slice(&packed);
        }
    }
    let cam = SsaoCamera {
        inverse_view_projection: vp.inverse().to_cols_array_2d(),
        eye: eye.to_array(),
        forward: forward.to_array(),
        pixels_per_meter: SIZE as f32 / (2.0 * (30_f32.to_radians()).tan()),
        perspective: true,
    };

    let mut baseline_post = PostProcessSettings {
        tone_mapping: ToneMapping::None,
        ..Default::default()
    };
    let (baseline, base_passes) = run_tone_test_pass(
        SIZE,
        &scene_rgba,
        &depth_rgba,
        &ToneParams {
            post: &baseline_post,
            exposure: 1.,
            hdr: false,
            time_seconds: 0.,
            grade: None,
            ssao_camera: Some(cam),
        },
        DEFAULT_CONTACT_SUN_DIR,
        Some(vp.to_cols_array_2d()),
    );
    assert_eq!(base_passes, 1);

    baseline_post.dof.enabled = true;
    baseline_post.dof.focus_distance = 8.0;
    baseline_post.dof.focus_range = 2.0;
    baseline_post.dof.max_blur = 6.0;
    let (blurred, dof_passes) = run_tone_test_pass(
        SIZE,
        &scene_rgba,
        &depth_rgba,
        &ToneParams {
            post: &baseline_post,
            exposure: 1.,
            hdr: false,
            time_seconds: 0.,
            grade: None,
            ssao_camera: Some(cam),
        },
        DEFAULT_CONTACT_SUN_DIR,
        Some(vp.to_cols_array_2d()),
    );
    assert_eq!(
        dof_passes, 1,
        "DoF runs inline in tone_fragment without extra passes"
    );

    let px = |buf: &[u8], x: u32, y: u32| buf[((y * SIZE + x) * 4) as usize];
    // In-focus top half stays bit-exact with disabled baseline across the sharp edge.
    let sharp_left = px(&blurred, 31, 16);
    let sharp_right = px(&blurred, 32, 16);
    assert_eq!(sharp_left, px(&baseline, 31, 16));
    assert_eq!(sharp_right, px(&baseline, 32, 16));
    assert!(
        sharp_right.saturating_sub(sharp_left) > 180,
        "in-focus edge must stay crisp: left={sharp_left}, right={sharp_right}"
    );

    // Out-of-focus bottom half blurs across the edge (left rises, right drops).
    let blur_left = px(&blurred, 31, 48);
    let blur_right = px(&blurred, 32, 48);
    assert!(
        blur_left > sharp_left + 40,
        "out-of-focus dark edge pixel should brighten from bokeh gather: blur_left={blur_left}, sharp_left={sharp_left}"
    );
    assert!(
        blur_right + 20 < sharp_right,
        "out-of-focus bright edge pixel should soften from bokeh gather: blur_right={blur_right}, sharp_right={sharp_right}"
    );
    assert!(
        blur_right.saturating_sub(blur_left) + 60 < sharp_right.saturating_sub(sharp_left),
        "out-of-focus edge jump ({blur_left}..{blur_right}) must be much softer than in-focus ({sharp_left}..{sharp_right})"
    );
}

#[cfg(feature = "native")]
#[test]
fn wave17_live_gpu_contact_shadows_darken_occluded_seam_vs_open_floor() {
    const SIZE: u32 = 64;
    let eye = glam::Vec3::new(0.0, 2.5, 4.0);
    let target = glam::Vec3::ZERO;
    let forward = (target - eye).normalize();
    let vp = glam::Mat4::perspective_rh(45_f32.to_radians(), 1.0, 0.2, 50.0)
        * glam::Mat4::look_at_rh(eye, target, glam::Vec3::Y);
    let inv_vp = vp.inverse();
    let sun_dir = glam::Vec3::new(0.85, 0.52, 0.0).normalize();

    // Thin vertical occluder slab on the floor at x in [0.12, 0.50], y in [0.0, 0.55], z in [-0.08, 0.08].
    let box_min = glam::Vec3::new(0.12, 0.0, -0.08);
    let box_max = glam::Vec3::new(0.50, 0.55, 0.08);
    let intersect_aabb = |origin: glam::Vec3, dir: glam::Vec3| -> Option<f32> {
        let mut t_min = 0.0_f32;
        let mut t_max = f32::INFINITY;
        for axis in 0..3 {
            let o = origin[axis];
            let d = dir[axis];
            if d.abs() < 1e-6 {
                if o < box_min[axis] || o > box_max[axis] {
                    return None;
                }
            } else {
                let inv_d = 1.0 / d;
                let mut t0 = (box_min[axis] - o) * inv_d;
                let mut t1 = (box_max[axis] - o) * inv_d;
                if t0 > t1 {
                    std::mem::swap(&mut t0, &mut t1);
                }
                t_min = t_min.max(t0);
                t_max = t_max.min(t1);
                if t_min > t_max {
                    return None;
                }
            }
        }
        (t_min > 0.0).then_some(t_min)
    };

    let mut scene_rgba = vec![0u8; (SIZE * SIZE * 4) as usize];
    let mut depth_rgba = vec![0u8; (SIZE * SIZE * 4) as usize];
    for y in 0..SIZE {
        for x in 0..SIZE {
            let idx = ((y * SIZE + x) * 4) as usize;
            scene_rgba[idx..idx + 4].copy_from_slice(&[200, 200, 200, 255]);
            let uv_x = (x as f32 + 0.5) / SIZE as f32;
            let uv_y = (y as f32 + 0.5) / SIZE as f32;
            let ndc_x = uv_x * 2.0 - 1.0;
            let ndc_y = 1.0 - uv_y * 2.0;
            let far_h = inv_vp * glam::Vec4::new(ndc_x, ndc_y, 1.0, 1.0);
            let far_w = far_h.truncate() / far_h.w;
            let dir = (far_w - eye).normalize();
            let mut best_t = f32::INFINITY;
            if dir.y < -1e-5 {
                let t_floor = -eye.y / dir.y;
                if t_floor > 0.0 {
                    best_t = best_t.min(t_floor);
                }
            }
            if let Some(t_box) = intersect_aabb(eye, dir) {
                best_t = best_t.min(t_box);
            }
            let depth_ndc = if best_t.is_finite() {
                let hit = eye + dir * best_t;
                let clip = vp * hit.extend(1.0);
                clip.z / clip.w
            } else {
                1.0
            };
            depth_rgba[idx..idx + 4].copy_from_slice(&pack_depth_rgba8(depth_ndc));
        }
    }

    let project_px = |p: glam::Vec3| -> (u32, u32) {
        let clip = vp * p.extend(1.0);
        let ndc = clip.truncate() / clip.w;
        let u = ndc.x * 0.5 + 0.5;
        let v = 0.5 - ndc.y * 0.5;
        (
            (u * SIZE as f32).floor().clamp(0.0, (SIZE - 1) as f32) as u32,
            (v * SIZE as f32).floor().clamp(0.0, (SIZE - 1) as f32) as u32,
        )
    };
    let (shadow_x, shadow_y) = project_px(glam::Vec3::new(-0.04, 0.0, 0.0));
    let (open_x, open_y) = project_px(glam::Vec3::new(-1.1, 0.0, 0.0));

    let cam = SsaoCamera {
        inverse_view_projection: inv_vp.to_cols_array_2d(),
        eye: eye.to_array(),
        forward: forward.to_array(),
        pixels_per_meter: SIZE as f32 / (2.0 * (22.5_f32.to_radians()).tan()),
        perspective: true,
    };

    let mut post = PostProcessSettings {
        tone_mapping: ToneMapping::None,
        ..Default::default()
    };
    let (baseline, base_passes) = run_tone_test_pass(
        SIZE,
        &scene_rgba,
        &depth_rgba,
        &ToneParams {
            post: &post,
            exposure: 1.,
            hdr: false,
            time_seconds: 0.,
            grade: None,
            ssao_camera: Some(cam),
        },
        sun_dir.to_array(),
        Some(vp.to_cols_array_2d()),
    );
    assert_eq!(base_passes, 1);

    post.contact_shadows.enabled = true;
    post.contact_shadows.length = 0.85;
    post.contact_shadows.thickness = 0.22;
    post.contact_shadows.intensity = 0.85;
    let (shadowed, contact_passes) = run_tone_test_pass(
        SIZE,
        &scene_rgba,
        &depth_rgba,
        &ToneParams {
            post: &post,
            exposure: 1.,
            hdr: false,
            time_seconds: 0.,
            grade: None,
            ssao_camera: Some(cam),
        },
        sun_dir.to_array(),
        Some(vp.to_cols_array_2d()),
    );
    assert_eq!(
        contact_passes, 4,
        "contact shadows reuse the 3 half-res SSAO passes + tone pass"
    );

    let px = |buf: &[u8], x: u32, y: u32| buf[((y * SIZE + x) * 4) as usize];
    let base_seam = px(&baseline, shadow_x, shadow_y);
    let base_open = px(&baseline, open_x, open_y);
    assert_eq!(base_seam, base_open, "disabled baseline must be uniform");

    let seam_luma = px(&shadowed, shadow_x, shadow_y);
    let open_luma = px(&shadowed, open_x, open_y);
    assert!(
        open_luma >= base_open.saturating_sub(2),
        "unoccluded floor must stay bright: open={open_luma}, baseline={base_open}"
    );
    assert!(
        seam_luma + 30 < open_luma,
        "contact-shadowed floor seam must darken measurably vs open floor: seam={seam_luma} at ({shadow_x},{shadow_y}), open={open_luma} at ({open_x},{open_y})"
    );

    // Enabling SSAO alongside contact shadows shares the same 3 half-res passes (4 total, zero extra targets).
    post.ssao.enabled = true;
    post.ssao.radius = 0.5;
    post.ssao.intensity = 0.9;
    let (combined, combined_passes) = run_tone_test_pass(
        SIZE,
        &scene_rgba,
        &depth_rgba,
        &ToneParams {
            post: &post,
            exposure: 1.,
            hdr: false,
            time_seconds: 0.,
            grade: None,
            ssao_camera: Some(cam),
        },
        sun_dir.to_array(),
        Some(vp.to_cols_array_2d()),
    );
    assert_eq!(
        combined_passes, 4,
        "SSAO + contact shadows must share the single 3-pass half-res bilateral pipeline + tone pass"
    );
    let combined_seam = px(&combined, shadow_x, shadow_y);
    let combined_open = px(&combined, open_x, open_y);
    assert!(
        combined_seam + 30 < combined_open,
        "combined half-res SSAO + contact shadows must keep seam dark vs open floor: seam={combined_seam}, open={combined_open}"
    );
}

#[cfg(feature = "native")]
#[test]
fn hw_bilinear_bloom_fxaa_and_fused_tone_lut_parity_and_direct_swapchain_compose() {
    let (device, queue) = native_test_device();
    let size = 64u32;
    let half = size / 2;
    let make_tex = |label, dim, format, extra: wgpu::TextureUsages| {
        device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d {
                width: dim,
                height: dim,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::RENDER_ATTACHMENT
                | extra,
            view_formats: &[],
        })
    };
    // Bright central square on a dark background exercises bloom extract, 5-tap blur, and FXAA.
    let mut hdr_pixels = vec![0u16; (size * size * 4) as usize];
    // IEEE-754 binary16 constants: 1.0 = 0x3C00, 3.5 = 0x4300, 0.0625 = 0x2C00.
    let f16_one: u16 = 0x3C00;
    let f16_bright: u16 = 0x4300;
    let f16_dark: u16 = 0x2C00;
    for y in 0..size {
        for x in 0..size {
            let idx = ((y * size + x) * 4) as usize;
            let inside = (24..40).contains(&x) && (24..40).contains(&y);
            let v = if inside { f16_bright } else { f16_dark };
            hdr_pixels[idx] = v;
            hdr_pixels[idx + 1] = v;
            hdr_pixels[idx + 2] = v;
            hdr_pixels[idx + 3] = f16_one;
        }
    }
    let run_mode = |linear_filtering: bool, with_lut: bool, with_fxaa: bool| -> (Vec<u8>, usize) {
        let scene = make_tex(
            "hdr_scene",
            size,
            wgpu::TextureFormat::Rgba16Float,
            wgpu::TextureUsages::COPY_DST,
        );
        queue.write_texture(
            scene.as_image_copy(),
            bytemuck::cast_slice(&hdr_pixels),
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(size * 8),
                rows_per_image: Some(size),
            },
            wgpu::Extent3d {
                width: size,
                height: size,
                depth_or_array_layers: 1,
            },
        );
        let depth = make_tex(
            "depth",
            size,
            wgpu::TextureFormat::Rgba8Unorm,
            wgpu::TextureUsages::empty(),
        );
        let bloom_a = make_tex(
            "bloom_a",
            half,
            wgpu::TextureFormat::Rgba16Float,
            wgpu::TextureUsages::empty(),
        );
        let bloom_b = make_tex(
            "bloom_b",
            half,
            wgpu::TextureFormat::Rgba16Float,
            wgpu::TextureUsages::empty(),
        );
        let ssao_a = make_tex(
            "ssao_a",
            half,
            wgpu::TextureFormat::Rgba8Unorm,
            wgpu::TextureUsages::empty(),
        );
        let ssao_b = make_tex(
            "ssao_b",
            half,
            wgpu::TextureFormat::Rgba8Unorm,
            wgpu::TextureUsages::empty(),
        );
        let tone_tex = make_tex("tone", size, DISPLAY_FORMAT, wgpu::TextureUsages::COPY_SRC);
        let aa_tex = make_tex("aa", size, DISPLAY_FORMAT, wgpu::TextureUsages::COPY_SRC);
        let mut tone = Tone::new(&device, DISPLAY_FORMAT, true, linear_filtering, None);
        let bindings = tone.bind(
            &device,
            Textures {
                scene: &scene.create_view(&Default::default()),
                bloom_a: &bloom_a.create_view(&Default::default()),
                bloom_b: &bloom_b.create_view(&Default::default()),
                ssao_a: &ssao_a.create_view(&Default::default()),
                ssao_b: &ssao_b.create_view(&Default::default()),
                depth: &depth.create_view(&Default::default()),
                tone: &tone_tex.create_view(&Default::default()),
                antialiased: &aa_tex.create_view(&Default::default()),
            },
        );
        let grade = with_lut
            .then(|| {
                tone.lut
                    .preset_grade(&device, &queue, engine_model::LutPreset::CinematicWarm)
            })
            .flatten();
        let mut post = PostProcessSettings::default();
        post.bloom.enabled = true;
        post.bloom.threshold = 1.0;
        post.bloom.strength = 0.6;
        post.bloom.radius = 1.0;
        post.fxaa = with_fxaa;
        let mut encoder = device.create_command_encoder(&Default::default());
        let passes = tone.process_with_lighting(
            &queue,
            &mut encoder,
            &bindings,
            &ToneParams {
                post: &post,
                exposure: 1.0,
                hdr: true,
                time_seconds: 0.0,
                grade: grade.as_ref(),
                ssao_camera: None,
            },
            DEFAULT_CONTACT_SUN_DIR,
            None,
        );
        let out_tex = if with_fxaa { &aa_tex } else { &tone_tex };
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("post parity readback"),
            size: u64::from(size * size * 4),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        encoder.copy_texture_to_buffer(
            out_tex.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(size * 4),
                    rows_per_image: Some(size),
                },
            },
            wgpu::Extent3d {
                width: size,
                height: size,
                depth_or_array_layers: 1,
            },
        );
        queue.submit(Some(encoder.finish()));
        let slice = readback.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |res| {
            let _ = tx.send(res);
        });
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        rx.recv().unwrap().unwrap();
        let data = slice.get_mapped_range().unwrap().to_vec();
        readback.unmap();
        (data, passes)
    };

    // 1. Hardware bilinear 5-tap Bloom + fused Tone+LUT + FXAA matches WebGL2 fallback closely
    //    and uses 5 passes (3 bloom + 1 fused tone+LUT + 1 FXAA, instead of 6 with separate LUT).
    let (fb_px, fb_passes) = run_mode(false, true, true);
    let (hw_px, hw_passes) = run_mode(true, true, true);
    assert_eq!(fb_passes, 5, "3 bloom + 1 fused tone+LUT + 1 FXAA");
    assert_eq!(hw_passes, 5, "3 bloom + 1 fused tone+LUT + 1 FXAA");
    let max_diff = fb_px
        .iter()
        .zip(&hw_px)
        .map(|(&a, &b)| a.abs_diff(b))
        .max()
        .unwrap_or(0);
    assert!(
        max_diff <= 2,
        "hardware-bilinear 5-tap bloom + FXAA must match fallback within 2/255, got max_diff={max_diff}"
    );
    // Without FXAA, fused Tone+LUT + bloom uses 4 passes (not 5).
    let (_, no_fxaa_passes) = run_mode(true, true, false);
    assert_eq!(no_fxaa_passes, 4, "3 bloom + 1 fused tone+LUT");

    // 2. Full SceneRenderer direct swapchain compose eliminates the Compose blit pass
    //    (composition_pass_count == 0, post_pass_count == 1 even with LUT active) while
    //    letterboxed / scaled resolutions retain Compose cleanly.
    let mut renderer = pollster::block_on(crate::SceneRenderer::create_native_offscreen([64, 64]))
        .expect("native offscreen renderer");
    renderer.set_grid(false);
    renderer.set_gizmos(false);
    let pipe_entity: super::super::RenderEntity = serde_json::from_value(serde_json::json!({
        "id": "e8990000-0000-4000-8000-000000000001",
        "label": "DirectPostPipe",
        "kind": "none",
        "translation": [0.0, 0.0, 0.0],
        "rotation": [0.0, 0.0, 0.0, 1.0],
        "scale": [1.0, 1.0, 1.0],
        "color": [1.0, 1.0, 1.0],
        "role": "object",
        "active": true,
        "render_pipeline": {
            "hdr": "auto",
            "post": {
                "tone_mapping": "aces",
                "lut_preset": "cinematic_warm",
                "fxaa": false
            }
        }
    }))
    .unwrap();
    let cube: super::super::RenderEntity = serde_json::from_value(serde_json::json!({
        "id": "e8990000-0000-4000-8000-000000000002",
        "label": "Cube",
        "kind": "box",
        "translation": [0.0, 0.0, 0.0],
        "rotation": [0.0, 0.0, 0.0, 1.0],
        "scale": [2.0, 2.0, 2.0],
        "color": [0.8, 0.4, 0.2],
        "role": "object",
        "active": true
    }))
    .unwrap();
    let entities = [pipe_entity, cube.clone()];
    pollster::block_on(renderer.prepare_scene_render_pipeline(&entities).unwrap()).unwrap();
    renderer.draw_entities(&entities, &[]).unwrap();
    let direct_frame = renderer.capture_rgba().unwrap();
    let caps: serde_json::Value = serde_json::from_str(&renderer.capabilities_json()).unwrap();
    assert_eq!(caps["render_pipeline"]["post_pass_count"], 1);
    assert_eq!(caps["render_pipeline"]["composition_pass_count"], 0);
    assert_eq!(caps["render_pipeline"]["direct_swapchain_compose"], true);
    assert_eq!(caps["render_pipeline"]["post_linear_filtering"], true);

    // Direct swapchain compose with FXAA enabled: 2 post passes (fused Tone+LUT + FXAA directly
    // into offscreen output), 0 compose passes.
    let fxaa_pipe: super::super::RenderEntity = serde_json::from_value(serde_json::json!({
        "id": "e8990000-0000-4000-8000-000000000001",
        "label": "DirectPostPipe",
        "kind": "none",
        "translation": [0.0, 0.0, 0.0],
        "rotation": [0.0, 0.0, 0.0, 1.0],
        "scale": [1.0, 1.0, 1.0],
        "color": [1.0, 1.0, 1.0],
        "role": "object",
        "active": true,
        "render_pipeline": {
            "hdr": "auto",
            "post": {
                "tone_mapping": "aces",
                "lut_preset": "cinematic_warm",
                "fxaa": true
            }
        }
    }))
    .unwrap();
    let fxaa_entities = [fxaa_pipe, cube];
    renderer.draw_entities(&fxaa_entities, &[]).unwrap();
    let caps_fxaa: serde_json::Value = serde_json::from_str(&renderer.capabilities_json()).unwrap();
    assert_eq!(caps_fxaa["render_pipeline"]["post_pass_count"], 2);
    assert_eq!(caps_fxaa["render_pipeline"]["composition_pass_count"], 0);
    assert_eq!(
        caps_fxaa["render_pipeline"]["direct_swapchain_compose"],
        true
    );

    // Letterboxed resolution falls back cleanly to Compose (composition_pass_count > 0) and
    // selecting an entity also falls back cleanly so editor overlays draw before Compose.
    renderer.select("e8990000-0000-4000-8000-000000000002");
    renderer.draw_entities(&entities, &[]).unwrap();
    let caps_sel: serde_json::Value = serde_json::from_str(&renderer.capabilities_json()).unwrap();
    assert_eq!(caps_sel["render_pipeline"]["composition_pass_count"], 1);
    assert_eq!(
        caps_sel["render_pipeline"]["direct_swapchain_compose"],
        false
    );
    // Clear selection and verify non-empty rendered output matched direct path cleanly.
    assert!(
        direct_frame.rgba.iter().any(|&b| b > 0),
        "direct swapchain compose must produce rendered pixels"
    );
}

#[test]
fn wave6_compute_post_wgsl_shaders_validate_with_strict_naga_caps() {
    assert!(
        !UBER_POST_WGSL.contains("mat4x4"),
        "uber_post.wgsl must use scalar projection reconstruction with zero mat4x4 ops"
    );
    for (label, source, expected_entries) in [
        (
            "uber_post.wgsl",
            UBER_POST_WGSL,
            &["uber_ssao_contact_blur_1x", "uber_ssao_contact_blur_4x"][..],
        ),
        (
            "bloom_compute.wgsl",
            BLOOM_COMPUTE_WGSL,
            &["bloom_extract_down", "bloom_dual_down", "bloom_dual_up"][..],
        ),
        (
            "tone_fxaa_compute.wgsl",
            TONE_FXAA_COMPUTE_WGSL,
            &[
                "tone_only_compute",
                "tone_graded_compute",
                "tone_fxaa_compute",
                "tone_graded_fxaa_compute",
            ][..],
        ),
    ] {
        let module = naga::front::wgsl::parse_str(source)
            .unwrap_or_else(|err| panic!("{label}:\n{}", err.emit_to_string(source)));
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .unwrap_or_else(|err| panic!("{label} must pass strict WebGPU validation: {err:?}"));
        let names: Vec<&str> = module
            .entry_points
            .iter()
            .map(|ep| ep.name.as_str())
            .collect();
        for &entry in expected_entries {
            assert!(
                names.contains(&entry),
                "{label} missing expected entry point {entry}; found {names:?}"
            );
        }
    }
}

#[cfg(feature = "native")]
fn native_compute_test_device() -> Option<(wgpu::Device, wgpu::Queue)> {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        compatible_surface: None,
        force_fallback_adapter: false,
        apply_limit_buckets: false,
    }))
    .ok()?;
    pollster::block_on(
        adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("Wave6 compute post native test device"),
            required_features: wgpu::Features::empty(),
            required_limits: wgpu::Limits::defaults()
                .using_resolution(adapter.limits())
                .using_alignment(adapter.limits()),
            memory_hints: wgpu::MemoryHints::default(),
            trace: wgpu::Trace::Off,
            experimental_features: wgpu::ExperimentalFeatures::disabled(),
        }),
    )
    .ok()
}

#[cfg(feature = "native")]
#[test]
fn wave6_live_gpu_lds_ssao_contact_blur_and_3d_lut_fused_tone_fxaa_parity() {
    let Some((device, queue)) = native_compute_test_device() else {
        return;
    };
    let size = 64u32;
    let half = size / 2;

    // 1. Hardware 3D LUT + Fused Tone+3D LUT+FXAA Compute vs 2D-strip Fragment Reference parity.
    let mut hdr_pixels = vec![0u16; (size * size * 4) as usize];
    let f16_one: u16 = 0x3C00;
    let f16_bright: u16 = 0x4200; // 3.0
    let f16_mid: u16 = 0x3800; // 0.5
    let f16_dark: u16 = 0x2C00; // 0.0625
    for y in 0..size {
        for x in 0..size {
            let idx = ((y * size + x) * 4) as usize;
            let diag = (x as i32 - y as i32).abs() < 4;
            let inside = (22..42).contains(&x) && (22..42).contains(&y);
            let (r, g, b) = if inside {
                (f16_bright, f16_mid, f16_dark)
            } else if diag {
                (f16_mid, f16_one, f16_mid)
            } else {
                (f16_dark, f16_dark, f16_mid)
            };
            hdr_pixels[idx] = r;
            hdr_pixels[idx + 1] = g;
            hdr_pixels[idx + 2] = b;
            hdr_pixels[idx + 3] = f16_one;
        }
    }

    let run_pipeline = |compute_mode: bool,
                        with_bloom: bool,
                        with_lut: bool,
                        with_fxaa: bool|
     -> (Vec<u8>, usize, bool, bool, bool) {
        let make_tex = |label, dim, format, extra: wgpu::TextureUsages| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d {
                    width: dim,
                    height: dim,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::RENDER_ATTACHMENT
                    | extra,
                view_formats: &[],
            })
        };
        let scene = make_tex(
            "scene",
            size,
            wgpu::TextureFormat::Rgba16Float,
            wgpu::TextureUsages::COPY_DST,
        );
        queue.write_texture(
            scene.as_image_copy(),
            bytemuck::cast_slice(&hdr_pixels),
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(size * 8),
                rows_per_image: Some(size),
            },
            wgpu::Extent3d {
                width: size,
                height: size,
                depth_or_array_layers: 1,
            },
        );
        let depth_packed = make_tex(
            "depth_packed",
            size,
            wgpu::TextureFormat::Rgba8Unorm,
            wgpu::TextureUsages::empty(),
        );
        let depth_hw = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("depth_hw"),
            size: wgpu::Extent3d {
                width: size,
                height: size,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Depth24Plus,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let storage_flag = if compute_mode {
            wgpu::TextureUsages::STORAGE_BINDING
        } else {
            wgpu::TextureUsages::empty()
        };
        let bloom_a = make_tex(
            "bloom_a",
            half,
            wgpu::TextureFormat::Rgba16Float,
            storage_flag,
        );
        let bloom_b = make_tex(
            "bloom_b",
            half,
            wgpu::TextureFormat::Rgba16Float,
            storage_flag,
        );
        let ssao_a = make_tex(
            "ssao_a",
            half,
            wgpu::TextureFormat::Rgba8Unorm,
            storage_flag,
        );
        let ssao_b = make_tex(
            "ssao_b",
            half,
            wgpu::TextureFormat::Rgba8Unorm,
            wgpu::TextureUsages::empty(),
        );

        let make_display = |label| {
            if compute_mode {
                let tex = device.create_texture(&wgpu::TextureDescriptor {
                    label: Some(label),
                    size: wgpu::Extent3d {
                        width: size,
                        height: size,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                        | wgpu::TextureUsages::TEXTURE_BINDING
                        | wgpu::TextureUsages::STORAGE_BINDING
                        | wgpu::TextureUsages::COPY_SRC,
                    view_formats: &[DISPLAY_FORMAT],
                });
                let srgb = tex.create_view(&wgpu::TextureViewDescriptor {
                    format: Some(DISPLAY_FORMAT),
                    usage: Some(
                        wgpu::TextureUsages::RENDER_ATTACHMENT
                            | wgpu::TextureUsages::TEXTURE_BINDING,
                    ),
                    ..Default::default()
                });
                let stor = tex.create_view(&wgpu::TextureViewDescriptor {
                    format: Some(wgpu::TextureFormat::Rgba8Unorm),
                    usage: Some(wgpu::TextureUsages::STORAGE_BINDING),
                    ..Default::default()
                });
                (tex, srgb, Some(stor))
            } else {
                let tex = make_tex(label, size, DISPLAY_FORMAT, wgpu::TextureUsages::COPY_SRC);
                let view = tex.create_view(&Default::default());
                (tex, view, None)
            }
        };
        let (tone_tex, tone_view, tone_storage) = make_display("tone");
        let (aa_tex, aa_view, aa_storage) = make_display("aa");

        let mut tone = Tone::new_with_compute(
            &device,
            DISPLAY_FORMAT,
            true,
            true,
            compute_mode,
            false,
            None,
        );
        assert_eq!(tone.compute_post_supported(), compute_mode);
        assert_eq!(tone.uses_3d_lut(), compute_mode);

        let depth_hw_view = depth_hw.create_view(&Default::default());
        let bindings = tone.bind_with_compute(
            &device,
            Textures {
                scene: &scene.create_view(&Default::default()),
                bloom_a: &bloom_a.create_view(&Default::default()),
                bloom_b: &bloom_b.create_view(&Default::default()),
                ssao_a: &ssao_a.create_view(&Default::default()),
                ssao_b: &ssao_b.create_view(&Default::default()),
                depth: &depth_packed.create_view(&Default::default()),
                tone: &tone_view,
                antialiased: &aa_view,
            },
            compute_mode.then_some(ComputeTargetInputs {
                size: [size, size],
                hdr: true,
                depth_hw_1x: Some(&depth_hw_view),
                depth_hw_4x: None,
                tone_storage: tone_storage.as_ref(),
                antialiased_storage: aa_storage.as_ref(),
            }),
        );
        let grade = with_lut
            .then(|| {
                tone.lut
                    .preset_grade(&device, &queue, engine_model::LutPreset::CinematicWarm)
            })
            .flatten();
        let mut post = PostProcessSettings::default();
        post.bloom.enabled = with_bloom;
        post.bloom.threshold = 1.0;
        post.bloom.strength = 0.5;
        post.bloom.radius = 1.0;
        post.fxaa = with_fxaa;

        let mut encoder = device.create_command_encoder(&Default::default());
        let passes = tone.process_with_lighting_and_uber_profiled(
            &queue,
            &mut encoder,
            &bindings,
            &ToneParams {
                post: &post,
                exposure: 1.0,
                hdr: true,
                time_seconds: 0.0,
                grade: grade.as_ref(),
                ssao_camera: None,
            },
            DEFAULT_CONTACT_SUN_DIR,
            None,
            None,
            None,
        );
        let out_tex = if with_fxaa { &aa_tex } else { &tone_tex };
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("wave6 post parity readback"),
            size: u64::from(size * size * 4),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        encoder.copy_texture_to_buffer(
            out_tex.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(size * 4),
                    rows_per_image: Some(size),
                },
            },
            wgpu::Extent3d {
                width: size,
                height: size,
                depth_or_array_layers: 1,
            },
        );
        queue.submit(Some(encoder.finish()));
        let slice = readback.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        rx.recv().unwrap().unwrap();
        let data = slice.get_mapped_range().unwrap().to_vec();
        readback.unmap();
        (
            data,
            passes,
            tone.last_bloom_compute(),
            tone.last_fused_tone_fxaa_compute(),
            tone.uses_3d_lut(),
        )
    };

    // 1a. Fused Tone + Hardware 3D LUT + LDS FXAA Compute (1 pass) vs Fragment 2D LUT + FXAA (2 passes).
    let (frag_px, frag_passes, frag_bloom_c, frag_fused, frag_3d) =
        run_pipeline(false, false, true, true);
    let (comp_px, comp_passes, _comp_bloom_c, comp_fused, comp_3d) =
        run_pipeline(true, false, true, true);
    assert_eq!(frag_passes, 2);
    assert!(!frag_bloom_c && !frag_fused && !frag_3d);
    assert_eq!(
        comp_passes, 1,
        "Fused Tone + 3D LUT + FXAA compute must run in 1 single pass"
    );
    assert!(comp_fused && comp_3d);
    let max_diff = frag_px
        .iter()
        .zip(&comp_px)
        .map(|(&a, &b)| a.abs_diff(b))
        .max()
        .unwrap_or(0);
    assert!(
        max_diff <= 3,
        "Fused Tone + 3D LUT + LDS FXAA compute must match 2D-strip fragment reference within 3/255, got max_diff={max_diff}"
    );

    // 1b. Compute Dual-Filter Bloom + Fused Tone + 3D LUT + FXAA runs in 2 passes total (1 bloom compute + 1 fused compute).
    let (bloom_comp_px, bloom_comp_passes, used_bloom_compute, used_fused, _) =
        run_pipeline(true, true, true, true);
    assert!(used_bloom_compute && used_fused);
    assert_eq!(bloom_comp_passes, 2);
    // Verify bright square produces a bloom halo onto adjacent dark pixels (x=19, y=32).
    let halo_no_bloom = comp_px[((32 * size + 19) * 4) as usize];
    let halo_with_bloom = bloom_comp_px[((32 * size + 19) * 4) as usize];
    assert!(
        halo_with_bloom > halo_no_bloom + 5,
        "Compute dual-filter bloom must create a bright halo around HDR emissive square: without={halo_no_bloom}, with={halo_with_bloom}"
    );

    // 2. End-to-end SceneRenderer test: 1-Pass LDS Compute SSAO + Contact Shadows + Bilateral Blur
    //    + Compute Dual-Filter Bloom + Hardware 3D LUT + Fused Tone/LUT/FXAA Compute.
    let Ok(mut renderer) =
        pollster::block_on(crate::SceneRenderer::create_native_offscreen([128, 128]))
    else {
        return;
    };
    renderer.set_grid(false);
    renderer.set_gizmos(false);
    // Select entity so direct swapchain compose yields to the intermediate storage target path,
    // exercising ALL 4 compute post stages together (uber SSAO+Contact, compute bloom, 3D LUT, fused FXAA).
    let scene: Vec<engine_core::RenderEntity> = serde_json::from_value(serde_json::json!([
        {
            "id": "e6000000-0000-4000-8000-000000000001",
            "label": "ComputePostPipe",
            "kind": "none",
            "translation": [0.0, 0.0, 0.0],
            "rotation": [0.0, 0.0, 0.0, 1.0],
            "scale": [1.0, 1.0, 1.0],
            "color": [1.0, 1.0, 1.0],
            "role": "object",
            "active": true,
            "render_pipeline": {
                "hdr": "auto",
                "post": {
                    "tone_mapping": "aces",
                    "lut_preset": "cinematic_warm",
                    "fxaa": true,
                    "bloom": { "enabled": true, "threshold": 0.8, "strength": 0.4, "radius": 1.0 },
                    "ssao": { "enabled": true, "radius": 0.6, "bias": 0.02, "intensity": 1.0 },
                    "contact_shadows": { "enabled": true, "length": 0.6, "thickness": 0.15, "intensity": 0.8 }
                }
            }
        },
        {
            "id": "e6000000-0000-4000-8000-000000000002",
            "label": "Floor",
            "kind": "box",
            "translation": [0.0, -1.0, 0.0],
            "rotation": [0.0, 0.0, 0.0, 1.0],
            "scale": [12.0, 0.2, 12.0],
            "color": [0.85, 0.85, 0.85],
            "role": "object",
            "active": true
        },
        {
            "id": "e6000000-0000-4000-8000-000000000003",
            "label": "OccluderBox",
            "kind": "box",
            "translation": [0.0, 0.0, 0.0],
            "rotation": [0.0, 0.0, 0.0, 1.0],
            "scale": [1.5, 1.8, 1.5],
            "color": [0.9, 0.5, 0.3],
            "role": "object",
            "active": true
        }
    ]))
    .unwrap();
    pollster::block_on(renderer.prepare_scene_render_pipeline(&scene).unwrap()).unwrap();
    renderer.select("e6000000-0000-4000-8000-000000000003");
    renderer.draw_entities(&scene, &[]).unwrap();
    let frame = renderer.capture_rgba().unwrap();
    assert!(
        renderer.gpu_failure().is_none(),
        "expected zero GPU faults under full compute post pipeline"
    );
    assert!(
        frame.rgba.iter().any(|&b| b > 10),
        "rendered compute-post frame must contain lit pixels"
    );
    let caps: serde_json::Value = serde_json::from_str(&renderer.capabilities_json()).unwrap();
    assert_eq!(caps["render_pipeline"]["compute_post_supported"], true);
    assert_eq!(caps["render_pipeline"]["lut_3d_hardware"], true);
    assert_eq!(caps["render_pipeline"]["uber_ssao_compute"], true);
    assert_eq!(caps["render_pipeline"]["bloom_compute"], true);
    assert_eq!(caps["render_pipeline"]["fused_tone_fxaa_compute"], true);
    // 1 uber SSAO+Contact+Blur + 1 compute dual-filter bloom + 1 fused Tone+3D LUT+FXAA = 3 passes (down from 8 fragment passes!).
    assert_eq!(
        caps["render_pipeline"]["post_pass_count"], 3,
        "Full compute post stack must execute in 3 passes instead of 8 fragment passes"
    );

    // 3. Direct parity test: 1-Pass LDS Compute SSAO + Contact Shadows + Bilateral Blur vs
    //    3-Pass Fragment SSAO + Contact Shadows + Bilateral Blur on identical geometry & depth.
    let eye = glam::Vec3::new(0.0, 2.5, 4.0);
    let target_pt = glam::Vec3::ZERO;
    let view_mat = glam::Mat4::look_at_rh(eye, target_pt, glam::Vec3::Y);
    let proj_mat = glam::Mat4::perspective_rh(45_f32.to_radians(), 1.0, 0.2, 50.0);
    let vp = proj_mat * view_mat;
    let inv_vp = vp.inverse();
    let sun_dir = glam::Vec3::new(0.85, 0.52, 0.0).normalize();
    let box_min = glam::Vec3::new(0.12, 0.0, -0.08);
    let box_max = glam::Vec3::new(0.50, 0.55, 0.08);
    let intersect_aabb = |origin: glam::Vec3, dir: glam::Vec3| -> Option<f32> {
        let mut t_min = 0.0_f32;
        let mut t_max = f32::INFINITY;
        for axis in 0..3 {
            let o = origin[axis];
            let d = dir[axis];
            if d.abs() < 1e-6 {
                if o < box_min[axis] || o > box_max[axis] {
                    return None;
                }
            } else {
                let inv_d = 1.0 / d;
                let mut t0 = (box_min[axis] - o) * inv_d;
                let mut t1 = (box_max[axis] - o) * inv_d;
                if t0 > t1 {
                    std::mem::swap(&mut t0, &mut t1);
                }
                t_min = t_min.max(t0);
                t_max = t_max.min(t1);
                if t_min > t_max {
                    return None;
                }
            }
        }
        (t_min > 0.0).then_some(t_min)
    };
    let mut scene_rgba = vec![0u8; (size * size * 4) as usize];
    let mut depth_rgba = vec![0u8; (size * size * 4) as usize];
    let mut depth_f32 = vec![1.0_f32; (size * size) as usize];
    for y in 0..size {
        for x in 0..size {
            let idx = ((y * size + x) * 4) as usize;
            scene_rgba[idx..idx + 4].copy_from_slice(&[200, 200, 200, 255]);
            let uv_x = (x as f32 + 0.5) / size as f32;
            let uv_y = (y as f32 + 0.5) / size as f32;
            let far_h = inv_vp * glam::Vec4::new(uv_x * 2.0 - 1.0, 1.0 - uv_y * 2.0, 1.0, 1.0);
            let dir = (far_h.truncate() / far_h.w - eye).normalize();
            let mut best_t = f32::INFINITY;
            if dir.y < -1e-5 {
                let t_floor = -eye.y / dir.y;
                if t_floor > 0.0 {
                    best_t = best_t.min(t_floor);
                }
            }
            if let Some(t_box) = intersect_aabb(eye, dir) {
                best_t = best_t.min(t_box);
            }
            let d = if best_t.is_finite() {
                let hit = eye + dir * best_t;
                let clip = vp * hit.extend(1.0);
                clip.z / clip.w
            } else {
                1.0
            };
            depth_f32[(y * size + x) as usize] = d;
            depth_rgba[idx..idx + 4].copy_from_slice(&pack_depth_rgba8(d));
        }
    }
    // Upload depth_f32 into a real Depth24Plus texture via a fullscreen frag_depth pass.
    let depth_src_r32 = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("uber parity depth r32"),
        size: wgpu::Extent3d {
            width: size,
            height: size,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::R32Float,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    queue.write_texture(
        depth_src_r32.as_image_copy(),
        bytemuck::cast_slice(&depth_f32),
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(size * 4),
            rows_per_image: Some(size),
        },
        wgpu::Extent3d {
            width: size,
            height: size,
            depth_or_array_layers: 1,
        },
    );
    let depth_hw_tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("uber parity depth24plus"),
        size: wgpu::Extent3d {
            width: size,
            height: size,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Depth24Plus,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });
    let depth_hw_view = depth_hw_tex.create_view(&Default::default());
    let copy_depth_wgsl = r#"
        @group(0) @binding(0) var src_d: texture_2d<f32>;
        @vertex fn vs(@builtin(vertex_index) idx: u32) -> @builtin(position) vec4<f32> {
            let pts = array<vec2<f32>, 3>(vec2(-1.0, -1.0), vec2(3.0, -1.0), vec2(-1.0, 3.0));
            return vec4<f32>(pts[idx], 0.0, 1.0);
        }
        @fragment fn fs(@builtin(position) pos: vec4<f32>) -> @builtin(frag_depth) f32 {
            return textureLoad(src_d, vec2<i32>(floor(pos.xy)), 0).r;
        }
    "#;
    let cd_mod = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: None,
        source: wgpu::ShaderSource::Wgsl(copy_depth_wgsl.into()),
    });
    let cd_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: None,
        entries: &[wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: false },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        }],
    });
    let cd_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout: &cd_bgl,
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: wgpu::BindingResource::TextureView(
                &depth_src_r32.create_view(&Default::default()),
            ),
        }],
    });
    let cd_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: None,
        bind_group_layouts: &[Some(&cd_bgl)],
        immediate_size: 0,
    });
    let cd_pipe = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: None,
        layout: Some(&cd_pl),
        vertex: wgpu::VertexState {
            module: &cd_mod,
            entry_point: Some("vs"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        fragment: Some(wgpu::FragmentState {
            module: &cd_mod,
            entry_point: Some("fs"),
            compilation_options: Default::default(),
            targets: &[],
        }),
        primitive: Default::default(),
        depth_stencil: Some(wgpu::DepthStencilState {
            format: wgpu::TextureFormat::Depth24Plus,
            depth_write_enabled: Some(true),
            depth_compare: Some(wgpu::CompareFunction::Always),
            stencil: Default::default(),
            bias: Default::default(),
        }),
        multisample: Default::default(),
        multiview_mask: None,
        cache: None,
    });

    let run_ssao_mode = |use_uber_compute: bool| -> (Vec<u8>, usize, bool) {
        let make_t = |label, dim, fmt, extra: wgpu::TextureUsages| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d {
                    width: dim,
                    height: dim,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: fmt,
                usage: wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::RENDER_ATTACHMENT
                    | extra,
                view_formats: &[],
            })
        };
        let scene_t = make_t(
            "s",
            size,
            wgpu::TextureFormat::Rgba8Unorm,
            wgpu::TextureUsages::COPY_DST,
        );
        let depth_p = make_t(
            "dp",
            size,
            wgpu::TextureFormat::Rgba8Unorm,
            wgpu::TextureUsages::COPY_DST,
        );
        queue.write_texture(
            scene_t.as_image_copy(),
            &scene_rgba,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(size * 4),
                rows_per_image: Some(size),
            },
            wgpu::Extent3d {
                width: size,
                height: size,
                depth_or_array_layers: 1,
            },
        );
        queue.write_texture(
            depth_p.as_image_copy(),
            &depth_rgba,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(size * 4),
                rows_per_image: Some(size),
            },
            wgpu::Extent3d {
                width: size,
                height: size,
                depth_or_array_layers: 1,
            },
        );
        let stor = if use_uber_compute {
            wgpu::TextureUsages::STORAGE_BINDING
        } else {
            wgpu::TextureUsages::empty()
        };
        let bloom_a = make_t(
            "ba",
            half,
            wgpu::TextureFormat::Rgba8Unorm,
            wgpu::TextureUsages::empty(),
        );
        let bloom_b = make_t(
            "bb",
            half,
            wgpu::TextureFormat::Rgba8Unorm,
            wgpu::TextureUsages::empty(),
        );
        let ssao_a = make_t("sa", half, wgpu::TextureFormat::Rgba8Unorm, stor);
        let ssao_b = make_t(
            "sb",
            half,
            wgpu::TextureFormat::Rgba8Unorm,
            wgpu::TextureUsages::empty(),
        );
        let tone_t = make_t("tt", size, DISPLAY_FORMAT, wgpu::TextureUsages::COPY_SRC);
        let aa_t = make_t("at", size, DISPLAY_FORMAT, wgpu::TextureUsages::COPY_SRC);

        let tone = Tone::new_with_compute(
            &device,
            DISPLAY_FORMAT,
            false,
            true,
            use_uber_compute,
            false,
            None,
        );
        let bindings = tone.bind_with_compute(
            &device,
            Textures {
                scene: &scene_t.create_view(&Default::default()),
                bloom_a: &bloom_a.create_view(&Default::default()),
                bloom_b: &bloom_b.create_view(&Default::default()),
                ssao_a: &ssao_a.create_view(&Default::default()),
                ssao_b: &ssao_b.create_view(&Default::default()),
                depth: &depth_p.create_view(&Default::default()),
                tone: &tone_t.create_view(&Default::default()),
                antialiased: &aa_t.create_view(&Default::default()),
            },
            use_uber_compute.then_some(ComputeTargetInputs {
                size: [size, size],
                hdr: false,
                depth_hw_1x: Some(&depth_hw_view),
                depth_hw_4x: None,
                tone_storage: None,
                antialiased_storage: None,
            }),
        );

        let mut post = PostProcessSettings {
            tone_mapping: ToneMapping::None,
            ..Default::default()
        };
        post.ssao.enabled = true;
        post.ssao.radius = 0.5;
        post.ssao.intensity = 0.9;
        post.contact_shadows.enabled = true;
        post.contact_shadows.length = 0.85;
        post.contact_shadows.thickness = 0.22;
        post.contact_shadows.intensity = 0.85;

        let forward = (target_pt - eye).normalize();
        let px_per_m = size as f32 / (2.0 * (22.5_f32.to_radians()).tan());
        let ssao_cam = SsaoCamera {
            inverse_view_projection: inv_vp.to_cols_array_2d(),
            eye: eye.to_array(),
            forward: forward.to_array(),
            pixels_per_meter: px_per_m,
            perspective: true,
        };
        let uber_cam = UberPostCamera {
            proj_scalars: [
                1.0 / proj_mat.x_axis.x,
                1.0 / proj_mat.y_axis.y,
                proj_mat.z_axis.z,
                proj_mat.w_axis.z,
            ],
            ndc_offset: [0.0, 0.0],
            view_matrix: view_mat,
            pixels_per_meter: px_per_m,
            perspective: true,
        };

        let mut enc = device.create_command_encoder(&Default::default());
        {
            let mut rpass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: None,
                color_attachments: &[],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &depth_hw_view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            rpass.set_pipeline(&cd_pipe);
            rpass.set_bind_group(0, &cd_bg, &[]);
            rpass.draw(0..3, 0..1);
        }
        let passes = tone.process_with_lighting_and_uber_profiled(
            &queue,
            &mut enc,
            &bindings,
            &ToneParams {
                post: &post,
                exposure: 1.0,
                hdr: false,
                time_seconds: 0.0,
                grade: None,
                ssao_camera: Some(ssao_cam),
            },
            sun_dir.to_array(),
            Some(vp.to_cols_array_2d()),
            use_uber_compute.then_some(uber_cam),
            None,
        );
        let rb = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: u64::from(size * size * 4),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        enc.copy_texture_to_buffer(
            tone_t.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &rb,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(size * 4),
                    rows_per_image: Some(size),
                },
            },
            wgpu::Extent3d {
                width: size,
                height: size,
                depth_or_array_layers: 1,
            },
        );
        queue.submit(Some(enc.finish()));
        let slice = rb.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        rx.recv().unwrap().unwrap();
        let data = slice.get_mapped_range().unwrap().to_vec();
        rb.unmap();
        (data, passes, tone.last_uber_ssao_compute())
    };

    let (frag_ssao, frag_ssao_passes, frag_used_uber) = run_ssao_mode(false);
    let (uber_ssao, uber_ssao_passes, uber_used_uber) = run_ssao_mode(true);
    assert!(!frag_used_uber);
    assert_eq!(
        frag_ssao_passes, 4,
        "Fragment SSAO+Contact uses 3 half-res + 1 tone"
    );
    assert!(uber_used_uber);
    assert_eq!(
        uber_ssao_passes, 2,
        "1-pass LDS compute SSAO+Contact uses 1 compute + 1 tone"
    );

    let mean_abs_diff: f64 = frag_ssao
        .iter()
        .zip(&uber_ssao)
        .map(|(&a, &b)| f64::from(a.abs_diff(b)))
        .sum::<f64>()
        / (frag_ssao.len() as f64);
    assert!(
        mean_abs_diff < 2.0,
        "1-pass LDS compute SSAO+Contact+Bilateral must closely match 3-pass fragment reference (mean_abs_diff={mean_abs_diff:.3})"
    );
}
