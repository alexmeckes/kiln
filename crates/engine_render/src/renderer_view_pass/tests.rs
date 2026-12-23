use super::super::*;
use super::order_opaque_batches_front_to_back;

fn test_batch(bounds: Option<(Vec3, Vec3)>, blended: bool) -> Batch {
    Batch {
        static_instances: None,
        static_buffer_id: 0,
        static_bounds: None,
        lod_chain: None,
        casts_shadow: true,
        world_bounds: bounds,
        skin: None,
        material: MaterialKey {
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
        },
        material_slot: 0,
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
                // 4 chunks x 3 LODs = 12 indirect draws coalesced into 3 MDI calls (9 draws saved).
                assert_eq!(caps["culling"]["mdi_last_view_draw_calls"], 3);
                assert_eq!(caps["culling"]["mdi_last_view_coalesced_draws"], 9);
            }
            // Static repeat skips GPU compute dispatch and hits the RenderBundle cache.
            let disp_before = renderer.gpu_cull_dispatches();
            let hits_before = renderer.render_bundle_hits();
            renderer.draw_entities(entities, &[]).unwrap();
            assert_eq!(renderer.capture_rgba().unwrap().pixel_sha256(), cpu_sha);
            assert_eq!(renderer.gpu_cull_dispatches(), disp_before);
            assert_eq!(renderer.render_bundle_hits(), hits_before + 1);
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
