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
