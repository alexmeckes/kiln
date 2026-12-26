use super::*;

#[test]
fn capabilities_json_reports_static_and_active_pipeline_fields() {
    let mut renderer = pollster::block_on(SceneRenderer::create_native_offscreen([160, 120]))
        .expect("native offscreen renderer");
    let initial: serde_json::Value =
        serde_json::from_str(&renderer.capabilities_json()).expect("valid initial JSON");
    assert_eq!(initial["debug_draw"]["component"], engine_model::DEBUG_DRAW);
    assert_eq!(initial["offscreen_capture"]["headless"], true);
    assert_eq!(
        initial["camera_modes"],
        serde_json::json!(["perspective", "orthographic", "2d"])
    );
    pollster::block_on(
        renderer
            .configure_render_pipeline(
                r#"{"post":{"exposure":1.25},"views":[{"id":"inset","size":[64,64],"rect":[0.5,0.5,0.4,0.4],"opacity":1.0,"camera":{"projection":"orthographic","target":[0,0,0],"yaw":0,"pitch":0,"distance":8,"ortho_height":3}}]}"#,
            )
            .expect("admission"),
    )
    .expect("configure");
    let active: serde_json::Value =
        serde_json::from_str(&renderer.capabilities_json()).expect("valid active JSON");
    assert_eq!(
        active["render_pipeline"]["max_active_target_bytes"],
        post::MAX_TARGET_BYTES
    );
    assert_eq!(active["render_pipeline"]["max_secondary_views"], 4);
    assert!(active["tone"].is_object());
    assert!(active["pixel"].is_object());
}

#[test]
fn select_present_mode_honors_supported_modes_and_falls_back_to_fifo() {
    let fifo_only = [wgpu::PresentMode::Fifo];
    assert_eq!(
        SceneRenderer::select_present_mode(Some(wgpu::PresentMode::Immediate), &fifo_only),
        wgpu::PresentMode::Fifo
    );
    assert_eq!(
        SceneRenderer::select_present_mode(None, &fifo_only),
        wgpu::PresentMode::Fifo
    );

    let all_modes = [
        wgpu::PresentMode::Fifo,
        wgpu::PresentMode::Mailbox,
        wgpu::PresentMode::Immediate,
    ];
    assert_eq!(
        SceneRenderer::select_present_mode(Some(wgpu::PresentMode::Immediate), &all_modes),
        wgpu::PresentMode::Immediate
    );
    assert_eq!(
        SceneRenderer::select_present_mode(Some(wgpu::PresentMode::Mailbox), &all_modes),
        wgpu::PresentMode::Mailbox
    );
    assert_eq!(
        SceneRenderer::select_present_mode(None, &all_modes),
        wgpu::PresentMode::Mailbox
    );
}

#[test]
fn ui_overlay_skips_redundant_uploads_when_pixels_are_unchanged() {
    let mut renderer = pollster::block_on(SceneRenderer::create_native_offscreen([32, 32]))
        .expect("native offscreen renderer");
    let frame_a = vec![128u8; 4 * 4 * 4];
    let mut frame_b = frame_a.clone();
    frame_b[0] = 255;

    assert_eq!(renderer.ui_overlay_uploads(), 0);
    renderer
        .set_ui_overlay(4, 4, &frame_a)
        .expect("first upload");
    assert_eq!(renderer.ui_overlay_uploads(), 1);

    // Identical pixels and dimensions skip GPU upload.
    renderer
        .set_ui_overlay(4, 4, &frame_a)
        .expect("unchanged upload skipped");
    assert_eq!(renderer.ui_overlay_uploads(), 1);

    // Any changed byte triggers a fresh upload.
    renderer
        .set_ui_overlay(4, 4, &frame_b)
        .expect("changed upload");
    assert_eq!(renderer.ui_overlay_uploads(), 2);

    // Repeating the changed frame skips again.
    renderer
        .set_ui_overlay(4, 4, &frame_b)
        .expect("unchanged changed-frame skipped");
    assert_eq!(renderer.ui_overlay_uploads(), 2);

    // Clearing invalidates the cached signature so re-uploading uploads again.
    renderer.clear_ui_overlay();
    renderer
        .set_ui_overlay(4, 4, &frame_b)
        .expect("upload after clear");
    assert_eq!(renderer.ui_overlay_uploads(), 3);

    // Partial region upload also invalidates the cached full-frame signature.
    renderer
        .set_ui_overlay_region([0, 0], [1, 1], &[1, 2, 3, 255])
        .expect("region upload");
    assert_eq!(renderer.ui_overlay_uploads(), 4);
    renderer
        .set_ui_overlay(4, 4, &frame_b)
        .expect("upload after region");
    assert_eq!(renderer.ui_overlay_uploads(), 5);
}

#[test]
fn frame_stats_camera_revision_and_sprite_batch_admission() {
    let mut renderer = pollster::block_on(SceneRenderer::create_native_offscreen([64, 64]))
        .expect("native offscreen renderer");

    // Camera revision starts at 0, stays unchanged on identical set_camera, bumps on change.
    let rev0 = renderer.camera_revision();
    let initial_camera = renderer.camera_json();
    renderer.set_camera(&initial_camera).expect("same camera");
    assert_eq!(renderer.camera_revision(), rev0);
    renderer.set_camera_2d(5.0, -3.0, 12.0).expect("move 2d");
    let rev1 = renderer.camera_revision();
    assert!(rev1 > rev0);
    renderer.set_camera_2d(5.0, -3.0, 12.0).expect("same 2d");
    assert_eq!(renderer.camera_revision(), rev1);

    // Frame stats track UI upload mode & bytes without JSON serialization.
    let stats0 = renderer.frame_stats();
    assert_eq!(stats0.ui_upload_mode, UiUploadMode::None);
    assert_eq!(stats0.ui_upload_bytes, 0);
    assert!(!stats0.backend.is_empty());

    let pixels = vec![255u8; 8 * 8 * 4];
    renderer.set_ui_overlay(8, 8, &pixels).expect("full upload");
    let stats1 = renderer.frame_stats();
    assert_eq!(stats1.ui_upload_mode, UiUploadMode::Full);
    assert_eq!(stats1.ui_upload_bytes, 8 * 8 * 4);

    renderer
        .set_ui_overlay(8, 8, &pixels)
        .expect("unchanged skipped");
    let stats2 = renderer.frame_stats();
    assert_eq!(stats2.ui_upload_mode, UiUploadMode::Skipped);
    assert_eq!(stats2.ui_upload_bytes, 0);

    renderer
        .set_ui_overlay_region([0, 0], [2, 2], &[1u8; 2 * 2 * 4])
        .expect("partial region");
    let stats3 = renderer.frame_stats();
    assert_eq!(stats3.ui_upload_mode, UiUploadMode::Partial);
    assert_eq!(stats3.ui_upload_bytes, 2 * 2 * 4);

    // Staged sprite batch textures appear in render_asset_ids, missing_textures, and has_missing_resources.
    let tex_id = "e".repeat(64);
    let shared = std::sync::Arc::new(engine_model::SpriteBatches2d {
        batches: vec![engine_model::SpriteBatch2d {
            texture: tex_id.clone(),
            filter: "linear".into(),
            layer: 0,
            blend: engine_model::SpriteBlend::Alpha,
            instances: vec![engine_model::SpriteInstance2d::default()],
        }],
    });
    renderer
        .set_sprite_batches_shared(std::sync::Arc::clone(&shared))
        .expect("stage batches");
    // Re-staging the same Arc hits the ptr_eq fast path.
    renderer
        .set_sprite_batches_shared(shared)
        .expect("stage same arc");
    let missing: Vec<String> =
        serde_json::from_str(&renderer.missing_textures(&[], Vec::new())).unwrap();
    assert!(missing.contains(&tex_id));
    assert!(renderer.has_missing_resources(&[]));
    let refs: serde_json::Value =
        serde_json::from_str(&renderer.render_asset_ids(&[], Vec::new())).unwrap();
    assert!(
        refs["textures"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v.as_str() == Some(tex_id.as_str()))
    );
}

#[test]
fn sprite_batches_end_to_end_rendering_blend_hdr_flip_rotation_and_buffer_reuse() {
    use sha2::{Digest, Sha256};
    let mut renderer = pollster::block_on(SceneRenderer::create_native_offscreen([128, 128]))
        .expect("native offscreen renderer");
    renderer.set_grid(false);
    renderer.set_gizmos(false);
    renderer.set_camera_2d(0.0, 0.0, 4.0).expect("2d camera");

    // 2x2 asymmetric RGBA texture: TL=Red, TR=Green, BL=Blue, BR=White.
    let quad_png = CapturedFrame {
        width: 2,
        height: 2,
        rgba: vec![
            255, 0, 0, 255, 0, 255, 0, 255, // top row: Red, Green
            0, 0, 255, 255, 255, 255, 255, 255, // bottom row: Blue, White
        ],
    }
    .png_bytes()
    .expect("quad png");
    let quad_tex = format!("{:x}", Sha256::digest(&quad_png));
    renderer
        .import_texture(&quad_tex, &quad_png)
        .expect("import quad texture");

    let white_png = CapturedFrame {
        width: 2,
        height: 2,
        rgba: vec![255; 2 * 2 * 4],
    }
    .png_bytes()
    .expect("white png");
    let white_tex = format!("{:x}", Sha256::digest(&white_png));
    renderer
        .import_texture(&white_tex, &white_png)
        .expect("import white texture");

    let pixel = |frame: &CapturedFrame, x: u32, y: u32| -> [u8; 4] {
        let idx = ((y * frame.width + x) * 4) as usize;
        [
            frame.rgba[idx],
            frame.rgba[idx + 1],
            frame.rgba[idx + 2],
            frame.rgba[idx + 3],
        ]
    };
    let draw_single =
        |renderer: &mut SceneRenderer, inst: engine_model::SpriteInstance2d| -> CapturedFrame {
            renderer
                .set_sprite_batches_shared(std::sync::Arc::new(engine_model::SpriteBatches2d {
                    batches: vec![engine_model::SpriteBatch2d {
                        texture: quad_tex.clone(),
                        filter: "nearest".into(),
                        layer: 0,
                        blend: engine_model::SpriteBlend::Alpha,
                        instances: vec![inst],
                    }],
                }))
                .expect("stage single batch");
            renderer
                .draw_entities_with_trails(&[], &[], &[])
                .expect("draw single batch");
            renderer.capture_rgba().expect("capture")
        };

    // 1) Unflipped 2x2 world-unit quad centered at (0, 0) covers pixels [32..96, 32..96].
    let base_inst = engine_model::SpriteInstance2d {
        id: 1,
        position: [0.0, 0.0, 0.0],
        size: [2.0, 2.0],
        anchor: [0.5, 0.5],
        ..Default::default()
    };
    let normal = draw_single(&mut renderer, base_inst);
    let tl = pixel(&normal, 48, 48);
    let tr = pixel(&normal, 80, 48);
    let bl = pixel(&normal, 48, 80);
    let br = pixel(&normal, 80, 80);
    assert!(tl[0] > 180 && tl[1] < 60 && tl[2] < 60, "TL red: {tl:?}");
    assert!(tr[1] > 180 && tr[0] < 60 && tr[2] < 60, "TR green: {tr:?}");
    assert!(bl[2] > 180 && bl[0] < 60 && bl[1] < 60, "BL blue: {bl:?}");
    assert!(
        br[0] > 180 && br[1] > 180 && br[2] > 180,
        "BR white: {br:?}"
    );

    // 2) flip_x swaps left and right quadrants.
    let flipped_x = draw_single(
        &mut renderer,
        engine_model::SpriteInstance2d {
            flip_x: true,
            ..base_inst
        },
    );
    let fx_tl = pixel(&flipped_x, 48, 48);
    let fx_tr = pixel(&flipped_x, 80, 48);
    assert!(
        fx_tl[1] > 180 && fx_tl[0] < 60,
        "flip_x TL green: {fx_tl:?}"
    );
    assert!(fx_tr[0] > 180 && fx_tr[1] < 60, "flip_x TR red: {fx_tr:?}");

    // 3) flip_y swaps top and bottom quadrants.
    let flipped_y = draw_single(
        &mut renderer,
        engine_model::SpriteInstance2d {
            flip_y: true,
            ..base_inst
        },
    );
    let fy_tl = pixel(&flipped_y, 48, 48);
    let fy_bl = pixel(&flipped_y, 48, 80);
    assert!(fy_tl[2] > 180 && fy_tl[0] < 60, "flip_y TL blue: {fy_tl:?}");
    assert!(fy_bl[0] > 180 && fy_bl[2] < 60, "flip_y BL red: {fy_bl:?}");

    // 4) 90-degree CCW rotation moves TR (Green) -> TL and TL (Red) -> BL.
    let rotated = draw_single(
        &mut renderer,
        engine_model::SpriteInstance2d {
            rotation: std::f32::consts::FRAC_PI_2,
            ..base_inst
        },
    );
    let rot_tl = pixel(&rotated, 48, 48);
    let rot_bl = pixel(&rotated, 48, 80);
    assert!(
        rot_tl[1] > 180 && rot_tl[0] < 60,
        "rot90 TL green: {rot_tl:?}"
    );
    assert!(
        rot_bl[0] > 180 && rot_bl[1] < 60,
        "rot90 BL red: {rot_bl:?}"
    );

    // 5) Additive blend + HDR tint (> 1.0) accumulates brighter than a single low-intensity sprite.
    let additive_one = engine_model::SpriteBatches2d {
        batches: vec![engine_model::SpriteBatch2d {
            texture: white_tex.clone(),
            filter: "nearest".into(),
            layer: 0,
            blend: engine_model::SpriteBlend::Additive,
            instances: vec![engine_model::SpriteInstance2d {
                id: 1,
                position: [0.0, 0.0, 0.0],
                size: [2.0, 2.0],
                anchor: [0.5, 0.5],
                tint: [0.25, 0.25, 0.05, 1.0],
                ..Default::default()
            }],
        }],
    };
    renderer
        .set_sprite_batches_shared(std::sync::Arc::new(additive_one))
        .expect("stage single additive");
    renderer
        .draw_entities_with_trails(&[], &[], &[])
        .expect("draw single additive");
    let single_center = pixel(&renderer.capture_rgba().expect("capture"), 64, 64);

    let additive_hdr = engine_model::SpriteBatches2d {
        batches: vec![engine_model::SpriteBatch2d {
            texture: white_tex.clone(),
            filter: "nearest".into(),
            layer: 0,
            blend: engine_model::SpriteBlend::Additive,
            instances: vec![
                engine_model::SpriteInstance2d {
                    id: 1,
                    position: [0.0, 0.0, 0.0],
                    size: [2.0, 2.0],
                    anchor: [0.5, 0.5],
                    tint: [1.8, 0.1, 0.05, 1.0],
                    ..Default::default()
                },
                engine_model::SpriteInstance2d {
                    id: 2,
                    position: [0.0, 0.0, 0.0],
                    size: [2.0, 2.0],
                    anchor: [0.5, 0.5],
                    tint: [0.1, 1.8, 0.05, 1.0],
                    ..Default::default()
                },
            ],
        }],
    };
    renderer
        .set_sprite_batches_shared(std::sync::Arc::new(additive_hdr))
        .expect("stage additive hdr");
    renderer
        .draw_entities_with_trails(&[], &[], &[])
        .expect("draw additive hdr");
    let hdr_center = pixel(&renderer.capture_rgba().expect("capture"), 64, 64);
    assert!(
        hdr_center[0] > single_center[0].saturating_add(40)
            && hdr_center[1] > single_center[1].saturating_add(40),
        "expected additive HDR brighter than single: single={single_center:?} hdr={hdr_center:?}"
    );

    // 6) Large >2MiB sprite upload (14,000 sprites) grows GPU buffer geometrically, reuses it
    // across count fluctuations, and avoids cpu_staging trims via chunked uploads.
    let make_many = |count: u32| {
        std::sync::Arc::new(engine_model::SpriteBatches2d {
            batches: vec![engine_model::SpriteBatch2d {
                texture: white_tex.clone(),
                filter: "nearest".into(),
                layer: 0,
                blend: engine_model::SpriteBlend::Alpha,
                instances: (0..count)
                    .map(|i| engine_model::SpriteInstance2d {
                        id: i + 1,
                        position: [
                            ((i % 100) as f32) * 0.02 - 1.0,
                            ((i / 100) as f32) * 0.01 - 0.7,
                            0.0,
                        ],
                        size: [0.02, 0.02],
                        ..Default::default()
                    })
                    .collect(),
            }],
        })
    };
    let batch_14k = make_many(14_000);
    renderer
        .set_sprite_batches_shared(std::sync::Arc::clone(&batch_14k))
        .expect("stage 14k");
    renderer
        .draw_entities_with_trails(&[], &[], &[])
        .expect("draw 14k #1");
    renderer
        .draw_entities_with_trails(&[], &[], &[])
        .expect("draw 14k #2");
    let stats_14k = renderer.frame_stats();
    assert_eq!(stats_14k.sprite_quads, 14_000);
    assert_eq!(stats_14k.sprite_batches, 1);
    let caps_14k: serde_json::Value =
        serde_json::from_str(&renderer.capabilities_json()).expect("caps 14k");
    let expected_min_bytes = 16_384 * std::mem::size_of::<sprites::Instance>();
    let buf_bytes_14k = caps_14k["sprites"]["instance_buffer_bytes"]
        .as_u64()
        .unwrap() as usize;
    assert!(
        buf_bytes_14k >= expected_min_bytes,
        "expected power-of-two GPU buffer >= {expected_min_bytes}, got {buf_bytes_14k}"
    );
    assert_eq!(
        caps_14k["cpu_staging"]["trims"],
        serde_json::json!([0, 0, 0])
    );

    // Fluctuating down to 10,000 sprites retains the same GPU buffer without shrinking.
    renderer
        .set_sprite_batches_shared(make_many(10_000))
        .expect("stage 10k");
    renderer
        .draw_entities_with_trails(&[], &[], &[])
        .expect("draw 10k");
    let caps_10k: serde_json::Value =
        serde_json::from_str(&renderer.capabilities_json()).expect("caps 10k");
    assert_eq!(
        caps_10k["sprites"]["instance_buffer_bytes"],
        caps_14k["sprites"]["instance_buffer_bytes"]
    );
    assert_eq!(
        caps_10k["cpu_staging"]["trims"],
        serde_json::json!([0, 0, 0])
    );
    // Non-2D-lit draws never re-upload the 20.5 KiB default lighting2d uniform buffer.
    assert_eq!(renderer.lighting2d_uploads, 0);

    // 7) Pooled Arc<SpriteBatches2d> interpolation reuses instance storage across alpha draws.
    let prev_arc = make_many(256);
    let curr_arc = make_many(256);
    renderer
        .set_interpolated_sprite_batches_shared(
            std::sync::Arc::clone(&prev_arc),
            std::sync::Arc::clone(&curr_arc),
            0.25,
        )
        .expect("interp 0.25");
    let pooled_ptr = renderer.sprite_batches().batches[0].instances.as_ptr();
    renderer
        .set_interpolated_sprite_batches_shared(prev_arc, curr_arc, 0.75)
        .expect("interp 0.75");
    assert_eq!(
        renderer.sprite_batches().batches[0].instances.as_ptr(),
        pooled_ptr
    );
}

#[cfg(feature = "native")]
#[test]
fn active_lighting2d_uniform_cache_skips_unchanged_uploads() {
    let mut renderer = pollster::block_on(SceneRenderer::create_native_offscreen([64, 64]))
        .expect("native offscreen renderer");
    assert_eq!(renderer.lighting2d_uploads, 0);

    let mut lamp: RenderEntity = serde_json::from_value(serde_json::json!({
        "id": "lamp-1",
        "label": "Lamp",
        "kind": "none",
        "translation": [0, 0, 0],
        "rotation": [0, 0, 0, 1],
        "scale": [1, 1, 1],
        "color": [1, 1, 1],
        "role": "object",
        "active": true
    }))
    .unwrap();
    lamp.light2d = Some(Box::new(engine_model::Light2dDefinition {
        color: [1.0, 0.8, 0.6],
        intensity: 2.0,
        radius: 4.0,
        ..Default::default()
    }));
    let entities = [lamp];

    // First active 2D-lit frame uploads once.
    renderer
        .draw_entities_with_trails(&entities, &[], &[])
        .expect("first lit frame");
    assert_eq!(renderer.lighting2d_uploads, 1);

    // Identical second active 2D-lit frame skips upload.
    renderer
        .draw_entities_with_trails(&entities, &[], &[])
        .expect("second identical lit frame");
    assert_eq!(renderer.lighting2d_uploads, 1);

    // Mutating light state triggers a fresh upload.
    let mut moved = entities.clone();
    moved[0].translation = [1.5, 0.0, 0.0];
    renderer
        .draw_entities_with_trails(&moved, &[], &[])
        .expect("moved lit frame");
    assert_eq!(renderer.lighting2d_uploads, 2);

    // Returning to inactive resets buffer to default once, then stays cached.
    renderer
        .draw_entities_with_trails(&[], &[], &[])
        .expect("reset to unlit");
    assert_eq!(renderer.lighting2d_uploads, 3);
    renderer
        .draw_entities_with_trails(&[], &[], &[])
        .expect("second unlit");
    assert_eq!(renderer.lighting2d_uploads, 3);
}

#[test]
fn instance_with_model_affine_cofactor_matches_full_inverse_transpose() {
    let shear = Mat4::from_cols_array(&[
        1.5, 0.3, -0.2, 0.0, //
        -0.4, 2.0, 0.5, 0.0, //
        0.1, -0.6, 0.75, 0.0, //
        4.0, -7.0, 2.5, 1.0,
    ]);
    let cases = [
        Mat4::IDENTITY,
        Mat4::from_scale_rotation_translation(
            Vec3::new(2.0, 0.5, 3.0),
            glam::Quat::from_euler(glam::EulerRot::YXZ, 0.7, -0.4, 1.1),
            Vec3::new(-5.0, 3.0, 12.0),
        ),
        Mat4::from_scale_rotation_translation(
            Vec3::new(-1.5, 2.5, 0.8),
            glam::Quat::from_rotation_x(0.9),
            Vec3::new(1.0, -2.0, 4.0),
        ),
        shear,
    ];
    assert_eq!(std::mem::size_of::<Instance>(), 96);
    for model in cases {
        let instance = Instance::with_model(model, [0.4, 0.5, 0.6], 0.3, 0.8);
        assert_eq!(instance.model_mat4(), model);
        assert_eq!(instance.meta, [0.0; 4]);
        let expected_n = model.inverse().transpose().to_cols_array_2d();
        for (col, (got_col, exp_col)) in instance
            .normal_matrix()
            .iter()
            .zip(&expected_n[..3])
            .enumerate()
        {
            for (row, (&got, &exp)) in got_col.iter().zip(&exp_col[..3]).enumerate() {
                assert!(
                    (got - exp).abs() < 1e-5,
                    "mismatch at [{col}][{row}]: got {got} expected {exp}",
                );
            }
        }
        let expected_neg = if model.determinant() < 0. { 2. } else { 0. };
        assert_eq!(instance.material[3], expected_neg);
    }
}

#[test]
fn sprite_domain_pipelines_render_and_reuse_bounded_cache_on_gpu() {
    use sha2::{Digest, Sha256};

    let mut renderer = pollster::block_on(SceneRenderer::create_native_offscreen([64, 64]))
        .expect("native offscreen renderer");
    renderer.set_grid(false);
    renderer.set_gizmos(false);
    renderer
        .set_camera(
            &serde_json::json!({
                "projection": "orthographic",
                "target": [0.0, 0.0, 0.0],
                "yaw": 0.0,
                "pitch": 0.0,
                "distance": 4.0,
                "ortho_height": 2.0,
                "fov_y": 0.8,
                "near": 0.05,
                "far": 100.0
            })
            .to_string(),
        )
        .unwrap();

    // Solid dark-blue 4x4 PNG texture for the sprite.
    let mut png = Vec::new();
    let img = image::RgbaImage::from_pixel(4, 4, image::Rgba([20, 40, 120, 255]));
    img.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .unwrap();
    let tex_id = format!("{:x}", Sha256::digest(&png));
    renderer.import_texture(&tex_id, &png).unwrap();

    let hit_flash_source = r#"
        fn sprite_effect(input: SpriteInput) -> SpriteOutput {
            var out = sprite_default(input);
            let f = clamp(param_flash(), 0.0, 1.0);
            out.base_color = vec4<f32>(mix(out.base_color.rgb, vec3<f32>(1.0, 1.0, 1.0), f), out.base_color.a);
            out.emission = vec3<f32>(f * 0.5);
            return out;
        }
    "#;
    let doc_a = serde_json::to_vec(&serde_json::json!({
        "format": "engine-material-program",
        "version": 1,
        "domain": "sprite",
        "label": "Hit Flash A",
        "parameters": {"flash": {"type": "float", "default": 0.0}},
        "source": hit_flash_source
    }))
    .unwrap();
    let id_a = format!("{:x}", Sha256::digest(&doc_a));
    let meta_a: serde_json::Value = serde_json::from_str(
        &pollster::block_on(renderer.import_material_program(&id_a, &doc_a).unwrap())
            .unwrap()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(meta_a["domain"], "sprite");
    assert_eq!(
        meta_a["shader_stages"],
        serde_json::json!(["sprite", "tilemap"])
    );

    // Distinct asset SHA-256 (different label & default) compiling to identical WGSL hits cache!
    let doc_b = serde_json::to_vec(&serde_json::json!({
        "format": "engine-material-program",
        "version": 1,
        "domain": "sprite",
        "label": "Hit Flash B",
        "parameters": {"flash": {"type": "float", "default": 0.5}},
        "source": hit_flash_source
    }))
    .unwrap();
    let id_b = format!("{:x}", Sha256::digest(&doc_b));
    assert_ne!(id_a, id_b);
    pollster::block_on(renderer.import_material_program(&id_b, &doc_b).unwrap()).unwrap();

    let doc_dissolve = serde_json::to_vec(&serde_json::json!({
        "format": "engine-material-program",
        "version": 1,
        "domain": "sprite",
        "label": "Dissolve",
        "parameters": {"threshold": {"type": "float", "default": 0.3}},
        "source": "fn sprite_effect(input: SpriteInput) -> SpriteOutput { var out = sprite_default(input); let n = engine_fbm2d(input.uv * 8.0); out.base_color.a *= step(param_threshold(), n); return out; }"
    }))
    .unwrap();
    let id_dissolve = format!("{:x}", Sha256::digest(&doc_dissolve));
    pollster::block_on(
        renderer
            .import_material_program(&id_dissolve, &doc_dissolve)
            .unwrap(),
    )
    .unwrap();

    let stats = renderer.sprite_pipeline_cache_stats();
    assert_eq!(stats.entries, 2);
    assert_eq!(stats.misses, 2);
    assert_eq!(stats.hits, 1);
    assert_eq!(stats.evictions, 0);

    // Render sprite with flash=0.0 vs flash=1.0 and verify pixel brightness changes cleanly.
    let make_sprite_entity = |flash: f64| -> RenderEntity {
        serde_json::from_value(serde_json::json!({
            "id": "e7960000-0000-4000-8000-000000000001",
            "label": "CustomSprite",
            "kind": "sprite",
            "translation": [0.0, 0.0, 0.0],
            "rotation": [0.0, 0.0, 0.0, 1.0],
            "scale": [1.0, 1.0, 1.0],
            "color": [1.0, 1.0, 1.0],
            "role": "actor",
            "active": true,
            "sprite": {
                "texture": tex_id,
                "size": [1.5, 1.5],
                "anchor": [0.5, 0.5],
                "uv_rect": [0.0, 0.0, 1.0, 1.0],
                "tint": [1.0, 1.0, 1.0, 1.0],
                "layer": 0,
                "flip_x": false,
                "flip_y": false
            },
            "surface": {
                "program": id_a,
                "parameters": {"flash": flash}
            }
        }))
        .unwrap()
    };

    renderer
        .draw_entities(&[make_sprite_entity(0.0)], &[])
        .unwrap();
    let normal_frame = renderer.capture_rgba().unwrap();

    renderer
        .draw_entities(&[make_sprite_entity(1.0)], &[])
        .unwrap();
    let flash_frame = renderer.capture_rgba().unwrap();

    let center = (32 * 64 + 32) * 4;
    assert_ne!(normal_frame.pixel_sha256(), flash_frame.pixel_sha256());
    assert!(
        flash_frame.rgba[center] > normal_frame.rgba[center] + 100,
        "expected hit-flash red channel to brighten: normal={} flash={}",
        normal_frame.rgba[center],
        flash_frame.rgba[center]
    );

    // Binding a Sprite-domain shader to a 3D box must fail with domain mismatch.
    let box_entity: RenderEntity = serde_json::from_value(serde_json::json!({
        "id": "e7960000-0000-4000-8000-000000000002",
        "label": "Box",
        "kind": "box",
        "translation": [0.0, 0.0, 0.0],
        "rotation": [0.0, 0.0, 0.0, 1.0],
        "scale": [1.0, 1.0, 1.0],
        "color": [1.0, 1.0, 1.0],
        "role": "prop",
        "active": true,
        "surface": {
            "program": id_a,
            "parameters": {"flash": 0.0}
        }
    }))
    .unwrap();
    let mismatch = renderer.draw_entities(&[box_entity], &[]).unwrap_err();
    assert!(
        mismatch.contains("domain"),
        "expected domain mismatch error, got: {mismatch}"
    );
}

#[test]
fn lighting2d_spot_cone_penumbra_falloff_32_lights_and_emissive_render_on_gpu() {
    use sha2::{Digest, Sha256};

    let mut renderer = pollster::block_on(SceneRenderer::create_native_offscreen([128, 128]))
        .expect("native offscreen renderer");
    renderer.set_grid(false);
    renderer.set_gizmos(false);
    renderer
        .set_camera(
            &serde_json::json!({
                "projection": "orthographic",
                "target": [0.0, 0.0, 0.0],
                "yaw": 0.0,
                "pitch": 0.0,
                "distance": 10.0,
                "ortho_height": 8.0,
                "fov_y": 0.8,
                "near": 0.05,
                "far": 100.0
            })
            .to_string(),
        )
        .unwrap();

    // White 4x4 PNG texture for lit receiver sprites.
    let mut png = Vec::new();
    let img = image::RgbaImage::from_pixel(4, 4, image::Rgba([255, 255, 255, 255]));
    img.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .unwrap();
    let tex_id = format!("{:x}", Sha256::digest(&png));
    renderer.import_texture(&tex_id, &png).unwrap();

    let world_to_pixel = |x: f32, y: f32| -> usize {
        let px = (((x + 4.0) / 8.0) * 128.0).clamp(0.0, 127.0) as usize;
        let py = (((4.0 - y) / 8.0) * 128.0).clamp(0.0, 127.0) as usize;
        (py * 128 + px) * 4
    };
    let make_env = || -> RenderEntity {
        serde_json::from_value(serde_json::json!({
            "id": "e7970000-0000-4000-8000-000000000001",
            "label": "DarkEnv",
            "kind": "empty",
            "translation": [0.0, 0.0, 0.0],
            "rotation": [0.0, 0.0, 0.0, 1.0],
            "scale": [1.0, 1.0, 1.0],
            "color": [1.0, 1.0, 1.0],
            "role": "env",
            "active": true,
            "light2d_environment": {"ambient": [0.0, 0.0, 0.0]}
        }))
        .unwrap()
    };
    let make_receiver =
        |id: &str, x: f32, y: f32, emissive: Option<([f32; 3], f32)>| -> RenderEntity {
            let mut recv = serde_json::json!({"mask": 1});
            if let Some((color, intensity)) = emissive {
                recv["emissive_color"] = serde_json::json!(color);
                recv["emissive_intensity"] = serde_json::json!(intensity);
            }
            serde_json::from_value(serde_json::json!({
                "id": id,
                "label": "Receiver",
                "kind": "sprite",
                "translation": [x, y, 0.0],
                "rotation": [0.0, 0.0, 0.0, 1.0],
                "scale": [1.0, 1.0, 1.0],
                "color": [1.0, 1.0, 1.0],
                "role": "prop",
                "active": true,
                "sprite": {
                    "texture": tex_id,
                    "size": [0.9, 0.9],
                    "anchor": [0.5, 0.5],
                    "uv_rect": [0.0, 0.0, 1.0, 1.0],
                    "tint": [1.0, 1.0, 1.0, 1.0],
                    "layer": 0,
                    "flip_x": false,
                    "flip_y": false
                },
                "light2d_receiver": recv
            }))
            .unwrap()
        };
    let make_light = |id: &str, x: f32, y: f32, light_json: serde_json::Value| -> RenderEntity {
        serde_json::from_value(serde_json::json!({
            "id": id,
            "label": "Light",
            "kind": "empty",
            "translation": [x, y, 0.0],
            "rotation": [0.0, 0.0, 0.0, 1.0],
            "scale": [1.0, 1.0, 1.0],
            "color": [1.0, 1.0, 1.0],
            "role": "light",
            "active": true,
            "light2d": light_json
        }))
        .unwrap()
    };

    // 1) Spotlight aimed +X: inside cone (+2, 0) bright, penumbra (+1.8, +0.9) mid, behind (-2, 0) dark.
    let spot = make_light(
        "e7970000-0000-4000-8000-000000000010",
        0.0,
        0.0,
        serde_json::json!({
            "color": [1.0, 1.0, 1.0],
            "intensity": 2.0,
            "radius": 6.0,
            "direction": [1.0, 0.0],
            "cone_angle_deg": 80.0,
            "inner_cone_angle_deg": 20.0,
            "falloff": 1.0
        }),
    );
    let inside = make_receiver("e7970000-0000-4000-8000-000000000002", 2.0, 0.0, None);
    let penumbra = make_receiver("e7970000-0000-4000-8000-000000000003", 1.8, 0.9, None);
    let outside = make_receiver("e7970000-0000-4000-8000-000000000004", -2.0, 0.0, None);
    renderer
        .draw_entities(&[make_env(), spot, inside.clone(), penumbra, outside], &[])
        .unwrap();
    let spot_frame = renderer.capture_rgba().unwrap();
    let r_inside = spot_frame.rgba[world_to_pixel(2.0, 0.0)];
    let r_penumbra = spot_frame.rgba[world_to_pixel(1.8, 0.9)];
    let r_outside = spot_frame.rgba[world_to_pixel(-2.0, 0.0)];
    assert!(
        r_inside > 180 && r_outside < 15 && r_penumbra > r_outside + 20 && r_penumbra < r_inside,
        "unexpected spot cone levels: inside={r_inside} penumbra={r_penumbra} outside={r_outside}"
    );

    // 2) Falloff exponent shapes radial attenuation (falloff=4.0 is strictly dimmer than 1.0).
    let point_default = make_light(
        "e7970000-0000-4000-8000-000000000011",
        0.0,
        0.0,
        serde_json::json!({"color": [1.0, 1.0, 1.0], "intensity": 1.5, "radius": 4.0, "falloff": 1.0}),
    );
    let point_steep = make_light(
        "e7970000-0000-4000-8000-000000000011",
        0.0,
        0.0,
        serde_json::json!({"color": [1.0, 1.0, 1.0], "intensity": 1.5, "radius": 4.0, "falloff": 4.0}),
    );
    renderer
        .draw_entities(&[make_env(), point_default, inside.clone()], &[])
        .unwrap();
    let r_falloff1 = renderer.capture_rgba().unwrap().rgba[world_to_pixel(2.0, 0.0)];
    renderer
        .draw_entities(&[make_env(), point_steep, inside.clone()], &[])
        .unwrap();
    let r_falloff4 = renderer.capture_rgba().unwrap().rgba[world_to_pixel(2.0, 0.0)];
    assert!(
        r_falloff1 > r_falloff4 + 30,
        "expected steeper falloff to darken mid-range receiver: f1={r_falloff1} f4={r_falloff4}"
    );

    // 3) Emissive receiver glows in total darkness with zero lights while plain receiver stays black.
    let dark_plain = make_receiver("e7970000-0000-4000-8000-000000000005", -2.0, 0.0, None);
    let dark_glow = make_receiver(
        "e7970000-0000-4000-8000-000000000006",
        2.0,
        0.0,
        Some(([0.0, 1.0, 0.5], 2.0)),
    );
    renderer
        .draw_entities(&[make_env(), dark_plain, dark_glow], &[])
        .unwrap();
    let emissive_frame = renderer.capture_rgba().unwrap();
    let p_plain = world_to_pixel(-2.0, 0.0);
    let p_glow = world_to_pixel(2.0, 0.0);
    assert!(
        emissive_frame.rgba[p_plain + 1] < 10
            && emissive_frame.rgba[p_glow + 1] > 180
            && emissive_frame.rgba[p_glow + 2] > 100,
        "unexpected emissive pixels: plain={:?} glow={:?}",
        &emissive_frame.rgba[p_plain..p_plain + 4],
        &emissive_frame.rgba[p_glow..p_glow + 4]
    );

    // 4) 32 simultaneous active 2D lights render cleanly and report exact capability counts.
    let mut thirty_two = vec![make_env(), inside];
    for i in 0..engine_model::MAX_LIGHTS2D {
        let angle = (i as f32 / engine_model::MAX_LIGHTS2D as f32) * std::f32::consts::TAU;
        thirty_two.push(make_light(
            &format!("e7970000-0000-4000-8000-{:012}", 100 + i),
            angle.cos() * 2.5,
            angle.sin() * 2.5,
            serde_json::json!({"color": [0.5, 0.8, 1.0], "intensity": 0.25, "radius": 5.0}),
        ));
    }
    renderer.draw_entities(&thirty_two, &[]).unwrap();
    let caps: serde_json::Value = serde_json::from_str(&renderer.capabilities_json()).unwrap();
    assert_eq!(caps["lighting2d"]["maximum_lights"], 32);
    assert_eq!(caps["lighting2d"]["active_lights"], 32);
    assert_eq!(caps["lighting2d"]["uniform_bytes"], 6688);
}

#[test]
fn lighting2d_normal_strength_specular_emissive_mask_and_hdr_bloom_render_on_gpu() {
    use sha2::{Digest, Sha256};

    let mut renderer = pollster::block_on(SceneRenderer::create_native_offscreen([128, 128]))
        .expect("native offscreen renderer");
    renderer.set_grid(false);
    renderer.set_gizmos(false);
    renderer
        .set_camera(
            &serde_json::json!({
                "projection": "orthographic",
                "target": [0.0, 0.0, 0.0],
                "yaw": 0.0,
                "pitch": 0.0,
                "distance": 10.0,
                "ortho_height": 8.0,
                "fov_y": 0.8,
                "near": 0.05,
                "far": 100.0
            })
            .to_string(),
        )
        .unwrap();

    let encode_png = |img: &image::RgbaImage| -> (String, Vec<u8>) {
        let mut bytes = Vec::new();
        img.write_to(
            &mut std::io::Cursor::new(&mut bytes),
            image::ImageFormat::Png,
        )
        .unwrap();
        let id = format!("{:x}", Sha256::digest(&bytes));
        (id, bytes)
    };

    let (white_id, white_png) = encode_png(&image::RgbaImage::from_pixel(
        4,
        4,
        image::Rgba([255, 255, 255, 255]),
    ));
    let (dark_id, dark_png) = encode_png(&image::RgbaImage::from_pixel(
        4,
        4,
        image::Rgba([25, 25, 25, 255]),
    ));
    // Tangent-space normal tilted strongly toward +X ([225, 128, 180] -> nx~+0.76, ny~0, nz~+0.41).
    let (normal_id, normal_png) = encode_png(&image::RgbaImage::from_pixel(
        4,
        4,
        image::Rgba([225, 128, 180, 255]),
    ));
    // Split emissive mask: left half black (x < 2), right half white (x >= 2).
    let mut split_img = image::RgbaImage::new(4, 4);
    for y in 0..4 {
        for x in 0..4 {
            let v = if x < 2 { 0 } else { 255 };
            split_img.put_pixel(x, y, image::Rgba([v, v, v, 255]));
        }
    }
    let (mask_id, mask_png) = encode_png(&split_img);

    renderer.import_texture(&white_id, &white_png).unwrap();
    renderer.import_texture(&dark_id, &dark_png).unwrap();
    renderer.import_texture(&normal_id, &normal_png).unwrap();
    renderer.import_texture(&mask_id, &mask_png).unwrap();

    let world_to_pixel = |x: f32, y: f32| -> usize {
        let px = (((x + 4.0) / 8.0) * 128.0).clamp(0.0, 127.0) as usize;
        let py = (((4.0 - y) / 8.0) * 128.0).clamp(0.0, 127.0) as usize;
        (py * 128 + px) * 4
    };
    let make_env = || -> RenderEntity {
        serde_json::from_value(serde_json::json!({
            "id": "e7980000-0000-4000-8000-000000000001",
            "label": "DarkEnv",
            "kind": "empty",
            "translation": [0.0, 0.0, 0.0],
            "rotation": [0.0, 0.0, 0.0, 1.0],
            "scale": [1.0, 1.0, 1.0],
            "color": [1.0, 1.0, 1.0],
            "role": "env",
            "active": true,
            "light2d_environment": {"ambient": [0.0, 0.0, 0.0]}
        }))
        .unwrap()
    };
    let make_light = |x: f32, y: f32, height: f32, intensity: f32| -> RenderEntity {
        serde_json::from_value(serde_json::json!({
            "id": "e7980000-0000-4000-8000-000000000002",
            "label": "Lamp",
            "kind": "empty",
            "translation": [x, y, 0.0],
            "rotation": [0.0, 0.0, 0.0, 1.0],
            "scale": [1.0, 1.0, 1.0],
            "color": [1.0, 1.0, 1.0],
            "role": "light",
            "active": true,
            "light2d": {
                "color": [1.0, 1.0, 1.0],
                "intensity": intensity,
                "radius": 6.0,
                "height": height
            }
        }))
        .unwrap()
    };
    let make_sprite = |tex: &str,
                       size: f32,
                       recv: serde_json::Value,
                       surface: Option<serde_json::Value>|
     -> RenderEntity {
        let mut obj = serde_json::json!({
            "id": "e7980000-0000-4000-8000-000000000003",
            "label": "Quad",
            "kind": "sprite",
            "translation": [0.0, 0.0, 0.0],
            "rotation": [0.0, 0.0, 0.0, 1.0],
            "scale": [1.0, 1.0, 1.0],
            "color": [1.0, 1.0, 1.0],
            "role": "prop",
            "active": true,
            "sprite": {
                "texture": tex,
                "size": [size, size],
                "anchor": [0.5, 0.5],
                "uv_rect": [0.0, 0.0, 1.0, 1.0],
                "tint": [1.0, 1.0, 1.0, 1.0],
                "layer": 0,
                "flip_x": false,
                "flip_y": false
            },
            "light2d_receiver": recv
        });
        if let Some(surface) = surface {
            obj["surface"] = surface;
        }
        serde_json::from_value(obj).unwrap()
    };

    // 1) Normal-map strength: light on -X side vs +X-tilted normal map.
    // strength=0.0 flattens normal to +Z (bright); strength=2.0 tilts away from -X light (dimmer).
    let lamp_left = make_light(-2.5, 0.0, 1.0, 2.5);
    let sprite_flat = make_sprite(
        &white_id,
        2.0,
        serde_json::json!({"normal_texture": normal_id, "normal_strength": 0.0}),
        None,
    );
    let sprite_relief = make_sprite(
        &white_id,
        2.0,
        serde_json::json!({"normal_texture": normal_id, "normal_strength": 2.0}),
        None,
    );
    renderer
        .draw_entities(&[make_env(), lamp_left.clone(), sprite_flat], &[])
        .unwrap();
    let r_strength0 = renderer.capture_rgba().unwrap().rgba[world_to_pixel(0.0, 0.0)];
    renderer
        .draw_entities(&[make_env(), lamp_left, sprite_relief], &[])
        .unwrap();
    let r_strength2 = renderer.capture_rgba().unwrap().rgba[world_to_pixel(0.0, 0.0)];
    assert!(
        r_strength0 > r_strength2 + 30,
        "expected normal_strength=2.0 tilted away from light to darken vs 0.0: s0={r_strength0} s2={r_strength2}"
    );

    // 2) Blinn-Phong 2D specular glint: dark albedo sprite brightens sharply with specular_intensity > 0.
    let lamp_overhead = make_light(0.0, 0.0, 1.5, 2.0);
    let matte = make_sprite(
        &dark_id,
        2.0,
        serde_json::json!({"specular_intensity": 0.0, "shininess": 16.0}),
        None,
    );
    let glossy = make_sprite(
        &dark_id,
        2.0,
        serde_json::json!({"specular_intensity": 2.5, "shininess": 16.0}),
        None,
    );
    renderer
        .draw_entities(&[make_env(), lamp_overhead.clone(), matte], &[])
        .unwrap();
    let r_matte = renderer.capture_rgba().unwrap().rgba[world_to_pixel(0.0, 0.0)];
    renderer
        .draw_entities(&[make_env(), lamp_overhead, glossy], &[])
        .unwrap();
    let r_glossy = renderer.capture_rgba().unwrap().rgba[world_to_pixel(0.0, 0.0)];
    assert!(
        r_glossy > r_matte + 80,
        "expected Blinn-Phong specular glint to brighten glossy sprite: matte={r_matte} glossy={r_glossy}"
    );

    // 3) Selective emissive_texture mask: left half dark, right half glowing in zero-ambient dark.
    let masked = make_sprite(
        &white_id,
        4.0,
        serde_json::json!({
            "emissive_color": [0.0, 1.0, 0.5],
            "emissive_intensity": 2.0,
            "emissive_texture": mask_id
        }),
        None,
    );
    renderer.draw_entities(&[make_env(), masked], &[]).unwrap();
    let mask_frame = renderer.capture_rgba().unwrap();
    let g_left = mask_frame.rgba[world_to_pixel(-1.0, 0.0) + 1];
    let g_right = mask_frame.rgba[world_to_pixel(1.0, 0.0) + 1];
    assert!(
        g_left < 10 && g_right > 180,
        "expected emissive_texture to mask left dark and right bright: left={g_left} right={g_right}"
    );

    // 4) Verified 2D HDR Bloom halo outside sprite silhouette for BOTH Light2dReceiver emissive
    // AND ProgramDomain::Sprite SpriteOutput.emission!
    let bloom_cfg = serde_json::json!({
        "hdr": "auto",
        "post": {
            "bloom": {
                "enabled": true,
                "strength": 1.5,
                "threshold": 1.0,
                "radius": 3.0
            }
        }
    })
    .to_string();
    let nobloom_cfg = serde_json::json!({
        "hdr": "auto",
        "post": {
            "bloom": {
                "enabled": false,
                "strength": 0.0,
                "threshold": 1.0,
                "radius": 2.0
            }
        }
    })
    .to_string();

    // Small 1.0x1.0 sprite centered at (0,0) spans [-0.5, +0.5]; sample halo outside at x = +0.75.
    let halo_idx = world_to_pixel(0.75, 0.0);
    let hdr_receiver = make_sprite(
        &dark_id,
        1.0,
        serde_json::json!({
            "emissive_color": [1.0, 0.15, 0.0],
            "emissive_intensity": 8.0
        }),
        None,
    );
    pollster::block_on(renderer.configure_render_pipeline(&nobloom_cfg).unwrap()).unwrap();
    renderer
        .draw_entities(&[make_env(), hdr_receiver.clone()], &[])
        .unwrap();
    let halo_off = renderer.capture_rgba().unwrap().rgba[halo_idx];

    pollster::block_on(renderer.configure_render_pipeline(&bloom_cfg).unwrap()).unwrap();
    renderer
        .draw_entities(&[make_env(), hdr_receiver], &[])
        .unwrap();
    let halo_recv_on = renderer.capture_rgba().unwrap().rgba[halo_idx];
    assert!(
        halo_off < 5 && halo_recv_on > 15,
        "expected HDR bloom halo outside Light2dReceiver emissive sprite: off={halo_off} on={halo_recv_on}"
    );

    // Custom ProgramDomain::Sprite outputting HDR SpriteOutput.emission also produces real bloom halo!
    let sprite_prog_bytes = serde_json::to_vec(&serde_json::json!({
        "format": "engine-material-program",
        "version": 1,
        "domain": "sprite",
        "label": "HDR Neon Glow",
        "source": "fn sprite_effect(input: SpriteInput) -> SpriteOutput { var out = sprite_default(input); out.emission = vec3<f32>(0.0, 8.0, 2.0); return out; }"
    }))
    .unwrap();
    let sprite_prog_id = format!("{:x}", Sha256::digest(&sprite_prog_bytes));
    pollster::block_on(
        renderer
            .import_material_program(&sprite_prog_id, &sprite_prog_bytes)
            .unwrap(),
    )
    .unwrap();
    let hdr_shader_sprite = make_sprite(
        &dark_id,
        1.0,
        serde_json::json!({}),
        Some(serde_json::json!({"program": sprite_prog_id})),
    );
    renderer
        .draw_entities(&[make_env(), hdr_shader_sprite], &[])
        .unwrap();
    let halo_shader_green = renderer.capture_rgba().unwrap().rgba[halo_idx + 1];
    assert!(
        halo_shader_green > 15,
        "expected HDR bloom halo outside ProgramDomain::Sprite emissive sprite: green={halo_shader_green}"
    );
}

#[test]
fn postfx_gamefeel_and_2d_soft_shadow_penumbra_render_on_gpu() {
    use sha2::{Digest, Sha256};

    let mut renderer = pollster::block_on(SceneRenderer::create_native_offscreen([128, 128]))
        .expect("native offscreen renderer");
    renderer.set_grid(false);
    renderer.set_gizmos(false);
    renderer
        .set_camera(
            &serde_json::json!({
                "projection": "orthographic",
                "target": [0.0, 0.0, 0.0],
                "yaw": 0.0,
                "pitch": 0.0,
                "distance": 10.0,
                "ortho_height": 8.0,
                "fov_y": 0.8,
                "near": 0.05,
                "far": 100.0
            })
            .to_string(),
        )
        .unwrap();

    let encode_png = |img: &image::RgbaImage| -> (String, Vec<u8>) {
        let mut bytes = Vec::new();
        img.write_to(
            &mut std::io::Cursor::new(&mut bytes),
            image::ImageFormat::Png,
        )
        .unwrap();
        let id = format!("{:x}", Sha256::digest(&bytes));
        (id, bytes)
    };
    let (gray_id, gray_png) = encode_png(&image::RgbaImage::from_pixel(
        4,
        4,
        image::Rgba([200, 200, 200, 255]),
    ));
    let (white_id, white_png) = encode_png(&image::RgbaImage::from_pixel(
        4,
        4,
        image::Rgba([255, 255, 255, 255]),
    ));
    let (black_id, black_png) = encode_png(&image::RgbaImage::from_pixel(
        4,
        4,
        image::Rgba([0, 0, 0, 255]),
    ));
    renderer.import_texture(&gray_id, &gray_png).unwrap();
    renderer.import_texture(&white_id, &white_png).unwrap();
    renderer.import_texture(&black_id, &black_png).unwrap();

    let pixel_at = |px: usize, py: usize| -> usize { (py * 128 + px) * 4 };
    let world_to_pixel = |x: f32, y: f32| -> usize {
        let px = (((x + 4.0) / 8.0) * 128.0).clamp(0.0, 127.0) as usize;
        let py = (((4.0 - y) / 8.0) * 128.0).clamp(0.0, 127.0) as usize;
        pixel_at(px, py)
    };
    let make_sprite = |id: &str,
                       tex: &str,
                       x: f32,
                       y: f32,
                       w: f32,
                       h: f32,
                       recv: Option<serde_json::Value>|
     -> RenderEntity {
        let mut obj = serde_json::json!({
            "id": id,
            "label": "Sprite",
            "kind": "sprite",
            "translation": [x, y, 0.0],
            "rotation": [0.0, 0.0, 0.0, 1.0],
            "scale": [1.0, 1.0, 1.0],
            "color": [1.0, 1.0, 1.0],
            "role": "prop",
            "active": true,
            "sprite": {
                "texture": tex,
                "size": [w, h],
                "anchor": [0.5, 0.5],
                "uv_rect": [0.0, 0.0, 1.0, 1.0],
                "tint": [1.0, 1.0, 1.0, 1.0],
                "layer": 0,
                "flip_x": false,
                "flip_y": false
            }
        });
        if let Some(recv) = recv {
            obj["light2d_receiver"] = recv;
        }
        serde_json::from_value(obj).unwrap()
    };

    let backdrop = make_sprite(
        "e7990000-0000-4000-8000-000000000001",
        &gray_id,
        0.0,
        0.0,
        9.0,
        9.0,
        None,
    );

    // 1) All-zero game-feel defaults match baseline render bit-for-bit.
    pollster::block_on(
        renderer
            .configure_render_pipeline(r#"{"post":{"tone_mapping":"none"}}"#)
            .unwrap(),
    )
    .unwrap();
    renderer
        .draw_entities(std::slice::from_ref(&backdrop), &[])
        .unwrap();
    let baseline = renderer.capture_rgba().unwrap();

    pollster::block_on(
        renderer
            .configure_render_pipeline(
                r#"{"post":{"tone_mapping":"none","vignette":0.0,"chromatic_aberration":0.0,"film_grain":0.0,"crt_scanlines":0.0}}"#,
            )
            .unwrap(),
    )
    .unwrap();
    renderer
        .draw_entities(std::slice::from_ref(&backdrop), &[])
        .unwrap();
    let explicit_zero = renderer.capture_rgba().unwrap();
    assert_eq!(baseline.pixel_sha256(), explicit_zero.pixel_sha256());

    // 2) Vignette darkens corners sharply while keeping center bright.
    pollster::block_on(
        renderer
            .configure_render_pipeline(r#"{"post":{"tone_mapping":"none","vignette":0.9}}"#)
            .unwrap(),
    )
    .unwrap();
    renderer
        .draw_entities(std::slice::from_ref(&backdrop), &[])
        .unwrap();
    let vig_frame = renderer.capture_rgba().unwrap();
    let center_r = vig_frame.rgba[pixel_at(64, 64)];
    let corner_r = vig_frame.rgba[pixel_at(4, 4)];
    assert!(
        center_r > 150 && corner_r + 50 < center_r,
        "expected vignette to darken corner vs center: center={center_r} corner={corner_r}"
    );

    // 3) Chromatic aberration splits R and B channels across an off-center high-contrast edge.
    let black_bg = make_sprite(
        "e7990000-0000-4000-8000-000000000002",
        &black_id,
        0.0,
        0.0,
        9.0,
        9.0,
        None,
    );
    let right_bar = make_sprite(
        "e7990000-0000-4000-8000-000000000003",
        &white_id,
        2.5,
        0.0,
        1.5,
        8.0,
        None,
    );
    pollster::block_on(
        renderer
            .configure_render_pipeline(
                r#"{"post":{"tone_mapping":"none","chromatic_aberration":0.0}}"#,
            )
            .unwrap(),
    )
    .unwrap();
    renderer
        .draw_entities(&[black_bg.clone(), right_bar.clone()], &[])
        .unwrap();
    let ca_off = renderer.capture_rgba().unwrap();
    let max_rb_off = (0..128)
        .map(|px| {
            let i = pixel_at(px, 64);
            ca_off.rgba[i].abs_diff(ca_off.rgba[i + 2])
        })
        .max()
        .unwrap();
    assert_eq!(max_rb_off, 0);

    pollster::block_on(
        renderer
            .configure_render_pipeline(
                r#"{"post":{"tone_mapping":"none","chromatic_aberration":1.0}}"#,
            )
            .unwrap(),
    )
    .unwrap();
    renderer.draw_entities(&[black_bg, right_bar], &[]).unwrap();
    let ca_on = renderer.capture_rgba().unwrap();
    let max_rb_on = (0..128)
        .map(|px| {
            let i = pixel_at(px, 64);
            ca_on.rgba[i].abs_diff(ca_on.rgba[i + 2])
        })
        .max()
        .unwrap();
    assert!(
        max_rb_on >= 25,
        "expected chromatic aberration R/B edge split >= 25, got {max_rb_on}"
    );

    // 4) CRT scanlines modulate alternating horizontal rows cleanly.
    pollster::block_on(
        renderer
            .configure_render_pipeline(r#"{"post":{"tone_mapping":"none","crt_scanlines":0.9}}"#)
            .unwrap(),
    )
    .unwrap();
    renderer
        .draw_entities(std::slice::from_ref(&backdrop), &[])
        .unwrap();
    let crt_frame = renderer.capture_rgba().unwrap();
    let even_r = crt_frame.rgba[pixel_at(64, 60)];
    let odd_r = crt_frame.rgba[pixel_at(64, 61)];
    assert!(
        even_r > odd_r + 40 && crt_frame.rgba[pixel_at(64, 62)] == even_r,
        "expected alternating CRT scanline modulation: even={even_r} odd={odd_r}"
    );

    // 5) Film grain is 100% deterministic and produces bounded non-zero luma variance.
    pollster::block_on(
        renderer
            .configure_render_pipeline(r#"{"post":{"tone_mapping":"none","film_grain":0.9}}"#)
            .unwrap(),
    )
    .unwrap();
    renderer
        .draw_entities(std::slice::from_ref(&backdrop), &[])
        .unwrap();
    let grain_a = renderer.capture_rgba().unwrap();
    renderer
        .draw_entities(std::slice::from_ref(&backdrop), &[])
        .unwrap();
    let grain_b = renderer.capture_rgba().unwrap();
    assert_eq!(grain_a.pixel_sha256(), grain_b.pixel_sha256());
    let mut distinct = std::collections::BTreeSet::new();
    for px in 48..80 {
        let v = grain_a.rgba[pixel_at(px, 64)];
        assert!(
            v.abs_diff(baseline.rgba[pixel_at(px, 64)]) <= 48,
            "grain amplitude exceeded bound: got {v}"
        );
        distinct.insert(v);
    }
    assert!(
        distinct.len() >= 10,
        "expected varied deterministic film grain across 32 pixels, got {} distinct values",
        distinct.len()
    );

    // 6) 2D soft-shadow penumbra (soft_radius > 0) produces smooth intermediate shadow gradient.
    pollster::block_on(
        renderer
            .configure_render_pipeline(r#"{"post":{"tone_mapping":"none"}}"#)
            .unwrap(),
    )
    .unwrap();
    let env: RenderEntity = serde_json::from_value(serde_json::json!({
        "id": "e7990000-0000-4000-8000-000000000010",
        "label": "DarkEnv",
        "kind": "empty",
        "translation": [0.0, 0.0, 0.0],
        "rotation": [0.0, 0.0, 0.0, 1.0],
        "scale": [1.0, 1.0, 1.0],
        "color": [1.0, 1.0, 1.0],
        "role": "env",
        "active": true,
        "light2d_environment": {"ambient": [0.0, 0.0, 0.0]}
    }))
    .unwrap();
    let floor = make_sprite(
        "e7990000-0000-4000-8000-000000000011",
        &white_id,
        0.0,
        0.0,
        9.0,
        9.0,
        Some(serde_json::json!({"mask": 1})),
    );
    let occluder: RenderEntity = serde_json::from_value(serde_json::json!({
        "id": "e7990000-0000-4000-8000-000000000012",
        "label": "Pillar",
        "kind": "empty",
        "translation": [-1.0, 0.0, 0.0],
        "rotation": [0.0, 0.0, 0.0, 1.0],
        "scale": [1.0, 1.0, 1.0],
        "color": [1.0, 1.0, 1.0],
        "role": "prop",
        "active": true,
        "light2d_occluder": {
            "vertices": [[-0.2, -0.8], [0.2, -0.8], [0.2, 0.8], [-0.2, 0.8]],
            "mask": 1,
            "enabled": true
        }
    }))
    .unwrap();
    let make_shadow_light = |soft_radius: f32| -> RenderEntity {
        serde_json::from_value(serde_json::json!({
            "id": "e7990000-0000-4000-8000-000000000013",
            "label": "SoftLamp",
            "kind": "empty",
            "translation": [-3.0, 0.0, 0.0],
            "rotation": [0.0, 0.0, 0.0, 1.0],
            "scale": [1.0, 1.0, 1.0],
            "color": [1.0, 1.0, 1.0],
            "role": "light",
            "active": true,
            "light2d": {
                "color": [1.0, 1.0, 1.0],
                "intensity": 2.0,
                "radius": 10.0,
                "soft_radius": soft_radius
            }
        }))
        .unwrap()
    };

    renderer
        .draw_entities(
            &[
                env.clone(),
                floor.clone(),
                occluder.clone(),
                make_shadow_light(0.0),
            ],
            &[],
        )
        .unwrap();
    let hard_frame = renderer.capture_rgba().unwrap();

    renderer
        .draw_entities(&[env, floor, occluder, make_shadow_light(0.9)], &[])
        .unwrap();
    let soft_frame = renderer.capture_rgba().unwrap();

    // Sample vertically across the upper shadow boundary at x = +1.5 (y from 0.0 in umbra to +3.5 lit).
    let count_intermediate = |frame: &CapturedFrame| -> usize {
        let mut values = std::collections::BTreeSet::new();
        for step in 0..48 {
            let y = (step as f32 / 47.0) * 3.5;
            let r = frame.rgba[world_to_pixel(1.5, y)];
            if r > 15 && r < 140 {
                values.insert(r);
            }
        }
        values.len()
    };
    let hard_mid = count_intermediate(&hard_frame);
    let soft_mid = count_intermediate(&soft_frame);
    assert!(
        soft_mid >= 6 && soft_mid > hard_mid,
        "expected smooth multi-level penumbra with soft_radius=0.9: soft_mid={soft_mid} hard_mid={hard_mid}"
    );
    // Deep umbra directly behind pillar stays dark; far outside stays brightly lit.
    assert!(soft_frame.rgba[world_to_pixel(0.5, 0.0)] < 15);
    assert!(soft_frame.rgba[world_to_pixel(1.5, 3.5)] > 140);
}

#[test]
fn wave21_3d_ssao_height_fog_ibl_specular_and_pcf_render_on_gpu() {
    use sha2::{Digest, Sha256};

    let mut renderer = pollster::block_on(SceneRenderer::create_native_offscreen([128, 128]))
        .expect("native offscreen renderer");
    renderer.set_grid(false);
    renderer.set_gizmos(false);

    let sha = |frame: &CapturedFrame| -> String { format!("{:x}", Sha256::digest(&frame.rgba)) };
    let sample_avg_rgb = |frame: &CapturedFrame, cx: usize, cy: usize, half: usize| -> [f32; 3] {
        let mut sum = [0.0f32; 3];
        let mut count = 0.0f32;
        for y in cy.saturating_sub(half)..=(cy + half).min(frame.height as usize - 1) {
            for x in cx.saturating_sub(half)..=(cx + half).min(frame.width as usize - 1) {
                let idx = (y * frame.width as usize + x) * 4;
                sum[0] += f32::from(frame.rgba[idx]);
                sum[1] += f32::from(frame.rgba[idx + 1]);
                sum[2] += f32::from(frame.rgba[idx + 2]);
                count += 1.0;
            }
        }
        [sum[0] / count, sum[1] / count, sum[2] / count]
    };
    let make_box = |id: &str,
                    pos: [f32; 3],
                    scale: [f32; 3],
                    color: [f32; 3],
                    roughness: f32,
                    metallic: f32|
     -> RenderEntity {
        serde_json::from_value(serde_json::json!({
            "id": id,
            "label": id,
            "kind": "box",
            "translation": pos,
            "rotation": [0.0, 0.0, 0.0, 1.0],
            "scale": scale,
            "color": color,
            "roughness": roughness,
            "metallic": metallic,
            "role": "object",
            "active": true
        }))
        .unwrap()
    };
    let make_pipeline = |id: &str, config: serde_json::Value| -> RenderEntity {
        serde_json::from_value(serde_json::json!({
            "id": id,
            "label": "Pipeline",
            "kind": "none",
            "translation": [0.0, 0.0, 0.0],
            "rotation": [0.0, 0.0, 0.0, 1.0],
            "scale": [1.0, 1.0, 1.0],
            "color": [1.0, 1.0, 1.0],
            "role": "object",
            "active": true,
            "render_pipeline": config
        }))
        .unwrap()
    };
    let render = |renderer: &mut SceneRenderer, entities: &[RenderEntity]| -> CapturedFrame {
        pollster::block_on(renderer.prepare_scene_render_pipeline(entities).unwrap()).unwrap();
        renderer.draw_entities(entities, &[]).unwrap();
        renderer.capture_rgba().unwrap()
    };

    // 1) Default Wave 21 fields match legacy omitted fields bit-for-bit (exact SHA-256).
    renderer
        .set_camera(
            &serde_json::json!({
                "projection": "perspective",
                "target": [0.0, 1.0, 0.0],
                "yaw": 0.45,
                "pitch": 0.35,
                "distance": 6.0,
                "ortho_height": 6.0,
                "fov_y": 0.85,
                "near": 0.1,
                "far": 100.0
            })
            .to_string(),
        )
        .unwrap();
    let floor = make_box(
        "e8210000-0000-4000-8000-000000000001",
        [0.0, -0.5, 0.0],
        [10.0, 1.0, 10.0],
        [0.85, 0.85, 0.85],
        0.85,
        0.0,
    );
    let back_wall = make_box(
        "e8210000-0000-4000-8000-000000000002",
        [0.0, 2.0, -1.5],
        [10.0, 5.0, 1.0],
        [0.85, 0.85, 0.85],
        0.85,
        0.0,
    );
    let side_wall = make_box(
        "e8210000-0000-4000-8000-000000000003",
        [-1.5, 2.0, 0.0],
        [1.0, 5.0, 10.0],
        [0.85, 0.85, 0.85],
        0.85,
        0.0,
    );
    let legacy_pipe = make_pipeline(
        "e8210000-0000-4000-8000-000000000010",
        serde_json::json!({
            "hdr": "auto",
            "environment": {
                "ambient": [0.7, 0.7, 0.7],
                "light_color": [1.5, 1.5, 1.5],
                "fog_density": 0.0,
                "shadows": false
            }
        }),
    );
    let explicit_default_pipe = make_pipeline(
        "e8210000-0000-4000-8000-000000000010",
        serde_json::json!({
            "hdr": "auto",
            "environment": {
                "ambient": [0.7, 0.7, 0.7],
                "light_color": [1.5, 1.5, 1.5],
                "fog_density": 0.0,
                "fog": { "height_falloff": 0.0, "base_height": 0.0 },
                "ibl_specular": 0.0,
                "shadows": false
            },
            "post": {
                "ssao": { "enabled": false, "radius": 0.5, "bias": 0.025, "intensity": 1.0 }
            }
        }),
    );
    let f_legacy = render(
        &mut renderer,
        &[
            legacy_pipe.clone(),
            floor.clone(),
            back_wall.clone(),
            side_wall.clone(),
        ],
    );
    let f_default = render(
        &mut renderer,
        &[
            explicit_default_pipe,
            floor.clone(),
            back_wall.clone(),
            side_wall.clone(),
        ],
    );
    assert_eq!(
        sha(&f_legacy),
        sha(&f_default),
        "explicit Wave 21 defaults must match legacy render bit-for-bit"
    );

    // 2) SSAO darkens the concave room corner crease significantly more than open flat surfaces.
    let ssao_pipe = make_pipeline(
        "e8210000-0000-4000-8000-000000000010",
        serde_json::json!({
            "hdr": "auto",
            "environment": {
                "ambient": [0.7, 0.7, 0.7],
                "light_color": [1.5, 1.5, 1.5],
                "fog_density": 0.0,
                "shadows": false
            },
            "post": {
                "ssao": { "enabled": true, "radius": 1.4, "bias": 0.025, "intensity": 1.8 }
            }
        }),
    );
    let f_ssao = render(&mut renderer, &[ssao_pipe, floor, back_wall, side_wall]);
    assert_ne!(sha(&f_legacy), sha(&f_ssao));
    // Measure max darkening in the inner concave crease band vs flat open floor in bottom-right.
    let mut max_crease_drop = 0i32;
    for y in 44..88usize {
        for x in 36..84usize {
            let idx = (y * 128 + x) * 4;
            let drop = i32::from(f_legacy.rgba[idx]) - i32::from(f_ssao.rgba[idx]);
            max_crease_drop = max_crease_drop.max(drop);
        }
    }
    let flat_base = sample_avg_rgb(&f_legacy, 110, 114, 3);
    let flat_ssao = sample_avg_rgb(&f_ssao, 110, 114, 3);
    let flat_drop = (flat_base[0] - flat_ssao[0]).abs();
    assert!(
        max_crease_drop >= 18 && f32::from(max_crease_drop as i16) > flat_drop + 12.0,
        "expected SSAO to darken concave corner much more than flat floor: max_crease_drop={max_crease_drop}, flat_drop={flat_drop:.1}"
    );

    // 3) Height-based exponential fog keeps elevated geometry clear while low geometry stays fogged.
    renderer
        .set_camera(
            &serde_json::json!({
                "projection": "orthographic",
                "target": [0.0, 2.5, 0.0],
                "yaw": 0.0,
                "pitch": 0.0,
                "distance": 12.0,
                "ortho_height": 10.0,
                "fov_y": 0.8,
                "near": 0.1,
                "far": 100.0
            })
            .to_string(),
        )
        .unwrap();
    let low_box = make_box(
        "e8210000-0000-4000-8000-000000000021",
        [0.0, 0.0, 0.0],
        [3.0, 1.5, 1.0],
        [0.95, 0.08, 0.05],
        0.9,
        0.0,
    );
    let high_box = make_box(
        "e8210000-0000-4000-8000-000000000022",
        [0.0, 5.0, 0.0],
        [3.0, 1.5, 1.0],
        [0.95, 0.08, 0.05],
        0.9,
        0.0,
    );
    let uniform_fog_pipe = make_pipeline(
        "e8210000-0000-4000-8000-000000000020",
        serde_json::json!({
            "hdr": "auto",
            "environment": {
                "ambient": [1.0, 1.0, 1.0],
                "light_color": [0.5, 0.5, 0.5],
                "fog_color": [0.05, 0.25, 0.95],
                "fog_density": 0.14,
                "fog": { "height_falloff": 0.0, "base_height": 0.0 },
                "shadows": false
            }
        }),
    );
    let height_fog_pipe = make_pipeline(
        "e8210000-0000-4000-8000-000000000020",
        serde_json::json!({
            "hdr": "auto",
            "environment": {
                "ambient": [1.0, 1.0, 1.0],
                "light_color": [0.5, 0.5, 0.5],
                "fog_color": [0.05, 0.25, 0.95],
                "fog_density": 0.14,
                "fog": { "height_falloff": 0.65, "base_height": 0.0 },
                "shadows": false
            }
        }),
    );
    let f_ufog = render(
        &mut renderer,
        &[uniform_fog_pipe, low_box.clone(), high_box.clone()],
    );
    let f_hfog = render(&mut renderer, &[height_fog_pipe, low_box, high_box]);
    // Ortho target y=2.5, height=10 -> y=5.0 maps to pixel y=32, y=0.0 maps to pixel y=96.
    let ufog_low = sample_avg_rgb(&f_ufog, 64, 96, 2);
    let ufog_high = sample_avg_rgb(&f_ufog, 64, 32, 2);
    let hfog_low = sample_avg_rgb(&f_hfog, 64, 96, 2);
    let hfog_high = sample_avg_rgb(&f_hfog, 64, 32, 2);
    assert!(
        (ufog_low[2] - ufog_high[2]).abs() < 6.0,
        "uniform fog should affect low and high boxes equally: low={ufog_low:?} high={ufog_high:?}"
    );
    assert!(
        hfog_low[2] > hfog_high[2] + 30.0 && hfog_high[0] > hfog_low[0] + 20.0,
        "height fog should keep elevated box clearer (redder, less blue): low={hfog_low:?} high={hfog_high:?}"
    );

    // 4) Analytic sky/ground IBL specular adds sky reflection to a glossy metallic 3D sphere.
    renderer
        .set_camera(
            &serde_json::json!({
                "projection": "perspective",
                "target": [0.0, 0.0, 0.0],
                "yaw": 0.0,
                "pitch": 0.2,
                "distance": 3.2,
                "ortho_height": 4.0,
                "fov_y": 0.8,
                "near": 0.1,
                "far": 100.0
            })
            .to_string(),
        )
        .unwrap();
    let chrome_sphere: RenderEntity = serde_json::from_value(serde_json::json!({
        "id": "e8210000-0000-4000-8000-000000000031",
        "label": "ChromeSphere",
        "kind": "sphere",
        "translation": [0.0, 0.0, 0.0],
        "rotation": [0.0, 0.0, 0.0, 1.0],
        "scale": [1.8, 1.8, 1.8],
        "color": [0.9, 0.92, 0.98],
        "roughness": 0.08,
        "metallic": 1.0,
        "role": "object",
        "active": true
    }))
    .unwrap();
    let no_ibl_pipe = make_pipeline(
        "e8210000-0000-4000-8000-000000000030",
        serde_json::json!({
            "hdr": "auto",
            "environment": {
                "ambient": [0.15, 0.2, 0.3],
                "light_color": [0.2, 0.2, 0.2],
                "fog_density": 0.0,
                "ibl_specular": 0.0,
                "shadows": false
            }
        }),
    );
    let with_ibl_pipe = make_pipeline(
        "e8210000-0000-4000-8000-000000000030",
        serde_json::json!({
            "hdr": "auto",
            "environment": {
                "ambient": [0.15, 0.2, 0.3],
                "light_color": [0.2, 0.2, 0.2],
                "fog_density": 0.0,
                "ibl_specular": 2.2,
                "shadows": false
            }
        }),
    );
    let f_no_ibl = render(&mut renderer, &[no_ibl_pipe, chrome_sphere.clone()]);
    let f_ibl = render(&mut renderer, &[with_ibl_pipe, chrome_sphere]);
    // Upper hemisphere of chrome sphere reflects sky zenith -> strongly brighter blue/white.
    let sphere_no_ibl = sample_avg_rgb(&f_no_ibl, 64, 48, 4);
    let sphere_ibl = sample_avg_rgb(&f_ibl, 64, 48, 4);
    let bg_no_ibl = sample_avg_rgb(&f_no_ibl, 4, 4, 1);
    let bg_ibl = sample_avg_rgb(&f_ibl, 4, 4, 1);
    assert!(
        sphere_ibl[2] > sphere_no_ibl[2] + 40.0 && sphere_ibl[0] > sphere_no_ibl[0] + 15.0,
        "expected analytic IBL sky reflection on metallic sphere: base={sphere_no_ibl:?} ibl={sphere_ibl:?}"
    );
    assert_eq!(
        bg_no_ibl, bg_ibl,
        "background pixels must be unaffected by IBL"
    );

    // 5) 3D Soft PCF shadows (`pcf_radius`) render cleanly and soften shadow boundary vs hard `0.0`.
    renderer
        .set_camera(
            &serde_json::json!({
                "projection": "orthographic",
                "target": [0.0, 0.0, 0.0],
                "yaw": 0.0,
                "pitch": 1.15,
                "distance": 10.0,
                "ortho_height": 8.0,
                "fov_y": 0.8,
                "near": 0.1,
                "far": 100.0
            })
            .to_string(),
        )
        .unwrap();
    let ground = make_box(
        "e8210000-0000-4000-8000-000000000041",
        [0.0, -0.5, 0.0],
        [12.0, 1.0, 12.0],
        [0.85, 0.85, 0.85],
        0.9,
        0.0,
    );
    let caster = make_box(
        "e8210000-0000-4000-8000-000000000042",
        [-1.0, 1.2, 0.0],
        [1.4, 1.4, 1.4],
        [0.7, 0.7, 0.7],
        0.9,
        0.0,
    );
    let make_shadow_pipe = |pcf_radius: f32| {
        make_pipeline(
            "e8210000-0000-4000-8000-000000000040",
            serde_json::json!({
                "hdr": "auto",
                "environment": {
                    "light_direction": [-0.6, 0.8, 0.0],
                    "light_color": [3.5, 3.5, 3.5],
                    "ambient": [0.1, 0.1, 0.1],
                    "fog_density": 0.0,
                    "shadows": true,
                    "shadow": {
                        "bounds": { "center": [0.0, 0.0, 0.0], "radius": 6.0 },
                        "map_size": 512,
                        "snap": true,
                        "pcf_radius": pcf_radius
                    }
                }
            }),
        )
    };
    let f_pcf_hard = render(
        &mut renderer,
        &[make_shadow_pipe(0.0), ground.clone(), caster.clone()],
    );
    let f_pcf_soft = render(&mut renderer, &[make_shadow_pipe(3.5), ground, caster]);
    assert_ne!(
        sha(&f_pcf_hard),
        sha(&f_pcf_soft),
        "pcf_radius=3.5 should produce softer shadow penumbra than pcf_radius=0.0"
    );
}

#[test]
fn wave22_procedural_sky_dome_occluders_sun_and_ibl_sync_render_on_gpu() {
    use sha2::{Digest, Sha256};

    let mut renderer = pollster::block_on(SceneRenderer::create_native_offscreen([128, 128]))
        .expect("native offscreen renderer");
    renderer.set_grid(false);
    renderer.set_gizmos(false);

    let sha = |frame: &CapturedFrame| -> String { format!("{:x}", Sha256::digest(&frame.rgba)) };
    let sample_avg_rgb = |frame: &CapturedFrame, cx: usize, cy: usize, half: usize| -> [f32; 3] {
        let mut sum = [0.0f32; 3];
        let mut count = 0.0f32;
        for y in cy.saturating_sub(half)..=(cy + half).min(frame.height as usize - 1) {
            for x in cx.saturating_sub(half)..=(cx + half).min(frame.width as usize - 1) {
                let idx = (y * frame.width as usize + x) * 4;
                sum[0] += f32::from(frame.rgba[idx]);
                sum[1] += f32::from(frame.rgba[idx + 1]);
                sum[2] += f32::from(frame.rgba[idx + 2]);
                count += 1.0;
            }
        }
        [sum[0] / count, sum[1] / count, sum[2] / count]
    };
    let make_pipeline = |config: serde_json::Value| -> RenderEntity {
        serde_json::from_value(serde_json::json!({
            "id": "e8220000-0000-4000-8000-000000000001",
            "label": "Pipeline",
            "kind": "none",
            "translation": [0.0, 0.0, 0.0],
            "rotation": [0.0, 0.0, 0.0, 1.0],
            "scale": [1.0, 1.0, 1.0],
            "color": [1.0, 1.0, 1.0],
            "role": "object",
            "active": true,
            "render_pipeline": config
        }))
        .unwrap()
    };
    let render = |renderer: &mut SceneRenderer, entities: &[RenderEntity]| -> CapturedFrame {
        pollster::block_on(renderer.prepare_scene_render_pipeline(entities).unwrap()).unwrap();
        renderer.draw_entities(entities, &[]).unwrap();
        renderer.capture_rgba().unwrap()
    };

    // Level perspective camera looking along -Z so top = zenith, middle = horizon, bottom = ground.
    renderer
        .set_camera(
            &serde_json::json!({
                "projection": "perspective",
                "target": [0.0, 0.0, 0.0],
                "yaw": 0.0,
                "pitch": 0.0,
                "distance": 4.0,
                "ortho_height": 4.0,
                "fov_y": 1.2,
                "near": 0.1,
                "far": 100.0
            })
            .to_string(),
        )
        .unwrap();

    // 1) sky.enabled = false matches omitted sky bit-for-bit.
    let legacy = make_pipeline(serde_json::json!({
        "hdr": "auto",
        "environment": { "fog_density": 0.0, "shadows": false }
    }));
    let explicit_off = make_pipeline(serde_json::json!({
        "hdr": "auto",
        "environment": {
            "fog_density": 0.0,
            "shadows": false,
            "sky": { "enabled": false }
        }
    }));
    let f_legacy = render(&mut renderer, &[legacy]);
    let f_off = render(&mut renderer, &[explicit_off]);
    assert_eq!(
        sha(&f_legacy),
        sha(&f_off),
        "sky.enabled=false must match omitted sky bit-for-bit"
    );

    // 2) sky.enabled = true renders distinct zenith (blue), horizon (orange), ground (dark green),
    // and a bright HDR sun disc aligned with light_direction.
    // Camera is at +Z looking along -Z; light_direction = [0.0, 0.35, -0.94] places sun in upper center!
    let sky_on = make_pipeline(serde_json::json!({
        "hdr": "auto",
        "environment": {
            "light_direction": [0.0, 0.35, -0.9367],
            "fog_density": 0.0,
            "shadows": false,
            "sky": {
                "enabled": true,
                "zenith_color": [0.05, 0.15, 0.90],
                "horizon_color": [0.95, 0.55, 0.10],
                "ground_color": [0.05, 0.35, 0.05],
                "sun_disc_size": 4.0,
                "sun_disc_intensity": 8.0
            }
        }
    }));
    let f_sky = render(&mut renderer, std::slice::from_ref(&sky_on));
    assert_ne!(sha(&f_legacy), sha(&f_sky));
    let top_left = sample_avg_rgb(&f_sky, 16, 4, 2);
    let mid_left = sample_avg_rgb(&f_sky, 16, 64, 2);
    let bot_left = sample_avg_rgb(&f_sky, 16, 122, 2);
    assert!(
        top_left[2] > top_left[0] + 25.0 && top_left[2] > top_left[1] + 35.0,
        "zenith top should be blue-dominant: {top_left:?}"
    );
    assert!(
        mid_left[0] > mid_left[2] + 40.0,
        "horizon middle should be warm orange-dominant: {mid_left:?}"
    );
    assert!(
        bot_left[1] > bot_left[0] + 20.0 && bot_left[1] > bot_left[2] + 20.0,
        "ground bottom should be green-dominant: {bot_left:?}"
    );
    // Sun disc in upper center column (x = 64, y in 16..56) must be much brighter than side sky.
    let mut max_sun_luma = 0.0f32;
    for y in 16..56usize {
        let idx = (y * 128 + 64) * 4;
        let l = 0.299 * f32::from(f_sky.rgba[idx])
            + 0.587 * f32::from(f_sky.rgba[idx + 1])
            + 0.114 * f32::from(f_sky.rgba[idx + 2]);
        max_sun_luma = max_sun_luma.max(l);
    }
    let side_luma = 0.299 * top_left[0] + 0.587 * top_left[1] + 0.114 * top_left[2];
    assert!(
        max_sun_luma > 245.0 && max_sun_luma > side_luma + 50.0,
        "expected bright sun disc aligned with light_direction: max_sun_luma={max_sun_luma:.1}, side_luma={side_luma:.1}"
    );

    // 3) Foreground opaque 3D geometry cleanly occludes the sky dome.
    let center_box: RenderEntity = serde_json::from_value(serde_json::json!({
        "id": "e8220000-0000-4000-8000-000000000002",
        "label": "CenterBox",
        "kind": "box",
        "translation": [0.0, 0.0, 0.0],
        "rotation": [0.0, 0.0, 0.0, 1.0],
        "scale": [1.8, 1.8, 1.8],
        "color": [0.05, 0.05, 0.95],
        "roughness": 0.9,
        "metallic": 0.0,
        "role": "object",
        "active": true
    }))
    .unwrap();
    let f_occluded = render(&mut renderer, &[sky_on, center_box]);
    let center_px = sample_avg_rgb(&f_occluded, 64, 64, 2);
    let corner_px = sample_avg_rgb(&f_occluded, 16, 4, 2);
    assert!(
        center_px[2] > center_px[0] + 25.0,
        "foreground blue box must occlude orange horizon sky at center: {center_px:?}"
    );
    assert_eq!(
        corner_px, top_left,
        "unoccluded sky pixels must remain identical around foreground mesh"
    );

    // 4) Metallic sphere with ibl_specular > 0 reflects custom authored sky colors.
    renderer
        .set_camera(
            &serde_json::json!({
                "projection": "perspective",
                "target": [0.0, 0.0, 0.0],
                "yaw": 0.0,
                "pitch": 0.25,
                "distance": 3.2,
                "ortho_height": 4.0,
                "fov_y": 0.8,
                "near": 0.1,
                "far": 100.0
            })
            .to_string(),
        )
        .unwrap();
    let chrome_sphere: RenderEntity = serde_json::from_value(serde_json::json!({
        "id": "e8220000-0000-4000-8000-000000000003",
        "label": "ChromeSphere",
        "kind": "sphere",
        "translation": [0.0, 0.0, 0.0],
        "rotation": [0.0, 0.0, 0.0, 1.0],
        "scale": [1.8, 1.8, 1.8],
        "color": [0.95, 0.95, 0.95],
        "roughness": 0.08,
        "metallic": 1.0,
        "role": "object",
        "active": true
    }))
    .unwrap();
    let make_ibl_sky = |zenith: [f32; 3], horizon: [f32; 3]| {
        make_pipeline(serde_json::json!({
            "hdr": "auto",
            "environment": {
                "ambient": [0.02, 0.02, 0.02],
                "light_color": [0.05, 0.05, 0.05],
                "fog_density": 0.0,
                "ibl_specular": 2.5,
                "shadows": false,
                "sky": {
                    "enabled": true,
                    "zenith_color": zenith,
                    "horizon_color": horizon,
                    "ground_color": [0.02, 0.02, 0.02],
                    "sun_disc_size": 0.0,
                    "sun_disc_intensity": 0.0
                }
            }
        }))
    };
    let f_red_sky = render(
        &mut renderer,
        &[
            make_ibl_sky([0.95, 0.05, 0.05], [0.85, 0.08, 0.05]),
            chrome_sphere.clone(),
        ],
    );
    let f_cyan_sky = render(
        &mut renderer,
        &[
            make_ibl_sky([0.05, 0.85, 0.95], [0.05, 0.75, 0.90]),
            chrome_sphere,
        ],
    );
    let sphere_red = sample_avg_rgb(&f_red_sky, 64, 48, 4);
    let sphere_cyan = sample_avg_rgb(&f_cyan_sky, 64, 48, 4);
    assert!(
        sphere_red[0] > sphere_red[2] + 60.0 && sphere_cyan[2] > sphere_cyan[0] + 60.0,
        "metallic sphere must reflect authored sky colors: red_sky={sphere_red:?}, cyan_sky={sphere_cyan:?}"
    );
}

#[test]
fn wave23_two_cascade_directional_shadows_render_crisp_near_and_far_on_gpu() {
    use sha2::{Digest, Sha256};

    let mut renderer = pollster::block_on(SceneRenderer::create_native_offscreen([128, 128]))
        .expect("native offscreen renderer");
    renderer.set_grid(false);
    renderer.set_gizmos(false);

    let sha = |frame: &CapturedFrame| -> String { format!("{:x}", Sha256::digest(&frame.rgba)) };
    let sample_avg_rgb = |frame: &CapturedFrame, cx: usize, cy: usize, half: usize| -> [f32; 3] {
        let mut sum = [0.0f32; 3];
        let mut count = 0.0f32;
        for y in cy.saturating_sub(half)..=(cy + half).min(frame.height as usize - 1) {
            for x in cx.saturating_sub(half)..=(cx + half).min(frame.width as usize - 1) {
                let idx = (y * frame.width as usize + x) * 4;
                sum[0] += f32::from(frame.rgba[idx]);
                sum[1] += f32::from(frame.rgba[idx + 1]);
                sum[2] += f32::from(frame.rgba[idx + 2]);
                count += 1.0;
            }
        }
        [sum[0] / count, sum[1] / count, sum[2] / count]
    };
    let make_pipeline = |environment: serde_json::Value| -> RenderEntity {
        serde_json::from_value(serde_json::json!({
            "id": "e8230000-0000-4000-8000-000000000001",
            "label": "CascadePipeline",
            "kind": "none",
            "translation": [0.0, 0.0, 0.0],
            "rotation": [0.0, 0.0, 0.0, 1.0],
            "scale": [1.0, 1.0, 1.0],
            "color": [1.0, 1.0, 1.0],
            "role": "object",
            "active": true,
            "render_pipeline": {
                "hdr": "auto",
                "environment": environment
            }
        }))
        .unwrap()
    };
    let make_box = |id: &str, pos: [f32; 3], scale: [f32; 3], color: [f32; 3]| -> RenderEntity {
        serde_json::from_value(serde_json::json!({
            "id": id,
            "label": id,
            "kind": "box",
            "translation": pos,
            "rotation": [0.0, 0.0, 0.0, 1.0],
            "scale": scale,
            "color": color,
            "roughness": 0.9,
            "metallic": 0.0,
            "role": "object",
            "active": true
        }))
        .unwrap()
    };
    let render = |renderer: &mut SceneRenderer, entities: &[RenderEntity]| -> CapturedFrame {
        pollster::block_on(renderer.prepare_scene_render_pipeline(entities).unwrap()).unwrap();
        renderer.draw_entities(entities, &[]).unwrap();
        renderer.capture_rgba().unwrap()
    };
    let luma = |frame: &CapturedFrame, x: usize, y: usize| -> f32 {
        let rgb = sample_avg_rgb(frame, x, y, 2);
        0.299 * rgb[0] + 0.587 * rgb[1] + 0.114 * rgb[2]
    };

    // High-angle camera centered on [0, 0, 0] viewing both near (cascade 0) and far (cascade 1) shadows.
    renderer
        .set_camera(
            &serde_json::json!({
                "projection": "perspective",
                "target": [0.0, 0.0, 0.0],
                "yaw": 0.0,
                "pitch": 1.35,
                "distance": 26.0,
                "ortho_height": 20.0,
                "fov_y": 1.1,
                "near": 0.1,
                "far": 200.0
            })
            .to_string(),
        )
        .unwrap();

    // Sun at (+0.6, +0.8, 0.0) casts shadows along -X onto the y = 0 ground plane.
    let ground = make_box(
        "e8230000-0000-4000-8000-000000000002",
        [0.0, -0.5, 0.0],
        [80.0, 1.0, 80.0],
        [0.85, 0.85, 0.85],
    );
    // Near pillar inside cascade 0 (radius 30 * 0.25 = 7.5): shadow on y = 0 covers x in [-1.25, 0.8].
    let near_pillar = make_box(
        "e8230000-0000-4000-8000-000000000003",
        [1.0, 1.5, 0.0],
        [0.4, 3.0, 1.6],
        [0.7, 0.3, 0.2],
    );
    // Far pillar outside cascade 0 yet inside cascade 1 (radius 30): shadow on y = 0 covers x in [9.0, 12.75].
    let far_pillar = make_box(
        "e8230000-0000-4000-8000-000000000004",
        [14.0, 2.5, 0.0],
        [2.5, 5.0, 4.0],
        [0.2, 0.4, 0.7],
    );

    let env_for = |shadows: bool, shadow_cfg: serde_json::Value| {
        serde_json::json!({
            "light_direction": [0.6, 0.8, 0.0],
            "light_color": [4.5, 4.5, 4.5],
            "ambient": [0.15, 0.15, 0.18],
            "fog_density": 0.0,
            "shadows": shadows,
            "shadow": shadow_cfg
        })
    };

    // 1) Explicit cascades: 1 matches omitted cascades bit-for-bit and allocates 512x512.
    let c1_implicit = make_pipeline(env_for(
        true,
        serde_json::json!({
            "bounds": { "center": [0.0, 0.0, 0.0], "radius": 30.0 },
            "map_size": 512,
            "snap": true
        }),
    ));
    let c1_explicit = make_pipeline(env_for(
        true,
        serde_json::json!({
            "bounds": { "center": [0.0, 0.0, 0.0], "radius": 30.0 },
            "map_size": 512,
            "snap": true,
            "cascades": 1
        }),
    ));
    let f_c1_implicit = render(
        &mut renderer,
        &[
            c1_implicit,
            ground.clone(),
            near_pillar.clone(),
            far_pillar.clone(),
        ],
    );
    let receipt_c1: serde_json::Value =
        serde_json::from_str(&renderer.capabilities_json()).unwrap();
    assert_eq!(receipt_c1["shadows"]["cascades"], 1);
    assert_eq!(receipt_c1["shadows"]["shadow_bytes"], 512 * 512 * 4);
    let f_c1_explicit = render(
        &mut renderer,
        &[
            c1_explicit,
            ground.clone(),
            near_pillar.clone(),
            far_pillar.clone(),
        ],
    );
    assert_eq!(
        sha(&f_c1_implicit),
        sha(&f_c1_explicit),
        "cascades: 1 must match omitted cascades bit-for-bit"
    );

    // 2) cascades: 2 renders both high-density near cascade (left half) and far cascade (right half).
    let c2 = make_pipeline(env_for(
        true,
        serde_json::json!({
            "bounds": { "center": [0.0, 0.0, 0.0], "radius": 30.0 },
            "map_size": 512,
            "snap": true,
            "cascades": 2,
            "cascade_split": 0.25,
            "cascade_blend": 0.1
        }),
    ));
    let f_c2 = render(
        &mut renderer,
        &[c2, ground.clone(), near_pillar.clone(), far_pillar.clone()],
    );
    let receipt_c2: serde_json::Value =
        serde_json::from_str(&renderer.capabilities_json()).unwrap();
    assert_eq!(receipt_c2["shadows"]["cascades"], 2);
    assert_eq!(receipt_c2["shadows"]["shadow_bytes"], 1024 * 512 * 4);
    assert_ne!(
        sha(&f_c1_implicit),
        sha(&f_c2),
        "2-cascade near density should render distinct crisp shadows compared to single cascade"
    );

    // Reference unshadowed frame for ground brightness comparison.
    let no_shadows = make_pipeline(env_for(
        false,
        serde_json::json!({
            "bounds": { "center": [0.0, 0.0, 0.0], "radius": 30.0 },
            "map_size": 512,
            "cascades": 2
        }),
    ));
    let f_unshadowed = render(
        &mut renderer,
        &[
            no_shadows,
            ground.clone(),
            near_pillar.clone(),
            far_pillar.clone(),
        ],
    );
    assert_ne!(sha(&f_c2), sha(&f_unshadowed));

    // Verify both near-cascade (x ≈ -0.4 -> px 62, 64) and far-cascade (x ≈ 11.0 -> px 106, 64)
    // shadows darken the ground significantly compared to unshadowed lit ground (x ≈ -8 -> px 32, 64).
    let lit_luma = luma(&f_c2, 32, 64);
    let near_shadow_luma = luma(&f_c2, 62, 64);
    let far_shadow_luma = luma(&f_c2, 106, 64);
    assert!(
        lit_luma > near_shadow_luma + 60.0,
        "cascade 0 near shadow must clearly darken ground: lit={lit_luma:.1}, near={near_shadow_luma:.1}"
    );
    assert!(
        lit_luma > far_shadow_luma + 60.0,
        "cascade 1 far shadow must clearly darken ground outside cascade 0: lit={lit_luma:.1}, far={far_shadow_luma:.1}"
    );

    // 3) 9-tap soft PCF works cleanly with 2 cascades as well.
    let c2_soft = make_pipeline(env_for(
        true,
        serde_json::json!({
            "bounds": { "center": [0.0, 0.0, 0.0], "radius": 30.0 },
            "map_size": 512,
            "snap": true,
            "pcf_radius": 2.5,
            "cascades": 2,
            "cascade_split": 0.25,
            "cascade_blend": 0.15
        }),
    ));
    let f_c2_soft = render(&mut renderer, &[c2_soft, ground, near_pillar, far_pillar]);
    assert_ne!(sha(&f_c2), sha(&f_c2_soft));
    assert!(renderer.fault.lock().unwrap().is_none());
}

#[test]
fn wave24_local_spot_and_point_shadows_bias_pcf_and_parity_render_on_gpu() {
    use sha2::{Digest, Sha256};

    let mut renderer = pollster::block_on(SceneRenderer::create_native_offscreen([128, 128]))
        .expect("native offscreen renderer");
    renderer.set_grid(false);
    renderer.set_gizmos(false);

    let sha = |frame: &CapturedFrame| -> String { format!("{:x}", Sha256::digest(&frame.rgba)) };
    let sample_avg_rgb = |frame: &CapturedFrame, cx: usize, cy: usize, half: usize| -> [f32; 3] {
        let mut sum = [0.0f32; 3];
        let mut count = 0.0f32;
        for y in cy.saturating_sub(half)..=(cy + half).min(frame.height as usize - 1) {
            for x in cx.saturating_sub(half)..=(cx + half).min(frame.width as usize - 1) {
                let idx = (y * frame.width as usize + x) * 4;
                sum[0] += f32::from(frame.rgba[idx]);
                sum[1] += f32::from(frame.rgba[idx + 1]);
                sum[2] += f32::from(frame.rgba[idx + 2]);
                count += 1.0;
            }
        }
        [sum[0] / count, sum[1] / count, sum[2] / count]
    };
    let luma = |frame: &CapturedFrame, x: usize, y: usize| -> f32 {
        let rgb = sample_avg_rgb(frame, x, y, 2);
        0.299 * rgb[0] + 0.587 * rgb[1] + 0.114 * rgb[2]
    };
    let make_pipeline = |pcf_radius: f32| -> RenderEntity {
        serde_json::from_value(serde_json::json!({
            "id": "e8240000-0000-4000-8000-000000000001",
            "label": "LocalShadowPipeline",
            "kind": "none",
            "translation": [0.0, 0.0, 0.0],
            "rotation": [0.0, 0.0, 0.0, 1.0],
            "scale": [1.0, 1.0, 1.0],
            "color": [1.0, 1.0, 1.0],
            "role": "object",
            "active": true,
            "render_pipeline": {
                "hdr": "auto",
                "environment": {
                    "light_direction": [0.0, 1.0, 0.0],
                    "light_color": [0.0, 0.0, 0.0],
                    "ambient": [0.03, 0.03, 0.04],
                    "fog_density": 0.0,
                    "shadows": true,
                    "shadow": {
                        "bounds": { "center": [0.0, 0.0, 0.0], "radius": 20.0 },
                        "map_size": 512,
                        "pcf_radius": pcf_radius
                    }
                }
            }
        }))
        .unwrap()
    };
    let make_box = |id: &str, pos: [f32; 3], scale: [f32; 3], color: [f32; 3]| -> RenderEntity {
        serde_json::from_value(serde_json::json!({
            "id": id,
            "label": id,
            "kind": "box",
            "translation": pos,
            "rotation": [0.0, 0.0, 0.0, 1.0],
            "scale": scale,
            "color": color,
            "roughness": 0.9,
            "metallic": 0.0,
            "role": "object",
            "active": true
        }))
        .unwrap()
    };
    let make_spot = |light: serde_json::Value| -> RenderEntity {
        // Rotate local -Z straight down (-Y) via Rx(-90 deg).
        serde_json::from_value(serde_json::json!({
            "id": "e8240000-0000-4000-8000-000000000004",
            "label": "SpotLight",
            "kind": "none",
            "translation": [0.0, 6.0, 0.0],
            "rotation": [-std::f32::consts::FRAC_1_SQRT_2, 0.0, 0.0, std::f32::consts::FRAC_1_SQRT_2],
            "scale": [1.0, 1.0, 1.0],
            "color": [1.0, 1.0, 1.0],
            "role": "object",
            "active": true,
            "light": light
        }))
        .unwrap()
    };
    let render = |renderer: &mut SceneRenderer, entities: &[RenderEntity]| -> CapturedFrame {
        pollster::block_on(renderer.prepare_scene_render_pipeline(entities).unwrap()).unwrap();
        renderer.draw_entities(entities, &[]).unwrap();
        renderer.capture_rgba().unwrap()
    };

    // Nearly top-down camera over [0, 0, 0] with ground half-span ~6.6m at y = 0.
    renderer
        .set_camera(
            &serde_json::json!({
                "projection": "perspective",
                "target": [0.0, 0.0, 0.0],
                "yaw": 0.0,
                "pitch": 1.45,
                "distance": 11.0,
                "ortho_height": 10.0,
                "fov_y": 1.08,
                "near": 0.1,
                "far": 100.0
            })
            .to_string(),
        )
        .unwrap();

    let ground = make_box(
        "e8240000-0000-4000-8000-000000000002",
        [0.0, -0.5, 0.0],
        [40.0, 1.0, 40.0],
        [0.9, 0.9, 0.9],
    );
    // Floating occluder at x = 1.5, y = 2.5 casts a perspective-enlarged shadow on y = 0 spanning
    // x in [1.4..3.9], leaving x = 3.0 fully visible to the top-down camera while deep inside shadow.
    let occluder = make_box(
        "e8240000-0000-4000-8000-000000000003",
        [1.5, 2.5, 0.0],
        [1.2, 0.6, 2.0],
        [0.4, 0.4, 0.5],
    );

    // 1) cast_shadows: false illuminates both sides of the spot cone symmetrically with 0 atlas faces.
    let spot_unshadowed = make_spot(serde_json::json!({
        "kind": "spot",
        "color": [1.0, 1.0, 1.0],
        "intensity": 120.0,
        "range": 20.0,
        "inner_cone": 0.35,
        "outer_cone": 0.85,
        "cast_shadows": false
    }));
    let f_unshadowed = render(
        &mut renderer,
        &[
            make_pipeline(1.0),
            ground.clone(),
            occluder.clone(),
            spot_unshadowed,
        ],
    );
    let cap_unshadowed: serde_json::Value =
        serde_json::from_str(&renderer.capabilities_json()).unwrap();
    assert_eq!(cap_unshadowed["local_shadows"]["active_faces"], 0);
    assert_eq!(cap_unshadowed["shadows"]["local_atlas_allocated"], false);

    // 2) cast_shadows: true with default bias matches explicit default bias bit-for-bit,
    // casts a dark perspective shadow at x ≈ +3.0 (px 94, 64), and keeps x ≈ -2.0 (px 44, 64) lit.
    let spot_shadowed_implicit = make_spot(serde_json::json!({
        "kind": "spot",
        "color": [1.0, 1.0, 1.0],
        "intensity": 120.0,
        "range": 20.0,
        "inner_cone": 0.35,
        "outer_cone": 0.85,
        "cast_shadows": true
    }));
    let spot_shadowed_explicit = make_spot(serde_json::json!({
        "kind": "spot",
        "color": [1.0, 1.0, 1.0],
        "intensity": 120.0,
        "range": 20.0,
        "inner_cone": 0.35,
        "outer_cone": 0.85,
        "cast_shadows": true,
        "shadow_bias": 0.0003,
        "shadow_normal_bias": 0.0012
    }));
    let f_spot_implicit = render(
        &mut renderer,
        &[
            make_pipeline(1.0),
            ground.clone(),
            occluder.clone(),
            spot_shadowed_implicit.clone(),
        ],
    );
    let cap_spot: serde_json::Value = serde_json::from_str(&renderer.capabilities_json()).unwrap();
    assert_eq!(cap_spot["local_shadows"]["active_faces"], 1);
    assert_eq!(cap_spot["shadows"]["local_atlas_allocated"], true);

    let f_spot_explicit = render(
        &mut renderer,
        &[
            make_pipeline(1.0),
            ground.clone(),
            occluder.clone(),
            spot_shadowed_explicit,
        ],
    );
    assert_eq!(
        sha(&f_spot_implicit),
        sha(&f_spot_explicit),
        "explicit default shadow_bias/shadow_normal_bias must match omitted defaults bit-for-bit"
    );
    assert_ne!(sha(&f_unshadowed), sha(&f_spot_implicit));

    let lit_side = luma(&f_spot_implicit, 44, 64);
    let shadowed_spot = luma(&f_spot_implicit, 94, 64);
    let unshadowed_spot = luma(&f_unshadowed, 94, 64);
    assert!(
        lit_side > shadowed_spot + 80.0 && unshadowed_spot > shadowed_spot + 60.0,
        "perspective spot shadow must darken ground behind occluder: lit={lit_side:.1}, shadowed={shadowed_spot:.1}, unshadowed={unshadowed_spot:.1}"
    );

    // 3) Custom shadow_bias / shadow_normal_bias shifts depth comparison cleanly: for occluder at
    // y = 2.5 under range=20 (near=0.02), perspective depth delta is ~0.0024 (> 0.0003 default
    // bias -> shadowed, < 0.05 high bias -> shadow lifts completely).
    let spot_high_bias = make_spot(serde_json::json!({
        "kind": "spot",
        "color": [1.0, 1.0, 1.0],
        "intensity": 120.0,
        "range": 20.0,
        "inner_cone": 0.35,
        "outer_cone": 0.85,
        "cast_shadows": true,
        "shadow_bias": 0.05,
        "shadow_normal_bias": 0.05
    }));
    let f_high_bias = render(
        &mut renderer,
        &[
            make_pipeline(1.0),
            ground.clone(),
            occluder.clone(),
            spot_high_bias,
        ],
    );
    assert_ne!(
        sha(&f_spot_implicit),
        sha(&f_high_bias),
        "authored shadow_bias/shadow_normal_bias must affect local shadow depth comparison"
    );
    let high_bias_spot = luma(&f_high_bias, 94, 64);
    assert!(
        high_bias_spot > shadowed_spot + 60.0,
        "large shadow_bias=0.05 should lift perspective spot shadow: high_bias={high_bias_spot:.1}, default={shadowed_spot:.1}"
    );

    // 4) Soft PCF (pcf_radius: 2.5) softens local spot shadows cleanly.
    let f_spot_soft = render(
        &mut renderer,
        &[
            make_pipeline(2.5),
            ground.clone(),
            occluder.clone(),
            spot_shadowed_implicit.clone(),
        ],
    );
    assert_ne!(sha(&f_spot_implicit), sha(&f_spot_soft));

    // 5) Shadow-casting point light (6 cube faces) coexists with spot light (1 face = 7 atlas
    // faces, scissor-isolated) and casts its own shadow with zero GPU faults.
    let point_shadowed: RenderEntity = serde_json::from_value(serde_json::json!({
        "id": "e8240000-0000-4000-8000-000000000006",
        "label": "PointLight",
        "kind": "none",
        "translation": [-2.5, 2.0, 0.0],
        "rotation": [0.0, 0.0, 0.0, 1.0],
        "scale": [1.0, 1.0, 1.0],
        "color": [1.0, 1.0, 1.0],
        "role": "object",
        "active": true,
        "light": {
            "kind": "point",
            "color": [0.4, 0.7, 1.0],
            "intensity": 60.0,
            "range": 16.0,
            "cast_shadows": true,
            "shadow_bias": 0.0005,
            "shadow_normal_bias": 0.0015
        }
    }))
    .unwrap();
    let f_spot_and_point = render(
        &mut renderer,
        &[
            make_pipeline(1.0),
            ground,
            occluder,
            spot_shadowed_implicit,
            point_shadowed,
        ],
    );
    let cap_both: serde_json::Value = serde_json::from_str(&renderer.capabilities_json()).unwrap();
    assert_eq!(cap_both["local_shadows"]["active_faces"], 7);
    assert_ne!(sha(&f_spot_implicit), sha(&f_spot_and_point));
    assert!(renderer.fault.lock().unwrap().is_none());
}

#[test]
fn wave25_select_power_preference_honors_backend_and_env_override() {
    assert_eq!(
        SceneRenderer::select_power_preference("native", None),
        wgpu::PowerPreference::HighPerformance
    );
    for backend in ["native_offscreen", "webgpu", "webgl", "auto", "mobile"] {
        assert_eq!(
            SceneRenderer::select_power_preference(backend, None),
            wgpu::PowerPreference::LowPower,
            "expected LowPower default for backend {backend}"
        );
    }
    for low in ["low", "LOW", " low_power ", "LowPower"] {
        assert_eq!(
            SceneRenderer::select_power_preference("native", Some(low)),
            wgpu::PowerPreference::LowPower
        );
    }
    for high in ["high", "HIGH", " high_performance ", "HighPerformance"] {
        assert_eq!(
            SceneRenderer::select_power_preference("native_offscreen", Some(high)),
            wgpu::PowerPreference::HighPerformance
        );
        assert_eq!(
            SceneRenderer::select_power_preference("webgpu", Some(high)),
            wgpu::PowerPreference::HighPerformance
        );
    }
    for ignored in ["", "   ", "auto", "invalid"] {
        assert_eq!(
            SceneRenderer::select_power_preference("native", Some(ignored)),
            wgpu::PowerPreference::HighPerformance
        );
        assert_eq!(
            SceneRenderer::select_power_preference("native_offscreen", Some(ignored)),
            wgpu::PowerPreference::LowPower
        );
    }
}

#[test]
fn wave25_desired_frame_latency_for_present_mode_covers_all_modes() {
    for low_latency in [
        wgpu::PresentMode::Mailbox,
        wgpu::PresentMode::Immediate,
        wgpu::PresentMode::AutoNoVsync,
    ] {
        assert_eq!(
            SceneRenderer::desired_frame_latency_for_present_mode(low_latency),
            1
        );
    }
    for vsync in [
        wgpu::PresentMode::Fifo,
        wgpu::PresentMode::FifoRelaxed,
        wgpu::PresentMode::AutoVsync,
    ] {
        assert_eq!(
            SceneRenderer::desired_frame_latency_for_present_mode(vsync),
            2
        );
    }
}

#[test]
fn wave25_gpu_capabilities_present_mode_latency_ui_views_fast_skip_and_empty_effects_render() {
    let mut renderer = pollster::block_on(SceneRenderer::create_native_offscreen([128, 128]))
        .expect("native offscreen renderer");
    renderer.set_grid(false);
    renderer.set_gizmos(false);

    let initial_caps: serde_json::Value =
        serde_json::from_str(&renderer.capabilities_json()).unwrap();
    let power_pref = initial_caps["power_preference"].as_str().unwrap();
    assert!(
        power_pref == "low_power" || power_pref == "high_performance",
        "unexpected power_preference: {power_pref}"
    );
    assert_eq!(initial_caps["desired_maximum_frame_latency"], 2);

    // Verify set_present_mode updates desired_maximum_frame_latency and capabilities_json.
    renderer.supported_present_modes = vec![
        wgpu::PresentMode::Fifo,
        wgpu::PresentMode::Mailbox,
        wgpu::PresentMode::Immediate,
    ];
    assert_eq!(
        renderer.set_present_mode(Some(wgpu::PresentMode::Mailbox)),
        wgpu::PresentMode::Mailbox
    );
    assert_eq!(renderer.config.desired_maximum_frame_latency, 1);
    let mailbox_caps: serde_json::Value =
        serde_json::from_str(&renderer.capabilities_json()).unwrap();
    assert_eq!(mailbox_caps["desired_maximum_frame_latency"], 1);
    // Repeated identical present mode is an idempotent no-op.
    assert_eq!(
        renderer.set_present_mode(Some(wgpu::PresentMode::Mailbox)),
        wgpu::PresentMode::Mailbox
    );
    assert_eq!(renderer.config.desired_maximum_frame_latency, 1);

    assert_eq!(
        renderer.set_present_mode(Some(wgpu::PresentMode::Immediate)),
        wgpu::PresentMode::Immediate
    );
    assert_eq!(renderer.config.desired_maximum_frame_latency, 1);

    assert_eq!(
        renderer.set_present_mode(Some(wgpu::PresentMode::Fifo)),
        wgpu::PresentMode::Fifo
    );
    assert_eq!(renderer.config.desired_maximum_frame_latency, 2);
    let fifo_caps: serde_json::Value = serde_json::from_str(&renderer.capabilities_json()).unwrap();
    assert_eq!(fifo_caps["desired_maximum_frame_latency"], 2);

    // Verify set_ui_views fast-skips when incoming Vec<UiViewSurface> equals stored surfaces.
    assert_eq!(renderer.ui_view_updates, 0);
    renderer.set_ui_views(Vec::new()).unwrap();
    assert_eq!(renderer.ui_view_updates, 0);
    let view_a = engine_features::UiViewSurface {
        entity: "e8250000-0000-4000-8000-000000000001".into(),
        view: "minimap".into(),
        rect: [8.0, 8.0, 48.0, 48.0],
        clip: [0.0, 0.0, 128.0, 128.0],
        masks: Vec::new(),
    };
    renderer.set_ui_views(vec![view_a.clone()]).unwrap();
    assert_eq!(renderer.ui_view_updates, 1);
    renderer.set_ui_views(vec![view_a.clone()]).unwrap();
    assert_eq!(
        renderer.ui_view_updates, 1,
        "equal ui_views must fast-skip replacement"
    );
    let mut view_b = view_a;
    view_b.rect = [16.0, 16.0, 48.0, 48.0];
    renderer.set_ui_views(vec![view_b]).unwrap();
    assert_eq!(renderer.ui_view_updates, 2);
    renderer.set_ui_views(Vec::new()).unwrap();
    assert_eq!(renderer.ui_view_updates, 3);
    renderer.set_ui_views(Vec::new()).unwrap();
    assert_eq!(renderer.ui_view_updates, 3);

    // Verify rendering with empty particles + trails succeeds cleanly with zero GPU faults.
    let cube: RenderEntity = serde_json::from_value(serde_json::json!({
        "id": "e8250000-0000-4000-8000-000000000002",
        "label": "Wave25Box",
        "kind": "box",
        "translation": [0.0, 0.0, 0.0],
        "rotation": [0.0, 0.0, 0.0, 1.0],
        "scale": [1.5, 1.5, 1.5],
        "color": [0.25, 0.65, 0.95],
        "roughness": 0.4,
        "metallic": 0.1,
        "role": "object",
        "active": true
    }))
    .unwrap();
    pollster::block_on(
        renderer
            .prepare_scene_render_pipeline(std::slice::from_ref(&cube))
            .unwrap(),
    )
    .unwrap();
    renderer
        .draw_entities_with_trails(std::slice::from_ref(&cube), &[], &[])
        .unwrap();
    let frame = renderer.capture_rgba().unwrap();
    assert_eq!(frame.rgba.len(), 128 * 128 * 4);
    assert!(frame.rgba.iter().any(|&b| b != 0));
    assert!(renderer.fault.lock().unwrap().is_none());
}

#[test]
fn wave26_agx_reinhard_aces_and_none_tone_mapping_render_on_gpu() {
    use sha2::{Digest, Sha256};

    let mut renderer = pollster::block_on(SceneRenderer::create_native_offscreen([128, 128]))
        .expect("native offscreen renderer");
    renderer.set_grid(false);
    renderer.set_gizmos(false);
    renderer
        .set_camera(
            &serde_json::json!({
                "projection": "perspective",
                "target": [0.0, 0.0, 0.0],
                "yaw": 0.0,
                "pitch": 0.0,
                "distance": 5.0,
                "ortho_height": 4.0,
                "fov_y": 0.9,
                "near": 0.1,
                "far": 100.0
            })
            .to_string(),
        )
        .unwrap();

    let sha = |frame: &CapturedFrame| -> String { format!("{:x}", Sha256::digest(&frame.rgba)) };
    let sample_avg_rgb = |frame: &CapturedFrame, cx: usize, cy: usize, half: usize| -> [f32; 3] {
        let mut sum = [0.0f32; 3];
        let mut count = 0.0f32;
        for y in cy.saturating_sub(half)..=(cy + half).min(frame.height as usize - 1) {
            for x in cx.saturating_sub(half)..=(cx + half).min(frame.width as usize - 1) {
                let idx = (y * frame.width as usize + x) * 4;
                sum[0] += f32::from(frame.rgba[idx]);
                sum[1] += f32::from(frame.rgba[idx + 1]);
                sum[2] += f32::from(frame.rgba[idx + 2]);
                count += 1.0;
            }
        }
        [sum[0] / count, sum[1] / count, sum[2] / count]
    };

    // High-energy pure red directional light produces linear HDR radiance >> 4.0 on the white box.
    let make_pipe = |post: serde_json::Value| -> RenderEntity {
        serde_json::from_value(serde_json::json!({
            "id": "e8260000-0000-4000-8000-000000000001",
            "label": "TonePipeline",
            "kind": "none",
            "translation": [0.0, 0.0, 0.0],
            "rotation": [0.0, 0.0, 0.0, 1.0],
            "scale": [1.0, 1.0, 1.0],
            "color": [1.0, 1.0, 1.0],
            "role": "object",
            "active": true,
            "render_pipeline": {
                "hdr": "auto",
                "environment": {
                    "light_direction": [0.0, 0.0, 1.0],
                    "light_color": [60.0, 0.0, 0.0],
                    "ambient": [0.0, 0.0, 0.0],
                    "fog_density": 0.0,
                    "shadows": false
                },
                "post": post
            }
        }))
        .unwrap()
    };
    let hdr_box: RenderEntity = serde_json::from_value(serde_json::json!({
        "id": "e8260000-0000-4000-8000-000000000002",
        "label": "HdrBox",
        "kind": "box",
        "translation": [-1.0, 0.0, 0.0],
        "rotation": [0.0, 0.0, 0.0, 1.0],
        "scale": [1.6, 1.6, 1.6],
        "color": [1.0, 1.0, 1.0],
        "roughness": 0.9,
        "metallic": 0.0,
        "role": "object",
        "active": true
    }))
    .unwrap();
    let mid_box: RenderEntity = serde_json::from_value(serde_json::json!({
        "id": "e8260000-0000-4000-8000-000000000003",
        "label": "MidBox",
        "kind": "box",
        "translation": [1.0, 0.0, 0.0],
        "rotation": [0.0, 0.0, 0.0, 1.0],
        "scale": [1.6, 1.6, 1.6],
        "color": [0.05, 0.05, 0.05],
        "roughness": 0.9,
        "metallic": 0.0,
        "role": "object",
        "active": true
    }))
    .unwrap();
    let render = |renderer: &mut SceneRenderer, post: serde_json::Value| -> CapturedFrame {
        let entities = [make_pipe(post), hdr_box.clone(), mid_box.clone()];
        pollster::block_on(renderer.prepare_scene_render_pipeline(&entities).unwrap()).unwrap();
        renderer.draw_entities(&entities, &[]).unwrap();
        renderer.capture_rgba().unwrap()
    };

    let f_default = render(&mut renderer, serde_json::json!({}));
    let f_aces = render(&mut renderer, serde_json::json!({ "tone_mapping": "aces" }));
    let f_none = render(&mut renderer, serde_json::json!({ "tone_mapping": "none" }));
    let f_agx = render(&mut renderer, serde_json::json!({ "tone_mapping": "agx" }));
    let f_reinhard = render(
        &mut renderer,
        serde_json::json!({ "tone_mapping": "reinhard" }),
    );

    assert_eq!(
        sha(&f_default),
        sha(&f_aces),
        "explicit tone_mapping=aces must match omitted default bit-for-bit"
    );
    assert_ne!(sha(&f_aces), sha(&f_agx));
    assert_ne!(sha(&f_aces), sha(&f_reinhard));
    assert_ne!(sha(&f_agx), sha(&f_reinhard));
    assert_ne!(sha(&f_none), sha(&f_agx));

    // Left box (px 36, 64) receives very bright pure red HDR (> 15.0 linear); right box (px 92, 64)
    // receives dimmer red (~0.9 linear).
    let none_hi = sample_avg_rgb(&f_none, 36, 64, 2);
    let agx_hi = sample_avg_rgb(&f_agx, 36, 64, 2);
    let reinhard_hi = sample_avg_rgb(&f_reinhard, 36, 64, 2);
    let reinhard_mid = sample_avg_rgb(&f_reinhard, 92, 64, 2);

    // None hard-clips R=255 while G,B stay ~0.
    assert!(
        none_hi[0] > 250.0 && none_hi[1] < 10.0 && none_hi[2] < 10.0,
        "none should hard-clip pure red highlight: {none_hi:?}"
    );
    // AgX smoothly desaturates intense HDR red highlights toward warm white without clipping G/B to 0.
    assert!(
        agx_hi[0] > 220.0 && agx_hi[1] > 40.0 && agx_hi[2] > 40.0,
        "agx must smoothly desaturate intense HDR red highlight: {agx_hi:?}"
    );
    // Reinhard compresses monotonically while preserving pure-red chroma (R_hi > R_mid > 0, G/B near 0).
    assert!(
        reinhard_hi[0] > reinhard_mid[0] + 40.0
            && reinhard_mid[0] > 100.0
            && reinhard_hi[1] < 10.0
            && reinhard_hi[2] < 10.0,
        "reinhard must monotonically compress highlights: hi={reinhard_hi:?}, mid={reinhard_mid:?}"
    );
    assert!(renderer.fault.lock().unwrap().is_none());
}

#[test]
fn wave26_directional_shadow_cascade_frustum_culling_culls_far_casters_and_keeps_shadows_on_gpu() {
    let mut renderer = pollster::block_on(SceneRenderer::create_native_offscreen([128, 128]))
        .expect("native offscreen renderer");
    renderer.set_grid(false);
    renderer.set_gizmos(false);
    renderer
        .set_camera(
            &serde_json::json!({
                "projection": "perspective",
                "target": [0.0, 0.0, 0.0],
                "yaw": 0.0,
                "pitch": 1.35,
                "distance": 26.0,
                "ortho_height": 20.0,
                "fov_y": 1.1,
                "near": 0.1,
                "far": 200.0
            })
            .to_string(),
        )
        .unwrap();

    let sample_avg_rgb = |frame: &CapturedFrame, cx: usize, cy: usize, half: usize| -> [f32; 3] {
        let mut sum = [0.0f32; 3];
        let mut count = 0.0f32;
        for y in cy.saturating_sub(half)..=(cy + half).min(frame.height as usize - 1) {
            for x in cx.saturating_sub(half)..=(cx + half).min(frame.width as usize - 1) {
                let idx = (y * frame.width as usize + x) * 4;
                sum[0] += f32::from(frame.rgba[idx]);
                sum[1] += f32::from(frame.rgba[idx + 1]);
                sum[2] += f32::from(frame.rgba[idx + 2]);
                count += 1.0;
            }
        }
        [sum[0] / count, sum[1] / count, sum[2] / count]
    };
    let luma = |frame: &CapturedFrame, x: usize, y: usize| -> f32 {
        let rgb = sample_avg_rgb(frame, x, y, 2);
        0.299 * rgb[0] + 0.587 * rgb[1] + 0.114 * rgb[2]
    };
    let make_shape =
        |id: &str, kind: &str, pos: [f32; 3], scale: [f32; 3], color: [f32; 3]| -> RenderEntity {
            serde_json::from_value(serde_json::json!({
                "id": id,
                "label": id,
                "kind": kind,
                "translation": pos,
                "rotation": [0.0, 0.0, 0.0, 1.0],
                "scale": scale,
                "color": color,
                "roughness": 0.9,
                "metallic": 0.0,
                "role": "object",
                "active": true
            }))
            .unwrap()
        };

    let pipe: RenderEntity = serde_json::from_value(serde_json::json!({
        "id": "e8260000-0000-4000-8000-000000000010",
        "label": "CullCascadePipeline",
        "kind": "none",
        "translation": [0.0, 0.0, 0.0],
        "rotation": [0.0, 0.0, 0.0, 1.0],
        "scale": [1.0, 1.0, 1.0],
        "color": [1.0, 1.0, 1.0],
        "role": "object",
        "active": true,
        "render_pipeline": {
            "hdr": "auto",
            "environment": {
                "light_direction": [0.6, 0.8, 0.0],
                "light_color": [4.5, 4.5, 4.5],
                "ambient": [0.15, 0.15, 0.18],
                "fog_density": 0.0,
                "shadows": true,
                "shadow": {
                    "bounds": { "center": [0.0, 0.0, 0.0], "radius": 30.0 },
                    "map_size": 512,
                    "snap": true,
                    "cascades": 2,
                    "cascade_split": 0.2,
                    "cascade_blend": 0.1
                }
            }
        }
    }))
    .unwrap();
    let ground = make_shape(
        "e8260000-0000-4000-8000-000000000011",
        "box",
        [0.0, -0.5, 0.0],
        [80.0, 1.0, 80.0],
        [0.85, 0.85, 0.85],
    );
    // Inside cascade 0 (radius 7.5): casts near shadow at x ≈ -0.4 (px 62, 64).
    let near_box = make_shape(
        "e8260000-0000-4000-8000-000000000012",
        "box",
        [1.0, 1.5, 0.0],
        [0.4, 3.0, 1.6],
        [0.7, 0.3, 0.2],
    );
    // Distinct batch (sphere) outside cascade 0 (x = 14 > 7.5) yet inside cascade 1 (radius 30):
    // culled from cascade 0 while still casting crisp shadow in cascade 1 at x ≈ 11.0 (px 106, 64).
    let far_sphere = make_shape(
        "e8260000-0000-4000-8000-000000000013",
        "sphere",
        [14.0, 2.5, 0.0],
        [2.5, 5.0, 4.0],
        [0.2, 0.4, 0.7],
    );
    // Distinct batch (capsule) strictly outside both cascade 0 and cascade 1 (x = 80 > 30):
    // culled in both cascades!
    let distant_capsule = make_shape(
        "e8260000-0000-4000-8000-000000000014",
        "capsule",
        [80.0, 2.0, 0.0],
        [1.0, 2.0, 1.0],
        [0.3, 0.7, 0.3],
    );

    let entities = [pipe, ground, near_box, far_sphere, distant_capsule];
    pollster::block_on(renderer.prepare_scene_render_pipeline(&entities).unwrap()).unwrap();
    renderer.draw_entities(&entities, &[]).unwrap();
    let frame = renderer.capture_rgba().unwrap();

    // Far sphere culled in cascade 0 (1 draw) + distant capsule culled in cascades 0 & 1 (2 draws) = 3 draws.
    assert!(
        renderer.shadow_culled_draws() >= 3,
        "expected >= 3 culled shadow draws across cascades 0+1, got {}",
        renderer.shadow_culled_draws()
    );
    assert!(renderer.shadow_culled_instances() >= 3);
    let caps: serde_json::Value = serde_json::from_str(&renderer.capabilities_json()).unwrap();
    assert_eq!(
        caps["shadow_culled_draws"].as_u64(),
        Some(u64::from(renderer.shadow_culled_draws()))
    );
    assert_eq!(
        caps["shadows"]["shadow_culled_draws"].as_u64(),
        Some(u64::from(renderer.shadow_culled_draws()))
    );
    assert_eq!(
        caps["shadows"]["shadow_culled_instances"].as_u64(),
        Some(u64::from(renderer.shadow_culled_instances()))
    );

    // Both cascade 0 near shadow and cascade 1 far shadow still render crisply on the ground.
    let lit = luma(&frame, 32, 64);
    let near_shadow = luma(&frame, 62, 64);
    let far_shadow = luma(&frame, 106, 64);
    assert!(
        lit > near_shadow + 60.0,
        "near cascade shadow must remain intact after culling: lit={lit:.1}, near={near_shadow:.1}"
    );
    assert!(
        lit > far_shadow + 60.0,
        "far cascade shadow must still cast in cascade 1 after being culled from cascade 0: lit={lit:.1}, far={far_shadow:.1}"
    );
    assert!(renderer.fault.lock().unwrap().is_none());
}

#[test]
fn wave27_local_shadow_atlas_perspective_frustum_culling_culls_off_face_casters_on_gpu() {
    use sha2::{Digest, Sha256};

    let mut renderer = pollster::block_on(SceneRenderer::create_native_offscreen([128, 128]))
        .expect("native offscreen renderer");
    renderer.set_grid(false);
    renderer.set_gizmos(false);
    renderer
        .set_camera(
            &serde_json::json!({
                "projection": "perspective",
                "target": [0.0, 0.0, 0.0],
                "yaw": 0.0,
                "pitch": 1.45,
                "distance": 11.0,
                "ortho_height": 10.0,
                "fov_y": 1.08,
                "near": 0.1,
                "far": 100.0
            })
            .to_string(),
        )
        .unwrap();

    let sha = |frame: &CapturedFrame| -> String { format!("{:x}", Sha256::digest(&frame.rgba)) };
    let sample_avg_rgb = |frame: &CapturedFrame, cx: usize, cy: usize, half: usize| -> [f32; 3] {
        let mut sum = [0.0f32; 3];
        let mut count = 0.0f32;
        for y in cy.saturating_sub(half)..=(cy + half).min(frame.height as usize - 1) {
            for x in cx.saturating_sub(half)..=(cx + half).min(frame.width as usize - 1) {
                let idx = (y * frame.width as usize + x) * 4;
                sum[0] += f32::from(frame.rgba[idx]);
                sum[1] += f32::from(frame.rgba[idx + 1]);
                sum[2] += f32::from(frame.rgba[idx + 2]);
                count += 1.0;
            }
        }
        [sum[0] / count, sum[1] / count, sum[2] / count]
    };
    let luma = |frame: &CapturedFrame, x: usize, y: usize| -> f32 {
        let rgb = sample_avg_rgb(frame, x, y, 2);
        0.299 * rgb[0] + 0.587 * rgb[1] + 0.114 * rgb[2]
    };
    let make_shape =
        |id: &str, kind: &str, pos: [f32; 3], scale: [f32; 3], color: [f32; 3]| -> RenderEntity {
            serde_json::from_value(serde_json::json!({
                "id": id,
                "label": id,
                "kind": kind,
                "translation": pos,
                "rotation": [0.0, 0.0, 0.0, 1.0],
                "scale": scale,
                "color": color,
                "roughness": 0.9,
                "metallic": 0.0,
                "role": "object",
                "active": true
            }))
            .unwrap()
        };

    let pipe: RenderEntity = serde_json::from_value(serde_json::json!({
        "id": "e8270000-0000-4000-8000-000000000001",
        "label": "LocalCullPipeline",
        "kind": "none",
        "translation": [0.0, 0.0, 0.0],
        "rotation": [0.0, 0.0, 0.0, 1.0],
        "scale": [1.0, 1.0, 1.0],
        "color": [1.0, 1.0, 1.0],
        "role": "object",
        "active": true,
        "render_pipeline": {
            "hdr": "auto",
            "environment": {
                "light_direction": [0.0, 1.0, 0.0],
                "light_color": [0.0, 0.0, 0.0],
                "ambient": [0.03, 0.03, 0.04],
                "fog_density": 0.0,
                "shadows": true
            }
        }
    }))
    .unwrap();
    let ground = make_shape(
        "e8270000-0000-4000-8000-000000000002",
        "box",
        [0.0, -0.5, 0.0],
        [40.0, 1.0, 40.0],
        [0.9, 0.9, 0.9],
    );
    // Asymmetric occluder on +X side: visible to +X/-Y faces of point light and spot cone,
    // culled on the other 4 point-light cube faces (-X, +Y, +Z, -Z).
    let sphere_occluder = make_shape(
        "e8270000-0000-4000-8000-000000000003",
        "sphere",
        [1.8, 1.3, 0.0],
        [1.1, 1.1, 1.1],
        [0.4, 0.4, 0.5],
    );
    // Out-of-range caster beyond both lights' range (x = 35): culled on all 7 atlas faces.
    let far_capsule = make_shape(
        "e8270000-0000-4000-8000-000000000004",
        "capsule",
        [35.0, 2.0, 0.0],
        [1.0, 2.0, 1.0],
        [0.3, 0.7, 0.3],
    );
    let make_point = |cast_shadows: bool| -> RenderEntity {
        serde_json::from_value(serde_json::json!({
            "id": "e8270000-0000-4000-8000-000000000005",
            "label": "Point6Face",
            "kind": "none",
            "translation": [0.0, 2.5, 0.0],
            "rotation": [0.0, 0.0, 0.0, 1.0],
            "scale": [1.0, 1.0, 1.0],
            "color": [1.0, 1.0, 1.0],
            "role": "object",
            "active": true,
            "light": {
                "kind": "point",
                "color": [1.0, 0.95, 0.9],
                "intensity": 90.0,
                "range": 14.0,
                "cast_shadows": cast_shadows
            }
        }))
        .unwrap()
    };
    let make_spot = |cast_shadows: bool| -> RenderEntity {
        serde_json::from_value(serde_json::json!({
            "id": "e8270000-0000-4000-8000-000000000006",
            "label": "Spot1Face",
            "kind": "none",
            "translation": [0.0, 6.0, 0.0],
            "rotation": [-std::f32::consts::FRAC_1_SQRT_2, 0.0, 0.0, std::f32::consts::FRAC_1_SQRT_2],
            "scale": [1.0, 1.0, 1.0],
            "color": [1.0, 1.0, 1.0],
            "role": "object",
            "active": true,
            "light": {
                "kind": "spot",
                "color": [0.9, 0.95, 1.0],
                "intensity": 120.0,
                "range": 18.0,
                "inner_cone": 0.35,
                "outer_cone": 0.75,
                "cast_shadows": cast_shadows
            }
        }))
        .unwrap()
    };

    // 1) With cast_shadows: true on 6-face point + 1-face spot (7 active faces), off-face casters
    // are culled while the +X sphere still casts a crisp shadow on the ground at x ≈ +3.0 (px 93, 64).
    let shadowed_entities = [
        pipe.clone(),
        ground.clone(),
        sphere_occluder.clone(),
        far_capsule.clone(),
        make_point(true),
        make_spot(true),
    ];
    pollster::block_on(
        renderer
            .prepare_scene_render_pipeline(&shadowed_entities)
            .unwrap(),
    )
    .unwrap();
    renderer.draw_entities(&shadowed_entities, &[]).unwrap();
    let f_shadowed = renderer.capture_rgba().unwrap();

    assert!(
        renderer.local_shadow_culled_draws() >= 11,
        "expected >= 11 culled local shadow draws (4+ off-face sphere + 7 out-of-range capsule), got {}",
        renderer.local_shadow_culled_draws()
    );
    assert!(renderer.local_shadow_culled_instances() >= 11);
    let caps: serde_json::Value = serde_json::from_str(&renderer.capabilities_json()).unwrap();
    assert_eq!(caps["local_shadows"]["active_faces"], 7);
    assert_eq!(
        caps["shadows"]["local_shadow_culled_draws"].as_u64(),
        Some(u64::from(renderer.local_shadow_culled_draws()))
    );
    assert_eq!(
        caps["shadows"]["local_shadow_culled_instances"].as_u64(),
        Some(u64::from(renderer.local_shadow_culled_instances()))
    );

    // 2) With cast_shadows: false, local shadow culling counters reset to 0 and shadow disappears.
    let unshadowed_entities = [
        pipe,
        ground,
        sphere_occluder,
        far_capsule,
        make_point(false),
        make_spot(false),
    ];
    pollster::block_on(
        renderer
            .prepare_scene_render_pipeline(&unshadowed_entities)
            .unwrap(),
    )
    .unwrap();
    renderer.draw_entities(&unshadowed_entities, &[]).unwrap();
    let f_unshadowed = renderer.capture_rgba().unwrap();
    assert_eq!(renderer.local_shadow_culled_draws(), 0);
    assert_eq!(renderer.local_shadow_culled_instances(), 0);
    assert_ne!(sha(&f_shadowed), sha(&f_unshadowed));

    let lit_side = luma(&f_shadowed, 42, 64);
    let shadowed_side = luma(&f_shadowed, 93, 64);
    let unshadowed_side = luma(&f_unshadowed, 93, 64);
    assert!(
        lit_side > shadowed_side + 50.0 && unshadowed_side > shadowed_side + 50.0,
        "shadowed face must still render crisp occluder shadow after culling: lit={lit_side:.1}, shadowed={shadowed_side:.1}, unshadowed={unshadowed_side:.1}"
    );
    assert!(renderer.fault.lock().unwrap().is_none());
}

#[test]
fn wave28_select_anisotropy_clamp_enables_8x_on_non_gl_and_1x_on_webgl2() {
    for backend in [
        wgpu::Backend::Vulkan,
        wgpu::Backend::Dx12,
        wgpu::Backend::Metal,
        wgpu::Backend::BrowserWebGpu,
    ] {
        assert_eq!(SceneRenderer::select_anisotropy_clamp(backend), 8);
    }
    assert_eq!(SceneRenderer::select_anisotropy_clamp(wgpu::Backend::Gl), 1);
}

#[test]
fn wave28_main_camera_3d_frustum_culling_and_anisotropy_render_on_gpu() {
    use sha2::{Digest, Sha256};

    let mut renderer = pollster::block_on(SceneRenderer::create_native_offscreen([128, 128]))
        .expect("native offscreen renderer");
    renderer.set_grid(false);
    renderer.set_gizmos(false);
    renderer
        .set_camera(
            &serde_json::json!({
                "projection": "perspective",
                "target": [0.0, 0.0, 0.0],
                "yaw": 0.0,
                "pitch": 0.0,
                "distance": 6.0,
                "ortho_height": 6.0,
                "fov_y": 0.85,
                "near": 0.5,
                "far": 100.0
            })
            .to_string(),
        )
        .unwrap();

    let sha = |frame: &CapturedFrame| -> String { format!("{:x}", Sha256::digest(&frame.rgba)) };
    let sample_avg_rgb = |frame: &CapturedFrame, cx: usize, cy: usize, half: usize| -> [f32; 3] {
        let mut sum = [0.0f32; 3];
        let mut count = 0.0f32;
        for y in cy.saturating_sub(half)..=(cy + half).min(frame.height as usize - 1) {
            for x in cx.saturating_sub(half)..=(cx + half).min(frame.width as usize - 1) {
                let idx = (y * frame.width as usize + x) * 4;
                sum[0] += f32::from(frame.rgba[idx]);
                sum[1] += f32::from(frame.rgba[idx + 1]);
                sum[2] += f32::from(frame.rgba[idx + 2]);
                count += 1.0;
            }
        }
        [sum[0] / count, sum[1] / count, sum[2] / count]
    };

    let pipe: RenderEntity = serde_json::from_value(serde_json::json!({
        "id": "e8280000-0000-4000-8000-000000000001",
        "label": "MainCullPipeline",
        "kind": "none",
        "translation": [0.0, 0.0, 0.0],
        "rotation": [0.0, 0.0, 0.0, 1.0],
        "scale": [1.0, 1.0, 1.0],
        "color": [1.0, 1.0, 1.0],
        "role": "object",
        "active": true,
        "render_pipeline": {
            "hdr": "auto",
            "environment": {
                "light_direction": [0.2, 0.5, 0.8],
                "light_color": [3.5, 3.5, 3.5],
                "ambient": [0.25, 0.25, 0.25],
                "fog_density": 0.0,
                "shadows": false
            }
        }
    }))
    .unwrap();
    let make_shape =
        |id: &str, kind: &str, pos: [f32; 3], color: [f32; 3], opacity: f32| -> RenderEntity {
            let mut val = serde_json::json!({
                "id": id,
                "label": id,
                "kind": kind,
                "translation": pos,
                "rotation": [0.0, 0.0, 0.0, 1.0],
                "scale": [1.6, 1.6, 1.6],
                "color": color,
                "roughness": 0.7,
                "metallic": 0.0,
                "role": "object",
                "active": true
            });
            if opacity < 1.0 {
                val["material_features"] = serde_json::json!({
                    "alpha_mode": "blend",
                    "opacity": opacity
                });
            }
            serde_json::from_value(val).unwrap()
        };

    // Visible foreground box in front of camera at [0, 0, 0].
    let visible_box = make_shape(
        "e8280000-0000-4000-8000-000000000002",
        "box",
        [0.0, 0.0, 0.0],
        [0.1, 0.8, 0.95],
        1.0,
    );
    // 5 off-frustum meshes: opaque behind camera, opaque far left, opaque far right,
    // transparent behind camera, and an extra off-frustum box sharing Geometry::Cube batch.
    let behind_sphere = make_shape(
        "e8280000-0000-4000-8000-000000000003",
        "sphere",
        [0.0, 0.0, 20.0],
        [0.9, 0.1, 0.1],
        1.0,
    );
    let far_left_capsule = make_shape(
        "e8280000-0000-4000-8000-000000000004",
        "capsule",
        [-30.0, 0.0, 0.0],
        [0.9, 0.8, 0.1],
        1.0,
    );
    let far_right_cylinder = make_shape(
        "e8280000-0000-4000-8000-000000000005",
        "cylinder",
        [30.0, 0.0, 0.0],
        [0.2, 0.9, 0.2],
        1.0,
    );
    let behind_transparent_ring = make_shape(
        "e8280000-0000-4000-8000-000000000006",
        "ring",
        [0.0, 0.0, 25.0],
        [0.9, 0.2, 0.9],
        0.5,
    );
    let offscreen_shared_box = make_shape(
        "e8280000-0000-4000-8000-000000000007",
        "box",
        [-40.0, 0.0, 0.0],
        [0.9, 0.4, 0.1],
        1.0,
    );

    let full_scene = [
        pipe.clone(),
        visible_box.clone(),
        behind_sphere,
        far_left_capsule,
        far_right_cylinder,
        behind_transparent_ring,
        offscreen_shared_box,
    ];
    pollster::block_on(renderer.prepare_scene_render_pipeline(&full_scene).unwrap()).unwrap();
    renderer.draw_entities(&full_scene, &[]).unwrap();
    let f_full = renderer.capture_rgba().unwrap();

    // Verify 4 whole batches culled (sphere, capsule, cylinder, transparent ring) and 5 instances
    // culled (including offscreen_shared_box sub-run in the Geometry::Cube batch).
    assert!(
        renderer.main_culled_draws() >= 4,
        "expected >= 4 culled main-camera draws, got {}",
        renderer.main_culled_draws()
    );
    assert!(
        renderer.main_culled_instances() >= 5,
        "expected >= 5 culled main-camera instances, got {}",
        renderer.main_culled_instances()
    );

    let caps: serde_json::Value = serde_json::from_str(&renderer.capabilities_json()).unwrap();
    if caps["backend"].as_str() != Some("Gl") {
        assert_eq!(caps["anisotropy_clamp"], 8);
    } else {
        assert_eq!(caps["anisotropy_clamp"], 1);
    }
    assert_eq!(
        caps["culling"]["main_culled_draws"].as_u64(),
        Some(u64::from(renderer.main_culled_draws()))
    );
    assert_eq!(
        caps["culling"]["main_culled_instances"].as_u64(),
        Some(u64::from(renderer.main_culled_instances()))
    );
    assert!(caps["culling"]["shadow_culled_draws"].is_u64());
    assert!(caps["culling"]["shadow_culled_instances"].is_u64());
    assert!(caps["culling"]["local_shadow_culled_draws"].is_u64());
    assert!(caps["culling"]["local_shadow_culled_instances"].is_u64());

    // Foreground cyan box renders crisply at center and matches a scene with ONLY visible_box bit-for-bit.
    let center = sample_avg_rgb(&f_full, 64, 64, 2);
    assert!(
        center[2] > center[0] + 60.0 && center[1] > center[0] + 40.0,
        "foreground cyan box must remain visible: {center:?}"
    );
    let only_visible = [pipe, visible_box];
    pollster::block_on(
        renderer
            .prepare_scene_render_pipeline(&only_visible)
            .unwrap(),
    )
    .unwrap();
    renderer.draw_entities(&only_visible, &[]).unwrap();
    let f_only_visible = renderer.capture_rgba().unwrap();
    assert_eq!(renderer.main_culled_draws(), 0);
    assert_eq!(renderer.main_culled_instances(), 0);
    assert_eq!(
        sha(&f_full),
        sha(&f_only_visible),
        "main-camera culling of off-frustum meshes must be pixel-identical to omitting them"
    );
    assert!(renderer.fault.lock().unwrap().is_none());
}

#[test]
fn wave29_front_to_back_opaque_early_z_draw_order_renders_stacked_3d_meshes_on_gpu() {
    let mut renderer = pollster::block_on(SceneRenderer::create_native_offscreen([128, 128]))
        .expect("native offscreen renderer");
    renderer.set_grid(false);
    renderer.set_gizmos(false);
    renderer
        .set_camera(
            &serde_json::json!({
                "projection": "perspective",
                "target": [0.0, 0.0, -6.0],
                "yaw": 0.0,
                "pitch": 0.0,
                "distance": 8.0,
                "ortho_height": 6.0,
                "fov_y": 0.9,
                "near": 0.1,
                "far": 100.0
            })
            .to_string(),
        )
        .unwrap();

    let sample_avg_rgb = |frame: &CapturedFrame, cx: usize, cy: usize, half: usize| -> [f32; 3] {
        let mut sum = [0.0f32; 3];
        let mut count = 0.0f32;
        for y in cy.saturating_sub(half)..=(cy + half).min(frame.height as usize - 1) {
            for x in cx.saturating_sub(half)..=(cx + half).min(frame.width as usize - 1) {
                let idx = (y * frame.width as usize + x) * 4;
                sum[0] += f32::from(frame.rgba[idx]);
                sum[1] += f32::from(frame.rgba[idx + 1]);
                sum[2] += f32::from(frame.rgba[idx + 2]);
                count += 1.0;
            }
        }
        [sum[0] / count, sum[1] / count, sum[2] / count]
    };

    let pipe: RenderEntity = serde_json::from_value(serde_json::json!({
        "id": "e8290000-0000-4000-8000-000000000001",
        "label": "EarlyZPipeline",
        "kind": "none",
        "translation": [0.0, 0.0, 0.0],
        "rotation": [0.0, 0.0, 0.0, 1.0],
        "scale": [1.0, 1.0, 1.0],
        "color": [1.0, 1.0, 1.0],
        "role": "object",
        "active": true,
        "render_pipeline": {
            "hdr": "auto",
            "environment": {
                "light_direction": [0.0, 0.3, 0.95],
                "light_color": [3.5, 3.5, 3.5],
                "ambient": [0.25, 0.25, 0.25],
                "fog_density": 0.0,
                "shadows": false
            }
        }
    }))
    .unwrap();
    let make_shape =
        |id: &str, kind: &str, pos: [f32; 3], scale: [f32; 3], color: [f32; 3]| -> RenderEntity {
            serde_json::from_value(serde_json::json!({
                "id": id,
                "label": id,
                "kind": kind,
                "translation": pos,
                "rotation": [0.0, 0.0, 0.0, 1.0],
                "scale": scale,
                "color": color,
                "roughness": 0.85,
                "metallic": 0.0,
                "role": "object",
                "active": true
            }))
            .unwrap()
        };

    // Stacked overlapping opaque 3D shapes submitted in reverse (far -> mid -> near) order.
    let far_red_box = make_shape(
        "e8290000-0000-4000-8000-000000000002",
        "box",
        [0.0, 0.0, -12.0],
        [8.0, 8.0, 0.5],
        [0.95, 0.1, 0.1],
    );
    let mid_green_cylinder = make_shape(
        "e8290000-0000-4000-8000-000000000003",
        "cylinder",
        [0.0, 0.0, -8.0],
        [3.2, 3.2, 0.5],
        [0.1, 0.9, 0.15],
    );
    let near_blue_sphere = make_shape(
        "e8290000-0000-4000-8000-000000000004",
        "sphere",
        [0.0, 0.0, -4.0],
        [1.4, 1.4, 1.4],
        [0.1, 0.25, 0.95],
    );

    let entities = [pipe, far_red_box, mid_green_cylinder, near_blue_sphere];
    pollster::block_on(renderer.prepare_scene_render_pipeline(&entities).unwrap()).unwrap();
    renderer.draw_entities(&entities, &[]).unwrap();
    let frame = renderer.capture_rgba().unwrap();

    assert!(
        renderer.opaque_front_to_back_draws() >= 3,
        "expected >= 3 front-to-back sorted opaque draws, got {}",
        renderer.opaque_front_to_back_draws()
    );
    let caps: serde_json::Value = serde_json::from_str(&renderer.capabilities_json()).unwrap();
    assert_eq!(caps["culling"]["opaque_front_to_back"], true);
    assert_eq!(
        caps["culling"]["opaque_sorted_draws"].as_u64(),
        Some(u64::from(renderer.opaque_front_to_back_draws()))
    );

    // Center pixel shows the near blue sphere cleanly occluding mid green and far red;
    // outer pixel shows the far red box where near and mid do not cover it.
    let center = sample_avg_rgb(&frame, 64, 64, 2);
    let outer = sample_avg_rgb(&frame, 34, 64, 2);
    assert!(
        center[2] > center[0] + 60.0 && center[2] > center[1] + 40.0,
        "near blue sphere must cleanly occlude deeper opaque geometry: {center:?}"
    );
    assert!(
        outer[0] > outer[1] + 60.0 && outer[0] > outer[2] + 60.0,
        "far red box must remain visible around nearer occluders: {outer:?}"
    );
    assert!(renderer.fault.lock().unwrap().is_none());
}

#[test]
fn wave30_aerial_perspective_fog_sun_scatter_renders_warm_toward_sun_and_cool_away_on_gpu() {
    use sha2::{Digest, Sha256};

    let mut renderer = pollster::block_on(SceneRenderer::create_native_offscreen([128, 128]))
        .expect("native offscreen renderer");
    renderer.set_grid(false);
    renderer.set_gizmos(false);
    renderer
        .set_camera(
            &serde_json::json!({
                "projection": "perspective",
                "target": [0.0, 0.0, -25.0],
                "yaw": 0.0,
                "pitch": 0.0,
                "distance": 25.0,
                "ortho_height": 10.0,
                "fov_y": 0.9,
                "near": 0.1,
                "far": 100.0
            })
            .to_string(),
        )
        .unwrap();

    let sha = |frame: &CapturedFrame| -> String { format!("{:x}", Sha256::digest(&frame.rgba)) };
    let sample_avg_rgb = |frame: &CapturedFrame, cx: usize, cy: usize, half: usize| -> [f32; 3] {
        let mut sum = [0.0f32; 3];
        let mut count = 0.0f32;
        for y in cy.saturating_sub(half)..=(cy + half).min(frame.height as usize - 1) {
            for x in cx.saturating_sub(half)..=(cx + half).min(frame.width as usize - 1) {
                let idx = (y * frame.width as usize + x) * 4;
                sum[0] += f32::from(frame.rgba[idx]);
                sum[1] += f32::from(frame.rgba[idx + 1]);
                sum[2] += f32::from(frame.rgba[idx + 2]);
                count += 1.0;
            }
        }
        [sum[0] / count, sum[1] / count, sum[2] / count]
    };

    let distant_wall: RenderEntity = serde_json::from_value(serde_json::json!({
        "id": "e8300000-0000-4000-8000-000000000002",
        "label": "DistantWall",
        "kind": "box",
        "translation": [0.0, 0.0, -25.0],
        "rotation": [0.0, 0.0, 0.0, 1.0],
        "scale": [40.0, 30.0, 1.0],
        "color": [0.08, 0.08, 0.08],
        "roughness": 0.95,
        "metallic": 0.0,
        "role": "object",
        "active": true
    }))
    .unwrap();

    let make_pipe = |light_dir: [f64; 3], fog_block: Option<serde_json::Value>| -> RenderEntity {
        let mut env = serde_json::json!({
            "light_direction": light_dir,
            "light_color": [6.0, 2.4, 0.6],
            "ambient": [0.04, 0.04, 0.04],
            "fog_color": [0.08, 0.14, 0.28],
            "fog_density": 0.08,
            "shadows": false
        });
        if let Some(fog) = fog_block {
            env["fog"] = fog;
        }
        serde_json::from_value(serde_json::json!({
            "id": "e8300000-0000-4000-8000-000000000001",
            "label": "FogScatterPipeline",
            "kind": "none",
            "translation": [0.0, 0.0, 0.0],
            "rotation": [0.0, 0.0, 0.0, 1.0],
            "scale": [1.0, 1.0, 1.0],
            "color": [1.0, 1.0, 1.0],
            "role": "object",
            "active": true,
            "render_pipeline": {
                "hdr": "auto",
                "environment": env
            }
        }))
        .unwrap()
    };
    let render = |renderer: &mut SceneRenderer, pipe: RenderEntity| -> CapturedFrame {
        let entities = [pipe, distant_wall.clone()];
        pollster::block_on(renderer.prepare_scene_render_pipeline(&entities).unwrap()).unwrap();
        renderer.draw_entities(&entities, &[]).unwrap();
        renderer.capture_rgba().unwrap()
    };

    // 1) sun_scatter = 0.0 matches omitted fog block bit-for-bit.
    let f_legacy = render(&mut renderer, make_pipe([0.0, 0.05, -0.998], None));
    let f_zero = render(
        &mut renderer,
        make_pipe(
            [0.0, 0.05, -0.998],
            Some(serde_json::json!({ "sun_scatter": 0.0 })),
        ),
    );
    assert_eq!(
        sha(&f_legacy),
        sha(&f_zero),
        "sun_scatter=0.0 must match omitted fog bit-for-bit"
    );

    // 2) Looking toward the sun (-Z) with sun_scatter = 1.5 adds a warm golden-orange aerial glow.
    let f_toward_sun = render(
        &mut renderer,
        make_pipe(
            [0.0, 0.05, -0.998],
            Some(serde_json::json!({ "sun_scatter": 1.5 })),
        ),
    );
    assert_ne!(sha(&f_zero), sha(&f_toward_sun));

    // 3) Looking away from the sun (+Z behind camera) with sun_scatter = 1.5 keeps the cool base
    // fog color untouched (exact parity with sun_scatter = 0.0 in the anti-solar direction).
    let f_away_zero = render(
        &mut renderer,
        make_pipe(
            [0.0, 0.05, 0.998],
            Some(serde_json::json!({ "sun_scatter": 0.0 })),
        ),
    );
    let f_away_scatter = render(
        &mut renderer,
        make_pipe(
            [0.0, 0.05, 0.998],
            Some(serde_json::json!({ "sun_scatter": 1.5 })),
        ),
    );
    assert_eq!(
        sha(&f_away_zero),
        sha(&f_away_scatter),
        "anti-solar view rays must receive zero sun_scatter glow"
    );

    let base_cool = sample_avg_rgb(&f_zero, 64, 64, 4);
    let warm_toward = sample_avg_rgb(&f_toward_sun, 64, 64, 4);
    let cool_away = sample_avg_rgb(&f_away_scatter, 64, 64, 4);
    assert!(
        warm_toward[0] > base_cool[0] + 100.0 && warm_toward[0] > warm_toward[2] + 35.0,
        "toward-sun fog must glow warm orange compared to base cool fog: warm={warm_toward:?}, base={base_cool:?}"
    );
    assert!(
        warm_toward[0] > cool_away[0] + 80.0 && cool_away[2] > cool_away[0] + 20.0,
        "toward-sun fog must be distinctly warmer/brighter than away-from-sun cool fog: warm={warm_toward:?}, away={cool_away:?}"
    );
    assert!(renderer.fault.lock().unwrap().is_none());
}

#[test]
fn wave31_sky_sun_scatter_halo_and_directional_shadow_edge_fade_on_gpu() {
    use sha2::{Digest, Sha256};

    let mut renderer = pollster::block_on(SceneRenderer::create_native_offscreen([128, 128]))
        .expect("native offscreen renderer");
    renderer.set_grid(false);
    renderer.set_gizmos(false);

    let sha = |frame: &CapturedFrame| -> String { format!("{:x}", Sha256::digest(&frame.rgba)) };
    let sample_avg_rgb = |frame: &CapturedFrame, cx: usize, cy: usize, half: usize| -> [f32; 3] {
        let mut sum = [0.0f32; 3];
        let mut count = 0.0f32;
        for y in cy.saturating_sub(half)..=(cy + half).min(frame.height as usize - 1) {
            for x in cx.saturating_sub(half)..=(cx + half).min(frame.width as usize - 1) {
                let idx = (y * frame.width as usize + x) * 4;
                sum[0] += f32::from(frame.rgba[idx]);
                sum[1] += f32::from(frame.rgba[idx + 1]);
                sum[2] += f32::from(frame.rgba[idx + 2]);
                count += 1.0;
            }
        }
        [sum[0] / count, sum[1] / count, sum[2] / count]
    };

    // Part A: Sky dome Mie-like atmospheric solar halo driven by environment.fog.sun_scatter.
    renderer
        .set_camera(
            &serde_json::json!({
                "projection": "perspective",
                "target": [0.0, 0.0, -20.0],
                "yaw": 0.0,
                "pitch": 0.0,
                "distance": 20.0,
                "ortho_height": 10.0,
                "fov_y": 0.9,
                "near": 0.1,
                "far": 100.0
            })
            .to_string(),
        )
        .unwrap();

    let make_sky_pipe =
        |light_dir: [f64; 3], fog_block: Option<serde_json::Value>| -> RenderEntity {
            let mut env = serde_json::json!({
                "light_direction": light_dir,
                "light_color": [6.0, 2.4, 0.6],
                "ambient": [0.04, 0.04, 0.04],
                "fog_density": 0.0,
                "shadows": false,
                "sky": {
                    "enabled": true,
                    "zenith_color": [0.04, 0.08, 0.22],
                    "horizon_color": [0.10, 0.16, 0.28],
                    "ground_color": [0.03, 0.04, 0.06],
                    "sun_disc_size": 2.0,
                    "sun_disc_intensity": 1.0
                }
            });
            if let Some(fog) = fog_block {
                env["fog"] = fog;
            }
            serde_json::from_value(serde_json::json!({
                "id": "e8310000-0000-4000-8000-000000000001",
                "label": "SkyHaloPipeline",
                "kind": "none",
                "translation": [0.0, 0.0, 0.0],
                "rotation": [0.0, 0.0, 0.0, 1.0],
                "scale": [1.0, 1.0, 1.0],
                "color": [1.0, 1.0, 1.0],
                "role": "object",
                "active": true,
                "render_pipeline": {
                    "hdr": "auto",
                    "environment": env
                }
            }))
            .unwrap()
        };

    let render_entities =
        |renderer: &mut SceneRenderer, entities: &[RenderEntity]| -> CapturedFrame {
            pollster::block_on(renderer.prepare_scene_render_pipeline(entities).unwrap()).unwrap();
            renderer.draw_entities(entities, &[]).unwrap();
            renderer.capture_rgba().unwrap()
        };

    let f_sky_omitted = render_entities(&mut renderer, &[make_sky_pipe([0.0, 0.0, -1.0], None)]);
    let f_sky_zero = render_entities(
        &mut renderer,
        &[make_sky_pipe(
            [0.0, 0.0, -1.0],
            Some(serde_json::json!({ "sun_scatter": 0.0 })),
        )],
    );
    assert_eq!(
        sha(&f_sky_omitted),
        sha(&f_sky_zero),
        "sky dome with fog.sun_scatter=0.0 must be bit-exact with omitted fog"
    );

    let f_sky_halo = render_entities(
        &mut renderer,
        &[make_sky_pipe(
            [0.0, 0.0, -1.0],
            Some(serde_json::json!({ "sun_scatter": 1.5 })),
        )],
    );
    assert_ne!(sha(&f_sky_zero), sha(&f_sky_halo));

    // Sample ~13 degrees off the sun disc center where disc == 0 but Mie s^8 halo is strong.
    let zero_halo = sample_avg_rgb(&f_sky_zero, 82, 64, 2);
    let warm_halo = sample_avg_rgb(&f_sky_halo, 82, 64, 2);
    assert!(
        warm_halo[0] > zero_halo[0] + 50.0 && warm_halo[0] > warm_halo[2] + 30.0,
        "sky dome near sun must render a warm atmospheric halo with sun_scatter>0: warm={warm_halo:?}, zero={zero_halo:?}"
    );

    // Anti-solar sky view must stay bit-exact between sun_scatter=0.0 and sun_scatter=1.5.
    let f_sky_away_zero = render_entities(
        &mut renderer,
        &[make_sky_pipe(
            [0.0, 0.0, 1.0],
            Some(serde_json::json!({ "sun_scatter": 0.0 })),
        )],
    );
    let f_sky_away_halo = render_entities(
        &mut renderer,
        &[make_sky_pipe(
            [0.0, 0.0, 1.0],
            Some(serde_json::json!({ "sun_scatter": 1.5 })),
        )],
    );
    assert_eq!(
        sha(&f_sky_away_zero),
        sha(&f_sky_away_halo),
        "anti-solar sky hemisphere must remain untouched by sun_scatter halo"
    );

    // Part B: Smooth directional shadow box edge fade in 0.9..=1.0 (both 1-cascade and 2-cascade).
    // Orthographic camera centered at x=8.0 with ortho_height=8.0 maps x in [4.0, 12.0] to px [0..128].
    // Authored shadow box radius=10.0 centered at origin puts edge=0.60 at x=6.0 (px 32),
    // edge=0.85 at x=8.5 (px 72), edge=0.95 at x=9.5 (px 88), and outside at x=10.75 (px 108).
    renderer
        .set_camera(
            &serde_json::json!({
                "projection": "orthographic",
                "target": [8.0, 0.0, 0.0],
                "yaw": 0.0,
                "pitch": 1.2,
                "distance": 20.0,
                "ortho_height": 8.0,
                "fov_y": 0.9,
                "near": 0.1,
                "far": 100.0
            })
            .to_string(),
        )
        .unwrap();

    let ground: RenderEntity = serde_json::from_value(serde_json::json!({
        "id": "e8310000-0000-4000-8000-000000000002",
        "label": "ShadowGround",
        "kind": "box",
        "translation": [8.0, -0.5, 0.0],
        "rotation": [0.0, 0.0, 0.0, 1.0],
        "scale": [30.0, 1.0, 20.0],
        "color": [0.85, 0.85, 0.85],
        "roughness": 0.95,
        "metallic": 0.0,
        "role": "object",
        "active": true
    }))
    .unwrap();
    // Light arrives from (0, 0.8, -0.6); bar at (0, 4.0, -3.0) casts a continuous shadow strip
    // along z=0 across x in [-13, 13] while staying behind the +Z camera ray.
    let blocker: RenderEntity = serde_json::from_value(serde_json::json!({
        "id": "e8310000-0000-4000-8000-000000000003",
        "label": "ShadowBlocker",
        "kind": "box",
        "translation": [0.0, 4.0, -3.0],
        "rotation": [0.0, 0.0, 0.0, 1.0],
        "scale": [26.0, 0.5, 3.0],
        "color": [0.2, 0.2, 0.2],
        "roughness": 0.95,
        "metallic": 0.0,
        "role": "object",
        "active": true
    }))
    .unwrap();

    for cascades in [1u32, 2u32] {
        let shadow_pipe: RenderEntity = serde_json::from_value(serde_json::json!({
            "id": "e8310000-0000-4000-8000-000000000004",
            "label": "ShadowEdgeFadePipeline",
            "kind": "none",
            "translation": [0.0, 0.0, 0.0],
            "rotation": [0.0, 0.0, 0.0, 1.0],
            "scale": [1.0, 1.0, 1.0],
            "color": [1.0, 1.0, 1.0],
            "role": "object",
            "active": true,
            "render_pipeline": {
                "hdr": "auto",
                "environment": {
                    "light_direction": [0.0, 0.8, -0.6],
                    "light_color": [3.0, 3.0, 3.0],
                    "ambient": [0.06, 0.06, 0.06],
                    "fog_density": 0.0,
                    "shadows": true,
                    "shadow": {
                        "map_size": 1024,
                        "snap": false,
                        "cascades": cascades,
                        "cascade_split": 0.4,
                        "cascade_blend": 0.15,
                        "bounds": {
                            "center": [0.0, 0.0, 0.0],
                            "radius": 10.0
                        }
                    }
                }
            }
        }))
        .unwrap();

        let frame = render_entities(
            &mut renderer,
            &[shadow_pipe, ground.clone(), blocker.clone()],
        );
        let inner_60 = sample_avg_rgb(&frame, 32, 64, 1)[0];
        let inner_85 = sample_avg_rgb(&frame, 72, 64, 1)[0];
        let fade_95 = sample_avg_rgb(&frame, 88, 64, 1)[0];
        let outside_107 = sample_avg_rgb(&frame, 108, 64, 1)[0];

        assert!(
            (inner_60 - inner_85).abs() < 3.0,
            "cascades={cascades}: shadow inside <=0.9 must remain crisp and uniform: inner_60={inner_60}, inner_85={inner_85}"
        );
        assert!(
            fade_95 > inner_85 + 25.0 && fade_95 < outside_107 - 25.0,
            "cascades={cascades}: shadow at edge=0.95 must smoothly fade between shadowed ({inner_85}) and lit ({outside_107}), got {fade_95}"
        );
    }

    assert!(renderer.fault.lock().unwrap().is_none());
}

#[test]
fn wave31_group_list_pool_preserves_order_and_reuses_buffers_zero_alloc_past_256_groups() {
    let mut pool = GroupListPool::default();
    let mut out = Vec::new();
    let mut out_bounds = Vec::new();
    let tag_instance = |tag: f32| Instance::with_model(Mat4::IDENTITY, [tag, 0.0, 0.0], 0.5, 0.0);

    // Frame 1: populate 384 distinct groups (well past the former 256-slot truncation cap)
    // with a mix of contiguous runs and interleaved pushes.
    let group_count = 384usize;
    let fill = |pool: &mut GroupListPool| {
        for i in 0..8 {
            pool.push(0, tag_instance(1000.0 + i as f32), None);
        }
        for pass in 0..3 {
            for slot in 1..group_count {
                pool.push(slot, tag_instance((slot * 10 + pass) as f32), None);
            }
        }
    };

    fill(&mut pool);
    out.clear();
    pool.extend_into(0, &mut out, &mut out_bounds, false);
    assert_eq!(out.len(), 8);
    for (i, inst) in out.iter().enumerate() {
        assert_eq!(inst.color[0], 1000.0 + i as f32);
    }
    out.clear();
    pool.extend_into(350, &mut out, &mut out_bounds, false);
    assert_eq!(out.len(), 3);
    assert_eq!(out[0].color[0], 3500.0);
    assert_eq!(out[1].color[0], 3501.0);
    assert_eq!(out[2].color[0], 3502.0);

    let inst_ptr = pool.instances.as_ptr();
    let next_ptr = pool.next.as_ptr();
    let spans_ptr = pool.spans.as_ptr();
    let inst_cap = pool.instances.capacity();
    let next_cap = pool.next.capacity();
    let spans_cap = pool.spans.capacity();

    for _ in 0..3 {
        pool.recycle(staging::PER_BUFFER_LIMIT);
        assert!(pool.instances.is_empty());
        assert!(pool.next.is_empty());
        assert!(pool.spans.is_empty());
        fill(&mut pool);
        assert_eq!(pool.instances.as_ptr(), inst_ptr);
        assert_eq!(pool.next.as_ptr(), next_ptr);
        assert_eq!(pool.spans.as_ptr(), spans_ptr);
        assert_eq!(pool.instances.capacity(), inst_cap);
        assert_eq!(pool.next.capacity(), next_cap);
        assert_eq!(pool.spans.capacity(), spans_cap);
    }

    pool.recycle(64);
    assert_eq!(pool.instances.capacity(), 0);
    assert_eq!(pool.next.capacity(), 0);
    assert_eq!(pool.spans.capacity(), 0);
}

#[test]
fn wave32_post_cas_sharpen_boosts_edge_contrast_and_stays_bit_exact_at_zero_on_gpu() {
    use sha2::{Digest, Sha256};

    let mut renderer = pollster::block_on(SceneRenderer::create_native_offscreen([128, 128]))
        .expect("native offscreen renderer");
    renderer.set_grid(false);
    renderer.set_gizmos(false);
    renderer
        .set_camera(
            &serde_json::json!({
                "projection": "orthographic",
                "target": [0.0, 0.0, 0.0],
                "yaw": 0.0,
                "pitch": 0.0,
                "distance": 10.0,
                "ortho_height": 4.0,
                "fov_y": 0.9,
                "near": 0.1,
                "far": 50.0
            })
            .to_string(),
        )
        .unwrap();

    let sha = |frame: &CapturedFrame| -> String { format!("{:x}", Sha256::digest(&frame.rgba)) };
    let pixel_r = |frame: &CapturedFrame, x: usize, y: usize| -> f32 {
        f32::from(frame.rgba[(y * frame.width as usize + x) * 4])
    };

    let left_box: RenderEntity = serde_json::from_value(serde_json::json!({
        "id": "e8320000-0000-4000-8000-000000000002",
        "label": "LeftDarkPanel",
        "kind": "box",
        "translation": [-1.5, 0.0, 0.0],
        "rotation": [0.0, 0.0, 0.0, 1.0],
        "scale": [3.0, 6.0, 1.0],
        "color": [0.22, 0.22, 0.22],
        "roughness": 1.0,
        "metallic": 0.0,
        "role": "object",
        "active": true
    }))
    .unwrap();
    let right_box: RenderEntity = serde_json::from_value(serde_json::json!({
        "id": "e8320000-0000-4000-8000-000000000003",
        "label": "RightBrightPanel",
        "kind": "box",
        "translation": [1.5, 0.0, 0.0],
        "rotation": [0.0, 0.0, 0.0, 1.0],
        "scale": [3.0, 6.0, 1.0],
        "color": [0.72, 0.72, 0.72],
        "roughness": 1.0,
        "metallic": 0.0,
        "role": "object",
        "active": true
    }))
    .unwrap();

    let make_pipe = |sharpen: Option<f64>| -> RenderEntity {
        let mut post = serde_json::json!({
            "exposure": 1.0,
            "tone_mapping": "aces"
        });
        if let Some(val) = sharpen {
            post["sharpen"] = serde_json::json!(val);
        }
        serde_json::from_value(serde_json::json!({
            "id": "e8320000-0000-4000-8000-000000000001",
            "label": "SharpenPipeline",
            "kind": "none",
            "translation": [0.0, 0.0, 0.0],
            "rotation": [0.0, 0.0, 0.0, 1.0],
            "scale": [1.0, 1.0, 1.0],
            "color": [1.0, 1.0, 1.0],
            "role": "object",
            "active": true,
            "render_pipeline": {
                "hdr": "auto",
                "environment": {
                    "light_direction": [0.0, 0.0, 1.0],
                    "light_color": [1.5, 1.5, 1.5],
                    "ambient": [0.15, 0.15, 0.15],
                    "fog_density": 0.0,
                    "shadows": false
                },
                "post": post
            }
        }))
        .unwrap()
    };

    let render = |renderer: &mut SceneRenderer, sharpen: Option<f64>| -> CapturedFrame {
        let entities = [make_pipe(sharpen), left_box.clone(), right_box.clone()];
        pollster::block_on(renderer.prepare_scene_render_pipeline(&entities).unwrap()).unwrap();
        renderer.draw_entities(&entities, &[]).unwrap();
        renderer.capture_rgba().unwrap()
    };

    let f_omitted = render(&mut renderer, None);
    let f_zero = render(&mut renderer, Some(0.0));
    assert_eq!(
        sha(&f_omitted),
        sha(&f_zero),
        "post.sharpen=0.0 must be 100% bit-exact with omitted sharpen"
    );

    let f_sharp = render(&mut renderer, Some(0.75));
    assert_ne!(
        sha(&f_zero),
        sha(&f_sharp),
        "post.sharpen=0.75 must alter edge pixels"
    );

    // Flat interiors and pixels 2 texels away from the edge must stay untouched (no ringing).
    for x in [20usize, 62, 65, 108] {
        assert_eq!(
            pixel_r(&f_sharp, x, 64),
            pixel_r(&f_zero, x, 64),
            "flat/non-adjacent pixel x={x} must remain untouched by 5-tap CAS-lite"
        );
    }

    // Immediate edge pixels (63 dark side, 64 bright side) must show a clean contrast boost
    // without clipping to 0 or 255.
    let zero_left = pixel_r(&f_zero, 63, 64);
    let zero_right = pixel_r(&f_zero, 64, 64);
    let sharp_left = pixel_r(&f_sharp, 63, 64);
    let sharp_right = pixel_r(&f_sharp, 64, 64);
    let base_step = zero_right - zero_left;
    let sharp_step = sharp_right - sharp_left;
    assert!(
        sharp_left < zero_left && sharp_right > zero_right && sharp_step > base_step + 10.0,
        "CAS-lite must boost edge contrast cleanly: zero=({zero_left}, {zero_right}), sharp=({sharp_left}, {sharp_right})"
    );
    assert!(
        sharp_left > 20.0 && sharp_right < 250.0,
        "CAS-lite edge must not clip/ring: sharp=({sharp_left}, {sharp_right})"
    );
    assert!(renderer.fault.lock().unwrap().is_none());
}

#[test]
fn wave33_post_ign_debanding_dithers_smooth_gradient_within_2_lsb_and_stays_bit_exact_when_off_on_gpu()
 {
    use sha2::{Digest, Sha256};

    let mut renderer = pollster::block_on(SceneRenderer::create_native_offscreen([128, 128]))
        .expect("native offscreen renderer");
    renderer.set_grid(false);
    renderer.set_gizmos(false);
    renderer
        .set_camera(
            &serde_json::json!({
                "projection": "perspective",
                "target": [0.0, 2.0, -20.0],
                "yaw": 0.0,
                "pitch": 0.1,
                "distance": 20.0,
                "ortho_height": 10.0,
                "fov_y": 0.9,
                "near": 0.1,
                "far": 100.0
            })
            .to_string(),
        )
        .unwrap();

    let sha = |frame: &CapturedFrame| -> String { format!("{:x}", Sha256::digest(&frame.rgba)) };
    let make_pipe = |dither: Option<bool>| -> RenderEntity {
        let mut post = serde_json::json!({
            "exposure": 1.0,
            "tone_mapping": "agx"
        });
        if let Some(enabled) = dither {
            post["dither"] = serde_json::json!(enabled);
        }
        serde_json::from_value(serde_json::json!({
            "id": "e8330000-0000-4000-8000-000000000001",
            "label": "IgnDitherPipeline",
            "kind": "none",
            "translation": [0.0, 0.0, 0.0],
            "rotation": [0.0, 0.0, 0.0, 1.0],
            "scale": [1.0, 1.0, 1.0],
            "color": [1.0, 1.0, 1.0],
            "role": "object",
            "active": true,
            "render_pipeline": {
                "hdr": "auto",
                "environment": {
                    "light_direction": [0.0, 0.4, -0.9],
                    "light_color": [1.0, 1.0, 1.0],
                    "ambient": [0.02, 0.02, 0.02],
                    "fog_density": 0.0,
                    "shadows": false,
                    "sky": {
                        "enabled": true,
                        "zenith_color": [0.02, 0.04, 0.09],
                        "horizon_color": [0.07, 0.12, 0.22],
                        "ground_color": [0.01, 0.02, 0.03],
                        "sun_disc_size": 1.0,
                        "sun_disc_intensity": 0.0
                    }
                },
                "post": post
            }
        }))
        .unwrap()
    };

    let render = |renderer: &mut SceneRenderer, dither: Option<bool>| -> CapturedFrame {
        let entities = [make_pipe(dither)];
        pollster::block_on(renderer.prepare_scene_render_pipeline(&entities).unwrap()).unwrap();
        renderer.draw_entities(&entities, &[]).unwrap();
        renderer.capture_rgba().unwrap()
    };

    let f_omitted = render(&mut renderer, None);
    let f_false = render(&mut renderer, Some(false));
    assert_eq!(
        sha(&f_omitted),
        sha(&f_false),
        "post.dither=false must be 100% bit-exact with omitted dither"
    );

    let f_true = render(&mut renderer, Some(true));
    assert_ne!(
        sha(&f_false),
        sha(&f_true),
        "post.dither=true must spatially dither the smooth gradient"
    );

    let pixel_count = (f_false.width as usize) * (f_false.height as usize);
    let mut max_abs_diff = 0i32;
    let mut changed_pixels = 0usize;
    let mut sum_false = [0.0f64; 3];
    let mut sum_true = [0.0f64; 3];
    for p in 0..pixel_count {
        let idx = p * 4;
        let mut pixel_changed = false;
        for c in 0..3 {
            let a = i32::from(f_false.rgba[idx + c]);
            let b = i32::from(f_true.rgba[idx + c]);
            let diff = (b - a).abs();
            if diff > 0 {
                pixel_changed = true;
            }
            if diff > max_abs_diff {
                max_abs_diff = diff;
            }
            sum_false[c] += f64::from(a);
            sum_true[c] += f64::from(b);
        }
        if pixel_changed {
            changed_pixels += 1;
        }
    }

    assert!(
        (1..=2).contains(&max_abs_diff),
        "IGN triangular-PDF debanding must stay bounded within +-2 LSB, got max_abs_diff={max_abs_diff}"
    );
    assert!(
        changed_pixels > 1000,
        "IGN debanding must modulate pixels across the smooth gradient, got changed_pixels={changed_pixels}"
    );
    for c in 0..3 {
        let mean_false = sum_false[c] / pixel_count as f64;
        let mean_true = sum_true[c] / pixel_count as f64;
        assert!(
            (mean_true - mean_false).abs() < 0.5,
            "zero-mean IGN debanding must preserve channel {c} mean within 0.5 LSB: false={mean_false:.3}, true={mean_true:.3}"
        );
    }
    assert!(renderer.fault.lock().unwrap().is_none());
}

#[test]
fn wave34_bloom_soft_knee_glows_sub_threshold_highlight_and_stays_bit_exact_at_zero_on_gpu() {
    use sha2::{Digest, Sha256};

    let mut renderer = pollster::block_on(SceneRenderer::create_native_offscreen([128, 128]))
        .expect("native offscreen renderer");
    renderer.set_grid(false);
    renderer.set_gizmos(false);
    renderer
        .set_camera(
            &serde_json::json!({
                "projection": "orthographic",
                "target": [0.0, 0.0, 0.0],
                "yaw": 0.0,
                "pitch": 0.0,
                "distance": 10.0,
                "ortho_height": 6.0,
                "fov_y": 0.9,
                "near": 0.1,
                "far": 50.0
            })
            .to_string(),
        )
        .unwrap();

    let sha = |frame: &CapturedFrame| -> String { format!("{:x}", Sha256::digest(&frame.rgba)) };
    let sample_avg_r = |frame: &CapturedFrame, cx: usize, cy: usize, half: usize| -> f32 {
        let mut sum = 0.0f32;
        let mut count = 0.0f32;
        for y in cy.saturating_sub(half)..=(cy + half).min(frame.height as usize - 1) {
            for x in cx.saturating_sub(half)..=(cx + half).min(frame.width as usize - 1) {
                sum += f32::from(frame.rgba[(y * frame.width as usize + x) * 4]);
                count += 1.0;
            }
        }
        sum / count
    };

    // Centered 2x2 box in a 6x6 orthographic view occupies pixels [43..85, 43..85].
    // With color=0.95, roughness=1.0, light_color=2.95, linear radiance is ~0.92 (strictly below
    // bloom threshold 1.0, yet well inside the soft-knee ramp [0.5, 1.5] when knee=0.5).
    let highlight_box: RenderEntity = serde_json::from_value(serde_json::json!({
        "id": "e8340000-0000-4000-8000-000000000002",
        "label": "SubThresholdHighlight",
        "kind": "box",
        "translation": [0.0, 0.0, 0.0],
        "rotation": [0.0, 0.0, 0.0, 1.0],
        "scale": [2.0, 2.0, 1.0],
        "color": [0.95, 0.95, 0.95],
        "roughness": 1.0,
        "metallic": 0.0,
        "role": "object",
        "active": true
    }))
    .unwrap();

    let make_pipe = |knee: Option<f64>| -> RenderEntity {
        let mut bloom = serde_json::json!({
            "enabled": true,
            "threshold": 1.0,
            "strength": 2.0,
            "radius": 3.0
        });
        if let Some(val) = knee {
            bloom["knee"] = serde_json::json!(val);
        }
        serde_json::from_value(serde_json::json!({
            "id": "e8340000-0000-4000-8000-000000000001",
            "label": "SoftKneeBloomPipeline",
            "kind": "none",
            "translation": [0.0, 0.0, 0.0],
            "rotation": [0.0, 0.0, 0.0, 1.0],
            "scale": [1.0, 1.0, 1.0],
            "color": [1.0, 1.0, 1.0],
            "role": "object",
            "active": true,
            "render_pipeline": {
                "hdr": "auto",
                "environment": {
                    "light_direction": [0.0, 0.0, 1.0],
                    "light_color": [2.95, 2.95, 2.95],
                    "ambient": [0.0, 0.0, 0.0],
                    "clear_color": [0.0, 0.0, 0.0],
                    "fog_density": 0.0,
                    "shadows": false
                },
                "post": {
                    "exposure": 1.0,
                    "tone_mapping": "aces",
                    "bloom": bloom
                }
            }
        }))
        .unwrap()
    };

    let render = |renderer: &mut SceneRenderer, knee: Option<f64>| -> CapturedFrame {
        let entities = [make_pipe(knee), highlight_box.clone()];
        pollster::block_on(renderer.prepare_scene_render_pipeline(&entities).unwrap()).unwrap();
        renderer.draw_entities(&entities, &[]).unwrap();
        renderer.capture_rgba().unwrap()
    };

    let f_omitted = render(&mut renderer, None);
    let f_zero = render(&mut renderer, Some(0.0));
    assert_eq!(
        sha(&f_omitted),
        sha(&f_zero),
        "post.bloom.knee=0.0 must be 100% bit-exact with omitted knee"
    );

    // Background pixel right outside the box edge (x=88, y=64) must receive ZERO bloom bleed at knee=0.0.
    let halo_zero = sample_avg_r(&f_zero, 88, 64, 1);
    assert_eq!(
        halo_zero, 0.0,
        "hard threshold knee=0.0 must not bloom sub-threshold highlight into background, got {halo_zero}"
    );

    let f_soft = render(&mut renderer, Some(0.5));
    assert_ne!(
        sha(&f_zero),
        sha(&f_soft),
        "post.bloom.knee=0.5 must produce smooth bloom glow for sub-threshold highlights"
    );
    let halo_soft = sample_avg_r(&f_soft, 88, 64, 1);
    let center_zero = sample_avg_r(&f_zero, 64, 64, 2);
    let center_soft = sample_avg_r(&f_soft, 64, 64, 2);
    assert!(
        halo_soft > 15.0 && center_soft > center_zero,
        "soft-knee bloom must add measurable halo & highlight lift: halo_soft={halo_soft}, center_zero={center_zero}, center_soft={center_soft}"
    );
    assert!(renderer.fault.lock().unwrap().is_none());
}

#[test]
fn wave35_pbr_clearcoat_adds_sharp_specular_highlight_and_stays_bit_exact_at_zero_on_gpu() {
    use sha2::{Digest, Sha256};

    let mut renderer = pollster::block_on(SceneRenderer::create_native_offscreen([128, 128]))
        .expect("native offscreen renderer");
    renderer.set_grid(false);
    renderer.set_gizmos(false);
    renderer
        .set_camera(
            &serde_json::json!({
                "projection": "perspective",
                "target": [0.0, 0.0, 0.0],
                "yaw": 0.0,
                "pitch": 0.0,
                "distance": 3.5,
                "ortho_height": 4.0,
                "fov_y": 0.9,
                "near": 0.1,
                "far": 50.0
            })
            .to_string(),
        )
        .unwrap();

    let sha = |frame: &CapturedFrame| -> String { format!("{:x}", Sha256::digest(&frame.rgba)) };
    let peak_luma = |frame: &CapturedFrame| -> f32 {
        let mut best = 0.0f32;
        for chunk in frame.rgba.as_chunks::<4>().0 {
            let y = 0.299 * f32::from(chunk[0])
                + 0.587 * f32::from(chunk[1])
                + 0.114 * f32::from(chunk[2]);
            if y > best {
                best = y;
            }
        }
        best
    };

    let pipeline: RenderEntity = serde_json::from_value(serde_json::json!({
        "id": "e8350000-0000-4000-8000-000000000001",
        "label": "ClearcoatPipeline",
        "kind": "none",
        "translation": [0.0, 0.0, 0.0],
        "rotation": [0.0, 0.0, 0.0, 1.0],
        "scale": [1.0, 1.0, 1.0],
        "color": [1.0, 1.0, 1.0],
        "role": "object",
        "active": true,
        "render_pipeline": {
            "hdr": "auto",
            "environment": {
                "light_direction": [0.25, 0.35, 0.90],
                "light_color": [6.0, 6.0, 6.0],
                "ambient": [0.04, 0.04, 0.04],
                "clear_color": [0.0, 0.0, 0.0],
                "fog_density": 0.0,
                "shadows": false,
                "ibl_specular": 0.5
            }
        }
    }))
    .unwrap();

    let make_sphere = |features: Option<serde_json::Value>| -> RenderEntity {
        let mut doc = serde_json::json!({
            "id": "e8350000-0000-4000-8000-000000000002",
            "label": "ClearcoatSphere",
            "kind": "sphere",
            "translation": [0.0, 0.0, 0.0],
            "rotation": [0.0, 0.0, 0.0, 1.0],
            "scale": [2.2, 2.2, 2.2],
            "color": [0.10, 0.10, 0.12],
            "roughness": 0.85,
            "metallic": 0.0,
            "role": "object",
            "active": true
        });
        if let Some(f) = features {
            doc["material_features"] = f;
        }
        serde_json::from_value(doc).unwrap()
    };

    let render =
        |renderer: &mut SceneRenderer, features: Option<serde_json::Value>| -> CapturedFrame {
            let entities = [pipeline.clone(), make_sphere(features)];
            pollster::block_on(renderer.prepare_scene_render_pipeline(&entities).unwrap()).unwrap();
            renderer.draw_entities(&entities, &[]).unwrap();
            renderer.capture_rgba().unwrap()
        };

    let f_omitted = render(&mut renderer, None);
    let f_zero = render(
        &mut renderer,
        Some(serde_json::json!({ "clearcoat": 0.0, "clearcoat_roughness": 0.0 })),
    );
    assert_eq!(
        sha(&f_omitted),
        sha(&f_zero),
        "clearcoat=0.0 must be 100% bit-exact with omitted clearcoat"
    );

    let f_coated = render(
        &mut renderer,
        Some(serde_json::json!({ "clearcoat": 1.0, "clearcoat_roughness": 0.05 })),
    );
    assert_ne!(
        sha(&f_zero),
        sha(&f_coated),
        "clearcoat=1.0 must produce a distinct specular coat over a rough base"
    );

    let base_peak = peak_luma(&f_zero);
    let coat_peak = peak_luma(&f_coated);
    assert!(
        coat_peak > base_peak + 50.0,
        "glossy clearcoat over roughness=0.85 dark sphere must sharply boost peak specular luma: base={base_peak:.2}, coat={coat_peak:.2}"
    );
    assert!(renderer.fault.lock().unwrap().is_none());
}

#[test]
fn wave36_pbr_sheen_and_2d_sprite_frustum_culling_on_gpu() {
    use sha2::{Digest, Sha256};

    let mut renderer = pollster::block_on(SceneRenderer::create_native_offscreen([128, 128]))
        .expect("native offscreen renderer");
    renderer.set_grid(false);
    renderer.set_gizmos(false);

    let sha = |frame: &CapturedFrame| -> String { format!("{:x}", Sha256::digest(&frame.rgba)) };
    let luma_at = |frame: &CapturedFrame, x: usize, y: usize| -> f32 {
        let idx = (y * frame.width as usize + x) * 4;
        0.299 * f32::from(frame.rgba[idx])
            + 0.587 * f32::from(frame.rgba[idx + 1])
            + 0.114 * f32::from(frame.rgba[idx + 2])
    };

    // Part A: PBR Fabric Sheen on a dark rough sphere.
    renderer
        .set_camera(
            &serde_json::json!({
                "projection": "perspective",
                "target": [0.0, 0.0, 0.0],
                "yaw": 0.0,
                "pitch": 0.0,
                "distance": 3.5,
                "ortho_height": 4.0,
                "fov_y": 0.9,
                "near": 0.1,
                "far": 50.0
            })
            .to_string(),
        )
        .unwrap();

    let sheen_pipe: RenderEntity = serde_json::from_value(serde_json::json!({
        "id": "e8360000-0000-4000-8000-000000000001",
        "label": "SheenPipeline",
        "kind": "none",
        "translation": [0.0, 0.0, 0.0],
        "rotation": [0.0, 0.0, 0.0, 1.0],
        "scale": [1.0, 1.0, 1.0],
        "color": [1.0, 1.0, 1.0],
        "role": "object",
        "active": true,
        "render_pipeline": {
            "hdr": "auto",
            "environment": {
                "light_direction": [0.0, 0.2, 0.98],
                "light_color": [4.0, 4.0, 4.0],
                "ambient": [0.2, 0.2, 0.2],
                "clear_color": [0.0, 0.0, 0.0],
                "fog_density": 0.0,
                "shadows": false
            }
        }
    }))
    .unwrap();

    let make_sphere = |features: Option<serde_json::Value>| -> RenderEntity {
        let mut doc = serde_json::json!({
            "id": "e8360000-0000-4000-8000-000000000002",
            "label": "VelvetSphere",
            "kind": "sphere",
            "translation": [0.0, 0.0, 0.0],
            "rotation": [0.0, 0.0, 0.0, 1.0],
            "scale": [2.2, 2.2, 2.2],
            "color": [0.06, 0.06, 0.08],
            "roughness": 0.85,
            "metallic": 0.0,
            "role": "object",
            "active": true
        });
        if let Some(f) = features {
            doc["material_features"] = f;
        }
        serde_json::from_value(doc).unwrap()
    };

    let render = |renderer: &mut SceneRenderer, entities: &[RenderEntity]| -> CapturedFrame {
        pollster::block_on(renderer.prepare_scene_render_pipeline(entities).unwrap()).unwrap();
        renderer.draw_entities(entities, &[]).unwrap();
        renderer.capture_rgba().unwrap()
    };

    let f_omitted = render(&mut renderer, &[sheen_pipe.clone(), make_sphere(None)]);
    let f_zero = render(
        &mut renderer,
        &[
            sheen_pipe.clone(),
            make_sphere(Some(
                serde_json::json!({ "sheen": 0.0, "sheen_roughness": 0.0 }),
            )),
        ],
    );
    assert_eq!(
        sha(&f_omitted),
        sha(&f_zero),
        "sheen=0.0 must be 100% bit-exact with omitted sheen"
    );

    let f_velvet = render(
        &mut renderer,
        &[
            sheen_pipe,
            make_sphere(Some(
                serde_json::json!({ "sheen": 1.0, "sheen_roughness": 0.35 }),
            )),
        ],
    );
    assert_ne!(
        sha(&f_zero),
        sha(&f_velvet),
        "sheen=1.0 must visibly lift grazing velvet silhouette"
    );

    // Measure average luminance along the sphere's grazing silhouette band (non-background pixels
    // near the outer rim along the horizontal midline y=64).
    let mut rim_zero = 0.0f32;
    let mut rim_velvet = 0.0f32;
    let mut rim_count = 0.0f32;
    for x in 0..128usize {
        let base_y = luma_at(&f_zero, x, 64);
        if base_y > 1.0 && (x as i32 - 64).abs() >= 28 {
            rim_zero += base_y;
            rim_velvet += luma_at(&f_velvet, x, 64);
            rim_count += 1.0;
        }
    }
    assert!(
        rim_count >= 6.0,
        "expected grazing rim pixels on sphere silhouette, found {rim_count}"
    );
    let avg_rim_zero = rim_zero / rim_count;
    let avg_rim_velvet = rim_velvet / rim_count;
    assert!(
        avg_rim_velvet > avg_rim_zero + 15.0,
        "Charlie sheen must measurably lift grazing silhouette rim luminance: zero={avg_rim_zero:.2}, velvet={avg_rim_velvet:.2}"
    );

    // Part B: 2D Sprite Viewport Frustum Culling.
    renderer
        .set_camera(
            &serde_json::json!({
                "projection": "orthographic",
                "target": [0.0, 0.0, 0.0],
                "yaw": 0.0,
                "pitch": 0.0,
                "distance": 10.0,
                "ortho_height": 4.0,
                "fov_y": 0.9,
                "near": 0.1,
                "far": 50.0
            })
            .to_string(),
        )
        .unwrap();

    let png = CapturedFrame {
        width: 2,
        height: 2,
        rgba: vec![255; 2 * 2 * 4],
    }
    .png_bytes()
    .expect("white sprite png");
    let sprite_tex = format!("{:x}", Sha256::digest(&png));
    renderer.import_texture(&sprite_tex, &png).unwrap();

    let make_sprite = |id: &str, pos: [f64; 3], tint: [f32; 4]| -> RenderEntity {
        serde_json::from_value(serde_json::json!({
            "id": id,
            "label": id,
            "kind": "none",
            "translation": pos,
            "rotation": [0.0, 0.0, 0.0, 1.0],
            "scale": [1.0, 1.0, 1.0],
            "color": [1.0, 1.0, 1.0],
            "role": "object",
            "active": true,
            "sprite": {
                "texture": sprite_tex,
                "size": [1.0, 1.0],
                "tint": tint,
                "layer": 0
            }
        }))
        .unwrap()
    };

    let visible_only = vec![
        make_sprite(
            "e8360000-0000-4000-8000-000000000010",
            [-0.5, 0.0, 0.0],
            [1.0, 0.2, 0.2, 1.0],
        ),
        make_sprite(
            "e8360000-0000-4000-8000-000000000011",
            [0.5, 0.0, 0.0],
            [0.2, 0.8, 1.0, 1.0],
        ),
    ];
    let mut with_offscreen = visible_only.clone();
    with_offscreen.extend([
        make_sprite(
            "e8360000-0000-4000-8000-000000000012",
            [-25.0, 0.0, 0.0],
            [1.0, 1.0, 0.0, 1.0],
        ),
        make_sprite(
            "e8360000-0000-4000-8000-000000000013",
            [25.0, 0.0, 0.0],
            [1.0, 1.0, 0.0, 1.0],
        ),
        make_sprite(
            "e8360000-0000-4000-8000-000000000014",
            [0.0, -25.0, 0.0],
            [1.0, 1.0, 0.0, 1.0],
        ),
        make_sprite(
            "e8360000-0000-4000-8000-000000000015",
            [0.0, 25.0, 0.0],
            [1.0, 1.0, 0.0, 1.0],
        ),
    ]);

    let f_vis = render(&mut renderer, &visible_only);
    assert_eq!(renderer.sprite_culled_quads(), 0);
    assert_eq!(renderer.frame_stats().sprite_quads, 2);

    let f_mixed = render(&mut renderer, &with_offscreen);
    assert_eq!(
        sha(&f_vis),
        sha(&f_mixed),
        "off-screen culled 2D sprites must leave visible sprite rendering 100% bit-exact"
    );
    assert!(
        renderer.sprite_culled_quads() >= 4,
        "expected >=4 off-screen 2D sprites culled, got {}",
        renderer.sprite_culled_quads()
    );
    assert_eq!(renderer.frame_stats().sprite_quads, 2);
    assert_eq!(
        renderer.frame_stats().culled_sprites,
        renderer.sprite_culled_quads() as usize
    );
    let caps: serde_json::Value =
        serde_json::from_str(&renderer.capabilities_json()).expect("capabilities json");
    assert_eq!(
        caps["culling"]["sprite_culled_quads"].as_u64(),
        Some(u64::from(renderer.sprite_culled_quads()))
    );
    assert!(renderer.fault.lock().unwrap().is_none());
}

#[test]
fn wave37_pbr_fresnel_rim_lights_silhouette_and_stays_bit_exact_at_zero_on_gpu() {
    use sha2::{Digest, Sha256};

    let mut renderer = pollster::block_on(SceneRenderer::create_native_offscreen([128, 128]))
        .expect("native offscreen renderer");
    renderer.set_grid(false);
    renderer.set_gizmos(false);
    renderer
        .set_camera(
            &serde_json::json!({
                "projection": "perspective",
                "target": [0.0, 0.0, 0.0],
                "yaw": 0.0,
                "pitch": 0.0,
                "distance": 3.5,
                "ortho_height": 4.0,
                "fov_y": 0.9,
                "near": 0.1,
                "far": 50.0
            })
            .to_string(),
        )
        .unwrap();

    let sha = |frame: &CapturedFrame| -> String { format!("{:x}", Sha256::digest(&frame.rgba)) };
    let luma_at = |frame: &CapturedFrame, x: usize, y: usize| -> f32 {
        let idx = (y * frame.width as usize + x) * 4;
        0.299 * f32::from(frame.rgba[idx])
            + 0.587 * f32::from(frame.rgba[idx + 1])
            + 0.114 * f32::from(frame.rgba[idx + 2])
    };

    let pipe: RenderEntity = serde_json::from_value(serde_json::json!({
        "id": "e8370000-0000-4000-8000-000000000001",
        "label": "RimPipeline",
        "kind": "none",
        "translation": [0.0, 0.0, 0.0],
        "rotation": [0.0, 0.0, 0.0, 1.0],
        "scale": [1.0, 1.0, 1.0],
        "color": [1.0, 1.0, 1.0],
        "role": "object",
        "active": true,
        "render_pipeline": {
            "hdr": "auto",
            "environment": {
                "light_direction": [0.0, 0.25, 0.96],
                "light_color": [4.0, 4.0, 4.0],
                "ambient": [0.08, 0.08, 0.08],
                "clear_color": [0.0, 0.0, 0.0],
                "fog_density": 0.0,
                "shadows": false
            }
        }
    }))
    .unwrap();

    let make_sphere = |features: Option<serde_json::Value>| -> RenderEntity {
        let mut doc = serde_json::json!({
            "id": "e8370000-0000-4000-8000-000000000002",
            "label": "RimSphere",
            "kind": "sphere",
            "translation": [0.0, 0.0, 0.0],
            "rotation": [0.0, 0.0, 0.0, 1.0],
            "scale": [2.2, 2.2, 2.2],
            "color": [0.08, 0.08, 0.10],
            "roughness": 0.85,
            "metallic": 0.0,
            "role": "object",
            "active": true
        });
        if let Some(f) = features {
            doc["material_features"] = f;
        }
        serde_json::from_value(doc).unwrap()
    };

    let render =
        |renderer: &mut SceneRenderer, features: Option<serde_json::Value>| -> CapturedFrame {
            let entities = [pipe.clone(), make_sphere(features)];
            pollster::block_on(renderer.prepare_scene_render_pipeline(&entities).unwrap()).unwrap();
            renderer.draw_entities(&entities, &[]).unwrap();
            renderer.capture_rgba().unwrap()
        };

    let f_omitted = render(&mut renderer, None);
    let f_zero = render(&mut renderer, Some(serde_json::json!({ "rim": 0.0 })));
    assert_eq!(
        sha(&f_omitted),
        sha(&f_zero),
        "rim=0.0 must be 100% bit-exact with omitted rim"
    );

    let f_rimmed = render(&mut renderer, Some(serde_json::json!({ "rim": 2.0 })));
    assert_ne!(
        sha(&f_zero),
        sha(&f_rimmed),
        "rim=2.0 must illuminate grazing sphere silhouette"
    );

    let center_zero = luma_at(&f_zero, 64, 64);
    let center_rimmed = luma_at(&f_rimmed, 64, 64);
    assert!(
        (center_rimmed - center_zero).abs() < 3.0,
        "Fresnel rim must stay minimal at the front-facing sphere center: zero={center_zero:.2}, rimmed={center_rimmed:.2}"
    );

    let mut rim_zero = 0.0f32;
    let mut rim_lit = 0.0f32;
    let mut rim_count = 0.0f32;
    for x in 0..128usize {
        let base_y = luma_at(&f_zero, x, 64);
        if base_y > 1.0 && (x as i32 - 64).abs() >= 28 {
            rim_zero += base_y;
            rim_lit += luma_at(&f_rimmed, x, 64);
            rim_count += 1.0;
        }
    }
    assert!(
        rim_count >= 6.0,
        "expected grazing rim pixels on sphere silhouette, found {rim_count}"
    );
    let avg_rim_zero = rim_zero / rim_count;
    let avg_rim_lit = rim_lit / rim_count;
    assert!(
        avg_rim_lit > avg_rim_zero + 30.0,
        "Fresnel rim must strongly lift grazing silhouette luma: zero={avg_rim_zero:.2}, rimmed={avg_rim_lit:.2}"
    );
    assert!(renderer.fault.lock().unwrap().is_none());
}

#[test]
fn wave38_decal_and_trail_frustum_culling_preserves_visible_pixels_and_reports_stats_on_gpu() {
    use sha2::{Digest, Sha256};

    let mut renderer = pollster::block_on(SceneRenderer::create_native_offscreen([128, 128]))
        .expect("native offscreen renderer");
    renderer.set_grid(false);
    renderer.set_gizmos(false);
    renderer
        .set_camera(
            &serde_json::json!({
                "projection": "orthographic",
                "target": [0.0, 0.0, 0.0],
                "yaw": 0.0,
                "pitch": 0.0,
                "distance": 10.0,
                "ortho_height": 4.0,
                "fov_y": 0.9,
                "near": 0.1,
                "far": 50.0
            })
            .to_string(),
        )
        .unwrap();

    let sha = |frame: &CapturedFrame| -> String { format!("{:x}", Sha256::digest(&frame.rgba)) };
    let png = CapturedFrame {
        width: 2,
        height: 2,
        rgba: vec![255; 2 * 2 * 4],
    }
    .png_bytes()
    .expect("solid white png");
    let white_tex = format!("{:x}", Sha256::digest(&png));
    renderer.import_texture(&white_tex, &png).unwrap();

    let receiver_id = "e8380000-0000-4000-8000-000000000010";
    let receiver: RenderEntity = serde_json::from_value(serde_json::json!({
        "id": receiver_id,
        "label": "WideWall",
        "kind": "box",
        "translation": [0.0, 0.0, -1.0],
        "rotation": [0.0, 0.0, 0.0, 1.0],
        "scale": [80.0, 10.0, 1.0],
        "color": [0.18, 0.18, 0.22],
        "roughness": 0.9,
        "metallic": 0.0,
        "role": "object",
        "active": true
    }))
    .unwrap();

    let make_decal = |id: &str, x: f64, color: [f32; 4]| -> RenderEntity {
        let mut e: RenderEntity = serde_json::from_value(serde_json::json!({
            "id": id,
            "label": id,
            "kind": "none",
            "translation": [x, -0.4, -0.5],
            "rotation": [0.0, 0.0, 0.0, 1.0],
            "scale": [1.0, 1.0, 1.0],
            "color": [1.0, 1.0, 1.0],
            "role": "object",
            "active": true
        }))
        .unwrap();
        e.decal = Some(Box::new(engine_model::DecalDefinition {
            receiver: receiver_id.into(),
            texture: white_tex.clone(),
            size: [1.2, 1.2, 1.0],
            offset: 0.005,
            color,
            normal_cos: 0.5,
        }));
        e
    };

    let make_trail = |emitter: &str, x0: f32, x1: f32| -> engine_features::TrailRenderStrip {
        engine_features::TrailRenderStrip {
            emitter: emitter.into(),
            particle_serial: None,
            strip_serial: 1,
            dimension: engine_features::TrailDimension::Billboard,
            blend: engine_features::ParticleBlend::Alpha,
            layer: 0,
            texture: Some(white_tex.clone()),
            soft_distance: 0.0,
            points: vec![
                engine_features::TrailRenderPoint {
                    serial: 1,
                    position: [x0, 0.7, 0.2],
                    width: 0.4,
                    color: [0.2, 0.9, 1.0, 1.0],
                    u: 0.0,
                },
                engine_features::TrailRenderPoint {
                    serial: 2,
                    position: [x1, 0.7, 0.2],
                    width: 0.4,
                    color: [0.2, 0.9, 1.0, 1.0],
                    u: 1.0,
                },
            ],
        }
    };

    let visible_entities = vec![
        receiver.clone(),
        make_decal(
            "e8380000-0000-4000-8000-000000000011",
            0.0,
            [1.0, 0.25, 0.25, 1.0],
        ),
    ];
    let mut mixed_entities = visible_entities.clone();
    mixed_entities.push(make_decal(
        "e8380000-0000-4000-8000-000000000012",
        -25.0,
        [1.0, 1.0, 0.0, 1.0],
    ));
    mixed_entities.push(make_decal(
        "e8380000-0000-4000-8000-000000000013",
        25.0,
        [1.0, 1.0, 0.0, 1.0],
    ));

    let visible_trails = vec![make_trail(
        "e8380000-0000-4000-8000-000000000021",
        -1.0,
        1.0,
    )];
    let mut mixed_trails = visible_trails.clone();
    mixed_trails.push(make_trail(
        "e8380000-0000-4000-8000-000000000022",
        -30.0,
        -25.0,
    ));
    mixed_trails.push(make_trail(
        "e8380000-0000-4000-8000-000000000023",
        25.0,
        30.0,
    ));

    renderer
        .draw_entities_with_trails(&visible_entities, &[], &visible_trails)
        .unwrap();
    let f_vis = renderer.capture_rgba().unwrap();
    assert_eq!(renderer.culled_decals(), 0);
    assert_eq!(renderer.culled_trails(), 0);

    renderer
        .draw_entities_with_trails(&mixed_entities, &[], &mixed_trails)
        .unwrap();
    let f_mixed = renderer.capture_rgba().unwrap();
    assert_eq!(
        sha(&f_vis),
        sha(&f_mixed),
        "off-screen culled decals and trails must leave visible rendering 100% bit-exact"
    );
    assert_eq!(renderer.culled_decals(), 2);
    assert_eq!(renderer.culled_trails(), 2);

    let caps: serde_json::Value =
        serde_json::from_str(&renderer.capabilities_json()).expect("capabilities json");
    assert_eq!(caps["culling"]["decal_culled_draws"].as_u64(), Some(2));
    assert_eq!(caps["culling"]["trail_culled_strips"].as_u64(), Some(2));
    assert_eq!(caps["trails"]["culled_strips"].as_u64(), Some(2));
    assert!(renderer.fault.lock().unwrap().is_none());
}

#[test]
fn wave39_procedural_sky_clouds_preserve_zero_coverage_and_render_upper_hemisphere_on_gpu() {
    use sha2::{Digest, Sha256};

    let mut renderer = pollster::block_on(SceneRenderer::create_native_offscreen([128, 128]))
        .expect("native offscreen renderer");
    renderer.set_grid(false);
    renderer.set_gizmos(false);
    // Horizontal perspective camera (pitch = 0.0, fov_y = 1.2):
    // top rows (y = 0..40) sample upper sky (up > 0.25),
    // bottom rows (y = 88..128) sample lower ground hemisphere (up < -0.25).
    renderer
        .set_camera(
            &serde_json::json!({
                "projection": "perspective",
                "target": [0.0, 2.0, -20.0],
                "yaw": 0.0,
                "pitch": 0.0,
                "distance": 20.0,
                "ortho_height": 10.0,
                "fov_y": 1.2,
                "near": 0.1,
                "far": 100.0
            })
            .to_string(),
        )
        .unwrap();

    let sha = |bytes: &[u8]| -> String { format!("{:x}", Sha256::digest(bytes)) };
    let make_pipe = |clouds: Option<(f32, f32, f32)>| -> RenderEntity {
        let mut sky = serde_json::json!({
            "enabled": true,
            "zenith_color": [0.08, 0.20, 0.52],
            "horizon_color": [0.42, 0.62, 0.86],
            "ground_color": [0.14, 0.12, 0.10],
            "sun_disc_size": 1.5,
            "sun_disc_intensity": 0.0
        });
        if let Some((coverage, density, speed)) = clouds {
            sky["cloud_coverage"] = serde_json::json!(coverage);
            sky["cloud_density"] = serde_json::json!(density);
            sky["cloud_speed"] = serde_json::json!(speed);
        }
        serde_json::from_value(serde_json::json!({
            "id": "e8390000-0000-4000-8000-000000000001",
            "label": "SkyCloudsPipeline",
            "kind": "none",
            "translation": [0.0, 0.0, 0.0],
            "rotation": [0.0, 0.0, 0.0, 1.0],
            "scale": [1.0, 1.0, 1.0],
            "color": [1.0, 1.0, 1.0],
            "role": "object",
            "active": true,
            "render_pipeline": {
                "hdr": "auto",
                "environment": {
                    "light_direction": [0.25, 0.65, -0.7],
                    "light_color": [2.0, 1.9, 1.7],
                    "ambient": [0.2, 0.2, 0.25],
                    "fog_density": 0.0,
                    "shadows": false,
                    "sky": sky
                },
                "post": {
                    "exposure": 1.0,
                    "tone_mapping": "aces"
                }
            }
        }))
        .unwrap()
    };

    let render = |renderer: &mut SceneRenderer,
                  clouds: Option<(f32, f32, f32)>,
                  time: f32|
     -> CapturedFrame {
        renderer.set_presentation_time(time).unwrap();
        let entities = [make_pipe(clouds)];
        pollster::block_on(renderer.prepare_scene_render_pipeline(&entities).unwrap()).unwrap();
        renderer.draw_entities(&entities, &[]).unwrap();
        renderer.capture_rgba().unwrap()
    };

    let f_omitted = render(&mut renderer, None, 0.0);
    let f_zero = render(&mut renderer, Some((0.0, 1.5, 1.0)), 4.0);
    assert_eq!(
        sha(&f_omitted.rgba),
        sha(&f_zero.rgba),
        "cloud_coverage=0.0 must be 100% bit-exact with omitted clouds regardless of density/speed/time"
    );

    let f_clouds_t0 = render(&mut renderer, Some((0.65, 1.0, 0.0)), 0.0);
    let f_clouds_static_t3 = render(&mut renderer, Some((0.65, 1.0, 0.0)), 3.0);
    assert_eq!(
        sha(&f_clouds_t0.rgba),
        sha(&f_clouds_static_t3.rgba),
        "cloud_speed=0.0 must remain 100% bit-exact as presentation_time advances"
    );

    let f_clouds_drift_t3 = render(&mut renderer, Some((0.65, 1.0, 0.6)), 3.0);
    assert_ne!(
        sha(&f_clouds_t0.rgba),
        sha(&f_clouds_drift_t3.rgba),
        "positive cloud_speed must deterministically drift procedural clouds across presentation_time"
    );

    // Lower ground hemisphere (rows 88..128, up < 0) must remain 100% bit-exact untouched.
    let stride = (f_zero.width as usize) * 4;
    let ground_start = 88 * stride;
    assert_eq!(
        sha(&f_zero.rgba[ground_start..]),
        sha(&f_clouds_t0.rgba[ground_start..]),
        "procedural clouds must leave lower ground hemisphere (up < 0) 100% untouched"
    );
    assert_eq!(
        sha(&f_zero.rgba[ground_start..]),
        sha(&f_clouds_drift_t3.rgba[ground_start..]),
        "drifting clouds must leave lower ground hemisphere (up < 0) 100% untouched"
    );

    // Upper sky band (rows 0..40, up > 0.25) must show bright procedural cloud luminance & spatial variance.
    let sky_stats = |frame: &CapturedFrame| -> (f64, f64, f64) {
        let width = frame.width as usize;
        let mut lumas = Vec::with_capacity(40 * width);
        let mut row_std_sum = 0.0f64;
        for y in 0..40usize {
            let mut row = Vec::with_capacity(width);
            for x in 0..width {
                let idx = (y * width + x) * 4;
                let r = f64::from(frame.rgba[idx]);
                let g = f64::from(frame.rgba[idx + 1]);
                let b = f64::from(frame.rgba[idx + 2]);
                let luma = 0.2126 * r + 0.7152 * g + 0.0722 * b;
                row.push(luma);
                lumas.push(luma);
            }
            let r_mean = row.iter().sum::<f64>() / (width as f64);
            let r_var = row.iter().map(|v| (v - r_mean).powi(2)).sum::<f64>() / (width as f64);
            row_std_sum += r_var.sqrt();
        }
        let mean = lumas.iter().sum::<f64>() / (lumas.len() as f64);
        let var = lumas.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / (lumas.len() as f64);
        (mean, var.sqrt(), row_std_sum / 40.0)
    };
    let (base_mean, base_std, base_row_std) = sky_stats(&f_zero);
    let (cloud_mean, cloud_std, cloud_row_std) = sky_stats(&f_clouds_t0);
    assert!(
        cloud_mean > base_mean + 10.0,
        "cloud_coverage=0.65, cloud_density=1.0 must brighten upper sky (base={base_mean:.2}, clouds={cloud_mean:.2})"
    );
    assert!(
        cloud_std > base_std + 4.0 && cloud_row_std > base_row_std + 10.0,
        "procedural clouds must add spatial cloud variance across upper sky (std: base={base_std:.2}, clouds={cloud_std:.2}; row_std: base={base_row_std:.2}, clouds={cloud_row_std:.2})"
    );
    assert!(renderer.fault.lock().unwrap().is_none());
}

#[test]
fn wave40_procedural_sky_starfield_renders_sparse_stars_occludes_under_clouds_and_stays_bit_exact_when_off_on_gpu()
 {
    use sha2::{Digest, Sha256};

    let mut renderer = pollster::block_on(SceneRenderer::create_native_offscreen([256, 256]))
        .expect("native offscreen renderer");
    renderer.set_grid(false);
    renderer.set_gizmos(false);
    // Horizontal camera (pitch = 0.0, fov_y = 1.2):
    // top rows (y = 0..80) sample upper night sky (up > 0.25),
    // bottom rows (y = 176..256) sample lower ground hemisphere (up < -0.25).
    renderer
        .set_camera(
            &serde_json::json!({
                "projection": "perspective",
                "target": [0.0, 2.0, -20.0],
                "yaw": 0.0,
                "pitch": 0.0,
                "distance": 20.0,
                "ortho_height": 10.0,
                "fov_y": 1.2,
                "near": 0.1,
                "far": 100.0
            })
            .to_string(),
        )
        .unwrap();

    let sha = |bytes: &[u8]| -> String { format!("{:x}", Sha256::digest(bytes)) };
    let make_pipe = |stars: Option<f32>, clouds: Option<(f32, f32)>| -> RenderEntity {
        let mut sky = serde_json::json!({
            "enabled": true,
            "zenith_color": [0.005, 0.01, 0.03],
            "horizon_color": [0.015, 0.025, 0.055],
            "ground_color": [0.01, 0.01, 0.015],
            "sun_disc_size": 1.0,
            "sun_disc_intensity": 0.0
        });
        if let Some(intensity) = stars {
            sky["star_intensity"] = serde_json::json!(intensity);
        }
        if let Some((coverage, density)) = clouds {
            sky["cloud_coverage"] = serde_json::json!(coverage);
            sky["cloud_density"] = serde_json::json!(density);
        }
        serde_json::from_value(serde_json::json!({
            "id": "e8400000-0000-4000-8000-000000000001",
            "label": "SkyStarfieldPipeline",
            "kind": "none",
            "translation": [0.0, 0.0, 0.0],
            "rotation": [0.0, 0.0, 0.0, 1.0],
            "scale": [1.0, 1.0, 1.0],
            "color": [1.0, 1.0, 1.0],
            "role": "object",
            "active": true,
            "render_pipeline": {
                "hdr": "auto",
                "environment": {
                    "light_direction": [0.2, -0.3, -0.9],
                    "light_color": [0.5, 0.55, 0.7],
                    "ambient": [0.05, 0.06, 0.09],
                    "fog_density": 0.0,
                    "shadows": false,
                    "sky": sky
                },
                "post": {
                    "exposure": 1.0,
                    "tone_mapping": "aces"
                }
            }
        }))
        .unwrap()
    };

    let render = |renderer: &mut SceneRenderer,
                  stars: Option<f32>,
                  clouds: Option<(f32, f32)>|
     -> CapturedFrame {
        let entities = [make_pipe(stars, clouds)];
        pollster::block_on(renderer.prepare_scene_render_pipeline(&entities).unwrap()).unwrap();
        renderer.draw_entities(&entities, &[]).unwrap();
        renderer.capture_rgba().unwrap()
    };

    let f_omitted = render(&mut renderer, None, None);
    let f_zero = render(&mut renderer, Some(0.0), None);
    assert_eq!(
        sha(&f_omitted.rgba),
        sha(&f_zero.rgba),
        "star_intensity=0.0 must be 100% bit-exact with omitted star_intensity"
    );

    let f_stars = render(&mut renderer, Some(2.0), None);
    assert_ne!(
        sha(&f_zero.rgba),
        sha(&f_stars.rgba),
        "star_intensity=2.0 must illuminate sparse stars in the upper night sky"
    );

    // Lower ground hemisphere (rows 176..256, up < -0.25) must stay 100% bit-exact untouched.
    let stride = (f_zero.width as usize) * 4;
    let ground_start = 176 * stride;
    assert_eq!(
        sha(&f_zero.rgba[ground_start..]),
        sha(&f_stars.rgba[ground_start..]),
        "procedural starfield must leave lower ground hemisphere (up < 0) 100% untouched"
    );

    // Inspect upper night sky (rows 0..80, up > 0.25): sparse bright star peaks, dark median sky.
    let upper_lumas = |frame: &CapturedFrame| -> Vec<f64> {
        let width = frame.width as usize;
        let mut lumas = Vec::with_capacity(80 * width);
        for y in 0..80usize {
            for x in 0..width {
                let idx = (y * width + x) * 4;
                let luma = 0.2126 * f64::from(frame.rgba[idx])
                    + 0.7152 * f64::from(frame.rgba[idx + 1])
                    + 0.0722 * f64::from(frame.rgba[idx + 2]);
                lumas.push(luma);
            }
        }
        lumas
    };
    let base_lumas = upper_lumas(&f_zero);
    let star_lumas = upper_lumas(&f_stars);
    let base_max = base_lumas.iter().copied().fold(0.0f64, f64::max);
    let star_max = star_lumas.iter().copied().fold(0.0f64, f64::max);
    let bright_star_pixels = base_lumas
        .iter()
        .zip(star_lumas.iter())
        .filter(|(b, s)| *s - *b > 35.0)
        .count();
    let mut sorted_stars = star_lumas.clone();
    sorted_stars.sort_by(|a, b| a.total_cmp(b));
    let median_star_sky = sorted_stars[sorted_stars.len() / 2];

    assert!(
        star_max > base_max + 80.0,
        "star_intensity=2.0 must create bright star peaks (base_max={base_max:.2}, star_max={star_max:.2})"
    );
    assert!(
        (8..800).contains(&bright_star_pixels),
        "starfield must be sparse yet clearly visible (bright_star_pixels={bright_star_pixels})"
    );
    assert!(
        median_star_sky < 45.0,
        "median night sky must stay dark between stars (median={median_star_sky:.2})"
    );

    // Heavy cloud cover (cloud_coverage=0.95, cloud_density=1.5) must strongly occlude stars.
    let f_cloudy_no_stars = render(&mut renderer, Some(0.0), Some((0.95, 1.5)));
    let f_cloudy_with_stars = render(&mut renderer, Some(2.0), Some((0.95, 1.5)));
    let clear_star_delta_sum: f64 = base_lumas
        .iter()
        .zip(star_lumas.iter())
        .map(|(b, s)| (s - b).max(0.0))
        .sum();
    let cloudy_base_lumas = upper_lumas(&f_cloudy_no_stars);
    let cloudy_star_lumas = upper_lumas(&f_cloudy_with_stars);
    let cloudy_star_delta_sum: f64 = cloudy_base_lumas
        .iter()
        .zip(cloudy_star_lumas.iter())
        .map(|(b, s)| (s - b).max(0.0))
        .sum();
    assert!(
        cloudy_star_delta_sum < clear_star_delta_sum * 0.25,
        "heavy cloud cover must occlude stars (clear_delta={clear_star_delta_sum:.2}, cloudy_delta={cloudy_star_delta_sum:.2})"
    );
    assert!(renderer.fault.lock().unwrap().is_none());
}

#[test]
fn wave41_fog_start_distance_and_particle_frustum_culling_preserve_pixels_on_gpu() {
    use sha2::{Digest, Sha256};

    let mut renderer = pollster::block_on(SceneRenderer::create_native_offscreen([128, 128]))
        .expect("native offscreen renderer");
    renderer.set_grid(false);
    renderer.set_gizmos(false);
    // Camera eye at (0, 1.5, 0) looking straight along -Z.
    renderer
        .set_camera(
            &serde_json::json!({
                "projection": "perspective",
                "target": [0.0, 1.5, -20.0],
                "yaw": 0.0,
                "pitch": 0.0,
                "distance": 20.0,
                "ortho_height": 10.0,
                "fov_y": 0.9,
                "near": 0.1,
                "far": 100.0
            })
            .to_string(),
        )
        .unwrap();

    let sha = |bytes: &[u8]| -> String { format!("{:x}", Sha256::digest(bytes)) };

    // Near box on left (~6.2 m from eye), far box on right (~30.3 m from eye).
    let near_box: RenderEntity = serde_json::from_value(serde_json::json!({
        "id": "e8410000-0000-4000-8000-000000000010",
        "label": "NearBox",
        "kind": "box",
        "translation": [-1.4, 1.5, -6.0],
        "rotation": [0.0, 0.0, 0.0, 1.0],
        "scale": [1.8, 1.8, 1.8],
        "color": [0.9, 0.12, 0.12],
        "roughness": 0.8,
        "metallic": 0.0,
        "role": "object",
        "active": true
    }))
    .unwrap();
    let far_box: RenderEntity = serde_json::from_value(serde_json::json!({
        "id": "e8410000-0000-4000-8000-000000000011",
        "label": "FarBox",
        "kind": "box",
        "translation": [6.5, 1.5, -30.0],
        "rotation": [0.0, 0.0, 0.0, 1.0],
        "scale": [8.0, 8.0, 4.0],
        "color": [0.9, 0.12, 0.12],
        "roughness": 0.8,
        "metallic": 0.0,
        "role": "object",
        "active": true
    }))
    .unwrap();

    let make_pipe = |fog_density: f64, start_distance: Option<f32>| -> RenderEntity {
        let mut env = serde_json::json!({
            "light_direction": [0.1, 0.5, 0.85],
            "light_color": [2.2, 2.2, 2.2],
            "ambient": [0.35, 0.35, 0.35],
            "fog_color": [0.1, 0.65, 0.95],
            "clear_color": [0.03, 0.04, 0.06],
            "fog_density": fog_density,
            "shadows": false
        });
        if let Some(start) = start_distance {
            env["fog"] = serde_json::json!({ "start_distance": start });
        }
        serde_json::from_value(serde_json::json!({
            "id": "e8410000-0000-4000-8000-000000000001",
            "label": "FogStartPipeline",
            "kind": "none",
            "translation": [0.0, 0.0, 0.0],
            "rotation": [0.0, 0.0, 0.0, 1.0],
            "scale": [1.0, 1.0, 1.0],
            "color": [1.0, 1.0, 1.0],
            "role": "object",
            "active": true,
            "render_pipeline": {
                "hdr": "auto",
                "environment": env,
                "post": { "exposure": 1.0, "tone_mapping": "aces" }
            }
        }))
        .unwrap()
    };

    let render_fog = |renderer: &mut SceneRenderer,
                      fog_density: f64,
                      start_distance: Option<f32>|
     -> CapturedFrame {
        let entities = [
            make_pipe(fog_density, start_distance),
            near_box.clone(),
            far_box.clone(),
        ];
        pollster::block_on(renderer.prepare_scene_render_pipeline(&entities).unwrap()).unwrap();
        renderer.draw_entities(&entities, &[]).unwrap();
        renderer.capture_rgba().unwrap()
    };

    let f_no_fog = render_fog(&mut renderer, 0.0, None);
    let f_omitted = render_fog(&mut renderer, 0.12, None);
    let f_zero = render_fog(&mut renderer, 0.12, Some(0.0));
    let f_start15 = render_fog(&mut renderer, 0.12, Some(15.0));

    assert_eq!(
        sha(&f_omitted.rgba),
        sha(&f_zero.rgba),
        "fog.start_distance=0.0 must be 100% bit-exact with omitted start_distance"
    );

    let pixel_rgb = |frame: &CapturedFrame, x: usize, y: usize| -> [f64; 3] {
        let idx = (y * (frame.width as usize) + x) * 4;
        [
            f64::from(frame.rgba[idx]),
            f64::from(frame.rgba[idx + 1]),
            f64::from(frame.rgba[idx + 2]),
        ]
    };

    // Sample center of near box (left half, x=34, y=64) and far box (right half, x=92, y=64).
    let near_no_fog = pixel_rgb(&f_no_fog, 34, 64);
    let near_zero = pixel_rgb(&f_zero, 34, 64);
    let near_start15 = pixel_rgb(&f_start15, 34, 64);
    assert!(
        near_no_fog[0] > 140.0 && near_no_fog[0] > near_no_fog[2] + 80.0,
        "sanity check: near pixel must hit the red near box: {near_no_fog:?}"
    );
    assert_eq!(
        near_start15, near_no_fog,
        "near object (< 10 m) must be 100% fog-free when fog.start_distance=15.0"
    );
    assert!(
        near_zero[2] > near_no_fog[2] + 30.0,
        "near object must receive blue fog when start_distance=0.0 (no_fog={near_no_fog:?}, zero={near_zero:?})"
    );

    let far_no_fog = pixel_rgb(&f_no_fog, 92, 64);
    let far_start15 = pixel_rgb(&f_start15, 92, 64);
    assert!(
        far_no_fog[0] > 140.0 && far_no_fog[0] > far_no_fog[2] + 80.0,
        "sanity check: far pixel must hit the red far box: {far_no_fog:?}"
    );
    assert!(
        far_start15[2] > far_no_fog[2] + 60.0,
        "far object (> 25 m) must still be strongly fogged when fog.start_distance=15.0 (no_fog={far_no_fog:?}, start15={far_start15:?})"
    );

    // Part 2: Conservative particle frustum culling keeps visible pixels 100% bit-exact and reports culled_particles.
    let make_particle = |serial: u32, pos: [f32; 3]| -> engine_features::ParticleRenderInstance {
        engine_features::ParticleRenderInstance {
            billboard: None,
            velocity: None,
            mesh: None,
            soft_distance: 0.0,
            emitter: "e8410000-0000-4000-8000-000000000099".into(),
            serial,
            position: pos,
            size: 1.2,
            rotation: 0.0,
            color: [1.0, 0.9, 0.25, 1.0],
            uv_rect: [0.0, 0.0, 1.0, 1.0],
            texture: None,
            dimension: engine_features::ParticleDimension::Billboard,
            blend: engine_features::ParticleBlend::Alpha,
            layer: 0,
        }
    };
    let visible_particles = vec![make_particle(1, [0.0, 1.5, -6.0])];
    let mut mixed_particles = visible_particles.clone();
    mixed_particles.push(make_particle(2, [-60.0, 1.5, -6.0]));
    mixed_particles.push(make_particle(3, [60.0, 1.5, -6.0]));
    mixed_particles.push(make_particle(4, [0.0, 1.5, 30.0]));

    let entities = [make_pipe(0.0, None)];
    pollster::block_on(renderer.prepare_scene_render_pipeline(&entities).unwrap()).unwrap();
    renderer
        .draw_entities(&entities, &visible_particles)
        .unwrap();
    let f_vis_particles = renderer.capture_rgba().unwrap();
    assert_eq!(renderer.culled_particles(), 0);

    renderer.draw_entities(&entities, &mixed_particles).unwrap();
    let f_mixed_particles = renderer.capture_rgba().unwrap();
    assert_eq!(
        sha(&f_vis_particles.rgba),
        sha(&f_mixed_particles.rgba),
        "off-screen culled particles must leave visible particle rendering 100% bit-exact"
    );
    assert_eq!(renderer.culled_particles(), 3);
    let caps: serde_json::Value =
        serde_json::from_str(&renderer.capabilities_json()).expect("capabilities json");
    assert_eq!(
        caps["culling"]["particle_culled_instances"].as_u64(),
        Some(3)
    );
    assert!(renderer.fault.lock().unwrap().is_none());
}

#[test]
fn wave42_full_inside_batch_skip_and_pooled_instance_world_bounds_parity_on_gpu() {
    use sha2::{Digest, Sha256};

    // Part 1: compute_batch_world_bounds matches scalar transform_aabb bit-exact across
    // small (16) and parallel-threshold (1280 >= 1024) dynamic multi-instance batches with zero realloc.
    let local_bounds = (Vec3::new(-0.5, -0.5, -0.5), Vec3::new(0.5, 0.5, 0.5));
    let instances: Vec<Instance> = (0..1280usize)
        .map(|i| {
            let angle = (i as f32) * 0.037;
            let pos = Vec3::new((i as f32) * 0.25 - 160.0, ((i % 13) as f32) - 6.0, -10.0);
            let model = Mat4::from_scale_rotation_translation(
                Vec3::new(1.0 + (i % 3) as f32 * 0.2, 1.0, 0.8),
                glam::Quat::from_rotation_y(angle),
                pos,
            );
            Instance::with_model(model, [0.8, 0.6, 0.4], 0.5, 0.1)
        })
        .collect();
    let mut pooled = Vec::new();
    let (small_min, small_max) =
        view_pass::compute_batch_world_bounds(local_bounds, &instances, 0, 16, &mut pooled);
    let (par_min, par_max) =
        view_pass::compute_batch_world_bounds(local_bounds, &instances, 0, 1280, &mut pooled);
    let warm_ptr = pooled.as_ptr();
    let warm_cap = pooled.capacity();
    let (par_min2, par_max2) =
        view_pass::compute_batch_world_bounds(local_bounds, &instances, 0, 1280, &mut pooled);
    assert_eq!(pooled.as_ptr(), warm_ptr);
    assert_eq!(pooled.capacity(), warm_cap);
    assert_eq!((par_min, par_max), (par_min2, par_max2));

    let mut expected_min = Vec3::splat(f32::INFINITY);
    let mut expected_max = Vec3::splat(f32::NEG_INFINITY);
    for (idx, inst) in instances.iter().enumerate() {
        let exact = gpu_bounds::transform_aabb(local_bounds.0, local_bounds.1, inst.model_mat4());
        assert_eq!(pooled[idx], exact, "instance {idx} world AABB mismatch");
        expected_min = expected_min.min(exact.0);
        expected_max = expected_max.max(exact.1);
        if idx == 15 {
            assert_eq!((small_min, small_max), (expected_min, expected_max));
        }
    }
    assert_eq!((par_min, par_max), (expected_min, expected_max));

    // Part 2: Live headless GPU test covering Inside, Intersecting, and Outside multi-instance batches.
    let mut renderer = pollster::block_on(SceneRenderer::create_native_offscreen([128, 128]))
        .expect("native offscreen renderer");
    renderer.set_grid(false);
    renderer.set_gizmos(false);
    renderer
        .set_camera(
            &serde_json::json!({
                "projection": "perspective",
                "target": [0.0, 0.0, -10.0],
                "yaw": 0.0,
                "pitch": 0.0,
                "distance": 10.0,
                "ortho_height": 10.0,
                "fov_y": 0.9,
                "near": 0.1,
                "far": 100.0
            })
            .to_string(),
        )
        .unwrap();

    let sha = |bytes: &[u8]| -> String { format!("{:x}", Sha256::digest(bytes)) };
    let make_box = |id: &str, pos: [f64; 3], color: [f64; 3]| -> RenderEntity {
        serde_json::from_value(serde_json::json!({
            "id": id,
            "label": id,
            "kind": "box",
            "translation": pos,
            "rotation": [0.0, 0.0, 0.0, 1.0],
            "scale": [1.0, 1.0, 1.0],
            "color": color,
            "roughness": 0.6,
            "metallic": 0.0,
            "role": "object",
            "active": true
        }))
        .unwrap()
    };

    // Batch A (green boxes): 3 instances strictly Inside the frustum -> Inside fast path (0 culled).
    let inside_only = vec![
        make_box(
            "e8420000-0000-4000-8000-000000000001",
            [-1.5, 0.0, -10.0],
            [0.2, 0.85, 0.3],
        ),
        make_box(
            "e8420000-0000-4000-8000-000000000002",
            [0.0, 0.0, -10.0],
            [0.2, 0.85, 0.3],
        ),
        make_box(
            "e8420000-0000-4000-8000-000000000003",
            [1.5, 0.0, -10.0],
            [0.2, 0.85, 0.3],
        ),
    ];
    renderer.draw_entities(&inside_only, &[]).unwrap();
    let f_inside = renderer.capture_rgba().unwrap();
    assert_eq!(renderer.main_culled_instances(), 0);

    // Add 2 far off-screen instances sharing the same material (makes batch Intersecting)
    // plus a separate 2-instance batch strictly Outside (distinct material).
    let mut mixed = inside_only.clone();
    mixed.push(make_box(
        "e8420000-0000-4000-8000-000000000004",
        [-80.0, 0.0, -10.0],
        [0.2, 0.85, 0.3],
    ));
    mixed.push(make_box(
        "e8420000-0000-4000-8000-000000000005",
        [80.0, 0.0, -10.0],
        [0.2, 0.85, 0.3],
    ));
    mixed.push(make_box(
        "e8420000-0000-4000-8000-000000000006",
        [95.0, 0.0, -10.0],
        [0.9, 0.1, 0.9],
    ));
    mixed.push(make_box(
        "e8420000-0000-4000-8000-000000000007",
        [98.0, 0.0, -10.0],
        [0.9, 0.1, 0.9],
    ));

    // Disable shadows for exact pixel comparison so shadow-box refit doesn't shift lighting on visible boxes.
    renderer.shadows = false;
    renderer.draw_entities(&inside_only, &[]).unwrap();
    let f_inside_noshadow = renderer.capture_rgba().unwrap();
    assert_eq!(renderer.main_culled_instances(), 0);

    renderer.draw_entities(&mixed, &[]).unwrap();
    let f_mixed_noshadow = renderer.capture_rgba().unwrap();
    assert_eq!(
        sha(&f_inside_noshadow.rgba),
        sha(&f_mixed_noshadow.rgba),
        "Inside fast path vs Intersecting pooled AABB culling must produce 100% bit-exact visible pixels"
    );
    assert_eq!(
        renderer.main_culled_instances(),
        4,
        "2 intersecting off-screen instances + 2 outside-batch instances must all be culled"
    );
    let _ = f_inside;
    assert!(renderer.fault.lock().unwrap().is_none());
}

#[test]
fn wave43_builtin_lut_presets_render_distinct_cached_grades_and_report_capabilities_on_gpu() {
    use sha2::{Digest, Sha256};

    let mut renderer = pollster::block_on(SceneRenderer::create_native_offscreen([128, 128]))
        .expect("native offscreen renderer");
    renderer.set_grid(false);
    renderer.set_gizmos(false);
    renderer
        .set_camera(
            &serde_json::json!({
                "projection": "perspective",
                "target": [0.0, 0.0, -8.0],
                "yaw": 0.0,
                "pitch": 0.0,
                "distance": 8.0,
                "ortho_height": 8.0,
                "fov_y": 0.9,
                "near": 0.1,
                "far": 100.0
            })
            .to_string(),
        )
        .unwrap();

    let sha = |bytes: &[u8]| -> String { format!("{:x}", Sha256::digest(bytes)) };

    // Three colourful boxes spanning warm/cool/neutral tones so every LUT preset shifts pixels clearly.
    let boxes: Vec<RenderEntity> = [
        (
            "e8430000-0000-4000-8000-000000000010",
            [-2.2, 0.0, -8.0],
            [0.85, 0.25, 0.20],
        ),
        (
            "e8430000-0000-4000-8000-000000000011",
            [0.0, 0.0, -8.0],
            [0.50, 0.55, 0.50],
        ),
        (
            "e8430000-0000-4000-8000-000000000012",
            [2.2, 0.0, -8.0],
            [0.20, 0.45, 0.90],
        ),
    ]
    .into_iter()
    .map(|(id, pos, color)| {
        serde_json::from_value(serde_json::json!({
            "id": id,
            "label": id,
            "kind": "box",
            "translation": pos,
            "rotation": [0.0, 0.0, 0.0, 1.0],
            "scale": [1.8, 2.4, 1.0],
            "color": color,
            "roughness": 0.65,
            "metallic": 0.0,
            "role": "object",
            "active": true
        }))
        .unwrap()
    })
    .collect();

    let make_pipe = |preset: Option<&str>| -> RenderEntity {
        let mut post = serde_json::json!({
            "tone_mapping": "none",
            "exposure": 1.0
        });
        if let Some(name) = preset {
            post["lut_preset"] = serde_json::json!(name);
        }
        serde_json::from_value(serde_json::json!({
            "id": "e8430000-0000-4000-8000-000000000001",
            "label": "LutPresetPipeline",
            "kind": "none",
            "translation": [0.0, 0.0, 0.0],
            "rotation": [0.0, 0.0, 0.0, 1.0],
            "scale": [1.0, 1.0, 1.0],
            "color": [1.0, 1.0, 1.0],
            "role": "object",
            "active": true,
            "render_pipeline": {
                "hdr": "auto",
                "environment": {
                    "light_direction": [0.2, 0.6, 0.75],
                    "light_color": [1.8, 1.75, 1.7],
                    "ambient": [0.35, 0.35, 0.40],
                    "fog_density": 0.0,
                    "clear_color": [0.12, 0.14, 0.18],
                    "shadows": false
                },
                "post": post
            }
        }))
        .unwrap()
    };

    let render = |renderer: &mut SceneRenderer, preset: Option<&str>| -> CapturedFrame {
        let mut entities = Vec::with_capacity(boxes.len() + 1);
        entities.push(make_pipe(preset));
        entities.extend(boxes.iter().cloned());
        pollster::block_on(renderer.prepare_scene_render_pipeline(&entities).unwrap()).unwrap();
        renderer.draw_entities(&entities, &[]).unwrap();
        renderer.capture_rgba().unwrap()
    };

    let f_omitted = render(&mut renderer, None);
    let f_none = render(&mut renderer, Some("none"));
    assert_eq!(
        sha(&f_omitted.rgba),
        sha(&f_none.rgba),
        "lut_preset='none' must be 100% bit-exact with omitted lut_preset"
    );
    assert_eq!(renderer.post_passes.tone.lut.cached_preset_count(), 0);
    let base_caps: serde_json::Value =
        serde_json::from_str(&renderer.capabilities_json()).expect("capabilities json");
    assert_eq!(base_caps["tone"]["lut_preset"], serde_json::json!("none"));
    assert_eq!(base_caps["tone"]["palette_exact"], serde_json::json!(true));

    let presets = [
        "cinematic_warm",
        "cool_noir",
        "vibrant_arcade",
        "golden_hour",
        "crisp_daylight",
    ];
    let base_hash = sha(&f_none.rgba);
    let mut hashes: Vec<(&str, String)> = Vec::new();
    for (idx, preset) in presets.iter().enumerate() {
        let f1 = render(&mut renderer, Some(preset));
        assert_eq!(
            renderer.post_passes.tone.lut.cached_preset_count(),
            idx + 1,
            "preset {preset} must lazily cache exactly one GPU strip"
        );
        let caps: serde_json::Value =
            serde_json::from_str(&renderer.capabilities_json()).expect("capabilities json");
        assert_eq!(caps["tone"]["lut_preset"], serde_json::json!(preset));
        assert_eq!(
            caps["tone"]["palette_exact"],
            serde_json::json!(false),
            "active LUT preset {preset} must report palette_exact == false"
        );
        // Re-rendering the same preset reuses the cached GPU texture and stays 100% deterministic.
        let f2 = render(&mut renderer, Some(preset));
        assert_eq!(renderer.post_passes.tone.lut.cached_preset_count(), idx + 1);
        let h1 = sha(&f1.rgba);
        let h2 = sha(&f2.rgba);
        assert_eq!(
            h1, h2,
            "preset {preset} must be 100% deterministic across frames"
        );
        assert_ne!(
            h1, base_hash,
            "preset {preset} must visually grade the scene"
        );
        hashes.push((preset, h1));
    }

    for i in 0..hashes.len() {
        for j in (i + 1)..hashes.len() {
            assert_ne!(
                hashes[i].1, hashes[j].1,
                "presets {} and {} must render distinct graded frames",
                hashes[i].0, hashes[j].0
            );
        }
    }
    assert!(renderer.fault.lock().unwrap().is_none());
}

#[test]
fn wave45_hemisphere_ambient_and_specular_aa_preserve_defaults_and_render_on_gpu() {
    use sha2::{Digest, Sha256};

    let mut renderer = pollster::block_on(SceneRenderer::create_native_offscreen([128, 128]))
        .expect("native offscreen renderer");
    renderer.set_grid(false);
    renderer.set_gizmos(false);
    renderer
        .set_camera(
            &serde_json::json!({
                "projection": "perspective",
                "target": [0.0, 0.0, 0.0],
                "yaw": 0.0,
                "pitch": 0.0,
                "distance": 5.5,
                "ortho_height": 6.0,
                "fov_y": 0.78,
                "near": 0.1,
                "far": 100.0
            })
            .to_string(),
        )
        .unwrap();

    let sha = |bytes: &[u8]| -> String { format!("{:x}", Sha256::digest(bytes)) };
    let pixel_rgb = |frame: &CapturedFrame, x: usize, y: usize| -> [f64; 3] {
        let idx = (y * (frame.width as usize) + x) * 4;
        [
            f64::from(frame.rgba[idx]),
            f64::from(frame.rgba[idx + 1]),
            f64::from(frame.rgba[idx + 2]),
        ]
    };

    // Part 1 & 2: Neutral matte sphere under ambient-only lighting with distinct sky zenith (cool blue)
    // vs ground bounce (warm orange) proves bit-exact 0.0 parity and hemisphere normal tinting.
    let matte_sphere: RenderEntity = serde_json::from_value(serde_json::json!({
        "id": "e8450000-0000-4000-8000-000000000010",
        "label": "MatteSphere",
        "kind": "sphere",
        "translation": [0.0, 0.0, 0.0],
        "rotation": [0.0, 0.0, 0.0, 1.0],
        "scale": [3.0, 3.0, 3.0],
        "color": [0.85, 0.85, 0.85],
        "roughness": 0.9,
        "metallic": 0.0,
        "role": "object",
        "active": true
    }))
    .unwrap();

    let make_hemi_pipe =
        |sky_enabled: bool, hemisphere: Option<f32>, spec_aa: Option<f32>| -> RenderEntity {
            let mut env = serde_json::json!({
                "light_direction": [0.0, 0.6, 0.8],
                "light_color": [0.0, 0.0, 0.0],
                "ambient": [0.65, 0.65, 0.65],
                "fog_color": [0.05, 0.06, 0.08],
                "clear_color": [0.02, 0.02, 0.03],
                "fog_density": 0.0,
                "shadows": false,
                "sky": {
                    "enabled": sky_enabled,
                    "zenith_color": [0.08, 0.25, 0.95],
                    "horizon_color": [0.55, 0.55, 0.55],
                    "ground_color": [0.95, 0.42, 0.06]
                }
            });
            if let Some(h) = hemisphere {
                env["hemisphere_ambient"] = serde_json::json!(h);
            }
            if let Some(s) = spec_aa {
                env["specular_aa"] = serde_json::json!(s);
            }
            serde_json::from_value(serde_json::json!({
                "id": "e8450000-0000-4000-8000-000000000001",
                "label": "HemiPipeline",
                "kind": "none",
                "translation": [0.0, 0.0, 0.0],
                "rotation": [0.0, 0.0, 0.0, 1.0],
                "scale": [1.0, 1.0, 1.0],
                "color": [1.0, 1.0, 1.0],
                "role": "object",
                "active": true,
                "render_pipeline": {
                    "hdr": "auto",
                    "environment": env,
                    "post": { "exposure": 1.0, "tone_mapping": "aces" }
                }
            }))
            .unwrap()
        };

    let render_entities =
        |renderer: &mut SceneRenderer, entities: &[RenderEntity]| -> CapturedFrame {
            pollster::block_on(renderer.prepare_scene_render_pipeline(entities).unwrap()).unwrap();
            renderer.draw_entities(entities, &[]).unwrap();
            renderer.capture_rgba().unwrap()
        };

    let f_omitted = render_entities(
        &mut renderer,
        &[make_hemi_pipe(true, None, None), matte_sphere.clone()],
    );
    let f_zero = render_entities(
        &mut renderer,
        &[
            make_hemi_pipe(true, Some(0.0), Some(0.0)),
            matte_sphere.clone(),
        ],
    );
    assert_eq!(
        sha(&f_omitted.rgba),
        sha(&f_zero.rgba),
        "explicit hemisphere_ambient=0.0 and specular_aa=0.0 must match omitted defaults bit-for-bit"
    );

    let f_hemi_sky = render_entities(
        &mut renderer,
        &[
            make_hemi_pipe(true, Some(1.0), Some(0.0)),
            matte_sphere.clone(),
        ],
    );
    let top_zero = pixel_rgb(&f_zero, 64, 38);
    let bot_zero = pixel_rgb(&f_zero, 64, 90);
    assert!(
        (top_zero[0] - top_zero[2]).abs() <= 3.0 && top_zero[0] > 80.0,
        "sanity check: neutral ambient top sphere pixel should be grey: {top_zero:?}"
    );
    assert!(
        (bot_zero[0] - bot_zero[2]).abs() <= 3.0 && bot_zero[0] > 60.0,
        "sanity check: neutral ambient bottom sphere pixel should be grey: {bot_zero:?}"
    );

    let top_hemi = pixel_rgb(&f_hemi_sky, 64, 38);
    let bot_hemi = pixel_rgb(&f_hemi_sky, 64, 90);
    assert!(
        top_hemi[2] > top_hemi[0] + 25.0,
        "upward normal with hemisphere_ambient=1.0 must tint cool blue toward sky zenith: {top_hemi:?}"
    );
    assert!(
        bot_hemi[0] > bot_hemi[2] + 25.0,
        "downward normal with hemisphere_ambient=1.0 must tint warm orange toward sky ground bounce: {bot_hemi:?}"
    );

    // Fallback hemisphere palette when sky.enabled=false still distinguishes upward (cool) vs downward (warm).
    let f_hemi_nosky = render_entities(
        &mut renderer,
        &[make_hemi_pipe(false, Some(1.0), Some(0.0)), matte_sphere],
    );
    let top_nosky = pixel_rgb(&f_hemi_nosky, 64, 38);
    let bot_nosky = pixel_rgb(&f_hemi_nosky, 64, 90);
    let top_cool_bias = top_nosky[2] - top_nosky[0];
    let bot_cool_bias = bot_nosky[2] - bot_nosky[0];
    assert!(
        top_cool_bias > bot_cool_bias + 10.0,
        "sky-off hemisphere fallback must still cool upward normals relative to downward bounce (top={top_nosky:?}, bot={bot_nosky:?})"
    );

    // Part 3: Geometric specular anti-aliasing widens roughness on high-curvature geometry,
    // reducing peak GGX specular intensity while leaving flat surfaces unchanged.
    let glossy_sphere: RenderEntity = serde_json::from_value(serde_json::json!({
        "id": "e8450000-0000-4000-8000-000000000020",
        "label": "HighCurvatureGlossySphere",
        "kind": "sphere",
        // Offset by +0.5/-0.5 pixel at distance=5.5, fov_y=0.78 on 128x128 so pixel (64, 64)
        // samples the exact (0, 0, 1) specular apex where n == h.
        "translation": [0.01763, -0.01763, 0.0],
        "rotation": [0.0, 0.0, 0.0, 1.0],
        "scale": [0.55, 0.55, 0.55],
        "color": [0.85, 0.85, 0.85],
        "roughness": 0.24,
        "metallic": 1.0,
        "role": "object",
        "active": true
    }))
    .unwrap();
    let flat_box: RenderEntity = serde_json::from_value(serde_json::json!({
        "id": "e8450000-0000-4000-8000-000000000021",
        "label": "FlatGlossyBox",
        "kind": "box",
        "translation": [0.0, 0.0, 0.0],
        "rotation": [0.0, 0.0, 0.0, 1.0],
        "scale": [2.2, 2.2, 0.4],
        "color": [0.85, 0.85, 0.85],
        "roughness": 0.24,
        "metallic": 1.0,
        "role": "object",
        "active": true
    }))
    .unwrap();

    let make_spec_pipe = |spec_aa: Option<f32>| -> RenderEntity {
        let mut env = serde_json::json!({
            "light_direction": [0.0, 0.0, 1.0],
            "light_color": [0.035, 0.035, 0.035],
            "ambient": [0.02, 0.02, 0.02],
            "fog_color": [0.0, 0.0, 0.0],
            "clear_color": [0.0, 0.0, 0.0],
            "fog_density": 0.0,
            "shadows": false
        });
        if let Some(s) = spec_aa {
            env["specular_aa"] = serde_json::json!(s);
        }
        serde_json::from_value(serde_json::json!({
            "id": "e8450000-0000-4000-8000-000000000002",
            "label": "SpecAaPipeline",
            "kind": "none",
            "translation": [0.0, 0.0, 0.0],
            "rotation": [0.0, 0.0, 0.0, 1.0],
            "scale": [1.0, 1.0, 1.0],
            "color": [1.0, 1.0, 1.0],
            "role": "object",
            "active": true,
            "render_pipeline": {
                "hdr": "auto",
                "environment": env,
                "post": { "exposure": 1.0, "tone_mapping": "none" }
            }
        }))
        .unwrap()
    };

    let f_spec_omitted = render_entities(
        &mut renderer,
        &[make_spec_pipe(None), glossy_sphere.clone()],
    );
    let f_spec_zero = render_entities(
        &mut renderer,
        &[make_spec_pipe(Some(0.0)), glossy_sphere.clone()],
    );
    assert_eq!(
        sha(&f_spec_omitted.rgba),
        sha(&f_spec_zero.rgba),
        "specular_aa=0.0 must match omitted specular_aa bit-for-bit"
    );

    let f_spec_on = render_entities(&mut renderer, &[make_spec_pipe(Some(1.0)), glossy_sphere]);
    let max_luma = |frame: &CapturedFrame| -> u8 {
        frame
            .rgba
            .as_chunks::<4>()
            .0
            .iter()
            .map(|p| p[0].max(p[1]).max(p[2]))
            .max()
            .unwrap_or(0)
    };
    let peak_off = max_luma(&f_spec_zero);
    let peak_on = max_luma(&f_spec_on);
    assert!(
        peak_off > 150,
        "sanity check: glossy sphere must produce a bright specular highlight when specular_aa=0 (peak_off={peak_off})"
    );
    assert!(
        peak_on + 8 <= peak_off,
        "specular_aa=1.0 must attenuate high-curvature specular peak (peak_off={peak_off}, peak_on={peak_on})"
    );

    // On a flat surface (constant normal -> dpdx(n) = dpdy(n) = 0), specular_aa=1.0 preserves center brightness.
    let f_flat_off = render_entities(
        &mut renderer,
        &[make_spec_pipe(Some(0.0)), flat_box.clone()],
    );
    let f_flat_on = render_entities(&mut renderer, &[make_spec_pipe(Some(1.0)), flat_box]);
    let flat_center_off = pixel_rgb(&f_flat_off, 64, 64);
    let flat_center_on = pixel_rgb(&f_flat_on, 64, 64);
    assert!(
        (flat_center_off[0] - flat_center_on[0]).abs() <= 1.0
            && (flat_center_off[1] - flat_center_on[1]).abs() <= 1.0
            && (flat_center_off[2] - flat_center_on[2]).abs() <= 1.0,
        "flat box interior (zero normal variance) must remain unaffected by specular_aa=1.0 (off={flat_center_off:?}, on={flat_center_on:?})"
    );

    assert!(renderer.fault.lock().unwrap().is_none());
}

#[test]
fn wave46_bilateral_ssao_denoise_preserves_silhouettes_smooths_creases_and_staging_avoids_spurious_trims_on_gpu()
 {
    use sha2::{Digest, Sha256};

    let mut renderer = pollster::block_on(SceneRenderer::create_native_offscreen([128, 128]))
        .expect("native offscreen renderer");
    renderer.set_grid(false);
    renderer.set_gizmos(false);
    renderer
        .set_camera(
            &serde_json::json!({
                "projection": "perspective",
                "target": [0.0, 1.0, 0.0],
                "yaw": 0.45,
                "pitch": 0.35,
                "distance": 6.0,
                "ortho_height": 6.0,
                "fov_y": 0.85,
                "near": 0.1,
                "far": 100.0
            })
            .to_string(),
        )
        .unwrap();

    let sha = |frame: &CapturedFrame| -> String { format!("{:x}", Sha256::digest(&frame.rgba)) };
    let make_box = |id: &str, pos: [f32; 3], scale: [f32; 3], color: [f32; 3]| -> RenderEntity {
        serde_json::from_value(serde_json::json!({
            "id": id,
            "label": id,
            "kind": "box",
            "translation": pos,
            "rotation": [0.0, 0.0, 0.0, 1.0],
            "scale": scale,
            "color": color,
            "roughness": 0.85,
            "metallic": 0.0,
            "role": "object",
            "active": true
        }))
        .unwrap()
    };
    let make_pipe = |ssao: Option<serde_json::Value>| -> RenderEntity {
        let mut post = serde_json::json!({
            "exposure": 1.0,
            "tone_mapping": "aces"
        });
        if let Some(ssao_val) = ssao {
            post["ssao"] = ssao_val;
        }
        serde_json::from_value(serde_json::json!({
            "id": "e8460000-0000-4000-8000-000000000001",
            "label": "BilateralSsaoPipeline",
            "kind": "none",
            "translation": [0.0, 0.0, 0.0],
            "rotation": [0.0, 0.0, 0.0, 1.0],
            "scale": [1.0, 1.0, 1.0],
            "color": [1.0, 1.0, 1.0],
            "role": "object",
            "active": true,
            "render_pipeline": {
                "hdr": "auto",
                "environment": {
                    "ambient": [0.7, 0.7, 0.7],
                    "light_color": [1.5, 1.5, 1.5],
                    "fog_density": 0.0,
                    "shadows": false
                },
                "post": post
            }
        }))
        .unwrap()
    };
    let render = |renderer: &mut SceneRenderer, entities: &[RenderEntity]| -> CapturedFrame {
        pollster::block_on(renderer.prepare_scene_render_pipeline(entities).unwrap()).unwrap();
        renderer.draw_entities(entities, &[]).unwrap();
        renderer.capture_rgba().unwrap()
    };

    // Part 1 & 2: Concave room corner proves bit-exact disabled parity, strong crease darkening,
    // and smooth low-noise flat floor under joint depth+normal bilateral filtering.
    let floor = make_box(
        "e8460000-0000-4000-8000-000000000010",
        [0.0, -0.5, 0.0],
        [10.0, 1.0, 10.0],
        [0.85, 0.85, 0.85],
    );
    let back_wall = make_box(
        "e8460000-0000-4000-8000-000000000011",
        [0.0, 2.0, -1.5],
        [10.0, 5.0, 1.0],
        [0.85, 0.85, 0.85],
    );
    let side_wall = make_box(
        "e8460000-0000-4000-8000-000000000012",
        [-1.5, 2.0, 0.0],
        [1.0, 5.0, 10.0],
        [0.85, 0.85, 0.85],
    );

    let f_omitted = render(
        &mut renderer,
        &[
            make_pipe(None),
            floor.clone(),
            back_wall.clone(),
            side_wall.clone(),
        ],
    );
    let f_disabled = render(
        &mut renderer,
        &[
            make_pipe(Some(serde_json::json!({
                "enabled": false,
                "radius": 1.4,
                "bias": 0.025,
                "intensity": 1.8
            }))),
            floor.clone(),
            back_wall.clone(),
            side_wall.clone(),
        ],
    );
    let f_zero_intensity = render(
        &mut renderer,
        &[
            make_pipe(Some(serde_json::json!({
                "enabled": true,
                "radius": 1.4,
                "bias": 0.025,
                "intensity": 0.0
            }))),
            floor.clone(),
            back_wall.clone(),
            side_wall.clone(),
        ],
    );
    assert_eq!(
        sha(&f_omitted),
        sha(&f_disabled),
        "post.ssao.enabled=false must be 100% bit-exact with omitted SSAO"
    );
    assert_eq!(
        sha(&f_omitted),
        sha(&f_zero_intensity),
        "post.ssao.intensity=0.0 must be 100% bit-exact with omitted SSAO"
    );

    let f_ssao = render(
        &mut renderer,
        &[
            make_pipe(Some(serde_json::json!({
                "enabled": true,
                "radius": 1.4,
                "bias": 0.025,
                "intensity": 1.8
            }))),
            floor,
            back_wall,
            side_wall,
        ],
    );
    let mut max_crease_drop = 0i32;
    for y in 42..96 {
        for x in 20..88 {
            let idx = (y * 128 + x) * 4;
            max_crease_drop =
                max_crease_drop.max(i32::from(f_omitted.rgba[idx]) - i32::from(f_ssao.rgba[idx]));
        }
    }
    assert!(
        max_crease_drop >= 24,
        "bilateral SSAO must retain strong concave corner darkening (max_crease_drop={max_crease_drop})"
    );
    // Measure adjacent horizontal pixel roughness on the open flat floor (bottom-right quadrant).
    let mut flat_neighbor_diff_sum = 0u64;
    let mut flat_neighbor_pairs = 0u64;
    for y in 108..120 {
        for x in 100..118 {
            let a = (y * 128 + x) * 4;
            let b = (y * 128 + x + 1) * 4;
            flat_neighbor_diff_sum += u64::from(f_ssao.rgba[a].abs_diff(f_ssao.rgba[b]));
            flat_neighbor_pairs += 1;
        }
    }
    let avg_flat_diff = flat_neighbor_diff_sum as f64 / flat_neighbor_pairs as f64;
    assert!(
        avg_flat_diff <= 1.5,
        "bilateral SSAO must remain smooth on open flat surfaces (avg_flat_diff={avg_flat_diff:.2})"
    );

    // Part 3: Sharp depth discontinuity (foreground slab in front of a far dark background wall)
    // must NOT bleed dark AO halos onto the foreground silhouette edge.
    renderer
        .set_camera(
            &serde_json::json!({
                "projection": "perspective",
                "target": [0.0, 0.0, 0.0],
                "yaw": 0.0,
                "pitch": 0.0,
                "distance": 4.0,
                "ortho_height": 6.0,
                "fov_y": 0.85,
                "near": 0.1,
                "far": 100.0
            })
            .to_string(),
        )
        .unwrap();
    let fg_slab = make_box(
        "e8460000-0000-4000-8000-000000000020",
        [0.0, 0.0, 1.5],
        [1.2, 1.2, 0.2],
        [0.9, 0.2, 0.2],
    );
    let bg_wall = make_box(
        "e8460000-0000-4000-8000-000000000021",
        [0.0, 0.0, -5.0],
        [16.0, 16.0, 0.4],
        [0.2, 0.2, 0.85],
    );
    let f_edge_off = render(
        &mut renderer,
        &[make_pipe(None), fg_slab.clone(), bg_wall.clone()],
    );
    let f_edge_on = render(
        &mut renderer,
        &[
            make_pipe(Some(serde_json::json!({
                "enabled": true,
                "radius": 1.6,
                "bias": 0.025,
                "intensity": 1.8
            }))),
            fg_slab,
            bg_wall,
        ],
    );
    // Scan the midline row (y=64) to locate the red foreground slab's right silhouette pixel.
    let mut fg_right_x = None;
    for x in (64..120).rev() {
        let idx = (64 * 128 + x) * 4;
        if f_edge_off.rgba[idx] > 140 && f_edge_off.rgba[idx] > f_edge_off.rgba[idx + 2] + 60 {
            fg_right_x = Some(x);
            break;
        }
    }
    let edge_x = fg_right_x.expect("foreground red slab must be visible on midline");
    let edge_idx = (64 * 128 + edge_x) * 4;
    let edge_drop =
        (i32::from(f_edge_off.rgba[edge_idx]) - i32::from(f_edge_on.rgba[edge_idx])).abs();
    assert!(
        edge_drop <= 2,
        "bilateral SSAO must not bleed dark AO halos onto foreground silhouette edge (x={edge_x}, off={}, on={})",
        f_edge_off.rgba[edge_idx],
        f_edge_on.rgba[edge_idx]
    );

    // Part 4: Staging bounded reservation prevents spurious trim-to-zero when sprites grow from
    // 60% -> 91% of PER_BUFFER_LIMIT (8,000 -> 12,000 sprites).
    let white_png = CapturedFrame {
        width: 2,
        height: 2,
        rgba: vec![255; 16],
    }
    .png_bytes()
    .expect("white png");
    let white_tex = format!("{:x}", Sha256::digest(&white_png));
    renderer
        .import_texture(&white_tex, &white_png)
        .expect("import white texture");
    let make_sprites = |count: u32| {
        std::sync::Arc::new(engine_model::SpriteBatches2d {
            batches: vec![engine_model::SpriteBatch2d {
                texture: white_tex.clone(),
                filter: "nearest".into(),
                layer: 0,
                blend: engine_model::SpriteBlend::Alpha,
                instances: (0..count)
                    .map(|i| engine_model::SpriteInstance2d {
                        id: i + 1,
                        position: [
                            ((i % 100) as f32) * 0.02 - 1.0,
                            ((i / 100) as f32) * 0.01 - 0.6,
                            0.0,
                        ],
                        size: [0.02, 0.02],
                        ..Default::default()
                    })
                    .collect(),
            }],
        })
    };
    renderer
        .set_sprite_batches_shared(make_sprites(8_000))
        .expect("stage 8k");
    renderer
        .draw_entities_with_trails(&[], &[], &[])
        .expect("draw 8k");
    renderer
        .set_sprite_batches_shared(make_sprites(12_000))
        .expect("stage 12k");
    renderer
        .draw_entities_with_trails(&[], &[], &[])
        .expect("draw 12k");
    let caps: serde_json::Value =
        serde_json::from_str(&renderer.capabilities_json()).expect("capabilities json");
    assert_eq!(
        caps["cpu_staging"]["trims"],
        serde_json::json!([0, 0, 0]),
        "8k -> 12k sprite ramp within PER_BUFFER_LIMIT must not overshoot and trim cpu_staging"
    );

    assert!(renderer.fault.lock().unwrap().is_none());
}

#[test]
fn wave47_material_uv_scroll_preserves_zero_and_scrolls_and_wraps_on_gpu() {
    use sha2::{Digest, Sha256};

    let mut renderer = pollster::block_on(SceneRenderer::create_native_offscreen([128, 128]))
        .expect("native offscreen renderer");
    renderer.set_grid(false);
    renderer.set_gizmos(false);
    renderer
        .set_camera(
            &serde_json::json!({
                "projection": "perspective",
                "target": [0.0, 0.0, 0.0],
                "yaw": 0.0,
                "pitch": 0.0,
                "distance": 3.0,
                "ortho_height": 4.0,
                "fov_y": 0.78,
                "near": 0.1,
                "far": 100.0
            })
            .to_string(),
        )
        .unwrap();

    // 4x2 split-color texture: left half (u < 0.5) bright red, right half (u >= 0.5) bright blue.
    let mut split_rgba = Vec::with_capacity(4 * 2 * 4);
    for _y in 0..2 {
        for x in 0..4 {
            if x < 2 {
                split_rgba.extend_from_slice(&[240, 20, 20, 255]);
            } else {
                split_rgba.extend_from_slice(&[20, 30, 240, 255]);
            }
        }
    }
    let split_png = CapturedFrame {
        width: 4,
        height: 2,
        rgba: split_rgba,
    }
    .png_bytes()
    .expect("split png");
    let split_tex = format!("{:x}", Sha256::digest(&split_png));
    renderer
        .import_texture(&split_tex, &split_png)
        .expect("import split texture");

    let sha = |frame: &CapturedFrame| -> String { format!("{:x}", Sha256::digest(&frame.rgba)) };
    let pixel_rgb = |frame: &CapturedFrame, x: usize, y: usize| -> [u8; 3] {
        let idx = (y * frame.width as usize + x) * 4;
        [frame.rgba[idx], frame.rgba[idx + 1], frame.rgba[idx + 2]]
    };

    let make_box = |uv_scroll: Option<[f32; 2]>| -> RenderEntity {
        let mut features = serde_json::json!({
            "shading": "unlit"
        });
        if let Some(scroll) = uv_scroll {
            features["uv_scroll"] = serde_json::json!(scroll);
        }
        serde_json::from_value(serde_json::json!({
            "id": "e8470000-0000-4000-8000-000000000010",
            "label": "ScrollPanel",
            "kind": "box",
            "translation": [0.0, 0.0, 0.0],
            "rotation": [0.0, 0.0, 0.0, 1.0],
            "scale": [2.0, 2.0, 0.2],
            "color": [1.0, 1.0, 1.0],
            "roughness": 1.0,
            "metallic": 0.0,
            "color_texture": split_tex,
            "material_features": features,
            "role": "object",
            "active": true
        }))
        .unwrap()
    };

    let render_at =
        |renderer: &mut SceneRenderer, uv_scroll: Option<[f32; 2]>, time: f32| -> CapturedFrame {
            renderer.set_presentation_time(time).unwrap();
            let entities = [make_box(uv_scroll)];
            renderer.draw_entities(&entities, &[]).unwrap();
            renderer.capture_rgba().unwrap()
        };

    // 1) uv_scroll = [0.0, 0.0] matches omitted bit-for-bit at both t=0.0 and t=0.5.
    let f_omitted_0 = render_at(&mut renderer, None, 0.0);
    let f_zero_0 = render_at(&mut renderer, Some([0.0, 0.0]), 0.0);
    let f_zero_half = render_at(&mut renderer, Some([0.0, 0.0]), 0.5);
    assert_eq!(sha(&f_omitted_0), sha(&f_zero_0));
    assert_eq!(
        sha(&f_omitted_0),
        sha(&f_zero_half),
        "zero uv_scroll must stay bit-exact as presentation_time advances"
    );

    // 2) uv_scroll = [0.5, 0.0]: shifts pixels across t=0.0 -> t=0.5 -> t=1.0 (exact swap)
    // and wraps 100% bit-exact back to t=0.0 at t=2.0.
    let f_scroll_0 = render_at(&mut renderer, Some([0.5, 0.0]), 0.0);
    let f_scroll_half = render_at(&mut renderer, Some([0.5, 0.0]), 0.5);
    let f_scroll_1 = render_at(&mut renderer, Some([0.5, 0.0]), 1.0);
    let f_scroll_2 = render_at(&mut renderer, Some([0.5, 0.0]), 2.0);

    assert_eq!(
        sha(&f_scroll_0),
        sha(&f_omitted_0),
        "uv_scroll at t=0.0 must match un-scrolled frame bit-for-bit"
    );
    assert_ne!(
        sha(&f_scroll_half),
        sha(&f_scroll_0),
        "uv_scroll=[0.5, 0.0] must shift textured pixels between t=0.0 and t=0.5"
    );
    assert_eq!(
        sha(&f_scroll_2),
        sha(&f_scroll_0),
        "uv_scroll=[0.5, 0.0] must wrap cleanly back to t=0.0 at t=2.0"
    );

    // Verify left (x=46, y=64) and right (x=82, y=64) halves flip from red/blue at t=0.0
    // to blue/red at t=1.0 (half-cycle offset du = 0.5).
    let left_t0 = pixel_rgb(&f_scroll_0, 46, 64);
    let right_t0 = pixel_rgb(&f_scroll_0, 82, 64);
    let left_t1 = pixel_rgb(&f_scroll_1, 46, 64);
    let right_t1 = pixel_rgb(&f_scroll_1, 82, 64);
    assert!(
        left_t0[0] > 140 && left_t0[0] > left_t0[2] + 80,
        "t=0 left half must sample red: {left_t0:?}"
    );
    assert!(
        right_t0[2] > 140 && right_t0[2] > right_t0[0] + 80,
        "t=0 right half must sample blue: {right_t0:?}"
    );
    assert!(
        left_t1[2] > 140 && left_t1[2] > left_t1[0] + 80,
        "t=1.0 (du=0.5) left half must wrap to blue: {left_t1:?}"
    );
    assert!(
        right_t1[0] > 140 && right_t1[0] > right_t1[2] + 80,
        "t=1.0 (du=0.5) right half must wrap to red: {right_t1:?}"
    );

    // 3) Material cache recycles bindings across animated timestamps without unbounded growth.
    for step in 1..=12 {
        let _ = render_at(&mut renderer, Some([0.5, 0.25]), step as f32 * 0.13);
    }
    assert!(
        renderer.materials.len() <= 2,
        "scrolling UV materials must recycle RetiredPool bindings rather than growing MaterialTable (len={})",
        renderer.materials.len()
    );
    assert!(renderer.fault.lock().unwrap().is_none());
}

#[test]
fn wave48_contact_shadow_preserves_zero_and_grounds_low_surfaces_on_gpu() {
    use sha2::{Digest, Sha256};

    let mut renderer = pollster::block_on(SceneRenderer::create_native_offscreen([128, 128]))
        .expect("native offscreen renderer");
    renderer.set_grid(false);
    renderer.set_gizmos(false);
    renderer
        .set_camera(
            &serde_json::json!({
                "projection": "perspective",
                "target": [0.0, 1.2, 0.0],
                "yaw": 0.0,
                "pitch": 0.22,
                "distance": 5.5,
                "ortho_height": 6.0,
                "fov_y": 0.78,
                "near": 0.1,
                "far": 100.0
            })
            .to_string(),
        )
        .unwrap();

    let sha = |frame: &CapturedFrame| -> String { format!("{:x}", Sha256::digest(&frame.rgba)) };
    let pixel_rgb = |frame: &CapturedFrame, x: usize, y: usize| -> [u8; 3] {
        let idx = (y * frame.width as usize + x) * 4;
        [frame.rgba[idx], frame.rgba[idx + 1], frame.rgba[idx + 2]]
    };

    // Vertical pillar spanning y=0.0..2.4 (front face normal n=(0,0,1)) resting on a ground plane at y=0.0 (n=(0,1,0)).
    let pillar: RenderEntity = serde_json::from_value(serde_json::json!({
        "id": "e8480000-0000-4000-8000-000000000010",
        "label": "Pillar",
        "kind": "box",
        "translation": [0.0, 1.2, 0.0],
        "rotation": [0.0, 0.0, 0.0, 1.0],
        "scale": [1.4, 2.4, 1.4],
        "color": [0.85, 0.85, 0.85],
        "roughness": 0.9,
        "metallic": 0.0,
        "role": "object",
        "active": true
    }))
    .unwrap();
    let ground: RenderEntity = serde_json::from_value(serde_json::json!({
        "id": "e8480000-0000-4000-8000-000000000011",
        "label": "Ground",
        "kind": "box",
        "translation": [0.0, -0.5, 0.0],
        "rotation": [0.0, 0.0, 0.0, 1.0],
        "scale": [14.0, 1.0, 14.0],
        "color": [0.7, 0.7, 0.7],
        "roughness": 0.9,
        "metallic": 0.0,
        "role": "object",
        "active": true
    }))
    .unwrap();

    let make_pipe = |contact_shadow: Option<f32>, base_height: f32| -> RenderEntity {
        let mut env = serde_json::json!({
            "light_direction": [0.0, 0.8, 0.6],
            "light_color": [0.0, 0.0, 0.0],
            "ambient": [0.75, 0.75, 0.75],
            "fog_color": [0.05, 0.06, 0.08],
            "clear_color": [0.02, 0.03, 0.04],
            "fog_density": 0.0,
            "shadows": false
        });
        if let Some(cs) = contact_shadow {
            env["contact_shadow"] = serde_json::json!(cs);
        }
        if base_height != 0.0 {
            env["fog"] = serde_json::json!({ "base_height": base_height });
        }
        serde_json::from_value(serde_json::json!({
            "id": "e8480000-0000-4000-8000-000000000001",
            "label": "ContactPipeline",
            "kind": "none",
            "translation": [0.0, 0.0, 0.0],
            "rotation": [0.0, 0.0, 0.0, 1.0],
            "scale": [1.0, 1.0, 1.0],
            "color": [1.0, 1.0, 1.0],
            "role": "object",
            "active": true,
            "render_pipeline": {
                "hdr": "auto",
                "environment": env,
                "post": { "exposure": 1.0, "tone_mapping": "aces" }
            }
        }))
        .unwrap()
    };

    let render = |renderer: &mut SceneRenderer,
                  contact_shadow: Option<f32>,
                  base_height: f32|
     -> CapturedFrame {
        let entities = [
            make_pipe(contact_shadow, base_height),
            pillar.clone(),
            ground.clone(),
        ];
        pollster::block_on(renderer.prepare_scene_render_pipeline(&entities).unwrap()).unwrap();
        renderer.draw_entities(&entities, &[]).unwrap();
        renderer.capture_rgba().unwrap()
    };

    let f_omitted = render(&mut renderer, None, 0.0);
    let f_zero = render(&mut renderer, Some(0.0), 0.0);
    assert_eq!(
        sha(&f_omitted),
        sha(&f_zero),
        "contact_shadow=0.0 must be 100% bit-exact with omitted contact_shadow"
    );

    let f_contact = render(&mut renderer, Some(1.0), 0.0);
    assert_ne!(sha(&f_zero), sha(&f_contact));

    // Scan center column x=64 from bottom up to find pillar base (brightest drop) vs elevated upper pillar (y=36).
    let mut max_base_drop = 0i32;
    for y in 76..118 {
        let off = pixel_rgb(&f_zero, 64, y);
        let on = pixel_rgb(&f_contact, 64, y);
        max_base_drop = max_base_drop.max(i32::from(off[0]) - i32::from(on[0]));
    }
    let upper_off = pixel_rgb(&f_zero, 64, 34);
    let upper_on = pixel_rgb(&f_contact, 64, 34);
    let floor_off = pixel_rgb(&f_zero, 108, 114);
    let floor_on = pixel_rgb(&f_contact, 108, 114);

    assert!(
        upper_off[0] > 100,
        "sanity check: elevated pillar pixel must be lit: {upper_off:?}"
    );
    assert!(
        floor_off[0] > 100,
        "sanity check: open horizontal ground pixel must be lit: {floor_off:?}"
    );
    assert!(
        max_base_drop >= 35,
        "contact_shadow=1.0 must darken low-height pillar base strongly (max_base_drop={max_base_drop})"
    );
    assert_eq!(
        upper_off, upper_on,
        "elevated pillar (>0.9m above ground) must be unaffected by contact_shadow"
    );
    assert_eq!(
        floor_off, floor_on,
        "upward-facing open ground plane (n.y=1) must remain unaffected by contact_shadow"
    );

    // Shifting fog.base_height to 2.0 moves the contact band up to the elevated pillar region!
    let f_raised_base = render(&mut renderer, Some(1.0), 2.0);
    let upper_raised = pixel_rgb(&f_raised_base, 64, 34);
    assert!(
        i32::from(upper_off[0]) - i32::from(upper_raised[0]) >= 35,
        "contact_shadow must track fog.base_height (off={upper_off:?}, raised={upper_raised:?})"
    );

    assert!(renderer.fault.lock().unwrap().is_none());
}

#[test]
fn pr3_batch_cull_back_and_device_limits_selection_cover_native_and_webgl2() {
    let mut opaque_mat = MaterialKey::new(
        [TextureKey::White; 5],
        material::Values::default().parameters(false),
    );
    opaque_mat.parameters[4] = 0; // Opaque
    let mut mask_mat = opaque_mat;
    mask_mat.parameters[4] = 1; // Mask

    let plain = Instance::with_model(Mat4::IDENTITY, [1.0, 1.0, 1.0], 0.5, 0.0);
    assert!(view_pass::batch_cull_back(&opaque_mat, &[plain]));
    assert!(!view_pass::batch_cull_back(&mask_mat, &[plain]));

    let mut double_sided = plain;
    double_sided.material[3] = 1.0;
    assert!(!view_pass::batch_cull_back(
        &opaque_mat,
        &[plain, double_sided]
    ));

    let mirrored = Instance::with_model(
        Mat4::from_scale(Vec3::new(-1.0, 1.0, 1.0)),
        [1.0, 1.0, 1.0],
        0.5,
        0.0,
    );
    assert!(!view_pass::batch_cull_back(&opaque_mat, &[mirrored]));

    let mut fading = plain;
    fading.meta[0] = 0.5;
    assert!(!view_pass::batch_cull_back(&opaque_mat, &[fading]));

    // Native Metal/Vulkan/DX12/WebGPU adapters lift artificial WebGL2 limits.
    let native_adapter = wgpu::Limits::defaults();
    let (native_limits, native_profile) =
        SceneRenderer::select_device_limits(wgpu::Backend::Metal, true, &native_adapter, true);
    assert_eq!(native_profile, "webgpu_native");
    assert!(native_limits.max_storage_buffers_per_shader_stage >= 8);
    assert!(native_limits.max_texture_dimension_2d >= 8192);

    // WebGL2 / GL backends stay on downlevel_webgl2_defaults.
    let gl_adapter = wgpu::Limits::downlevel_webgl2_defaults();
    let (gl_limits, gl_profile) =
        SceneRenderer::select_device_limits(wgpu::Backend::Gl, false, &gl_adapter, false);
    assert_eq!(gl_profile, "downlevel_webgl2");
    assert_eq!(gl_limits.max_storage_buffers_per_shader_stage, 0);
}

#[test]
fn pr3_native_renderer_uses_single_aliased_texture_vram_and_native_limits_on_gpu() {
    let mut renderer = pollster::block_on(SceneRenderer::create_native_offscreen([160, 120]))
        .expect("native offscreen renderer");
    let caps: serde_json::Value = serde_json::from_str(&renderer.capabilities_json()).unwrap();
    assert_eq!(caps["device_limits_profile"], "webgpu_native");
    assert_eq!(caps["hardware_backface_culling"], true);
    assert_eq!(caps["textures"]["view_format_aliasing"], true);
    assert!(
        caps["max_storage_buffers_per_shader_stage"]
            .as_u64()
            .unwrap_or(0)
            >= 8
    );

    // Encode a 64x64 solid RGBA PNG and verify native upload aliases sRGB + linear
    // views onto a single GPU texture (1x mip chain VRAM instead of 2x dual-copy).
    let img = image::RgbaImage::from_pixel(64, 64, image::Rgba([200, 200, 200, 255]));
    let mut png_bytes = Vec::new();
    img.write_to(
        &mut std::io::Cursor::new(&mut png_bytes),
        image::ImageFormat::Png,
    )
    .unwrap();
    let expected_mip_bytes = texture::decode(&png_bytes).unwrap().bytes() as u64;
    let id = "b".repeat(64);
    let report: serde_json::Value =
        serde_json::from_str(&renderer.import_texture(&id, &png_bytes).unwrap()).unwrap();
    assert_eq!(report["gpu_bytes"].as_u64().unwrap(), expected_mip_bytes);
    assert_eq!(
        report["color_space"],
        "sRGB + linear view aliasing (single texture)"
    );
}

#[test]
fn pr6_adapter_fallback_sequence_and_classification_cover_hardware_and_software() {
    let auto_low = SceneRenderer::adapter_request_sequence(wgpu::PowerPreference::LowPower, false);
    assert_eq!(
        auto_low,
        vec![
            (wgpu::PowerPreference::LowPower, false),
            (wgpu::PowerPreference::HighPerformance, false),
            (wgpu::PowerPreference::LowPower, true),
        ]
    );
    let auto_high =
        SceneRenderer::adapter_request_sequence(wgpu::PowerPreference::HighPerformance, false);
    assert_eq!(
        auto_high,
        vec![
            (wgpu::PowerPreference::HighPerformance, false),
            (wgpu::PowerPreference::LowPower, false),
            (wgpu::PowerPreference::LowPower, true),
        ]
    );
    let sw_only =
        SceneRenderer::adapter_request_sequence(wgpu::PowerPreference::HighPerformance, true);
    assert_eq!(sw_only, vec![(wgpu::PowerPreference::LowPower, true)]);

    assert_eq!(
        SceneRenderer::classify_adapter_kind(wgpu::DeviceType::DiscreteGpu, false),
        "hardware"
    );
    assert_eq!(
        SceneRenderer::classify_adapter_kind(wgpu::DeviceType::IntegratedGpu, false),
        "hardware"
    );
    assert_eq!(
        SceneRenderer::classify_adapter_kind(wgpu::DeviceType::Cpu, false),
        "software"
    );
    assert_eq!(
        SceneRenderer::classify_adapter_kind(wgpu::DeviceType::DiscreteGpu, true),
        "software"
    );

    let renderer = pollster::block_on(SceneRenderer::create_native_offscreen([64, 64]))
        .expect("native offscreen renderer");
    assert!(matches!(renderer.adapter_kind(), "hardware" | "software"));
    let caps: serde_json::Value = serde_json::from_str(&renderer.capabilities_json()).unwrap();
    assert_eq!(caps["adapter_kind"], renderer.adapter_kind());
}

#[test]
fn edge_glow_defaults_off_and_scales_grazing_silhouette_when_enabled() {
    use sha2::{Digest, Sha256};
    let mut renderer = pollster::block_on(SceneRenderer::create_native_offscreen([128, 128]))
        .expect("native offscreen renderer");
    renderer.set_grid(false);
    renderer.set_gizmos(false);
    renderer
        .set_camera(
            &serde_json::json!({
                "projection": "perspective",
                "target": [0.0, 0.0, 0.0],
                "yaw": 0.0,
                "pitch": 0.0,
                "distance": 4.2,
                "ortho_height": 6.0,
                "fov_y": 0.78,
                "near": 0.1,
                "far": 100.0
            })
            .to_string(),
        )
        .unwrap();

    let sha = |frame: &CapturedFrame| -> String { format!("{:x}", Sha256::digest(&frame.rgba)) };
    let pixel_rgb = |frame: &CapturedFrame, x: usize, y: usize| -> [u8; 3] {
        let idx = (y * frame.width as usize + x) * 4;
        [frame.rgba[idx], frame.rgba[idx + 1], frame.rgba[idx + 2]]
    };

    let sphere: RenderEntity = serde_json::from_value(serde_json::json!({
        "id": "e8510000-0000-4000-8000-000000000002",
        "label": "Sphere",
        "kind": "sphere",
        "translation": [0.0, 0.0, 0.0],
        "rotation": [0.0, 0.0, 0.0, 1.0],
        "scale": [1.8, 1.8, 1.8],
        "color": [0.16, 0.18, 0.22],
        "roughness": 0.9,
        "metallic": 0.0,
        "role": "object",
        "active": true
    }))
    .unwrap();

    let make_pipe = |edge_glow: Option<f32>| -> RenderEntity {
        let mut env = serde_json::json!({
            "light_direction": [0.0, 0.5, 0.85],
            "light_color": [2.4, 2.3, 2.1],
            "ambient": [0.75, 0.78, 0.82],
            "fog_color": [0.04, 0.05, 0.07],
            "clear_color": [0.02, 0.02, 0.03],
            "fog_density": 0.0,
            "shadows": false
        });
        if let Some(eg) = edge_glow {
            env["edge_glow"] = serde_json::json!(eg);
        }
        serde_json::from_value(serde_json::json!({
            "id": "e8510000-0000-4000-8000-000000000001",
            "label": "EdgeGlowPipeline",
            "kind": "none",
            "translation": [0.0, 0.0, 0.0],
            "rotation": [0.0, 0.0, 0.0, 1.0],
            "scale": [1.0, 1.0, 1.0],
            "color": [1.0, 1.0, 1.0],
            "role": "object",
            "active": true,
            "render_pipeline": {
                "hdr": "auto",
                "environment": env,
                "post": { "exposure": 1.0, "tone_mapping": "aces" }
            }
        }))
        .unwrap()
    };

    let render = |renderer: &mut SceneRenderer, edge_glow: Option<f32>| -> CapturedFrame {
        let entities = [make_pipe(edge_glow), sphere.clone()];
        pollster::block_on(renderer.prepare_scene_render_pipeline(&entities).unwrap()).unwrap();
        renderer.draw_entities(&entities, &[]).unwrap();
        renderer.capture_rgba().unwrap()
    };

    let f_omitted = render(&mut renderer, None);
    let f_zero = render(&mut renderer, Some(0.0));
    assert_eq!(
        sha(&f_omitted),
        sha(&f_zero),
        "edge_glow=0.0 must be 100% bit-exact with omitted edge_glow (default OFF)"
    );

    let f_half = render(&mut renderer, Some(0.5));
    let f_full = render(&mut renderer, Some(1.0));
    assert_ne!(sha(&f_zero), sha(&f_full));

    // Center pixel faces the camera directly (N.V ~= 1), so Fresnel edge_glow must leave it unchanged.
    let center_zero = pixel_rgb(&f_zero, 64, 64);
    let center_full = pixel_rgb(&f_full, 64, 64);
    assert!(
        center_zero[0] > 40,
        "sanity check: sphere center must be visible and lit: {center_zero:?}"
    );
    assert!(
        i32::from(center_full[0]).abs_diff(i32::from(center_zero[0])) <= 1,
        "front-facing center pixel should not wash out under edge_glow (zero={center_zero:?}, full={center_full:?})"
    );

    // Scan horizontal midline y=64 to find the peak grazing silhouette lift.
    let mut peak_x = 0usize;
    let mut max_lift_full = 0i32;
    for x in 10..118usize {
        let z = pixel_rgb(&f_zero, x, 64);
        let f = pixel_rgb(&f_full, x, 64);
        let lift = i32::from(f[0]) - i32::from(z[0]);
        if lift > max_lift_full {
            max_lift_full = lift;
            peak_x = x;
        }
    }
    let lift_half =
        i32::from(pixel_rgb(&f_half, peak_x, 64)[0]) - i32::from(pixel_rgb(&f_zero, peak_x, 64)[0]);
    assert!(
        max_lift_full >= 12,
        "edge_glow=1.0 must visibly brighten grazing silhouette edges (max_lift_full={max_lift_full})"
    );
    assert!(
        lift_half > 0 && lift_half < max_lift_full,
        "edge_glow=0.5 must scale smoothly between 0.0 and 1.0 (lift_half={lift_half}, max_lift_full={max_lift_full})"
    );
    assert!(renderer.fault.lock().unwrap().is_none());
}

#[test]
fn resource_limits_and_lru_texture_eviction_honor_budget_and_active_frame() {
    use std::io::Cursor;

    let mut renderer = pollster::block_on(SceneRenderer::create_native_offscreen([64, 64]))
        .expect("native offscreen renderer");

    // Configure a tight 16 MiB texture cache budget with LRU eviction enabled.
    let mut limits = engine_model::ResourceLimits::for_preset(engine_model::LimitsPreset::Web);
    limits.texture_cache_mb = 16;
    limits.lru_evict_textures = true;
    renderer.set_resource_limits(limits).unwrap();
    let caps: serde_json::Value = serde_json::from_str(&renderer.capabilities_json()).unwrap();
    assert_eq!(caps["textures"]["cache_budget_bytes"], 16 * 1024 * 1024);
    assert_eq!(caps["limits"]["texture_cache_mb"], 16);

    // Build a 1024x1024 solid PNG (~5.33 MiB GPU mip pyramid, or ~10.67 MiB if view-aliasing unsupported).
    let make_1k_png = |r: u8, g: u8, b: u8| -> Vec<u8> {
        let mut rgba = vec![0u8; 1024 * 1024 * 4];
        for px in rgba.as_chunks_mut::<4>().0 {
            px.copy_from_slice(&[r, g, b, 255]);
        }
        let mut buf = Cursor::new(Vec::new());
        image::write_buffer_with_format(
            &mut buf,
            &rgba,
            1024,
            1024,
            image::ExtendedColorType::Rgba8,
            image::ImageFormat::Png,
        )
        .unwrap();
        buf.into_inner()
    };

    let png_a = make_1k_png(200, 40, 40);
    let png_b = make_1k_png(40, 200, 40);
    let png_c = make_1k_png(40, 40, 200);
    let png_d = make_1k_png(200, 200, 40);

    let id_a = format!("{:064x}", 0xA001u64);
    let id_b = format!("{:064x}", 0xA002u64);
    let id_c = format!("{:064x}", 0xA003u64);
    let id_d = format!("{:064x}", 0xA004u64);

    // Load A on frame 1, advance frame with a draw referencing B after loading B,
    // then load C and D across subsequent frames so oldest inactive textures evict automatically.
    renderer
        .import_prepared_texture(&id_a, PreparedTexture::decode(&png_a).unwrap())
        .unwrap();
    renderer.draw_entities(&[], &[]).unwrap();

    renderer
        .import_prepared_texture(&id_b, PreparedTexture::decode(&png_b).unwrap())
        .unwrap();
    renderer.draw_entities(&[], &[]).unwrap();

    renderer
        .import_prepared_texture(&id_c, PreparedTexture::decode(&png_c).unwrap())
        .unwrap();
    renderer.draw_entities(&[], &[]).unwrap();

    renderer
        .import_prepared_texture(&id_d, PreparedTexture::decode(&png_d).unwrap())
        .unwrap();

    let caps_after: serde_json::Value =
        serde_json::from_str(&renderer.capabilities_json()).unwrap();
    assert!(
        caps_after["textures"]["lru_evictions"].as_u64().unwrap() >= 1,
        "LRU texture cache must evict inactive textures when exceeding 16 MiB budget: {caps_after}"
    );
    assert!(
        !renderer.has_render_asset("texture", &id_a).unwrap(),
        "oldest unused texture A should have been evicted first"
    );
    assert!(
        renderer.has_render_asset("texture", &id_d).unwrap(),
        "most recently imported texture D must remain resident"
    );

    // Disabling LRU eviction makes exceeding the 16 MiB budget return an actionable engine.toml error.
    let mut strict = limits;
    strict.lru_evict_textures = false;
    renderer.set_resource_limits(strict).unwrap();
    let mut hit_budget_err = false;
    for i in 0..6u64 {
        let id = format!("{:064x}", 0xB000u64 + i);
        let res = renderer.import_prepared_texture(&id, PreparedTexture::decode(&png_a).unwrap());
        if let Err(err) = res {
            let msg = err.to_string();
            assert!(
                msg.contains("texture_cache_mb") && msg.contains("engine.toml"),
                "budget error must explain how to raise limit in engine.toml, got: {msg}"
            );
            hit_budget_err = true;
            break;
        }
    }
    assert!(
        hit_budget_err,
        "strict non-LRU 16 MiB cache must eventually reject excess textures"
    );
}

#[test]
fn gpu_profiler_and_dynamic_resolution_headless_lifecycle_and_bit_exactness() {
    let mut renderer = pollster::block_on(SceneRenderer::create_native_offscreen([160, 120]))
        .expect("native offscreen renderer");
    renderer.set_grid(false);
    renderer.set_gizmos(false);

    let box_entity: RenderEntity = serde_json::from_value(serde_json::json!({
        "id": "e7990000-0000-4000-8000-000000000001",
        "label": "ProfilerDrsBox",
        "kind": "box",
        "translation": [0.0, 0.0, 0.0],
        "rotation": [0.0, 0.0, 0.0, 1.0],
        "scale": [1.5, 1.5, 1.5],
        "color": [0.8, 0.35, 0.2],
        "role": "prop",
        "active": true
    }))
    .expect("box entity");
    let entities = [box_entity];

    // Baseline frame with DRS disabled: capture hash for bit-exactness check.
    assert_eq!(renderer.dynamic_resolution_scale(), 1.0);
    assert_eq!(renderer.primary_resolution().internal, [160, 120]);
    renderer
        .draw_entities(&entities, &[])
        .expect("draw baseline #1");
    let baseline_a = renderer.capture_rgba().expect("capture baseline #1");

    // Feeding heavy frame times while DRS is disabled must keep scale at 1.0 and output bit-exact.
    for _ in 0..20 {
        assert_eq!(renderer.record_frame_time_ms(33.0), 1.0);
    }
    renderer
        .draw_entities(&entities, &[])
        .expect("draw baseline #2");
    let baseline_b = renderer.capture_rgba().expect("capture baseline #2");
    assert_eq!(
        baseline_a.pixel_sha256(),
        baseline_b.pixel_sha256(),
        "disabled DRS must remain 100% bit-exact"
    );

    // Draw a third frame to ensure double-buffered non-blocking timestamp readback harvests cleanly
    // on adapters that support TIMESTAMP_QUERY, without ever stalling or faulting.
    renderer
        .draw_entities(&entities, &[])
        .expect("draw baseline #3");
    assert!(
        renderer.gpu_failure().is_none(),
        "GpuProfiler must never trigger GPU validation faults: {:?}",
        renderer.gpu_failure()
    );

    let timings = renderer.gpu_pass_timings();
    let caps: serde_json::Value =
        serde_json::from_str(&renderer.capabilities_json()).expect("capabilities JSON");
    assert!(
        caps["gpu_timings_ms"].is_object(),
        "capabilities_json must report gpu_timings_ms"
    );
    assert!(
        caps["dynamic_resolution"].is_object(),
        "capabilities_json must report dynamic_resolution"
    );
    let parsed_timings: crate::GpuPassTimings =
        serde_json::from_value(caps["gpu_timings_ms"].clone()).expect("deserialize gpu_timings_ms");
    assert_eq!(parsed_timings, timings);
    assert!(timings.total_ms.is_finite() && timings.total_ms >= 0.0);
    if timings.supported {
        assert!(
            timings.samples >= 1,
            "supported TIMESTAMP_QUERY adapter should harvest at least one sample after 3 frames: {timings:?}"
        );
    }

    // Opt in to DRS, drive scale down under sustained heavy load, and verify internal resolution shrinks cleanly.
    renderer.set_dynamic_resolution(crate::DynamicResolutionConfig {
        enabled: true,
        min_scale: 0.70,
        max_scale: 1.0,
        target_frame_ms: 14.5,
        step_down: 0.10,
        step_up: 0.05,
        cooldown_frames: 2,
    });
    for _ in 0..10 {
        renderer.record_frame_time_ms(28.0);
    }
    let scaled = renderer.dynamic_resolution_scale();
    assert!(
        (0.70..1.0).contains(&scaled),
        "expected DRS to scale down into [0.70, 1.0), got {scaled}"
    );
    let resolved = renderer.primary_resolution();
    assert!(
        resolved.internal[0] < 160 && resolved.internal[1] < 120,
        "expected scaled internal resolution < [160, 120], got {:?}",
        resolved.internal
    );
    assert_eq!(resolved.viewport, [0, 0, 160, 120]);
    renderer
        .draw_entities(&entities, &[])
        .expect("draw DRS scaled");
    let scaled_capture = renderer.capture_rgba().expect("capture DRS scaled");
    assert_eq!([scaled_capture.width, scaled_capture.height], [160, 120]);
    assert!(
        renderer.gpu_failure().is_none(),
        "DRS draw must produce zero GPU validation faults: {:?}",
        renderer.gpu_failure()
    );

    let caps_drs: serde_json::Value =
        serde_json::from_str(&renderer.capabilities_json()).expect("capabilities JSON with DRS");
    let drs_stats: crate::DynamicResolutionStats =
        serde_json::from_value(caps_drs["dynamic_resolution"].clone())
            .expect("deserialize dynamic_resolution");
    assert!(drs_stats.enabled);
    assert!((drs_stats.current_scale - scaled).abs() < 1e-5);
    assert!(drs_stats.adjustments_down >= 1);

    // Fixed explicit resolution with integer fit must NOT be overridden by DRS.
    pollster::block_on(
        renderer
            .configure_render_pipeline(r#"{"resolution":{"size":[80,60],"fit":"integer"}}"#)
            .expect("stage integer fit"),
    )
    .expect("admit integer fit");
    assert_eq!(renderer.primary_resolution().internal, [80, 60]);

    // Returning to default pipeline and disabling DRS restores exact 1.0x output bit-for-bit.
    pollster::block_on(
        renderer
            .configure_render_pipeline("{}")
            .expect("stage default pipeline"),
    )
    .expect("admit default pipeline");
    renderer.set_dynamic_resolution(crate::DynamicResolutionConfig {
        enabled: false,
        ..Default::default()
    });
    assert_eq!(renderer.dynamic_resolution_scale(), 1.0);
    assert_eq!(renderer.primary_resolution().internal, [160, 120]);
    renderer
        .draw_entities(&entities, &[])
        .expect("draw restored baseline");
    let restored = renderer.capture_rgba().expect("capture restored baseline");
    assert_eq!(
        baseline_a.pixel_sha256(),
        restored.pixel_sha256(),
        "disabling DRS must restore bit-exact baseline output"
    );
}

#[test]
fn surgical_material_key_references_all_texture_slots_and_embedded_meshes() {
    let t_hit = TextureId(7);
    let t_other = TextureId(8);
    let m_hit = MeshId(3);
    let m_other = MeshId(4);

    let base = MaterialKey::DEFAULT;
    assert!(!base.references_texture(t_hit));
    assert!(!base.references_mesh(m_hit));

    // Check every textures[0..5] slot.
    for slot in 0..5 {
        let mut key = base;
        key.textures[slot] = TextureKey::External(t_hit);
        assert!(key.references_texture(t_hit));
        assert!(!key.references_texture(t_other));

        let mut emb = base;
        emb.textures[slot] = TextureKey::Embedded(m_hit, slot as u32);
        assert!(emb.references_mesh(m_hit));
        assert!(!emb.references_mesh(m_other));
        assert!(!emb.references_texture(t_hit));
    }

    // Check every program_textures[0..4] slot.
    for slot in 0..4 {
        let mut key = base;
        key.program_textures[slot] = TextureKey::External(t_hit);
        assert!(key.references_texture(t_hit));
        assert!(!key.references_texture(t_other));
    }

    // Check environment_texture, lightmap_texture, and toon_palette.
    let mut env_key = base;
    env_key.environment_texture = TextureKey::External(t_hit);
    assert!(env_key.references_texture(t_hit));
    assert!(!env_key.references_texture(t_other));

    let mut lm_key = base;
    lm_key.lightmap_texture = TextureKey::External(t_hit);
    assert!(lm_key.references_texture(t_hit));
    assert!(!lm_key.references_texture(t_other));

    let mut toon_key = base;
    toon_key.toon_palette = TextureKey::External(t_hit);
    assert!(toon_key.references_texture(t_hit));
    assert!(!toon_key.references_texture(t_other));
}

#[test]
fn surgical_material_invalidation_retains_unrelated_materials_on_update_remove_and_lru() {
    use std::io::Cursor;

    let mut renderer = pollster::block_on(SceneRenderer::create_native_offscreen([64, 64]))
        .expect("native offscreen renderer");

    let make_png = |w: u32, h: u32, r: u8, g: u8, b: u8| -> Vec<u8> {
        let img = image::RgbaImage::from_pixel(w, h, image::Rgba([r, g, b, 255]));
        let mut buf = Cursor::new(Vec::new());
        img.write_to(&mut buf, image::ImageFormat::Png).unwrap();
        buf.into_inner()
    };

    let tex_color_a = format!("{:064x}", 0x1001u64);
    let tex_color_b = format!("{:064x}", 0x1002u64);
    let tex_normal = format!("{:064x}", 0x1003u64);
    let tex_mr = format!("{:064x}", 0x1004u64);
    let tex_emissive = format!("{:064x}", 0x1005u64);
    let tex_occ = format!("{:064x}", 0x1006u64);
    let tex_env = format!("{:064x}", 0x1007u64);
    let tex_lightmap = format!("{:064x}", 0x1008u64);
    let tex_toon = format!("{:064x}", 0x1009u64);
    let tex_brand_new = format!("{:064x}", 0x100Au64);

    for (id, w, h, rgb) in [
        (&tex_color_a, 8, 8, [220, 40, 40]),
        (&tex_color_b, 8, 8, [40, 220, 40]),
        (&tex_normal, 8, 8, [128, 128, 255]),
        (&tex_mr, 8, 8, [0, 128, 128]),
        (&tex_emissive, 8, 8, [80, 40, 10]),
        (&tex_occ, 8, 8, [200, 200, 200]),
        (&tex_env, 16, 8, [100, 140, 200]), // 2:1 equirectangular
        (&tex_lightmap, 8, 8, [180, 180, 160]),
        (&tex_toon, 2, 2, [240, 200, 120]),
    ] {
        renderer
            .import_texture(id, &make_png(w, h, rgb[0], rgb[1], rgb[2]))
            .unwrap();
    }

    let box_entity = |id: &str, x: f32, color_tex: &str| -> RenderEntity {
        serde_json::from_value(serde_json::json!({
            "id": id,
            "label": id,
            "kind": "box",
            "translation": [x, 0.0, 0.0],
            "rotation": [0.0, 0.0, 0.0, 1.0],
            "scale": [1.0, 1.0, 1.0],
            "color": [1.0, 1.0, 1.0],
            "role": "prop",
            "active": true,
            "color_texture": color_tex,
        }))
        .unwrap()
    };

    let e_a = box_entity("ent_a", -3.0, &tex_color_a);
    let e_b = box_entity("ent_b", -1.5, &tex_color_b);
    let e_pbr: RenderEntity = serde_json::from_value(serde_json::json!({
        "id": "ent_pbr",
        "label": "ent_pbr",
        "kind": "box",
        "translation": [0.0, 0.0, 0.0],
        "rotation": [0.0, 0.0, 0.0, 1.0],
        "scale": [1.0, 1.0, 1.0],
        "color": [1.0, 1.0, 1.0],
        "role": "prop",
        "active": true,
        "color_texture": tex_color_b,
        "material_features": {
            "normal_texture": tex_normal,
            "metallic_roughness_texture": tex_mr,
            "emissive_texture": tex_emissive,
            "occlusion_texture": tex_occ,
        },
        "lightmap": {
            "texture": tex_lightmap,
            "intensity": 1.0
        }
    }))
    .unwrap();
    let e_toon: RenderEntity = serde_json::from_value(serde_json::json!({
        "id": "ent_toon",
        "label": "ent_toon",
        "kind": "box",
        "translation": [1.5, 0.0, 0.0],
        "rotation": [0.0, 0.0, 0.0, 1.0],
        "scale": [1.0, 1.0, 1.0],
        "color": [1.0, 1.0, 1.0],
        "role": "prop",
        "active": true,
        "material_features": {
            "shading": "toon",
            "toon": {
                "thresholds": [0.0, 0.5],
                "palette": tex_toon,
                "row": 0
            }
        }
    }))
    .unwrap();
    let e_env: RenderEntity = serde_json::from_value(serde_json::json!({
        "id": "ent_env",
        "label": "ent_env",
        "kind": "box",
        "translation": [3.0, 0.0, 0.0],
        "rotation": [0.0, 0.0, 0.0, 1.0],
        "scale": [1.0, 1.0, 1.0],
        "color": [1.0, 1.0, 1.0],
        "role": "prop",
        "active": true,
        "environment_lighting": {
            "texture": tex_env,
            "intensity": 1.0
        }
    }))
    .unwrap();

    let scene = vec![
        e_a.clone(),
        e_b.clone(),
        e_pbr.clone(),
        e_toon.clone(),
        e_env.clone(),
    ];
    renderer.draw_entities(&scene, &[]).unwrap();
    let live_count = renderer.materials.len();
    assert!(
        live_count >= 4,
        "expected >= 4 distinct materials admitted, got {live_count}"
    );
    let creations_initial = renderer.material_binding_creations;

    // 1. Inserting a brand-new texture ID must cause ZERO invalidations and ZERO rebuilds.
    renderer
        .import_texture(&tex_brand_new, &make_png(8, 8, 12, 34, 56))
        .unwrap();
    assert_eq!(renderer.materials.len(), live_count);
    assert_eq!(renderer.material_cache_surgical_invalidations, 0);
    assert_eq!(
        renderer.material_cache_retained_on_update,
        live_count as u64
    );
    renderer.draw_entities(&scene, &[]).unwrap();
    assert_eq!(
        renderer.material_binding_creations, creations_initial,
        "brand-new texture upload must not force any material bind-group rebuilds"
    );

    // 2. Replacing tex_color_a invalidates ONLY e_a's material, retaining all others!
    renderer
        .import_texture(&tex_color_a, &make_png(8, 8, 250, 250, 10))
        .unwrap();
    assert_eq!(
        renderer.materials.len(),
        live_count - 1,
        "only the single material referencing tex_color_a should be invalidated"
    );
    assert_eq!(renderer.material_cache_surgical_invalidations, 1);
    renderer.draw_entities(&scene, &[]).unwrap();
    assert_eq!(
        renderer.material_binding_creations,
        creations_initial + 1,
        "only the single invalidated material should recreate its bind group"
    );

    // 3. Replacing lightmap_texture, toon_palette, normal_texture, and environment_texture
    //    must each invalidate their referencing material(s) while retaining unrelated ones.
    for (label, tex_id, w, h, expected_removed) in [
        ("lightmap", &tex_lightmap, 8, 8, 1usize),
        ("toon_palette", &tex_toon, 2, 2, 1usize),
        ("normal", &tex_normal, 8, 8, 1usize),
        ("metallic_roughness", &tex_mr, 8, 8, 1usize),
        ("emissive", &tex_emissive, 8, 8, 1usize),
        ("occlusion", &tex_occ, 8, 8, 1usize),
    ] {
        let before_creations = renderer.material_binding_creations;
        renderer
            .import_texture(tex_id, &make_png(w, h, 99, 111, 222))
            .unwrap();
        assert_eq!(
            renderer.materials.len(),
            live_count - expected_removed,
            "replacing {label} texture should invalidate exactly {expected_removed} material(s)"
        );
        renderer.draw_entities(&scene, &[]).unwrap();
        assert_eq!(
            renderer.material_binding_creations,
            before_creations + expected_removed as u64,
            "replacing {label} texture should rebuild exactly {expected_removed} material(s)"
        );
    }

    // Environment texture is attached to every non-toon scene material via environment::frame.
    // Replacing it must invalidate all environment-bound materials and retain toon (or rebuild cleanly).
    let prev_surgical = renderer.material_cache_surgical_invalidations;
    renderer
        .import_texture(&tex_env, &make_png(16, 8, 60, 80, 120))
        .unwrap();
    assert!(
        renderer.material_cache_surgical_invalidations > prev_surgical,
        "replacing environment texture must surgically invalidate referencing materials"
    );
    renderer.draw_entities(&scene, &[]).unwrap();

    // 4. Removing an unused texture (tex_brand_new) retains 100% of live materials.
    let before_remove_unused = renderer.materials.len();
    let before_remove_creations = renderer.material_binding_creations;
    renderer.remove_texture(&tex_brand_new);
    assert_eq!(renderer.materials.len(), before_remove_unused);
    renderer.draw_entities(&scene, &[]).unwrap();
    assert_eq!(renderer.material_binding_creations, before_remove_creations);

    // 5. Removing tex_color_a surgically invalidates only e_a's material while retaining others.
    let before_remove_a = renderer.materials.len();
    renderer.remove_texture(&tex_color_a);
    assert_eq!(renderer.materials.len(), before_remove_a - 1);

    // 6. Verify capabilities_json()["material_cache"] telemetry.
    let caps: serde_json::Value = serde_json::from_str(&renderer.capabilities_json()).unwrap();
    assert!(
        caps["material_cache"]["surgical_invalidations"]
            .as_u64()
            .unwrap()
            >= 8
    );
    assert!(
        caps["material_cache"]["retained_on_update"]
            .as_u64()
            .unwrap()
            >= live_count as u64
    );
    assert_eq!(
        caps["material_cache"]["active_bindings"].as_u64().unwrap(),
        renderer.materials.len() as u64
    );

    // 7. LRU eviction under a tight 16 MiB budget must retain unrelated active materials.
    let mut lru_renderer = pollster::block_on(SceneRenderer::create_native_offscreen([64, 64]))
        .expect("native offscreen renderer");
    let mut limits = engine_model::ResourceLimits::for_preset(engine_model::LimitsPreset::Web);
    limits.texture_cache_mb = 16;
    limits.lru_evict_textures = true;
    lru_renderer.set_resource_limits(limits).unwrap();

    let big_a = format!("{:064x}", 0x2001u64);
    let big_b = format!("{:064x}", 0x2002u64);
    let big_c = format!("{:064x}", 0x2003u64);
    let big_d = format!("{:064x}", 0x2004u64);
    let small_active = format!("{:064x}", 0x2005u64);

    let png_1k = make_png(1024, 1024, 150, 90, 60);
    lru_renderer
        .import_texture(&small_active, &make_png(8, 8, 50, 200, 120))
        .unwrap();
    lru_renderer.import_texture(&big_a, &png_1k).unwrap();
    // Draw both big_a and small_active on frame 1.
    let active_ent = box_entity("active", 0.0, &small_active);
    let old_ent = box_entity("old_big", 2.0, &big_a);
    lru_renderer
        .draw_entities(&[active_ent.clone(), old_ent], &[])
        .unwrap();

    // Subsequent frames draw ONLY active_ent so small_active stays fresh while big_a ages out.
    lru_renderer.import_texture(&big_b, &png_1k).unwrap();
    lru_renderer
        .draw_entities(std::slice::from_ref(&active_ent), &[])
        .unwrap();
    lru_renderer.import_texture(&big_c, &png_1k).unwrap();
    lru_renderer
        .draw_entities(std::slice::from_ref(&active_ent), &[])
        .unwrap();

    let creations_before_lru = lru_renderer.material_binding_creations;
    lru_renderer.import_texture(&big_d, &png_1k).unwrap();
    assert!(
        lru_renderer.texture_lru_evictions >= 1,
        "expected LRU eviction under 16 MiB budget"
    );
    assert!(
        !lru_renderer.has_render_asset("texture", &big_a).unwrap(),
        "stale big_a should be evicted"
    );
    assert!(
        lru_renderer.materials.len() >= 1,
        "active_ent's material must remain retained across LRU eviction of big_a"
    );
    lru_renderer.draw_entities(&[active_ent], &[]).unwrap();
    assert_eq!(
        lru_renderer.material_binding_creations, creations_before_lru,
        "active material must not rebuild after unrelated texture LRU eviction"
    );
}

#[test]
fn shader_cache_reuses_modules_across_programs_and_msaa_pipelines() {
    use sha2::{Digest, Sha256};
    let mut renderer = pollster::block_on(SceneRenderer::create_native_offscreen([64, 64]))
        .expect("native offscreen renderer");

    let surface_doc = serde_json::to_vec(&serde_json::json!({
        "format": "engine-material-program",
        "version": 1,
        "domain": "surface",
        "label": "Cached Surface Shader",
        "parameters": {"glow": {"type": "float", "default": 0.25}},
        "source": "fn material_effect(input: MaterialInput) -> MaterialOutput { var out = material_default(input); out.emission += vec3<f32>(param_glow()); return out; }"
    }))
    .unwrap();
    let surface_id = format!("{:x}", Sha256::digest(&surface_doc));
    pollster::block_on(
        renderer
            .import_material_program(&surface_id, &surface_doc)
            .unwrap(),
    )
    .unwrap();

    // A single surface program builds LDR/HDR/OIT/sprite/particle/trail pipelines from the same
    // compiled WGSL strings, immediately exercising content-hashed shader module reuse.
    let caps_after_surface: serde_json::Value =
        serde_json::from_str(&renderer.capabilities_json()).unwrap();
    let surface_hits = caps_after_surface["shader_module_cache"]["hits"]
        .as_u64()
        .unwrap();
    let surface_misses = caps_after_surface["shader_module_cache"]["misses"]
        .as_u64()
        .unwrap();
    let surface_entries = caps_after_surface["shader_module_cache"]["entries"]
        .as_u64()
        .unwrap();
    assert!(
        surface_hits > 0 && surface_misses > 0 && surface_entries > 0,
        "expected shader module cache hits/misses/entries after surface program import: {caps_after_surface}"
    );

    // Importing a second distinct surface program asset whose compiled WGSL is identical
    // (different label/default) must hit the shader module cache with zero new misses!
    let surface_doc_dup = serde_json::to_vec(&serde_json::json!({
        "format": "engine-material-program",
        "version": 1,
        "domain": "surface",
        "label": "Cached Surface Shader Variant",
        "parameters": {"glow": {"type": "float", "default": 0.75}},
        "source": "fn material_effect(input: MaterialInput) -> MaterialOutput { var out = material_default(input); out.emission += vec3<f32>(param_glow()); return out; }"
    }))
    .unwrap();
    let surface_dup_id = format!("{:x}", Sha256::digest(&surface_doc_dup));
    assert_ne!(surface_id, surface_dup_id);
    pollster::block_on(
        renderer
            .import_material_program(&surface_dup_id, &surface_doc_dup)
            .unwrap(),
    )
    .unwrap();

    let caps_after_dup: serde_json::Value =
        serde_json::from_str(&renderer.capabilities_json()).unwrap();
    assert_eq!(
        caps_after_dup["shader_module_cache"]["misses"]
            .as_u64()
            .unwrap(),
        surface_misses,
        "identical compiled WGSL must hit ShaderModuleCache without recompiling"
    );
    assert!(
        caps_after_dup["shader_module_cache"]["hits"]
            .as_u64()
            .unwrap()
            > surface_hits,
        "identical compiled WGSL must increment ShaderModuleCache hits"
    );

    // Enabling 4x MSAA lazily compiles scene + custom program MSAA pipelines through the cache.
    let hits_before_msaa = caps_after_dup["shader_module_cache"]["hits"]
        .as_u64()
        .unwrap();
    renderer.ensure_msaa_pipelines(post::Accumulation::Rgba8Unorm);
    let caps_after_msaa: serde_json::Value =
        serde_json::from_str(&renderer.capabilities_json()).unwrap();
    assert!(
        caps_after_msaa["shader_module_cache"]["hits"]
            .as_u64()
            .unwrap()
            > hits_before_msaa,
        "MSAA pipeline preparation must reuse cached shader modules"
    );
}

#[test]
fn material_table_interns_dedups_and_skips_unchanged_steady_state_frames() {
    use std::io::Cursor;

    let mut renderer = pollster::block_on(SceneRenderer::create_native_offscreen([64, 64]))
        .expect("native offscreen renderer");

    let initial_caps: serde_json::Value =
        serde_json::from_str(&renderer.capabilities_json()).unwrap();
    let initial_mt = &initial_caps["material_table"];
    if !renderer.bindless_textures_stats().supported {
        assert_eq!(initial_mt["supported"].as_bool(), Some(false));
        assert_eq!(initial_mt["gpu_bytes"].as_u64(), Some(0));
        assert_eq!(initial_mt["uploads"].as_u64(), Some(0));
        return;
    }
    assert_eq!(initial_mt["supported"].as_bool(), Some(true));
    let capacity = initial_mt["capacity"].as_u64().unwrap();
    assert!(
        capacity > 0 && capacity <= crate::MAX_MATERIAL_TABLE_ENTRIES as u64,
        "unexpected material_table capacity: {initial_mt}"
    );
    assert_eq!(
        initial_mt["gpu_bytes"].as_u64(),
        Some(capacity * std::mem::size_of::<crate::GpuMaterialEntry>() as u64)
    );
    assert_eq!(initial_mt["entries"].as_u64(), Some(0));
    assert_eq!(initial_mt["dedup_hits"].as_u64(), Some(0));
    assert_eq!(initial_mt["uploads"].as_u64(), Some(0));
    assert_eq!(initial_mt["uploaded_bytes"].as_u64(), Some(0));
    assert_eq!(initial_mt["skipped_unchanged_frames"].as_u64(), Some(0));

    let make_png = |r: u8, g: u8, b: u8| -> Vec<u8> {
        let img = image::RgbaImage::from_pixel(8, 8, image::Rgba([r, g, b, 255]));
        let mut buf = Cursor::new(Vec::new());
        img.write_to(&mut buf, image::ImageFormat::Png).unwrap();
        buf.into_inner()
    };

    let tex_a = format!("{:064x}", 0x2001u64);
    let tex_b = format!("{:064x}", 0x2002u64);
    renderer
        .import_texture(&tex_a, &make_png(220, 40, 40))
        .unwrap();
    renderer
        .import_texture(&tex_b, &make_png(40, 220, 40))
        .unwrap();

    // e_a and e_b use distinct color textures (distinct bindless tex_slots[0]) so they occupy
    // distinct GPU material table slots alongside e_emissive (slot 0 fallback + emissive/clearcoat).
    let e_a: RenderEntity = serde_json::from_value(serde_json::json!({
        "id": "mt_ent_a",
        "label": "mt_ent_a",
        "kind": "box",
        "translation": [-2.0, 0.0, 0.0],
        "rotation": [0.0, 0.0, 0.0, 1.0],
        "scale": [1.0, 1.0, 1.0],
        "color": [1.0, 1.0, 1.0],
        "role": "prop",
        "active": true,
        "color_texture": tex_a,
    }))
    .unwrap();
    let e_b: RenderEntity = serde_json::from_value(serde_json::json!({
        "id": "mt_ent_b",
        "label": "mt_ent_b",
        "kind": "box",
        "translation": [0.0, 0.0, 0.0],
        "rotation": [0.0, 0.0, 0.0, 1.0],
        "scale": [1.0, 1.0, 1.0],
        "color": [1.0, 1.0, 1.0],
        "role": "prop",
        "active": true,
        "color_texture": tex_b,
    }))
    .unwrap();
    let e_emissive: RenderEntity = serde_json::from_value(serde_json::json!({
        "id": "mt_ent_emissive",
        "label": "mt_ent_emissive",
        "kind": "box",
        "translation": [2.0, 0.0, 0.0],
        "rotation": [0.0, 0.0, 0.0, 1.0],
        "scale": [1.0, 1.0, 1.0],
        "color": [1.0, 1.0, 1.0],
        "role": "prop",
        "active": true,
        "material_features": {
            "emissive": [1.0, 0.5, 0.25],
            "clearcoat": 0.75,
            "clearcoat_roughness": 0.15
        }
    }))
    .unwrap();

    let entry_bytes = std::mem::size_of::<crate::GpuMaterialEntry>() as u64;

    // Frame 1: 3 distinct bindless materials intern into 3 unique GPU slots, coalesced into a
    // single contiguous write_buffer upload.
    let scene = vec![e_a.clone(), e_b.clone(), e_emissive.clone()];
    renderer.draw_entities(&scene, &[]).unwrap();

    let caps_f1: serde_json::Value = serde_json::from_str(&renderer.capabilities_json()).unwrap();
    let mt_f1 = &caps_f1["material_table"];
    assert_eq!(mt_f1["supported"].as_bool(), Some(true));
    assert_eq!(mt_f1["entries"].as_u64(), Some(3), "frame 1: {mt_f1}");
    assert_eq!(mt_f1["dedup_hits"].as_u64(), Some(0), "frame 1: {mt_f1}");
    assert_eq!(mt_f1["uploads"].as_u64(), Some(1), "frame 1: {mt_f1}");
    assert_eq!(
        mt_f1["uploaded_bytes"].as_u64(),
        Some(3 * entry_bytes),
        "frame 1: {mt_f1}"
    );
    assert_eq!(
        mt_f1["skipped_unchanged_frames"].as_u64(),
        Some(0),
        "frame 1: {mt_f1}"
    );

    // Frames 2 & 3 (unchanged steady state): 0 additional uploads and 0 bytes uploaded.
    renderer.draw_entities(&scene, &[]).unwrap();
    renderer.draw_entities(&scene, &[]).unwrap();

    let caps_f3: serde_json::Value = serde_json::from_str(&renderer.capabilities_json()).unwrap();
    let mt_f3 = &caps_f3["material_table"];
    assert_eq!(mt_f3["entries"].as_u64(), Some(3));
    assert_eq!(mt_f3["dedup_hits"].as_u64(), Some(0));
    assert_eq!(mt_f3["uploads"].as_u64(), Some(1));
    assert_eq!(mt_f3["uploaded_bytes"].as_u64(), Some(3 * entry_bytes));
    assert_eq!(mt_f3["skipped_unchanged_frames"].as_u64(), Some(2));

    // Retiring e_a from the live view and re-admitting it hits the GPU material table dedup
    // cache without issuing any GPU upload.
    renderer
        .draw_entities(&[e_b.clone(), e_emissive.clone()], &[])
        .unwrap();
    renderer.draw_entities(&scene, &[]).unwrap();
    let stats_after_dedup = renderer.material_table_stats();
    assert_eq!(stats_after_dedup.entries, 3);
    assert_eq!(stats_after_dedup.dedup_hits, 1);
    assert_eq!(stats_after_dedup.uploads, 1);
    assert_eq!(stats_after_dedup.uploaded_bytes, 3 * entry_bytes);
    assert_eq!(stats_after_dedup.skipped_unchanged_frames, 4);

    // Frame 6: adding a 4th entity with new sheen parameters uploads ONLY the 1 new slot.
    let e_sheen: RenderEntity = serde_json::from_value(serde_json::json!({
        "id": "mt_ent_sheen",
        "label": "mt_ent_sheen",
        "kind": "box",
        "translation": [4.0, 0.0, 0.0],
        "rotation": [0.0, 0.0, 0.0, 1.0],
        "scale": [1.0, 1.0, 1.0],
        "color": [1.0, 1.0, 1.0],
        "role": "prop",
        "active": true,
        "material_features": {
            "sheen": 0.8,
            "sheen_roughness": 0.3
        }
    }))
    .unwrap();
    let scene_extended = vec![e_a, e_b, e_emissive, e_sheen];
    renderer.draw_entities(&scene_extended, &[]).unwrap();

    let caps_f6: serde_json::Value = serde_json::from_str(&renderer.capabilities_json()).unwrap();
    let mt_f6 = &caps_f6["material_table"];
    assert_eq!(mt_f6["entries"].as_u64(), Some(4), "frame 6: {mt_f6}");
    assert_eq!(mt_f6["uploads"].as_u64(), Some(2), "frame 6: {mt_f6}");
    assert_eq!(
        mt_f6["uploaded_bytes"].as_u64(),
        Some(4 * entry_bytes),
        "frame 6: {mt_f6}"
    );
    assert_eq!(mt_f6["skipped_unchanged_frames"].as_u64(), Some(4));

    // Frame 7 (steady state with 4 entities): skips upload again and matches Rust stats API.
    renderer.draw_entities(&scene_extended, &[]).unwrap();
    let stats = renderer.material_table_stats();
    assert!(stats.supported);
    assert_eq!(stats.entries, 4);
    assert_eq!(stats.dedup_hits, 1);
    assert_eq!(stats.uploads, 2);
    assert_eq!(stats.uploaded_bytes, 4 * entry_bytes);
    assert_eq!(stats.skipped_unchanged_frames, 5);
    assert_eq!(stats.gpu_bytes, stats.capacity * entry_bytes as usize);
}

#[test]
fn z_prepass_matches_standard_opaque_render_bit_for_bit() {
    let mut renderer = pollster::block_on(SceneRenderer::create_native_offscreen([128, 128]))
        .expect("native offscreen renderer");
    renderer.set_grid(false);
    renderer.set_gizmos(false);
    renderer
        .set_camera(
            &serde_json::json!({
                "projection": "perspective",
                "target": [0.0, 0.4, 0.0],
                "yaw": 0.25,
                "pitch": 0.22,
                "distance": 6.5,
                "ortho_height": 6.0,
                "fov_y": 0.78,
                "near": 0.1,
                "far": 100.0
            })
            .to_string(),
        )
        .unwrap();

    assert!(
        !renderer.depth_prepass_enabled(),
        "depth pre-pass must default to false"
    );
    let initial_caps: serde_json::Value =
        serde_json::from_str(&renderer.capabilities_json()).unwrap();
    assert_eq!(initial_caps["z_prepass"]["enabled"], false);
    assert_eq!(initial_caps["z_prepass"]["frames"], 0);
    assert_eq!(initial_caps["z_prepass"]["draws"], 0);

    let make_obj = |id: &str, kind: &str, pos: [f32; 3], scale: [f32; 3], color: [f32; 3]| {
        serde_json::from_value::<RenderEntity>(serde_json::json!({
            "id": id,
            "label": kind,
            "kind": kind,
            "translation": pos,
            "rotation": [0.0, 0.0, 0.0, 1.0],
            "scale": scale,
            "color": color,
            "roughness": 0.45,
            "metallic": 0.15,
            "role": "object",
            "active": true
        }))
        .unwrap()
    };

    let entities = vec![
        make_obj(
            "e8900000-0000-4000-8000-000000000001",
            "box",
            [0.0, -0.5, 0.0],
            [12.0, 1.0, 12.0],
            [0.55, 0.58, 0.62],
        ),
        make_obj(
            "e8900000-0000-4000-8000-000000000002",
            "box",
            [0.0, 1.2, -2.5],
            [7.0, 4.0, 0.6],
            [0.2, 0.35, 0.85],
        ),
        make_obj(
            "e8900000-0000-4000-8000-000000000003",
            "sphere",
            [-0.4, 0.9, -0.5],
            [1.6, 1.6, 1.6],
            [0.2, 0.78, 0.32],
        ),
        make_obj(
            "e8900000-0000-4000-8000-000000000004",
            "box",
            [0.35, 0.8, 1.2],
            [1.5, 1.6, 1.2],
            [0.88, 0.22, 0.18],
        ),
    ];

    renderer.draw_entities(&entities, &[]).unwrap();
    let baseline = renderer.capture_rgba().unwrap();

    renderer.set_depth_prepass_enabled(true);
    assert!(renderer.depth_prepass_enabled());
    renderer.draw_entities(&entities, &[]).unwrap();
    let with_zprepass_frame1 = renderer.capture_rgba().unwrap();
    // Second frame exercises cached RenderBundle replay for both DepthPrepass and ColorDepthEqual.
    renderer.draw_entities(&entities, &[]).unwrap();
    let with_zprepass_frame2 = renderer.capture_rgba().unwrap();

    assert_eq!(baseline.rgba.len(), with_zprepass_frame1.rgba.len());
    let max_diff_1 = baseline
        .rgba
        .iter()
        .zip(&with_zprepass_frame1.rgba)
        .map(|(a, b)| a.abs_diff(*b))
        .max()
        .unwrap_or(0);
    let max_diff_2 = baseline
        .rgba
        .iter()
        .zip(&with_zprepass_frame2.rgba)
        .map(|(a, b)| a.abs_diff(*b))
        .max()
        .unwrap_or(0);
    assert!(
        max_diff_1 <= 1,
        "z-prepass frame 1 must match standard opaque render within <= 1 LSB (max_diff={max_diff_1})"
    );
    assert!(
        max_diff_2 <= 1,
        "z-prepass frame 2 must match standard opaque render within <= 1 LSB (max_diff={max_diff_2})"
    );

    let caps: serde_json::Value = serde_json::from_str(&renderer.capabilities_json()).unwrap();
    assert_eq!(caps["z_prepass"]["enabled"], true);
    assert!(
        caps["z_prepass"]["frames"].as_u64().unwrap() >= 2,
        "expected z_prepass.frames >= 2, got {}",
        caps["z_prepass"]
    );
    assert!(
        caps["z_prepass"]["draws"].as_u64().unwrap() >= 2,
        "expected z_prepass.draws >= 2, got {}",
        caps["z_prepass"]
    );
    assert!(renderer.fault.lock().unwrap().is_none());
}

#[test]
fn hi_z_pyramid_and_gpu_occlusion_culling_builds_and_renders_cleanly() {
    let mut renderer = pollster::block_on(SceneRenderer::create_native_offscreen([128, 128]))
        .expect("native offscreen renderer");
    renderer.set_grid(false);
    renderer.set_gizmos(false);
    renderer
        .set_camera(
            &serde_json::json!({
                "projection": "perspective",
                "target": [0.0, 0.0, 0.0],
                "yaw": 0.0,
                "pitch": 0.0,
                "distance": 5.5,
                "ortho_height": 6.0,
                "fov_y": 0.78,
                "near": 0.1,
                "far": 100.0
            })
            .to_string(),
        )
        .unwrap();

    assert!(
        !renderer.hi_z_occlusion_enabled(),
        "Hi-Z occlusion culling must default to false"
    );
    let initial_caps: serde_json::Value =
        serde_json::from_str(&renderer.capabilities_json()).unwrap();
    assert_eq!(initial_caps["hi_z_occlusion"]["enabled"], false);
    assert_eq!(initial_caps["hi_z_occlusion"]["pyramid_ready"], false);
    assert_eq!(initial_caps["hi_z_occlusion"]["frames_built"], 0);

    let make_box = |id: &str, label: &str, pos: [f32; 3], scale: [f32; 3], color: [f32; 3]| {
        serde_json::from_value::<RenderEntity>(serde_json::json!({
            "id": id,
            "label": label,
            "kind": "box",
            "translation": pos,
            "rotation": [0.0, 0.0, 0.0, 1.0],
            "scale": scale,
            "color": color,
            "roughness": 0.5,
            "metallic": 0.0,
            "role": "object",
            "active": true
        }))
        .unwrap()
    };

    // Large wall occluder at z=0, hidden box strictly behind it at z=-3, visible box in front at z=+1.8.
    let entities = vec![
        make_box(
            "e8910000-0000-4000-8000-000000000001",
            "OccluderWall",
            [0.0, 0.0, 0.0],
            [8.0, 8.0, 0.4],
            [0.45, 0.48, 0.52],
        ),
        make_box(
            "e8910000-0000-4000-8000-000000000002",
            "HiddenBoxBehindWall",
            [0.0, 0.0, -3.0],
            [1.6, 1.6, 1.6],
            [0.95, 0.1, 0.95],
        ),
        make_box(
            "e8910000-0000-4000-8000-000000000003",
            "VisibleFrontBox",
            [0.0, 0.0, 1.8],
            [1.2, 1.2, 1.2],
            [0.15, 0.85, 0.25],
        ),
    ];

    renderer.draw_entities(&entities, &[]).unwrap();
    let baseline = renderer.capture_rgba().unwrap();

    // Verify visible green box is clearly rendered at the center pixel of baseline.
    let center_idx = (64 * 128 + 64) * 4;
    assert!(
        baseline.rgba[center_idx + 1] > baseline.rgba[center_idx] + 40
            && baseline.rgba[center_idx + 1] > baseline.rgba[center_idx + 2] + 40,
        "center pixel must show the visible front green box: {:?}",
        &baseline.rgba[center_idx..center_idx + 4]
    );

    renderer.set_gpu_culling_enabled(true);
    renderer.set_hi_z_occlusion_enabled(true);

    // Render 3 frames: frame 0 builds pyramid, frames 1..2 execute GPU Hi-Z occlusion culling.
    renderer.draw_entities(&entities, &[]).unwrap();
    renderer.draw_entities(&entities, &[]).unwrap();
    renderer.draw_entities(&entities, &[]).unwrap();
    let with_hiz = renderer.capture_rgba().unwrap();

    let caps: serde_json::Value = serde_json::from_str(&renderer.capabilities_json()).unwrap();
    if renderer.gpu_culling_supported() {
        assert!(renderer.hi_z_occlusion_enabled());
        assert_eq!(caps["hi_z_occlusion"]["supported"], true);
        assert_eq!(caps["hi_z_occlusion"]["enabled"], true);
        assert_eq!(caps["hi_z_occlusion"]["pyramid_ready"], true);
        assert_eq!(caps["hi_z_occlusion"]["pyramid_mips"], 8);
        assert!(
            caps["hi_z_occlusion"]["frames_built"].as_u64().unwrap() >= 3,
            "expected hi_z_occlusion.frames_built >= 3, got {}",
            caps["hi_z_occlusion"]
        );
        assert!(
            renderer.gpu_cull_dispatches() >= 1,
            "GPU occlusion cull compute pass must have dispatched after Hi-Z pyramid became ready"
        );
    }

    let max_diff = baseline
        .rgba
        .iter()
        .zip(&with_hiz.rgba)
        .map(|(a, b)| a.abs_diff(*b))
        .max()
        .unwrap_or(0);
    assert!(
        max_diff <= 1,
        "Hi-Z occlusion culling must render visible front box and wall identically (max_diff={max_diff})"
    );

    // Also exercise odd-dimension depth pyramid generation (127x95 -> 7 mips) cleanly,
    // and verify Z-prepass + Hi-Z occlusion culling compose cleanly together.
    renderer.resize(127, 95).unwrap();
    renderer.set_depth_prepass_enabled(true);
    renderer.draw_entities(&entities, &[]).unwrap();
    renderer.draw_entities(&entities, &[]).unwrap();
    let odd_caps: serde_json::Value = serde_json::from_str(&renderer.capabilities_json()).unwrap();
    if renderer.gpu_culling_supported() {
        assert_eq!(odd_caps["hi_z_occlusion"]["pyramid_ready"], true);
        assert_eq!(odd_caps["hi_z_occlusion"]["pyramid_mips"], 7);
    }
    assert!(odd_caps["z_prepass"]["frames"].as_u64().unwrap() >= 2);

    assert!(renderer.fault.lock().unwrap().is_none());
}

#[test]
fn tiled_forward_plus_40_lights_renders_and_matches_forward_path() {
    let mut renderer = pollster::block_on(SceneRenderer::create_native_offscreen([256, 192]))
        .expect("native offscreen renderer");
    renderer.set_grid(false);
    renderer.set_gizmos(false);
    renderer
        .set_camera(
            r#"{"projection":"perspective","target":[0,0,0],"yaw":0,"pitch":0.85,"distance":24,"ortho_height":22,"fov_y":0.7853982,"near":0.1,"far":200}"#,
        )
        .expect("set camera");

    let initial_stats = renderer.tiled_lighting_stats();
    assert!(
        initial_stats.supported,
        "native desktop adapter must support Tiled Forward+ compute light culling"
    );
    assert!(!initial_stats.enabled);
    assert_eq!(initial_stats.max_lights, 256);
    assert_eq!(initial_stats.tile_size, 16);
    assert_eq!(initial_stats.max_lights_per_tile, 32);

    let pipe: RenderEntity = serde_json::from_value(serde_json::json!({
        "id": "f0000000-0000-4000-8000-000000000001",
        "label": "TiledLightingPipeline",
        "kind": "none",
        "translation": [0.0, 0.0, 0.0],
        "rotation": [0.0, 0.0, 0.0, 1.0],
        "scale": [1.0, 1.0, 1.0],
        "color": [1.0, 1.0, 1.0],
        "role": "object",
        "active": true,
        "render_pipeline": {
            "hdr": "auto",
            "environment": {
                "light_direction": [0.0, 1.0, 0.0],
                "light_color": [0.0, 0.0, 0.0],
                "ambient": [0.0, 0.0, 0.0],
                "clear_color": [0.0, 0.0, 0.0],
                "fog_density": 0.0,
                "shadows": false
            }
        }
    }))
    .unwrap();

    let floor: RenderEntity = serde_json::from_value(serde_json::json!({
        "id": "f0000000-0000-4000-8000-000000000002",
        "label": "TiledFloor",
        "kind": "box",
        "translation": [0.0, -0.5, 0.0],
        "rotation": [0.0, 0.0, 0.0, 1.0],
        "scale": [28.0, 1.0, 28.0],
        "color": [0.9, 0.9, 0.9],
        "roughness": 0.8,
        "metallic": 0.0,
        "role": "object",
        "active": true
    }))
    .unwrap();

    let make_point_light =
        |idx: usize, pos: [f32; 3], color: [f32; 3], intensity: f32, range: f32| -> RenderEntity {
            serde_json::from_value(serde_json::json!({
                "id": format!("f1000000-0000-4000-8000-{idx:012}"),
                "label": format!("TiledPoint{idx}"),
                "kind": "none",
                "translation": pos,
                "rotation": [0.0, 0.0, 0.0, 1.0],
                "scale": [1.0, 1.0, 1.0],
                "color": [1.0, 1.0, 1.0],
                "role": "object",
                "active": true,
                "light": {
                    "kind": "point",
                    "color": color,
                    "intensity": intensity,
                    "range": range,
                    "cast_shadows": false
                }
            }))
            .unwrap()
        };

    // Part 1: 40 simultaneous point lights laid out in an 8x5 grid across the floor.
    let mut scene_40 = vec![pipe.clone(), floor.clone()];
    for row in 0..5usize {
        for col in 0..8usize {
            let idx = row * 8 + col;
            let x = -8.75 + col as f32 * 2.5;
            let z = -5.0 + row as f32 * 2.5;
            let color = match idx % 3 {
                0 => [1.0, 0.45, 0.25],
                1 => [0.35, 1.0, 0.55],
                _ => [0.35, 0.65, 1.0],
            };
            scene_40.push(make_point_light(idx, [x, 1.1, z], color, 8.0, 4.0));
        }
    }

    // Standard forward path must still reject 40 lights (16-light WebGL2 UBO cap).
    pollster::block_on(renderer.prepare_scene_render_pipeline(&scene_40).unwrap()).unwrap();
    assert!(
        renderer.draw_entities(&scene_40, &[]).is_err(),
        "standard forward path must reject 40 local lights when tiled lighting is disabled"
    );

    // Enable Tiled Forward+ and render all 40 lights.
    renderer.set_tiled_lighting_enabled(true);
    assert!(renderer.tiled_lighting_enabled());
    renderer
        .draw_entities(&scene_40, &[])
        .expect("tiled Forward+ must render 40 simultaneous point lights");
    let frame_40 = renderer.capture_rgba().expect("capture 40-light frame");
    assert!(
        renderer.gpu_failure().is_none(),
        "expected zero GPU validation faults under Tiled Forward+"
    );

    let stats_40 = renderer.tiled_lighting_stats();
    assert!(stats_40.supported);
    assert!(stats_40.enabled);
    assert_eq!(stats_40.max_lights, 256);
    assert_eq!(stats_40.active_lights, 40);
    assert_eq!(stats_40.tile_size, 16);
    assert_eq!(stats_40.tiles_x, 16); // 256 / 16
    assert_eq!(stats_40.tiles_y, 12); // 192 / 16
    assert_eq!(stats_40.max_lights_per_tile, 32);
    assert!(stats_40.dispatches >= 1);

    let caps: serde_json::Value = serde_json::from_str(&renderer.capabilities_json()).unwrap();
    assert_eq!(caps["tiled_lighting"]["supported"], true);
    assert_eq!(caps["tiled_lighting"]["enabled"], true);
    assert_eq!(caps["tiled_lighting"]["max_lights"], 256);
    assert_eq!(caps["tiled_lighting"]["active_lights"], 40);
    assert_eq!(caps["tiled_lighting"]["tile_size"], 16);
    assert_eq!(caps["tiled_lighting"]["tiles_x"], 16);
    assert_eq!(caps["tiled_lighting"]["tiles_y"], 12);
    assert_eq!(caps["tiled_lighting"]["max_lights_per_tile"], 32);
    assert!(caps["tiled_lighting"]["dispatches"].as_u64().unwrap() >= 1);

    // Verify lit pixels across all 4 quadrants of the viewport (proving lights past index 16 illuminate).
    let w = frame_40.width as usize;
    let h = frame_40.height as usize;
    let mut quadrant_lit = [0usize; 4];
    for y in 0..h {
        for x in 0..w {
            let off = (y * w + x) * 4;
            let peak = frame_40.rgba[off]
                .max(frame_40.rgba[off + 1])
                .max(frame_40.rgba[off + 2]);
            if peak > 25 {
                let q = usize::from(x >= w / 2) + usize::from(y >= h / 2) * 2;
                quadrant_lit[q] += 1;
            }
        }
    }
    for (q, &lit) in quadrant_lit.iter().enumerate() {
        assert!(
            lit > 200,
            "quadrant {q} should have substantial lit pixels from 40-light grid, got {lit}"
        );
    }

    // Part 2: Visual parity check — compare a 6-light scene between Standard Forward and Tiled Forward+.
    let sphere_center: RenderEntity = serde_json::from_value(serde_json::json!({
        "id": "f0000000-0000-4000-8000-000000000003",
        "label": "ParitySphere",
        "kind": "sphere",
        "translation": [0.0, 1.0, 0.0],
        "rotation": [0.0, 0.0, 0.0, 1.0],
        "scale": [2.2, 2.2, 2.2],
        "color": [0.85, 0.85, 0.85],
        "roughness": 0.45,
        "metallic": 0.15,
        "role": "object",
        "active": true
    }))
    .unwrap();
    let scene_6 = vec![
        pipe.clone(),
        floor.clone(),
        sphere_center,
        make_point_light(0, [-4.5, 2.0, -2.5], [1.0, 0.3, 0.2], 24.0, 10.0),
        make_point_light(1, [4.5, 2.0, -2.5], [0.2, 1.0, 0.35], 24.0, 10.0),
        make_point_light(2, [-4.5, 2.0, 2.5], [0.25, 0.45, 1.0], 24.0, 10.0),
        make_point_light(3, [4.5, 2.0, 2.5], [1.0, 0.85, 0.25], 24.0, 10.0),
        make_point_light(4, [0.0, 3.5, 0.0], [0.95, 0.4, 1.0], 18.0, 9.0),
        make_point_light(5, [0.0, 1.5, 4.0], [0.3, 0.95, 0.95], 20.0, 9.0),
    ];

    renderer.set_tiled_lighting_enabled(false);
    assert!(!renderer.tiled_lighting_enabled());
    renderer
        .draw_entities(&scene_6, &[])
        .expect("standard forward 6-light render");
    let frame_forward = renderer
        .capture_rgba()
        .expect("capture forward 6-light frame");

    renderer.set_tiled_lighting_enabled(true);
    assert!(renderer.tiled_lighting_enabled());
    renderer
        .draw_entities(&scene_6, &[])
        .expect("tiled forward+ 6-light render");
    let frame_tiled = renderer
        .capture_rgba()
        .expect("capture tiled 6-light frame");

    assert_eq!(frame_forward.rgba.len(), frame_tiled.rgba.len());
    let mut max_diff = 0u8;
    let mut lit_pixels_6 = 0usize;
    for (idx, (&a, &b)) in frame_forward
        .rgba
        .iter()
        .zip(frame_tiled.rgba.iter())
        .enumerate()
    {
        let diff = a.abs_diff(b);
        if diff > max_diff {
            max_diff = diff;
        }
        if idx % 4 != 3 && a > 25 {
            lit_pixels_6 += 1;
        }
    }
    assert!(
        lit_pixels_6 > 1000,
        "6-light parity scene must contain substantial lit pixels, got {lit_pixels_6}"
    );
    assert!(
        max_diff <= 2,
        "Tiled Forward+ must match standard forward path within <= 2 LSB, observed max channel diff = {max_diff}"
    );

    // Part 3: Drawing 0 lights under Tiled Forward+ cleanly clears tile lists (no stale lights).
    let scene_0 = vec![pipe, floor];
    renderer
        .draw_entities(&scene_0, &[])
        .expect("tiled forward+ 0-light render");
    let frame_0 = renderer.capture_rgba().expect("capture 0-light frame");
    assert_eq!(renderer.tiled_lighting_stats().active_lights, 0);
    let max_rgb_0 = frame_0
        .rgba
        .as_chunks::<4>()
        .0
        .iter()
        .map(|px| px[0].max(px[1]).max(px[2]))
        .max()
        .unwrap_or(0);
    assert_eq!(
        max_rgb_0, 0,
        "0-light tiled frame must clear tile lists completely, got max rgb {max_rgb_0}"
    );
}

#[test]
fn gpu_mipmaps_generate_srgb_and_odd_dimension_pyramids_cleanly() {
    let mut renderer = pollster::block_on(SceneRenderer::create_native_offscreen([128, 128]))
        .expect("native offscreen renderer");
    renderer.set_grid(false);
    renderer.set_gizmos(false);
    renderer
        .set_camera(
            &serde_json::json!({
                "projection": "perspective",
                "target": [0.0, 0.0, 0.0],
                "yaw": 0.0,
                "pitch": 0.15,
                "distance": 4.2,
                "ortho_height": 4.0,
                "fov_y": 0.78,
                "near": 0.1,
                "far": 100.0
            })
            .to_string(),
        )
        .unwrap();

    let encode_png = |width: u32, height: u32, rgba: &[u8]| -> Vec<u8> {
        let mut buf = std::io::Cursor::new(Vec::new());
        image::write_buffer_with_format(
            &mut buf,
            rgba,
            width,
            height,
            image::ExtendedColorType::Rgba8,
            image::ImageFormat::Png,
        )
        .unwrap();
        buf.into_inner()
    };

    // 1. 256x256 sRGB high-contrast checkerboard (9 mips total => 8 generated on GPU).
    let mut checker_rgba = vec![0u8; 256 * 256 * 4];
    for y in 0..256usize {
        for x in 0..256usize {
            let idx = (y * 256 + x) * 4;
            let light = ((x / 16) + (y / 16)) % 2 == 0;
            let px = if light {
                [235, 220, 180, 255]
            } else {
                [30, 80, 175, 255]
            };
            checker_rgba[idx..idx + 4].copy_from_slice(&px);
        }
    }
    let checker_png = encode_png(256, 256, &checker_rgba);

    // 2. Odd non-power-of-two 129x97 gradient texture (8 mips total => 7 generated on GPU).
    let mut odd_rgba = vec![0u8; 129 * 97 * 4];
    for y in 0..97usize {
        for x in 0..129usize {
            let idx = (y * 129 + x) * 4;
            odd_rgba[idx] = ((x * 255) / 128) as u8;
            odd_rgba[idx + 1] = ((y * 255) / 96) as u8;
            odd_rgba[idx + 2] = 180;
            odd_rgba[idx + 3] = 255;
        }
    }
    let odd_png = encode_png(129, 97, &odd_rgba);

    // Verify decode_base_only skips CPU pyramid generation while preserving full mip_levels metadata.
    let prep_checker = PreparedTexture::decode_base_only(&checker_png).unwrap();
    assert_eq!(prep_checker.rgba().0, 256);
    assert_eq!(prep_checker.rgba().1, 256);
    assert_eq!(prep_checker.rgba().2.len(), 256 * 256 * 4);
    let prep_odd = PreparedTexture::decode_base_only(&odd_png).unwrap();
    assert_eq!(prep_odd.rgba().0, 129);
    assert_eq!(prep_odd.rgba().1, 97);

    let initial_caps: serde_json::Value =
        serde_json::from_str(&renderer.capabilities_json()).unwrap();
    assert_eq!(initial_caps["gpu_mipmaps"]["supported"], true);
    assert_eq!(initial_caps["gpu_mipmaps"]["generated_textures"], 0);
    assert_eq!(initial_caps["gpu_mipmaps"]["generated_mips"], 0);

    let checker_id = format!("{:064x}", 0xC001u64);
    let odd_id = format!("{:064x}", 0xC002u64);
    let cpu_id = format!("{:064x}", 0xC003u64);

    let checker_meta: serde_json::Value = serde_json::from_str(
        &renderer
            .import_prepared_texture(&checker_id, prep_checker)
            .expect("import base-only 256x256 checkerboard"),
    )
    .unwrap();
    assert_eq!(checker_meta["mip_levels"], 9);

    let odd_meta: serde_json::Value = serde_json::from_str(
        &renderer
            .import_prepared_texture(&odd_id, prep_odd)
            .expect("import base-only odd 129x97 texture"),
    )
    .unwrap();
    assert_eq!(odd_meta["mip_levels"], 8);

    // Backwards compatibility: PreparedTexture::decode (CPU mips) must NOT trigger GPU mipmap generation.
    let before_cpu_stats = renderer.gpu_mipmap_stats();
    renderer
        .import_prepared_texture(&cpu_id, PreparedTexture::decode(&odd_png).unwrap())
        .expect("import full CPU-mipmapped texture");
    assert_eq!(
        renderer.gpu_mipmap_stats(),
        before_cpu_stats,
        "PreparedTexture::decode must keep CPU mip chain without invoking GpuMipmapGenerator"
    );

    // Render both GPU-mipmapped textures onto 3D boxes and verify clean non-black output & 0 faults.
    let make_textured_box = |id: &str, pos: [f32; 3], scale: [f32; 3], tex: &str| {
        serde_json::from_value::<RenderEntity>(serde_json::json!({
            "id": id,
            "label": id,
            "kind": "box",
            "translation": pos,
            "rotation": [0.0, 0.0, 0.0, 1.0],
            "scale": scale,
            "color": [1.0, 1.0, 1.0],
            "color_texture": tex,
            "roughness": 0.65,
            "metallic": 0.0,
            "role": "object",
            "active": true
        }))
        .unwrap()
    };
    let entities = vec![
        make_textured_box(
            "e8950000-0000-4000-8000-000000000001",
            [-1.1, 0.0, 0.0],
            [1.6, 1.6, 1.6],
            &checker_id,
        ),
        make_textured_box(
            "e8950000-0000-4000-8000-000000000002",
            [1.1, 0.0, -0.4],
            [1.6, 1.6, 1.6],
            &odd_id,
        ),
    ];
    renderer
        .draw_entities(&entities, &[])
        .expect("render GPU-mipmapped textures");
    let frame = renderer
        .capture_rgba()
        .expect("capture GPU-mipmapped frame");

    let bright_pixels = frame
        .rgba
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|px| px[0] > 40 || px[1] > 40 || px[2] > 40)
        .count();
    assert!(
        bright_pixels > 1500,
        "GPU-mipmapped textured boxes must render cleanly with bright pixels (got {bright_pixels})"
    );

    let caps: serde_json::Value = serde_json::from_str(&renderer.capabilities_json()).unwrap();
    assert_eq!(caps["gpu_mipmaps"]["supported"], true);
    let gen_textures = caps["gpu_mipmaps"]["generated_textures"].as_u64().unwrap();
    let gen_mips = caps["gpu_mipmaps"]["generated_mips"].as_u64().unwrap();
    assert!(
        gen_textures >= 2,
        "expected gpu_mipmaps.generated_textures >= 2, got {gen_textures} ({caps})"
    );
    assert!(
        gen_mips >= 14,
        "expected gpu_mipmaps.generated_mips >= 14, got {gen_mips} ({caps})"
    );
    assert!(
        renderer.fault.lock().unwrap().is_none(),
        "GPU mipmap generation and rendering must produce 0 GPU faults"
    );
}

#[test]
fn import_texture_and_glb_on_native_generate_gpu_mipmaps_and_render_accurately() {
    let mut renderer = pollster::block_on(SceneRenderer::create_native_offscreen([128, 128]))
        .expect("native offscreen renderer");
    let mut cpu_ref = pollster::block_on(SceneRenderer::create_native_offscreen([128, 128]))
        .expect("native offscreen reference renderer");
    for r in [&mut renderer, &mut cpu_ref] {
        r.set_grid(false);
        r.set_gizmos(false);
        r.set_camera(
            r#"{"projection":"perspective","target":[0,0,0],"yaw":0.3,"pitch":0.25,"distance":5.2,"ortho_height":4,"fov_y":0.7853982,"near":0.1,"far":100}"#,
        )
        .expect("set camera");
    }

    let mut checker_rgba = vec![0u8; 256 * 256 * 4];
    for y in 0..256usize {
        for x in 0..256usize {
            let idx = (y * 256 + x) * 4;
            let light = ((x / 16) + (y / 16)) % 2 == 0;
            let px = if light {
                [230, 210, 170, 255]
            } else {
                [35, 90, 185, 255]
            };
            checker_rgba[idx..idx + 4].copy_from_slice(&px);
        }
    }
    let mut png_buf = std::io::Cursor::new(Vec::new());
    image::write_buffer_with_format(
        &mut png_buf,
        &checker_rgba,
        256,
        256,
        image::ExtendedColorType::Rgba8,
        image::ImageFormat::Png,
    )
    .unwrap();
    let checker_png = png_buf.into_inner();

    let tex_id = format!("{:064x}", 0xC101u64);
    assert_eq!(renderer.gpu_mipmap_stats().generated_textures, 0);
    assert_eq!(renderer.gpu_mipmap_stats().generated_mips, 0);

    // Live native `import_texture` path must generate mipmaps on the GPU.
    let meta: serde_json::Value = serde_json::from_str(
        &renderer
            .import_texture(&tex_id, &checker_png)
            .expect("import_texture on native"),
    )
    .unwrap();
    assert_eq!(meta["mip_levels"], 9);
    let after_tex = renderer.gpu_mipmap_stats();
    assert!(
        after_tex.generated_textures >= 1,
        "import_texture must generate mipmaps on GPU: {after_tex:?}"
    );
    assert!(
        after_tex.generated_mips >= 8,
        "256x256 import_texture must generate >= 8 mip levels on GPU: {after_tex:?}"
    );

    // Reference renderer imports the same PNG via explicit CPU mip chain.
    cpu_ref
        .import_prepared_texture(&tex_id, PreparedTexture::decode(&checker_png).unwrap())
        .expect("import CPU-mipmapped reference texture");
    assert_eq!(cpu_ref.gpu_mipmap_stats().generated_textures, 0);

    let box_entity: RenderEntity = serde_json::from_value(serde_json::json!({
        "id": "e8960000-0000-4000-8000-000000000001",
        "label": "ImportTextureBox",
        "kind": "box",
        "translation": [0.0, 0.0, 0.0],
        "rotation": [0.0, 0.0, 0.0, 1.0],
        "scale": [1.8, 1.8, 1.8],
        "color": [1.0, 1.0, 1.0],
        "color_texture": tex_id,
        "roughness": 0.65,
        "metallic": 0.0,
        "role": "object",
        "active": true
    }))
    .unwrap();
    renderer
        .draw_entities(std::slice::from_ref(&box_entity), &[])
        .expect("draw GPU-mipmapped box");
    cpu_ref
        .draw_entities(std::slice::from_ref(&box_entity), &[])
        .expect("draw CPU-mipmapped reference box");
    let gpu_frame = renderer.capture_rgba().expect("capture GPU mip frame");
    let cpu_frame = cpu_ref.capture_rgba().expect("capture CPU mip frame");

    let bright_pixels = gpu_frame
        .rgba
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|px| px[0] > 40 || px[1] > 40 || px[2] > 40)
        .count();
    assert!(
        bright_pixels > 1000,
        "expected visible rendered textured box (bright_pixels={bright_pixels})"
    );
    let mean_diff: f64 = gpu_frame
        .rgba
        .iter()
        .zip(&cpu_frame.rgba)
        .map(|(&a, &b)| f64::from(a.abs_diff(b)))
        .sum::<f64>()
        / gpu_frame.rgba.len() as f64;
    assert!(
        mean_diff < 1.5,
        "GPU-mipmapped import_texture must match CPU mip rendering closely (mean_diff={mean_diff:.4})"
    );

    // Embedded GLB textures imported via `import_glb` must also generate mipmaps on the GPU.
    let glb_bytes = include_bytes!(
        "../../../assets/775e4782601308d3727fa42c96802fefd184f1d64a4910381eb8dd3f8f2a6b79.glb"
    );
    let glb_id = format!("{:064x}", 0xC102u64);
    renderer
        .import_glb(&glb_id, glb_bytes)
        .expect("import textured GLB");
    let after_glb = renderer.gpu_mipmap_stats();
    assert!(
        after_glb.generated_textures > after_tex.generated_textures,
        "import_glb with embedded 64x64 texture must generate GPU mipmaps ({after_tex:?} -> {after_glb:?})"
    );
    assert!(
        after_glb.generated_mips >= after_tex.generated_mips + 6,
        "64x64 embedded GLB texture must generate >= 6 mip levels on GPU ({after_tex:?} -> {after_glb:?})"
    );
    assert!(renderer.fault.lock().unwrap().is_none());
}

#[test]
fn z_prepass_and_tiled_forward_plus_compose_cleanly_together() {
    let mut renderer = pollster::block_on(SceneRenderer::create_native_offscreen([256, 192]))
        .expect("native offscreen renderer");
    renderer.set_grid(false);
    renderer.set_gizmos(false);
    renderer
        .set_camera(
            r#"{"projection":"perspective","target":[0,0,0],"yaw":0,"pitch":0.85,"distance":22,"ortho_height":20,"fov_y":0.7853982,"near":0.1,"far":200}"#,
        )
        .expect("set camera");

    let pipe: RenderEntity = serde_json::from_value(serde_json::json!({
        "id": "f2000000-0000-4000-8000-000000000001",
        "label": "ZPrepassTiledPipeline",
        "kind": "none",
        "translation": [0.0, 0.0, 0.0],
        "rotation": [0.0, 0.0, 0.0, 1.0],
        "scale": [1.0, 1.0, 1.0],
        "color": [1.0, 1.0, 1.0],
        "role": "object",
        "active": true,
        "render_pipeline": {
            "hdr": "auto",
            "environment": {
                "light_direction": [0.0, 1.0, 0.0],
                "light_color": [0.0, 0.0, 0.0],
                "ambient": [0.0, 0.0, 0.0],
                "clear_color": [0.0, 0.0, 0.0],
                "fog_density": 0.0,
                "shadows": false
            }
        }
    }))
    .unwrap();

    let floor: RenderEntity = serde_json::from_value(serde_json::json!({
        "id": "f2000000-0000-4000-8000-000000000002",
        "label": "ZPrepassTiledFloor",
        "kind": "box",
        "translation": [0.0, -0.5, 0.0],
        "rotation": [0.0, 0.0, 0.0, 1.0],
        "scale": [26.0, 1.0, 26.0],
        "color": [0.9, 0.9, 0.9],
        "roughness": 0.75,
        "metallic": 0.0,
        "role": "object",
        "active": true
    }))
    .unwrap();

    let pillar: RenderEntity = serde_json::from_value(serde_json::json!({
        "id": "f2000000-0000-4000-8000-000000000003",
        "label": "ZPrepassTiledPillar",
        "kind": "sphere",
        "translation": [0.0, 0.8, 0.0],
        "rotation": [0.0, 0.0, 0.0, 1.0],
        "scale": [1.8, 1.8, 1.8],
        "color": [0.85, 0.85, 0.88],
        "roughness": 0.45,
        "metallic": 0.1,
        "role": "object",
        "active": true
    }))
    .unwrap();

    let mut scene = vec![pipe, floor, pillar];
    for row in 0..4usize {
        for col in 0..6usize {
            let idx = row * 6 + col;
            let x = -7.5 + col as f32 * 3.0;
            let z = -4.5 + row as f32 * 3.0;
            let color = match idx % 3 {
                0 => [1.0, 0.45, 0.25],
                1 => [0.35, 1.0, 0.55],
                _ => [0.35, 0.65, 1.0],
            };
            let light: RenderEntity = serde_json::from_value(serde_json::json!({
                "id": format!("f2100000-0000-4000-8000-{idx:012}"),
                "label": format!("ComposedPoint{idx}"),
                "kind": "none",
                "translation": [x, 1.2, z],
                "rotation": [0.0, 0.0, 0.0, 1.0],
                "scale": [1.0, 1.0, 1.0],
                "color": [1.0, 1.0, 1.0],
                "role": "object",
                "active": true,
                "light": {
                    "kind": "point",
                    "color": color,
                    "intensity": 9.0,
                    "range": 4.5,
                    "cast_shadows": false
                }
            }))
            .unwrap();
            scene.push(light);
        }
    }

    pollster::block_on(renderer.prepare_scene_render_pipeline(&scene).unwrap()).unwrap();

    // Baseline: Tiled Forward+ only (Z-prepass disabled).
    renderer.set_tiled_lighting_enabled(true);
    renderer.set_depth_prepass_enabled(false);
    assert!(renderer.tiled_lighting_enabled());
    assert!(!renderer.depth_prepass_enabled());
    renderer
        .draw_entities(&scene, &[])
        .expect("tiled-only 24-light render");
    let baseline = renderer.capture_rgba().expect("capture tiled-only frame");

    // Composed: BOTH Z-prepass AND Tiled Forward+ enabled simultaneously.
    renderer.set_depth_prepass_enabled(true);
    assert!(renderer.depth_prepass_enabled());
    assert!(renderer.tiled_lighting_enabled());
    renderer
        .draw_entities(&scene, &[])
        .expect("composed Z-prepass + Tiled Forward+ frame 1");
    let composed_1 = renderer.capture_rgba().expect("capture composed frame 1");
    // Second frame exercises cached RenderBundle replay for both DepthPrepass and tiled ColorDepthEqual.
    renderer
        .draw_entities(&scene, &[])
        .expect("composed Z-prepass + Tiled Forward+ frame 2");
    let composed_2 = renderer.capture_rgba().expect("capture composed frame 2");

    assert!(
        renderer.gpu_failure().is_none(),
        "expected 0 GPU faults with Z-prepass + Tiled Forward+"
    );
    assert!(
        renderer.fault.lock().unwrap().is_none(),
        "expected no renderer fault lock errors"
    );

    let caps: serde_json::Value = serde_json::from_str(&renderer.capabilities_json()).unwrap();
    assert_eq!(caps["z_prepass"]["enabled"], true);
    assert!(
        caps["z_prepass"]["frames"].as_u64().unwrap() >= 2,
        "expected z_prepass.frames >= 2, got {}",
        caps["z_prepass"]
    );
    assert!(
        caps["z_prepass"]["draws"].as_u64().unwrap() >= 2,
        "expected z_prepass.draws >= 2, got {}",
        caps["z_prepass"]
    );

    let tiled_stats = renderer.tiled_lighting_stats();
    assert!(tiled_stats.enabled);
    assert!(tiled_stats.dispatches >= 1);
    assert_eq!(tiled_stats.active_lights, 24);
    assert_eq!(caps["tiled_lighting"]["active_lights"], 24);
    assert!(caps["tiled_lighting"]["dispatches"].as_u64().unwrap() >= 1);

    // Verify lit pixels across the viewport (proving all 24 point lights illuminated under Z-prepass).
    let lit_pixels = composed_2
        .rgba
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|px| px[0].max(px[1]).max(px[2]) > 20)
        .count();
    assert!(
        lit_pixels > 4000,
        "expected substantial lit pixels under composed Z-prepass + 24 tiled lights, got {lit_pixels}"
    );

    let max_diff_1 = baseline
        .rgba
        .iter()
        .zip(&composed_1.rgba)
        .map(|(a, b)| a.abs_diff(*b))
        .max()
        .unwrap_or(0);
    let max_diff_2 = baseline
        .rgba
        .iter()
        .zip(&composed_2.rgba)
        .map(|(a, b)| a.abs_diff(*b))
        .max()
        .unwrap_or(0);
    assert!(
        max_diff_1 <= 1,
        "composed frame 1 must match tiled-only baseline within <= 1 LSB (max_diff={max_diff_1})"
    );
    assert!(
        max_diff_2 <= 1,
        "composed frame 2 must match tiled-only baseline within <= 1 LSB (max_diff={max_diff_2})"
    );
}

#[test]
fn bindless_textures_lifecycle_lazy_bind_group_and_capabilities() {
    use sha2::{Digest, Sha256};

    let mut renderer = pollster::block_on(SceneRenderer::create_native_offscreen([64, 64]))
        .expect("native offscreen renderer");

    let initial_caps: serde_json::Value =
        serde_json::from_str(&renderer.capabilities_json()).expect("valid capabilities JSON");
    let initial_stats = renderer.bindless_textures_stats();
    assert_eq!(
        initial_caps["bindless_textures"],
        serde_json::to_value(initial_stats).unwrap()
    );
    assert_eq!(initial_stats.active_slots, 0);
    assert_eq!(initial_stats.rebuilds, 0);
    assert_eq!(initial_stats.overflow_fallbacks, 0);

    let make_png = |r: u8, g: u8, b: u8, side: u32| -> (String, Vec<u8>) {
        let mut rgba = Vec::with_capacity((side * side * 4) as usize);
        for _ in 0..(side * side) {
            rgba.extend_from_slice(&[r, g, b, 255]);
        }
        let png = CapturedFrame {
            width: side,
            height: side,
            rgba,
        }
        .png_bytes()
        .expect("encode test PNG");
        let id = format!("{:x}", Sha256::digest(&png));
        (id, png)
    };

    let (tex_a, png_a) = make_png(255, 40, 20, 4);
    let (tex_b, png_b) = make_png(20, 240, 60, 4);
    let (tex_c, png_c) = make_png(30, 80, 255, 4);
    let (_, png_a_replaced) = make_png(255, 220, 10, 4);

    renderer
        .import_texture(&tex_a, &png_a)
        .expect("import tex_a");
    renderer
        .import_texture(&tex_b, &png_b)
        .expect("import tex_b");

    if !initial_stats.supported {
        assert!(!initial_stats.enabled);
        assert_eq!(initial_stats.capacity, 0);
        assert_eq!(renderer.bindless_texture_slot(&tex_a), None);
        assert!(renderer.ensure_bindless_textures_bind_group().is_none());
        renderer.set_bindless_textures_enabled(true);
        assert!(!renderer.bindless_textures_stats().enabled);
        assert!(renderer.gpu_failure().is_none());
        return;
    }

    assert!(initial_stats.enabled);
    assert!(initial_stats.capacity >= crate::MIN_BINDLESS_TEXTURES);
    assert!(initial_stats.capacity <= crate::MAX_BINDLESS_TEXTURES);

    // Slot 0 is permanently reserved for the 1x1 white fallback texture.
    assert_eq!(renderer.bindless_texture_slot(&tex_a), Some(1));
    assert_eq!(renderer.bindless_texture_slot(&tex_b), Some(2));
    assert_eq!(renderer.bindless_textures_stats().active_slots, 2);
    assert_eq!(renderer.bindless_textures_stats().rebuilds, 0);

    // Build lazy bind group padded with fallback white texture across 0..capacity;
    // verify zero wgpu validation errors.
    let validation_scope = renderer
        .device
        .push_error_scope(wgpu::ErrorFilter::Validation);
    assert!(renderer.ensure_bindless_textures_bind_group().is_some());
    assert_eq!(renderer.bindless_textures_stats().rebuilds, 1);

    // Steady-state second call reuses cached bind group with zero rebuilds.
    assert!(renderer.ensure_bindless_textures_bind_group().is_some());
    assert_eq!(renderer.bindless_textures_stats().rebuilds, 1);

    // Replacing tex_a under the same ID updates slot 1 in place and triggers one lazy rebuild.
    renderer
        .import_texture(&tex_a, &png_a_replaced)
        .expect("replace tex_a in place");
    assert_eq!(renderer.bindless_texture_slot(&tex_a), Some(1));
    assert_eq!(renderer.bindless_texture_slot(&tex_b), Some(2));
    assert_eq!(renderer.bindless_textures_stats().active_slots, 2);
    assert!(renderer.ensure_bindless_textures_bind_group().is_some());
    assert_eq!(renderer.bindless_textures_stats().rebuilds, 2);

    // Removing tex_a frees slot 1; importing tex_c reuses lowest free slot 1 deterministically.
    renderer.remove_texture(&tex_a);
    assert_eq!(renderer.bindless_texture_slot(&tex_a), None);
    assert_eq!(renderer.bindless_texture_slot(&tex_b), Some(2));
    assert_eq!(renderer.bindless_textures_stats().active_slots, 1);

    renderer
        .import_texture(&tex_c, &png_c)
        .expect("import tex_c into freed slot 1");
    assert_eq!(renderer.bindless_texture_slot(&tex_c), Some(1));
    assert_eq!(renderer.bindless_texture_slot(&tex_b), Some(2));
    assert_eq!(renderer.bindless_textures_stats().active_slots, 2);
    assert!(renderer.ensure_bindless_textures_bind_group().is_some());
    assert_eq!(renderer.bindless_textures_stats().rebuilds, 3);

    // Toggle disabled -> hides slots and skips bind group build, then re-enables cleanly.
    renderer.set_bindless_textures_enabled(false);
    assert!(!renderer.bindless_textures_stats().enabled);
    assert_eq!(renderer.bindless_texture_slot(&tex_b), None);
    assert!(renderer.ensure_bindless_textures_bind_group().is_none());
    let disabled_caps: serde_json::Value =
        serde_json::from_str(&renderer.capabilities_json()).unwrap();
    assert_eq!(disabled_caps["bindless_textures"]["enabled"], false);

    renderer.set_bindless_textures_enabled(true);
    assert!(renderer.bindless_textures_stats().enabled);
    assert_eq!(renderer.bindless_texture_slot(&tex_c), Some(1));
    assert_eq!(renderer.bindless_texture_slot(&tex_b), Some(2));
    assert!(renderer.ensure_bindless_textures_bind_group().is_some());
    assert_eq!(renderer.bindless_textures_stats().rebuilds, 4);

    // retain_render_asset_refs clearing all textures syncs bindless table back to 0 active slots
    // and still builds a valid all-fallback padded bind group.
    renderer
        .retain_render_asset_refs(&RenderAssetRefs::default())
        .expect("retain empty refs");
    assert_eq!(renderer.bindless_textures_stats().active_slots, 0);
    assert_eq!(renderer.bindless_texture_slot(&tex_b), None);
    assert_eq!(renderer.bindless_texture_slot(&tex_c), None);
    assert!(renderer.ensure_bindless_textures_bind_group().is_some());
    assert_eq!(renderer.bindless_textures_stats().rebuilds, 5);

    let validation_err = pollster::block_on(validation_scope.pop());
    assert!(
        validation_err.is_none(),
        "expected zero wgpu validation errors for bindless texture table, got: {validation_err:?}"
    );
    assert!(
        renderer.gpu_failure().is_none(),
        "expected zero renderer GPU faults"
    );
    assert!(
        renderer.fault.lock().unwrap().is_none(),
        "expected empty fault slot"
    );

    let final_caps: serde_json::Value =
        serde_json::from_str(&renderer.capabilities_json()).unwrap();
    assert_eq!(final_caps["bindless_textures"]["supported"], true);
    assert_eq!(final_caps["bindless_textures"]["enabled"], true);
    assert_eq!(final_caps["bindless_textures"]["active_slots"], 0);
    assert_eq!(final_caps["bindless_textures"]["rebuilds"], 5);
}

#[test]
fn bindless_textures_syncs_slots_across_lru_eviction() {
    use std::io::Cursor;

    let mut renderer = pollster::block_on(SceneRenderer::create_native_offscreen([64, 64]))
        .expect("native offscreen renderer");
    if !renderer.bindless_textures_stats().supported {
        return;
    }

    let mut limits = engine_model::ResourceLimits::for_preset(engine_model::LimitsPreset::Web);
    limits.texture_cache_mb = 16;
    limits.lru_evict_textures = true;
    renderer.set_resource_limits(limits).unwrap();

    let make_1k_png = |r: u8, g: u8, b: u8| -> Vec<u8> {
        let mut rgba = vec![0u8; 1024 * 1024 * 4];
        for px in rgba.as_chunks_mut::<4>().0 {
            px.copy_from_slice(&[r, g, b, 255]);
        }
        let mut buf = Cursor::new(Vec::new());
        image::write_buffer_with_format(
            &mut buf,
            &rgba,
            1024,
            1024,
            image::ExtendedColorType::Rgba8,
            image::ImageFormat::Png,
        )
        .unwrap();
        buf.into_inner()
    };

    let ids: Vec<String> = (1u64..=4).map(|i| format!("{:064x}", 0xB000 + i)).collect();
    let colors = [(220, 40, 40), (40, 220, 40), (40, 40, 220), (220, 220, 40)];
    for (id, (r, g, b)) in ids.iter().zip(colors) {
        let png = make_1k_png(r, g, b);
        renderer
            .import_prepared_texture(id, PreparedTexture::decode(&png).unwrap())
            .unwrap();
        renderer.draw_entities(&[], &[]).unwrap();
    }

    assert!(!renderer.has_render_asset("texture", &ids[0]).unwrap());
    assert_eq!(
        renderer.bindless_texture_slot(&ids[0]),
        None,
        "LRU-evicted texture must be unregistered from bindless table"
    );
    assert!(
        renderer.bindless_texture_slot(&ids[3]).is_some(),
        "resident texture must retain a valid bindless slot"
    );
    assert_eq!(
        renderer.bindless_textures_stats().active_slots as usize,
        renderer.textures.len(),
        "bindless active_slots must match resident external textures after LRU eviction"
    );

    let validation_scope = renderer
        .device
        .push_error_scope(wgpu::ErrorFilter::Validation);
    assert!(renderer.ensure_bindless_textures_bind_group().is_some());
    assert!(
        pollster::block_on(validation_scope.pop()).is_none(),
        "expected zero wgpu validation errors after LRU eviction rebuild"
    );
}

#[test]
fn gpu_pre_skinning_capabilities_auto_enable_and_toggle_on_native_renderer() {
    let mut renderer = pollster::block_on(SceneRenderer::create_native_offscreen([64, 64]))
        .expect("native offscreen renderer");

    let stats_initial = renderer.gpu_pre_skinning_stats();
    assert!(
        stats_initial.supported,
        "native desktop adapter should report gpu_pre_skinning supported"
    );
    assert!(
        stats_initial.enabled,
        "native compute-capable adapter should auto-enable gpu_pre_skinning"
    );
    assert_eq!(stats_initial.dispatches, 0);
    assert_eq!(stats_initial.vertices_skinned, 0);
    assert_eq!(stats_initial.reused_pass_draws, 0);
    assert_eq!(stats_initial.buffer_bytes, 0);

    let caps_initial: serde_json::Value =
        serde_json::from_str(&renderer.capabilities_json()).expect("valid capabilities JSON");
    assert_eq!(caps_initial["gpu_pre_skinning"]["supported"], true);
    assert_eq!(caps_initial["gpu_pre_skinning"]["enabled"], true);
    assert_eq!(caps_initial["gpu_pre_skinning"]["dispatches"], 0);
    assert_eq!(caps_initial["gpu_pre_skinning"]["vertices_skinned"], 0);
    assert_eq!(caps_initial["gpu_pre_skinning"]["reused_pass_draws"], 0);
    assert_eq!(caps_initial["gpu_pre_skinning"]["buffer_bytes"], 0);

    renderer.set_gpu_pre_skinning_enabled(false);
    let stats_disabled = renderer.gpu_pre_skinning_stats();
    assert!(stats_disabled.supported);
    assert!(!stats_disabled.enabled);
    let caps_disabled: serde_json::Value =
        serde_json::from_str(&renderer.capabilities_json()).expect("valid capabilities JSON");
    assert_eq!(caps_disabled["gpu_pre_skinning"]["enabled"], false);

    renderer.set_gpu_pre_skinning_enabled(true);
    assert!(renderer.gpu_pre_skinning_stats().enabled);
}

#[test]
fn gpu_pre_skinning_live_frame_reuses_slices_across_shadow_z_prepass_and_color_with_lsb_parity() {
    use engine_assets::moldpack::{
        PackAsset, PackBone, PackMaterial, PackMesh, PackSkin, PackSubMesh,
    };
    use engine_core::RenderSkin;
    use glam::{Mat4, Vec3};

    let build_rigged_character = |name: &str, joint_count: usize| -> PackAsset {
        let rings = 10usize;
        let segments = 12usize;
        let height = 2.4f32;
        let radius = 0.38f32;
        let max_used = joint_count.max(1) - 1;
        let mut positions = Vec::with_capacity(rings * segments);
        let mut normals = Vec::with_capacity(rings * segments);
        let mut uvs = Vec::with_capacity(rings * segments);
        let mut tangents = Vec::with_capacity(rings * segments);
        let mut joints = Vec::with_capacity(rings * segments);
        let mut weights = Vec::with_capacity(rings * segments);
        for r in 0..rings {
            let t = r as f32 / (rings - 1) as f32;
            let y = t * height;
            let j0 = ((r * max_used) / (rings - 1)) as u16;
            let j1 = ((j0 as usize + 1).min(max_used)) as u16;
            let j2 = j0.saturating_sub(1);
            let j3 = ((j0 as usize + 2).min(max_used)) as u16;
            let w = if r == 0 || r + 1 == rings {
                [1.0, 0.0, 0.0, 0.0]
            } else {
                [0.45, 0.30, 0.15, 0.10]
            };
            for s in 0..segments {
                let angle = s as f32 * (std::f32::consts::TAU / segments as f32);
                let (sin_a, cos_a) = (angle.sin(), angle.cos());
                positions.push([cos_a * radius, y, sin_a * radius]);
                normals.push([cos_a, 0.0, sin_a]);
                uvs.push([s as f32 / segments as f32, t]);
                tangents.push([-sin_a, 0.0, cos_a, 1.0]);
                joints.push([j0, j1, j2, j3]);
                weights.push(w);
            }
        }
        let mut indices = Vec::with_capacity((rings - 1) * segments * 6);
        for r in 0..(rings - 1) {
            let row0 = (r * segments) as u32;
            let row1 = ((r + 1) * segments) as u32;
            for s in 0..segments {
                let next = ((s + 1) % segments) as u32;
                let s = s as u32;
                indices.extend_from_slice(&[
                    row0 + s,
                    row1 + s,
                    row1 + next,
                    row0 + s,
                    row1 + next,
                    row0 + next,
                ]);
            }
        }
        let mut bones = Vec::with_capacity(joint_count);
        for i in 0..joint_count {
            let world_y = if joint_count > 1 {
                height * (i as f32 / max_used.max(1) as f32)
            } else {
                0.0
            };
            bones.push(PackBone {
                index: i as u32,
                name: format!("bone_{i}"),
                parent: if i == 0 { None } else { Some((i - 1) as u32) },
                rest_translation: [0.0, 0.0, 0.0],
                rest_rotation: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
                inverse_bind_matrix: Mat4::from_translation(Vec3::new(0.0, -world_y, 0.0))
                    .to_cols_array(),
            });
        }
        let icount = indices.len() as u32;
        PackAsset {
            name: name.into(),
            materials: vec![PackMaterial {
                name: Some("hero_skin_mat".into()),
                base_color: [0.82, 0.36, 0.24, 1.0],
                metallic: 0.12,
                roughness: 0.45,
                ..PackMaterial::default()
            }],
            textures: Vec::new(),
            lods: vec![PackMesh {
                name: format!("{name}_lod0"),
                lod_level: 0,
                positions,
                normals,
                uvs,
                tangents,
                colors: Vec::new(),
                indices,
                submeshes: vec![PackSubMesh {
                    material_index: 0,
                    material_slot: 0,
                    index_offset: 0,
                    index_count: icount,
                }],
                bounds: ([-radius, 0.0, -radius], [radius, height, radius]),
                max_distance_error: 0.0,
                max_normal_error_deg: 0.0,
            }],
            colliders: Vec::new(),
            skin: Some(PackSkin {
                bones,
                joints,
                weights,
                morph_targets: Vec::new(),
                clips: Vec::new(),
                ragdoll_capsules: Vec::new(),
                sockets: Vec::new(),
            }),
        }
    };

    let build_pose = |joint_count: usize, bend_z: f32, twist_y: f32| -> Vec<[[f32; 4]; 4]> {
        let max_used = joint_count.max(1) - 1;
        let height = 2.4f32;
        (0..joint_count)
            .map(|i| {
                let frac = i as f32 / max_used.max(1) as f32;
                let y = height * frac;
                let m = Mat4::from_translation(Vec3::new(0.0, y, 0.0))
                    * Mat4::from_rotation_z(bend_z * frac)
                    * Mat4::from_rotation_y(twist_y * frac)
                    * Mat4::from_translation(Vec3::new(bend_z * 0.2 * frac, 0.0, 0.0));
                m.to_cols_array_2d()
            })
            .collect()
    };

    let mut renderer = pollster::block_on(SceneRenderer::create_native_offscreen([128, 128]))
        .expect("native offscreen renderer");
    let validation_scope = renderer
        .device
        .push_error_scope(wgpu::ErrorFilter::Validation);
    let oom_scope = renderer
        .device
        .push_error_scope(wgpu::ErrorFilter::OutOfMemory);

    renderer.set_grid(false);
    renderer.set_gizmos(false);
    renderer.set_depth_prepass_enabled(true);
    renderer
        .set_camera(
            r#"{"projection":"perspective","target":[0,1.0,0],"yaw":0.35,"pitch":0.28,"distance":5.8,"ortho_height":5,"fov_y":0.7853982,"near":0.1,"far":60}"#,
        )
        .expect("set camera");
    renderer
        .set_environment(
            r#"{"light_direction":[0.55,0.85,0.35],"light_color":[1.0,0.96,0.9],"ambient":[0.18,0.2,0.24],"fog_color":[0.08,0.09,0.12],"clear_color":[0.08,0.09,0.12],"exposure":1.0,"fog_density":0.0,"shadows":true}"#,
        )
        .expect("set environment with directional shadows");

    let joint_count = 12usize;
    let mesh_id = format!("{:064x}", 0x5E1Du64);
    let asset = build_rigged_character("preskin_hero", joint_count);
    let expected_vertices = asset.lods[0].positions.len() as u64;
    renderer
        .import_prepared_mesh(
            &mesh_id,
            PreparedMesh::from_moldpack_asset(&asset, 0, &[], false).unwrap(),
        )
        .expect("import rigged character");

    // Verify skinned source vertex buffer received STORAGE usage on native compute adapter.
    let src_vb = renderer.assets.get(&mesh_id).expect("imported asset").parts[0]
        .vertices
        .as_ref()
        .expect("skinned part vertex buffer");
    assert!(
        src_vb.usage().contains(wgpu::BufferUsages::STORAGE),
        "skinned mesh source vertex buffer must include STORAGE on native compute adapters"
    );

    let floor: RenderEntity = serde_json::from_value(serde_json::json!({
        "id": "floor-shadow-receiver",
        "label": "floor",
        "kind": "box",
        "translation": [0.0, -0.25, 0.0],
        "rotation": [0.0, 0.0, 0.0, 1.0],
        "scale": [8.0, 0.5, 8.0],
        "color": [0.72, 0.74, 0.76],
        "roughness": 0.85,
        "metallic": 0.0,
        "role": "environment",
        "active": true
    }))
    .unwrap();

    let make_character = |pose: Vec<[[f32; 4]; 4]>| -> RenderEntity {
        RenderEntity {
            id: "rigged-hero".into(),
            label: "rigged-hero".into(),
            kind: "mesh".into(),
            translation: [0.0, 0.0, 0.0],
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: [1.0, 1.0, 1.0],
            color: [1.0, 1.0, 1.0],
            role: "character".into(),
            active: true,
            mesh_id: Some(mesh_id.clone()),
            mesh_node: Some(0),
            skin: Some(Box::new(RenderSkin {
                skin_index: 0,
                joint_world_matrices: pose,
            })),
            roughness: 0.45,
            metallic: 0.12,
            material_override: false,
            ..serde_json::from_str(
                r#"{"id":"","label":"","kind":"","translation":[0,0,0],"rotation":[0,0,0,1],"scale":[1,1,1],"color":[1,1,1],"role":"character","active":true}"#,
            )
            .unwrap()
        }
    };

    let scene_pose_a = vec![
        floor.clone(),
        make_character(build_pose(joint_count, 0.35, 0.4)),
    ];
    let scene_pose_b = vec![floor, make_character(build_pose(joint_count, -0.55, -0.75))];

    // Frame 1 (Pose A) with GPU pre-skinning enabled: shadow + Z-prepass + main color pass.
    assert!(renderer.gpu_pre_skinning_stats().enabled);
    renderer.draw_entities(&scene_pose_a, &[]).unwrap();
    let stats_f1 = renderer.gpu_pre_skinning_stats();
    assert_eq!(
        stats_f1.dispatches, 1,
        "expected exactly 1 compute dispatch for 1 visible rigged mesh on frame 1 (got {stats_f1:?})"
    );
    assert_eq!(stats_f1.vertices_skinned, expected_vertices);
    assert!(
        stats_f1.reused_pass_draws >= 3,
        "expected >= 3 reused pass draws across shadow + Z-prepass + main color (got {stats_f1:?})"
    );
    assert!(stats_f1.buffer_bytes > 0);
    let pre_skin_pose_a = renderer.capture_rgba().expect("capture pre-skin pose A");

    // Frame 2 (animated Pose B) with GPU pre-skinning enabled.
    renderer.draw_entities(&scene_pose_b, &[]).unwrap();
    let stats_f2 = renderer.gpu_pre_skinning_stats();
    assert_eq!(stats_f2.dispatches, 2);
    assert_eq!(stats_f2.vertices_skinned, expected_vertices * 2);
    assert!(
        stats_f2.reused_pass_draws >= stats_f1.reused_pass_draws + 3,
        "animated pose must invalidate shadow cache and reuse across shadow + Z-prepass + color ({stats_f1:?} -> {stats_f2:?})"
    );
    let pre_skin_pose_b = renderer.capture_rgba().expect("capture pre-skin pose B");
    assert_ne!(
        pre_skin_pose_a.rgba, pre_skin_pose_b.rgba,
        "animated joint pose must visibly deform rendered pixels"
    );

    // Disable GPU pre-skinning and compare Pose A and Pose B against vertex-shader skinning.
    renderer.set_gpu_pre_skinning_enabled(false);
    assert!(!renderer.gpu_pre_skinning_stats().enabled);

    renderer.draw_entities(&scene_pose_a, &[]).unwrap();
    let vs_skin_pose_a = renderer.capture_rgba().expect("capture vs-skin pose A");

    renderer.draw_entities(&scene_pose_b, &[]).unwrap();
    let vs_skin_pose_b = renderer.capture_rgba().expect("capture vs-skin pose B");

    let stats_after_disabled = renderer.gpu_pre_skinning_stats();
    assert_eq!(
        stats_after_disabled.dispatches, stats_f2.dispatches,
        "dispatches must not advance while gpu_pre_skinning is disabled"
    );
    assert_eq!(
        stats_after_disabled.reused_pass_draws, stats_f2.reused_pass_draws,
        "reused_pass_draws must not advance while gpu_pre_skinning is disabled"
    );

    let max_channel_diff = |a: &[u8], b: &[u8]| -> u8 {
        assert_eq!(a.len(), b.len());
        a.iter()
            .zip(b.iter())
            .map(|(&x, &y)| x.abs_diff(y))
            .max()
            .unwrap_or(0)
    };
    let diff_a = max_channel_diff(&pre_skin_pose_a.rgba, &vs_skin_pose_a.rgba);
    let diff_b = max_channel_diff(&pre_skin_pose_b.rgba, &vs_skin_pose_b.rgba);
    assert!(
        diff_a <= 1,
        "Pose A GPU pre-skinning vs vertex-shader skinning max channel diff {diff_a} > 1 LSB"
    );
    assert!(
        diff_b <= 1,
        "Pose B GPU pre-skinning vs vertex-shader skinning max channel diff {diff_b} > 1 LSB"
    );

    let oom_err = pollster::block_on(oom_scope.pop());
    let validation_err = pollster::block_on(validation_scope.pop());
    assert!(
        validation_err.is_none(),
        "unexpected wgpu validation error: {validation_err:?}"
    );
    assert!(oom_err.is_none(), "unexpected wgpu OOM error: {oom_err:?}");
    assert!(
        renderer.fault.lock().unwrap().is_none(),
        "GPU pre-skinning live frame test must produce zero GPU faults"
    );
}

#[test]
fn mega_buffer_renders_static_meshes_identically_and_reuses_freed_slots() {
    use engine_assets::moldpack::{PackAsset, PackMaterial, PackMesh, PackSubMesh};

    let build_box_asset = |name: &str, half: [f32; 3], color: [f32; 4]| -> PackAsset {
        let [hx, hy, hz] = half;
        // 6 faces * 4 vertices = 24 vertices, 36 indices (outward CCW).
        let faces: [([f32; 3], [[f32; 3]; 4]); 6] = [
            (
                [0.0, 0.0, 1.0],
                [[-hx, -hy, hz], [hx, -hy, hz], [hx, hy, hz], [-hx, hy, hz]],
            ),
            (
                [0.0, 0.0, -1.0],
                [
                    [hx, -hy, -hz],
                    [-hx, -hy, -hz],
                    [-hx, hy, -hz],
                    [hx, hy, -hz],
                ],
            ),
            (
                [1.0, 0.0, 0.0],
                [[hx, -hy, hz], [hx, -hy, -hz], [hx, hy, -hz], [hx, hy, hz]],
            ),
            (
                [-1.0, 0.0, 0.0],
                [
                    [-hx, -hy, -hz],
                    [-hx, -hy, hz],
                    [-hx, hy, hz],
                    [-hx, hy, -hz],
                ],
            ),
            (
                [0.0, 1.0, 0.0],
                [[-hx, hy, hz], [hx, hy, hz], [hx, hy, -hz], [-hx, hy, -hz]],
            ),
            (
                [0.0, -1.0, 0.0],
                [
                    [-hx, -hy, -hz],
                    [hx, -hy, -hz],
                    [hx, -hy, hz],
                    [-hx, -hy, hz],
                ],
            ),
        ];
        let mut positions = Vec::with_capacity(24);
        let mut normals = Vec::with_capacity(24);
        let mut indices = Vec::with_capacity(36);
        for (face_i, (n, verts)) in faces.iter().enumerate() {
            let base = (face_i * 4) as u32;
            for &p in verts {
                positions.push(p);
                normals.push(*n);
            }
            indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
        }
        PackAsset {
            name: name.into(),
            materials: vec![PackMaterial {
                name: Some(format!("{name}_mat")),
                base_color: color,
                metallic: 0.1,
                roughness: 0.55,
                ..PackMaterial::default()
            }],
            textures: Vec::new(),
            lods: vec![PackMesh {
                name: format!("{name}_mesh"),
                lod_level: 0,
                positions,
                normals,
                uvs: vec![[0.0, 0.0]; 24],
                tangents: vec![[1.0, 0.0, 0.0, 1.0]; 24],
                colors: Vec::new(),
                indices,
                submeshes: vec![PackSubMesh {
                    material_index: 0,
                    material_slot: 0,
                    index_offset: 0,
                    index_count: 36,
                }],
                bounds: ([-hx, -hy, -hz], [hx, hy, hz]),
                max_distance_error: 0.0,
                max_normal_error_deg: 0.0,
            }],
            colliders: Vec::new(),
            skin: None,
        }
    };

    // Multi-part static asset (2 submeshes with distinct materials -> 2 mega-buffer parts).
    let build_two_part_asset = |name: &str| -> PackAsset {
        let positions = vec![
            // Part 0: front quad (4 verts, 6 indices)
            [-0.7, -0.7, 0.3],
            [0.7, -0.7, 0.3],
            [0.7, 0.7, 0.3],
            [-0.7, 0.7, 0.3],
            // Part 1: raised diamond triangle (3 verts, 3 indices)
            [-0.5, 0.7, 0.3],
            [0.5, 0.7, 0.3],
            [0.0, 1.5, 0.3],
        ];
        let normals = vec![[0.0, 0.0, 1.0]; 7];
        let indices = vec![0, 1, 2, 0, 2, 3, 4, 5, 6];
        PackAsset {
            name: name.into(),
            materials: vec![
                PackMaterial {
                    name: Some("part0".into()),
                    base_color: [0.25, 0.85, 0.35, 1.0],
                    metallic: 0.0,
                    roughness: 0.6,
                    ..PackMaterial::default()
                },
                PackMaterial {
                    name: Some("part1".into()),
                    base_color: [0.95, 0.75, 0.15, 1.0],
                    metallic: 0.2,
                    roughness: 0.4,
                    ..PackMaterial::default()
                },
            ],
            textures: Vec::new(),
            lods: vec![PackMesh {
                name: format!("{name}_mesh"),
                lod_level: 0,
                positions,
                normals,
                uvs: vec![[0.0, 0.0]; 7],
                tangents: vec![[1.0, 0.0, 0.0, 1.0]; 7],
                colors: Vec::new(),
                indices,
                submeshes: vec![
                    PackSubMesh {
                        material_index: 0,
                        material_slot: 0,
                        index_offset: 0,
                        index_count: 6,
                    },
                    PackSubMesh {
                        material_index: 1,
                        material_slot: 1,
                        index_offset: 6,
                        index_count: 3,
                    },
                ],
                bounds: ([-0.7, -0.7, 0.2], [0.7, 1.5, 0.4]),
                max_distance_error: 0.0,
                max_normal_error_deg: 0.0,
            }],
            colliders: Vec::new(),
            skin: None,
        }
    };

    let mut renderer_mega = pollster::block_on(SceneRenderer::create_native_offscreen([128, 128]))
        .expect("mega-buffer renderer");
    let mut renderer_per_mesh =
        pollster::block_on(SceneRenderer::create_native_offscreen([128, 128]))
            .expect("per-mesh fallback renderer");

    // Verify lazy GPU buffer creation: zero allocations and zero VRAM before any mesh upload.
    let init_stats = renderer_mega.mega_buffer_stats();
    assert!(init_stats.supported);
    assert!(init_stats.enabled);
    assert!(!init_stats.gpu_allocated);
    assert_eq!(init_stats.allocations, 0);
    assert_eq!(init_stats.vertex_bytes_used, 0);
    assert_eq!(init_stats.index_bytes_used, 0);
    assert_eq!(init_stats.shared_buffer_draws, 0);
    let init_caps: serde_json::Value =
        serde_json::from_str(&renderer_mega.capabilities_json()).unwrap();
    assert_eq!(
        init_caps["mega_buffer"],
        serde_json::to_value(init_stats).unwrap()
    );

    renderer_per_mesh.set_mega_buffer_enabled(false);
    assert!(!renderer_per_mesh.mega_buffer_stats().enabled);

    for r in [&mut renderer_mega, &mut renderer_per_mesh] {
        r.set_grid(false);
        r.set_gizmos(false);
        r.set_camera(
            r#"{"projection":"perspective","target":[0,0.2,0],"yaw":0,"pitch":0.25,"distance":7.5,"ortho_height":6,"fov_y":0.7853982,"near":0.1,"far":100}"#,
        )
        .expect("set camera");
    }

    let id_a = format!("{:064x}", 0xA001u64);
    let id_b = format!("{:064x}", 0xA002u64);
    let id_c = format!("{:064x}", 0xA003u64);
    let asset_a = build_box_asset("red_box", [0.8, 0.8, 0.8], [0.9, 0.2, 0.2, 1.0]);
    let asset_b = build_box_asset("blue_pillar", [0.6, 1.2, 0.6], [0.2, 0.4, 0.95, 1.0]);
    let asset_c = build_two_part_asset("green_gold_badge");

    for r in [&mut renderer_mega, &mut renderer_per_mesh] {
        r.import_prepared_mesh(
            &id_a,
            PreparedMesh::from_moldpack_asset(&asset_a, 0, &[], false).unwrap(),
        )
        .unwrap();
        r.import_prepared_mesh(
            &id_b,
            PreparedMesh::from_moldpack_asset(&asset_b, 0, &[], false).unwrap(),
        )
        .unwrap();
        r.import_prepared_mesh(
            &id_c,
            PreparedMesh::from_moldpack_asset(&asset_c, 0, &[], false).unwrap(),
        )
        .unwrap();
    }

    // 4 static parts admitted into mega-buffer (1 + 1 + 2), 0 into disabled renderer.
    let expected_vertex_bytes: usize = renderer_mega
        .assets
        .values()
        .flat_map(|a| a.parts.iter())
        .map(|p| p.vertex_count() * crate::mega_buffer::DEFAULT_VERTEX_STRIDE)
        .sum();
    let expected_index_bytes: usize = renderer_mega
        .assets
        .values()
        .flat_map(|a| a.parts.iter())
        .map(|p| p.triangles.len() * std::mem::size_of::<u32>())
        .sum();
    let loaded_stats = renderer_mega.mega_buffer_stats();
    assert!(loaded_stats.gpu_allocated);
    assert_eq!(loaded_stats.allocations, 4);
    assert_eq!(loaded_stats.vertex_bytes_used, expected_vertex_bytes);
    assert_eq!(loaded_stats.index_bytes_used, expected_index_bytes);
    assert_eq!(loaded_stats.free_vertex_blocks, 1);
    assert_eq!(loaded_stats.free_index_blocks, 1);

    let per_mesh_stats = renderer_per_mesh.mega_buffer_stats();
    assert!(!per_mesh_stats.gpu_allocated);
    assert_eq!(per_mesh_stats.allocations, 0);
    assert_eq!(per_mesh_stats.vertex_bytes_used, 0);
    assert_eq!(per_mesh_stats.index_bytes_used, 0);

    let make_mesh_entity = |id: &str, pos: [f32; 3], mesh_id: &str| -> RenderEntity {
        serde_json::from_value(serde_json::json!({
            "id": id,
            "label": id,
            "kind": "mesh",
            "mesh_id": mesh_id,
            "translation": pos,
            "rotation": [0.0, 0.0, 0.0, 1.0],
            "scale": [1.0, 1.0, 1.0],
            "color": [1.0, 1.0, 1.0],
            "role": "prop",
            "active": true
        }))
        .unwrap()
    };

    let entities = vec![
        make_mesh_entity(
            "m0000000-0000-4000-8000-000000000001",
            [-2.1, 0.0, 0.0],
            &id_a,
        ),
        make_mesh_entity(
            "m0000000-0000-4000-8000-000000000002",
            [0.0, 0.0, 0.0],
            &id_b,
        ),
        make_mesh_entity(
            "m0000000-0000-4000-8000-000000000003",
            [2.1, 0.0, 0.0],
            &id_c,
        ),
    ];

    // Frame 1 (bundle build + shadows + color) and Frame 2 (cached RenderBundle hit).
    renderer_mega.draw_entities(&entities, &[]).unwrap();
    let draws_after_f1 = renderer_mega.mega_buffer_stats().shared_buffer_draws;
    assert!(
        draws_after_f1 >= 4,
        "expected >= 4 shared-buffer draws on frame 1 (got {draws_after_f1})"
    );
    renderer_mega.draw_entities(&entities, &[]).unwrap();
    let draws_after_f2 = renderer_mega.mega_buffer_stats().shared_buffer_draws;
    assert!(
        draws_after_f2 > draws_after_f1,
        "shared_buffer_draws must advance on cached RenderBundle hits too ({draws_after_f1} -> {draws_after_f2})"
    );
    let frame_mega = renderer_mega.capture_rgba().expect("capture mega frame");

    renderer_per_mesh.draw_entities(&entities, &[]).unwrap();
    renderer_per_mesh.draw_entities(&entities, &[]).unwrap();
    assert_eq!(renderer_per_mesh.mega_buffer_stats().shared_buffer_draws, 0);
    let frame_per_mesh = renderer_per_mesh
        .capture_rgba()
        .expect("capture per-mesh frame");

    let lit_pixels = frame_mega
        .rgba
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|px| px[0] > 40 || px[1] > 40 || px[2] > 40)
        .count();
    assert!(
        lit_pixels > 500,
        "expected visible rendered static meshes (lit_pixels={lit_pixels})"
    );
    assert_eq!(
        frame_mega.rgba, frame_per_mesh.rgba,
        "mega-buffer rendering must be pixel-identical to per-mesh buffers"
    );

    // Also verify Z-prepass parity with mega-buffer vs per-mesh buffers.
    renderer_mega.set_depth_prepass_enabled(true);
    renderer_per_mesh.set_depth_prepass_enabled(true);
    renderer_mega.draw_entities(&entities, &[]).unwrap();
    renderer_per_mesh.draw_entities(&entities, &[]).unwrap();
    let frame_mega_z = renderer_mega
        .capture_rgba()
        .expect("capture mega Z-prepass frame");
    let frame_per_mesh_z = renderer_per_mesh
        .capture_rgba()
        .expect("capture per-mesh Z-prepass frame");
    assert_eq!(
        frame_mega_z.rgba, frame_per_mesh_z.rgba,
        "Z-prepass mega-buffer rendering must be pixel-identical to per-mesh buffers"
    );

    let caps_after: serde_json::Value =
        serde_json::from_str(&renderer_mega.capabilities_json()).unwrap();
    assert_eq!(caps_after["mega_buffer"]["enabled"], true);
    assert_eq!(caps_after["mega_buffer"]["allocations"], 4);
    assert!(
        caps_after["mega_buffer"]["shared_buffer_draws"]
            .as_u64()
            .unwrap()
            > draws_after_f2
    );

    // Free middle mesh (id_b) -> creates a coalescable hole between id_a and id_c.
    renderer_mega.remove_mesh(&id_b);
    let mid_stats = renderer_mega.mega_buffer_stats();
    assert_eq!(mid_stats.allocations, 3);
    assert_eq!(mid_stats.free_vertex_blocks, 2);
    assert_eq!(mid_stats.free_index_blocks, 2);

    // Re-import id_b -> reuses the exact freed middle hole (free blocks collapse back to 1).
    renderer_mega
        .import_prepared_mesh(
            &id_b,
            PreparedMesh::from_moldpack_asset(&asset_b, 0, &[], false).unwrap(),
        )
        .unwrap();
    let reused_stats = renderer_mega.mega_buffer_stats();
    assert_eq!(reused_stats.allocations, 4);
    assert_eq!(
        reused_stats.vertex_bytes_used,
        loaded_stats.vertex_bytes_used
    );
    assert_eq!(reused_stats.index_bytes_used, loaded_stats.index_bytes_used);
    assert_eq!(reused_stats.free_vertex_blocks, 1);
    assert_eq!(reused_stats.free_index_blocks, 1);

    // Replace an existing mesh in-place without leaking its prior allocation.
    renderer_mega
        .import_prepared_mesh(
            &id_a,
            PreparedMesh::from_moldpack_asset(&asset_a, 0, &[], false).unwrap(),
        )
        .unwrap();
    let replaced_stats = renderer_mega.mega_buffer_stats();
    assert_eq!(replaced_stats.allocations, 4);
    assert_eq!(
        replaced_stats.vertex_bytes_used,
        loaded_stats.vertex_bytes_used
    );
    assert_eq!(
        replaced_stats.index_bytes_used,
        loaded_stats.index_bytes_used
    );

    // Evict all assets via retain_render_asset_refs -> zero leaks, single coalesced free block.
    renderer_mega
        .retain_render_asset_refs(&RenderAssetRefs::default())
        .unwrap();
    let empty_stats = renderer_mega.mega_buffer_stats();
    assert_eq!(empty_stats.allocations, 0);
    assert_eq!(empty_stats.vertex_bytes_used, 0);
    assert_eq!(empty_stats.index_bytes_used, 0);
    assert_eq!(empty_stats.free_vertex_blocks, 1);
    assert_eq!(empty_stats.free_index_blocks, 1);

    // Cancelled staged upload must also release its mega-buffer allocation cleanly.
    renderer_mega
        .begin_mesh_upload(
            &id_a,
            PreparedMesh::from_moldpack_asset(&asset_a, 0, &[], false).unwrap(),
        )
        .unwrap();
    let _ = renderer_mega.advance_upload(16 * 1024).unwrap();
    assert_eq!(renderer_mega.mega_buffer_stats().allocations, 1);
    renderer_mega.cancel_upload();
    let cancelled_stats = renderer_mega.mega_buffer_stats();
    assert_eq!(cancelled_stats.allocations, 0);
    assert_eq!(cancelled_stats.vertex_bytes_used, 0);
    assert_eq!(cancelled_stats.index_bytes_used, 0);
    assert_eq!(cancelled_stats.free_vertex_blocks, 1);
    assert_eq!(cancelled_stats.free_index_blocks, 1);
    assert!(
        renderer_mega.fault.lock().unwrap().is_none(),
        "mega-buffer test must produce 0 GPU faults"
    );
}

#[test]
fn capabilities_pipeline_cache_reports_status_and_shader_fingerprint() {
    let fp1 = crate::engine_shader_fingerprint();
    let fp2 = crate::engine_shader_fingerprint();
    assert_eq!(fp1, fp2);
    assert_eq!(fp1.len(), 64);
    assert!(
        fp1.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
        "engine_shader_fingerprint must be lowercase 64-char SHA-256 hex, got {fp1}"
    );

    let mut hook_called = false;
    let mut observed_backend = None;
    let renderer = pollster::block_on(SceneRenderer::create_native_offscreen_with_pipeline_cache(
        [64, 64],
        false,
        |device, info| {
            hook_called = true;
            observed_backend = Some(info.backend);
            // Safe hook receives live device & AdapterInfo without unsafe code in engine_render.
            let _ = device.features();
            PipelineCacheAttachment::default_for_backend(info.backend)
        },
    ))
    .expect("native offscreen renderer with pipeline cache hook");

    assert!(hook_called);
    assert_eq!(observed_backend, Some(renderer.adapter_info().backend));

    let status = renderer.pipeline_cache_status();
    let caps: serde_json::Value = serde_json::from_str(&renderer.capabilities_json()).unwrap();
    let pc = &caps["pipeline_cache"];
    assert_eq!(pc["supported"], status.supported);
    assert_eq!(pc["active"], status.active);
    assert_eq!(pc["os_managed"], status.os_managed);
    assert_eq!(pc["loaded_bytes"], status.loaded_bytes);
    assert!(!status.active);
    assert_eq!(status.loaded_bytes, 0);

    if renderer.adapter_info().backend == wgpu::Backend::Metal {
        assert!(
            status.os_managed,
            "Metal must report pipeline_cache.os_managed = true"
        );
    }
    assert!(
        renderer.fault.lock().unwrap().is_none(),
        "pipeline cache hook initialization must produce 0 GPU faults"
    );
}

#[test]
fn bindless_materials_render_multiple_textured_pbr_meshes_with_parity_and_zero_disabled_uploads() {
    use sha2::{Digest, Sha256};

    let mut renderer = pollster::block_on(SceneRenderer::create_native_offscreen([128, 128]))
        .expect("native offscreen renderer");
    renderer.set_grid(false);
    renderer.set_gizmos(false);
    renderer
        .set_camera(
            &serde_json::json!({
                "projection": "perspective",
                "target": [0.0, 0.0, 0.0],
                "yaw": 0.0,
                "pitch": 0.25,
                "distance": 7.5,
                "ortho_height": 6.0,
                "fov_y": 0.78,
                "near": 0.1,
                "far": 100.0
            })
            .to_string(),
        )
        .expect("set camera");

    let make_checker_png = |a: [u8; 4], b: [u8; 4]| -> (String, Vec<u8>) {
        let side = 16u32;
        let mut rgba = Vec::with_capacity((side * side * 4) as usize);
        for y in 0..side {
            for x in 0..side {
                let px = if ((x / 4) + (y / 4)) % 2 == 0 { a } else { b };
                rgba.extend_from_slice(&px);
            }
        }
        let png = CapturedFrame {
            width: side,
            height: side,
            rgba,
        }
        .png_bytes()
        .expect("encode checkerboard PNG");
        let id = format!("{:x}", Sha256::digest(&png));
        (id, png)
    };

    let (tex_red, png_red) = make_checker_png([235, 45, 35, 255], [120, 20, 20, 255]);
    let (tex_green, png_green) = make_checker_png([40, 225, 65, 255], [20, 100, 35, 255]);
    let (tex_blue, png_blue) = make_checker_png([45, 95, 240, 255], [20, 40, 125, 255]);
    let (tex_emissive, png_emissive) = make_checker_png([255, 190, 60, 255], [80, 40, 15, 255]);

    renderer
        .import_texture(&tex_red, &png_red)
        .expect("import red");
    renderer
        .import_texture(&tex_green, &png_green)
        .expect("import green");
    renderer
        .import_texture(&tex_blue, &png_blue)
        .expect("import blue");
    renderer
        .import_texture(&tex_emissive, &png_emissive)
        .expect("import emissive");

    let make_box = |id: &str,
                    pos: [f32; 3],
                    color: [f32; 3],
                    roughness: f32,
                    metallic: f32,
                    color_tex: Option<&str>,
                    features: Option<serde_json::Value>|
     -> RenderEntity {
        let mut obj = serde_json::json!({
            "id": id,
            "label": id,
            "kind": "box",
            "translation": pos,
            "rotation": [0.0, 0.0, 0.0, 1.0],
            "scale": [1.3, 1.3, 1.3],
            "color": color,
            "roughness": roughness,
            "metallic": metallic,
            "role": "prop",
            "active": true,
        });
        if let Some(tex) = color_tex {
            obj["color_texture"] = serde_json::json!(tex);
        }
        if let Some(feat) = features {
            obj["material_features"] = feat;
        }
        serde_json::from_value(obj).expect("valid RenderEntity")
    };

    let scene = vec![
        make_box(
            "bindless_red",
            [-2.4, 0.0, 0.0],
            [1.0, 0.92, 0.9],
            0.2,
            0.1,
            Some(&tex_red),
            None,
        ),
        make_box(
            "bindless_green",
            [-0.8, 0.0, 0.0],
            [0.9, 1.0, 0.92],
            0.65,
            0.0,
            Some(&tex_green),
            None,
        ),
        make_box(
            "bindless_blue",
            [0.8, 0.0, 0.0],
            [0.95, 0.95, 1.0],
            0.35,
            0.85,
            Some(&tex_blue),
            Some(serde_json::json!({
                "clearcoat": 0.5,
                "clearcoat_roughness": 0.2
            })),
        ),
        make_box(
            "bindless_emissive",
            [2.4, 0.0, 0.0],
            [0.8, 0.75, 0.7],
            0.5,
            0.0,
            None,
            Some(serde_json::json!({
                "emissive": [0.45, 0.25, 0.1],
                "emissive_texture": tex_emissive
            })),
        ),
    ];

    let validation_scope = renderer
        .device
        .push_error_scope(wgpu::ErrorFilter::Validation);

    // 1. Render with native bindless materials enabled (default on supported adapters).
    renderer.draw_entities(&scene, &[]).expect("bindless draw");
    let frame_bindless = renderer.capture_rgba().expect("capture bindless frame");

    let stats_enabled = renderer.bindless_textures_stats();
    let mt_enabled = renderer.material_table_stats();
    let caps_enabled: serde_json::Value =
        serde_json::from_str(&renderer.capabilities_json()).expect("valid capabilities json");
    assert_eq!(
        caps_enabled["bindless_textures"]["bindless_material_draws"].as_u64(),
        Some(stats_enabled.bindless_material_draws)
    );

    if stats_enabled.supported {
        assert!(stats_enabled.enabled);
        assert!(
            stats_enabled.bindless_material_draws >= 4,
            "expected >= 4 bindless material draws, got {:?}",
            stats_enabled
        );
        assert!(
            mt_enabled.uploads >= 1,
            "expected >= 1 GPU material table upload when bindless enabled, got {:?}",
            mt_enabled
        );
        assert!(mt_enabled.entries >= 4);
    }

    // 2. Disable bindless materials and render the exact same scene -> must match within <= 2 LSB.
    renderer.set_bindless_textures_enabled(false);
    let uploads_before_disabled = renderer.material_table_stats().uploads;
    let bytes_before_disabled = renderer.material_table_stats().uploaded_bytes;
    let draws_before_disabled = renderer.bindless_textures_stats().bindless_material_draws;

    renderer
        .draw_entities(&scene, &[])
        .expect("non-bindless draw");
    let frame_standard = renderer.capture_rgba().expect("capture standard frame");

    assert_eq!(frame_bindless.width, frame_standard.width);
    assert_eq!(frame_bindless.height, frame_standard.height);
    assert_eq!(frame_bindless.rgba.len(), frame_standard.rgba.len());

    let mut max_diff = 0u8;
    let mut non_bg_pixels = 0usize;
    let bg: [u8; 4] = frame_standard.rgba[0..4].try_into().unwrap();
    for (a, b) in frame_bindless
        .rgba
        .as_chunks::<4>()
        .0
        .iter()
        .zip(frame_standard.rgba.as_chunks::<4>().0)
    {
        if *b != bg {
            non_bg_pixels += 1;
        }
        for c in 0..4 {
            let d = a[c].abs_diff(b[c]);
            if d > max_diff {
                max_diff = d;
            }
        }
    }
    assert!(
        non_bg_pixels > 200,
        "expected visible rendered meshes, got only {non_bg_pixels} non-background pixels"
    );
    assert!(
        max_diff <= 2,
        "bindless PBR output diverged from standard PBR by {max_diff} LSB (limit <= 2)"
    );

    // 3. Adding a brand-new material while bindless is disabled MUST perform ZERO GPU uploads
    //    to GpuMaterialTable and ZERO bindless draws!
    let mut scene_with_new_mat = scene.clone();
    scene_with_new_mat.push(make_box(
        "disabled_new_mat",
        [0.0, 1.8, 0.0],
        [0.85, 0.4, 0.75],
        0.4,
        0.2,
        None,
        Some(serde_json::json!({
            "sheen": 0.9,
            "sheen_roughness": 0.25,
            "rim": 0.6
        })),
    ));
    renderer
        .draw_entities(&scene_with_new_mat, &[])
        .expect("disabled draw with new material 1");
    renderer
        .draw_entities(&scene_with_new_mat, &[])
        .expect("disabled draw with new material 2");

    let mt_after_disabled = renderer.material_table_stats();
    let bt_after_disabled = renderer.bindless_textures_stats();
    assert_eq!(
        mt_after_disabled.uploads, uploads_before_disabled,
        "disabled bindless path must issue zero material_table uploads"
    );
    assert_eq!(
        mt_after_disabled.uploaded_bytes, bytes_before_disabled,
        "disabled bindless path must upload zero material_table bytes"
    );
    assert_eq!(
        bt_after_disabled.bindless_material_draws, draws_before_disabled,
        "disabled bindless path must record zero bindless material draws"
    );

    // 4. Re-enabling bindless materials interns & uploads the new 5th material and draws all 5!
    if stats_enabled.supported {
        renderer.set_bindless_textures_enabled(true);
        renderer
            .draw_entities(&scene_with_new_mat, &[])
            .expect("re-enabled bindless draw");
        let mt_reenabled = renderer.material_table_stats();
        let bt_reenabled = renderer.bindless_textures_stats();
        assert!(
            mt_reenabled.uploads > uploads_before_disabled,
            "re-enabling bindless must upload newly added material"
        );
        assert!(
            bt_reenabled.bindless_material_draws >= draws_before_disabled + 5,
            "expected >= 5 new bindless draws after re-enabling, got {:?}",
            bt_reenabled
        );
    }

    let validation_err = pollster::block_on(validation_scope.pop());
    assert!(
        validation_err.is_none(),
        "expected zero wgpu validation errors, got: {validation_err:?}"
    );
    assert!(
        renderer.gpu_failure().is_none(),
        "expected zero renderer GPU failures"
    );
    assert!(
        renderer.fault.lock().unwrap().is_none(),
        "expected zero renderer GPU faults"
    );
}

#[test]
fn phase4a_bindless_tiled_zprepass_full_pbr_8_distinct_mega_meshes_collapse_to_1_mdi_with_parity() {
    use sha2::{Digest, Sha256};

    let Ok(mut renderer) = pollster::block_on(SceneRenderer::create_native_offscreen([128, 128]))
    else {
        return;
    };
    renderer.set_grid(false);
    renderer.set_gizmos(false);
    renderer.set_depth_prepass_enabled(true);
    renderer.set_tiled_lighting_enabled(true);
    renderer
        .set_camera(
            &serde_json::json!({
                "projection": "perspective",
                "target": [0.0, 0.0, 0.0],
                "yaw": 0.15,
                "pitch": 0.25,
                "distance": 11.5,
                "ortho_height": 8.0,
                "fov_y": 0.8,
                "near": 0.1,
                "far": 100.0
            })
            .to_string(),
        )
        .expect("set camera");

    // Helper: build a distinct static GLB box mesh with UVs + normals + tangents so each mesh
    // occupies a distinct GeometryMegaBuffer sub-allocation.
    let make_glb_box = |hx: f32, hy: f32, hz: f32, embed_png: Option<&[u8]>| -> (String, Vec<u8>) {
        type FaceSpec = ([f32; 3], [[f32; 3]; 4], [f32; 4]);
        #[rustfmt::skip]
        let faces: [FaceSpec; 6] = [
            ([0., 0., 1.],  [[-hx,-hy, hz], [ hx,-hy, hz], [ hx, hy, hz], [-hx, hy, hz]], [1., 0., 0., 1.]),
            ([0., 0.,-1.],  [[ hx,-hy,-hz], [-hx,-hy,-hz], [-hx, hy,-hz], [ hx, hy,-hz]], [-1.,0., 0., 1.]),
            ([1., 0., 0.],  [[ hx,-hy, hz], [ hx,-hy,-hz], [ hx, hy,-hz], [ hx, hy, hz]], [0., 0.,-1., 1.]),
            ([-1.,0., 0.],  [[-hx,-hy,-hz], [-hx,-hy, hz], [-hx, hy, hz], [-hx, hy,-hz]], [0., 0., 1., 1.]),
            ([0., 1., 0.],  [[-hx, hy, hz], [ hx, hy, hz], [ hx, hy,-hz], [-hx, hy,-hz]], [1., 0., 0., 1.]),
            ([0.,-1., 0.],  [[-hx,-hy,-hz], [ hx,-hy,-hz], [ hx,-hy, hz], [-hx,-hy, hz]], [1., 0., 0., 1.]),
        ];
        let mut pos_bytes = Vec::new();
        let mut norm_bytes = Vec::new();
        let mut uv_bytes = Vec::new();
        let mut tan_bytes = Vec::new();
        let mut idx_bytes = Vec::new();
        for (fi, (n, corners, tan)) in faces.iter().enumerate() {
            let base = (fi * 4) as u16;
            let uvs = [[0.0f32, 1.0], [1.0, 1.0], [1.0, 0.0], [0.0, 0.0]];
            for (ci, p) in corners.iter().enumerate() {
                for &v in p {
                    pos_bytes.extend_from_slice(&v.to_le_bytes());
                }
                for &v in n {
                    norm_bytes.extend_from_slice(&v.to_le_bytes());
                }
                for &v in &uvs[ci] {
                    uv_bytes.extend_from_slice(&v.to_le_bytes());
                }
                for &v in tan {
                    tan_bytes.extend_from_slice(&v.to_le_bytes());
                }
            }
            for &i in &[base, base + 1, base + 2, base, base + 2, base + 3] {
                idx_bytes.extend_from_slice(&i.to_le_bytes());
            }
        }
        let mut bin = Vec::new();
        let pos_off = 0usize;
        bin.extend_from_slice(&pos_bytes);
        let norm_off = bin.len();
        bin.extend_from_slice(&norm_bytes);
        let uv_off = bin.len();
        bin.extend_from_slice(&uv_bytes);
        let tan_off = bin.len();
        bin.extend_from_slice(&tan_bytes);
        let idx_off = bin.len();
        bin.extend_from_slice(&idx_bytes);
        while !bin.len().is_multiple_of(4) {
            bin.push(0);
        }
        let mut buffer_views = vec![
            serde_json::json!({"buffer": 0, "byteOffset": pos_off, "byteLength": pos_bytes.len()}),
            serde_json::json!({"buffer": 0, "byteOffset": norm_off, "byteLength": norm_bytes.len()}),
            serde_json::json!({"buffer": 0, "byteOffset": uv_off, "byteLength": uv_bytes.len()}),
            serde_json::json!({"buffer": 0, "byteOffset": tan_off, "byteLength": tan_bytes.len()}),
            serde_json::json!({"buffer": 0, "byteOffset": idx_off, "byteLength": idx_bytes.len()}),
        ];
        let mut doc = serde_json::json!({
            "asset": {"version": "2.0"},
            "scene": 0,
            "scenes": [{"nodes": [0]}],
            "nodes": [{"mesh": 0}],
            "meshes": [{"primitives": [{
                "attributes": {"POSITION": 0, "NORMAL": 1, "TEXCOORD_0": 2, "TANGENT": 3},
                "indices": 4,
                "material": 0
            }]}],
            "materials": [{
                "pbrMetallicRoughness": {
                    "baseColorFactor": [1.0, 1.0, 1.0, 1.0],
                    "roughnessFactor": 0.6,
                    "metallicFactor": 0.1
                }
            }],
            "accessors": [
                {"bufferView": 0, "componentType": 5126, "count": 24, "type": "VEC3", "min": [-hx, -hy, -hz], "max": [hx, hy, hz]},
                {"bufferView": 1, "componentType": 5126, "count": 24, "type": "VEC3"},
                {"bufferView": 2, "componentType": 5126, "count": 24, "type": "VEC2"},
                {"bufferView": 3, "componentType": 5126, "count": 24, "type": "VEC4"},
                {"bufferView": 4, "componentType": 5123, "count": 36, "type": "SCALAR"}
            ]
        });
        if let Some(png) = embed_png {
            let img_off = bin.len();
            bin.extend_from_slice(png);
            while !bin.len().is_multiple_of(4) {
                bin.push(0);
            }
            buffer_views.push(serde_json::json!({
                "buffer": 0, "byteOffset": img_off, "byteLength": png.len()
            }));
            doc["images"] = serde_json::json!([{"bufferView": 5, "mimeType": "image/png"}]);
            doc["textures"] = serde_json::json!([{"source": 0}]);
            doc["materials"][0]["pbrMetallicRoughness"]["baseColorTexture"] =
                serde_json::json!({"index": 0});
        }
        doc["buffers"] = serde_json::json!([{"byteLength": bin.len()}]);
        doc["bufferViews"] = serde_json::Value::Array(buffer_views);
        let mut json_bytes = doc.to_string().into_bytes();
        while !json_bytes.len().is_multiple_of(4) {
            json_bytes.push(b' ');
        }
        let mut glb = Vec::new();
        glb.extend_from_slice(b"glTF");
        glb.extend_from_slice(&2u32.to_le_bytes());
        glb.extend_from_slice(&((12 + 8 + json_bytes.len() + 8 + bin.len()) as u32).to_le_bytes());
        glb.extend_from_slice(&(json_bytes.len() as u32).to_le_bytes());
        glb.extend_from_slice(b"JSON");
        glb.extend_from_slice(&json_bytes);
        glb.extend_from_slice(&(bin.len() as u32).to_le_bytes());
        glb.extend_from_slice(b"BIN\0");
        glb.extend_from_slice(&bin);
        let id = format!("{:x}", Sha256::digest(&glb));
        (id, glb)
    };

    fn make_tex_png(w: u32, h: u32, f: impl Fn(u32, u32) -> [u8; 4]) -> (String, Vec<u8>) {
        use sha2::{Digest, Sha256};
        let mut rgba = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            for x in 0..w {
                rgba.extend_from_slice(&f(x, y));
            }
        }
        let png = CapturedFrame {
            width: w,
            height: h,
            rgba,
        }
        .png_bytes()
        .expect("encode PNG");
        let id = format!("{:x}", Sha256::digest(&png));
        (id, png)
    }

    // External textures: base colors, normal map, metallic-roughness map, emissive map, AO map,
    // LDR 2:1 equirectangular IBL map, and a lightmap.
    let (tex_albedo_a, png_albedo_a) = make_tex_png(16, 16, |x, y| {
        if ((x / 4) + (y / 4)) % 2 == 0 {
            [225, 70, 50, 255]
        } else {
            [115, 35, 30, 255]
        }
    });
    let (tex_albedo_b, png_albedo_b) = make_tex_png(16, 16, |x, y| {
        if ((x / 4) + (y / 4)) % 2 == 0 {
            [50, 210, 85, 255]
        } else {
            [25, 110, 45, 255]
        }
    });
    let (tex_albedo_c, png_albedo_c) = make_tex_png(16, 16, |x, y| {
        if ((x / 4) + (y / 4)) % 2 == 0 {
            [60, 115, 235, 255]
        } else {
            [30, 55, 130, 255]
        }
    });
    let (tex_normal, png_normal) = make_tex_png(16, 16, |x, y| {
        let nx = if x < 8 { 170 } else { 90 };
        let ny = if y < 8 { 165 } else { 95 };
        [nx, ny, 235, 255]
    });
    let (tex_mr, png_mr) = make_tex_png(16, 16, |x, _| {
        let rough = if x < 8 { 60 } else { 200 };
        let metal = if x < 8 { 220 } else { 20 };
        [255, rough, metal, 255]
    });
    let (tex_emissive, png_emissive) = make_tex_png(16, 16, |x, y| {
        if x > 4 && x < 12 && y > 4 && y < 12 {
            [255, 175, 45, 255]
        } else {
            [20, 15, 10, 255]
        }
    });
    let (tex_ao, png_ao) = make_tex_png(16, 16, |x, y| {
        let v = if x < 2 || y < 2 { 110 } else { 240 };
        [v, v, v, 255]
    });
    let (tex_env, png_env) = make_tex_png(32, 16, |_, y| {
        if y < 8 {
            [180, 215, 255, 255]
        } else {
            [95, 75, 55, 255]
        }
    });
    let (tex_lightmap, png_lightmap) = make_tex_png(16, 16, |x, y| {
        let r = (120 + x * 6).min(255) as u8;
        let g = (110 + y * 5).min(255) as u8;
        [r, g, 145, 255]
    });
    let (tex_cutout, png_cutout) = make_tex_png(16, 16, |x, y| {
        let a = if ((x / 4) + (y / 4)) % 2 == 0 { 255 } else { 0 };
        [235, 210, 65, a]
    });
    let (_, png_embedded) = make_tex_png(16, 16, |x, y| {
        if ((x / 4) + (y / 4)) % 2 == 0 {
            [215, 95, 225, 255]
        } else {
            [85, 35, 95, 255]
        }
    });

    for (id, png) in [
        (&tex_albedo_a, &png_albedo_a),
        (&tex_albedo_b, &png_albedo_b),
        (&tex_albedo_c, &png_albedo_c),
        (&tex_normal, &png_normal),
        (&tex_mr, &png_mr),
        (&tex_emissive, &png_emissive),
        (&tex_ao, &png_ao),
        (&tex_env, &png_env),
        (&tex_lightmap, &png_lightmap),
        (&tex_cutout, &png_cutout),
    ] {
        renderer.import_texture(id, png).expect("import texture");
    }

    // Import 9 distinct static GLB meshes into GeometryMegaBuffer (including one with an embedded GLB texture).
    let mut mesh_ids = Vec::new();
    for i in 0..9usize {
        let s = 0.52 + (i as f32) * 0.03;
        let embed = (i == 6).then_some(png_embedded.as_slice());
        let (mid, glb) = make_glb_box(s, 0.58 + (i % 3) as f32 * 0.05, s, embed);
        renderer.import_glb(&mid, &glb).expect("import GLB");
        mesh_ids.push(mid);
    }
    assert!(
        renderer.mega_buffer_stats().allocations >= 9,
        "expected >= 9 static GLB mega-buffer allocations, got {:?}",
        renderer.mega_buffer_stats()
    );

    // Also create a small 2-instance static InstanceSet on mesh_ids[7].
    let table_bytes = engine_model::instances::InstanceTable {
        min: [2.7, -1.6, 0.0],
        max: [3.8, -1.6, 0.0],
        records: vec![
            engine_model::instances::InstanceRecord {
                position: [2.7, -1.6, 0.0],
                rotation: [0.0, 0.0, 0.0, 1.0],
                scale: 0.85,
                palette_row: 0,
                reveal_key: 0,
            },
            engine_model::instances::InstanceRecord {
                position: [3.8, -1.6, 0.0],
                rotation: [0.0, 0.0, 0.0, 1.0],
                scale: 0.85,
                palette_row: 0,
                reveal_key: 0,
            },
        ],
    }
    .encode()
    .expect("encode instance table");
    let table_id = format!("{:x}", Sha256::digest(&table_bytes));
    renderer
        .import_instance_table(&table_id, &table_bytes)
        .expect("import instance table");

    // Assemble 8 distinct full-PBR opaque-culled meshes + 1 alpha-mask cutout mesh + 1 static InstanceSet + 20 lights!
    let mut entities: Vec<RenderEntity> = Vec::new();
    let positions: [[f32; 3]; 8] = [
        [-3.6, 1.1, 0.0],
        [-1.8, 1.1, 0.0],
        [0.0, 1.1, 0.0],
        [1.8, 1.1, 0.0],
        [3.6, 1.1, 0.0],
        [-2.7, -1.1, 0.0],
        [-0.9, -1.1, 0.0],
        [0.9, -1.1, 0.0],
    ];
    for (i, pos) in positions.iter().enumerate() {
        let mut obj = serde_json::json!({
            "id": format!("pbr_mega_{i}"),
            "label": format!("pbr_mega_{i}"),
            "kind": "mesh",
            "mesh_id": mesh_ids[i],
            "translation": pos,
            "rotation": [0.0, 0.0, 0.0, 1.0],
            "scale": [1.0, 1.0, 1.0],
            "color": [0.95 - (i as f32) * 0.05, 0.75 + (i % 3) as f32 * 0.08, 0.85],
            "roughness": 0.25 + (i as f32) * 0.08,
            "metallic": if i % 2 == 0 { 0.8 } else { 0.1 },
            "role": "prop",
            "active": true,
        });
        match i {
            0 => {
                obj["color_texture"] = serde_json::json!(tex_albedo_a);
                obj["material_features"] = serde_json::json!({
                    "normal_texture": tex_normal,
                    "normal_scale": 1.0,
                    "metallic_roughness_texture": tex_mr,
                    "occlusion_texture": tex_ao,
                    "occlusion_strength": 0.9
                });
            }
            1 => {
                obj["color_texture"] = serde_json::json!(tex_albedo_b);
                obj["material_features"] = serde_json::json!({
                    "normal_texture": tex_normal,
                    "emissive": [0.35, 0.25, 0.1],
                    "emissive_texture": tex_emissive
                });
            }
            2 => {
                obj["color_texture"] = serde_json::json!(tex_albedo_c);
                obj["material_features"] = serde_json::json!({
                    "metallic_roughness_texture": tex_mr,
                    "occlusion_texture": tex_ao,
                    "occlusion_strength": 0.75
                });
                obj["environment_lighting"] = serde_json::json!({
                    "texture": tex_env,
                    "intensity": 1.1,
                    "rotation": 0.25
                });
            }
            3 => {
                obj["color_texture"] = serde_json::json!(tex_albedo_a);
                obj["lightmap"] = serde_json::json!({
                    "texture": tex_lightmap,
                    "intensity": 1.0
                });
            }
            4 => {
                obj["color_texture"] = serde_json::json!(tex_albedo_b);
                obj["material_features"] = serde_json::json!({
                    "normal_texture": tex_normal,
                    "metallic_roughness_texture": tex_mr,
                    "emissive": [0.2, 0.3, 0.4],
                    "emissive_texture": tex_emissive,
                    "occlusion_texture": tex_ao,
                    "occlusion_strength": 0.85
                });
            }
            5 => {
                obj["color_texture"] = serde_json::json!(tex_albedo_c);
                obj["material_features"] = serde_json::json!({
                    "normal_texture": tex_normal,
                    "normal_scale": 0.7
                });
            }
            6 => {
                // Uses embedded GLB baseColorTexture (mesh_ids[6]) with no external color override!
                obj["material_features"] = serde_json::json!({
                    "metallic_roughness_texture": tex_mr,
                    "occlusion_texture": tex_ao,
                    "occlusion_strength": 0.6
                });
            }
            _ => {
                obj["color_texture"] = serde_json::json!(tex_albedo_a);
                obj["material_features"] = serde_json::json!({
                    "emissive": [0.3, 0.15, 0.2],
                    "emissive_texture": tex_emissive
                });
            }
        }
        entities.push(serde_json::from_value(obj).expect("valid pbr_mega entity"));
    }

    // 9th mesh: alpha-mask cutout on mega-buffer (separate contiguous bucket -> at most 2 MDI calls).
    entities.push(
        serde_json::from_value(serde_json::json!({
            "id": "pbr_mega_cutout",
            "label": "pbr_mega_cutout",
            "kind": "mesh",
            "mesh_id": mesh_ids[8],
            "translation": [0.0, -2.5, 0.0],
            "rotation": [0.0, 0.0, 0.0, 1.0],
            "scale": [1.0, 1.0, 1.0],
            "color": [1.0, 1.0, 1.0],
            "roughness": 0.5,
            "metallic": 0.0,
            "color_texture": tex_cutout,
            "material_features": {
                "alpha_mode": "mask",
                "alpha_cutoff": 0.5
            },
            "role": "prop",
            "active": true
        }))
        .expect("valid cutout entity"),
    );

    // 10th mesh: static InstanceSet on mega-buffer mesh_ids[7].
    entities.push(
        serde_json::from_value(serde_json::json!({
            "id": "pbr_mega_instset",
            "label": "pbr_mega_instset",
            "kind": "object",
            "translation": [0.0, 0.0, 0.0],
            "rotation": [0.0, 0.0, 0.0, 1.0],
            "scale": [1.0, 1.0, 1.0],
            "color": [0.85, 0.9, 0.75],
            "roughness": 0.45,
            "metallic": 0.25,
            "color_texture": tex_albedo_b,
            "material_features": {
                "normal_texture": tex_normal
            },
            "instance_set": {
                "table": table_id,
                "mesh": mesh_ids[7],
                "mesh_node": 0,
                "visible": [0, 2],
                "shadows": "none"
            },
            "role": "prop",
            "active": true
        }))
        .expect("valid static instance_set entity"),
    );

    // 20 punctual lights (> 16) to engage Tiled Forward+ simultaneously with Bindless + Z-Prepass!
    for li in 0..20usize {
        let angle = (li as f32) * std::f32::consts::TAU / 20.0;
        let x = angle.cos() * 4.5;
        let y = angle.sin() * 2.5;
        entities.push(
            serde_json::from_value(serde_json::json!({
                "id": format!("tiled_light_{li:02}"),
                "label": format!("tiled_light_{li:02}"),
                "kind": "light",
                "translation": [x, y, 2.5],
                "rotation": [0.0, 0.0, 0.0, 1.0],
                "scale": [1.0, 1.0, 1.0],
                "color": [1.0, 1.0, 1.0],
                "role": "light",
                "active": true,
                "light": {
                    "kind": "point",
                    "color": [
                        0.5 + 0.5 * (li % 3 == 0) as u8 as f32,
                        0.5 + 0.5 * (li % 3 == 1) as u8 as f32,
                        0.5 + 0.5 * (li % 3 == 2) as u8 as f32
                    ],
                    "intensity": 1.6,
                    "range": 7.0,
                    "cast_shadows": false,
                    "enabled": true
                }
            }))
            .expect("valid light entity"),
        );
    }

    let validation_scope = renderer
        .device
        .push_error_scope(wgpu::ErrorFilter::Validation);

    // 1. Render with Bindless + Tiled Forward+ (>16 lights) + Z-Prepass + MDI active.
    renderer
        .draw_entities(&entities, &[])
        .expect("bindless tiled z-prepass MDI draw");
    let frame_bindless = renderer.capture_rgba().expect("capture bindless frame");
    let caps: serde_json::Value =
        serde_json::from_str(&renderer.capabilities_json()).expect("capabilities json");

    if renderer.bindless_textures_stats().supported
        && renderer.gpu_culling_supported()
        && renderer.multi_draw_indirect_supported()
    {
        let mdi_calls = caps["culling"]["mdi_last_view_draw_calls"]
            .as_u64()
            .unwrap_or(0);
        let coalesced_draws = caps["culling"]["mdi_last_view_coalesced_draws"]
            .as_u64()
            .unwrap_or(0);
        let bindless_draws = caps["bindless_textures"]["bindless_material_draws"]
            .as_u64()
            .unwrap_or(0);
        assert!(
            (1..=2).contains(&mdi_calls),
            "expected 1..=2 MDI calls across 8+ distinct full-PBR mega-buffer meshes, got mdi_calls={mdi_calls}, coalesced_draws={coalesced_draws}"
        );
        assert!(
            coalesced_draws >= 7,
            "expected >= 7 coalesced MDI draws, got {coalesced_draws}"
        );
        assert!(
            bindless_draws >= 8,
            "expected >= 8 bindless material draws (including full PBR + embedded GLB + IBL + lightmap + cutout + InstanceSet), got {bindless_draws}"
        );
        assert_eq!(caps["tiled_lighting"]["enabled"].as_bool(), Some(true));
        assert!(
            caps["tiled_lighting"]["active_lights"]
                .as_u64()
                .unwrap_or(0)
                >= 20
        );
        assert_eq!(caps["z_prepass"]["enabled"].as_bool(), Some(true));
    }

    // 2. Disable bindless and render the exact same scene -> must match within <= 2 LSB!
    renderer.set_bindless_textures_enabled(false);
    renderer
        .draw_entities(&entities, &[])
        .expect("standard non-bindless tiled draw");
    let frame_standard = renderer.capture_rgba().expect("capture standard frame");

    let mut max_diff = 0u8;
    let mut non_bg_pixels = 0usize;
    let bg: [u8; 4] = frame_standard.rgba[0..4].try_into().unwrap();
    for (a, b) in frame_bindless
        .rgba
        .as_chunks::<4>()
        .0
        .iter()
        .zip(frame_standard.rgba.as_chunks::<4>().0)
    {
        if *b != bg {
            non_bg_pixels += 1;
        }
        for c in 0..4 {
            max_diff = max_diff.max(a[c].abs_diff(b[c]));
        }
    }
    assert!(
        non_bg_pixels > 500,
        "expected visible full-PBR meshes, got only {non_bg_pixels} non-bg pixels"
    );
    assert!(
        max_diff <= 2,
        "bindless full-PBR + Tiled Forward+ + Z-Prepass diverged from standard path by {max_diff} LSB (limit <= 2)"
    );

    let validation_err = pollster::block_on(validation_scope.pop());
    assert!(
        validation_err.is_none(),
        "expected zero wgpu validation errors, got: {validation_err:?}"
    );
    assert!(renderer.gpu_failure().is_none());
    assert!(renderer.fault.lock().unwrap().is_none());
}

#[test]
fn phase4b_compact_bandwidth_static_positions_96b_instance_and_40b_static_vertex() {
    // 1. Exact layout & capacity assertions.
    assert_eq!(std::mem::size_of::<Instance>(), 96);
    assert_eq!(std::mem::size_of::<StaticVertex>(), 40);
    assert_eq!(crate::mega_buffer::DEFAULT_VERTEX_STRIDE, 40);
    assert_eq!(
        crate::mega_buffer::DEFAULT_VERTEX_CAPACITY_BYTES / std::mem::size_of::<StaticVertex>(),
        1_677_721
    );

    // 2. Octahedral encoding/decoding precision and bit-exact f32x2 UV0 preservation.
    let decode_oct = |oct: [i16; 2]| -> Vec3 {
        let ex = f32::from(oct[0]) / 32767.0;
        let ey = f32::from(oct[1]) / 32767.0;
        let mut x = ex;
        let mut y = ey;
        let z = 1.0 - ex.abs() - ey.abs();
        if z < 0.0 {
            let nx = (1.0 - ey.abs()) * if ex >= 0.0 { 1.0 } else { -1.0 };
            let ny = (1.0 - ex.abs()) * if ey >= 0.0 { 1.0 } else { -1.0 };
            x = nx;
            y = ny;
        }
        Vec3::new(x, y, z).normalize()
    };
    let test_uv0 = [12.345_679_f32, -87.654_32_f32];
    let test_dirs = [
        Vec3::X,
        -Vec3::X,
        Vec3::Y,
        -Vec3::Y,
        Vec3::Z,
        -Vec3::Z,
        Vec3::new(0.3, 0.7, -0.648_074).normalize(),
        Vec3::new(-0.8, -0.2, 0.565_685).normalize(),
    ];
    for dir in test_dirs {
        let v = Vertex {
            position: [1.25, -2.5, 3.75],
            normal: dir.to_array(),
            uv: test_uv0,
            uv1: [0.25, 0.75],
            joints: [0; 4],
            color: [u16::MAX, 32768, 0, u16::MAX],
            weights: [0.0; 4],
            tangent: [dir.x, dir.y, dir.z, -1.0],
        };
        let sv = StaticVertex::from_vertex(&v);
        assert_eq!(sv.position, v.position);
        assert_eq!(
            sv.uv.map(f32::to_bits),
            test_uv0.map(f32::to_bits),
            "StaticVertex must preserve full f32x2 UV0 precision bit-for-bit"
        );
        let decoded_n = decode_oct([sv.oct_nrm_tan[0], sv.oct_nrm_tan[1]]);
        let decoded_t = decode_oct([sv.oct_nrm_tan[2], sv.oct_nrm_tan[3]]);
        assert!(
            (decoded_n - dir).length() < 1e-4,
            "octahedral normal error too large for {dir:?}: got {decoded_n:?}"
        );
        assert!(
            (decoded_t - dir).length() < 1e-4,
            "octahedral tangent error too large for {dir:?}: got {decoded_t:?}"
        );
        assert_eq!(sv.tangent_sign, -1.0);
        assert_eq!(sv.color, [255, 128, 0, 255]);
    }
    let zero_tan_sv = StaticVertex::from_vertex(&Vertex {
        position: [0.0; 3],
        normal: [0.0, 1.0, 0.0],
        uv: [0.0; 2],
        uv1: [0.0; 2],
        joints: [0; 4],
        color: DEFAULT_VERTEX_COLOR,
        weights: [0.0; 4],
        tangent: [0.0; 4],
    });
    assert_eq!(zero_tan_sv.tangent_sign, 0.0);

    // 3. Static Mesh retains compact 12B cpu_positions (zero 88B cpu_vertices) while exact
    // ray picking and decal projection continue working bit-identically.
    let Ok(mut renderer) = pollster::block_on(SceneRenderer::create_native_offscreen([64, 64]))
    else {
        return;
    };
    renderer.set_grid(false);
    renderer.set_gizmos(false);
    renderer
        .set_camera(
            &serde_json::json!({
                "projection": "perspective",
                "target": [0.0, 0.0, 0.0],
                "yaw": 0.0,
                "pitch": 0.0,
                "distance": 4.0,
                "ortho_height": 2.0,
                "fov_y": 0.8,
                "near": 0.05,
                "far": 100.0
            })
            .to_string(),
        )
        .unwrap();

    let mesh_id = format!("{:064x}", 0x4B01u64);
    let box_asset = {
        use engine_assets::moldpack::{PackAsset, PackMaterial, PackMesh, PackSubMesh};
        let (hx, hy, hz) = (0.5f32, 0.5f32, 0.5f32);
        let faces: [([f32; 3], [[f32; 3]; 4]); 6] = [
            (
                [0.0, 0.0, 1.0],
                [[-hx, -hy, hz], [hx, -hy, hz], [hx, hy, hz], [-hx, hy, hz]],
            ),
            (
                [0.0, 0.0, -1.0],
                [
                    [hx, -hy, -hz],
                    [-hx, -hy, -hz],
                    [-hx, hy, -hz],
                    [hx, hy, -hz],
                ],
            ),
            (
                [1.0, 0.0, 0.0],
                [[hx, -hy, hz], [hx, -hy, -hz], [hx, hy, -hz], [hx, hy, hz]],
            ),
            (
                [-1.0, 0.0, 0.0],
                [
                    [-hx, -hy, -hz],
                    [-hx, -hy, hz],
                    [-hx, hy, hz],
                    [-hx, hy, -hz],
                ],
            ),
            (
                [0.0, 1.0, 0.0],
                [[-hx, hy, hz], [hx, hy, hz], [hx, hy, -hz], [-hx, hy, -hz]],
            ),
            (
                [0.0, -1.0, 0.0],
                [
                    [-hx, -hy, -hz],
                    [hx, -hy, -hz],
                    [hx, -hy, hz],
                    [-hx, -hy, hz],
                ],
            ),
        ];
        let mut positions = Vec::with_capacity(24);
        let mut normals = Vec::with_capacity(24);
        let mut indices = Vec::with_capacity(36);
        for (face_i, (n, verts)) in faces.iter().enumerate() {
            let base = (face_i * 4) as u32;
            for &p in verts {
                positions.push(p);
                normals.push(*n);
            }
            indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
        }
        PackAsset {
            name: "compact_static_box".into(),
            materials: vec![PackMaterial {
                name: Some("compact_static_box_mat".into()),
                base_color: [0.8, 0.4, 0.2, 1.0],
                metallic: 0.1,
                roughness: 0.55,
                ..PackMaterial::default()
            }],
            textures: Vec::new(),
            lods: vec![PackMesh {
                name: "compact_static_box_mesh".into(),
                lod_level: 0,
                positions,
                normals,
                uvs: vec![[0.0, 0.0]; 24],
                tangents: vec![[1.0, 0.0, 0.0, 1.0]; 24],
                colors: Vec::new(),
                indices,
                submeshes: vec![PackSubMesh {
                    material_index: 0,
                    material_slot: 0,
                    index_offset: 0,
                    index_count: 36,
                }],
                bounds: ([-hx, -hy, -hz], [hx, hy, hz]),
                max_distance_error: 0.0,
                max_normal_error_deg: 0.0,
            }],
            colliders: Vec::new(),
            skin: None,
        }
    };
    renderer
        .import_prepared_mesh(
            &mesh_id,
            PreparedMesh::from_moldpack_asset(&box_asset, 0, &[], false).unwrap(),
        )
        .unwrap();

    let asset = renderer.assets.get(&mesh_id).expect("static mesh loaded");
    assert_eq!(asset.parts.len(), 1);
    let part = &asset.parts[0];
    assert!(part.compact_vertices);
    assert!(
        part.cpu_vertices.is_empty(),
        "static mesh must not retain 88B cpu_vertices"
    );
    assert_eq!(part.cpu_positions.len(), part.vertex_count());
    assert_eq!(
        part.cpu_vertex_bytes(),
        part.vertex_count() * std::mem::size_of::<[f32; 3]>()
    );
    assert!(part.cpu_vertex_bytes() * 7 < part.vertex_count() * std::mem::size_of::<Vertex>());

    // Built-in unit cube/sphere/curved meshes also drop 88B cpu_vertices.
    assert!(renderer.cube.cpu_vertices.is_empty());
    assert!(!renderer.cube.cpu_positions.is_empty());
    assert!(renderer.sphere.cpu_vertices.is_empty());
    assert!(!renderer.sphere.cpu_positions.is_empty());

    // Exact ray picking and decal clipping against the static mesh backed only by 12B cpu_positions.
    let mut png = Vec::new();
    image::RgbaImage::from_pixel(4, 4, image::Rgba([255, 64, 64, 255]))
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .unwrap();
    let decal_tex_id = format!("{:064x}", 0x4B02u64);
    renderer.import_texture(&decal_tex_id, &png).unwrap();

    let entities: Vec<RenderEntity> = vec![
        serde_json::from_value(serde_json::json!({
            "id": "4b000000-0000-4000-8000-000000000001",
            "label": "StaticReceiver",
            "kind": "mesh",
            "mesh_id": mesh_id,
            "translation": [0.0, 0.0, 0.0],
            "rotation": [0.0, 0.0, 0.0, 1.0],
            "scale": [1.0, 1.0, 1.0],
            "color": [0.8, 0.8, 0.8],
            "role": "prop",
            "active": true
        }))
        .unwrap(),
        serde_json::from_value(serde_json::json!({
            "id": "4b000000-0000-4000-8000-000000000002",
            "label": "StaticDecal",
            "kind": "decal",
            "translation": [0.0, 0.0, 0.5],
            "rotation": [0.0, 0.0, 0.0, 1.0],
            "scale": [0.6, 0.6, 0.4],
            "color": [1.0, 1.0, 1.0],
            "role": "effect",
            "active": true,
            "decal": {
                "receiver": "4b000000-0000-4000-8000-000000000001",
                "texture": decal_tex_id,
                "size": [0.6, 0.6, 0.4],
                "color": [1.0, 1.0, 1.0, 1.0],
                "normal_cos": 0.0,
                "offset": 0.002
            }
        }))
        .unwrap(),
    ];

    let picked = renderer.pick(&entities, 0.5, 0.5);
    assert_eq!(
        picked, "4b000000-0000-4000-8000-000000000001",
        "ray picking must hit static mesh backed by 12B cpu_positions (got {picked:?})"
    );

    renderer.draw_entities(&entities, &[]).unwrap();
    let caps: serde_json::Value = serde_json::from_str(&renderer.capabilities_json()).unwrap();
    assert!(
        caps["effects_expansion"]["decal_output_triangles"]
            .as_u64()
            .unwrap_or(0)
            > 0,
        "decal clipping against static mesh backed by 12B cpu_positions must emit triangles ({caps})"
    );
}
