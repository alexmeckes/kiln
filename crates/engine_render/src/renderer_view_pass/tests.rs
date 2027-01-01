use super::super::*;
use super::order_opaque_batches_front_to_back;

fn test_batch(bounds: Option<(Vec3, Vec3)>, blended: bool) -> Batch {
    Batch {
        static_instances: None,
        static_buffer_id: 0,
        static_bounds: None,
        lod_chain: None,
        casts_shadow: true,
        is_dynamic: false,
        world_bounds: bounds,
        skin: None,
        morph: None,
        material: Arc::new(MaterialKey {
            textures: [TextureKey::White; 5],
            parameters: [0; 52],
            program: None,
            program_parameters: [0; 64],
            program_textures: [TextureKey::White; 4],
            program_data: [false; 4],
            environment_texture: TextureKey::White,
            lightmap_texture: TextureKey::White,
            environment_parameters: [0; 52],
            toon_parameters: [0; toon::PARAMETER_COUNT],
            toon_palette: TextureKey::White,
        }),
        material_slot: 0,
        bindless_material_slot: None,
        baked_bindless_slot: None,
        has_splatmap: false,
        blended,
        cull_back: !blended,
        geometry: Geometry::Cube,
        start: 0,
        end: 1,
    }
}

#[test]
fn wave29_order_opaque_batches_front_to_back_sorts_near_mid_far_ties_and_none() {
    let batches = [
        // 0: far (z in [-13, -11])
        test_batch(
            Some((Vec3::new(-1., -1., -13.), Vec3::new(1., 1., -11.))),
            false,
        ),
        // 1: unbounded (skinned / vertex-deformed -> None)
        test_batch(None, false),
        // 2: mid (z in [-9, -7])
        test_batch(
            Some((Vec3::new(-1., -1., -9.), Vec3::new(1., 1., -7.))),
            false,
        ),
        // 3: transparent (must be excluded from opaque order)
        test_batch(
            Some((Vec3::new(-1., -1., -2.), Vec3::new(1., 1., -1.))),
            true,
        ),
        // 4: near (z in [-5, -3])
        test_batch(
            Some((Vec3::new(-1., -1., -5.), Vec3::new(1., 1., -3.))),
            false,
        ),
        // 5: equal-distance tie with batch 2 (must preserve original index order: 2 before 5)
        test_batch(
            Some((Vec3::new(-1., -1., -9.), Vec3::new(1., 1., -7.))),
            false,
        ),
        // 6: non-finite bounds (sorted safely with None after finite bounds, preserving index order 1 before 6)
        test_batch(Some((Vec3::splat(f32::NAN), Vec3::ONE)), false),
    ];

    let mut out = Vec::with_capacity(8);
    let initial_ptr = out.as_ptr();
    order_opaque_batches_front_to_back(&batches, Vec3::ZERO, &mut out);
    assert_eq!(out, vec![4, 2, 5, 0, 1, 6]);
    assert_eq!(out.as_ptr(), initial_ptr, "scratch Vec must not reallocate");

    // Reversing camera side to z = -15 flips near/far order cleanly while preserving tie & None order.
    order_opaque_batches_front_to_back(&batches, Vec3::new(0., 0., -15.), &mut out);
    assert_eq!(out, vec![0, 2, 5, 4, 1, 6]);
    assert_eq!(out.as_ptr(), initial_ptr);
}

