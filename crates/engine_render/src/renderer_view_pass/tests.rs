use super::super::*;
use super::order_opaque_batches_front_to_back;

fn test_batch(bounds: Option<(Vec3, Vec3)>, blended: bool) -> Batch {
    Batch {
        static_instances: None,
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