#[test]
fn upload_cache_skips_unchanged_and_reuploads_on_change_or_resize() {
    let mut cache = UploadCache::<[f32; 4]>::default();
    let frame_a = [[1.0, 2.0, 3.0, 4.0], [5.0, 6.0, 7.0, 8.0]];
    let frame_b = [[1.0, 2.0, 3.0, 4.0], [5.0, 6.0, 7.0, 9.0]];
    assert!(!cache.record_for_test(&[], false));
    assert!(cache.record_for_test(&frame_a, false));
    assert!(!cache.record_for_test(&frame_a, false));
    assert!(cache.record_for_test(&frame_a, true));
    assert!(!cache.record_for_test(&frame_a, false));
    assert!(cache.record_for_test(&frame_b, false));
    cache.invalidate();
    assert!(cache.record_for_test(&frame_b, false));
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn static_camera_uniforms_skip_redundant_uploads_and_preserve_pixels() {
    let Ok(mut renderer) = pollster::block_on(SceneRenderer::create_native_offscreen([64, 64]))
    else {
        return;
    };
    let entity = RenderEntity {
        id: "e6100000-0000-4000-8000-000000000001".into(),
        label: "Cube".into(),
        kind: "box".into(),
        role: "decoration".into(),
        active: true,
        color: [0.3, 0.6, 0.9],
        roughness: 0.5,
        metallic: 0.0,
        material_override: false,
        translation: [0.0, 0.0, 0.0],
        rotation: [0.0, 0.0, 0.0, 1.0],
        scale: [1.0, 1.0, 1.0],
        world_matrix: Some(Mat4::IDENTITY.to_cols_array_2d()),
        color_texture: None,
        material_features: None,
        surface: None,
        light: None,
        light2d: None,
        light2d_environment: None,
        light2d_occluder: None,
        light2d_receiver: None,
        environment_lighting: None,
        reflection_probe: None,
        lightmap: None,
        decal: None,
        debug_draw: None,
        gpu_particle_emitter: None,
        gpu_particle_state: None,
        instance_set: None,
        instance_burst: None,
        vat_crowd: None,
        procedural_mesh: None,
        terrain: None,
        mesh_id: None,
        mesh_node: None,
        mesh_lod: None,
        lod: None,
        camera2d: None,
        skin: None,
        morph_weights: None,
        sprite: None,
        tilemap: None,
        sprite_skin: None,
        render_pipeline: None,
        view_texture: None,
        pixel_snap: None,
        dither_fade: None,
    };
    let entities = [entity];
    pollster::block_on(renderer.prepare_scene_render_pipeline(&entities).unwrap()).unwrap();
    renderer.draw_entities(&entities, &[]).unwrap();
    let first_hash = renderer.capture_rgba().unwrap().pixel_sha256();
    let uploads_after_first = renderer.camera_uniform_uploads;
    assert_eq!(uploads_after_first, 1);

    renderer.draw_entities(&entities, &[]).unwrap();
    let second_hash = renderer.capture_rgba().unwrap().pixel_sha256();
    assert_eq!(second_hash, first_hash);
    assert_eq!(
        renderer.camera_uniform_uploads, uploads_after_first,
        "identical static frame must skip redundant camera uniform buffer upload"
    );

    renderer.set_presentation_time(1.5).unwrap();
    renderer.draw_entities(&entities, &[]).unwrap();
    assert_eq!(
        renderer.camera_uniform_uploads,
        uploads_after_first + 1,
        "changed presentation_time must trigger camera uniform upload"
    );
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn bvh_culling_and_transparent_coalescing_preserve_pixels_and_reuse_bvh_cache() {
    let Ok(mut renderer) = pollster::block_on(SceneRenderer::create_native_offscreen([64, 64]))
    else {
        return;
    };
    renderer
        .set_camera(
            &serde_json::json!({
                "projection": "perspective",
                "target": [0.0, 0.0, 0.0],
                "yaw": 0.4,
                "pitch": 0.35,
                "distance": 12.0,
                "ortho_height": 10.0,
                "fov_y": 0.8,
                "near": 0.1,
                "far": 80.0
            })
            .to_string(),
        )
        .unwrap();

    let mut entities = Vec::new();
    // 256 opaque boxes across world grid (partially visible) + 8 adjacent transparent boxes near origin.
    for i in 0..264usize {
        let transparent = i >= 256;
        let (x, y, z) = if transparent {
            let k = (i - 256) as f32;
            (k * 0.35 - 1.2, 0.2, -k * 0.25)
        } else {
            let gx = i % 16;
            let gz = i / 16;
            ((gx as f32 - 7.5) * 4.5, 0.0, (gz as f32 - 7.5) * 4.5)
        };
        let mut features = engine_model::MaterialFeatures::default();
        if transparent {
            features.alpha_mode = engine_model::AlphaMode::Blend;
            features.opacity = 0.6;
        } else {
            features.emissive = [(i / 16) as f32 * 0.02, 0.0, 0.0];
        }
        entities.push(RenderEntity {
            id: format!("e6110000-0000-4000-8000-{i:012}"),
            label: format!("Obj {i}"),
            kind: "box".into(),
            role: "decoration".into(),
            active: true,
            color: [0.3, 0.6, 0.85],
            roughness: 0.55,
            metallic: 0.05,
            material_override: false,
            translation: [x, y, z],
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: [0.9, 0.9, 0.9],
            world_matrix: Some(
                Mat4::from_scale_rotation_translation(
                    Vec3::splat(0.9),
                    glam::Quat::IDENTITY,
                    Vec3::new(x, y, z),
                )
                .to_cols_array_2d(),
            ),
            color_texture: None,
            material_features: Some(Box::new(features)),
            surface: None,
            light: None,
            light2d: None,
            light2d_environment: None,
            light2d_occluder: None,
            light2d_receiver: None,
            environment_lighting: None,
            reflection_probe: None,
            lightmap: None,
            decal: None,
            debug_draw: None,
            gpu_particle_emitter: None,
            gpu_particle_state: None,
            instance_set: None,
            instance_burst: None,
            vat_crowd: None,
            procedural_mesh: None,
            terrain: None,
            mesh_id: None,
            mesh_node: None,
            mesh_lod: None,
            lod: None,
            camera2d: None,
            skin: None,
            morph_weights: None,
            sprite: None,
            tilemap: None,
            sprite_skin: None,
            render_pipeline: None,
            view_texture: None,
            pixel_snap: None,
            dither_fade: None,
        });
    }

    pollster::block_on(renderer.prepare_scene_render_pipeline(&entities).unwrap()).unwrap();
    renderer.draw_entities(&entities, &[]).unwrap();
    let hash1 = renderer.capture_rgba().unwrap().pixel_sha256();
    let batch_rebuilds_1 = renderer.scene_bvh.batch_rebuilds;
    let inst_rebuilds_1 = renderer.scene_bvh.instance_rebuilds;
    assert_eq!(batch_rebuilds_1, 1);
    assert_eq!(inst_rebuilds_1, 1);
    assert!(
        renderer.main_culled_instances > 100,
        "expected BVH to cull offscreen instances, got {}",
        renderer.main_culled_instances
    );
    // 16 opaque district batches + 1 coalesced transparent batch (8 matching transparent boxes -> 1 batch!).
    assert_eq!(
        renderer.mesh_batch_count, 17,
        "expected 16 opaque batches + 1 coalesced transparent batch"
    );

    // Second identical static frame must hit both BVH caches with zero rebuilds and identical pixels.
    renderer.draw_entities(&entities, &[]).unwrap();
    let hash2 = renderer.capture_rgba().unwrap().pixel_sha256();
    assert_eq!(hash2, hash1);
    assert_eq!(renderer.scene_bvh.batch_rebuilds, batch_rebuilds_1);
    assert_eq!(renderer.scene_bvh.instance_rebuilds, inst_rebuilds_1);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn render_bundle_cache_hits_on_static_frames_and_invalidates_on_state_changes() {
    let Ok(mut renderer) = pollster::block_on(SceneRenderer::create_native_offscreen([64, 64]))
    else {
        return;
    };
    let make_box = |idx: usize, x: f32, color: [f32; 3], emissive: f32| RenderEntity {
        id: format!("e6200000-0000-4000-8000-{idx:012}"),
        label: format!("Box {idx}"),
        kind: "box".into(),
        role: "decoration".into(),
        active: true,
        color,
        roughness: 0.5,
        metallic: 0.05,
        material_override: false,
        translation: [x, 0.0, 0.0],
        rotation: [0.0, 0.0, 0.0, 1.0],
        scale: [0.9, 0.9, 0.9],
        world_matrix: Some(
            Mat4::from_scale_rotation_translation(
                Vec3::splat(0.9),
                glam::Quat::IDENTITY,
                Vec3::new(x, 0.0, 0.0),
            )
            .to_cols_array_2d(),
        ),
        color_texture: None,
        material_features: Some(Box::new(engine_model::MaterialFeatures {
            emissive: [emissive, 0.0, 0.0],
            ..Default::default()
        })),
        surface: None,
        light: None,
        light2d: None,
        light2d_environment: None,
        light2d_occluder: None,
        light2d_receiver: None,
        environment_lighting: None,
        reflection_probe: None,
        lightmap: None,
        decal: None,
        debug_draw: None,
        gpu_particle_emitter: None,
        gpu_particle_state: None,
        instance_set: None,
        instance_burst: None,
        vat_crowd: None,
        procedural_mesh: None,
        terrain: None,
        mesh_id: None,
        mesh_node: None,
        mesh_lod: None,
        lod: None,
        camera2d: None,
        skin: None,
        morph_weights: None,
        sprite: None,
        tilemap: None,
        sprite_skin: None,
        render_pipeline: None,
        view_texture: None,
        pixel_snap: None,
        dither_fade: None,
    };
    let mut entities = vec![
        make_box(1, -1.2, [0.3, 0.6, 0.9], 0.0),
        make_box(2, 1.2, [0.8, 0.4, 0.3], 0.1),
    ];
    pollster::block_on(renderer.prepare_scene_render_pipeline(&entities).unwrap()).unwrap();

    // Baseline direct (non-bundle) capture for pixel-exact comparison.
    renderer.set_render_bundles_enabled(false);
    renderer.draw_entities(&entities, &[]).unwrap();
    let direct_sha = renderer.capture_rgba().unwrap().pixel_sha256();
    assert_eq!(renderer.render_bundle_misses(), 0);
    assert_eq!(renderer.render_bundle_hits(), 0);

    // Enable RenderBundles: first frame misses & builds, second frame hits with identical pixels.
    renderer.set_render_bundles_enabled(true);
    renderer.draw_entities(&entities, &[]).unwrap();
    let bundle_sha_1 = renderer.capture_rgba().unwrap().pixel_sha256();
    assert_eq!(
        bundle_sha_1, direct_sha,
        "RenderBundle must match direct pass bit-for-bit"
    );
    let misses_1 = renderer.render_bundle_misses();
    let hits_1 = renderer.render_bundle_hits();
    assert_eq!(misses_1, 1);
    assert_eq!(hits_1, 0);

    renderer.draw_entities(&entities, &[]).unwrap();
    let bundle_sha_2 = renderer.capture_rgba().unwrap().pixel_sha256();
    assert_eq!(bundle_sha_2, direct_sha);
    assert_eq!(renderer.render_bundle_misses(), misses_1);
    assert_eq!(renderer.render_bundle_hits(), hits_1 + 1);

    // 1. Debug overlay toggle invalidates cached bundle.
    let inv_before = renderer.render_bundle_invalidations();
    renderer.set_grid(false);
    assert!(renderer.render_bundle_invalidations() > inv_before);
    renderer.draw_entities(&entities, &[]).unwrap();
    assert_eq!(renderer.render_bundle_misses(), misses_1 + 1);

    // 2. Material change invalidates / rebuilds cached bundle.
    let misses_after_grid = renderer.render_bundle_misses();
    entities[1].material_features.as_mut().unwrap().emissive = [0.4, 0.1, 0.0];
    renderer.draw_entities(&entities, &[]).unwrap();
    assert_eq!(renderer.render_bundle_misses(), misses_after_grid + 1);

    // 3. Mesh/geometry change rebuilds cached bundle.
    let misses_after_mat = renderer.render_bundle_misses();
    entities[0].kind = "sphere".into();
    renderer.draw_entities(&entities, &[]).unwrap();
    assert_eq!(renderer.render_bundle_misses(), misses_after_mat + 1);

    // 4. Surface resize invalidates cached bundle cleanly.
    let misses_after_mesh = renderer.render_bundle_misses();
    let inv_before_resize = renderer.render_bundle_invalidations();
    renderer.resize(80, 80).unwrap();
    assert!(renderer.render_bundle_invalidations() > inv_before_resize);
    renderer.draw_entities(&entities, &[]).unwrap();
    assert_eq!(renderer.render_bundle_misses(), misses_after_mesh + 1);
    assert!(renderer.fault.lock().unwrap().is_none());
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn gpu_compute_frustum_culling_matches_cpu_bvh_fallback_bit_for_bit() {
    let Ok(mut renderer) = pollster::block_on(SceneRenderer::create_native_offscreen([64, 64]))
    else {
        return;
    };
    renderer.set_grid(false);
    renderer.set_gizmos(false);

    // 1,024 dynamic opaque boxes sharing a single material across a wide world grid
    // (>= GPU_CULL_MIN_BATCH_INSTANCES = 512) so the batch always intersects the frustum.
    let mut entities = Vec::with_capacity(1024);
    for i in 0..1024usize {
        let gx = i % 32;
        let gz = i / 32;
        let x = (gx as f32 - 15.5) * 3.5;
        let z = (gz as f32 - 15.5) * 3.5;
        let y = ((gx + gz) % 4) as f32 * 0.3;
        entities.push(RenderEntity {
            id: format!("e6210000-0000-4000-8000-{i:012}"),
            label: format!("Inst {i}"),
            kind: "box".into(),
            role: "decoration".into(),
            active: true,
            color: [
                0.25 + (gx % 4) as f32 * 0.18,
                0.4 + (gz % 4) as f32 * 0.14,
                0.75,
            ],
            roughness: 0.55,
            metallic: 0.05,
            material_override: false,
            translation: [x, y, z],
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: [0.85, 0.85, 0.85],
            world_matrix: Some(
                Mat4::from_scale_rotation_translation(
                    Vec3::splat(0.85),
                    glam::Quat::IDENTITY,
                    Vec3::new(x, y, z),
                )
                .to_cols_array_2d(),
            ),
            color_texture: None,
            material_features: None,
            surface: None,
            light: None,
            light2d: None,
            light2d_environment: None,
            light2d_occluder: None,
            light2d_receiver: None,
            environment_lighting: None,
            reflection_probe: None,
            lightmap: None,
            decal: None,
            debug_draw: None,
            gpu_particle_emitter: None,
            gpu_particle_state: None,
            instance_set: None,
            instance_burst: None,
            vat_crowd: None,
            procedural_mesh: None,
            terrain: None,
            mesh_id: None,
            mesh_node: None,
            mesh_lod: None,
            lod: None,
            camera2d: None,
            skin: None,
            morph_weights: None,
            sprite: None,
            tilemap: None,
            sprite_skin: None,
            render_pipeline: None,
            view_texture: None,
            pixel_snap: None,
            dither_fade: None,
        });
    }
    pollster::block_on(renderer.prepare_scene_render_pipeline(&entities).unwrap()).unwrap();

    let cam = |yaw: f32| {
        serde_json::json!({
            "projection": "perspective",
            "target": [0.0, 0.0, 0.0],
            "yaw": yaw,
            "pitch": 0.42,
            "distance": 18.0,
            "ortho_height": 10.0,
            "fov_y": 0.8,
            "near": 0.1,
            "far": 70.0
        })
        .to_string()
    };

    for yaw in [0.3_f32, 1.1, 2.2] {
        renderer.set_camera(&cam(yaw)).unwrap();
        renderer.set_gpu_culling_enabled(false);
        renderer.draw_entities(&entities, &[]).unwrap();
        let cpu_sha = renderer.capture_rgba().unwrap().pixel_sha256();
        assert!(
            renderer.main_culled_instances() > 400,
            "CPU BVH fallback must cull offscreen instances"
        );

        renderer.set_gpu_culling_enabled(true);
        let disp_before = renderer.gpu_cull_dispatches();
        renderer.draw_entities(&entities, &[]).unwrap();
        let gpu_sha = renderer.capture_rgba().unwrap().pixel_sha256();
        assert_eq!(
            gpu_sha, cpu_sha,
            "GPU compute frustum culling must match CPU BVH fallback bit-for-bit at yaw={yaw}"
        );
        if renderer.gpu_culling_supported() {
            assert_eq!(
                renderer.gpu_cull_dispatches(),
                disp_before + 1,
                "GPU compute culling must dispatch on camera change"
            );
            // Repeating the exact static frame must skip redundant GPU compute dispatch and hit RenderBundle.
            let hits_before = renderer.render_bundle_hits();
            renderer.draw_entities(&entities, &[]).unwrap();
            let gpu_sha_repeat = renderer.capture_rgba().unwrap().pixel_sha256();
            assert_eq!(gpu_sha_repeat, cpu_sha);
            assert_eq!(renderer.gpu_cull_dispatches(), disp_before + 1);
            assert_eq!(renderer.render_bundle_hits(), hits_before + 1);
        }
    }
    assert!(renderer.fault.lock().unwrap().is_none());
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn shadow_render_bundle_cache_hits_and_invalidates_across_cascades_and_local_faces() {
    let Ok(mut renderer) = pollster::block_on(SceneRenderer::create_native_offscreen([64, 64]))
    else {
        return;
    };
    renderer.set_grid(false);
    renderer.set_gizmos(false);
    // Exercise shadow RenderBundle replay explicitly without static shadow-map pass skipping.
    renderer.set_shadow_cache_enabled(false);
    let cam = |yaw: f32| {
        serde_json::json!({
            "projection": "perspective",
            "target": [0.0, 0.0, 0.0],
            "yaw": yaw,
            "pitch": 0.48,
            "distance": 16.0,
            "ortho_height": 10.0,
            "fov_y": 0.8,
            "near": 0.1,
            "far": 80.0
        })
        .to_string()
    };
    renderer.set_camera(&cam(0.5)).unwrap();

    let make_entity = |idx: usize, pos: [f32; 3], scale: [f32; 3], color: [f32; 3]| RenderEntity {
        id: format!("e6300000-0000-4000-8000-{idx:012}"),
        label: format!("ShadowEnt {idx}"),
        kind: "box".into(),
        role: "decoration".into(),
        active: true,
        color,
        roughness: 0.65,
        metallic: 0.05,
        material_override: false,
        translation: pos,
        rotation: [0.0, 0.0, 0.0, 1.0],
        scale,
        world_matrix: Some(
            Mat4::from_scale_rotation_translation(
                Vec3::from_array(scale),
                glam::Quat::IDENTITY,
                Vec3::from_array(pos),
            )
            .to_cols_array_2d(),
        ),
        color_texture: None,
        material_features: Some(Box::new(engine_model::MaterialFeatures::default())),
        surface: None,
        light: None,
        light2d: None,
        light2d_environment: None,
        light2d_occluder: None,
        light2d_receiver: None,
        environment_lighting: None,
        reflection_probe: None,
        lightmap: None,
        decal: None,
        debug_draw: None,
        gpu_particle_emitter: None,
        gpu_particle_state: None,
        instance_set: None,
        instance_burst: None,
        vat_crowd: None,
        procedural_mesh: None,
        terrain: None,
        mesh_id: None,
        mesh_node: None,
        mesh_lod: None,
        lod: None,
        camera2d: None,
        skin: None,
        morph_weights: None,
        sprite: None,
        tilemap: None,
        sprite_skin: None,
        render_pipeline: None,
        view_texture: None,
        pixel_snap: None,
        dither_fade: None,
    };

    let pipeline_with = |dir: [f64; 3], map_size: u32| -> Box<engine_model::RenderPipeline> {
        Box::new(
            engine_model::RenderPipeline::parse_value(serde_json::json!({
                "hdr": "off",
                "environment": {
                    "light_direction": dir,
                    "light_color": [3.4, 3.3, 3.1],
                    "ambient": [0.16, 0.18, 0.22],
                    "fog_density": 0.0,
                    "shadows": true,
                    "shadow": {
                        "bounds": { "center": [0.0, 0.0, 0.0], "radius": 24.0 },
                        "map_size": map_size,
                        "snap": true,
                        "cascades": 2,
                        "cascade_split": 0.3,
                        "cascade_blend": 0.1
                    }
                },
                "views": []
            }))
            .unwrap(),
        )
    };

    let mut ground = make_entity(1, [0.0, -0.75, 0.0], [32.0, 0.5, 32.0], [0.55, 0.55, 0.58]);
    ground.render_pipeline = Some(pipeline_with([0.55, 0.8, 0.25], 512));

    let caster_a = make_entity(2, [-2.0, 1.0, -1.0], [1.2, 2.0, 1.2], [0.8, 0.35, 0.3]);
    let caster_b = make_entity(3, [2.2, 0.9, 1.4], [1.1, 1.8, 1.1], [0.3, 0.65, 0.85]);
    // Overhead caster so the +Y point-light shadow face is also populated (all 9 shadow frustums active).
    let caster_top = make_entity(7, [0.0, 8.5, 0.0], [3.0, 0.5, 3.0], [0.6, 0.6, 0.65]);

    let mut point_light = make_entity(4, [0.0, 4.5, 0.0], [1.0, 1.0, 1.0], [1.0, 1.0, 1.0]);
    point_light.kind = "empty".into();
    point_light.light = Some(Box::new(
        serde_json::from_value(serde_json::json!({
            "kind": "point",
            "color": [1.0, 0.94, 0.85],
            "intensity": 90.0,
            "range": 20.0,
            "cast_shadows": true
        }))
        .unwrap(),
    ));

    let mut spot_light = make_entity(5, [4.0, 6.0, 4.0], [1.0, 1.0, 1.0], [1.0, 1.0, 1.0]);
    spot_light.kind = "empty".into();
    spot_light.rotation = [
        -std::f32::consts::FRAC_1_SQRT_2,
        0.0,
        0.0,
        std::f32::consts::FRAC_1_SQRT_2,
    ];
    spot_light.world_matrix = Some(
        Mat4::from_scale_rotation_translation(
            Vec3::ONE,
            glam::Quat::from_array(spot_light.rotation),
            Vec3::from_array(spot_light.translation),
        )
        .to_cols_array_2d(),
    );
    spot_light.light = Some(Box::new(
        serde_json::from_value(serde_json::json!({
            "kind": "spot",
            "color": [0.85, 0.92, 1.0],
            "intensity": 120.0,
            "range": 24.0,
            "inner_cone": 0.35,
            "outer_cone": 0.78,
            "cast_shadows": true
        }))
        .unwrap(),
    ));

    let mut entities = vec![
        ground,
        caster_a,
        caster_b,
        caster_top,
        point_light,
        spot_light,
    ];
    pollster::block_on(renderer.prepare_scene_render_pipeline(&entities).unwrap()).unwrap();

    // Direct baseline (bundles disabled).
    renderer.set_render_bundles_enabled(false);
    renderer.draw_entities(&entities, &[]).unwrap();
    let direct_sha = renderer.capture_rgba().unwrap().pixel_sha256();
    assert_eq!(renderer.shadow_render_bundle_misses(), 0);
    assert_eq!(renderer.shadow_render_bundle_hits(), 0);

    // Enable bundles: 2 directional cascades + 6 point faces + 1 spot face = 9 shadow bundles.
    renderer.set_render_bundles_enabled(true);
    renderer.draw_entities(&entities, &[]).unwrap();
    let bundle_sha_1 = renderer.capture_rgba().unwrap().pixel_sha256();
    assert_eq!(
        bundle_sha_1, direct_sha,
        "shadow RenderBundles must match direct shadow passes bit-for-bit"
    );
    assert_eq!(renderer.shadow_render_bundle_misses(), 9);
    assert_eq!(renderer.shadow_render_bundle_hits(), 0);

    // Static frame hits all 9 shadow bundles with zero rebuilds.
    renderer.draw_entities(&entities, &[]).unwrap();
    assert_eq!(renderer.capture_rgba().unwrap().pixel_sha256(), direct_sha);
    assert_eq!(renderer.shadow_render_bundle_misses(), 9);
    assert_eq!(renderer.shadow_render_bundle_hits(), 9);

    // Orbiting camera around fixed target keeps all 9 shadow projections identical -> 9 more hits.
    renderer.set_camera(&cam(1.25)).unwrap();
    renderer.draw_entities(&entities, &[]).unwrap();
    assert_eq!(renderer.shadow_render_bundle_misses(), 9);
    assert_eq!(renderer.shadow_render_bundle_hits(), 18);

    let caps: serde_json::Value = serde_json::from_str(&renderer.capabilities_json()).unwrap();
    assert_eq!(caps["render_bundles"]["shadow_hits"], 18);
    assert_eq!(caps["render_bundles"]["shadow_misses"], 9);
    assert_eq!(caps["render_bundles"]["shadow_cached"], 9);

    // 1. Light-projection change invalidates directional cascades (2 misses) while local faces hit (7 hits).
    entities[0].render_pipeline = Some(pipeline_with([-0.4, 0.85, 0.35], 512));
    renderer.draw_entities(&entities, &[]).unwrap();
    let rotated_bundle_sha = renderer.capture_rgba().unwrap().pixel_sha256();
    assert_eq!(renderer.shadow_render_bundle_misses(), 11);
    assert_eq!(renderer.shadow_render_bundle_hits(), 25);

    // Verify rotated light matches non-bundle direct baseline bit-for-bit.
    renderer.set_render_bundles_enabled(false);
    renderer.draw_entities(&entities, &[]).unwrap();
    let rotated_direct_sha = renderer.capture_rgba().unwrap().pixel_sha256();
    assert_eq!(rotated_bundle_sha, rotated_direct_sha);

    // Re-enable bundles for material, mesh, caster, and shadow-target invalidation checks.
    renderer.set_render_bundles_enabled(true);
    renderer.draw_entities(&entities, &[]).unwrap();

    // 2. Material change rebuilds shadow bundles.
    let misses_before_mat = renderer.shadow_render_bundle_misses();
    entities[1].material_features.as_mut().unwrap().emissive = [0.5, 0.1, 0.0];
    renderer.draw_entities(&entities, &[]).unwrap();
    assert!(renderer.shadow_render_bundle_misses() > misses_before_mat);

    // 3. Mesh change rebuilds shadow bundles.
    let misses_before_mesh = renderer.shadow_render_bundle_misses();
    entities[2].kind = "sphere".into();
    renderer.draw_entities(&entities, &[]).unwrap();
    assert!(renderer.shadow_render_bundle_misses() > misses_before_mesh);

    // 4. Adding a new caster rebuilds shadow bundles.
    let misses_before_caster = renderer.shadow_render_bundle_misses();
    entities.push(make_entity(
        6,
        [0.0, 1.2, -2.5],
        [0.9, 1.5, 0.9],
        [0.7, 0.7, 0.25],
    ));
    renderer.draw_entities(&entities, &[]).unwrap();
    assert!(renderer.shadow_render_bundle_misses() > misses_before_caster);

    // 5. Shadow-target size change cleanly invalidates & rebuilds shadow bundles.
    let inv_before_target = renderer.shadow_render_bundle_invalidations();
    let misses_before_target = renderer.shadow_render_bundle_misses();
    entities[0].render_pipeline = Some(pipeline_with([-0.4, 0.85, 0.35], 1024));
    pollster::block_on(renderer.prepare_scene_render_pipeline(&entities).unwrap()).unwrap();
    renderer.draw_entities(&entities, &[]).unwrap();
    let resized_bundle_sha = renderer.capture_rgba().unwrap().pixel_sha256();
    assert!(renderer.shadow_render_bundle_invalidations() > inv_before_target);
    assert!(renderer.shadow_render_bundle_misses() > misses_before_target);

    renderer.set_render_bundles_enabled(false);
    renderer.draw_entities(&entities, &[]).unwrap();
    assert_eq!(
        resized_bundle_sha,
        renderer.capture_rgba().unwrap().pixel_sha256(),
        "shadow RenderBundle after shadow-target resize must match direct pass bit-for-bit"
    );
    assert!(renderer.fault.lock().unwrap().is_none());
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn shadow_gpu_compute_frustum_culling_matches_cpu_fallback_bit_for_bit() {
    let Ok(mut renderer) = pollster::block_on(SceneRenderer::create_native_offscreen([64, 64]))
    else {
        return;
    };
    renderer.set_grid(false);
    renderer.set_gizmos(false);
    // Exercise shadow GPU compute frustum culling + RenderBundle replay explicitly.
    renderer.set_shadow_cache_enabled(false);

    let cam = |yaw: f32| {
        serde_json::json!({
            "projection": "perspective",
            "target": [0.0, 0.0, 0.0],
            "yaw": yaw,
            "pitch": 0.45,
            "distance": 22.0,
            "ortho_height": 12.0,
            "fov_y": 0.8,
            "near": 0.1,
            "far": 90.0
        })
        .to_string()
    };
    renderer.set_camera(&cam(0.4)).unwrap();

    let pipeline_with = |dir: [f64; 3]| -> Box<engine_model::RenderPipeline> {
        Box::new(
            engine_model::RenderPipeline::parse_value(serde_json::json!({
                "hdr": "off",
                "environment": {
                    "light_direction": dir,
                    "light_color": [3.5, 3.4, 3.2],
                    "ambient": [0.16, 0.18, 0.22],
                    "fog_density": 0.0,
                    "shadows": true,
                    "shadow": {
                        "bounds": { "center": [0.0, 0.0, 0.0], "radius": 28.0 },
                        "map_size": 512,
                        "snap": true,
                        "cascades": 2,
                        "cascade_split": 0.3,
                        "cascade_blend": 0.1
                    }
                },
                "views": []
            }))
            .unwrap(),
        )
    };

    // 1,024 shadow-casting boxes sharing one material across [-54, +54] (>= 512 threshold)
    // so the batch intersects both directional cascades AND the local spot light frustum.
    let mut entities = Vec::with_capacity(1026);
    for i in 0..1024usize {
        let gx = i % 32;
        let gz = i / 32;
        let x = (gx as f32 - 15.5) * 3.5;
        let z = (gz as f32 - 15.5) * 3.5;
        let y = 0.6 + ((gx + gz) % 4) as f32 * 0.25;
        entities.push(RenderEntity {
            id: format!("e6310000-0000-4000-8000-{i:012}"),
            label: format!("ShadowInst {i}"),
            kind: "box".into(),
            role: "decoration".into(),
            active: true,
            color: [0.32, 0.58, 0.82],
            roughness: 0.55,
            metallic: 0.05,
            material_override: false,
            translation: [x, y, z],
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: [0.85, 1.2, 0.85],
            world_matrix: Some(
                Mat4::from_scale_rotation_translation(
                    Vec3::new(0.85, 1.2, 0.85),
                    glam::Quat::IDENTITY,
                    Vec3::new(x, y, z),
                )
                .to_cols_array_2d(),
            ),
            color_texture: None,
            material_features: None,
            surface: None,
            light: None,
            light2d: None,
            light2d_environment: None,
            light2d_occluder: None,
            light2d_receiver: None,
            environment_lighting: None,
            reflection_probe: None,
            lightmap: None,
            decal: None,
            debug_draw: None,
            gpu_particle_emitter: None,
            gpu_particle_state: None,
            instance_set: None,
            instance_burst: None,
            vat_crowd: None,
            procedural_mesh: None,
            terrain: None,
            mesh_id: None,
            mesh_node: None,
            mesh_lod: None,
            lod: None,
            camera2d: None,
            skin: None,
            morph_weights: None,
            sprite: None,
            tilemap: None,
            sprite_skin: None,
            render_pipeline: None,
            view_texture: None,
            pixel_snap: None,
            dither_fade: None,
        });
    }
    // Ground plane + render pipeline entity.
    let mut ground = entities[0].clone();
    ground.id = "e6310000-0000-4000-8000-000000002000".into();
    ground.label = "ShadowGround".into();
    ground.color = [0.55, 0.57, 0.6];
    ground.translation = [0.0, -0.5, 0.0];
    ground.scale = [60.0, 0.5, 60.0];
    ground.world_matrix = Some(
        Mat4::from_scale_rotation_translation(
            Vec3::new(60.0, 0.5, 60.0),
            glam::Quat::IDENTITY,
            Vec3::new(0.0, -0.5, 0.0),
        )
        .to_cols_array_2d(),
    );
    ground.roughness = 0.9;
    ground.material_features = Some(Box::new(engine_model::MaterialFeatures::default()));
    ground.render_pipeline = Some(pipeline_with([0.55, 0.8, 0.25]));
    entities.push(ground);

    // Local shadow-casting spot light.
    let mut spot = entities[0].clone();
    spot.id = "e6310000-0000-4000-8000-000000002001".into();
    spot.label = "ShadowSpot".into();
    spot.kind = "empty".into();
    spot.translation = [4.0, 9.0, 4.0];
    spot.rotation = [
        -std::f32::consts::FRAC_1_SQRT_2,
        0.0,
        0.0,
        std::f32::consts::FRAC_1_SQRT_2,
    ];
    spot.scale = [1.0, 1.0, 1.0];
    spot.world_matrix = Some(
        Mat4::from_scale_rotation_translation(
            Vec3::ONE,
            glam::Quat::from_array(spot.rotation),
            Vec3::from_array(spot.translation),
        )
        .to_cols_array_2d(),
    );
    spot.light = Some(Box::new(
        serde_json::from_value(serde_json::json!({
            "kind": "spot",
            "color": [0.95, 0.92, 1.0],
            "intensity": 140.0,
            "range": 24.0,
            "inner_cone": 0.35,
            "outer_cone": 0.78,
            "cast_shadows": true
        }))
        .unwrap(),
    ));
    entities.push(spot);

    let ground_idx = entities.len() - 2;
    pollster::block_on(renderer.prepare_scene_render_pipeline(&entities).unwrap()).unwrap();

    for dir in [[0.55_f64, 0.8, 0.25], [-0.45, 0.85, 0.35], [0.2, 0.9, -0.5]] {
        entities[ground_idx].render_pipeline = Some(pipeline_with(dir));

        renderer.set_gpu_culling_enabled(false);
        renderer.set_render_bundles_enabled(false);
        renderer.draw_entities(&entities, &[]).unwrap();
        let cpu_sha = renderer.capture_rgba().unwrap().pixel_sha256();
        assert!(
            renderer.shadow_culled_instances() > 400,
            "CPU shadow fallback must cull off-cascade instances"
        );

        renderer.set_gpu_culling_enabled(true);
        renderer.set_render_bundles_enabled(true);
        let shadow_disp_before = renderer.shadow_gpu_cull_dispatches();
        renderer.draw_entities(&entities, &[]).unwrap();
        let gpu_sha = renderer.capture_rgba().unwrap().pixel_sha256();
        assert_eq!(
            gpu_sha, cpu_sha,
            "shadow GPU compute frustum culling + RenderBundles must match CPU fallback bit-for-bit for dir={dir:?}"
        );

        if renderer.gpu_culling_supported() {
            assert_eq!(
                renderer.shadow_gpu_cull_dispatches(),
                shadow_disp_before + 1,
                "shadow GPU cull must dispatch once on light change"
            );
            let caps: serde_json::Value =
                serde_json::from_str(&renderer.capabilities_json()).unwrap();
            assert!(
                caps["culling"]["shadow_gpu_culled_batches"]
                    .as_u64()
                    .unwrap_or(0)
                    >= 3,
                "expected >= 3 shadow GPU-culled batches (2 cascades + 1 spot face)"
            );
            assert!(
                caps["culling"]["shadow_gpu_culled_input_instances"]
                    .as_u64()
                    .unwrap_or(0)
                    >= 3072
            );

            // Repeating the static frame must skip shadow GPU compute dispatch and hit shadow RenderBundles.
            let skipped_before = renderer.shadow_gpu_cull_skipped_dispatches();
            let shadow_hits_before = renderer.shadow_render_bundle_hits();
            renderer.draw_entities(&entities, &[]).unwrap();
            assert_eq!(renderer.capture_rgba().unwrap().pixel_sha256(), cpu_sha);
            assert_eq!(
                renderer.shadow_gpu_cull_dispatches(),
                shadow_disp_before + 1
            );
            assert_eq!(
                renderer.shadow_gpu_cull_skipped_dispatches(),
                skipped_before + 1
            );
            assert_eq!(renderer.shadow_render_bundle_hits(), shadow_hits_before + 3);

            // Orbiting the camera with static lights must STILL skip shadow compute dispatch and hit shadow bundles.
            renderer.set_camera(&cam(0.9)).unwrap();
            renderer.draw_entities(&entities, &[]).unwrap();
            assert_eq!(
                renderer.shadow_gpu_cull_dispatches(),
                shadow_disp_before + 1
            );
            assert_eq!(
                renderer.shadow_gpu_cull_skipped_dispatches(),
                skipped_before + 2
            );
            assert_eq!(renderer.shadow_render_bundle_hits(), shadow_hits_before + 6);
            renderer.set_camera(&cam(0.4)).unwrap();
        }
    }
    assert!(renderer.fault.lock().unwrap().is_none());
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn zero_copy_presentation_ref_renders_identical_to_cloned_presentation() {
    let Ok(mut renderer) = pollster::block_on(SceneRenderer::create_native_offscreen([64, 64]))
    else {
        return;
    };
    let scene: engine_model::Scene = serde_json::from_value(serde_json::json!({
        "schema_version": 1,
        "id": "e6320000-0000-4000-8000-000000000000",
        "label": "Zero-copy presentation fixture",
        "entities": {
            "e6320000-0000-4000-8000-000000000001": {
                "label": "Box",
                "parent": null,
                "components": {
                    "engine.transform3d@1": {
                        "translation": [0.0, 0.5, 0.0],
                        "rotation": [0.0, 0.0, 0.0, 1.0],
                        "scale": [1.0, 1.0, 1.0]
                    },
                    "engine.presentation@1": { "role": "decoration", "active": true },
                    "engine.shape@1": { "kind": "box", "color": [0.35, 0.65, 0.85] }
                }
            }
        }
    }))
    .unwrap();
    let mut engine = engine_core::EngineBuilder::new().build(scene, 7).unwrap();
    engine
        .advance(1, engine_core::InputState::default())
        .unwrap();

    let ref_a = engine.presentation_ref();
    let ref_b = engine.presentation_ref();
    assert_eq!(
        ref_a.as_ptr(),
        ref_b.as_ptr(),
        "presentation_ref() must borrow the published slice in place without cloning"
    );
    assert_eq!(ref_a.len(), ref_b.len());

    pollster::block_on(renderer.prepare_scene_render_pipeline(ref_a).unwrap()).unwrap();
    renderer.draw_entities(ref_a, &[]).unwrap();
    let zero_copy_sha = renderer.capture_rgba().unwrap().pixel_sha256();

    let cloned = engine.presentation();
    assert_ne!(cloned.as_ptr(), ref_a.as_ptr());
    renderer.draw_entities(&cloned, &[]).unwrap();
    let cloned_sha = renderer.capture_rgba().unwrap().pixel_sha256();
    assert_eq!(zero_copy_sha, cloned_sha);
}

#[cfg(not(target_arch = "wasm32"))]
fn make_test_lod_pack_asset(
    name: &str,
    half_w: f32,
    height: f32,
    pyramid: bool,
) -> engine_assets::moldpack::PackAsset {
    use engine_assets::moldpack::{PackAsset, PackMaterial, PackMesh, PackSubMesh};
    let (positions, normals, indices, bounds) = if pyramid {
        (
            vec![
                [-half_w, 0.0, -half_w],
                [half_w, 0.0, -half_w],
                [half_w, 0.0, half_w],
                [-half_w, 0.0, half_w],
                [0.0, height, 0.0],
            ],
            vec![
                [0.0, -1.0, 0.0],
                [0.0, -1.0, 0.0],
                [0.0, -1.0, 0.0],
                [0.0, -1.0, 0.0],
                [0.0, 1.0, 0.0],
            ],
            vec![0, 1, 4, 1, 2, 4, 2, 3, 4, 3, 0, 4, 0, 2, 1, 0, 3, 2],
            ([-half_w, 0.0, -half_w], [half_w, height, half_w]),
        )
    } else {
        (
            vec![
                [-half_w, 0.0, -half_w],
                [half_w, 0.0, -half_w],
                [half_w, height, -half_w],
                [-half_w, height, -half_w],
                [-half_w, 0.0, half_w],
                [half_w, 0.0, half_w],
                [half_w, height, half_w],
                [-half_w, height, half_w],
            ],
            vec![[0.0, 1.0, 0.0]; 8],
            vec![
                0, 1, 2, 0, 2, 3, 4, 6, 5, 4, 7, 6, 0, 4, 5, 0, 5, 1, 2, 6, 7, 2, 7, 3, 0, 3, 7, 0,
                7, 4, 1, 5, 6, 1, 6, 2,
            ],
            ([-half_w, 0.0, -half_w], [half_w, height, half_w]),
        )
    };
    let vcount = positions.len();
    let icount = indices.len() as u32;
    PackAsset {
        name: name.into(),
        materials: vec![PackMaterial {
            name: Some("lod_mat".into()),
            base_color: [0.35, 0.65, 0.85, 1.0],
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
            uvs: vec![[0.0, 0.0]; vcount],
            tangents: vec![[1.0, 0.0, 0.0, 1.0]; vcount],
            colors: Vec::new(),
            indices,
            submeshes: vec![PackSubMesh {
                material_index: 0,
                material_slot: 0,
                index_offset: 0,
                index_count: icount,
            }],
            bounds,
            max_distance_error: 0.0,
            max_normal_error_deg: 0.0,
        }],
        colliders: Vec::new(),
        skin: None,
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn build_chunk_table_bytes(chunk_idx: usize, count: usize) -> (String, Vec<u8>) {
    use engine_model::instances::{InstanceRecord, InstanceTable};
    use sha2::Digest;
    let mut records = Vec::with_capacity(count);
    let mut min = [f32::INFINITY; 3];
    let mut max = [f32::NEG_INFINITY; 3];
    let cx = (chunk_idx % 2) as f32 * 56.0 - 28.0;
    let cz = (chunk_idx / 2) as f32 * 56.0 - 28.0;
    for i in 0..count {
        let gx = i % 32;
        let gz = i / 32;
        let pos = [
            cx + (gx as f32 - 15.5) * 1.65,
            0.0,
            cz + (gz as f32 - 7.5) * 3.1,
        ];
        for axis in 0..3 {
            min[axis] = min[axis].min(pos[axis]);
            max[axis] = max[axis].max(pos[axis]);
        }
        records.push(InstanceRecord {
            position: pos,
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: 0.9,
            palette_row: 0,
            reveal_key: 0,
        });
    }
    let bytes = InstanceTable { min, max, records }.encode().unwrap();
    let hash = format!("{:x}", sha2::Sha256::digest(&bytes));
    (hash, bytes)
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn multi_draw_indexed_indirect_coalescing_and_fallback_preserve_pixels() {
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
                "yaw": 0.45,
                "pitch": 0.42,
                "distance": 34.0,
                "ortho_height": 12.0,
                "fov_y": 0.85,
                "near": 0.1,
                "far": 120.0
            })
            .to_string(),
        )
        .unwrap();

    let mesh_id = format!("{:064x}", 0xB100_u64);
    renderer
        .import_moldpack_asset(
            &mesh_id,
            &make_test_lod_pack_asset("mdi_box", 0.55, 1.1, false),
            0,
            &[],
        )
        .unwrap();

    let mut scene_entities = serde_json::Map::new();
    for chunk in 0..4usize {
        let (table_hash, table_bytes) = build_chunk_table_bytes(chunk, 512);
        renderer
            .import_instance_table(&table_hash, &table_bytes)
            .unwrap();
        let mut comps = serde_json::json!({
            "engine.transform3d@1": {
                "translation": [0.0, 0.0, 0.0],
                "rotation": [0.0, 0.0, 0.0, 1.0],
                "scale": [1.0, 1.0, 1.0]
            },
            "engine.presentation@1": { "role": "decoration", "active": true },
            "engine.material@1": {
                "color": [0.32, 0.64, 0.86],
                "roughness": 0.55,
                "metallic": 0.1
            },
            "engine.instance_set@1": {
                "table": table_hash,
                "mesh": mesh_id,
                "mesh_node": 0,
                "visible": [0, 512],
                "shadows": "none"
            }
        });
        if chunk == 0 {
            comps["engine.render_pipeline@1"] = serde_json::json!({
                "hdr": "off",
                "environment": { "shadows": false },
                "views": []
            });
        }
        scene_entities.insert(
            format!("e6400000-0000-4000-8000-{:012}", chunk + 1),
            serde_json::json!({
                "label": format!("Chunk {chunk}"),
                "parent": null,
                "components": comps
            }),
        );
    }
    let scene: engine_model::Scene = serde_json::from_value(serde_json::json!({
        "schema_version": 1,
        "id": "e6400000-0000-4000-8000-000000000000",
        "label": "MDI coalescing fixture",
        "entities": scene_entities
    }))
    .unwrap();
    let engine = engine_core::EngineBuilder::new().build(scene, 11).unwrap();
    let entities = engine.presentation_ref();
    pollster::block_on(renderer.prepare_scene_render_pipeline(entities).unwrap()).unwrap();

    // 1. CPU BVH baseline (WebGL2 fallback).
    renderer.set_gpu_culling_enabled(false);
    renderer.set_render_bundles_enabled(false);
    renderer.draw_entities(entities, &[]).unwrap();
    let cpu_sha = renderer.capture_rgba().unwrap().pixel_sha256();

    // 2. Per-batch draw_indexed_indirect fallback (WebGPU fallback: MDI disabled).
    renderer.set_gpu_culling_enabled(true);
    renderer.set_multi_draw_indirect_enabled(false);
    renderer.set_render_bundles_enabled(false);
    renderer.draw_entities(entities, &[]).unwrap();
    let per_batch_sha = renderer.capture_rgba().unwrap().pixel_sha256();
    assert_eq!(per_batch_sha, cpu_sha);
    assert_eq!(renderer.mdi_coalesced_draws(), 0);

    // 3. Direct RenderPass multi_draw_indexed_indirect (native Metal/Vulkan/DX12).
    renderer.set_multi_draw_indirect_enabled(true);
    renderer.set_render_bundles_enabled(false);
    renderer.draw_entities(entities, &[]).unwrap();
    let mdi_direct_sha = renderer.capture_rgba().unwrap().pixel_sha256();
    assert_eq!(mdi_direct_sha, cpu_sha);

    // 4. Cached RenderBundle with coalesced MDI ops.
    renderer.set_render_bundles_enabled(true);
    renderer.draw_entities(entities, &[]).unwrap();
    let mdi_bundle_sha = renderer.capture_rgba().unwrap().pixel_sha256();
    assert_eq!(mdi_bundle_sha, cpu_sha);

    if renderer.gpu_culling_supported() && renderer.multi_draw_indirect_supported() {
        let caps: serde_json::Value = serde_json::from_str(&renderer.capabilities_json()).unwrap();
        assert_eq!(caps["culling"]["multi_draw_indirect"], true);
        assert_eq!(caps["culling"]["multi_draw_indirect_active"], true);
        assert!(
            renderer.mdi_draw_calls() >= 2,
            "expected coalesced MDI calls on direct + bundle passes"
        );
        assert!(
            renderer.mdi_coalesced_draws() >= 6,
            "expected 4 compatible chunks to coalesce into 1 MDI call (3 draws eliminated per pass)"
        );
        assert_eq!(caps["culling"]["mdi_last_view_draw_calls"], 1);
        assert_eq!(caps["culling"]["mdi_last_view_coalesced_draws"], 3);
    }
    assert!(renderer.fault.lock().unwrap().is_none());
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn cross_mesh_mega_buffer_mdi_coalesces_distinct_static_meshes_and_preserves_pixels() {
    let Ok(mut renderer) = pollster::block_on(SceneRenderer::create_native_offscreen([128, 128]))
    else {
        return;
    };
    let Ok(mut per_mesh_renderer) =
        pollster::block_on(SceneRenderer::create_native_offscreen([128, 128]))
    else {
        return;
    };
    per_mesh_renderer.set_mega_buffer_enabled(false);

    let camera_json = serde_json::json!({
        "projection": "perspective",
        "target": [0.0, 0.0, 0.0],
        "yaw": 0.45,
        "pitch": 0.42,
        "distance": 36.0,
        "ortho_height": 12.0,
        "fov_y": 0.85,
        "near": 0.1,
        "far": 140.0
    })
    .to_string();

    // 3 visually and topologically distinct static meshes (different vertex/index counts).
    let mesh_ids = [
        format!("{:064x}", 0xB201_u64),
        format!("{:064x}", 0xB202_u64),
        format!("{:064x}", 0xB203_u64),
    ];
    let pack_assets = [
        make_test_lod_pack_asset("cross_pillar", 0.45, 2.2, false),
        make_test_lod_pack_asset("cross_cube", 0.72, 1.0, false),
        make_test_lod_pack_asset("cross_pyramid", 0.85, 1.4, true),
    ];
    let tables: Vec<(String, Vec<u8>)> = (0..3)
        .map(|chunk| build_chunk_table_bytes(chunk, 512))
        .collect();

    for r in [&mut renderer, &mut per_mesh_renderer] {
        r.set_grid(false);
        r.set_gizmos(false);
        r.set_shadow_cache_enabled(false);
        r.set_camera(&camera_json).unwrap();
        for (id, asset) in mesh_ids.iter().zip(&pack_assets) {
            r.import_moldpack_asset(id, asset, 0, &[]).unwrap();
        }
        for (hash, bytes) in &tables {
            r.import_instance_table(hash, bytes).unwrap();
        }
    }

    assert_eq!(renderer.mega_buffer_stats().allocations, 3);
    assert_eq!(per_mesh_renderer.mega_buffer_stats().allocations, 0);

    // 3 distinct static meshes sharing the exact same material, with shadows enabled.
    let mut scene_entities = serde_json::Map::new();
    for (idx, ((mesh_id, (table_hash, _)), _)) in
        mesh_ids.iter().zip(&tables).zip(&pack_assets).enumerate()
    {
        let mut comps = serde_json::json!({
            "engine.transform3d@1": {
                "translation": [0.0, 0.0, 0.0],
                "rotation": [0.0, 0.0, 0.0, 1.0],
                "scale": [1.0, 1.0, 1.0]
            },
            "engine.presentation@1": { "role": "decoration", "active": true },
            "engine.material@1": {
                "color": [0.42, 0.68, 0.84],
                "roughness": 0.5,
                "metallic": 0.1
            },
            "engine.instance_set@1": {
                "table": table_hash,
                "mesh": mesh_id,
                "mesh_node": 0,
                "visible": [0, 512],
                "shadows": "cast"
            }
        });
        if idx == 0 {
            comps["engine.render_pipeline@1"] = serde_json::json!({
                "hdr": "off",
                "environment": {
                    "shadows": true,
                    "shadow": {
                        "bounds": { "center": [0.0, 0.0, 0.0], "radius": 28.0 },
                        "map_size": 512,
                        "snap": true,
                        "cascades": 2,
                        "cascade_split": 0.3,
                        "cascade_blend": 0.1
                    }
                },
                "views": []
            });
        }
        scene_entities.insert(
            format!("e6450000-0000-4000-8000-{:012}", idx + 1),
            serde_json::json!({
                "label": format!("DistinctMeshChunk {idx}"),
                "parent": null,
                "components": comps
            }),
        );
    }
    let scene: engine_model::Scene = serde_json::from_value(serde_json::json!({
        "schema_version": 1,
        "id": "e6450000-0000-4000-8000-000000000000",
        "label": "Cross-mesh mega-buffer MDI coalescing fixture",
        "entities": scene_entities
    }))
    .unwrap();
    let engine = engine_core::EngineBuilder::new().build(scene, 17).unwrap();
    let entities = engine.presentation_ref();
    pollster::block_on(renderer.prepare_scene_render_pipeline(entities).unwrap()).unwrap();
    pollster::block_on(
        per_mesh_renderer
            .prepare_scene_render_pipeline(entities)
            .unwrap(),
    )
    .unwrap();

    // 1. CPU BVH direct draw baseline.
    renderer.set_gpu_culling_enabled(false);
    renderer.set_render_bundles_enabled(false);
    renderer.draw_entities(entities, &[]).unwrap();
    let cpu_frame = renderer.capture_rgba().unwrap();
    let cpu_sha = cpu_frame.pixel_sha256();
    let lit_pixels = cpu_frame
        .rgba
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|px| px[0] > 40 || px[1] > 40 || px[2] > 40)
        .count();
    assert!(
        lit_pixels > 1000,
        "expected visible distinct static mesh instances (lit_pixels={lit_pixels})"
    );

    // 2. Per-batch GPU indirect (MDI disabled).
    renderer.set_gpu_culling_enabled(true);
    renderer.set_multi_draw_indirect_enabled(false);
    renderer.set_render_bundles_enabled(false);
    renderer.draw_entities(entities, &[]).unwrap();
    assert_eq!(renderer.capture_rgba().unwrap().pixel_sha256(), cpu_sha);
    assert_eq!(renderer.mdi_coalesced_draws(), 0);

    // 3. Cross-mesh mega-buffer MDI direct RenderPass.
    let shared_before = renderer.mega_buffer_stats().shared_buffer_draws;
    if let Some(culler) = renderer.gpu_cull.as_mut() {
        culler.join_small_shadows = true;
    }
    renderer.set_multi_draw_indirect_enabled(true);
    renderer.set_render_bundles_enabled(false);
    renderer.draw_entities(entities, &[]).unwrap();
    let mdi_direct_sha = renderer.capture_rgba().unwrap().pixel_sha256();
    assert_eq!(
        mdi_direct_sha, cpu_sha,
        "cross-mesh mega-buffer MDI direct pass must be pixel-identical to direct draws"
    );
    let shared_after_direct = renderer.mega_buffer_stats().shared_buffer_draws;
    assert!(
        shared_after_direct >= shared_before + 3,
        "count_mega_buffer_draws must count all 3 coalesced mega-buffer draws ({shared_before} -> {shared_after_direct})"
    );

    // 4. Cross-mesh mega-buffer MDI inside cached RenderBundle.
    renderer.set_render_bundles_enabled(true);
    renderer.draw_entities(entities, &[]).unwrap();
    let mdi_bundle_sha = renderer.capture_rgba().unwrap().pixel_sha256();
    assert_eq!(
        mdi_bundle_sha, cpu_sha,
        "cross-mesh mega-buffer MDI RenderBundle must be pixel-identical to direct draws"
    );
    let shared_after_bundle = renderer.mega_buffer_stats().shared_buffer_draws;
    assert!(
        shared_after_bundle >= shared_after_direct + 3,
        "RenderBundle pass must also count all 3 coalesced mega-buffer draws ({shared_after_direct} -> {shared_after_bundle})"
    );

    // 5. Per-mesh fallback (mega-buffer disabled) must stay pixel-identical and NOT coalesce distinct meshes.
    per_mesh_renderer.set_gpu_culling_enabled(true);
    per_mesh_renderer.set_multi_draw_indirect_enabled(true);
    per_mesh_renderer.set_render_bundles_enabled(false);
    per_mesh_renderer.draw_entities(entities, &[]).unwrap();
    assert_eq!(
        per_mesh_renderer.capture_rgba().unwrap().pixel_sha256(),
        cpu_sha,
        "per-mesh non-mega-buffer fallback must match pixel-for-pixel"
    );
    assert_eq!(
        per_mesh_renderer.mdi_coalesced_draws(),
        0,
        "distinct non-mega-buffer meshes must not coalesce across different vertex/index buffers"
    );

    if renderer.gpu_culling_supported() && renderer.multi_draw_indirect_supported() {
        let caps: serde_json::Value = serde_json::from_str(&renderer.capabilities_json()).unwrap();
        assert!(
            renderer.mdi_draw_calls() >= 2,
            "expected >= 2 cross-mesh MDI draw calls across direct + bundle passes (got {})",
            renderer.mdi_draw_calls()
        );
        assert!(
            renderer.mdi_coalesced_draws() >= 4,
            "expected >= 4 coalesced draws across direct + bundle passes (got {})",
            renderer.mdi_coalesced_draws()
        );
        assert_eq!(
            caps["culling"]["mdi_last_view_draw_calls"], 1,
            "3 distinct static meshes in GeometryMegaBuffer must coalesce into 1 MDI call ({caps})"
        );
        assert_eq!(
            caps["culling"]["mdi_last_view_coalesced_draws"], 2,
            "3 distinct static meshes coalesced into 1 MDI call must report 2 coalesced draws ({caps})"
        );
        assert!(
            renderer.shadow_mdi_coalesced_draws() > 0,
            "3 distinct shadow-casting static meshes in GeometryMegaBuffer must also coalesce shadow MDI draws ({caps})"
        );
    }
    assert!(renderer.fault.lock().unwrap().is_none());
    assert!(per_mesh_renderer.fault.lock().unwrap().is_none());
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn gpu_distance_mesh_lod_matches_cpu_lod_fallback_bit_for_bit() {
    let Ok(mut renderer) = pollster::block_on(SceneRenderer::create_native_offscreen([64, 64]))
    else {
        return;
    };
    renderer.set_grid(false);
    renderer.set_gizmos(false);

    // 3 visually distinct LOD meshes so any tier mismatch changes pixel_sha256.
    let lod0_id = format!("{:064x}", 0xC100_u64);
    let lod1_id = format!("{:064x}", 0xC101_u64);
    let lod2_id = format!("{:064x}", 0xC102_u64);
    renderer
        .import_moldpack_asset(
            &lod0_id,
            &make_test_lod_pack_asset("lod0_pillar", 0.45, 2.2, false),
            0,
            &[],
        )
        .unwrap();
    renderer
        .import_moldpack_asset(
            &lod1_id,
            &make_test_lod_pack_asset("lod1_cube", 0.65, 1.1, false),
            0,
            &[],
        )
        .unwrap();
    renderer
        .import_moldpack_asset(
            &lod2_id,
            &make_test_lod_pack_asset("lod2_pyramid", 0.85, 0.8, true),
            0,
            &[],
        )
        .unwrap();

    let mut scene_entities = serde_json::Map::new();
    for chunk in 0..4usize {
        let (table_hash, table_bytes) = build_chunk_table_bytes(chunk, 512);
        renderer
            .import_instance_table(&table_hash, &table_bytes)
            .unwrap();
        let mut comps = serde_json::json!({
            "engine.transform3d@1": {
                "translation": [0.0, 0.0, 0.0],
                "rotation": [0.0, 0.0, 0.0, 1.0],
                "scale": [1.0, 1.0, 1.0]
            },
            "engine.presentation@1": { "role": "decoration", "active": true },
            "engine.material@1": {
                "color": [0.38, 0.68, 0.46],
                "roughness": 0.6,
                "metallic": 0.05
            },
            "engine.mesh@1": { "asset": lod2_id, "node_index": 0 },
            "engine.mesh_lod@1": {
                "levels": [
                    { "asset": lod0_id, "node_index": 0, "min_distance": 0.0 },
                    { "asset": lod1_id, "node_index": 0, "min_distance": 24.0 },
                    { "asset": lod2_id, "node_index": 0, "min_distance": 52.0 }
                ],
                "transition": 0.0
            },
            "engine.instance_set@1": {
                "table": table_hash,
                "mesh": lod0_id,
                "mesh_node": 0,
                "visible": [0, 512],
                "shadows": "none"
            }
        });
        if chunk == 0 {
            comps["engine.render_pipeline@1"] = serde_json::json!({
                "hdr": "off",
                "environment": { "shadows": false },
                "views": []
            });
        }
        scene_entities.insert(
            format!("e6410000-0000-4000-8000-{:012}", chunk + 1),
            serde_json::json!({
                "label": format!("LodChunk {chunk}"),
                "parent": null,
                "components": comps
            }),
        );
    }
    let scene: engine_model::Scene = serde_json::from_value(serde_json::json!({
        "schema_version": 1,
        "id": "e6410000-0000-4000-8000-000000000000",
        "label": "GPU distance LOD parity fixture",
        "entities": scene_entities
    }))
    .unwrap();
    let engine = engine_core::EngineBuilder::new().build(scene, 13).unwrap();
    let entities = engine.presentation_ref();
    pollster::block_on(renderer.prepare_scene_render_pipeline(entities).unwrap()).unwrap();

    for (yaw, distance) in [(0.3_f32, 18.0_f32), (1.1, 36.0), (2.2, 62.0)] {
        renderer
            .set_camera(
                &serde_json::json!({
                    "projection": "perspective",
                    "target": [0.0, 0.0, 0.0],
                    "yaw": yaw,
                    "pitch": 0.44,
                    "distance": distance,
                    "ortho_height": 12.0,
                    "fov_y": 0.85,
                    "near": 0.1,
                    "far": 150.0
                })
                .to_string(),
            )
            .unwrap();

        // CPU LOD fallback (WebGL2 path).
        renderer.set_gpu_culling_enabled(false);
        renderer.set_render_bundles_enabled(false);
        renderer.draw_entities(entities, &[]).unwrap();
        let cpu_sha = renderer.capture_rgba().unwrap().pixel_sha256();

        // GPU LOD + MDI direct RenderPass.
        renderer.set_gpu_culling_enabled(true);
        renderer.set_multi_draw_indirect_enabled(true);
        renderer.set_render_bundles_enabled(false);
        renderer.draw_entities(entities, &[]).unwrap();
        let gpu_direct_sha = renderer.capture_rgba().unwrap().pixel_sha256();
        assert_eq!(
            gpu_direct_sha, cpu_sha,
            "GPU LOD + MDI direct pass must match CPU LOD fallback bit-for-bit at yaw={yaw}, distance={distance}"
        );

        // GPU LOD + MDI inside cached RenderBundle.
        renderer.set_render_bundles_enabled(true);
        renderer.draw_entities(entities, &[]).unwrap();
        let gpu_bundle_sha = renderer.capture_rgba().unwrap().pixel_sha256();
        assert_eq!(
            gpu_bundle_sha, cpu_sha,
            "GPU LOD + MDI RenderBundle must match CPU LOD fallback bit-for-bit at yaw={yaw}, distance={distance}"
        );

        if renderer.gpu_culling_supported() {
            assert_eq!(renderer.gpu_lod_batches(), 4);
            assert_eq!(renderer.gpu_lod_instances(), 2048);
            if renderer.multi_draw_indirect_supported() {
                let caps: serde_json::Value =
                    serde_json::from_str(&renderer.capabilities_json()).unwrap();
                // 4 chunks x 3 LODs = 12 indirect draws. Because all 3 static LOD meshes
                // live in GeometryMegaBuffer, cross-mesh MDI coalesces all 12 into 1 call
                // (11 draws saved); without mega-buffer they coalesce per-LOD into 3 calls.
                let (expected_calls, expected_coalesced) =
                    if renderer.mega_buffer_stats().allocations > 0 {
                        (1, 11)
                    } else {
                        (3, 9)
                    };
                assert_eq!(caps["culling"]["mdi_last_view_draw_calls"], expected_calls);
                assert_eq!(
                    caps["culling"]["mdi_last_view_coalesced_draws"],
                    expected_coalesced
                );
            }
            // Static repeat skips GPU compute dispatch; when coalesced MDI is active it executes
            // `multi_draw_indexed_indirect` directly on the RenderPass (bypassing RenderBundle
            // unrolling), and falls back to cached RenderBundles when MDI is unavailable/disabled.
            let disp_before = renderer.gpu_cull_dispatches();
            let hits_before = renderer.render_bundle_hits();
            renderer.draw_entities(entities, &[]).unwrap();
            assert_eq!(renderer.capture_rgba().unwrap().pixel_sha256(), cpu_sha);
            assert_eq!(renderer.gpu_cull_dispatches(), disp_before);
            if renderer.multi_draw_indirect_supported() {
                assert_eq!(renderer.render_bundle_hits(), hits_before);
            } else {
                assert_eq!(renderer.render_bundle_hits(), hits_before + 1);
            }
        }
    }
    assert!(renderer.fault.lock().unwrap().is_none());
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn oit_cached_resolve_group_and_manual_post_pipeline_preserve_pixels_without_reallocation() {
    let Ok(mut renderer) = pollster::block_on(SceneRenderer::create_native_offscreen([64, 64]))
    else {
        return;
    };
    renderer.set_grid(false);
    renderer.set_gizmos(false);
    let manual_json = serde_json::json!({
        "hdr": "auto",
        "transparency": "weighted",
        "post": { "exposure": 1.1, "fxaa": true }
    })
    .to_string();
    if !renderer.hdr_supported {
        return;
    }
    pollster::block_on(renderer.configure_render_pipeline(&manual_json).unwrap()).unwrap();

    let scene: engine_model::Scene = serde_json::from_value(serde_json::json!({
        "schema_version": 1,
        "id": "e6420000-0000-4000-8000-000000000000",
        "label": "OIT + manual post fixture",
        "entities": {
            "e6420000-0000-4000-8000-000000000001": {
                "label": "OpaqueBox",
                "parent": null,
                "components": {
                    "engine.transform3d@1": { "translation": [0.0, 0.0, -1.0], "rotation": [0,0,0,1], "scale": [1,1,1] },
                    "engine.presentation@1": { "role": "decoration", "active": true },
                    "engine.shape@1": { "kind": "box", "color": [0.25, 0.55, 0.8] }
                }
            },
            "e6420000-0000-4000-8000-000000000002": {
                "label": "GlassBox",
                "parent": null,
                "components": {
                    "engine.transform3d@1": { "translation": [0.2, 0.1, 0.3], "rotation": [0,0,0,1], "scale": [0.9,0.9,0.9] },
                    "engine.presentation@1": { "role": "decoration", "active": true },
                    "engine.shape@1": { "kind": "box", "color": [0.9, 0.3, 0.2] },
                    "engine.material@1": { "color": [0.9, 0.3, 0.2], "roughness": 0.4, "metallic": 0.0, "alpha_mode": "blend", "opacity": 0.55 }
                }
            }
        }
    }))
    .unwrap();
    let engine = engine_core::EngineBuilder::new().build(scene, 5).unwrap();
    let entities = engine.presentation_ref();

    renderer.draw_entities(entities, &[]).unwrap();
    let first_sha = renderer.capture_rgba().unwrap().pixel_sha256();
    let before_caps: serde_json::Value =
        serde_json::from_str(&renderer.capabilities_json()).unwrap();

    for _ in 0..4 {
        renderer.draw_entities(entities, &[]).unwrap();
        assert_eq!(renderer.capture_rgba().unwrap().pixel_sha256(), first_sha);
    }
    let after_caps: serde_json::Value =
        serde_json::from_str(&renderer.capabilities_json()).unwrap();
    assert_eq!(before_caps["render_targets"], after_caps["render_targets"]);
    assert!(renderer.fault.lock().unwrap().is_none());
}

#[test]
fn shadow_clear_shader_translates_to_wgsl_and_webgl2_glsl_es_300() {
    let module = naga::front::wgsl::parse_str(pipelines::SHADOW_CLEAR_SHADER)
        .expect("SHADOW_CLEAR_SHADER must parse as WGSL");
    let info = naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::empty(),
    )
    .validate(&module)
    .expect("SHADOW_CLEAR_SHADER must pass strict naga validation");
    for (stage, entry_point) in [
        (naga::ShaderStage::Vertex, "vs_shadow_clear"),
        (naga::ShaderStage::Fragment, "fs_shadow_clear"),
    ] {
        let options = naga::back::glsl::Options {
            version: naga::back::glsl::Version::Embedded {
                version: 300,
                is_webgl: true,
            },
            writer_flags: naga::back::glsl::WriterFlags::ADJUST_COORDINATE_SPACE,
            ..Default::default()
        };
        let pipeline = naga::back::glsl::PipelineOptions {
            shader_stage: stage,
            entry_point: entry_point.to_string(),
            multiview: None,
        };
        let mut glsl = String::new();
        let mut writer = naga::back::glsl::Writer::new(
            &mut glsl,
            &module,
            &info,
            &options,
            &pipeline,
            naga::proc::BoundsCheckPolicies::default(),
        )
        .expect("GLSL writer init");
        writer.write().expect("GLSL ES 3.00 emission");
        assert!(glsl.contains("#version 300 es"));
    }
}

#[test]
fn shadow_tile_key_detects_all_invalidation_axes() {
    let base = ShadowTileKey {
        projection_bits: [[1; 4]; 4],
        static_signature: ShadowStaticSignature {
            static_caster_revision: 2,
            other_caster_revision: 5,
            static_opaque_instance_revision: 3,
            instance_buffer_generation: 4,
            geometry_generation: 10,
            material_alpha_test_generation: 20,
            instance_set_generation: 60,
            programs_epoch: 70,
        },
        dynamic_signature: ShadowDynamicTileSignature {
            overlapping_instances: 2,
            content_hash: [0x1111, 0x2222],
            skin_pool_generation: 30,
            morph_pool_generation: 40,
            morph_data_revision: 50,
        },
        target_generation: 1,
        target_dims: [1024, 512],
        cascade_count: 2,
        gpu_cull_active: true,
    };
    assert_eq!(base, base);

    type KeyMutation = (&'static str, fn(&mut ShadowTileKey));
    let mutations: [KeyMutation; 18] = [
        ("projection", |k| k.projection_bits[0][0] ^= 1),
        ("static_caster_rev", |k| {
            k.static_signature.static_caster_revision += 1
        }),
        ("other_caster_rev", |k| {
            k.static_signature.other_caster_revision += 1
        }),
        ("static_opaque_instance_rev", |k| {
            k.static_signature.static_opaque_instance_revision += 1
        }),
        ("instance_buf_gen", |k| {
            k.static_signature.instance_buffer_generation += 1
        }),
        ("geometry_gen", |k| {
            k.static_signature.geometry_generation += 1
        }),
        ("material_alpha_gen", |k| {
            k.static_signature.material_alpha_test_generation += 1
        }),
        ("instance_set_gen", |k| {
            k.static_signature.instance_set_generation += 1
        }),
        ("programs_epoch", |k| k.static_signature.programs_epoch += 1),
        ("dyn_overlapping_count", |k| {
            k.dynamic_signature.overlapping_instances += 1
        }),
        ("dyn_content_hash_lo", |k| {
            k.dynamic_signature.content_hash[0] ^= 1
        }),
        ("dyn_content_hash_hi", |k| {
            k.dynamic_signature.content_hash[1] ^= 1
        }),
        ("skin_gen", |k| {
            k.dynamic_signature.skin_pool_generation += 1
        }),
        ("morph_pool_gen", |k| {
            k.dynamic_signature.morph_pool_generation += 1
        }),
        ("morph_data_rev", |k| {
            k.dynamic_signature.morph_data_revision += 1
        }),
        ("target_gen", |k| k.target_generation += 1),
        ("target_dims", |k| k.target_dims[0] = 2048),
        ("cascade_count", |k| k.cascade_count = 1),
    ];
    for (name, mutate) in mutations {
        let mut modified = base;
        mutate(&mut modified);
        assert_ne!(
            base, modified,
            "ShadowTileKey equality must reject {name} change"
        );
    }
    let mut cull_off = base;
    cull_off.gpu_cull_active = false;
    assert_ne!(
        base, cull_off,
        "ShadowTileKey equality must reject gpu_cull_active change"
    );
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn static_shadow_map_cache_skips_directional_and_local_passes_and_invalidates_bit_identically() {
    let Ok(mut cached) = pollster::block_on(SceneRenderer::create_native_offscreen([64, 64]))
    else {
        return;
    };
    let Ok(mut reference) = pollster::block_on(SceneRenderer::create_native_offscreen([64, 64]))
    else {
        return;
    };
    for r in [&mut cached, &mut reference] {
        r.set_grid(false);
        r.set_gizmos(false);
    }
    assert!(cached.shadow_cache_enabled());
    reference.set_shadow_cache_enabled(false);

    let cam = |target: [f32; 3], yaw: f32| {
        serde_json::json!({
            "projection": "perspective",
            "target": target,
            "yaw": yaw,
            "pitch": 0.48,
            "distance": 16.0,
            "ortho_height": 10.0,
            "fov_y": 0.8,
            "near": 0.1,
            "far": 80.0
        })
        .to_string()
    };
    let set_both_cameras = |a: &mut SceneRenderer, b: &mut SceneRenderer, json: &str| {
        a.set_camera(json).unwrap();
        b.set_camera(json).unwrap();
    };
    set_both_cameras(&mut cached, &mut reference, &cam([0.0, 0.0, 0.0], 0.5));

    let make_entity = |idx: usize, pos: [f32; 3], scale: [f32; 3], color: [f32; 3]| RenderEntity {
        id: format!("e6500000-0000-4000-8000-{idx:012}"),
        label: format!("CacheEnt {idx}"),
        kind: "box".into(),
        role: "decoration".into(),
        active: true,
        color,
        roughness: 0.65,
        metallic: 0.05,
        material_override: false,
        translation: pos,
        rotation: [0.0, 0.0, 0.0, 1.0],
        scale,
        world_matrix: Some(
            Mat4::from_scale_rotation_translation(
                Vec3::from_array(scale),
                glam::Quat::IDENTITY,
                Vec3::from_array(pos),
            )
            .to_cols_array_2d(),
        ),
        color_texture: None,
        material_features: Some(Box::new(engine_model::MaterialFeatures::default())),
        surface: None,
        light: None,
        light2d: None,
        light2d_environment: None,
        light2d_occluder: None,
        light2d_receiver: None,
        environment_lighting: None,
        reflection_probe: None,
        lightmap: None,
        decal: None,
        debug_draw: None,
        gpu_particle_emitter: None,
        gpu_particle_state: None,
        instance_set: None,
        instance_burst: None,
        vat_crowd: None,
        procedural_mesh: None,
        terrain: None,
        mesh_id: None,
        mesh_node: None,
        mesh_lod: None,
        lod: None,
        camera2d: None,
        skin: None,
        morph_weights: None,
        sprite: None,
        tilemap: None,
        sprite_skin: None,
        render_pipeline: None,
        view_texture: None,
        pixel_snap: None,
        dither_fade: None,
    };

    let pipeline_with =
        |dir: [f64; 3], map_size: u32, shadows: bool| -> Box<engine_model::RenderPipeline> {
            Box::new(
                engine_model::RenderPipeline::parse_value(serde_json::json!({
                    "hdr": "off",
                    "environment": {
                        "light_direction": dir,
                        "light_color": [3.4, 3.3, 3.1],
                        "ambient": [0.16, 0.18, 0.22],
                        "fog_density": 0.0,
                        "shadows": shadows,
                        "shadow": {
                            "bounds": { "center": [0.0, 0.0, 0.0], "radius": 24.0 },
                            "map_size": map_size,
                            "snap": true,
                            "cascades": 2,
                            "cascade_split": 0.3,
                            "cascade_blend": 0.1
                        }
                    },
                    "views": []
                }))
                .unwrap(),
            )
        };

    let mut ground = make_entity(1, [0.0, -0.75, 0.0], [32.0, 0.5, 32.0], [0.55, 0.55, 0.58]);
    ground.render_pipeline = Some(pipeline_with([0.55, 0.8, 0.25], 512, true));

    let caster_a = make_entity(2, [-2.0, 1.0, -1.0], [1.2, 2.0, 1.2], [0.8, 0.35, 0.3]);
    let caster_b = make_entity(3, [2.2, 0.9, 1.4], [1.1, 1.8, 1.1], [0.3, 0.65, 0.85]);

    let mut point_light = make_entity(4, [0.0, 4.5, 0.0], [1.0, 1.0, 1.0], [1.0, 1.0, 1.0]);
    point_light.kind = "empty".into();
    point_light.light = Some(Box::new(
        serde_json::from_value(serde_json::json!({
            "kind": "point",
            "color": [1.0, 0.94, 0.85],
            "intensity": 90.0,
            "range": 20.0,
            "cast_shadows": true
        }))
        .unwrap(),
    ));

    let mut spot_light = make_entity(5, [4.0, 6.0, 4.0], [1.0, 1.0, 1.0], [1.0, 1.0, 1.0]);
    spot_light.kind = "empty".into();
    spot_light.rotation = [
        -std::f32::consts::FRAC_1_SQRT_2,
        0.0,
        0.0,
        std::f32::consts::FRAC_1_SQRT_2,
    ];
    spot_light.world_matrix = Some(
        Mat4::from_scale_rotation_translation(
            Vec3::ONE,
            glam::Quat::from_array(spot_light.rotation),
            Vec3::from_array(spot_light.translation),
        )
        .to_cols_array_2d(),
    );
    spot_light.light = Some(Box::new(
        serde_json::from_value(serde_json::json!({
            "kind": "spot",
            "color": [0.85, 0.92, 1.0],
            "intensity": 120.0,
            "range": 24.0,
            "inner_cone": 0.35,
            "outer_cone": 0.78,
            "cast_shadows": true
        }))
        .unwrap(),
    ));

    let mut entities = vec![ground, caster_a, caster_b, point_light, spot_light];
    pollster::block_on(cached.prepare_scene_render_pipeline(&entities).unwrap()).unwrap();
    pollster::block_on(reference.prepare_scene_render_pipeline(&entities).unwrap()).unwrap();

    let assert_bit_identical = |cached: &mut SceneRenderer,
                                reference: &mut SceneRenderer,
                                ents: &[RenderEntity],
                                label: &str| {
        cached.draw_entities(ents, &[]).unwrap();
        reference.draw_entities(ents, &[]).unwrap();
        let sha_cached = cached.capture_rgba().unwrap().pixel_sha256();
        let sha_ref = reference.capture_rgba().unwrap().pixel_sha256();
        assert_eq!(
            sha_cached, sha_ref,
            "shadow cache pixel_sha256 diverged on step: {label}"
        );
    };

    // Frame 1: Cold render (1 directional pass + 1 local pass = 2 passes, 2 cascades, 7 local faces).
    assert_bit_identical(&mut cached, &mut reference, &entities, "cold frame");
    assert_eq!(cached.shadow_passes_rendered(), 2);
    assert_eq!(cached.shadow_passes_skipped_cached(), 0);
    assert_eq!(cached.directional_cascades_rendered(), 2);
    assert_eq!(cached.local_shadow_faces_rendered(), 7);
    assert_eq!(cached.local_shadow_faces_skipped_cached(), 0);

    // Frame 2: Camera-only orbit around fixed target -> BOTH directional & local passes skipped!
    set_both_cameras(&mut cached, &mut reference, &cam([0.0, 0.0, 0.0], 1.35));
    assert_bit_identical(
        &mut cached,
        &mut reference,
        &entities,
        "camera orbit fixed target",
    );
    assert_eq!(cached.shadow_passes_rendered(), 2);
    assert_eq!(cached.shadow_passes_skipped_cached(), 2);
    assert_eq!(cached.directional_cascades_skipped_cached(), 2);
    assert_eq!(cached.local_shadow_faces_rendered(), 7);
    assert_eq!(cached.local_shadow_faces_skipped_cached(), 7);

    // Frame 3: Camera pan (target shifts) -> near cascade 0 partially re-renders via LoadOp::Load
    // while far cascade 1 AND all 7 local faces are skipped!
    set_both_cameras(&mut cached, &mut reference, &cam([3.5, 0.0, -2.5], 1.35));
    assert_bit_identical(
        &mut cached,
        &mut reference,
        &entities,
        "camera pan partial cascade",
    );
    assert_eq!(cached.shadow_passes_rendered(), 3);
    assert_eq!(cached.shadow_passes_skipped_cached(), 3);
    assert_eq!(cached.directional_cascades_rendered(), 3);
    assert_eq!(cached.directional_cascades_skipped_cached(), 3);
    assert_eq!(cached.local_shadow_faces_rendered(), 7);
    assert_eq!(cached.local_shadow_faces_skipped_cached(), 14);

    // Frame 4: Rotate directional sun -> directional pass re-renders (both cascades), local atlas skipped!
    entities[0].render_pipeline = Some(pipeline_with([-0.45, 0.82, 0.35], 512, true));
    assert_bit_identical(&mut cached, &mut reference, &entities, "rotate sun");
    assert_eq!(cached.shadow_passes_rendered(), 4);
    assert_eq!(cached.shadow_passes_skipped_cached(), 4);
    assert_eq!(cached.directional_cascades_rendered(), 5);
    assert_eq!(cached.local_shadow_faces_rendered(), 7);
    assert_eq!(cached.local_shadow_faces_skipped_cached(), 21);

    // Frame 5: Move ONLY the spot light (face 6) -> directional pass skipped, 6 point faces skipped,
    // ONLY face 6 cleared & re-rendered via LoadOp::Load + shadow_clear_pipeline!
    entities[4].translation = [1.5, 6.5, -2.0];
    entities[4].world_matrix = Some(
        Mat4::from_scale_rotation_translation(
            Vec3::ONE,
            glam::Quat::from_array(entities[4].rotation),
            Vec3::from_array(entities[4].translation),
        )
        .to_cols_array_2d(),
    );
    assert_bit_identical(
        &mut cached,
        &mut reference,
        &entities,
        "move spot light only",
    );
    assert_eq!(cached.shadow_passes_rendered(), 5);
    assert_eq!(cached.shadow_passes_skipped_cached(), 5);
    assert_eq!(cached.directional_cascades_rendered(), 5);
    assert_eq!(cached.directional_cascades_skipped_cached(), 5);
    assert_eq!(cached.local_shadow_faces_rendered(), 8);
    assert_eq!(cached.local_shadow_faces_skipped_cached(), 27);

    // Frame 6: Move a single shadow caster -> immediately invalidates & re-renders affected passes!
    let passes_before_move = cached.shadow_passes_rendered();
    entities[1].translation = [-0.5, 1.4, 0.5];
    entities[1].world_matrix = Some(
        Mat4::from_scale_rotation_translation(
            Vec3::from_array(entities[1].scale),
            glam::Quat::IDENTITY,
            Vec3::from_array(entities[1].translation),
        )
        .to_cols_array_2d(),
    );
    assert_bit_identical(&mut cached, &mut reference, &entities, "move single caster");
    assert!(cached.shadow_passes_rendered() > passes_before_move);

    // Frame 7: Change alpha-cutout material setting on caster -> invalidates & matches bit-for-bit!
    let passes_before_alpha = cached.shadow_passes_rendered();
    {
        let mf = entities[2].material_features.as_mut().unwrap();
        mf.alpha_mode = engine_model::AlphaMode::Mask;
        mf.alpha_cutoff = 0.9;
        mf.opacity = 0.5;
    }
    assert_bit_identical(
        &mut cached,
        &mut reference,
        &entities,
        "alpha cutout change",
    );
    assert!(cached.shadow_passes_rendered() > passes_before_alpha);

    // Frame 8: Resize directional shadow map (512 -> 1024) -> directional invalidates, local hits!
    let dir_before_resize = cached.directional_cascades_rendered();
    let local_before_resize = cached.local_shadow_faces_rendered();
    entities[0].render_pipeline = Some(pipeline_with([-0.45, 0.82, 0.35], 1024, true));
    pollster::block_on(cached.prepare_scene_render_pipeline(&entities).unwrap()).unwrap();
    pollster::block_on(reference.prepare_scene_render_pipeline(&entities).unwrap()).unwrap();
    assert_bit_identical(
        &mut cached,
        &mut reference,
        &entities,
        "resize shadow target",
    );
    assert_eq!(
        cached.directional_cascades_rendered(),
        dir_before_resize + 2
    );
    assert_eq!(cached.local_shadow_faces_rendered(), local_before_resize);

    // Frame 9-10: Toggle shadows OFF then back ON -> re-renders cleanly on re-enable!
    entities[0].render_pipeline = Some(pipeline_with([-0.45, 0.82, 0.35], 1024, false));
    assert_bit_identical(&mut cached, &mut reference, &entities, "shadows disabled");
    let passes_before_reenable = cached.shadow_passes_rendered();
    entities[0].render_pipeline = Some(pipeline_with([-0.45, 0.82, 0.35], 1024, true));
    assert_bit_identical(&mut cached, &mut reference, &entities, "shadows re-enabled");
    assert_eq!(cached.shadow_passes_rendered(), passes_before_reenable + 2);

    // Verify capabilities_json telemetry mirrors getter counts.
    let caps: serde_json::Value = serde_json::from_str(&cached.capabilities_json()).unwrap();
    assert_eq!(caps["shadows"]["shadow_cache_enabled"], true);
    assert_eq!(
        caps["shadows"]["shadow_passes_rendered"],
        cached.shadow_passes_rendered()
    );
    assert_eq!(
        caps["shadows"]["shadow_passes_skipped_cached"],
        cached.shadow_passes_skipped_cached()
    );
    assert_eq!(
        caps["shadows"]["local_shadow_faces_rendered"],
        cached.local_shadow_faces_rendered()
    );
    assert_eq!(
        caps["shadows"]["local_shadow_faces_skipped_cached"],
        cached.local_shadow_faces_skipped_cached()
    );
    assert_eq!(
        caps["local_shadows"]["local_shadow_faces_rendered"],
        cached.local_shadow_faces_rendered()
    );
    assert_eq!(
        caps["local_shadows"]["local_shadow_faces_skipped_cached"],
        cached.local_shadow_faces_skipped_cached()
    );
    assert!(cached.fault.lock().unwrap().is_none());
    assert!(reference.fault.lock().unwrap().is_none());
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn static_shadow_map_cache_invalidates_on_skinned_caster_animation_and_skips_when_idle() {
    use engine_assets::moldpack::{
        PackAsset, PackBone, PackMaterial, PackMesh, PackSkin, PackSubMesh,
    };
    use engine_core::RenderSkin;

    let Ok(mut cached) = pollster::block_on(SceneRenderer::create_native_offscreen([64, 64]))
    else {
        return;
    };
    let Ok(mut reference) = pollster::block_on(SceneRenderer::create_native_offscreen([64, 64]))
    else {
        return;
    };
    for r in [&mut cached, &mut reference] {
        r.set_grid(false);
        r.set_gizmos(false);
    }
    reference.set_shadow_cache_enabled(false);

    // Build a minimal 4-joint skinned column asset.
    let joint_count = 4usize;
    let segments = 6usize;
    let height = 2.4f32;
    let radius = 0.35f32;
    let mut positions = Vec::new();
    let mut normals = Vec::new();
    let mut uvs = Vec::new();
    let mut tangents = Vec::new();
    let mut joints = Vec::new();
    let mut weights = Vec::new();
    for r in 0..joint_count {
        let t = r as f32 / (joint_count - 1) as f32;
        let y = t * height;
        let j = r as u16;
        for s in 0..segments {
            let a = s as f32 * (std::f32::consts::TAU / segments as f32);
            positions.push([a.cos() * radius, y, a.sin() * radius]);
            normals.push([a.cos(), 0.0, a.sin()]);
            uvs.push([s as f32 / segments as f32, t]);
            tangents.push([-a.sin(), 0.0, a.cos(), 1.0]);
            joints.push([j, 0, 0, 0]);
            weights.push([1.0, 0.0, 0.0, 0.0]);
        }
    }
    let mut indices = Vec::new();
    for r in 0..(joint_count - 1) {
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
    let step_y = height / (joint_count - 1) as f32;
    let bones = (0..joint_count)
        .map(|i| PackBone {
            index: i as u32,
            name: format!("b{i}"),
            parent: i.checked_sub(1).map(|p| p as u32),
            rest_translation: [0.0, if i == 0 { 0.0 } else { step_y }, 0.0],
            rest_rotation: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
            inverse_bind_matrix: Mat4::from_translation(Vec3::new(0.0, -(i as f32 * step_y), 0.0))
                .to_cols_array(),
        })
        .collect();
    let icount = indices.len() as u32;
    let asset = PackAsset {
        name: "shadow_cache_skinned".into(),
        materials: vec![PackMaterial {
            name: Some("mat".into()),
            base_color: [0.75, 0.45, 0.3, 1.0],
            metallic: 0.05,
            roughness: 0.6,
            ..PackMaterial::default()
        }],
        textures: Vec::new(),
        lods: vec![PackMesh {
            name: "mesh".into(),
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
    };
    let mesh_hash = format!("{:064x}", 0x5A0D_0001_u64);
    cached
        .import_moldpack_asset(&mesh_hash, &asset, 0, &[])
        .unwrap();
    reference
        .import_moldpack_asset(&mesh_hash, &asset, 0, &[])
        .unwrap();

    let build_pose = |bend: f32| -> Vec<[[f32; 4]; 4]> {
        let mut mats = Vec::with_capacity(joint_count);
        let mut cur = Mat4::IDENTITY;
        for j in 0..joint_count {
            let dy = if j == 0 { 0.0 } else { step_y };
            cur *= Mat4::from_translation(Vec3::new(0.0, dy, 0.0)) * Mat4::from_rotation_z(bend);
            mats.push(cur.to_cols_array_2d());
        }
        mats
    };

    let cam = |yaw: f32| {
        serde_json::json!({
            "projection": "perspective",
            "target": [0.0, 1.0, 0.0],
            "yaw": yaw,
            "pitch": 0.45,
            "distance": 10.0,
            "ortho_height": 8.0,
            "fov_y": 0.8,
            "near": 0.1,
            "far": 50.0
        })
        .to_string()
    };
    cached.set_camera(&cam(0.35)).unwrap();
    reference.set_camera(&cam(0.35)).unwrap();

    let scene: engine_model::Scene = serde_json::from_value(serde_json::json!({
        "schema_version": 1,
        "id": "e6510000-0000-4000-8000-000000000000",
        "label": "Skinned shadow cache fixture",
        "entities": {
            "e6510000-0000-4000-8000-000000000001": {
                "label": "Ground",
                "parent": null,
                "components": {
                    "engine.transform3d@1": { "translation": [0.0, -0.25, 0.0], "rotation": [0,0,0,1], "scale": [16.0, 0.5, 16.0] },
                    "engine.presentation@1": { "role": "decoration", "active": true },
                    "engine.shape@1": { "kind": "box", "color": [0.52, 0.54, 0.58] },
                    "engine.render_pipeline@1": {
                        "hdr": "off",
                        "environment": {
                            "light_direction": [0.55, 0.8, 0.25],
                            "light_color": [3.5, 3.4, 3.2],
                            "ambient": [0.18, 0.2, 0.24],
                            "fog_density": 0.0,
                            "shadows": true,
                            "shadow": {
                                "bounds": { "center": [0.0, 1.0, 0.0], "radius": 10.0 },
                                "map_size": 512,
                                "snap": true,
                                "cascades": 1
                            }
                        },
                        "views": []
                    }
                }
            },
            "e6510000-0000-4000-8000-000000000002": {
                "label": "SkinnedCaster",
                "parent": null,
                "components": {
                    "engine.transform3d@1": { "translation": [0.0, 0.0, 0.0], "rotation": [0,0,0,1], "scale": [1.0, 1.0, 1.0] },
                    "engine.presentation@1": { "role": "decoration", "active": true },
                    "engine.mesh@1": { "asset": mesh_hash, "node_index": 0 }
                }
            }
        }
    }))
    .unwrap();
    let engine = engine_core::EngineBuilder::new().build(scene, 11).unwrap();
    let mut entities = engine.presentation_ref().to_vec();
    let actor_idx = entities
        .iter()
        .position(|e| e.mesh_id.as_deref() == Some(mesh_hash.as_str()))
        .unwrap();
    entities[actor_idx].skin = Some(Box::new(RenderSkin {
        skin_index: 0,
        joint_world_matrices: build_pose(0.05),
    }));

    pollster::block_on(cached.prepare_scene_render_pipeline(&entities).unwrap()).unwrap();
    pollster::block_on(reference.prepare_scene_render_pipeline(&entities).unwrap()).unwrap();

    // Frame 1: Cold render.
    cached.draw_entities(&entities, &[]).unwrap();
    reference.draw_entities(&entities, &[]).unwrap();
    let sha1 = cached.capture_rgba().unwrap().pixel_sha256();
    assert_eq!(sha1, reference.capture_rgba().unwrap().pixel_sha256());
    assert_eq!(cached.shadow_passes_rendered(), 1);
    assert_eq!(cached.shadow_passes_skipped_cached(), 0);

    // Frame 2: Camera orbit with idle skinned caster -> shadow pass SKIPPED!
    cached.set_camera(&cam(0.95)).unwrap();
    reference.set_camera(&cam(0.95)).unwrap();
    cached.draw_entities(&entities, &[]).unwrap();
    reference.draw_entities(&entities, &[]).unwrap();
    assert_eq!(
        cached.capture_rgba().unwrap().pixel_sha256(),
        reference.capture_rgba().unwrap().pixel_sha256()
    );
    assert_eq!(cached.shadow_passes_rendered(), 1);
    assert_eq!(cached.shadow_passes_skipped_cached(), 1);

    // Frame 3: Animate skinned joints (root transform unchanged!) -> shadow pass MUST invalidate!
    entities[actor_idx]
        .skin
        .as_deref_mut()
        .unwrap()
        .joint_world_matrices = build_pose(0.42);
    cached.draw_entities(&entities, &[]).unwrap();
    reference.draw_entities(&entities, &[]).unwrap();
    let sha_bent = cached.capture_rgba().unwrap().pixel_sha256();
    assert_eq!(
        sha_bent,
        reference.capture_rgba().unwrap().pixel_sha256(),
        "animated skinned shadow caster must match uncached reference bit-for-bit"
    );
    assert_eq!(cached.shadow_passes_rendered(), 2);
    assert_eq!(cached.shadow_passes_skipped_cached(), 1);

    // Frame 4: Hold new pose static -> shadow pass SKIPS again!
    cached.draw_entities(&entities, &[]).unwrap();
    reference.draw_entities(&entities, &[]).unwrap();
    assert_eq!(cached.capture_rgba().unwrap().pixel_sha256(), sha_bent);
    assert_eq!(cached.shadow_passes_rendered(), 2);
    assert_eq!(cached.shadow_passes_skipped_cached(), 2);
    assert!(cached.fault.lock().unwrap().is_none());
    assert!(reference.fault.lock().unwrap().is_none());
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn upload_cache_partial_prefix_and_disjoint_tail_invariants() {
    let Ok(renderer) = pollster::block_on(SceneRenderer::create_native_offscreen([16, 16])) else {
        return;
    };
    let buffer = renderer.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("UploadCache unit test buffer"),
        size: 64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::VERTEX,
        mapped_at_creation: false,
    });
    let mut cache: UploadCache<u32> = UploadCache::default();

    // Initial write: both changed and prefix_changed are true.
    let v0 = [1u32, 2, 3, 4, 10, 20];
    assert!(cache.would_write(&v0, true));
    assert_eq!(
        cache.write_if_changed_with_prefix(&renderer.queue, &buffer, &v0, 4, true),
        (true, true)
    );
    assert!(!cache.would_write(&v0, false));
    assert_eq!(
        cache.write_if_changed_with_prefix(&renderer.queue, &buffer, &v0, 4, false),
        (false, false)
    );

    // Tail-only mutation (prefix [0..4] identical): partial suffix write, prefix_changed = false.
    let v1 = [1u32, 2, 3, 4, 20, 10];
    assert!(cache.would_write(&v1, false));
    assert_eq!(
        cache.write_if_changed_with_prefix(&renderer.queue, &buffer, &v1, 4, false),
        (true, false)
    );
    assert_eq!(
        cache.write_if_changed_with_prefix(&renderer.queue, &buffer, &v1, 4, false),
        (false, false)
    );

    // Disjoint second-view tail [6..8] appended after [0..6]: uploads only [6..8], skips on repeat.
    let v1_ext = [1u32, 2, 3, 4, 20, 10, 30, 40];
    assert!(cache.write_tail_if_changed(&renderer.queue, &buffer, &v1_ext, 6, false));
    assert!(!cache.write_tail_if_changed(&renderer.queue, &buffer, &v1_ext, 6, false));
    // First-view slice [0..6] is STILL cached unchanged!
    assert_eq!(
        cache.write_if_changed_with_prefix(&renderer.queue, &buffer, &v1, 4, false),
        (false, false)
    );

    // Prefix mutation triggers full rewrite and prefix_changed = true.
    let v2 = [9u32, 2, 3, 4, 20, 10];
    assert_eq!(
        cache.write_if_changed_with_prefix(&renderer.queue, &buffer, &v2, 4, false),
        (true, true)
    );
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn multiview_shared_frame_prep_and_single_encoder_match_and_invalidate() {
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
                "yaw": 0.45,
                "pitch": 0.4,
                "distance": 14.0,
                "ortho_height": 10.0,
                "fov_y": 0.8,
                "near": 0.1,
                "far": 80.0
            })
            .to_string(),
        )
        .unwrap();

    let make_pipeline = |v0_yaw: f64| {
        serde_json::json!({
            "hdr": "off",
            "environment": {
                "light_direction": [0.55, 0.8, 0.25],
                "light_color": [3.5, 3.4, 3.2],
                "ambient": [0.2, 0.22, 0.26],
                "fog_density": 0.0,
                "shadows": true,
                "shadow": {
                    "bounds": { "center": [0.0, 0.0, 0.0], "radius": 18.0 },
                    "map_size": 512,
                    "snap": true,
                    "cascades": 2,
                    "cascade_split": 0.3,
                    "cascade_blend": 0.1
                }
            },
            "views": [
                {
                    "id": "v0",
                    "size": [32, 32],
                    "camera": {
                        "projection": "perspective",
                        "target": [0.0, 0.0, 0.0],
                        "yaw": v0_yaw,
                        "pitch": 0.45,
                        "distance": 12.0,
                        "ortho_height": 10.0,
                        "fov_y": 0.8,
                        "near": 0.1,
                        "far": 80.0
                    },
                    "rect": [0.0, 0.0, 0.5, 0.5]
                },
                {
                    "id": "v1",
                    "size": [32, 32],
                    "camera": {
                        "projection": "perspective",
                        "target": [3.0, 0.0, -3.0],
                        "yaw": 0.9,
                        "pitch": 0.5,
                        "distance": 13.0,
                        "ortho_height": 10.0,
                        "fov_y": 0.8,
                        "near": 0.1,
                        "far": 80.0
                    },
                    "rect": [0.5, 0.0, 0.5, 0.5]
                }
            ]
        })
    };

    let mut scene_entities = serde_json::Map::new();
    scene_entities.insert(
        "e6700000-0000-4000-8000-000000000001".into(),
        serde_json::json!({
            "label": "Ground",
            "parent": null,
            "components": {
                "engine.transform3d@1": { "translation": [0.0, -0.5, 0.0], "rotation": [0,0,0,1], "scale": [24.0, 0.5, 24.0] },
                "engine.presentation@1": { "role": "decoration", "active": true },
                "engine.shape@1": { "kind": "box", "color": [0.45, 0.48, 0.52] },
                "engine.render_pipeline@1": make_pipeline(-0.6)
            }
        }),
    );
    for i in 0..8usize {
        let x = (i as f32 - 3.5) * 1.4;
        let z = if i % 2 == 0 { -1.2 } else { 1.2 };
        let blended = i >= 5;
        let mut comps = serde_json::json!({
            "engine.transform3d@1": { "translation": [x, 0.6, z], "rotation": [0,0,0,1], "scale": [0.9, 1.2, 0.9] },
            "engine.presentation@1": { "role": "decoration", "active": true },
            "engine.shape@1": { "kind": if i % 2 == 0 { "box" } else { "sphere" }, "color": [0.25 + i as f32 * 0.08, 0.6, 0.8 - i as f32 * 0.05] }
        });
        if blended {
            comps["engine.material@1"] = serde_json::json!({
                "color": [0.25, 0.78, 0.88],
                "roughness": 0.35,
                "metallic": 0.0,
                "alpha_mode": "blend",
                "opacity": 0.6
            });
        }
        scene_entities.insert(
            format!("e6700000-0000-4000-8000-{:012}", i + 2),
            serde_json::json!({ "label": format!("Obj {i}"), "parent": null, "components": comps }),
        );
    }
    let scene: engine_model::Scene = serde_json::from_value(serde_json::json!({
        "schema_version": 1,
        "id": "e6700000-0000-4000-8000-000000000000",
        "label": "Multi-view shared prep regression",
        "entities": scene_entities
    }))
    .unwrap();
    let engine = engine_core::EngineBuilder::new().build(scene, 5).unwrap();
    let mut entities = engine.presentation_ref().to_vec();
    pollster::block_on(renderer.prepare_scene_render_pipeline(&entities).unwrap()).unwrap();

    // Warmup frame (may resize instance buffer once).
    renderer.draw_entities(&entities, &[]).unwrap();
    let sha_warm = renderer.capture_rgba().unwrap().pixel_sha256();
    assert_eq!(renderer.frame_prep.mesh_prep_builds, 1);
    assert_eq!(renderer.frame_prep.mesh_prep_hits, 2);

    // Steady-state frame: 1 shared mesh prep build, 2 shared prep hits, and ONE queue.submit!
    let submits_before = renderer.queue_submits;
    renderer.draw_entities(&entities, &[]).unwrap();
    let sha_steady = renderer.capture_rgba().unwrap().pixel_sha256();
    assert_eq!(sha_steady, sha_warm);
    assert_eq!(renderer.frame_prep.mesh_prep_builds, 2);
    assert_eq!(renderer.frame_prep.mesh_prep_hits, 4);
    assert_eq!(
        renderer.queue_submits - submits_before,
        1,
        "steady-state 3-view frame must share one CommandEncoder and submit once"
    );

    // Mutate an opaque entity's transform -> pixels must change cleanly.
    let obj_idx = entities.iter().position(|e| e.label == "Obj 1").unwrap();
    entities[obj_idx].translation[0] += 1.5;
    entities[obj_idx].world_matrix = Some(
        Mat4::from_scale_rotation_translation(
            Vec3::from_array(entities[obj_idx].scale),
            glam::Quat::from_array(entities[obj_idx].rotation),
            Vec3::from_array(entities[obj_idx].translation),
        )
        .to_cols_array_2d(),
    );
    renderer.draw_entities(&entities, &[]).unwrap();
    let sha_moved = renderer.capture_rgba().unwrap().pixel_sha256();
    assert_ne!(
        sha_moved, sha_steady,
        "moving an opaque object must invalidate shared FramePrep"
    );

    // Mutate a secondary view camera -> secondary view must re-render cleanly.
    let ground_idx = entities.iter().position(|e| e.label == "Ground").unwrap();
    entities[ground_idx].render_pipeline = Some(Box::new(
        engine_model::RenderPipeline::parse_value(make_pipeline(1.1)).unwrap(),
    ));
    pollster::block_on(renderer.prepare_scene_render_pipeline(&entities).unwrap()).unwrap();
    renderer.draw_entities(&entities, &[]).unwrap();
    let sha_cam = renderer.capture_rgba().unwrap().pixel_sha256();
    assert_ne!(
        sha_cam, sha_moved,
        "rotating secondary view camera must update secondary view pixels"
    );
    assert!(renderer.fault.lock().unwrap().is_none());
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn static_sprite_batch_and_chunked_upload_cache_skip_and_invalidate() {
    let Ok(mut renderer) = pollster::block_on(SceneRenderer::create_native_offscreen([64, 64]))
    else {
        return;
    };
    renderer.set_grid(false);
    renderer.set_gizmos(false);
    let ortho = serde_json::json!({
        "projection": "orthographic",
        "target": [0.0, 0.0, 0.0],
        "yaw": 0.0,
        "pitch": 0.0,
        "distance": 4.0,
        "ortho_height": 4.0,
        "fov_y": 0.8,
        "near": 0.05,
        "far": 100.0
    })
    .to_string();
    renderer.set_camera(&ortho).unwrap();

    // Import a 2x2 white RGBA PNG texture.
    let mut png = Vec::new();
    let mut img = image::RgbaImage::new(2, 2);
    for p in img.pixels_mut() {
        *p = image::Rgba([255, 255, 255, 255]);
    }
    img.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .unwrap();
    let tex_id = format!("{:064x}", 0xA701_u64);
    renderer.import_texture(&tex_id, &png).unwrap();

    let scene: engine_model::Scene = serde_json::from_value(serde_json::json!({
        "schema_version": 1,
        "id": "e6710000-0000-4000-8000-000000000000",
        "label": "Static sprite batch cache fixture",
        "entities": {
            "e6710000-0000-4000-8000-000000000001": {
                "label": "Pipeline",
                "parent": null,
                "components": {
                    "engine.transform3d@1": { "translation": [0,0,0], "rotation": [0,0,0,1], "scale": [1,1,1] },
                    "engine.presentation@1": { "role": "decoration", "active": true },
                    "engine.render_pipeline@1": { "hdr": "off", "environment": { "shadows": false }, "views": [] }
                }
            }
        }
    }))
    .unwrap();
    let engine = engine_core::EngineBuilder::new().build(scene, 3).unwrap();
    let entities = engine.presentation_ref();
    pollster::block_on(renderer.prepare_scene_render_pipeline(entities).unwrap()).unwrap();

    let make_batches = |count: usize, tint: [f32; 4]| {
        let mut instances = Vec::with_capacity(count);
        for i in 0..count {
            let x = ((i % 32) as f32 - 15.5) * 0.08;
            let y = (((i / 32) % 32) as f32 - 15.5) * 0.08;
            instances.push(engine_model::SpriteInstance2d {
                position: [x, y, 0.0],
                size: [0.06, 0.06],
                rotation: 0.0,
                uv_rect: [0.0, 0.0, 1.0, 1.0],
                tint,
                ..engine_model::SpriteInstance2d::default()
            });
        }
        engine_model::SpriteBatches2d {
            batches: vec![engine_model::SpriteBatch2d {
                texture: tex_id.clone(),
                layer: 0,
                filter: "nearest".into(),
                blend: engine_model::SpriteBlend::Alpha,
                instances,
            }],
        }
    };

    // 1. Small static batch: frame 1 uploads, frame 2 hits StaticSpriteBatchCache with 0 uploads.
    renderer
        .set_sprite_batches(make_batches(64, [0.2, 0.8, 0.4, 1.0]))
        .unwrap();
    renderer.draw_entities(entities, &[]).unwrap();
    let sha_1 = renderer.capture_rgba().unwrap().pixel_sha256();
    let uploads_after_1 = renderer.sprite_buffer_uploads;
    assert!(uploads_after_1 >= 1);

    renderer.draw_entities(entities, &[]).unwrap();
    let sha_2 = renderer.capture_rgba().unwrap().pixel_sha256();
    assert_eq!(sha_2, sha_1);
    assert_eq!(
        renderer.sprite_buffer_uploads, uploads_after_1,
        "static SpriteBatches2d must skip GPU buffer upload on unchanged frame"
    );
    assert_eq!(renderer.static_sprite_batch_cache.hits, 1);

    // Mutate tint -> invalidates cache and changes pixels.
    renderer
        .set_sprite_batches(make_batches(64, [0.9, 0.25, 0.2, 1.0]))
        .unwrap();
    renderer.draw_entities(entities, &[]).unwrap();
    let sha_3 = renderer.capture_rgba().unwrap().pixel_sha256();
    assert_ne!(sha_3, sha_1);
    assert_eq!(renderer.sprite_buffer_uploads, uploads_after_1 + 1);

    // 2. Large (> staging::max_elements = 13,107) chunked sprite batch: chunk SHA-256 cache skips upload!
    renderer
        .set_sprite_batches(make_batches(14_000, [0.3, 0.5, 0.9, 1.0]))
        .unwrap();
    renderer.draw_entities(entities, &[]).unwrap();
    let sha_big_1 = renderer.capture_rgba().unwrap().pixel_sha256();
    let uploads_big_1 = renderer.sprite_buffer_uploads;

    // Even when StaticSpriteBatchCache is bypassed (e.g. re-setting identical batch content),
    // chunk SHA-256 skips queue.write_buffer!
    renderer
        .set_sprite_batches(make_batches(14_000, [0.3, 0.5, 0.9, 1.0]))
        .unwrap();
    renderer.draw_entities(entities, &[]).unwrap();
    let sha_big_2 = renderer.capture_rgba().unwrap().pixel_sha256();
    assert_eq!(sha_big_2, sha_big_1);
    assert_eq!(
        renderer.sprite_buffer_uploads, uploads_big_1,
        "chunked large sprite upload must skip unchanged chunks via SHA-256 cache"
    );
    assert!(renderer.fault.lock().unwrap().is_none());
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn static_particle_cache_xy_billboard_and_animated_surface_invalidate() {
    let Ok(mut renderer) = pollster::block_on(SceneRenderer::create_native_offscreen([64, 64]))
    else {
        return;
    };
    renderer.set_grid(false);
    renderer.set_gizmos(false);
    let ortho = serde_json::json!({
        "projection": "orthographic",
        "target": [0.0, 0.0, 0.0],
        "yaw": 0.0,
        "pitch": 0.0,
        "distance": 4.0,
        "ortho_height": 3.0,
        "fov_y": 0.8,
        "near": 0.05,
        "far": 100.0
    })
    .to_string();
    renderer.set_camera(&ortho).unwrap();

    let source = serde_json::json!({
        "format": "engine-material-program",
        "version": 1,
        "parameters": { "amount": { "type": "float", "default": 0.25 } },
        "source": "fn material_effect(input: MaterialInput) -> MaterialOutput { var output = material_default(input); output.base_color = vec4<f32>(param_amount(), 0.2, 1.0 - param_amount(), 0.85); return output; }"
    })
    .to_string();
    use sha2::Digest;
    let program_id = format!("{:x}", sha2::Sha256::digest(source.as_bytes()));
    pollster::block_on(
        renderer
            .import_material_program(&program_id, source.as_bytes())
            .unwrap(),
    )
    .unwrap();

    let emitter_id = "e6720000-0000-4000-8000-000000000001";
    let scene: engine_model::Scene = serde_json::from_value(serde_json::json!({
        "schema_version": 1,
        "id": "e6720000-0000-4000-8000-000000000000",
        "label": "Static particle cache fixture",
        "entities": {
            emitter_id: {
                "label": "Emitter",
                "parent": null,
                "components": {
                    "engine.transform3d@1": { "translation": [0,0,0], "rotation": [0,0,0,1], "scale": [1,1,1] },
                    "engine.presentation@1": { "role": "decoration", "active": true },
                    "engine.surface@1": { "program": program_id, "parameters": { "amount": 0.2 } },
                    "engine.particle_emitter@1": { "autoplay": false, "capacity": 16, "lifetime_ticks": [60, 60] },
                    "engine.render_pipeline@1": { "hdr": "off", "environment": { "shadows": false }, "views": [] }
                }
            }
        }
    }))
    .unwrap();
    let mut builder = engine_core::EngineBuilder::new();
    builder.add_plugin(engine_features::FeaturesPlugin).unwrap();
    let engine = builder.build(scene, 7).unwrap();
    let mut entities = engine.presentation_ref().to_vec();
    pollster::block_on(renderer.prepare_scene_render_pipeline(&entities).unwrap()).unwrap();

    for dimension in [
        engine_features::ParticleDimension::Xy,
        engine_features::ParticleDimension::Billboard,
    ] {
        let mut particles: Vec<engine_features::ParticleRenderInstance> = (0..16u32)
            .map(|i| engine_features::ParticleRenderInstance {
                emitter: emitter_id.into(),
                serial: i,
                position: [
                    (i % 4) as f32 * 0.35 - 0.525,
                    (i / 4) as f32 * 0.35 - 0.525,
                    0.0,
                ],
                size: 0.22,
                rotation: 0.0,
                color: [1.0, 1.0, 1.0, 1.0],
                texture: None,
                uv_rect: [0.0, 0.0, 1.0, 1.0],
                mesh: None,
                dimension,
                blend: engine_features::ParticleBlend::Alpha,
                layer: 0,
                soft_distance: 0.0,
                billboard: None,
                velocity: None,
            })
            .collect();

        // Reset surface amount to 0.2.
        entities[0]
            .surface
            .as_mut()
            .unwrap()
            .parameters
            .insert("amount".into(), serde_json::json!(0.2));

        // Frame 1: Cold draw populates StaticParticleCache and uploads GPU buffer.
        renderer.draw_entities(&entities, &particles).unwrap();
        let sha_1 = renderer.capture_rgba().unwrap().pixel_sha256();
        let uploads_1 = if dimension == engine_features::ParticleDimension::Xy {
            renderer.sprite_buffer_uploads
        } else {
            renderer.particle_buffer_uploads
        };
        let hits_1 = renderer.static_particle_cache.hits;

        // Frame 2: Static particles -> cache HIT, 0 GPU buffer uploads, bit-identical pixels!
        renderer.draw_entities(&entities, &particles).unwrap();
        let sha_2 = renderer.capture_rgba().unwrap().pixel_sha256();
        let uploads_2 = if dimension == engine_features::ParticleDimension::Xy {
            renderer.sprite_buffer_uploads
        } else {
            renderer.particle_buffer_uploads
        };
        assert_eq!(sha_2, sha_1);
        assert_eq!(uploads_2, uploads_1);
        assert_eq!(renderer.static_particle_cache.hits, hits_1 + 1);

        // Frame 3: Animated surface parameter with static particles -> STILL hits particle cache
        // (0 vertex buffer uploads!) while resolving live SurfaceDefinition so pixels update!
        entities[0]
            .surface
            .as_mut()
            .unwrap()
            .parameters
            .insert("amount".into(), serde_json::json!(0.9));
        renderer.draw_entities(&entities, &particles).unwrap();
        let sha_3 = renderer.capture_rgba().unwrap().pixel_sha256();
        let uploads_3 = if dimension == engine_features::ParticleDimension::Xy {
            renderer.sprite_buffer_uploads
        } else {
            renderer.particle_buffer_uploads
        };
        assert_ne!(
            sha_3, sha_1,
            "animated surface shader parameter must update pixels even on StaticParticleCache hit"
        );
        assert_eq!(uploads_3, uploads_1);
        assert_eq!(renderer.static_particle_cache.hits, hits_1 + 2);

        // Frame 4: Move a particle -> cache MISS, GPU buffer uploads, pixels update!
        particles[0].position[0] += 0.15;
        renderer.draw_entities(&entities, &particles).unwrap();
        let sha_4 = renderer.capture_rgba().unwrap().pixel_sha256();
        let uploads_4 = if dimension == engine_features::ParticleDimension::Xy {
            renderer.sprite_buffer_uploads
        } else {
            renderer.particle_buffer_uploads
        };
        assert_ne!(sha_4, sha_3);
        assert_eq!(uploads_4, uploads_1 + 1);
        assert_eq!(renderer.static_particle_cache.hits, hits_1 + 2);
    }
    assert!(renderer.fault.lock().unwrap().is_none());
}

#[test]
fn wave16_packed_opaque_front_to_back_sort_matches_reference_and_reuses_scratch() {
    let make_batch = |bounds: Option<(Vec3, Vec3)>, skin: Option<usize>| Batch {
        static_instances: None,
        static_buffer_id: 0,
        static_bounds: None,
        lod_chain: None,
        casts_shadow: true,
        is_dynamic: false,
        world_bounds: bounds,
        skin,
        morph: None,
        material: Arc::new(MaterialKey::DEFAULT),
        material_slot: 0,
        bindless_material_slot: None,
        baked_bindless_slot: None,
        has_splatmap: false,
        blended: false,
        cull_back: true,
        geometry: Geometry::Cube,
        start: 0,
        end: 1,
    };

    let batches = vec![
        make_batch(
            Some((Vec3::new(10.0, 0.0, 0.0), Vec3::new(11.0, 1.0, 1.0))),
            None,
        ),
        make_batch(None, None),
        make_batch(
            Some((Vec3::new(2.0, 0.0, 0.0), Vec3::new(3.0, 1.0, 1.0))),
            Some(0),
        ),
        make_batch(
            Some((Vec3::new(2.5, 0.0, 0.0), Vec3::new(3.5, 1.0, 1.0))),
            Some(1),
        ),
        make_batch(
            Some((Vec3::new(2.0, 0.0, 0.0), Vec3::new(3.0, 1.0, 1.0))),
            None,
        ),
        make_batch(
            Some((Vec3::new(2.0, 0.0, 0.0), Vec3::new(3.0, 1.0, 1.0))),
            None,
        ),
        make_batch(
            Some((Vec3::splat(f32::NAN), Vec3::new(1.0, 1.0, 1.0))),
            None,
        ),
        make_batch(
            Some((Vec3::new(-1.0, -1.0, -1.0), Vec3::new(1.0, 1.0, 1.0))),
            Some(2),
        ),
    ];
    let eye = Vec3::ZERO;
    let initial: Vec<(usize, bool)> = (0..batches.len())
        .rev()
        .map(|i| (i, i.is_multiple_of(2)))
        .collect();

    let mut reference = initial.clone();
    let ref_key = |batch: &Batch| {
        let Some((bmin, bmax)) = batch.world_bounds else {
            return f32::INFINITY;
        };
        if !bmin.is_finite() || !bmax.is_finite() || !eye.is_finite() {
            return f32::INFINITY;
        }
        let d = (eye - eye.clamp(bmin, bmax)).length_squared();
        let d = if d.is_finite() { d } else { f32::INFINITY };
        if batch.skin.is_some() && d.is_finite() {
            let band = (d.sqrt() * 0.25).floor();
            band * band * 16.0
        } else {
            d
        }
    };
    reference.sort_unstable_by(|&(a, _), &(b, _)| {
        ref_key(&batches[a])
            .total_cmp(&ref_key(&batches[b]))
            .then_with(|| a.cmp(&b))
    });

    let mut fast = initial.clone();
    let mut sort_keys = Vec::new();
    super::order_visible_opaque_batches_front_to_back_with_scratch(
        &batches,
        eye,
        &mut fast,
        &mut sort_keys,
    );
    assert_eq!(fast, reference);

    // Steady-state second sort reuses `sort_keys` allocation with zero growth.
    let ptr = sort_keys.as_ptr();
    let cap = sort_keys.capacity();
    let mut fast2 = initial;
    super::order_visible_opaque_batches_front_to_back_with_scratch(
        &batches,
        eye,
        &mut fast2,
        &mut sort_keys,
    );
    assert_eq!(fast2, reference);
    assert_eq!(sort_keys.as_ptr(), ptr);
    assert_eq!(sort_keys.capacity(), cap);
}

#[test]
fn wave16_material_default_parameters_and_fast_transforms_bit_exact() {
    assert_eq!(
        material::DEFAULT_PARAMETERS,
        material::Values::default().parameters(false),
        "compile-time DEFAULT_PARAMETERS must match Values::default().parameters(false) bit-for-bit"
    );
    assert!(
        MaterialKey::DEFAULT
            == MaterialKey::new(
                [TextureKey::White; 5],
                material::Values::default().parameters(false),
            )
    );

    // Verify fast-path identity transforms with clearcoat/sheen/rim match full formula.
    let mut vals = material::Values {
        emissive: [0.25, 0.5, 0.75],
        clearcoat: 0.4,
        clearcoat_roughness: 0.2,
        sheen: 0.6,
        sheen_roughness: 0.3,
        rim: 0.8,
        ..material::Values::default()
    };
    let fast_bits = vals.parameters(true);
    vals.transforms[0].rotation = 0.75;
    let rot_bits = vals.parameters(true);
    assert_eq!(rot_bits[16], 0.75f32.cos().to_bits());
    assert_eq!(rot_bits[17], 0.75f32.sin().to_bits());
    assert_eq!(fast_bits[19], 0.4f32.to_bits());
    assert_eq!(fast_bits[27], 0.2f32.to_bits());
    assert_eq!(fast_bits[35], 0.6f32.to_bits());
    assert_eq!(fast_bits[43], 0.3f32.to_bits());
    assert_eq!(fast_bits[51], 0.8f32.to_bits());
}

#[test]
fn wave16_extract_with_local_plan_matches_separate_passes_bit_exact() {
    let scene: engine_model::Scene = serde_json::from_value(serde_json::json!({
        "schema_version": 1,
        "id": "e1600000-0000-4000-8000-000000000000",
        "label": "Single-pass light extraction parity",
        "entities": {
            "e1600000-0000-4000-8000-000000000001": {
                "label": "Box",
                "parent": null,
                "components": {
                    "engine.transform3d@1": { "translation": [0,0,0], "rotation": [0,0,0,1], "scale": [1,1,1] },
                    "engine.presentation@1": { "role": "decoration", "active": true },
                    "engine.shape@1": { "kind": "box", "color": [0.5,0.5,0.5] }
                }
            },
            "e1600000-0000-4000-8000-000000000002": {
                "label": "Point",
                "parent": null,
                "components": {
                    "engine.transform3d@1": { "translation": [2.0, 4.0, -1.0], "rotation": [0,0,0,1], "scale": [1,1,1] },
                    "engine.presentation@1": { "role": "object", "active": true },
                    "engine.light@1": { "kind": "point", "color": [1.0, 0.9, 0.8], "intensity": 50.0, "range": 15.0, "cast_shadows": true }
                }
            },
            "e1600000-0000-4000-8000-000000000003": {
                "label": "Spot",
                "parent": null,
                "components": {
                    "engine.transform3d@1": { "translation": [-3.0, 6.0, 2.0], "rotation": [-std::f32::consts::FRAC_1_SQRT_2, 0.0, 0.0, std::f32::consts::FRAC_1_SQRT_2], "scale": [1,1,1] },
                    "engine.presentation@1": { "role": "object", "active": true },
                    "engine.light@1": { "kind": "spot", "color": [0.8, 0.9, 1.0], "intensity": 80.0, "range": 20.0, "inner_cone": 0.3, "outer_cone": 0.7, "cast_shadows": true }
                }
            }
        }
    }))
    .unwrap();
    let engine = engine_core::EngineBuilder::new().build(scene, 1).unwrap();
    let entities = engine.presentation_ref();
    let presence = EntityPresence::scan(entities);
    assert!(presence.light);
    assert!(presence.first_light < entities.len());

    let (mut ref_lights, ref_count) = lighting::extract(entities).unwrap();
    let ref_plan = local_shadows::plan(entities, &mut ref_lights).unwrap();

    let (fast_lights, fast_count, fast_plan) =
        lighting::extract_with_local_plan(&entities[presence.first_light..]).unwrap();

    assert_eq!(fast_count, ref_count);
    assert_eq!(fast_plan.faces, ref_plan.faces);
    assert_eq!(
        bytemuck::bytes_of(&fast_lights),
        bytemuck::bytes_of(&ref_lights)
    );
    for face in 0..local_shadows::MAX_FACES {
        assert_eq!(
            fast_plan.projections[face].map(|c| c.map(f32::to_bits)),
            ref_plan.projections[face].map(|c| c.map(f32::to_bits))
        );
    }
}

#[test]
fn wave16_transform_aabb_center_half_matches_transform_aabb_bit_exact() {
    let lmin = Vec3::new(-0.75, -1.25, -0.5);
    let lmax = Vec3::new(1.5, 0.5, 2.0);
    let center = (lmin + lmax) * 0.5;
    let half = (lmax - lmin).abs() * 0.5;
    let models = [
        Mat4::from_scale_rotation_translation(
            Vec3::new(1.5, 0.75, 2.25),
            glam::Quat::from_euler(glam::EulerRot::XYZ, 0.4, -0.9, 1.1),
            Vec3::new(-12.0, 3.5, 42.0),
        ),
        Mat4::from_cols_array(&[
            -2.0, 0.5, 0.25, 0.0, 0.3, 1.7, -0.4, 0.0, -0.1, 0.6, 0.8, 0.0, 5.0, -7.0, 9.0, 1.0,
        ]),
    ];
    for model in models {
        let (rmin, rmax) = gpu_bounds::transform_aabb(lmin, lmax, model);
        let inst = Instance::with_model(model, [1.0; 3], 0.5, 0.0);
        let (fmin, fmax) = gpu_bounds::transform_aabb_center_half(center, half, &inst.model_rows);
        assert_eq!(
            fmin.to_array().map(f32::to_bits),
            rmin.to_array().map(f32::to_bits)
        );
        assert_eq!(
            fmax.to_array().map(f32::to_bits),
            rmax.to_array().map(f32::to_bits)
        );
    }
}

#[test]
fn wave16_skin_blend_cache_accepts_rings_and_rejects_singular() {
    let palette = [
        Mat4::from_translation(Vec3::new(0.0, 0.5, 0.0)) * Mat4::from_rotation_y(0.3),
        Mat4::from_translation(Vec3::new(0.2, 1.0, -0.1)) * Mat4::from_rotation_z(-0.2),
    ];
    let make_vert = |x: f32, y: f32, joints: [u16; 4], weights: [f32; 4]| Vertex {
        position: [x, y, 0.0],
        normal: [0.0, 1.0, 0.0],
        uv: [0.0, 0.0],
        uv1: [0.0, 0.0],
        joints,
        color: DEFAULT_VERTEX_COLOR,
        weights,
        tangent: [1.0, 0.0, 0.0, 1.0],
    };
    let ring: Vec<Vertex> = (0..16)
        .map(|i| make_vert(i as f32 * 0.1, 1.0, [0, 1, 0, 0], [0.6, 0.4, 0.0, 0.0]))
        .collect();
    skin::validate_skin(&ring, &palette, Mat4::IDENTITY).unwrap();

    // A singular 2-bone blend must still be rejected even after valid cached vertices.
    let mut bad_ring = ring.clone();
    bad_ring.push(make_vert(0.0, 0.0, [0, 1, 0, 0], [0.0, 0.0, 0.0, 0.0]));
    assert!(skin::validate_skin(&bad_ring, &palette, Mat4::IDENTITY).is_err());
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn wave16_steady_state_prep_zero_alloc_and_prepared_cache_fast_path() {
    let Ok(mut renderer) = pollster::block_on(SceneRenderer::create_native_offscreen([64, 64]))
    else {
        return;
    };
    renderer.set_grid(false);
    renderer.set_gizmos(false);

    let mut entities_json = serde_json::Map::new();
    for i in 0..64usize {
        let x = (i % 8) as f32 * 1.6 - 5.6;
        let z = (i / 8) as f32 * 1.6 - 5.6;
        let mut components = serde_json::json!({
            "engine.transform3d@1": { "translation": [x, 0.0, z], "rotation": [0, 0, 0, 1], "scale": [0.8, 0.8, 0.8] },
            "engine.presentation@1": { "role": "decoration", "active": true },
            "engine.shape@1": { "kind": if i.is_multiple_of(2) { "box" } else { "sphere" }, "color": [0.3, 0.6, 0.8] },
            "engine.material@1": { "color": [0.3 + (i % 4) as f32 * 0.1, 0.5, 0.7], "roughness": 0.5, "metallic": 0.1 }
        });
        if i == 0 {
            components["engine.render_pipeline@1"] = serde_json::json!({
                "hdr": "off",
                "environment": { "shadows": false },
                "views": []
            });
        }
        entities_json.insert(
            format!("e1610000-0000-4000-8000-{i:012}"),
            serde_json::json!({ "label": format!("Obj {i}"), "parent": null, "components": components }),
        );
    }
    let scene: engine_model::Scene = serde_json::from_value(serde_json::json!({
        "schema_version": 1,
        "id": "e1610000-0000-4000-8000-ffffffffffff",
        "label": "Wave 16 steady state",
        "entities": entities_json
    }))
    .unwrap();
    let engine = engine_core::EngineBuilder::new().build(scene, 1).unwrap();
    let entities = engine.presentation_ref();
    pollster::block_on(renderer.prepare_scene_render_pipeline(entities).unwrap()).unwrap();

    // Warm up caches across 2 frames.
    for _ in 0..2 {
        renderer.draw_entities(entities, &[]).unwrap();
    }
    let sha_ref = renderer.capture_rgba().unwrap().pixel_sha256();
    let cached_idx = renderer.render_cache.borrow().last_prepared_index;
    let sort_keys_cap = renderer.view_containers.opaque_sort_keys.capacity();
    let group_keys_cap = renderer.view_containers.group_keys.capacity();

    // Steady-state frames reuse prepared cache index and all ViewContainers scratch buffers
    // with zero growth and bit-identical pixels.
    for _ in 0..4 {
        renderer.draw_entities(entities, &[]).unwrap();
        assert_eq!(
            renderer.render_cache.borrow().last_prepared_index,
            cached_idx
        );
        assert_eq!(
            renderer.view_containers.opaque_sort_keys.capacity(),
            sort_keys_cap
        );
        assert_eq!(
            renderer.view_containers.group_keys.capacity(),
            group_keys_cap
        );
    }
    assert_eq!(renderer.capture_rgba().unwrap().pixel_sha256(), sha_ref);
    assert!(renderer.fault.lock().unwrap().is_none());
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn wave17_msaa_4x_smooths_diagonal_silhouette_and_preserves_1x_bit_exact() {
    let Ok(mut renderer) = pollster::block_on(SceneRenderer::create_native_offscreen([128, 128]))
    else {
        return;
    };
    renderer.set_grid(false);
    renderer.set_gizmos(false);
    renderer
        .set_camera(
            &serde_json::json!({
                "projection": "orthographic",
                "target": [0.0, 0.0, 0.0],
                "yaw": 0.0,
                "pitch": 0.0,
                "distance": 6.0,
                "ortho_height": 3.0,
                "fov_y": 0.8,
                "near": 0.1,
                "far": 40.0
            })
            .to_string(),
        )
        .unwrap();

    let rot = glam::Quat::from_rotation_z(0.52);
    let make_scene_entities = |msaa: Option<u32>| {
        let mut pipe_json = serde_json::json!({
            "hdr": "auto",
            "environment": {
                "clear_color": [0.0, 0.0, 0.0],
                "fog_density": 0.0,
                "shadows": false
            },
            "post": {
                "tone_mapping": "none",
                "fxaa": false
            },
            "views": []
        });
        if let Some(samples) = msaa {
            pipe_json["msaa"] = serde_json::json!(samples);
        }
        let pipeline = engine_model::RenderPipeline::parse_value(pipe_json).unwrap();
        let features = engine_model::MaterialFeatures {
            shading: engine_model::MaterialShading::Unlit,
            ..Default::default()
        };
        vec![RenderEntity {
            id: "e1700000-0000-4000-8000-000000000001".into(),
            label: "Rotated White Box".into(),
            kind: "box".into(),
            role: "decoration".into(),
            active: true,
            color: [1.0, 1.0, 1.0],
            roughness: 1.0,
            metallic: 0.0,
            material_override: false,
            translation: [0.0, 0.0, 0.0],
            rotation: rot.to_array(),
            scale: [1.6, 1.6, 0.4],
            world_matrix: Some(
                Mat4::from_scale_rotation_translation(Vec3::new(1.6, 1.6, 0.4), rot, Vec3::ZERO)
                    .to_cols_array_2d(),
            ),
            color_texture: None,
            material_features: Some(Box::new(features)),
            surface: None,
            light: None,
            light2d: None,
            light2d_environment: None,
            light2d_occluder: None,
            light2d_receiver: None,
            environment_lighting: None,
            reflection_probe: None,
            lightmap: None,
            decal: None,
            debug_draw: None,
            gpu_particle_emitter: None,
            gpu_particle_state: None,
            instance_set: None,
            instance_burst: None,
            vat_crowd: None,
            procedural_mesh: None,
            terrain: None,
            mesh_id: None,
            mesh_node: None,
            mesh_lod: None,
            lod: None,
            camera2d: None,
            skin: None,
            morph_weights: None,
            sprite: None,
            tilemap: None,
            sprite_skin: None,
            render_pipeline: Some(Box::new(pipeline)),
            view_texture: None,
            pixel_snap: None,
            dither_fade: None,
        }]
    };

    // 1. Default omitted msaa compiles ZERO MSAA pipelines and reports msaa_samples == 1.
    let entities_default = make_scene_entities(None);
    pollster::block_on(
        renderer
            .prepare_scene_render_pipeline(&entities_default)
            .unwrap(),
    )
    .unwrap();
    renderer.draw_entities(&entities_default, &[]).unwrap();
    let capture_default = renderer.capture_rgba().unwrap();
    assert!(
        renderer.post_passes.msaa_ldr.is_none() && renderer.post_passes.msaa_hdr.is_none(),
        "default msaa == 1 must lazily compile zero 4x MSAA pipelines"
    );
    let caps_default: serde_json::Value =
        serde_json::from_str(&renderer.capabilities_json()).unwrap();
    assert_eq!(caps_default["msaa_samples"], 1);
    assert_eq!(caps_default["tone"]["msaa_samples"], 1);

    // 2. Explicit msaa: 1 is 100% bit-exact with omitted default and has hard binary stair-stepping.
    let entities_1x = make_scene_entities(Some(1));
    pollster::block_on(
        renderer
            .prepare_scene_render_pipeline(&entities_1x)
            .unwrap(),
    )
    .unwrap();
    renderer.draw_entities(&entities_1x, &[]).unwrap();
    let capture_1x = renderer.capture_rgba().unwrap();
    assert_eq!(
        capture_1x.pixel_sha256(),
        capture_default.pixel_sha256(),
        "explicit msaa: 1 must render bit-exact identically to omitted default"
    );

    let count_bands = |rgba: &[u8]| -> (usize, usize, usize) {
        let mut bg = 0usize;
        let mut mid = 0usize;
        let mut fg = 0usize;
        for px in rgba.as_chunks::<4>().0 {
            let luma = px[0];
            if luma <= 5 {
                bg += 1;
            } else if luma >= 250 {
                fg += 1;
            } else {
                mid += 1;
            }
        }
        (bg, mid, fg)
    };
    let (bg_1x, mid_1x, fg_1x) = count_bands(&capture_1x.rgba);
    assert!(
        bg_1x > 1000 && fg_1x > 1000,
        "scene must show white box on black bg"
    );
    assert_eq!(
        mid_1x, 0,
        "msaa: 1 unlit white-on-black silhouette must have hard binary edges (0 intermediate pixels)"
    );

    // 3. Opt-in msaa: 4 activates 4x hardware MSAA on native Metal and produces smooth edge pixels.
    let entities_4x = make_scene_entities(Some(4));
    pollster::block_on(
        renderer
            .prepare_scene_render_pipeline(&entities_4x)
            .unwrap(),
    )
    .unwrap();
    renderer.draw_entities(&entities_4x, &[]).unwrap();
    let capture_4x = renderer.capture_rgba().unwrap();
    let caps_4x: serde_json::Value = serde_json::from_str(&renderer.capabilities_json()).unwrap();
    if renderer.backend_name == "Metal" {
        assert_eq!(caps_4x["msaa_samples"], 4);
        assert_eq!(caps_4x["tone"]["msaa_samples"], 4);
        assert_eq!(caps_4x["render_pipeline"]["msaa_samples"], 4);
    }
    if caps_4x["msaa_samples"] == 4 {
        let (bg_4x, mid_4x, fg_4x) = count_bands(&capture_4x.rgba);
        assert!(bg_4x > 1000 && fg_4x > 1000);
        assert!(
            mid_4x >= 40,
            "msaa: 4 must produce smooth intermediate anti-aliased edge pixels along diagonal edges, got {mid_4x}"
        );
        assert_ne!(capture_4x.pixel_sha256(), capture_1x.pixel_sha256());

        // Second static frame must hit the 4x RenderBundle cache with bit-exact output.
        let hits_before = renderer.render_bundle_hits();
        renderer.draw_entities(&entities_4x, &[]).unwrap();
        assert_eq!(renderer.render_bundle_hits(), hits_before + 1);
        assert_eq!(
            renderer.capture_rgba().unwrap().pixel_sha256(),
            capture_4x.pixel_sha256()
        );
    }

    // 4. Adapter fallback: when adapter lacks 4x MSAA support, gracefully resolves to 1x without panic/fault.
    renderer.post_passes.msaa_x4_override = Some(false);
    pollster::block_on(
        renderer
            .prepare_scene_render_pipeline(&entities_4x)
            .unwrap(),
    )
    .unwrap();
    renderer.draw_entities(&entities_4x, &[]).unwrap();
    let caps_fallback: serde_json::Value =
        serde_json::from_str(&renderer.capabilities_json()).unwrap();
    assert_eq!(caps_fallback["msaa_samples"], 1);
    assert_eq!(caps_fallback["tone"]["msaa_samples"], 1);
    assert_eq!(caps_fallback["render_pipeline"]["msaa_requested"], 4);
    assert_eq!(caps_fallback["render_pipeline"]["msaa_samples"], 1);
    assert_eq!(
        renderer.capture_rgba().unwrap().pixel_sha256(),
        capture_1x.pixel_sha256(),
        "fallback to 1x must match msaa: 1 bit-for-bit"
    );
    assert!(renderer.fault.lock().unwrap().is_none());
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn wave17_msaa_4x_hdr_sky_shadows_ssao_and_outlines_zero_validation_errors() {
    let Ok(mut renderer) = pollster::block_on(SceneRenderer::create_native_offscreen([96, 96]))
    else {
        return;
    };
    renderer.set_grid(true);
    renderer.set_gizmos(false);
    renderer
        .set_camera(
            &serde_json::json!({
                "projection": "perspective",
                "target": [0.0, 0.5, 0.0],
                "yaw": 0.65,
                "pitch": 0.38,
                "distance": 7.5,
                "ortho_height": 6.0,
                "fov_y": 0.85,
                "near": 0.1,
                "far": 80.0
            })
            .to_string(),
        )
        .unwrap();

    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    if let Ok(adapter) =
        pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::LowPower,
            compatible_surface: None,
            force_fallback_adapter: false,
            apply_limit_buckets: false,
        }))
        && renderer.backend_name == "Metal"
    {
        assert!(
            post::adapter_supports_msaa_x4(&adapter, wgpu::TextureFormat::Rgba16Float),
            "native Metal adapter must report MULTISAMPLE_X4 + MULTISAMPLE_RESOLVE for Rgba16Float"
        );
    }

    let make_box =
        |idx: usize, pos: [f32; 3], scale: [f32; 3], rot: glam::Quat, color: [f32; 3]| {
            RenderEntity {
                id: format!("e1710000-0000-4000-8000-{idx:012}"),
                label: format!("MsaaBox {idx}"),
                kind: "box".into(),
                role: "decoration".into(),
                active: true,
                color,
                roughness: 0.45,
                metallic: 0.1,
                material_override: false,
                translation: pos,
                rotation: rot.to_array(),
                scale,
                world_matrix: Some(
                    Mat4::from_scale_rotation_translation(
                        Vec3::from_array(scale),
                        rot,
                        Vec3::from_array(pos),
                    )
                    .to_cols_array_2d(),
                ),
                color_texture: None,
                material_features: Some(Box::new(engine_model::MaterialFeatures::default())),
                surface: None,
                light: None,
                light2d: None,
                light2d_environment: None,
                light2d_occluder: None,
                light2d_receiver: None,
                environment_lighting: None,
                reflection_probe: None,
                lightmap: None,
                decal: None,
                debug_draw: None,
                gpu_particle_emitter: None,
                gpu_particle_state: None,
                instance_set: None,
                instance_burst: None,
                vat_crowd: None,
                procedural_mesh: None,
                terrain: None,
                mesh_id: None,
                mesh_node: None,
                mesh_lod: None,
                lod: None,
                camera2d: None,
                skin: None,
                morph_weights: None,
                sprite: None,
                tilemap: None,
                sprite_skin: None,
                render_pipeline: None,
                view_texture: None,
                pixel_snap: None,
                dither_fade: None,
            }
        };

    let pipeline = engine_model::RenderPipeline::parse_value(serde_json::json!({
        "hdr": "auto",
        "msaa": 4,
        "environment": {
            "light_direction": [-0.5, 0.85, 0.35],
            "light_color": [4.5, 4.2, 3.8],
            "ambient": [0.25, 0.3, 0.4],
            "shadows": true,
            "sky": {
                "enabled": true,
                "zenith_color": [0.1, 0.25, 0.65],
                "horizon_color": [0.6, 0.78, 0.95],
                "ground_color": [0.18, 0.16, 0.14],
                "sun_disc_size": 2.0,
                "sun_disc_intensity": 6.0
            }
        },
        "post": {
            "bloom": { "enabled": true, "strength": 0.3, "threshold": 1.0 },
            "ssao": { "enabled": true, "intensity": 0.8, "radius": 0.5 }
        },
        "views": []
    }))
    .unwrap();

    let mut ground = make_box(
        1,
        [0.0, -0.5, 0.0],
        [12.0, 0.5, 12.0],
        glam::Quat::IDENTITY,
        [0.6, 0.62, 0.66],
    );
    ground.render_pipeline = Some(Box::new(pipeline));
    let caster = make_box(
        2,
        [0.0, 0.8, 0.0],
        [1.4, 1.8, 1.4],
        glam::Quat::from_rotation_y(0.6) * glam::Quat::from_rotation_z(0.25),
        [0.9, 0.35, 0.25],
    );
    let mut glass = make_box(
        3,
        [1.8, 0.7, 1.1],
        [1.0, 1.2, 1.0],
        glam::Quat::IDENTITY,
        [0.25, 0.75, 0.95],
    );
    glass.material_features.as_mut().unwrap().alpha_mode = engine_model::AlphaMode::Blend;
    glass.material_features.as_mut().unwrap().opacity = 0.5;

    let mut entities = vec![ground, caster, glass];

    // Pass 1: HDR + 4x MSAA + sky dome + shadows + SSAO + bloom + merged sorted transparency.
    pollster::block_on(renderer.prepare_scene_render_pipeline(&entities).unwrap()).unwrap();
    renderer.draw_entities(&entities, &[]).unwrap();
    let frame1 = renderer.capture_rgba().unwrap();
    assert!(
        frame1.rgba.iter().any(|&c| c > 20),
        "rendered HDR MSAA scene must be non-black"
    );
    let caps: serde_json::Value = serde_json::from_str(&renderer.capabilities_json()).unwrap();
    if renderer.hdr_supported {
        assert_eq!(caps["render_pipeline"]["hdr_active"], true);
    }
    if renderer.backend_name == "Metal" {
        assert_eq!(caps["msaa_samples"], 4);
    }
    assert!(
        renderer.fault.lock().unwrap().is_none(),
        "HDR + sky + shadows + SSAO + bloom + 4x MSAA must emit zero wgpu validation errors"
    );

    // Pass 2: Add outlines (exercises single-sampled outline prepass + 4x MSAA lit pass + outline composite + 1x transparent pass).
    entities[1].material_features.as_mut().unwrap().outline = Some(engine_model::MaterialOutline {
        color: [0.05, 0.05, 0.08],
        width: 2,
        ..Default::default()
    });
    pollster::block_on(renderer.prepare_scene_render_pipeline(&entities).unwrap()).unwrap();
    renderer.draw_entities(&entities, &[]).unwrap();
    let _frame2 = renderer.capture_rgba().unwrap();
    assert!(
        renderer.fault.lock().unwrap().is_none(),
        "4x MSAA combined with outlines and transparency must emit zero wgpu validation errors"
    );

    // Pass 3: Resize while 4x MSAA is active and draw again cleanly.
    renderer.resize(128, 96).unwrap();
    renderer.draw_entities(&entities, &[]).unwrap();
    let frame3 = renderer.capture_rgba().unwrap();
    assert_eq!((frame3.width, frame3.height), (128, 96));
    assert!(
        renderer.fault.lock().unwrap().is_none(),
        "resizing with 4x MSAA active must emit zero wgpu validation errors"
    );

    // Pass 4: Combine all Wave 17 features together: 4x MSAA + HDR + sky + shadows + SSAO
    // + Bokeh DoF + depth-raymarched contact shadows + backlit translucency + refractive transmission.
    {
        let rp = entities[0].render_pipeline.as_mut().unwrap();
        rp.post.dof = engine_model::DofSettings {
            enabled: true,
            focus_distance: 6.0,
            focus_range: 3.0,
            max_blur: 4.0,
        };
        rp.post.contact_shadows = engine_model::ContactShadowSettings {
            enabled: true,
            length: 0.6,
            thickness: 0.1,
            intensity: 0.8,
        };
    }
    entities[1].material_features.as_mut().unwrap().translucency = 0.65;
    {
        let glass_mat = entities[2].material_features.as_mut().unwrap();
        glass_mat.transmission = 0.85;
        glass_mat.ior = 1.52;
    }
    renderer.draw_entities(&entities, &[]).unwrap();
    let frame4 = renderer.capture_rgba().unwrap();
    assert_ne!(
        frame4.rgba, frame3.rgba,
        "enabling DoF, contact shadows, translucency, and transmission must visibly update the frame"
    );
    assert!(
        renderer.fault.lock().unwrap().is_none(),
        "all Wave 17 features combined must emit zero wgpu validation errors"
    );
}

#[cfg(all(not(target_arch = "wasm32"), feature = "native"))]
#[test]
fn vat_crowd_scene_end_to_end_color_and_shadow_passes_render_576_instances() {
    use crate::vat::{
        VatBaker, VatClipSpec, VatGpuVertex, VatMeshVertex, VatPrecision, encode_vat_atlas_v1,
    };
    use engine_core::EngineBuilder;
    use engine_model::Scene;
    use engine_model::vat_crowd::{VAT_CROWD, VatCrowd, VatCrowdEntry};
    use serde_json::{Value, json};
    use sha2::{Digest, Sha256};

    // 1. Bake a 2-clip skinned quad into a compact KVAT1 .vat asset (Rgba16Float).
    let vertices = vec![
        VatMeshVertex {
            position: [-0.45, 0.0, 0.0],
            normal: [0.0, 0.0, 1.0],
            uv: [0.0, 0.0],
            joints: [0, 0, 0, 0],
            weights: [1.0, 0.0, 0.0, 0.0],
        },
        VatMeshVertex {
            position: [0.45, 0.0, 0.0],
            normal: [0.0, 0.0, 1.0],
            uv: [1.0, 0.0],
            joints: [0, 0, 0, 0],
            weights: [1.0, 0.0, 0.0, 0.0],
        },
        VatMeshVertex {
            position: [0.45, 1.4, 0.0],
            normal: [0.0, 0.0, 1.0],
            uv: [1.0, 1.0],
            joints: [0, 1, 0, 0],
            weights: [0.2, 0.8, 0.0, 0.0],
        },
        VatMeshVertex {
            position: [-0.45, 1.4, 0.0],
            normal: [0.0, 0.0, 1.0],
            uv: [0.0, 1.0],
            joints: [0, 1, 0, 0],
            weights: [0.2, 0.8, 0.0, 0.0],
        },
    ];
    let indices = vec![0u32, 1, 2, 0, 2, 3];
    let make_clip = |name: &str, frames: u32, amp: f32| {
        let mut poses = Vec::with_capacity(frames as usize);
        for f in 0..frames {
            let phase = (f as f32 / frames as f32) * std::f32::consts::TAU;
            let upper = Mat4::from_translation(Vec3::new(
                phase.sin() * amp,
                (phase * 2.0).cos() * 0.2 * amp,
                0.0,
            )) * Mat4::from_rotation_z(phase.sin() * 0.45 * amp);
            poses.push(vec![Mat4::IDENTITY, upper]);
        }
        (
            VatClipSpec {
                name: name.to_owned(),
                frame_count: frames,
                fps: 30.0,
                looping: true,
            },
            poses,
        )
    };
    let clips = vec![make_clip("idle", 8, 0.35), make_clip("march", 12, 0.85)];
    let atlas = VatBaker::bake_from_poses(&vertices, &clips, VatPrecision::Rgba16Float, 2048)
        .expect("bake VAT atlas");
    let gpu_verts: Vec<VatGpuVertex> = vertices.iter().map(VatGpuVertex::from).collect();
    let kvat_bytes = encode_vat_atlas_v1(&gpu_verts, &indices, &atlas).expect("encode KVAT1");
    let atlas_id = format!("{:x}", Sha256::digest(&kvat_bytes));

    // 2. Build an EngineWorld scene containing a ground plane + one engine.vat_crowd@1 entity with 576 (24x24) instances.
    const CROWD_SIDE: usize = 24;
    const CROWD_COUNT: usize = CROWD_SIDE * CROWD_SIDE;
    let mut crowd_entries = Vec::with_capacity(CROWD_COUNT);
    for i in 0..CROWD_COUNT {
        let gx = (i % CROWD_SIDE) as f32 - (CROWD_SIDE as f32 - 1.0) * 0.5;
        let gz = (i / CROWD_SIDE) as f32 - (CROWD_SIDE as f32 - 1.0) * 0.5;
        crowd_entries.push(VatCrowdEntry {
            translation: [gx * 1.4, 0.0, gz * 1.4],
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: [1.0, 1.0, 1.0],
            clip_index: (i % 2) as u16,
            phase: ((i as f32) * 0.03125).fract(),
            speed: 1.0,
            tint: [
                0.35 + 0.6 * ((i % 7) as f32 / 6.0),
                0.3 + 0.6 * (((i / 7) % 5) as f32 / 4.0),
                0.25 + 0.65 * (((i / 35) % 4) as f32 / 3.0),
                1.0,
            ],
            visible: true,
        });
    }
    let crowd_component = VatCrowd {
        atlas_asset: atlas_id.clone(),
        instances: crowd_entries,
        cast_shadows: true,
    };
    let scene = Scene::from_json(
        &json!({
            "schema_version": 1,
            "id": "00000000-0000-4000-8000-000000000900",
            "label": "vat-scene-e2e",
            "entities": {
                "00000000-0000-4000-8000-000000000901": {
                    "label": "ground",
                    "parent": null,
                    "components": {
                        "engine.transform3d@1": {
                            "translation": [0.0, -0.25, 0.0],
                            "rotation": [0.0, 0.0, 0.0, 1.0],
                            "scale": [42.0, 0.5, 42.0]
                        },
                        "engine.shape@1": {
                            "kind": "box",
                            "color": [0.22, 0.24, 0.26]
                        }
                    }
                },
                "00000000-0000-4000-8000-000000000902": {
                    "label": "vat-crowd",
                    "parent": null,
                    "components": {
                        "engine.transform3d@1": {
                            "translation": [0.0, 0.0, 0.0],
                            "rotation": [0.0, 0.0, 0.0, 1.0],
                            "scale": [1.0, 1.0, 1.0]
                        },
                        VAT_CROWD: crowd_component
                    }
                }
            }
        })
        .to_string(),
    )
    .expect("valid VAT crowd scene");
    let engine = EngineBuilder::new()
        .build(scene, 77)
        .expect("build engine with VAT crowd");
    let entities = engine.presentation();

    // 3. Create headless SceneRenderer, verify missing_vat_assets before & after load_vat_atlas.
    let mut renderer =
        pollster::block_on(SceneRenderer::create_native_offscreen([192, 192])).unwrap();
    renderer.set_grid(false);
    renderer.set_gizmos(false);
    renderer
        .set_camera(
            &json!({
                "projection": "perspective",
                "target": [0.0, 0.5, 0.0],
                "yaw": 0.0,
                "pitch": 0.45,
                "distance": 32.0,
                "ortho_height": 20.0,
                "fov_y": 0.85,
                "near": 0.2,
                "far": 200.0
            })
            .to_string(),
        )
        .unwrap();

    let missing_before: Vec<String> =
        serde_json::from_str(&renderer.missing_vat_assets(&entities)).unwrap();
    assert_eq!(missing_before, vec![atlas_id.clone()]);
    assert!(renderer.has_missing_resources(&entities));

    renderer
        .load_vat_atlas(&atlas_id, &kvat_bytes)
        .expect("load KVAT1 atlas");
    let missing_after: Vec<String> =
        serde_json::from_str(&renderer.missing_vat_assets(&entities)).unwrap();
    assert!(missing_after.is_empty());
    assert!(!renderer.has_missing_resources(&entities));
    assert!(renderer.has_render_asset("vat_atlas", &atlas_id).unwrap());

    // Render baseline without VAT crowd (ground only) for comparison.
    let ground_only: Vec<RenderEntity> = entities
        .iter()
        .filter(|e| e.vat_crowd.is_none())
        .cloned()
        .collect();
    renderer.draw_entities(&ground_only, &[]).unwrap();
    let baseline = renderer.capture_rgba().unwrap();

    // 4. Render frame with 576 animated VAT crowd instances in 1 color draw + 1 directional shadow draw!
    renderer.set_presentation_time(0.0).unwrap();
    renderer.draw_entities(&entities, &[]).unwrap();
    let frame0 = renderer.capture_rgba().unwrap();
    let caps0: Value = serde_json::from_str(&renderer.capabilities_json()).unwrap();
    assert_eq!(caps0["vat_crowds"]["supported"], true);
    assert_eq!(caps0["vat_crowds"]["format"], "KVAT1");
    assert_eq!(caps0["vat_crowds"]["loaded_atlases"], 1);
    assert_eq!(caps0["vat_crowds"]["last_draws"], 1);
    assert_eq!(caps0["vat_crowds"]["last_instances"], CROWD_COUNT as u64);
    assert!(
        caps0["vat_crowds"]["last_shadow_draws"].as_u64().unwrap() >= 1,
        "expected directional shadow pass execution for VAT crowd, caps={}",
        caps0["vat_crowds"]
    );
    assert_eq!(
        caps0["vat_crowds"]["last_shadow_instances"],
        CROWD_COUNT as u64
    );
    assert!(
        caps0["shadows"]["shadow_passes_rendered"].as_u64().unwrap() >= 1,
        "expected directional shadow pass rendered"
    );
    assert!(
        renderer.fault.lock().unwrap().is_none(),
        "VAT crowd draw must emit zero wgpu validation errors"
    );

    let crowd_diff_pixels = baseline
        .rgba
        .as_chunks::<4>()
        .0
        .iter()
        .zip(frame0.rgba.as_chunks::<4>().0.iter())
        .filter(|(a, b)| a != b)
        .count();
    assert!(
        crowd_diff_pixels > 1_000,
        "expected substantial rendered pixels from 576 VAT crowd instances, got {crowd_diff_pixels}"
    );

    // 5. Advance presentation_time so VAT clips animate smoothly; pooled GPU buffer is reused and pixels update.
    renderer.set_presentation_time(0.22).unwrap();
    renderer.draw_entities(&entities, &[]).unwrap();
    let frame1 = renderer.capture_rgba().unwrap();
    let animated_diff_pixels = frame0
        .rgba
        .as_chunks::<4>()
        .0
        .iter()
        .zip(frame1.rgba.as_chunks::<4>().0.iter())
        .filter(|(a, b)| a != b)
        .count();
    assert!(
        animated_diff_pixels > 150,
        "expected visible VAT crowd animation across time, only {animated_diff_pixels} pixels changed"
    );
    assert_eq!(
        renderer.vat_instance_pool.len(),
        1,
        "pooled GPU instance buffer must be reused across frames"
    );
    assert!(
        renderer.fault.lock().unwrap().is_none(),
        "animated VAT crowd frame must emit zero wgpu validation errors"
    );

    // 6. Out-of-bounds clip_index must be rejected cleanly on draw without panicking.
    let mut bad_entities = entities.clone();
    bad_entities
        .iter_mut()
        .find_map(|e| e.vat_crowd.as_deref_mut())
        .unwrap()
        .instances[0]
        .clip_index = 99;
    assert!(renderer.draw_entities(&bad_entities, &[]).is_err());
}

#[cfg(not(target_arch = "wasm32"))]
fn max_channel_diff(a: &[u8], b: &[u8]) -> (u8, usize) {
    assert_eq!(a.len(), b.len());
    let mut max_diff = 0u8;
    let mut diff_pixels = 0usize;
    for (pa, pb) in a.as_chunks::<4>().0.iter().zip(b.as_chunks::<4>().0.iter()) {
        let px_max = pa
            .iter()
            .zip(pb.iter())
            .map(|(&ca, &cb)| ca.abs_diff(cb))
            .max()
            .unwrap_or(0);
        if px_max > 0 {
            diff_pixels += 1;
        }
        max_diff = max_diff.max(px_max);
    }
    (max_diff, diff_pixels)
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn soft_depth_hardware_blit_matches_geometry_prepass_across_ssao_dof_contact_post_and_particles_1x_and_4x()
 {
    use engine_features::{
        ParticleBlend, ParticleDimension, ParticleRenderInstance, TrailDimension, TrailRenderPoint,
        TrailRenderStrip,
    };
    use serde_json::{Value, json};
    use sha2::{Digest, Sha256};

    let Ok(mut renderer) = pollster::block_on(SceneRenderer::create_native_offscreen([96, 96]))
    else {
        return;
    };
    renderer.set_grid(false);
    renderer.set_gizmos(false);
    renderer
        .set_camera(
            &json!({
                "projection": "perspective",
                "target": [0.0, 0.5, 0.0],
                "yaw": 0.55,
                "pitch": 0.35,
                "distance": 7.0,
                "ortho_height": 6.0,
                "fov_y": 0.85,
                "near": 0.1,
                "far": 60.0
            })
            .to_string(),
        )
        .unwrap();

    // Register a custom post effect that reads `screen_depth(uv)` (`background1` depth).
    let post_source = serde_json::to_vec(&json!({
        "format": "engine-material-program",
        "version": 1,
        "domain": "post",
        "source": "fn post_effect(input: PostInput) -> vec4<f32> { let d = screen_depth(input.uv); return vec4<f32>(mix(screen_color(input.uv).rgb, vec3<f32>(d, 1.0 - d, 0.5), 0.5), 1.0); }"
    }))
    .unwrap();
    let post_program_id = format!("{:x}", Sha256::digest(&post_source));
    let admission = renderer
        .import_material_program(&post_program_id, &post_source)
        .unwrap();
    pollster::block_on(admission).unwrap();

    let scene: engine_model::Scene = serde_json::from_value(json!({
        "schema_version": 1,
        "id": "e7100000-0000-4000-8000-000000000000",
        "label": "Soft-depth hardware blit parity scene",
        "entities": {
            "e7100000-0000-4000-8000-000000000001": {
                "label": "Ground",
                "parent": null,
                "components": {
                    "engine.transform3d@1": { "translation": [0.0, -0.5, 0.0], "rotation": [0,0,0,1], "scale": [12.0, 1.0, 12.0] },
                    "engine.presentation@1": { "role": "decoration", "active": true },
                    "engine.shape@1": { "kind": "box", "color": [0.55, 0.58, 0.62] }
                }
            },
            "e7100000-0000-4000-8000-000000000002": {
                "label": "CubeA",
                "parent": null,
                "components": {
                    "engine.transform3d@1": { "translation": [-1.1, 0.6, 0.2], "rotation": [0,0,0,1], "scale": [1.2, 1.2, 1.2] },
                    "engine.presentation@1": { "role": "decoration", "active": true },
                    "engine.shape@1": { "kind": "box", "color": [0.85, 0.35, 0.28] }
                }
            },
            "e7100000-0000-4000-8000-000000000003": {
                "label": "SphereB",
                "parent": null,
                "components": {
                    "engine.transform3d@1": { "translation": [1.1, 0.7, -0.3], "rotation": [0,0,0,1], "scale": [1.1, 1.1, 1.1] },
                    "engine.presentation@1": { "role": "decoration", "active": true },
                    "engine.shape@1": { "kind": "sphere", "color": [0.28, 0.62, 0.88] }
                }
            },
            "e7100000-0000-4000-8000-000000000004": {
                "label": "WallC",
                "parent": null,
                "components": {
                    "engine.transform3d@1": { "translation": [0.0, 1.0, -2.0], "rotation": [0,0,0,1], "scale": [4.0, 2.0, 0.5] },
                    "engine.presentation@1": { "role": "decoration", "active": true },
                    "engine.shape@1": { "kind": "box", "color": [0.42, 0.72, 0.45] }
                }
            }
        }
    }))
    .unwrap();
    let engine = engine_core::EngineBuilder::new().build(scene, 7).unwrap();
    let mut entities = engine.presentation();

    // 1. Plain opaque draw with no soft-depth consumers must run neither blit nor geometry prepass.
    let plain_cfg = json!({ "hdr": "off", "msaa": 1, "post": { "fxaa": false }, "views": [] });
    entities[0].render_pipeline = Some(Box::new(
        engine_model::RenderPipeline::parse_value(plain_cfg).unwrap(),
    ));
    pollster::block_on(renderer.prepare_scene_render_pipeline(&entities).unwrap()).unwrap();
    renderer.draw_entities(&entities, &[]).unwrap();
    assert_eq!(renderer.soft_depth_blit_passes(), 0);
    assert_eq!(renderer.soft_depth_geometry_passes(), 0);

    let soft_particles = [ParticleRenderInstance {
        billboard: None,
        velocity: None,
        mesh: None,
        soft_distance: 1.5,
        emitter: "e7100000-0000-4000-8000-000000000002".into(),
        serial: 1,
        position: [0.0, 0.6, 0.6],
        size: 2.2,
        rotation: 0.0,
        color: [0.95, 0.65, 0.25, 0.7],
        uv_rect: [0.0, 0.0, 1.0, 1.0],
        texture: None,
        dimension: ParticleDimension::Billboard,
        blend: ParticleBlend::Alpha,
        layer: 0,
    }];
    let soft_trails = [TrailRenderStrip {
        particle_serial: None,
        soft_distance: 1.2,
        emitter: "e7100000-0000-4000-8000-000000000003".into(),
        strip_serial: 0,
        dimension: TrailDimension::Billboard,
        texture: None,
        blend: ParticleBlend::Alpha,
        layer: 0,
        points: vec![
            TrailRenderPoint {
                serial: 0,
                position: [-1.4, 0.4, 0.8],
                width: 0.5,
                color: [0.3, 0.85, 0.95, 0.65],
                u: 0.0,
            },
            TrailRenderPoint {
                serial: 1,
                position: [1.4, 0.8, 0.4],
                width: 0.5,
                color: [0.3, 0.85, 0.95, 0.65],
                u: 1.0,
            },
        ],
    }];

    // Test both 1x and 4x MSAA across SSAO+contact shadows+Z-prepass, DoF, custom post depth, and soft particles+trails.
    for msaa in [1u32, 4u32] {
        let configs: [(&str, Value, bool, bool); 4] = [
            (
                "ssao_contact_zprepass",
                json!({
                    "hdr": "auto",
                    "msaa": msaa,
                    "post": {
                        "fxaa": false,
                        "ssao": { "enabled": true, "intensity": 1.2, "radius": 0.8 },
                        "contact_shadows": { "enabled": true, "intensity": 0.9, "length": 0.6 }
                    },
                    "views": []
                }),
                true,
                false,
            ),
            (
                "dof",
                json!({
                    "hdr": "auto",
                    "msaa": msaa,
                    "post": {
                        "fxaa": false,
                        "dof": { "enabled": true, "focus_distance": 6.5, "focus_range": 2.5, "max_blur": 3.5 }
                    },
                    "views": []
                }),
                false,
                false,
            ),
            (
                "custom_post_depth",
                json!({
                    "hdr": "auto",
                    "msaa": msaa,
                    "post": {
                        "fxaa": false,
                        "effects": [{ "program": post_program_id }]
                    },
                    "views": []
                }),
                false,
                false,
            ),
            (
                "soft_particles_and_trails",
                json!({
                    "hdr": "auto",
                    "msaa": msaa,
                    "post": { "fxaa": false },
                    "views": []
                }),
                false,
                true,
            ),
        ];

        for (label, cfg, use_z_prepass, with_soft_vfx) in configs {
            entities[0].render_pipeline = Some(Box::new(
                engine_model::RenderPipeline::parse_value(cfg).unwrap(),
            ));
            pollster::block_on(renderer.prepare_scene_render_pipeline(&entities).unwrap()).unwrap();
            renderer.set_depth_prepass_enabled(use_z_prepass);

            let blit_before = renderer.soft_depth_blit_passes();
            let geom_before = renderer.soft_depth_geometry_passes();
            renderer.force_soft_depth_geometry_pass = false;
            if with_soft_vfx {
                renderer
                    .draw_entities_with_trails(&entities, &soft_particles, &soft_trails)
                    .unwrap();
            } else {
                renderer.draw_entities(&entities, &[]).unwrap();
            }
            let blit_frame = renderer.capture_rgba().unwrap();
            assert_eq!(
                renderer.soft_depth_blit_passes(),
                blit_before + 1,
                "msaa={msaa} {label}: hardware depth-to-soft-depth blit must run"
            );
            assert_eq!(
                renderer.soft_depth_geometry_passes(),
                geom_before,
                "msaa={msaa} {label}: legacy SoftDepth geometry pass must NOT run on native"
            );

            // Render legacy SoftDepth geometry prepass reference on the same scene.
            let blit_mid = renderer.soft_depth_blit_passes();
            let geom_mid = renderer.soft_depth_geometry_passes();
            renderer.force_soft_depth_geometry_pass = true;
            if with_soft_vfx {
                renderer
                    .draw_entities_with_trails(&entities, &soft_particles, &soft_trails)
                    .unwrap();
            } else {
                renderer.draw_entities(&entities, &[]).unwrap();
            }
            let legacy_frame = renderer.capture_rgba().unwrap();
            renderer.force_soft_depth_geometry_pass = false;
            assert_eq!(renderer.soft_depth_blit_passes(), blit_mid);
            assert_eq!(renderer.soft_depth_geometry_passes(), geom_mid + 1);

            let (max_diff, diff_pixels) = max_channel_diff(&blit_frame.rgba, &legacy_frame.rgba);
            if msaa == 1 {
                assert!(
                    max_diff <= 1,
                    "msaa=1 {label}: depth blit must match legacy SoftDepth within <= 1 LSB (max_diff={max_diff}, diff_pixels={diff_pixels})"
                );
            } else {
                // Under 4x MSAA, silhouettes resolve min-of-4 sub-samples vs 1x center rasterization;
                // interior pixels remain tight and total differing pixels stay confined to silhouettes.
                let total_pixels = (96 * 96) as usize;
                assert!(
                    diff_pixels * 100 <= total_pixels * 15,
                    "msaa=4 {label}: unexpected divergence vs legacy SoftDepth (max_diff={max_diff}, diff_pixels={diff_pixels}/{total_pixels})"
                );
            }
            assert!(
                renderer.fault.lock().unwrap().is_none(),
                "msaa={msaa} {label}: zero GPU validation errors"
            );
        }
    }

    // 4x MSAA + depth-tested debug lines must resolve 1x hardware depth via the 1-triangle blit pass.
    let mut debug_entities = entities.clone();
    debug_entities[0].debug_draw = Some(Box::new(engine_model::DebugDraw {
        lines: vec![engine_model::DebugLine {
            start: [-2.0, 0.5, 2.0],
            end: [2.0, 0.5, -3.0],
            color: [1.0, 1.0, 0.0],
        }],
        depth_test: true,
        ..Default::default()
    }));
    let msaa_debug_cfg =
        json!({ "hdr": "auto", "msaa": 4, "post": { "fxaa": false }, "views": [] });
    debug_entities[0].render_pipeline = Some(Box::new(
        engine_model::RenderPipeline::parse_value(msaa_debug_cfg).unwrap(),
    ));
    pollster::block_on(
        renderer
            .prepare_scene_render_pipeline(&debug_entities)
            .unwrap(),
    )
    .unwrap();
    let blit_before = renderer.soft_depth_blit_passes();
    let geom_before = renderer.soft_depth_geometry_passes();
    renderer.draw_entities(&debug_entities, &[]).unwrap();
    assert_eq!(renderer.soft_depth_blit_passes(), blit_before + 1);
    assert_eq!(renderer.soft_depth_geometry_passes(), geom_before);

    let caps: Value = serde_json::from_str(&renderer.capabilities_json()).unwrap();
    assert_eq!(caps["render_pipeline"]["soft_depth_blit_supported"], true);
    assert_eq!(
        caps["render_pipeline"]["soft_depth_blit_passes"],
        renderer.soft_depth_blit_passes()
    );
    assert_eq!(
        caps["render_pipeline"]["soft_depth_geometry_passes"],
        renderer.soft_depth_geometry_passes()
    );
    assert!(renderer.fault.lock().unwrap().is_none());
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn depth_only_shadow_pipeline_matches_full_shadow_across_cascades_local_cutout_double_sided_and_skinned()
 {
    use engine_assets::moldpack::{
        PackAsset, PackBone, PackMaterial, PackMesh, PackSkin, PackSubMesh,
    };
    use engine_core::RenderSkin;
    use serde_json::{Value, json};
    use sha2::{Digest, Sha256};

    let Ok(mut renderer) = pollster::block_on(SceneRenderer::create_native_offscreen([96, 96]))
    else {
        return;
    };
    renderer.set_grid(false);
    renderer.set_gizmos(false);
    renderer
        .set_camera(
            &json!({
                "projection": "perspective",
                "target": [0.0, 0.4, 0.0],
                "yaw": 0.45,
                "pitch": 0.5,
                "distance": 10.5,
                "ortho_height": 8.0,
                "fov_y": 0.85,
                "near": 0.1,
                "far": 80.0
            })
            .to_string(),
        )
        .unwrap();

    // 1. Alpha-masked 4x4 checkerboard texture for cutout shadow caster.
    let mut png_bytes = Vec::new();
    {
        let mut img = image::RgbaImage::new(4, 4);
        for (x, y, px) in img.enumerate_pixels_mut() {
            let opaque = (x + y) % 2 == 0;
            *px = image::Rgba([230, 200, 120, if opaque { 255 } else { 0 }]);
        }
        img.write_to(
            &mut std::io::Cursor::new(&mut png_bytes),
            image::ImageFormat::Png,
        )
        .unwrap();
    }
    let cutout_tex_id = format!("{:064x}", 0xD501_u64);
    renderer.import_texture(&cutout_tex_id, &png_bytes).unwrap();

    // 2. Custom surface material program for a program shadow caster.
    let prog_source = serde_json::to_vec(&json!({
        "format": "engine-material-program",
        "version": 1,
        "domain": "surface",
        "source": "fn material_effect(input: MaterialInput) -> MaterialOutput { var out = material_default(input); out.base_color = vec4<f32>(0.9, 0.45, 0.25, 1.0); return out; }"
    }))
    .unwrap();
    let prog_id = format!("{:x}", Sha256::digest(&prog_source));
    let admission = renderer
        .import_material_program(&prog_id, &prog_source)
        .unwrap();
    pollster::block_on(admission).unwrap();

    // 3. Skinned shadow caster asset (exercises GpuPreSkinner + depth-only shadow pipeline!).
    let skin_mesh_id = format!("{:064x}", 0xD502_u64);
    let joint_count = 3usize;
    let segments = 6usize;
    let height = 2.0f32;
    let radius = 0.32f32;
    let mut positions = Vec::new();
    let mut normals = Vec::new();
    let mut uvs = Vec::new();
    let mut tangents = Vec::new();
    let mut joints = Vec::new();
    let mut weights = Vec::new();
    for r in 0..joint_count {
        let t = r as f32 / (joint_count - 1) as f32;
        let y = t * height;
        let j = r as u16;
        for s in 0..segments {
            let a = s as f32 * (std::f32::consts::TAU / segments as f32);
            positions.push([a.cos() * radius, y, a.sin() * radius]);
            normals.push([a.cos(), 0.0, a.sin()]);
            uvs.push([s as f32 / segments as f32, t]);
            tangents.push([-a.sin(), 0.0, a.cos(), 1.0]);
            joints.push([j, 0, 0, 0]);
            weights.push([1.0, 0.0, 0.0, 0.0]);
        }
    }
    let mut indices = Vec::new();
    for r in 0..(joint_count - 1) {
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
    let step_y = height / (joint_count - 1) as f32;
    let bones = (0..joint_count)
        .map(|i| PackBone {
            index: i as u32,
            name: format!("b{i}"),
            parent: i.checked_sub(1).map(|p| p as u32),
            rest_translation: [0.0, if i == 0 { 0.0 } else { step_y }, 0.0],
            rest_rotation: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
            inverse_bind_matrix: Mat4::from_translation(Vec3::new(0.0, -(i as f32 * step_y), 0.0))
                .to_cols_array(),
        })
        .collect();
    let icount = indices.len() as u32;
    let skinned_asset = PackAsset {
        name: "depth_only_shadow_skinned".into(),
        materials: vec![PackMaterial {
            name: Some("skin_mat".into()),
            base_color: [0.35, 0.78, 0.52, 1.0],
            metallic: 0.05,
            roughness: 0.55,
            ..PackMaterial::default()
        }],
        textures: Vec::new(),
        lods: vec![PackMesh {
            name: "col".into(),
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
    };
    renderer
        .import_moldpack_asset(&skin_mesh_id, &skinned_asset, 0, &[])
        .unwrap();

    let scene: engine_model::Scene = serde_json::from_value(json!({
        "schema_version": 1,
        "id": "e7200000-0000-4000-8000-000000000000",
        "label": "Depth-only shadow parity fixture",
        "entities": {
            "e7200000-0000-4000-8000-000000000001": {
                "label": "Ground",
                "parent": null,
                "components": {
                    "engine.transform3d@1": { "translation": [0.0, -0.5, 0.0], "rotation": [0,0,0,1], "scale": [18.0, 1.0, 18.0] },
                    "engine.presentation@1": { "role": "decoration", "active": true },
                    "engine.shape@1": { "kind": "box", "color": [0.62, 0.64, 0.68] },
                    "engine.render_pipeline@1": {
                        "hdr": "off",
                        "environment": {
                            "shadows": true,
                            "shadow": {
                                "bounds": { "center": [0.0, 0.0, 0.0], "radius": 14.0 },
                                "map_size": 512,
                                "snap": true,
                                "cascades": 2,
                                "cascade_split": 0.35,
                                "cascade_blend": 0.1
                            }
                        },
                        "views": []
                    }
                }
            },
            "e7200000-0000-4000-8000-000000000002": {
                "label": "OpaqueBox",
                "parent": null,
                "components": {
                    "engine.transform3d@1": { "translation": [-2.0, 0.8, 0.0], "rotation": [0,0,0,1], "scale": [1.0, 1.6, 1.0] },
                    "engine.presentation@1": { "role": "decoration", "active": true },
                    "engine.shape@1": { "kind": "box", "color": [0.82, 0.32, 0.24] }
                }
            },
            "e7200000-0000-4000-8000-000000000003": {
                "label": "CutoutCaster",
                "parent": null,
                "components": {
                    "engine.transform3d@1": { "translation": [0.0, 0.8, 0.5], "rotation": [0,0,0,1], "scale": [1.2, 1.6, 0.2] },
                    "engine.presentation@1": { "role": "decoration", "active": true },
                    "engine.shape@1": { "kind": "box", "color": [1.0, 1.0, 1.0] },
                    "engine.material@1": {
                        "color": [1.0, 1.0, 1.0],
                        "roughness": 0.6,
                        "metallic": 0.0,
                        "alpha_mode": "mask",
                        "alpha_cutoff": 0.5,
                        "color_texture": cutout_tex_id
                    }
                }
            },
            "e7200000-0000-4000-8000-000000000004": {
                "label": "DoubleSidedCaster",
                "parent": null,
                "components": {
                    "engine.transform3d@1": { "translation": [2.0, 0.8, -0.5], "rotation": [0,0,0,1], "scale": [1.0, 1.5, 0.3] },
                    "engine.presentation@1": { "role": "decoration", "active": true },
                    "engine.shape@1": { "kind": "box", "color": [0.35, 0.55, 0.9] },
                    "engine.material@1": {
                        "color": [0.35, 0.55, 0.9],
                        "roughness": 0.5,
                        "metallic": 0.1,
                        "double_sided": true
                    }
                }
            },
            "e7200000-0000-4000-8000-000000000005": {
                "label": "ProgramCaster",
                "parent": null,
                "components": {
                    "engine.transform3d@1": { "translation": [-0.8, 0.7, -2.0], "rotation": [0,0,0,1], "scale": [0.9, 1.4, 0.9] },
                    "engine.presentation@1": { "role": "decoration", "active": true },
                    "engine.shape@1": { "kind": "cylinder", "color": [0.9, 0.7, 0.3] },
                    "engine.surface@1": { "program": prog_id }
                }
            },
            "e7200000-0000-4000-8000-000000000006": {
                "label": "SpotLight",
                "parent": null,
                "components": {
                    "engine.transform3d@1": { "translation": [3.5, 5.0, 3.0], "rotation": [-0.38268343, 0.0, 0.0, 0.9238795], "scale": [1,1,1] },
                    "engine.presentation@1": { "role": "object", "active": true },
                    "engine.light@1": { "kind": "spot", "color": [1.0, 0.92, 0.82], "intensity": 45.0, "range": 18.0, "inner_cone": 0.35, "outer_cone": 0.85, "cast_shadows": true }
                }
            },
            "e7200000-0000-4000-8000-000000000007": {
                "label": "PointLight",
                "parent": null,
                "components": {
                    "engine.transform3d@1": { "translation": [-3.0, 4.0, 2.0], "rotation": [0,0,0,1], "scale": [1,1,1] },
                    "engine.presentation@1": { "role": "object", "active": true },
                    "engine.light@1": { "kind": "point", "color": [0.85, 0.92, 1.0], "intensity": 28.0, "range": 14.0, "cast_shadows": true }
                }
            }
        }
    }))
    .unwrap();
    let engine = engine_core::EngineBuilder::new().build(scene, 19).unwrap();
    let mut entities = engine.presentation();

    // Add skinned entity using GpuPreSkinner.
    let mut skinned_entity = entities[1].clone();
    skinned_entity.id = "e7200000-0000-4000-8000-000000000008".into();
    skinned_entity.label = "SkinnedCaster".into();
    skinned_entity.kind = "mesh".into();
    skinned_entity.mesh_id = Some(skin_mesh_id);
    skinned_entity.mesh_node = Some(0);
    skinned_entity.translation = [1.0, 0.0, 1.5];
    skinned_entity.scale = [1.0, 1.0, 1.0];
    skinned_entity.world_matrix =
        Some(Mat4::from_translation(Vec3::new(1.0, 0.0, 1.5)).to_cols_array_2d());
    skinned_entity.skin = Some(Box::new(RenderSkin {
        skin_index: 0,
        joint_world_matrices: vec![
            Mat4::from_translation(Vec3::new(1.0, 0.0, 1.5)).to_cols_array_2d(),
            Mat4::from_translation(Vec3::new(1.15, step_y, 1.5)).to_cols_array_2d(),
            Mat4::from_translation(Vec3::new(1.35, step_y * 2.0, 1.5)).to_cols_array_2d(),
        ],
    }));
    entities.push(skinned_entity);

    pollster::block_on(renderer.prepare_scene_render_pipeline(&entities).unwrap()).unwrap();

    // Compare full-fragment shadow pipeline vs depth-only shadow pipeline (both direct and RenderBundle).
    renderer.set_shadow_cache_enabled(false);
    renderer.set_render_bundles_enabled(false);
    renderer.force_full_shadow_pipeline = true;
    renderer.draw_entities(&entities, &[]).unwrap();
    let full_frame = renderer.capture_rgba().unwrap();
    assert_eq!(renderer.depth_only_shadow_draws(), 0);

    renderer.force_full_shadow_pipeline = false;
    renderer.draw_entities(&entities, &[]).unwrap();
    let depth_only_direct = renderer.capture_rgba().unwrap();
    let draws_after_direct = renderer.depth_only_shadow_draws();
    assert!(
        draws_after_direct > 0,
        "depth-only shadow pipeline must record opaque + skinned shadow draws"
    );
    let (direct_diff, _) = max_channel_diff(&full_frame.rgba, &depth_only_direct.rgba);
    assert!(
        direct_diff <= 1,
        "depth-only shadow direct pass must match full shadow within <= 1 LSB (max_diff={direct_diff})"
    );

    // Repeat with cached RenderBundles enabled.
    renderer.set_render_bundles_enabled(true);
    renderer.draw_entities(&entities, &[]).unwrap();
    let depth_only_bundle = renderer.capture_rgba().unwrap();
    let (bundle_diff, _) = max_channel_diff(&full_frame.rgba, &depth_only_bundle.rgba);
    assert!(
        bundle_diff <= 1,
        "depth-only shadow RenderBundle must match full shadow within <= 1 LSB (max_diff={bundle_diff})"
    );

    // Static shadow-map caching: second identical frame must skip shadow passes and not double-count.
    renderer.set_shadow_cache_enabled(true);
    renderer.draw_entities(&entities, &[]).unwrap();
    let draws_cached_baseline = renderer.depth_only_shadow_draws();
    let skipped_before = renderer.shadow_passes_skipped_cached();
    renderer.draw_entities(&entities, &[]).unwrap();
    let cached_frame = renderer.capture_rgba().unwrap();
    assert!(
        renderer.shadow_passes_skipped_cached() > skipped_before,
        "identical static frame must hit shadow cache"
    );
    assert_eq!(
        renderer.depth_only_shadow_draws(),
        draws_cached_baseline,
        "cached shadow skip must not increment depth_only_shadow_draws"
    );
    let (cached_diff, _) = max_channel_diff(&full_frame.rgba, &cached_frame.rgba);
    assert!(cached_diff <= 1);

    let caps: Value = serde_json::from_str(&renderer.capabilities_json()).unwrap();
    assert_eq!(caps["shadows"]["depth_only_shadow_pipeline"], true);
    assert_eq!(
        caps["shadows"]["depth_only_shadow_draws"],
        renderer.depth_only_shadow_draws()
    );
    assert!(renderer.fault.lock().unwrap().is_none());
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn depth_only_shadow_pipeline_coalesces_cross_material_mega_buffer_mdi_draws() {
    let Ok(mut renderer) = pollster::block_on(SceneRenderer::create_native_offscreen([96, 96]))
    else {
        return;
    };
    renderer.set_grid(false);
    renderer.set_gizmos(false);
    renderer.set_shadow_cache_enabled(false);
    renderer
        .set_camera(
            &serde_json::json!({
                "projection": "perspective",
                "target": [0.0, 0.5, 0.0],
                "yaw": 0.4,
                "pitch": 0.45,
                "distance": 16.0,
                "ortho_height": 12.0,
                "fov_y": 0.85,
                "near": 0.1,
                "far": 120.0
            })
            .to_string(),
        )
        .unwrap();

    let mesh_ids = [
        format!("{:064x}", 0xD601_u64),
        format!("{:064x}", 0xD602_u64),
        format!("{:064x}", 0xD603_u64),
    ];
    let pack_assets = [
        make_test_lod_pack_asset("xmat_pillar", 0.45, 2.2, false),
        make_test_lod_pack_asset("xmat_cube", 0.72, 1.0, false),
        make_test_lod_pack_asset("xmat_pyramid", 0.85, 1.4, true),
    ];
    let tables: Vec<(String, Vec<u8>)> = (0..3)
        .map(|chunk| build_chunk_table_bytes(chunk, 512))
        .collect();
    for (id, asset) in mesh_ids.iter().zip(&pack_assets) {
        renderer.import_moldpack_asset(id, asset, 0, &[]).unwrap();
    }
    for (hash, bytes) in &tables {
        renderer.import_instance_table(hash, bytes).unwrap();
    }

    // 3 distinct static meshes with 3 DIFFERENT opaque materials (distinct material_slots!).
    let distinct_materials = [
        ([0.85, 0.25, 0.22], 0.35, 0.05, [0.12, 0.0, 0.0]),
        ([0.22, 0.78, 0.35], 0.65, 0.25, [0.0, 0.12, 0.0]),
        ([0.25, 0.45, 0.88], 0.90, 0.60, [0.0, 0.0, 0.12]),
    ];
    let mut scene_entities = serde_json::Map::new();
    for (idx, ((mesh_id, (table_hash, _)), (color, roughness, metallic, emissive))) in mesh_ids
        .iter()
        .zip(&tables)
        .zip(distinct_materials)
        .enumerate()
    {
        let mut comps = serde_json::json!({
            "engine.transform3d@1": {
                "translation": [0.0, 0.0, 0.0],
                "rotation": [0.0, 0.0, 0.0, 1.0],
                "scale": [1.0, 1.0, 1.0]
            },
            "engine.presentation@1": { "role": "decoration", "active": true },
            "engine.material@1": {
                "color": color,
                "roughness": roughness,
                "metallic": metallic,
                "emissive": emissive
            },
            "engine.instance_set@1": {
                "table": table_hash,
                "mesh": mesh_id,
                "mesh_node": 0,
                "visible": [0, 512],
                "shadows": "cast"
            }
        });
        if idx == 0 {
            comps["engine.render_pipeline@1"] = serde_json::json!({
                "hdr": "off",
                "environment": {
                    "shadows": true,
                    "shadow": {
                        "bounds": { "center": [0.0, 0.0, 0.0], "radius": 28.0 },
                        "map_size": 512,
                        "snap": true,
                        "cascades": 2,
                        "cascade_split": 0.3,
                        "cascade_blend": 0.1
                    }
                },
                "views": []
            });
        }
        scene_entities.insert(
            format!("e7300000-0000-4000-8000-{:012}", idx + 1),
            serde_json::json!({
                "label": format!("CrossMatShadowChunk {idx}"),
                "parent": null,
                "components": comps
            }),
        );
    }
    let scene: engine_model::Scene = serde_json::from_value(serde_json::json!({
        "schema_version": 1,
        "id": "e7300000-0000-4000-8000-000000000000",
        "label": "Cross-material depth-only shadow MDI coalescing fixture",
        "entities": scene_entities
    }))
    .unwrap();
    let engine = engine_core::EngineBuilder::new().build(scene, 23).unwrap();
    let entities = engine.presentation_ref();
    pollster::block_on(renderer.prepare_scene_render_pipeline(entities).unwrap()).unwrap();

    renderer.set_gpu_culling_enabled(true);
    renderer.set_multi_draw_indirect_enabled(true);
    if let Some(culler) = renderer.gpu_cull.as_mut() {
        culler.join_small_shadows = true;
    }
    renderer.set_render_bundles_enabled(false);

    // 1. Legacy per-material shadow pipeline cannot coalesce across 3 distinct materials.
    renderer.force_full_shadow_pipeline = true;
    let coalesced_before_full = renderer.shadow_mdi_coalesced_draws();
    renderer.draw_entities(entities, &[]).unwrap();
    let full_frame = renderer.capture_rgba().unwrap();
    let full_coalesced = renderer.shadow_mdi_coalesced_draws() - coalesced_before_full;

    // 2. Depth-only opaque shadow pipeline omits @group(2) and coalesces all 3 materials into 1 MDI call per cascade!
    renderer.force_full_shadow_pipeline = false;
    let coalesced_before_depth_only = renderer.shadow_mdi_coalesced_draws();
    let depth_draws_before = renderer.depth_only_shadow_draws();
    renderer.draw_entities(entities, &[]).unwrap();
    let depth_only_frame = renderer.capture_rgba().unwrap();
    let depth_only_coalesced = renderer.shadow_mdi_coalesced_draws() - coalesced_before_depth_only;
    let depth_draws = renderer.depth_only_shadow_draws() - depth_draws_before;

    let (max_diff, _) = max_channel_diff(&full_frame.rgba, &depth_only_frame.rgba);
    assert!(
        max_diff <= 1,
        "cross-material depth-only shadow MDI must preserve pixels within <= 1 LSB (max_diff={max_diff})"
    );
    assert!(
        depth_draws >= 3,
        "expected >= 3 depth-only shadow draws across cascades, got {depth_draws}"
    );
    if renderer.gpu_culling_supported()
        && renderer.multi_draw_indirect_supported()
        && renderer.mega_buffer_stats().allocations == 3
    {
        assert_eq!(
            full_coalesced, 0,
            "distinct materials must not coalesce under legacy per-material shadow pipeline"
        );
        assert!(
            depth_only_coalesced >= 2,
            "3 distinct-material mega-buffer opaque shadow batches must coalesce into 1 MDI call per cascade (got {depth_only_coalesced})"
        );
    }

    // 3. Cached RenderBundle must stay pixel-identical too.
    renderer.set_render_bundles_enabled(true);
    renderer.draw_entities(entities, &[]).unwrap();
    let bundle_frame = renderer.capture_rgba().unwrap();
    let (bundle_diff, _) = max_channel_diff(&full_frame.rgba, &bundle_frame.rgba);
    assert!(bundle_diff <= 1);
    assert!(renderer.fault.lock().unwrap().is_none());
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn retained_scene_200_static_5_dynamic_renders_bit_identical_with_o_k_uploads_and_100pct_local_shadow_hits()
 {
    let Ok(mut retained) = pollster::block_on(SceneRenderer::create_native_offscreen([128, 128]))
    else {
        return;
    };
    let Ok(mut reference) = pollster::block_on(SceneRenderer::create_native_offscreen([128, 128]))
    else {
        return;
    };
    for r in [&mut retained, &mut reference] {
        r.set_grid(false);
        r.set_gizmos(false);
    }
    assert!(retained.retained_scene_enabled());
    reference.set_retained_scene_enabled(false);
    reference.set_shadow_cache_enabled(false);

    let cam_json = serde_json::json!({
        "projection": "perspective",
        "target": [0.0, 0.5, 0.0],
        "yaw": 0.35,
        "pitch": 0.52,
        "distance": 30.0,
        "ortho_height": 20.0,
        "fov_y": 0.85,
        "near": 0.1,
        "far": 140.0
    })
    .to_string();
    retained.set_camera(&cam_json).unwrap();
    reference.set_camera(&cam_json).unwrap();

    let make_entity = |idx: usize,
                       kind: &str,
                       role: &str,
                       pos: [f32; 3],
                       scale: [f32; 3],
                       color: [f32; 3]|
     -> RenderEntity {
        RenderEntity {
            id: format!("e7900000-0000-4000-8000-{idx:012}"),
            label: format!("RetScene {idx}"),
            kind: kind.into(),
            role: role.into(),
            active: true,
            color,
            roughness: 0.55,
            metallic: 0.08,
            material_override: false,
            translation: pos,
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale,
            world_matrix: Some(
                Mat4::from_scale_rotation_translation(
                    Vec3::from_array(scale),
                    glam::Quat::IDENTITY,
                    Vec3::from_array(pos),
                )
                .to_cols_array_2d(),
            ),
            color_texture: None,
            material_features: Some(Box::new(engine_model::MaterialFeatures::default())),
            surface: None,
            light: None,
            light2d: None,
            light2d_environment: None,
            light2d_occluder: None,
            light2d_receiver: None,
            environment_lighting: None,
            reflection_probe: None,
            lightmap: None,
            decal: None,
            debug_draw: None,
            gpu_particle_emitter: None,
            gpu_particle_state: None,
            instance_set: None,
            instance_burst: None,
            vat_crowd: None,
            procedural_mesh: None,
            terrain: None,
            mesh_id: None,
            mesh_node: None,
            mesh_lod: None,
            lod: None,
            camera2d: None,
            skin: None,
            morph_weights: None,
            sprite: None,
            tilemap: None,
            sprite_skin: None,
            render_pipeline: None,
            view_texture: None,
            pixel_snap: None,
            dither_fade: None,
        }
    };

    let mut entities: Vec<RenderEntity> = Vec::with_capacity(220);

    // 1. Ground plane with authored 2-cascade directional shadow box.
    let mut ground = make_entity(
        1,
        "box",
        "decoration",
        [0.0, -0.5, 0.0],
        [70.0, 0.5, 50.0],
        [0.48, 0.5, 0.53],
    );
    ground.render_pipeline = Some(Box::new(
        engine_model::RenderPipeline::parse_value(serde_json::json!({
            "hdr": "off",
            "environment": {
                "light_direction": [0.45, 0.85, 0.25],
                "light_color": [2.8, 2.7, 2.5],
                "ambient": [0.15, 0.17, 0.2],
                "fog_density": 0.0,
                "shadows": true,
                "shadow": {
                    "bounds": { "center": [0.0, 0.0, 0.0], "radius": 32.0 },
                    "map_size": 512,
                    "snap": true,
                    "cascades": 2,
                    "cascade_split": 0.35,
                    "cascade_blend": 0.1
                }
            },
            "views": []
        }))
        .unwrap(),
    ));
    entities.push(ground);

    // 2. 204 static props distributed across West and East courtyards (boxes + spheres).
    for i in 0..204usize {
        let col = i % 17;
        let row = i / 17;
        let x = (col as f32 - 8.0) * 3.0;
        let z = (row as f32 - 5.5) * 2.8;
        let kind = if i % 3 == 0 { "sphere" } else { "box" };
        let color = [
            0.35 + ((i * 7) % 10) as f32 * 0.05,
            0.4 + ((i * 3) % 10) as f32 * 0.04,
            0.45 + ((i * 5) % 10) as f32 * 0.04,
        ];
        entities.push(make_entity(
            10 + i,
            kind,
            "decoration",
            [x, 0.6, z],
            [0.75, 1.2, 0.75],
            color,
        ));
    }

    // 3. Three shadow-casting local lights (8 total local shadow-atlas faces):
    //    - East Spot Light A at x = +16 (range 10): 1 face, OUTSIDE West actors' range!
    //    - Far-East Point Light B at x = +22 (range 8): 6 faces, OUTSIDE West actors' range!
    //    - West Spot Light C at x = -10 (range 14): 1 face, OVERLAPPING West dynamic actors!
    let mut east_spot = make_entity(
        500,
        "empty",
        "decoration",
        [16.0, 6.0, 0.0],
        [1.0, 1.0, 1.0],
        [1.0, 1.0, 1.0],
    );
    east_spot.rotation = [
        -std::f32::consts::FRAC_1_SQRT_2,
        0.0,
        0.0,
        std::f32::consts::FRAC_1_SQRT_2,
    ];
    east_spot.world_matrix = None;
    east_spot.light = Some(Box::new(
        serde_json::from_value(serde_json::json!({
            "kind": "spot",
            "color": [1.0, 0.9, 0.75],
            "intensity": 120.0,
            "range": 10.0,
            "inner_cone": 0.25,
            "outer_cone": 0.55,
            "cast_shadows": true
        }))
        .unwrap(),
    ));
    entities.push(east_spot);

    let mut east_point = make_entity(
        501,
        "empty",
        "decoration",
        [28.0, 4.0, 2.0],
        [1.0, 1.0, 1.0],
        [1.0, 1.0, 1.0],
    );
    east_point.light = Some(Box::new(
        serde_json::from_value(serde_json::json!({
            "kind": "point",
            "color": [0.8, 0.9, 1.0],
            "intensity": 80.0,
            "range": 8.0,
            "cast_shadows": true
        }))
        .unwrap(),
    ));
    entities.push(east_point);

    let mut west_spot = make_entity(
        502,
        "empty",
        "decoration",
        [-10.0, 7.0, 0.0],
        [1.0, 1.0, 1.0],
        [1.0, 1.0, 1.0],
    );
    west_spot.rotation = [
        -std::f32::consts::FRAC_1_SQRT_2,
        0.0,
        0.0,
        std::f32::consts::FRAC_1_SQRT_2,
    ];
    west_spot.world_matrix = None;
    west_spot.light = Some(Box::new(
        serde_json::from_value(serde_json::json!({
            "kind": "spot",
            "color": [1.0, 0.85, 0.7],
            "intensity": 140.0,
            "range": 14.0,
            "inner_cone": 0.3,
            "outer_cone": 0.65,
            "cast_shadows": true
        }))
        .unwrap(),
    ));
    entities.push(west_spot);

    // 4. 5 moving dynamic actors in the West courtyard (x in [-12..-8], z in [-2..+2]).
    let dyn_start_idx = entities.len();
    for a in 0..5usize {
        entities.push(make_entity(
            1000 + a,
            "box",
            "actor",
            [-11.5 + a as f32 * 0.7, 1.1, -1.5 + a as f32 * 0.7],
            [0.85, 2.0, 0.85],
            [0.92, 0.25, 0.2],
        ));
    }
    let dyn_indices: [usize; 5] = std::array::from_fn(|i| dyn_start_idx + i);

    pollster::block_on(retained.prepare_scene_render_pipeline(&entities).unwrap()).unwrap();
    pollster::block_on(reference.prepare_scene_render_pipeline(&entities).unwrap()).unwrap();

    // Frame 0: initial build (1 full rebuild).
    let world_epoch = 42u64;
    let topo_epoch = 7u64;
    retained
        .draw_entities_with_trails_hint(world_epoch, topo_epoch, &entities, None, &[], &[])
        .unwrap();
    reference.draw_entities(&entities, &[]).unwrap();

    let frame0_ret = retained.capture_rgba().unwrap();
    let frame0_ref = reference.capture_rgba().unwrap();
    let (diff0, _) = max_channel_diff(&frame0_ret.rgba, &frame0_ref.rgba);
    assert_eq!(
        diff0, 0,
        "Frame 0 RetainedScene must be bit-identical (0 LSB diff) to immediate-mode draw_entities"
    );
    let stats0 = retained.retained_scene_stats();
    assert_eq!(stats0.full_rebuilds, 1);
    assert_eq!(stats0.static_entities, 205); // ground + 204 props
    assert_eq!(stats0.dynamic_entities, 5);
    assert_eq!(retained.local_shadow_faces_rendered(), 8);
    let static_rev_0 = retained.static_opaque_instance_data_revision;
    let stride = std::mem::size_of::<Instance>() as u64;

    // Frames 1..=6: move ONLY the 5 dynamic actors inside the West courtyard.
    // East Spot A (1 face) + East Point B (6 faces) = 7 local faces must achieve 100% cache hits!
    for step in 1..=6u64 {
        for (a, &idx) in dyn_indices.iter().enumerate() {
            let pos = [
                -11.5 + a as f32 * 0.7 + (step as f32) * 0.22,
                1.1,
                -1.5 + a as f32 * 0.7 + ((step as f32) * 0.15),
            ];
            entities[idx].translation = pos;
            entities[idx].world_matrix = Some(
                Mat4::from_scale_rotation_translation(
                    Vec3::from_array(entities[idx].scale),
                    glam::Quat::IDENTITY,
                    Vec3::from_array(pos),
                )
                .to_cols_array_2d(),
            );
        }
        let local_rendered_before = retained.local_shadow_faces_rendered();
        let local_skipped_before = retained.local_shadow_faces_skipped_cached();
        let preserved_before = retained.static_shadow_faces_preserved();
        let shadow_bundle_hits_before = retained.shadow_render_bundle_hits();

        retained
            .draw_entities_with_trails_hint(
                world_epoch,
                topo_epoch,
                &entities,
                Some(&dyn_indices),
                &[],
                &[],
            )
            .unwrap();
        reference.draw_entities(&entities, &[]).unwrap();

        let f_ret = retained.capture_rgba().unwrap();
        let f_ref = reference.capture_rgba().unwrap();
        let (max_diff, _) = max_channel_diff(&f_ret.rgba, &f_ref.rgba);
        assert_eq!(
            max_diff, 0,
            "Frame {step} RetainedScene must match immediate-mode draw_entities with 0 LSB diff"
        );

        let st = retained.retained_scene_stats();
        assert_eq!(
            st.full_rebuilds, 1,
            "Frame {step} must never rebuild static scene"
        );
        assert_eq!(
            retained.static_opaque_instance_data_revision, static_rev_0,
            "Frame {step} must never rewrite static GPU instance buffer"
        );
        assert_eq!(
            st.dirty_transform_uploads,
            5 * step,
            "Frame {step} dirty_transform_uploads must equal 5 * step"
        );
        assert_eq!(
            st.dirty_upload_bytes,
            5 * step * stride,
            "Frame {step} dirty_upload_bytes must equal 5 * step * sizeof(Instance)"
        );
        assert_eq!(
            st.skipped_static_scans,
            205 * step,
            "Frame {step} must skip scanning all 205 static entities"
        );

        // 7 out of 8 local shadow faces lie strictly outside the 5 West actors' range -> 100% hits!
        assert_eq!(
            retained.local_shadow_faces_skipped_cached() - local_skipped_before,
            7,
            "Frame {step}: all 7 out-of-range local shadow faces must hit cache (100%)"
        );
        assert_eq!(
            retained.local_shadow_faces_rendered() - local_rendered_before,
            1,
            "Frame {step}: only the 1 West spotlight overlapping dynamic actors should re-rasterize"
        );
        assert!(
            retained.static_shadow_faces_preserved() - preserved_before >= 7,
            "Frame {step}: static_shadow_faces_preserved must count all 7 preserved faces"
        );
        assert!(
            retained.shadow_render_bundle_hits() > shadow_bundle_hits_before,
            "Frame {step}: static shadow RenderBundle must be reused across dynamic actor motion"
        );
    }

    // Frame 7: move actor #0 INTO East Spot Light A's frustum (x=+16, z=0) -> East Spot A must
    // invalidate cleanly and match reference with 0 LSB diff!
    let east_pos = [16.0, 1.1, 0.0];
    entities[dyn_indices[0]].translation = east_pos;
    entities[dyn_indices[0]].world_matrix = Some(
        Mat4::from_scale_rotation_translation(
            Vec3::from_array(entities[dyn_indices[0]].scale),
            glam::Quat::IDENTITY,
            Vec3::from_array(east_pos),
        )
        .to_cols_array_2d(),
    );
    let local_rendered_before_enter = retained.local_shadow_faces_rendered();
    retained
        .draw_entities_with_trails_hint(
            world_epoch,
            topo_epoch,
            &entities,
            Some(&dyn_indices[..1]),
            &[],
            &[],
        )
        .unwrap();
    reference.draw_entities(&entities, &[]).unwrap();
    let (diff_enter, _) = max_channel_diff(
        &retained.capture_rgba().unwrap().rgba,
        &reference.capture_rgba().unwrap().rgba,
    );
    assert_eq!(
        diff_enter, 0,
        "entering East Spot Light A must invalidate its shadow face cleanly with 0 LSB diff"
    );
    // West Spot C (actor exited it) + East Spot A (actor entered it) re-rendered; Far-East Point B (6 faces) still cached!
    assert_eq!(
        retained.local_shadow_faces_rendered() - local_rendered_before_enter,
        2,
        "entering East Spot A should re-rasterize only East Spot A and West Spot C, preserving all 6 Far-East Point B faces"
    );

    // Frame 8: move actor #0 BACK to West courtyard -> East Spot A must clear old shadow (0 ghosting!)
    let back_pos = [-10.0, 1.1, 0.0];
    entities[dyn_indices[0]].translation = back_pos;
    entities[dyn_indices[0]].world_matrix = Some(
        Mat4::from_scale_rotation_translation(
            Vec3::from_array(entities[dyn_indices[0]].scale),
            glam::Quat::IDENTITY,
            Vec3::from_array(back_pos),
        )
        .to_cols_array_2d(),
    );
    retained
        .draw_entities_with_trails_hint(
            world_epoch,
            topo_epoch,
            &entities,
            Some(&dyn_indices[..1]),
            &[],
            &[],
        )
        .unwrap();
    reference.draw_entities(&entities, &[]).unwrap();
    let (diff_exit, _) = max_channel_diff(
        &retained.capture_rgba().unwrap().rgba,
        &reference.capture_rgba().unwrap().rgba,
    );
    assert_eq!(
        diff_exit, 0,
        "exiting East Spot Light A must clear old shadow with zero ghosting (0 LSB diff)"
    );

    // Verify capabilities_json telemetry exposes retained_scene and static_shadow_faces_preserved.
    let caps: serde_json::Value = serde_json::from_str(&retained.capabilities_json()).unwrap();
    assert_eq!(caps["retained_scene"]["enabled"], true);
    assert_eq!(caps["retained_scene"]["active"], true);
    assert_eq!(caps["retained_scene"]["full_rebuilds"], 1);
    assert_eq!(caps["retained_scene"]["static_entities"], 205);
    assert_eq!(caps["retained_scene"]["dynamic_entities"], 5);
    assert!(
        caps["retained_scene"]["dirty_transform_uploads"]
            .as_u64()
            .unwrap()
            >= 30
    );
    assert!(
        caps["retained_scene"]["skipped_static_scans"]
            .as_u64()
            .unwrap()
            >= 205 * 6
    );
    assert!(
        caps["shadows"]["static_shadow_faces_preserved"]
            .as_u64()
            .unwrap()
            >= 42
    );
    assert!(
        caps["local_shadows"]["static_shadow_faces_preserved"]
            .as_u64()
            .unwrap()
            >= 42
    );
    assert!(retained.fault.lock().unwrap().is_none());
}

#[test]
fn phase4a_bucketed_opaque_sort_groups_bindless_mega_buckets_front_to_back() {
    let make = |dist_z: f32,
                bindless_slot: Option<u32>,
                cull_back: bool,
                alpha_mode: f32,
                clearcoat: f32,
                geom: Geometry| {
        let mut mat = MaterialKey::DEFAULT;
        mat.parameters[4] = alpha_mode.to_bits();
        mat.parameters[19] = clearcoat.to_bits();
        Batch {
            static_instances: None,
            static_buffer_id: 0,
            static_bounds: None,
            lod_chain: None,
            casts_shadow: true,
            is_dynamic: false,
            world_bounds: Some((
                Vec3::new(-0.5, -0.5, dist_z),
                Vec3::new(0.5, 0.5, dist_z + 1.0),
            )),
            skin: None,
            morph: None,
            material: Arc::new(mat),
            material_slot: 0,
            bindless_material_slot: bindless_slot,
            baked_bindless_slot: None,
            has_splatmap: false,
            blended: false,
            cull_back,
            geometry: geom,
            start: 0,
            end: 1,
        }
    };

    // Interleave opaque_culled (PbrBasic & PbrAdvanced), opaque_double_sided, alpha_mask, and non-bindless.
    let batches = vec![
        make(10.0, Some(0), false, 1.0, 0.0, Geometry::Cube), // 0: alpha_mask far
        make(8.0, Some(1), true, 0.0, 0.0, Geometry::Cube),   // 1: opaque_culled basic far
        make(2.0, None, true, 0.0, 0.0, Geometry::Sphere),    // 2: non-bindless near
        make(5.0, Some(2), false, 0.0, 0.0, Geometry::Cube),  // 3: double_sided near
        make(3.0, Some(3), true, 0.0, 0.0, Geometry::Cube),   // 4: opaque_culled basic near
        make(4.0, Some(4), true, 0.0, 0.5, Geometry::Cube),   // 5: opaque_culled advanced
        make(6.0, Some(5), false, 1.0, 0.0, Geometry::Cube),  // 6: alpha_mask near
    ];
    let mut visible: Vec<(usize, bool)> = (0..batches.len()).map(|i| (i, true)).collect();
    let mut scratch = Vec::new();
    super::order_visible_opaque_batches_bucketed_with_scratch(
        &batches,
        Vec3::ZERO,
        &mut visible,
        &mut scratch,
        |g| g == Geometry::Cube,
    );
    let ordered: Vec<usize> = visible.iter().map(|&(idx, _)| idx).collect();
    // Expected contiguous buckets:
    // - bucket 0 (opaque_culled PbrBasic): 4 (z=3), 1 (z=8)
    // - bucket 1 (opaque_culled PbrAdvanced): 5 (z=4)
    // - bucket 2 (opaque_double_sided PbrBasic): 3 (z=5)
    // - bucket 4 (alpha_mask PbrBasic): 6 (z=6), 0 (z=10)
    // - bucket 6 (non-bindless / non-mega): 2 (z=2)
    assert_eq!(ordered, vec![4, 1, 5, 3, 6, 0, 2]);
}

#[cfg(not(target_arch = "wasm32"))]
fn phase5a_test_static_box_pack(name: &str, color: [f32; 4]) -> engine_assets::moldpack::PackAsset {
    use engine_assets::moldpack::*;
    let positions = vec![
        [-0.5, -0.5, 0.5],
        [0.5, -0.5, 0.5],
        [0.5, 0.5, 0.5],
        [-0.5, 0.5, 0.5],
        [-0.5, -0.5, -0.5],
        [0.5, -0.5, -0.5],
        [0.5, 0.5, -0.5],
        [-0.5, 0.5, -0.5],
    ];
    let normals = vec![
        [-0.577, -0.577, 0.577],
        [0.577, -0.577, 0.577],
        [0.577, 0.577, 0.577],
        [-0.577, 0.577, 0.577],
        [-0.577, -0.577, -0.577],
        [0.577, -0.577, -0.577],
        [0.577, 0.577, -0.577],
        [-0.577, 0.577, -0.577],
    ];
    let uvs = vec![[0.0, 0.0]; 8];
    let tangents = vec![[1.0, 0.0, 0.0, 1.0]; 8];
    let indices: Vec<u32> = vec![
        0, 1, 2, 0, 2, 3, 5, 4, 7, 5, 7, 6, 4, 0, 3, 4, 3, 7, 1, 5, 6, 1, 6, 2, 3, 2, 6, 3, 6, 7,
        4, 5, 1, 4, 1, 0,
    ];
    let icount = indices.len() as u32;
    PackAsset {
        name: name.into(),
        materials: vec![PackMaterial {
            name: Some(format!("{name}_mat")),
            base_color: color,
            metallic: 0.08,
            roughness: 0.55,
            ..PackMaterial::default()
        }],
        textures: Vec::new(),
        lods: vec![PackMesh {
            name: name.into(),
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
            bounds: ([-0.5, -0.5, -0.5], [0.5, 0.5, 0.5]),
            max_distance_error: 0.0,
            max_normal_error_deg: 0.0,
        }],
        colliders: Vec::new(),
        skin: None,
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn phase5a_hybrid_retained_scene_with_skinned_hero_env_decal_in_place_patching_and_dirty_aabb_upload()
 {
    use engine_assets::moldpack::*;
    let Ok(mut retained) = pollster::block_on(SceneRenderer::create_native_offscreen([128, 96]))
    else {
        return;
    };
    let Ok(mut reference) = pollster::block_on(SceneRenderer::create_native_offscreen([128, 96]))
    else {
        return;
    };
    for r in [&mut retained, &mut reference] {
        r.set_grid(false);
        r.set_gizmos(false);
        r.set_gpu_culling_enabled(true);
    }
    retained.set_retained_scene_enabled(true);
    reference.set_retained_scene_enabled(false);

    let cam_json = serde_json::json!({
        "projection": "perspective",
        "target": [0.0, 1.0, 0.0],
        "yaw": 0.35,
        "pitch": 0.42,
        "distance": 18.0,
        "ortho_height": 12.0,
        "fov_y": 0.72,
        "near": 0.2,
        "far": 120.0
    })
    .to_string();
    retained.set_camera(&cam_json).unwrap();
    reference.set_camera(&cam_json).unwrap();

    // Import 1 static mega-buffer mesh (for 200 static props + 5 moving actors),
    // 1 skinned hero mesh, 1 2:1 environment PNG, and 1 decal PNG.
    let prop_mesh_id = format!("{:064x}", 0x5a01_u64);
    let prop_pack = phase5a_test_static_box_pack("prop_box", [0.65, 0.68, 0.72, 1.0]);
    retained
        .import_moldpack_asset(&prop_mesh_id, &prop_pack, 0, &[])
        .unwrap();
    reference
        .import_moldpack_asset(&prop_mesh_id, &prop_pack, 0, &[])
        .unwrap();

    // Skinned hero mesh (4 joints along Y)
    let skin_mesh_id = format!("{:064x}", 0x5a02_u64);
    let joint_count = 4usize;
    let segments = 6usize;
    let height = 2.4f32;
    let radius = 0.45f32;
    let (mut pos_v, mut nrm_v, mut uv_v, mut tan_v, mut jnt_v, mut wgt_v) = (
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
    );
    for r in 0..joint_count {
        let t = r as f32 / (joint_count - 1) as f32;
        let y = t * height;
        let j = r as u16;
        for s in 0..segments {
            let a = s as f32 * (std::f32::consts::TAU / segments as f32);
            pos_v.push([a.cos() * radius, y, a.sin() * radius]);
            nrm_v.push([a.cos(), 0.0, a.sin()]);
            uv_v.push([s as f32 / segments as f32, t]);
            tan_v.push([-a.sin(), 0.0, a.cos(), 1.0]);
            jnt_v.push([j, 0, 0, 0]);
            wgt_v.push([1.0, 0.0, 0.0, 0.0]);
        }
    }
    let mut s_indices = Vec::new();
    for r in 0..(joint_count - 1) {
        let row0 = (r * segments) as u32;
        let row1 = ((r + 1) * segments) as u32;
        for s in 0..segments {
            let next = ((s + 1) % segments) as u32;
            let s = s as u32;
            s_indices.extend_from_slice(&[
                row0 + s,
                row1 + s,
                row1 + next,
                row0 + s,
                row1 + next,
                row0 + next,
            ]);
        }
    }
    let step_y = height / (joint_count - 1) as f32;
    let bones = (0..joint_count)
        .map(|i| PackBone {
            index: i as u32,
            name: format!("b{i}"),
            parent: i.checked_sub(1).map(|p| p as u32),
            rest_translation: [0.0, if i == 0 { 0.0 } else { step_y }, 0.0],
            rest_rotation: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
            inverse_bind_matrix: Mat4::from_translation(Vec3::new(0.0, -(i as f32 * step_y), 0.0))
                .to_cols_array(),
        })
        .collect();
    let s_icount = s_indices.len() as u32;
    let hero_pack = PackAsset {
        name: "hybrid_hero".into(),
        materials: vec![PackMaterial {
            name: Some("hero_mat".into()),
            base_color: [0.25, 0.82, 0.45, 1.0],
            metallic: 0.1,
            roughness: 0.45,
            ..PackMaterial::default()
        }],
        textures: Vec::new(),
        lods: vec![PackMesh {
            name: "hero".into(),
            lod_level: 0,
            positions: pos_v,
            normals: nrm_v,
            uvs: uv_v,
            tangents: tan_v,
            colors: Vec::new(),
            indices: s_indices,
            submeshes: vec![PackSubMesh {
                material_index: 0,
                material_slot: 0,
                index_offset: 0,
                index_count: s_icount,
            }],
            bounds: ([-radius, 0.0, -radius], [radius, height, radius]),
            max_distance_error: 0.0,
            max_normal_error_deg: 0.0,
        }],
        colliders: Vec::new(),
        skin: Some(PackSkin {
            bones,
            joints: jnt_v,
            weights: wgt_v,
            morph_targets: Vec::new(),
            clips: Vec::new(),
            ragdoll_capsules: Vec::new(),
            sockets: Vec::new(),
        }),
    };
    retained
        .import_moldpack_asset(&skin_mesh_id, &hero_pack, 0, &[])
        .unwrap();
    reference
        .import_moldpack_asset(&skin_mesh_id, &hero_pack, 0, &[])
        .unwrap();

    // 2:1 environment PNG and 16x16 decal PNG
    let mut env_img = image::RgbaImage::new(32, 16);
    for (x, y, px) in env_img.enumerate_pixels_mut() {
        *px = image::Rgba([
            (80 + (x * 4) % 140) as u8,
            (110 + (y * 6) % 120) as u8,
            if y < 8 { 220 } else { 70 },
            255,
        ]);
    }
    let mut env_png = Vec::new();
    env_img
        .write_to(
            &mut std::io::Cursor::new(&mut env_png),
            image::ImageFormat::Png,
        )
        .unwrap();
    let env_tex_id = format!("{:064x}", 0x5a03_u64);
    retained.import_texture(&env_tex_id, &env_png).unwrap();
    reference.import_texture(&env_tex_id, &env_png).unwrap();

    let mut decal_img = image::RgbaImage::new(16, 16);
    for (x, y, px) in decal_img.enumerate_pixels_mut() {
        let inside = (2..14).contains(&x) && (2..14).contains(&y);
        *px = if inside {
            image::Rgba([220, 60, 40, 220])
        } else {
            image::Rgba([0, 0, 0, 0])
        };
    }
    let mut decal_png = Vec::new();
    decal_img
        .write_to(
            &mut std::io::Cursor::new(&mut decal_png),
            image::ImageFormat::Png,
        )
        .unwrap();
    let decal_tex_id = format!("{:064x}", 0x5a04_u64);
    retained.import_texture(&decal_tex_id, &decal_png).unwrap();
    reference.import_texture(&decal_tex_id, &decal_png).unwrap();

    let make_entity = |idx: usize,
                       kind: &str,
                       role: &str,
                       pos: [f32; 3],
                       scale: [f32; 3],
                       color: [f32; 3],
                       mesh_id: Option<String>|
     -> RenderEntity {
        RenderEntity {
            id: format!("e5a10000-0000-4000-8000-{idx:012}"),
            label: format!("Hybrid {idx}"),
            kind: kind.into(),
            role: role.into(),
            active: true,
            color,
            roughness: 0.55,
            metallic: 0.08,
            material_override: false,
            translation: pos,
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale,
            world_matrix: Some(
                Mat4::from_scale_rotation_translation(
                    Vec3::from_array(scale),
                    glam::Quat::IDENTITY,
                    Vec3::from_array(pos),
                )
                .to_cols_array_2d(),
            ),
            color_texture: None,
            material_features: Some(Box::new(engine_model::MaterialFeatures::default())),
            surface: None,
            light: None,
            light2d: None,
            light2d_environment: None,
            light2d_occluder: None,
            light2d_receiver: None,
            environment_lighting: None,
            reflection_probe: None,
            lightmap: None,
            decal: None,
            debug_draw: None,
            gpu_particle_emitter: None,
            gpu_particle_state: None,
            instance_set: None,
            instance_burst: None,
            vat_crowd: None,
            procedural_mesh: None,
            terrain: None,
            mesh_id,
            mesh_node: None,
            mesh_lod: None,
            lod: None,
            camera2d: None,
            skin: None,
            morph_weights: None,
            sprite: None,
            tilemap: None,
            sprite_skin: None,
            render_pipeline: None,
            view_texture: None,
            pixel_snap: None,
            dither_fade: None,
        }
    };

    let mut entities: Vec<RenderEntity> = Vec::with_capacity(220);

    // 1. Ground box + environment_lighting + render_pipeline
    let mut ground = make_entity(
        1,
        "box",
        "decoration",
        [0.0, -0.5, 0.0],
        [40.0, 1.0, 40.0],
        [0.45, 0.48, 0.52],
        None,
    );
    let ground_id = ground.id.clone();
    ground.environment_lighting = Some(Box::new(engine_model::EnvironmentLighting {
        texture: env_tex_id.clone(),
        intensity: 0.9,
        rotation: 0.0,
        enabled: true,
    }));
    ground.render_pipeline = Some(Box::new(
        engine_model::RenderPipeline::parse_value(serde_json::json!({
            "hdr": "off",
            "environment": {
                "light_direction": [0.45, 0.85, 0.25],
                "light_color": [2.2, 2.1, 2.0],
                "ambient": [0.12, 0.14, 0.16],
                "fog_density": 0.0,
                "shadows": true,
                "shadow": {
                    "bounds": { "center": [0.0, 0.0, 0.0], "radius": 24.0 },
                    "map_size": 512,
                    "snap": true,
                    "cascades": 2,
                    "cascade_split": 0.35,
                    "cascade_blend": 0.1
                }
            },
            "views": []
        }))
        .unwrap(),
    ));
    entities.push(ground);

    // 2. 200 static mega-buffer props
    let first_static_prop_idx = entities.len();
    for i in 0..200usize {
        let col = i % 20;
        let row = i / 20;
        let x = (col as f32 - 9.5) * 1.8;
        let z = (row as f32 - 4.5) * 2.0;
        entities.push(make_entity(
            10 + i,
            "mesh",
            "decoration",
            [x, 0.5, z],
            [0.7, 1.0, 0.7],
            [0.5, 0.55, 0.65],
            Some(prop_mesh_id.clone()),
        ));
    }

    // 3. 5 moving dynamic mega-buffer actors (material_override=true so in-place color/PBR patching is visible)
    let dyn_start_idx = entities.len();
    for a in 0..5usize {
        let mut actor = make_entity(
            500 + a,
            "mesh",
            "actor",
            [-3.0 + a as f32 * 1.4, 0.8, 2.5],
            [0.8, 1.6, 0.8],
            [0.9, 0.25, 0.2],
            Some(prop_mesh_id.clone()),
        );
        actor.material_override = true;
        entities.push(actor);
    }
    let dyn_indices: [usize; 5] = std::array::from_fn(|i| dyn_start_idx + i);

    // 4. 1 skinned hero (must route through immediate_overlay WITHOUT disabling RetainedScene!)
    let hero_idx = entities.len();
    let mut hero = make_entity(
        700,
        "mesh",
        "actor",
        [0.0, 0.0, -1.0],
        [1.0, 1.0, 1.0],
        [0.25, 0.82, 0.45],
        Some(skin_mesh_id.clone()),
    );
    let make_hero_joints = |bend: f32| -> Vec<[[f32; 4]; 4]> {
        (0..joint_count)
            .map(|j| {
                let rot = glam::Quat::from_rotation_z(bend * j as f32 * 0.2);
                Mat4::from_rotation_translation(rot, Vec3::new(0.0, j as f32 * step_y, 0.0))
                    .to_cols_array_2d()
            })
            .collect()
    };
    hero.mesh_node = Some(0);
    hero.skin = Some(Box::new(engine_core::RenderSkin {
        skin_index: 0,
        joint_world_matrices: make_hero_joints(0.0),
    }));
    entities.push(hero);

    // 5. 1 decal projected onto the ground (must stay active alongside RetainedScene!)
    let mut decal = make_entity(
        800,
        "empty",
        "decoration",
        [1.5, 0.02, 1.5],
        [1.0, 1.0, 1.0],
        [1.0, 1.0, 1.0],
        None,
    );
    decal.rotation = [
        -std::f32::consts::FRAC_1_SQRT_2,
        0.0,
        0.0,
        std::f32::consts::FRAC_1_SQRT_2,
    ];
    decal.world_matrix = None;
    decal.decal = Some(Box::new(engine_model::DecalDefinition {
        receiver: ground_id,
        texture: decal_tex_id,
        size: [2.4, 2.4, 1.0],
        color: [1.0, 1.0, 1.0, 1.0],
        normal_cos: 0.5,
        offset: 0.005,
    }));
    entities.push(decal);

    pollster::block_on(retained.prepare_scene_render_pipeline(&entities).unwrap()).unwrap();
    pollster::block_on(reference.prepare_scene_render_pipeline(&entities).unwrap()).unwrap();

    // Frame 0: initial hybrid build
    let world_epoch = 99u64;
    let topo_epoch = 1u64;
    retained
        .draw_entities_with_trails_hint(world_epoch, topo_epoch, &entities, None, &[], &[])
        .unwrap();
    reference.draw_entities(&entities, &[]).unwrap();

    let (diff0, _) = max_channel_diff(
        &retained.capture_rgba().unwrap().rgba,
        &reference.capture_rgba().unwrap().rgba,
    );
    assert!(
        diff0 <= 1,
        "Frame 0 hybrid RetainedScene must match immediate-mode within <= 1 LSB, got {diff0}"
    );
    let st0 = retained.retained_scene_stats();
    assert!(
        st0.active,
        "Hybrid RetainedScene must stay active with skinned hero + env + decal"
    );
    assert_eq!(st0.full_rebuilds, 1);
    assert!(st0.static_entities >= 200);
    assert_eq!(st0.dynamic_entities, 5);
    assert!(
        st0.overlay_entities >= 1,
        "skinned hero must route into immediate_overlay, got overlay_entities={}",
        st0.overlay_entities
    );

    // Frames 1..=3: move the 5 dynamic actors + animate the skinned hero!
    let caps_before: serde_json::Value =
        serde_json::from_str(&retained.capabilities_json()).unwrap();
    let full_aabb_0 = caps_before["culling"]["full_aabb_uploads"]
        .as_u64()
        .unwrap();
    let dirty_aabb_bytes_0 = caps_before["culling"]["dirty_aabb_upload_bytes"]
        .as_u64()
        .unwrap();

    for step in 1..=3u64 {
        for (a, &idx) in dyn_indices.iter().enumerate() {
            let pos = [-3.0 + a as f32 * 1.4 + step as f32 * 0.25, 0.8, 2.5];
            entities[idx].translation = pos;
            entities[idx].world_matrix = Some(
                Mat4::from_scale_rotation_translation(
                    Vec3::from_array(entities[idx].scale),
                    glam::Quat::IDENTITY,
                    Vec3::from_array(pos),
                )
                .to_cols_array_2d(),
            );
        }
        entities[hero_idx]
            .skin
            .as_mut()
            .unwrap()
            .joint_world_matrices = make_hero_joints(step as f32 * 0.25);

        let dirty: Vec<usize> = dyn_indices
            .iter()
            .copied()
            .chain(std::iter::once(hero_idx))
            .collect();
        retained
            .draw_entities_with_trails_hint(
                world_epoch,
                topo_epoch,
                &entities,
                Some(&dirty),
                &[],
                &[],
            )
            .unwrap();
        reference.draw_entities(&entities, &[]).unwrap();

        let (diff, _) = max_channel_diff(
            &retained.capture_rgba().unwrap().rgba,
            &reference.capture_rgba().unwrap().rgba,
        );
        assert!(
            diff <= 1,
            "Frame {step} hybrid RetainedScene must match immediate-mode within <= 1 LSB, got {diff}"
        );
        let st = retained.retained_scene_stats();
        assert_eq!(
            st.full_rebuilds, 1,
            "moving actors + animated skin must never full-rebuild"
        );
    }

    let caps_after_move: serde_json::Value =
        serde_json::from_str(&retained.capabilities_json()).unwrap();
    if retained.gpu_culling_supported() {
        let dirty_aabb_delta = caps_after_move["culling"]["dirty_aabb_upload_bytes"]
            .as_u64()
            .unwrap()
            - dirty_aabb_bytes_0;
        let full_aabb_after = caps_after_move["culling"]["full_aabb_uploads"]
            .as_u64()
            .unwrap();
        assert_eq!(
            full_aabb_after, full_aabb_0,
            "moving 5 dynamic actors must NOT trigger full AABB buffer re-uploads"
        );
        // 3 frames * 5 dirty actors * 32 bytes/AABB = 480 bytes (plus shadow+camera = <= 960 bytes),
        // way smaller than 3 full uploads of 205 * 32 = 19,680 bytes!
        assert!(
            dirty_aabb_delta > 0 && dirty_aabb_delta < 3 * 205 * 32 / 4,
            "dirty AABB upload bytes must be O(K) dirty-range, got delta={dirty_aabb_delta}"
        );
    }

    // Frame 4: In-place patch `active = false` on a visible static prop AND `color`/`roughness`/`metallic`
    // on a dynamic actor -> MUST NOT trigger `full_rebuilds`!
    let target_static = first_static_prop_idx + 95; // near center of camera view
    let target_dyn = dyn_indices[2];
    entities[target_static].active = false;
    entities[target_dyn].color = [0.15, 0.95, 0.85];
    entities[target_dyn].roughness = 0.2;
    entities[target_dyn].metallic = 0.75;

    let patch_dirty = [target_static, target_dyn];
    retained
        .draw_entities_with_trails_hint(
            world_epoch,
            topo_epoch,
            &entities,
            Some(&patch_dirty),
            &[],
            &[],
        )
        .unwrap();
    reference.draw_entities(&entities, &[]).unwrap();

    let (diff_patch, _) = max_channel_diff(
        &retained.capture_rgba().unwrap().rgba,
        &reference.capture_rgba().unwrap().rgba,
    );
    assert!(
        diff_patch <= 1,
        "In-place active/color/material patch must match immediate-mode within <= 1 LSB, got {diff_patch}"
    );
    let st_patch = retained.retained_scene_stats();
    assert_eq!(
        st_patch.full_rebuilds, 1,
        "in-place active/color/material patching must NOT trigger full rebuild"
    );
    assert!(
        st_patch.in_place_patches >= 2,
        "expected in_place_patches >= 2, got {}",
        st_patch.in_place_patches
    );

    // Frame 5: Restore `active = true` on that static prop and mutate its color in-place!
    entities[target_static].active = true;
    entities[target_static].color = [0.95, 0.85, 0.15];
    retained
        .draw_entities_with_trails_hint(
            world_epoch,
            topo_epoch,
            &entities,
            Some(&[target_static]),
            &[],
            &[],
        )
        .unwrap();
    reference.draw_entities(&entities, &[]).unwrap();
    let (diff_restore, _) = max_channel_diff(
        &retained.capture_rgba().unwrap().rgba,
        &reference.capture_rgba().unwrap().rgba,
    );
    assert!(
        diff_restore <= 1,
        "Restoring active=true + color patch must match immediate-mode within <= 1 LSB, got {diff_restore}"
    );
    assert_eq!(retained.retained_scene_stats().full_rebuilds, 1);
    assert!(retained.fault.lock().unwrap().is_none());
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn phase5a_static_backed_shadow_depth_copy_preserves_static_shadows_and_matches_full_render() {
    let Ok(mut cached) = pollster::block_on(SceneRenderer::create_native_offscreen([128, 96]))
    else {
        return;
    };
    let Ok(mut full_ref) = pollster::block_on(SceneRenderer::create_native_offscreen([128, 96]))
    else {
        return;
    };
    for r in [&mut cached, &mut full_ref] {
        r.set_grid(false);
        r.set_gizmos(false);
    }
    cached.set_shadow_cache_enabled(true);
    full_ref.set_shadow_cache_enabled(false);

    let cam_json = serde_json::json!({
        "projection": "perspective",
        "target": [0.0, 0.5, 0.0],
        "yaw": 0.4,
        "pitch": 0.55,
        "distance": 15.0,
        "ortho_height": 10.0,
        "fov_y": 0.72,
        "near": 0.2,
        "far": 100.0
    })
    .to_string();
    cached.set_camera(&cam_json).unwrap();
    full_ref.set_camera(&cam_json).unwrap();

    let make_box =
        |idx: usize, role: &str, pos: [f32; 3], scale: [f32; 3], color: [f32; 3]| RenderEntity {
            id: format!("e5a20000-0000-4000-8000-{idx:012}"),
            label: format!("ShadowCopy {idx}"),
            kind: "box".into(),
            role: role.into(),
            active: true,
            color,
            roughness: 0.6,
            metallic: 0.05,
            material_override: false,
            translation: pos,
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale,
            world_matrix: Some(
                Mat4::from_scale_rotation_translation(
                    Vec3::from_array(scale),
                    glam::Quat::IDENTITY,
                    Vec3::from_array(pos),
                )
                .to_cols_array_2d(),
            ),
            color_texture: None,
            material_features: Some(Box::new(engine_model::MaterialFeatures::default())),
            surface: None,
            light: None,
            light2d: None,
            light2d_environment: None,
            light2d_occluder: None,
            light2d_receiver: None,
            environment_lighting: None,
            reflection_probe: None,
            lightmap: None,
            decal: None,
            debug_draw: None,
            gpu_particle_emitter: None,
            gpu_particle_state: None,
            instance_set: None,
            instance_burst: None,
            vat_crowd: None,
            procedural_mesh: None,
            terrain: None,
            mesh_id: None,
            mesh_node: None,
            mesh_lod: None,
            lod: None,
            camera2d: None,
            skin: None,
            morph_weights: None,
            sprite: None,
            tilemap: None,
            sprite_skin: None,
            render_pipeline: None,
            view_texture: None,
            pixel_snap: None,
            dither_fade: None,
        };

    let mut entities = Vec::new();
    let mut ground = make_box(
        1,
        "decoration",
        [0.0, -0.5, 0.0],
        [24.0, 1.0, 24.0],
        [0.62, 0.64, 0.68],
    );
    ground.render_pipeline = Some(Box::new(
        engine_model::RenderPipeline::parse_value(serde_json::json!({
            "hdr": "off",
            "environment": {
                "light_direction": [0.55, 0.8, 0.3],
                "light_color": [2.8, 2.7, 2.5],
                "ambient": [0.14, 0.16, 0.18],
                "fog_density": 0.0,
                "shadows": true,
                "shadow": {
                    "bounds": { "center": [0.0, 0.0, 0.0], "radius": 16.0 },
                    "map_size": 512,
                    "snap": true,
                    "cascades": 2,
                    "cascade_split": 0.4,
                    "cascade_blend": 0.1
                }
            },
            "views": []
        }))
        .unwrap(),
    ));
    entities.push(ground);

    // 12 static shadow-casting pillars
    for i in 0..12usize {
        let angle = (i as f32 / 12.0) * std::f32::consts::TAU;
        entities.push(make_box(
            10 + i,
            "decoration",
            [angle.cos() * 5.0, 1.5, angle.sin() * 5.0],
            [0.8, 3.0, 0.8],
            [0.52, 0.56, 0.62],
        ));
    }

    // 1 local shadow-casting spotlight overlapping both static pillars and dynamic actor
    let mut spot = make_box(
        50,
        "decoration",
        [0.0, 7.0, 0.0],
        [1.0, 1.0, 1.0],
        [1.0, 1.0, 1.0],
    );
    spot.kind = "empty".into();
    spot.rotation = [
        -std::f32::consts::FRAC_1_SQRT_2,
        0.0,
        0.0,
        std::f32::consts::FRAC_1_SQRT_2,
    ];
    spot.world_matrix = None;
    spot.light = Some(Box::new(
        serde_json::from_value(serde_json::json!({
            "kind": "spot",
            "color": [1.0, 0.85, 0.65],
            "intensity": 120.0,
            "range": 14.0,
            "inner_cone": 0.35,
            "outer_cone": 0.75,
            "cast_shadows": true
        }))
        .unwrap(),
    ));
    entities.push(spot);

    // 1 moving dynamic actor in the center
    let dyn_idx = entities.len();
    entities.push(make_box(
        100,
        "actor",
        [-2.0, 1.1, 0.0],
        [0.9, 2.2, 0.9],
        [0.9, 0.28, 0.22],
    ));

    pollster::block_on(cached.prepare_scene_render_pipeline(&entities).unwrap()).unwrap();
    pollster::block_on(full_ref.prepare_scene_render_pipeline(&entities).unwrap()).unwrap();

    // Frame 0: bakes static shadow backing & renders dynamic overlay
    cached.draw_entities(&entities, &[]).unwrap();
    full_ref.draw_entities(&entities, &[]).unwrap();
    let (diff0, _) = max_channel_diff(
        &cached.capture_rgba().unwrap().rgba,
        &full_ref.capture_rgba().unwrap().rgba,
    );
    assert!(
        diff0 <= 1,
        "Frame 0 static-backed shadow depth copy must match full shadow render within <= 1 LSB, got {diff0}"
    );
    let caps0: serde_json::Value = serde_json::from_str(&cached.capabilities_json()).unwrap();
    let bakes_after_0 = caps0["shadows"]["static_shadow_bakes"].as_u64().unwrap();

    // Frames 1..=4: move ONLY the dynamic actor! Static shadow depth must be copied, NOT re-baked!
    for step in 1..=4usize {
        let pos = [-2.0 + step as f32 * 1.1, 1.1, (step as f32 - 2.0) * 0.5];
        entities[dyn_idx].translation = pos;
        entities[dyn_idx].world_matrix = Some(
            Mat4::from_scale_rotation_translation(
                Vec3::from_array(entities[dyn_idx].scale),
                glam::Quat::IDENTITY,
                Vec3::from_array(pos),
            )
            .to_cols_array_2d(),
        );
        cached.draw_entities(&entities, &[]).unwrap();
        full_ref.draw_entities(&entities, &[]).unwrap();
        let (diff, _) = max_channel_diff(
            &cached.capture_rgba().unwrap().rgba,
            &full_ref.capture_rgba().unwrap().rgba,
        );
        assert!(
            diff <= 1,
            "Frame {step} static-backed shadow depth copy must match full shadow render within <= 1 LSB, got {diff}"
        );
    }

    let caps_end: serde_json::Value = serde_json::from_str(&cached.capabilities_json()).unwrap();
    if caps_end["shadows"]["static_shadow_copy_supported"]
        .as_bool()
        .unwrap()
    {
        assert!(
            caps_end["shadows"]["static_shadow_copy_reuses"]
                .as_u64()
                .unwrap()
                >= 4,
            "expected static_shadow_copy_reuses >= 4 across 4 moving frames, got {}",
            caps_end["shadows"]["static_shadow_copy_reuses"]
        );
        assert_eq!(
            caps_end["shadows"]["static_shadow_bakes"].as_u64().unwrap(),
            bakes_after_0,
            "static shadow depth must NOT re-bake while only dynamic casters move"
        );
    }
    assert!(cached.fault.lock().unwrap().is_none());
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn phase5a_msaa4_hiz_and_shadow_megabuffer_single_mdi() {
    let Ok(mut renderer) = pollster::block_on(SceneRenderer::create_native_offscreen([128, 96]))
    else {
        return;
    };
    renderer.set_grid(false);
    renderer.set_gizmos(false);
    renderer.set_gpu_culling_enabled(true);
    renderer.set_hi_z_occlusion_enabled(true);

    renderer
        .set_camera(
            &serde_json::json!({
                "projection": "perspective",
                "target": [0.0, 0.5, 0.0],
                "yaw": 0.3,
                "pitch": 0.4,
                "distance": 12.0,
                "ortho_height": 8.0,
                "fov_y": 0.75,
                "near": 0.2,
                "far": 100.0
            })
            .to_string(),
        )
        .unwrap();

    // Import 3 distinct small static mega-buffer meshes (<512 instances each!)
    let mesh_ids: [String; 3] = [
        format!("{:064x}", 0x5a31_u64),
        format!("{:064x}", 0x5a32_u64),
        format!("{:064x}", 0x5a33_u64),
    ];
    let mesh_colors = [
        [0.8, 0.3, 0.25, 1.0],
        [0.25, 0.75, 0.35, 1.0],
        [0.3, 0.45, 0.85, 1.0],
    ];
    for i in 0..3 {
        let pack = phase5a_test_static_box_pack(&format!("mdi_mesh_{i}"), mesh_colors[i]);
        renderer
            .import_moldpack_asset(&mesh_ids[i], &pack, 0, &[])
            .unwrap();
    }

    let mut entities = Vec::new();
    // Ground with MSAA 4x and directional shadows enabled
    entities.push(RenderEntity {
        id: "e5a30000-0000-4000-8000-000000000001".into(),
        label: "Ground".into(),
        kind: "box".into(),
        role: "decoration".into(),
        active: true,
        color: [0.55, 0.58, 0.62],
        roughness: 0.65,
        metallic: 0.0,
        material_override: false,
        translation: [0.0, -0.5, 0.0],
        rotation: [0.0, 0.0, 0.0, 1.0],
        scale: [20.0, 1.0, 20.0],
        world_matrix: Some(
            Mat4::from_scale_rotation_translation(
                Vec3::new(20.0, 1.0, 20.0),
                glam::Quat::IDENTITY,
                Vec3::new(0.0, -0.5, 0.0),
            )
            .to_cols_array_2d(),
        ),
        color_texture: None,
        material_features: Some(Box::new(engine_model::MaterialFeatures::default())),
        surface: None,
        light: None,
        light2d: None,
        light2d_environment: None,
        light2d_occluder: None,
        light2d_receiver: None,
        environment_lighting: None,
        reflection_probe: None,
        lightmap: None,
        decal: None,
        debug_draw: None,
        gpu_particle_emitter: None,
        gpu_particle_state: None,
        instance_set: None,
        instance_burst: None,
        vat_crowd: None,
        procedural_mesh: None,
        terrain: None,
        mesh_id: None,
        mesh_node: None,
        mesh_lod: None,
        lod: None,
        camera2d: None,
        skin: None,
        morph_weights: None,
        sprite: None,
        tilemap: None,
        sprite_skin: None,
        render_pipeline: Some(Box::new(
            engine_model::RenderPipeline::parse_value(serde_json::json!({
                "hdr": "off",
                "msaa": 4,
                "environment": {
                    "light_direction": [0.45, 0.85, 0.25],
                    "light_color": [2.4, 2.3, 2.2],
                    "ambient": [0.16, 0.18, 0.2],
                    "fog_density": 0.0,
                    "shadows": true,
                    "shadow": {
                        "bounds": { "center": [0.0, 0.0, 0.0], "radius": 14.0 },
                        "map_size": 512,
                        "snap": true,
                        "cascades": 2,
                        "cascade_split": 0.4,
                        "cascade_blend": 0.1
                    }
                },
                "views": []
            }))
            .unwrap(),
        )),
        view_texture: None,
        pixel_snap: None,
        dither_fade: None,
    });

    // 4 instances of each of the 3 mega-buffer meshes (12 total, all <512!)
    for (m, mesh_id) in mesh_ids.iter().enumerate() {
        for k in 0..4usize {
            let idx = 10 + m * 4 + k;
            let pos = [(k as f32 - 1.5) * 2.0, 0.6, (m as f32 - 1.0) * 2.2];
            entities.push(RenderEntity {
                id: format!("e5a30000-0000-4000-8000-{idx:012}"),
                label: format!("MdiBox {m}_{k}"),
                kind: "mesh".into(),
                role: "decoration".into(),
                active: true,
                color: [1.0, 1.0, 1.0],
                roughness: 0.55,
                metallic: 0.08,
                material_override: false,
                translation: pos,
                rotation: [0.0, 0.0, 0.0, 1.0],
                scale: [0.85, 1.2, 0.85],
                world_matrix: Some(
                    Mat4::from_scale_rotation_translation(
                        Vec3::new(0.85, 1.2, 0.85),
                        glam::Quat::IDENTITY,
                        Vec3::from_array(pos),
                    )
                    .to_cols_array_2d(),
                ),
                color_texture: None,
                material_features: Some(Box::new(engine_model::MaterialFeatures::default())),
                surface: None,
                light: None,
                light2d: None,
                light2d_environment: None,
                light2d_occluder: None,
                light2d_receiver: None,
                environment_lighting: None,
                reflection_probe: None,
                lightmap: None,
                decal: None,
                debug_draw: None,
                gpu_particle_emitter: None,
                gpu_particle_state: None,
                instance_set: None,
                instance_burst: None,
                vat_crowd: None,
                procedural_mesh: None,
                terrain: None,
                mesh_id: Some(mesh_id.clone()),
                mesh_node: None,
                mesh_lod: None,
                lod: None,
                camera2d: None,
                skin: None,
                morph_weights: None,
                sprite: None,
                tilemap: None,
                sprite_skin: None,
                render_pipeline: None,
                view_texture: None,
                pixel_snap: None,
                dither_fade: None,
            });
        }
    }

    pollster::block_on(renderer.prepare_scene_render_pipeline(&entities).unwrap()).unwrap();
    if let Some(culler) = renderer.gpu_cull.as_mut() {
        culler.join_small_shadows = true;
    }
    for _ in 0..3 {
        renderer.draw_entities(&entities, &[]).unwrap();
    }
    let _frame = renderer.capture_rgba().unwrap();

    let caps: serde_json::Value = serde_json::from_str(&renderer.capabilities_json()).unwrap();
    if caps["render_pipeline"]["msaa_x4_supported"]
        .as_bool()
        .unwrap()
    {
        assert_eq!(caps["render_pipeline"]["msaa_samples"], 4);
    }
    if caps["hi_z_occlusion"]["supported"].as_bool().unwrap() {
        assert_eq!(
            caps["hi_z_occlusion"]["pyramid_ready"], true,
            "MSAA 4x must feed Hi-Z pyramid instead of invalidating every frame"
        );
        assert!(
            caps["hi_z_occlusion"]["frames_built"].as_u64().unwrap() >= 2,
            "expected hi_z frames_built >= 2 under MSAA 4x, got {}",
            caps["hi_z_occlusion"]["frames_built"]
        );
    }
    if caps["culling"]["multi_draw_indirect_active"]
        .as_bool()
        .unwrap()
    {
        assert!(
            caps["culling"]["shadow_mdi_draw_calls"].as_u64().unwrap() >= 1,
            "shadow mega-buffer <512 meshes must coalesce into shadow MDI draw calls, got {}",
            caps["culling"]["shadow_mdi_draw_calls"]
        );
        assert!(
            caps["culling"]["shadow_mdi_coalesced_draws"]
                .as_u64()
                .unwrap()
                >= 3,
            "all 3 <512-instance shadow mega-buffer batches must coalesce into shadow 1-MDI, got {}",
            caps["culling"]["shadow_mdi_coalesced_draws"]
        );
    }
    assert!(
        renderer.fault.lock().unwrap().is_none(),
        "MSAA 4x Hi-Z + shadow mega-buffer 1-MDI must incur zero GPU validation faults"
    );
}

#[cfg(not(target_arch = "wasm32"))]
fn make_high_poly_sphere_pack_asset(
    name: &str,
    radius: f32,
    stacks: usize,
    slices: usize,
) -> engine_assets::moldpack::PackAsset {
    use engine_assets::moldpack::{PackAsset, PackMaterial, PackMesh, PackSubMesh};
    let mut positions = Vec::new();
    let mut normals = Vec::new();
    let mut uvs = Vec::new();
    let mut indices = Vec::new();
    for stack in 0..=stacks {
        let v = stack as f32 / stacks as f32;
        let phi = v * std::f32::consts::PI;
        let (sin_p, cos_p) = (phi.sin(), phi.cos());
        for slice in 0..=slices {
            let u = slice as f32 / slices as f32;
            let theta = u * std::f32::consts::TAU;
            let (sin_t, cos_t) = (theta.sin(), theta.cos());
            let nx = sin_p * cos_t;
            let ny = cos_p;
            let nz = sin_p * sin_t;
            positions.push([nx * radius, ny * radius, nz * radius]);
            normals.push([nx, ny, nz]);
            uvs.push([u, v]);
        }
    }
    let stride = slices + 1;
    for stack in 0..stacks {
        for slice in 0..slices {
            let a = (stack * stride + slice) as u32;
            let b = ((stack + 1) * stride + slice) as u32;
            let c = ((stack + 1) * stride + slice + 1) as u32;
            let d = (stack * stride + slice + 1) as u32;
            if stack > 0 {
                indices.extend_from_slice(&[a, d, b]);
            }
            if stack + 1 < stacks {
                indices.extend_from_slice(&[b, d, c]);
            }
        }
    }
    let vcount = positions.len();
    let icount = indices.len() as u32;
    PackAsset {
        name: name.into(),
        materials: vec![PackMaterial {
            name: Some("sphere_mat".into()),
            base_color: [0.78, 0.42, 0.28, 1.0],
            metallic: 0.15,
            roughness: 0.45,
            ..PackMaterial::default()
        }],
        textures: Vec::new(),
        lods: vec![PackMesh {
            name: format!("{name}_mesh"),
            lod_level: 0,
            positions,
            normals,
            uvs,
            tangents: vec![[1.0, 0.0, 0.0, 1.0]; vcount],
            colors: Vec::new(),
            indices,
            submeshes: vec![PackSubMesh {
                material_index: 0,
                material_slot: 0,
                index_offset: 0,
                index_count: icount,
            }],
            bounds: ([-radius, -radius, -radius], [radius, radius, radius]),
            max_distance_error: 0.0,
            max_normal_error_deg: 0.0,
        }],
        colliders: Vec::new(),
        skin: None,
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn persistent_object_table_4b_object_id_cull_matches_direct_with_hidden_dynamic_and_multi_mesh_mdi()
{
    let Ok(mut renderer) = pollster::block_on(SceneRenderer::create_native_offscreen([128, 128]))
    else {
        return;
    };
    renderer.set_grid(false);
    renderer.set_gizmos(false);
    renderer.set_hi_z_occlusion_enabled(false);

    let mesh_ids: Vec<String> = (0..3u64).map(|i| format!("{:064x}", 0xD600 + i)).collect();
    for (i, id) in mesh_ids.iter().enumerate() {
        let asset = make_test_lod_pack_asset(
            &format!("obj_table_mesh_{i}"),
            0.4 + 0.1 * i as f32,
            0.9 + 0.25 * i as f32,
            i == 2,
        );
        renderer.import_moldpack_asset(id, &asset, 0, &[]).unwrap();
    }

    let make_ent = |idx: usize,
                    mesh_id: &str,
                    role: &str,
                    active: bool,
                    pos: [f32; 3],
                    color: [f32; 3]|
     -> RenderEntity {
        RenderEntity {
            id: format!("e6c00000-0000-4000-8000-{idx:012}"),
            label: format!("ObjTableEnt {idx}"),
            kind: "mesh".into(),
            role: role.into(),
            active,
            color,
            roughness: 0.5,
            metallic: 0.1,
            material_override: true,
            translation: pos,
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: [1.0, 1.0, 1.0],
            world_matrix: Some(Mat4::from_translation(Vec3::from_array(pos)).to_cols_array_2d()),
            color_texture: None,
            material_features: Some(Box::new(engine_model::MaterialFeatures::default())),
            surface: None,
            light: None,
            light2d: None,
            light2d_environment: None,
            light2d_occluder: None,
            light2d_receiver: None,
            environment_lighting: None,
            reflection_probe: None,
            lightmap: None,
            decal: None,
            debug_draw: None,
            gpu_particle_emitter: None,
            gpu_particle_state: None,
            instance_set: None,
            instance_burst: None,
            vat_crowd: None,
            procedural_mesh: None,
            terrain: None,
            mesh_id: Some(mesh_id.into()),
            mesh_node: None,
            mesh_lod: None,
            lod: None,
            camera2d: None,
            skin: None,
            morph_weights: None,
            sprite: None,
            tilemap: None,
            sprite_skin: None,
            render_pipeline: None,
            view_texture: None,
            pixel_snap: None,
            dither_fade: None,
        }
    };

    let mut entities = Vec::new();
    // 18 in-frustum static meshes across 3 distinct MegaBuffer geometries.
    for i in 0..18usize {
        let x = (i % 6) as f32 * 1.6 - 4.0;
        let z = (i / 6) as f32 * 1.8 - 1.8;
        entities.push(make_ent(
            i,
            &mesh_ids[i % 3],
            "decoration",
            true,
            [x, 0.0, z],
            [
                0.3 + 0.25 * (i % 3) as f32,
                0.55,
                0.85 - 0.2 * (i % 3) as f32,
            ],
        ));
    }
    // 6 far off-frustum static meshes (culled by flat compute pass).
    for i in 0..6usize {
        entities.push(make_ent(
            100 + i,
            &mesh_ids[i % 3],
            "decoration",
            true,
            [40.0 + i as f32 * 2.0, 0.0, 40.0],
            [0.9, 0.2, 0.2],
        ));
    }
    // 3 hidden (active = false) static entities right in front of the camera (must render 0 pixels).
    for (i, mesh_id) in mesh_ids.iter().enumerate() {
        entities.push(make_ent(
            200 + i,
            mesh_id,
            "decoration",
            false,
            [(i as f32 - 1.0) * 1.1, 0.8, 3.0],
            [1.0, 0.0, 1.0],
        ));
    }
    // 6 dynamic moving actors.
    let dyn_start = entities.len();
    for i in 0..6usize {
        entities.push(make_ent(
            300 + i,
            &mesh_ids[i % 3],
            "actor",
            true,
            [(i as f32 - 2.5) * 1.4, 0.3, 1.6],
            [0.95, 0.72, 0.25],
        ));
    }

    let cam = |yaw: f32| {
        serde_json::json!({
            "projection": "perspective",
            "target": [0.0, 0.4, 0.0],
            "yaw": yaw,
            "pitch": 0.38,
            "distance": 13.0,
            "ortho_height": 10.0,
            "fov_y": 0.75,
            "near": 0.1,
            "far": 80.0
        })
        .to_string()
    };

    for step in 0..3usize {
        let yaw = 0.25 + step as f32 * 0.55;
        renderer.set_camera(&cam(yaw)).unwrap();
        // Move dynamic actors and toggle one static prop inactive in-place on step 1.
        for j in 0..6usize {
            let e = &mut entities[dyn_start + j];
            let pos = [
                (j as f32 - 2.5) * 1.4 + step as f32 * 0.35,
                0.3 + step as f32 * 0.2,
                1.6 - step as f32 * 0.4,
            ];
            e.translation = pos;
            e.world_matrix = Some(Mat4::from_translation(Vec3::from_array(pos)).to_cols_array_2d());
        }
        entities[0].active = step != 1;

        renderer.set_gpu_culling_enabled(false);
        renderer.draw_entities(&entities, &[]).unwrap();
        let direct_sha = renderer.capture_rgba().unwrap().pixel_sha256();

        renderer.set_gpu_culling_enabled(true);
        renderer.draw_entities(&entities, &[]).unwrap();
        let gpu_sha = renderer.capture_rgba().unwrap().pixel_sha256();
        assert_eq!(
            gpu_sha, direct_sha,
            "persistent ObjectTable + 4B object_id flat cull must match direct rendering bit-for-bit on step={step}"
        );
    }

    if renderer.gpu_culling_supported() {
        let caps: serde_json::Value = serde_json::from_str(&renderer.capabilities_json()).unwrap();
        assert!(
            caps["culling"]["gpu_cull_dispatches"].as_u64().unwrap() >= 3,
            "flat object cull must have dispatched across all steps"
        );
        let id_bytes = caps["culling"]["visible_object_id_bytes_allocated"]
            .as_u64()
            .unwrap();
        assert!(
            id_bytes > 0 && id_bytes.is_multiple_of(4),
            "visible_object_ids buffer must allocate 4-byte u32 object IDs"
        );
        if renderer.multi_draw_indirect_supported() {
            assert!(
                caps["culling"]["mdi_coalesced_draws"].as_u64().unwrap() >= 1,
                "multi-mesh MegaBuffer batches must coalesce into MDI calls"
            );
        }
    }
    assert!(renderer.fault.lock().unwrap().is_none());
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn mega_buffer_64_tri_meshlet_gpu_normal_cone_and_frustum_culling_matches_whole_mesh_and_culls_backfaces()
 {
    let Ok(mut renderer) = pollster::block_on(SceneRenderer::create_native_offscreen([128, 128]))
    else {
        return;
    };
    renderer.set_grid(false);
    renderer.set_gizmos(false);
    renderer.set_hi_z_occlusion_enabled(false);

    // 24x32 UV sphere = 1,472 triangles (>= 512) -> 23 64-tri meshlets in GeometryMegaBuffer!
    let sphere_id = format!("{:064x}", 0xD700_u64);
    let sphere_asset = make_high_poly_sphere_pack_asset("high_poly_sphere", 1.8, 24, 32);
    assert!(sphere_asset.lods[0].indices.len() / 3 >= crate::mega_buffer::MESHLET_MIN_TRIANGLES);
    renderer
        .import_moldpack_asset(&sphere_id, &sphere_asset, 0, &[])
        .unwrap();

    let make_sphere_ent = |idx: usize, pos: [f32; 3]| -> RenderEntity {
        RenderEntity {
            id: format!("e6d00000-0000-4000-8000-{idx:012}"),
            label: format!("HighPolySphere {idx}"),
            kind: "mesh".into(),
            role: "decoration".into(),
            active: true,
            color: [0.85, 0.45, 0.3],
            roughness: 0.45,
            metallic: 0.15,
            material_override: false,
            translation: pos,
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: [1.0, 1.0, 1.0],
            world_matrix: Some(Mat4::from_translation(Vec3::from_array(pos)).to_cols_array_2d()),
            color_texture: None,
            material_features: Some(Box::new(engine_model::MaterialFeatures::default())),
            surface: None,
            light: None,
            light2d: None,
            light2d_environment: None,
            light2d_occluder: None,
            light2d_receiver: None,
            environment_lighting: None,
            reflection_probe: None,
            lightmap: None,
            decal: None,
            debug_draw: None,
            gpu_particle_emitter: None,
            gpu_particle_state: None,
            instance_set: None,
            instance_burst: None,
            vat_crowd: None,
            procedural_mesh: None,
            terrain: None,
            mesh_id: Some(sphere_id.clone()),
            mesh_node: None,
            mesh_lod: None,
            lod: None,
            camera2d: None,
            skin: None,
            morph_weights: None,
            sprite: None,
            tilemap: None,
            sprite_skin: None,
            render_pipeline: None,
            view_texture: None,
            pixel_snap: None,
            dither_fade: None,
        }
    };

    // Instance 0: centered in camera frustum (front half visible, back half normal-cone culled).
    // Instance 1: far behind/outside frustum (100% frustum-culled across all meshlets).
    let entities = vec![
        make_sphere_ent(1, [0.0, 0.0, 0.0]),
        make_sphere_ent(2, [45.0, 0.0, 45.0]),
    ];

    let cam = |yaw: f32| {
        serde_json::json!({
            "projection": "perspective",
            "target": [0.0, 0.0, 0.0],
            "yaw": yaw,
            "pitch": 0.25,
            "distance": 6.5,
            "ortho_height": 6.0,
            "fov_y": 0.75,
            "near": 0.1,
            "far": 40.0
        })
        .to_string()
    };

    if let Some(culler) = renderer.gpu_cull.as_mut() {
        culler.meshlet_cull_enabled = true;
    }
    for yaw in [0.0_f32, 1.2, 2.5] {
        renderer.set_camera(&cam(yaw)).unwrap();
        renderer.set_depth_prepass_enabled(yaw > 2.0);

        // Whole-mesh direct baseline.
        renderer.set_gpu_culling_enabled(false);
        renderer.draw_entities(&entities, &[]).unwrap();
        let whole_mesh_sha = renderer.capture_rgba().unwrap().pixel_sha256();

        // 64-tri MegaBuffer meshlet GPU normal-cone + frustum culling.
        renderer.set_gpu_culling_enabled(true);
        renderer.draw_entities(&entities, &[]).unwrap();
        let meshlet_sha = renderer.capture_rgba().unwrap().pixel_sha256();
        assert_eq!(
            meshlet_sha, whole_mesh_sha,
            "64-tri meshlet GPU normal-cone/frustum culling must render pixel-identical to whole-mesh draw at yaw={yaw}"
        );
    }

    if renderer.gpu_culling_supported() && renderer.mega_buffer.is_enabled() {
        let caps: serde_json::Value = serde_json::from_str(&renderer.capabilities_json()).unwrap();
        let total_meshlets = caps["culling"]["mega_buffer_meshlets"].as_u64().unwrap();
        let total_tasks = caps["culling"]["meshlet_last_view_tasks"].as_u64().unwrap();
        assert!(
            total_meshlets >= 20,
            "expected >= 20 64-tri meshlets for 1,472-tri sphere, got {total_meshlets}"
        );
        assert_eq!(
            caps["culling"]["mega_buffer_meshlet_meshes"]
                .as_u64()
                .unwrap(),
            1
        );
        assert!(
            caps["culling"]["meshlet_cull_dispatches"].as_u64().unwrap() >= 3,
            "expected meshlet compute cull to dispatch on each camera angle"
        );
        assert_eq!(
            total_tasks,
            total_meshlets * 2,
            "2 sphere instances must submit 2 * total_meshlets tasks"
        );

        // Read back the GPU atomic draw count from `meshlet_draw_counts` to PROVE that
        // backfacing + off-frustum meshlets were actually culled on the GPU!
        let culler = renderer.gpu_cull.as_ref().unwrap();
        let readback = renderer.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Meshlet draw count readback"),
            size: 4,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut enc = renderer
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("Meshlet count readback copy"),
            });
        enc.copy_buffer_to_buffer(culler.meshlet_draw_counts(), 0, &readback, 0, 4);
        renderer.queue.submit(Some(enc.finish()));
        let slice = readback.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |res| {
            let _ = tx.send(res);
        });
        let _ = renderer.device.poll(wgpu::PollType::wait_indefinitely());
        rx.recv().unwrap().unwrap();
        let mapped = slice.get_mapped_range().expect("mapped meshlet draw count");
        let visible_meshlets = u32::from_le_bytes(mapped[..4].try_into().expect("4 bytes"));
        drop(mapped);
        readback.unmap();
        assert!(
            visible_meshlets > 0 && u64::from(visible_meshlets) < total_meshlets,
            "expected GPU normal-cone + frustum cull to emit strictly fewer than 1 sphere's meshlets ({total_meshlets}) out of {total_tasks} tasks (2 spheres), got {visible_meshlets}"
        );
    }
    assert!(renderer.fault.lock().unwrap().is_none());
}

/// Box in batch `group`: the emissive value keeps the groups in separate batches. A
/// `"decoration"` starts in the static tier, an `"actor"` in the dynamic tier.
#[cfg(not(target_arch = "wasm32"))]
fn grouped_box(role: &str, group: usize, idx: usize, pos: [f32; 3]) -> RenderEntity {
    serde_json::from_value(serde_json::json!({
        "id": format!("{role}-{group}-{idx}"),
        "label": format!("{role} {group}/{idx}"),
        "kind": "box",
        "role": role,
        "active": true,
        "color": [0.3 + 0.2 * group as f32, 0.7, 0.4],
        "roughness": 0.6,
        "metallic": 0.0,
        "translation": pos,
        "rotation": [0.0, 0.0, 0.0, 1.0],
        "scale": [0.8, 0.8, 0.8],
        "material_features": { "emissive": [0.02 * group as f32, 0.0, 0.0] },
    }))
    .unwrap()
}

/// Draws the same rows through the retained scene and through a renderer without any retained
/// or shadow cache, and requires the same pixels.
#[cfg(not(target_arch = "wasm32"))]
struct RetainedParity {
    retained: SceneRenderer,
    reference: SceneRenderer,
}

#[cfg(not(target_arch = "wasm32"))]
impl RetainedParity {
    fn new(gpu_culling: bool) -> Option<Self> {
        let [retained, reference] = [true, false].map(|retained| {
            let mut r =
                pollster::block_on(SceneRenderer::create_native_offscreen([128, 128])).ok()?;
            r.set_grid(false);
            r.set_gizmos(false);
            r.set_retained_scene_enabled(retained);
            r.set_shadow_cache_enabled(retained);
            r.set_gpu_culling_enabled(gpu_culling);
            Some(r)
        });
        let mut pair = Self {
            retained: retained?,
            reference: reference?,
        };
        pair.look_at([0.0, 0.0, 0.0]);
        Some(pair)
    }

    fn look_at(&mut self, target: [f32; 3]) {
        let camera = serde_json::json!({
            "projection": "perspective",
            "target": target,
            "yaw": 0.4,
            "pitch": 0.6,
            "distance": 12.0,
            "ortho_height": 10.0,
            "fov_y": 0.8,
            "near": 0.1,
            "far": 80.0
        })
        .to_string();
        self.retained.set_camera(&camera).unwrap();
        self.reference.set_camera(&camera).unwrap();
    }

    /// The draw call of the mobile player: whole rows, no epoch and no dirty list.
    fn draw(&mut self, step: &str, entities: &[RenderEntity]) {
        let [a, b] = [&mut self.retained, &mut self.reference].map(|r| {
            pollster::block_on(r.prepare_scene_render_pipeline(entities).unwrap()).unwrap();
            r.draw_entities_with_trails(entities, &[], &[]).unwrap();
            r.capture_rgba().unwrap()
        });
        assert_eq!(max_channel_diff(&a.rgba, &b.rgba).1, 0, "{step}: pixels");
        assert_eq!(
            self.retained.retained_scene_stats().full_rebuilds,
            1,
            "{step}: must stay on the in-place path"
        );
    }

    /// One explicit delta frame that only moves `entity`; nothing is drawn yet.
    fn move_explicit(&mut self, entity: &RenderEntity) {
        self.retained.begin_retained_delta(1);
        let world = entity_matrix(entity).to_cols_array_2d();
        assert!(
            self.retained
                .update_retained_transform(crate::entity_id_key(&entity.id), world)
        );
    }

    fn draw_explicit(&mut self, step: &str, entities: &[RenderEntity]) {
        self.retained.draw_retained_scene(&[], &[]).unwrap();
        self.reference.draw_entities(entities, &[]).unwrap();
        let [a, b] = [&mut self.retained, &mut self.reference].map(|r| r.capture_rgba().unwrap());
        assert_eq!(max_channel_diff(&a.rgba, &b.rgba).1, 0, "{step}: pixels");
    }

    fn static_rebuilds(&self) -> (u64, u64) {
        let bvh = &self.retained.scene_bvh;
        (bvh.static_batch_rebuilds(), bvh.static_instance_rebuilds())
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn retained_static_bvh_follows_hide_show_and_first_move_of_still_entities() {
    for gpu_culling in [true, false] {
        // Group 0 is hidden and shown, group 1 never changes. The actor gives group 0 a dynamic
        // batch from the start, so a first move does not change the number of batches.
        let mut entities = vec![
            grouped_box("decoration", 0, 0, [-2.0, 0.0, 0.0]),
            grouped_box("decoration", 0, 1, [-1.0, 0.0, 1.5]),
            grouped_box("decoration", 0, 2, [0.0, 0.0, 0.0]),
            grouped_box("decoration", 1, 0, [2.0, 0.0, 0.0]),
            grouped_box("decoration", 1, 1, [2.0, 0.0, 2.0]),
            grouped_box("actor", 0, 0, [0.0, 0.0, 3.0]),
        ];
        let Some(mut pair) = RetainedParity::new(gpu_culling) else {
            return;
        };
        pair.draw("first frame", &entities);

        for e in &mut entities[..3] {
            e.active = false;
        }
        pair.draw("whole batch hidden", &entities);
        for e in &mut entities[..3] {
            e.active = true;
        }
        pair.draw("whole batch shown", &entities);

        // The last instance of the batch is the only visible one. Its first move takes it out
        // of the static batch, which keeps two hidden instances and has no bounds any more.
        entities[0].active = false;
        entities[1].active = false;
        pair.draw("all but the last hidden", &entities);
        entities[2].translation = [0.0, 0.0, -2.0];
        pair.draw("last visible instance moved", &entities);
        entities[0].active = true;
        entities[1].active = true;
        pair.draw("rest of the batch shown again", &entities);

        let rebuilds = pair.static_rebuilds();
        pair.draw("unchanged", &entities);
        entities[2].translation = [0.0, 0.0, -1.5];
        pair.draw("only a dynamic entity moved", &entities);
        assert_eq!(
            pair.static_rebuilds(),
            rebuilds,
            "still data did not change, so the static trees must be kept"
        );
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn retained_static_bvh_drops_the_last_instance_of_a_batch_when_it_starts_to_move() {
    for gpu_culling in [true, false] {
        // One batch with its own instance tree that is only partly inside the view.
        let mut entities: Vec<_> = (0..24)
            .map(|i| grouped_box("decoration", 0, i, [(i as f32 - 23.0) * 1.2, 0.0, 0.0]))
            .collect();
        entities.push(grouped_box("actor", 0, 0, [0.0, 0.0, 3.0]));
        let Some(mut pair) = RetainedParity::new(gpu_culling) else {
            return;
        };
        pair.draw("first frame", &entities);
        entities[23].translation = [1.5, 0.0, 2.0];
        pair.draw("last instance moved", &entities);
    }
}

/// Instance set of four boxes in a row at `x`: its table id, table bytes and entity.
#[cfg(not(target_arch = "wasm32"))]
fn box_set(mesh: &str, x: f32, shadows: &str) -> (String, Vec<u8>, RenderEntity) {
    use engine_model::instances::{InstanceRecord, InstanceTable};
    use sha2::Digest;
    let records: Vec<_> = (0..4)
        .map(|i| InstanceRecord {
            position: [x, 0.0, i as f32 * 1.2 - 2.0],
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: 0.8,
            palette_row: 0,
            reveal_key: 0,
        })
        .collect();
    let bytes = InstanceTable {
        min: records[0].position,
        max: records[3].position,
        records,
    }
    .encode()
    .unwrap();
    let table = format!("{:x}", sha2::Sha256::digest(&bytes));
    let mut entity = grouped_box("prop", 2, 0, [0.0; 3]);
    entity.id = format!("set at {x}");
    entity.scale = [1.0; 3];
    entity.instance_set = Some(
        serde_json::from_value(serde_json::json!({
            "table": table, "mesh": mesh, "mesh_node": 0, "visible": [0, 4], "shadows": shadows
        }))
        .unwrap(),
    );
    (table, bytes, entity)
}

/// Instance sets are drawn next to the retained scene: their batches follow its batches, come
/// and go with the camera and with their visible range, and move no retained revision.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn retained_static_bvh_follows_instance_sets_that_come_and_go() {
    let mesh = format!("{:064x}", 0xE820_u64);
    let pack = phase5a_test_static_box_pack("set_box", [0.8, 0.5, 0.2, 1.0]);
    let sets = [-1.5, 0.5, 40.0].map(|x| box_set(&mesh, x, "none"));
    for gpu_culling in [true, false] {
        let mut entities = vec![grouped_box("decoration", 0, 0, [2.5, 0.0, 0.0])];
        entities.extend(sets.iter().map(|(_, _, entity)| entity.clone()));
        // A burst with nothing alive is a batch without bounds, after the sets.
        let mut burst = grouped_box("prop", 2, 9, [0.0; 3]);
        burst.instance_burst = Some(
            serde_json::from_value(serde_json::json!({
                "mesh": mesh, "mesh_node": 0, "max_live": 8, "bursts": [],
                "surface": { "kind": "plane", "center": [0.0, 0.0, 0.0] }
            }))
            .unwrap(),
        );
        entities.push(burst);
        let Some(mut pair) = RetainedParity::new(gpu_culling) else {
            return;
        };
        for r in [&mut pair.retained, &mut pair.reference] {
            r.shadows = false;
            r.import_moldpack_asset(&mesh, &pack, 0, &[]).unwrap();
            for (table, bytes, _) in &sets {
                r.import_instance_table(table, bytes).unwrap();
            }
        }
        for (step, target, visible) in [
            ("two sets in view", 0.0, [4, 4, 4]),
            ("one other set in view", 40.0, [4, 4, 4]),
            ("two sets in view again", 0.0, [4, 4, 4]),
            ("second set empty", 0.0, [4, 0, 4]),
            ("first set empty, second shown", 0.0, [0, 4, 4]),
            ("both sets shown again", 0.0, [2, 3, 4]),
        ] {
            pair.look_at([target, 0.0, 0.0]);
            for (entity, count) in entities[1..4].iter_mut().zip(visible) {
                entity.instance_set.as_mut().unwrap().visible = [0, count];
            }
            pair.draw(step, &entities);
        }
        let rebuilds = pair.static_rebuilds();
        pair.draw("unchanged", &entities);
        assert_eq!(pair.static_rebuilds(), rebuilds);
    }
}

/// A wide ground box with `role`, and a spot light that shines straight down on the origin.
#[cfg(not(target_arch = "wasm32"))]
fn lit_ground(role: &str) -> [RenderEntity; 2] {
    let mut ground = grouped_box(role, 1, 0, [0.0, -1.0, 0.0]);
    ground.scale = [30.0, 0.2, 30.0];
    let mut spot = grouped_box("decoration", 1, 1, [0.0, 6.0, 0.0]);
    spot.kind = "empty".into();
    let half = std::f32::consts::FRAC_1_SQRT_2;
    spot.rotation = [-half, 0.0, 0.0, half];
    spot.light = Some(
        serde_json::from_value(serde_json::json!({
            "kind": "spot", "color": [1.0, 0.9, 0.75], "intensity": 120.0, "range": 10.0,
            "inner_cone": 0.3, "outer_cone": 0.5, "cast_shadows": true
        }))
        .unwrap(),
    );
    [ground, spot]
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn cached_shadow_follows_an_instance_set_that_grows_while_a_still_entity_starts_to_move() {
    let mesh = format!("{:064x}", 0xE821_u64);
    let pack = phase5a_test_static_box_pack("shadow_box", [0.8, 0.5, 0.2, 1.0]);
    let (table, bytes, set) = box_set(&mesh, 0.0, "cast");
    let Some(mut pair) = RetainedParity::new(true) else {
        return;
    };
    // Both renderers use the retained scene here; only the shadow cache differs.
    pair.reference.set_retained_scene_enabled(true);
    for r in [&mut pair.retained, &mut pair.reference] {
        r.import_moldpack_asset(&mesh, &pack, 0, &[]).unwrap();
        r.import_instance_table(&table, &bytes).unwrap();
    }
    let [ground, spot] = lit_ground("decoration");
    // The two boxes are outside the light, and the first one is not the last of its batch.
    let mut entities = vec![
        grouped_box("decoration", 0, 0, [-12.0, 0.0, 0.0]),
        grouped_box("decoration", 0, 1, [-12.0, 0.0, 2.0]),
        ground,
        spot,
        set,
    ];
    entities[4].instance_set.as_mut().unwrap().visible = [0, 1];
    pair.draw("first frame", &entities);
    entities[4].instance_set.as_mut().unwrap().visible = [0, 4];
    entities[0].translation = [-12.0, 0.0, -2.0];
    pair.draw("set grown and a still entity moved", &entities);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn cached_shadow_of_a_moved_still_entity_stays_gone_when_another_starts_to_move() {
    // The first move puts the last box of the batch in the place of the first one, so box 3 is
    // then no longer the last instance and box 2 is.
    for (second, name) in [(2, "last instance"), (1, "not the last instance")] {
        for gpu_culling in [true, false] {
            let Some(mut pair) = RetainedParity::new(gpu_culling) else {
                return;
            };
            // Box 0 is the only still caster in the light; the ground is in the dynamic tier.
            let mut entities: Vec<_> = [[0.0, 0.0], [-12.0, 0.0], [-12.0, 2.0], [-12.0, 4.0]]
                .into_iter()
                .enumerate()
                .map(|(i, [x, z])| grouped_box("decoration", 0, i, [x, 0.0, z]))
                .collect();
            entities.push(grouped_box("actor", 0, 0, [-12.0, 0.0, -4.0]));
            entities.extend(lit_ground("actor"));
            pair.draw("first frame", &entities);
            entities[0].translation = [1.0, 0.0, 0.0];
            pair.draw("box in the light moved", &entities);
            entities[0].translation = [1.5, 0.0, 0.5];
            entities[second].translation[0] = -13.0;
            pair.draw(
                &format!("{name} outside the light moved, GPU culling {gpu_culling}"),
                &entities,
            );
        }
    }
}

/// A frame can be synced and then skipped before it is drawn, as with an outdated or occluded
/// surface. The first moves of that frame still count for the next frame that is drawn.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn cached_shadow_of_a_moved_still_entity_stays_gone_after_a_skipped_frame() {
    // Place of the two moved boxes in their batches of two.
    for (place, name) in [(1, "last instances"), (0, "not the last instances")] {
        for explicit in [false, true] {
            for gpu_culling in [true, false] {
                let Some(mut pair) = RetainedParity::new(gpu_culling) else {
                    return;
                };
                // The first moved box is the only still caster in the light.
                let mut entities: Vec<_> = [(0, 0), (0, 1), (2, 0), (2, 1)]
                    .map(|(group, i)| {
                        grouped_box("decoration", group, i, [-12.0, 0.0, 2.0 * i as f32])
                    })
                    .into();
                entities[place].translation = [0.0; 3];
                entities.push(grouped_box("actor", 0, 0, [-12.0, 0.0, -4.0]));
                entities.push(grouped_box("actor", 2, 0, [-12.0, 0.0, -6.0]));
                entities.extend(lit_ground("actor"));
                let step = format!("{name}, explicit {explicit}, GPU culling {gpu_culling}");
                if explicit {
                    pair.retained.begin_retained_delta(1);
                    for e in &entities {
                        let key = crate::entity_id_key(&e.id);
                        let still = e.role == "decoration";
                        pair.retained.upsert_retained_entity(key, e, still).unwrap();
                    }
                    pair.draw_explicit(&format!("first frame, {step}"), &entities);
                } else {
                    pair.draw(&format!("first frame, {step}"), &entities);
                }

                entities[place].translation = [1.0, 0.0, 0.0];
                if explicit {
                    pair.move_explicit(&entities[place]);
                } else {
                    pair.retained
                        .sync_retained_scene(0, &entities, None)
                        .unwrap();
                }

                entities[2 + place].translation[0] = -13.0;
                if explicit {
                    pair.move_explicit(&entities[2 + place]);
                    pair.draw_explicit(&step, &entities);
                } else {
                    pair.draw(&step, &entities);
                }
            }
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn retained_entity_shown_while_the_camera_looks_away_is_drawn_when_it_looks_back() {
    let Some(mut pair) = RetainedParity::new(true) else {
        return;
    };
    pair.retained.shadows = false;
    pair.reference.shadows = false;
    let mut entities: Vec<_> = (0..600)
        .map(|i| {
            let (x, z) = ((i % 30) as f32 - 15.0, (i / 30) as f32 - 10.0);
            grouped_box("decoration", 0, i, [x * 1.2 + 100.0, 0.0, z * 1.2])
        })
        .collect();
    let middle: Vec<_> = (0..600).filter(|i| (12..18).contains(&(i % 30))).collect();
    // Away from the world origin, where a hidden instance keeps its empty bounds.
    pair.look_at([100.0, 0.0, 0.0]);
    pair.draw("first frame", &entities);
    for &i in &middle {
        entities[i].active = false;
    }
    pair.draw("middle hidden in view", &entities);
    for &i in &middle {
        entities[i].active = true;
    }
    pair.look_at([500.0, 0.0, 0.0]);
    pair.draw("middle shown out of view", &entities);
    pair.look_at([100.0, 0.0, 0.0]);
    pair.draw("middle back in view", &entities);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn hidden_moving_entity_keeps_its_own_instance_when_another_starts_to_move() {
    let Some(mut pair) = RetainedParity::new(false) else {
        return;
    };
    let mut entities = vec![
        grouped_box("decoration", 0, 0, [-2.0, 0.0, 0.0]),
        grouped_box("decoration", 0, 1, [2.0, 0.0, 0.0]),
        grouped_box("actor", 0, 0, [0.0, 0.0, 2.0]),
        grouped_box("actor", 0, 1, [0.0, 0.0, -2.0]),
    ];
    pair.draw("first frame", &entities);
    entities[2].active = false;
    pair.draw("actor hidden", &entities);
    entities[0].translation = [-2.0, 0.0, 1.0];
    pair.draw("still entity starts to move", &entities);
    entities[2].active = true;
    pair.draw("actor shown again", &entities);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn explicitly_hidden_still_entity_keeps_its_own_instance_when_another_is_added() {
    let Some(mut pair) = RetainedParity::new(false) else {
        return;
    };
    let mut entities = vec![
        grouped_box("decoration", 0, 0, [-2.0, 0.0, 0.0]),
        grouped_box("decoration", 0, 1, [2.0, 0.0, 0.0]),
    ];
    let mut draw = |step: &str, entities: &[RenderEntity]| {
        pair.retained.begin_retained_delta(1);
        for e in entities {
            pair.retained
                .upsert_retained_entity(crate::entity_id_key(&e.id), e, true)
                .unwrap();
        }
        pair.draw_explicit(step, entities);
    };
    draw("first frame", &entities);
    entities[0].active = false;
    draw("one hidden", &entities);
    entities.push(grouped_box("decoration", 0, 2, [0.0, 0.0, 2.0]));
    draw("another added", &entities);
    entities[0].active = true;
    draw("shown again", &entities);
}

#[test]
fn source_stamp_registers_gpu_cull_and_meshlet_cull_shaders() {
    let fp = crate::source_stamp::engine_shader_fingerprint();
    assert_eq!(fp.len(), 64);
    assert!(fp.bytes().all(|b| b.is_ascii_hexdigit()));
    let stamp_src = include_str!("../source_stamp.rs");
    assert!(stamp_src.contains("\"gpu_cull.wgsl\""));
    assert!(stamp_src.contains("\"meshlet_cull.wgsl\""));
}
