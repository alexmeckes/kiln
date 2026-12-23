//! Unit tests for sprite quad assembly, culling, batching, and painter sorting.
use super::assemble::assemble_into_with_scratch;
use super::batches::append_validated_batch_quads_impl;
use super::clip::{ClipTransform, ViewClip};
use super::sort::{f32_total_key, quad_cmp};
use super::*;

fn test_sprite_entity(
    id: &str,
    layer: i32,
    blend: &str,
    tint: [f32; 4],
) -> engine_core::RenderEntity {
    serde_json::from_value(serde_json::json!({
        "id": id,
        "label": "Sprite",
        "kind": "none",
        "translation": [0.0, 0.0, 0.0],
        "rotation": [0.0, 0.0, 0.0, 1.0],
        "scale": [1.0, 1.0, 1.0],
        "color": [1.0, 1.0, 1.0],
        "role": "object",
        "active": true,
        "sprite": {
            "texture": "a".repeat(64),
            "layer": layer,
            "blend": blend,
            "tint": tint
        }
    }))
    .unwrap()
}

#[test]
fn sprite_blend_additive_and_hdr_tint_propagate_to_quad_batches() {
    let entities = vec![
        test_sprite_entity("a", 0, "alpha", [1.0, 1.0, 1.0, 1.0]),
        test_sprite_entity("b", 0, "additive", [3.0, 1.5, 0.25, 0.8]),
        test_sprite_entity("c", 0, "additive", [2.0, 2.0, 2.0, 1.0]),
    ];
    let quads = quads(&entities).unwrap();
    assert_eq!(quads.len(), 3);
    assert!(!quads[0].additive);
    assert!(quads[1].additive);
    assert!(quads[2].additive);
    assert_eq!(quads[1].instance.tint, [3.0, 1.5, 0.25, 0.8]);

    let grouped = batches(&quads);
    assert_eq!(grouped.len(), 2);
    assert!(!grouped[0].additive);
    assert_eq!((grouped[0].start, grouped[0].end), (0, 1));
    assert!(grouped[1].additive);
    assert_eq!((grouped[1].start, grouped[1].end), (1, 3));
}

#[test]
fn append_batch_quads_handles_over_entity_cap_culling_and_budget() {
    let mut instances = Vec::with_capacity(5001);
    for i in 0..5000 {
        instances.push(engine_model::SpriteInstance2d {
            id: i + 1,
            position: [
                (i % 50) as f32 * 0.02 - 0.5,
                (i / 50) as f32 * 0.01 - 0.5,
                0.0,
            ],
            size: [0.2, 0.2],
            tint: [2.5, 1.0, 0.5, 1.0],
            ..Default::default()
        });
    }
    // One far-offscreen sprite that should be frustum-culled.
    instances.push(engine_model::SpriteInstance2d {
        id: 99999,
        position: [500.0, 500.0, 0.0],
        size: [1.0, 1.0],
        ..Default::default()
    });
    let batch_set = engine_model::SpriteBatches2d {
        batches: vec![engine_model::SpriteBatch2d {
            texture: "b".repeat(64),
            filter: "linear".into(),
            layer: 2,
            blend: engine_model::SpriteBlend::Additive,
            instances,
        }],
    };

    let camera = super::super::camera::Camera::authored_2d(
        Vec3::ZERO,
        10.0,
        10.0,
        [0.0; 4],
        [800.0, 600.0],
        800.0 / 600.0,
    );
    let vp = camera.matrix(800.0 / 600.0);
    let mut frame = extract_visible_quads(&[], vp).unwrap();
    append_batch_quads(&batch_set, Some(vp), &mut frame).unwrap();

    assert_eq!(frame.statistics.source_cells, 5001);
    assert_eq!(frame.statistics.culled_sprites, 1);
    assert_eq!(frame.statistics.emitted_quads, 5000);
    assert_eq!(frame.quads.len(), 5000);
    assert!(frame.quads[0].additive);
    assert!(frame.quads[0].linear);
    assert_eq!(frame.quads[0].instance.tint, [2.5, 1.0, 0.5, 1.0]);

    sort_quads(&mut frame.quads);
    let grouped = batches(&frame.quads);
    assert_eq!(grouped.len(), 1);
    assert_eq!((grouped[0].start, grouped[0].end), (0, 5000));

    // Combined budget enforcement: existing 1 scene sprite + 65,536 batch sprites exceeds 65,536.
    let one_entity = vec![test_sprite_entity("scene", 0, "alpha", [1.0; 4])];
    let mut over_frame = extract_visible_quads(&one_entity, vp).unwrap();
    let full_batch = engine_model::SpriteBatches2d {
        batches: vec![engine_model::SpriteBatch2d {
            texture: "b".repeat(64),
            instances: vec![engine_model::SpriteInstance2d::default(); engine_model::MAX_2D_QUADS],
            ..Default::default()
        }],
    };
    assert!(append_batch_quads(&full_batch, Some(vp), &mut over_frame).is_err());
}

#[test]
fn sprite_shader_uses_gradient_sampling_for_mipmaps() {
    let src = include_str!("../sprites.wgsl");
    assert!(src.contains(
        "textureSampleGrad(_engine_atlas,_engine_atlas_sampler,uv,dpdx(effect.uv),dpdy(effect.uv))"
    ));
    // Cutout outline prepass stays on mip 0.
    assert!(src.contains("textureSampleLevel(_engine_atlas,_engine_atlas_sampler,uv,0.).a"));
}

#[test]
fn view_clip_matches_clip_transform_and_sorts_large_unsorted_quads() {
    let camera = super::super::camera::Camera::authored_2d(
        Vec3::new(3.5, -2.0, 0.0),
        12.0,
        12.0,
        [0.0; 4],
        [800.0, 600.0],
        800.0 / 600.0,
    );
    let vp = camera.matrix(800.0 / 600.0);
    let view_clip = ViewClip::new(vp);
    let models = [
        Mat4::from_translation(Vec3::new(3.5, -2.0, 0.0)),
        Mat4::from_translation(Vec3::new(200.0, 0.0, 0.0)),
        Mat4::from_translation(Vec3::new(-200.0, 0.0, 0.0)),
        Mat4::from_scale_rotation_translation(
            Vec3::new(2.5, 1.5, 1.0),
            glam::Quat::from_rotation_z(0.75),
            Vec3::new(9.0, -2.0, 0.0),
        ),
        Mat4::from_translation(Vec3::new(f32::NAN, 0.0, 0.0)),
    ];
    for model in models {
        let expected = ClipTransform::from_view(view_clip, model).visible([0., 0.], [1., 1.]);
        assert_eq!(view_clip.quad_visible(model), expected);
    }
    // Verify axis-aligned fast path matches general ViewClip::quad_visible bit-for-bit.
    for (x0, y0, z, sx, sy) in [
        (3.0, -2.5, 0.0, 1.0, 1.0),
        (200.0, 0.0, 0.0, 1.0, 1.0),
        (-200.0, 0.0, 0.0, 2.0, 2.0),
        (11.4, -2.0, 0.0, 0.5, 0.5),
        (f32::NAN, 0.0, 0.0, 1.0, 1.0),
    ] {
        let model = Mat4::from_cols(
            glam::Vec4::new(sx, 0., 0., 0.),
            glam::Vec4::new(0., sy, 0., 0.),
            glam::Vec4::Z,
            glam::Vec4::new(x0, y0, z, 1.),
        );
        assert_eq!(
            view_clip.quad_visible_axis_aligned(x0, y0, z, sx, sy),
            view_clip.quad_visible(model),
        );
    }

    // Exercise the >64 unsorted compact index sort + in-place cycle permutation path.
    let mut quads: Vec<Quad<'static>> = (0..128)
        .map(|i| {
            let layer = ((i * 37) % 11) as i32 - 5;
            let depth = ((i * 19) % 23) as f32 * 0.25;
            Quad {
                entity: if i % 2 == 0 { "b" } else { "a" },
                texture: Some("tex"),
                surface: None,
                normal_texture: None,
                emissive_texture: None,
                receiver_material: SpriteReceiverMaterial::default(),
                additive: false,
                linear: false,
                layer,
                depth,
                index: 128 - i,
                instance: Instance {
                    model: Mat4::IDENTITY.to_cols_array_2d(),
                    uv_rect: [0., 0., 1., 1.],
                    tint: [1.; 4],
                    lighting: [0.; 4],
                    triangle_uv01: [0.; 4],
                    triangle_uv2: [0.; 4],
                    pixel: [0.; 4],
                },
            }
        })
        .collect();
    let mut expected_indices: Vec<usize> = (0..quads.len()).collect();
    expected_indices.sort_by(|&a, &b| quad_cmp(&quads[a], &quads[b]));
    let expected_order: Vec<usize> = expected_indices.iter().map(|&i| quads[i].index).collect();
    sort_quads(&mut quads);
    let actual_order: Vec<usize> = quads.iter().map(|q| q.index).collect();
    assert_eq!(actual_order, expected_order);
    assert!(quads.windows(2).all(|w| !quad_cmp(&w[0], &w[1]).is_gt()));
}

#[test]
fn parallel_sprite_batches_match_sequential_bit_for_bit() {
    let instances: Vec<engine_model::SpriteInstance2d> = (0..8_192)
        .map(|i| {
            let f = i as f32;
            let offscreen = i % 5 == 0;
            engine_model::SpriteInstance2d {
                position: [
                    if offscreen {
                        5000.0 + f
                    } else {
                        ((i % 97) as f32 - 48.0) * 0.2
                    },
                    (((i * 7) % 83) as f32 - 41.0) * 0.2,
                    (i % 16) as f32 * 0.01,
                ],
                size: [0.5 + (i % 4) as f32 * 0.25, 0.75 + (i % 3) as f32 * 0.25],
                anchor: [0.5, 0.5],
                rotation: if i % 3 == 0 {
                    0.0
                } else {
                    (i % 360) as f32 * 0.017_453_3
                },
                uv_rect: [0.0, 0.0, 0.5, 0.5],
                tint: if i % 17 == 0 {
                    [1.0, 1.0, 1.0, 0.0]
                } else {
                    [1.0, 0.8, 0.6, 1.0]
                },
                flip_x: i % 2 == 1,
                flip_y: i % 4 == 3,
                ..Default::default()
            }
        })
        .collect();
    let batches = engine_model::SpriteBatches2d {
        batches: vec![engine_model::SpriteBatch2d {
            texture: "tex_horde".into(),
            layer: 2,
            blend: engine_model::SpriteBlend::Alpha,
            filter: "nearest".into(),
            instances,
        }],
    };
    let view = Mat4::orthographic_rh(-12.0, 12.0, -12.0, 12.0, -10.0, 10.0);

    let mut seq_quads = Vec::new();
    let mut seq_chunks = Vec::new();
    let mut seq_stats = VisibilityStatistics::default();
    append_validated_batch_quads_impl(
        &batches,
        Some(view),
        &mut seq_quads,
        &mut seq_chunks,
        &mut seq_stats,
        false,
    )
    .unwrap();

    let mut par_quads = Vec::new();
    let mut par_chunks = Vec::new();
    let mut par_stats = VisibilityStatistics::default();
    append_validated_batch_quads_impl(
        &batches,
        Some(view),
        &mut par_quads,
        &mut par_chunks,
        &mut par_stats,
        true,
    )
    .unwrap();

    assert_eq!(par_stats.source_cells, seq_stats.source_cells);
    assert_eq!(par_stats.tested_quads, seq_stats.tested_quads);
    assert_eq!(par_stats.culled_sprites, seq_stats.culled_sprites);
    assert_eq!(par_stats.emitted_quads, seq_stats.emitted_quads);
    assert_eq!(par_quads.len(), seq_quads.len());
    assert!(par_stats.culled_sprites > 0);
    assert!(par_quads.len() > 2_000);
    for (a, b) in par_quads.iter().zip(&seq_quads) {
        assert_eq!(a.index, b.index);
        assert_eq!(a.layer, b.layer);
        assert_eq!(a.depth.to_bits(), b.depth.to_bits());
        assert_eq!(
            a.instance.model.map(|c| c.map(f32::to_bits)),
            b.instance.model.map(|c| c.map(f32::to_bits))
        );
        assert_eq!(
            a.instance.uv_rect.map(f32::to_bits),
            b.instance.uv_rect.map(f32::to_bits)
        );
        assert_eq!(
            a.instance.tint.map(f32::to_bits),
            b.instance.tint.map(f32::to_bits)
        );
    }
}

#[test]
fn rotated_2d_clip_and_compact_sort_key_match_reference_bit_for_bit() {
    let camera = super::super::camera::Camera::authored_2d(
        Vec3::new(1.5, -0.75, 0.0),
        10.0,
        10.0,
        [0.0; 4],
        [800.0, 600.0],
        800.0 / 600.0,
    );
    let view_clip = ViewClip::new(camera.matrix(800.0 / 600.0));
    for (i, &(tx, ty, z, sx, sy, angle)) in [
        (1.5, -0.75, 0.0, 1.0, 2.0, 0.4f32),
        (200.0, 0.0, 0.0, 1.5, 1.5, 1.1),
        (-200.0, -50.0, 0.0, 2.0, 1.0, -2.3),
        (8.1, -0.75, 0.0, 0.8, 0.4, 0.785),
        (f32::NAN, 0.0, 0.0, 1.0, 1.0, 0.5),
    ]
    .iter()
    .enumerate()
    {
        let (sin, cos) = angle.sin_cos();
        let xx = cos * sx;
        let xy = sin * sx;
        let yx = -sin * sy;
        let yy = cos * sy;
        let model = Mat4::from_cols(
            glam::Vec4::new(xx, xy, 0., 0.),
            glam::Vec4::new(yx, yy, 0., 0.),
            glam::Vec4::Z,
            glam::Vec4::new(tx, ty, z, 1.),
        );
        assert_eq!(
            view_clip.quad_visible_2d_rotated([tx, ty, z], [xx, xy], [yx, yy]),
            view_clip.quad_visible(model),
            "case {i}"
        );
    }
    // Verify f32_total_key agrees with f32::total_cmp across every IEEE-754 class.
    let special = [
        f32::from_bits(0xffff_ffff), // -NaN
        f32::NEG_INFINITY,
        -1e10,
        -1.0,
        -f32::MIN_POSITIVE,
        -f32::from_bits(1),
        -0.0,
        0.0,
        f32::from_bits(1),
        f32::MIN_POSITIVE,
        1.0,
        1e10,
        f32::INFINITY,
        f32::from_bits(0x7fc0_0000), // +qNaN
    ];
    for &a in &special {
        for &b in &special {
            assert_eq!(f32_total_key(a).cmp(&f32_total_key(b)), a.total_cmp(&b));
        }
    }
    // Verify pooled chunk scratch reuses backing allocations across repeated 4k batch frames.
    let batches = engine_model::SpriteBatches2d {
        batches: vec![engine_model::SpriteBatch2d {
            texture: "tex".into(),
            layer: 0,
            blend: engine_model::SpriteBlend::Alpha,
            filter: "nearest".into(),
            instances: vec![engine_model::SpriteInstance2d::default(); 4_096],
        }],
    };
    let mut quads = Vec::new();
    let mut chunk_scratch = Vec::new();
    let mut stats = VisibilityStatistics::default();
    append_validated_batch_quads_with_scratch(
        &batches,
        None,
        &mut quads,
        &mut chunk_scratch,
        &mut stats,
    )
    .unwrap();
    let ptrs_first: Vec<*const Quad<'_>> = chunk_scratch.iter().map(Vec::as_ptr).collect();
    let caps_first: Vec<usize> = chunk_scratch.iter().map(Vec::capacity).collect();
    quads.clear();
    stats = VisibilityStatistics::default();
    append_validated_batch_quads_with_scratch(
        &batches,
        None,
        &mut quads,
        &mut chunk_scratch,
        &mut stats,
    )
    .unwrap();
    let ptrs_second: Vec<*const Quad<'_>> = chunk_scratch.iter().map(Vec::as_ptr).collect();
    let caps_second: Vec<usize> = chunk_scratch.iter().map(Vec::capacity).collect();
    assert_eq!(ptrs_first, ptrs_second);
    assert_eq!(caps_first, caps_second);
    assert_eq!(quads.len(), 4_096);
}

#[test]
fn wave49_ortho_view_clip_and_parallel_entity_sprites_match_sequential_bit_exact() {
    let ortho = Mat4::orthographic_rh(-5.0, 5.0, -4.0, 4.0, 0.1, 100.0)
        * Mat4::look_at_rh(
            Vec3::new(1.5, -0.75, 10.0),
            Vec3::new(1.5, -0.75, 0.0),
            Vec3::Y,
        );
    let fast_clip = ViewClip::new(ortho);
    assert!(fast_clip.ortho.is_some());
    let slow_clip = ViewClip {
        ortho: None,
        ..fast_clip
    };

    // 1) Ortho fast-accept/fast-reject must agree 100% with exact corners_visible across
    // interior, offscreen, boundary, negative-scale, rotated, and non-finite quads.
    for i in 0..1_200 {
        let x0 = ((i % 40) as f32 - 20.0) * 0.45;
        let y0 = ((i / 40) as f32 - 15.0) * 0.45;
        let z = match i % 7 {
            0 => -120.0,
            1 => 15.0,
            _ => ((i % 11) as f32 - 5.0) * 0.25,
        };
        let sx = if i % 9 == 0 { -0.8 } else { 0.8 };
        let sy = if i % 13 == 0 { -0.6 } else { 0.6 };
        assert_eq!(
            fast_clip.quad_visible_axis_aligned(x0, y0, z, sx, sy),
            slow_clip.quad_visible_axis_aligned(x0, y0, z, sx, sy),
            "axis-aligned mismatch at ({x0}, {y0}, {z}, {sx}, {sy})"
        );
        let angle = (i as f32) * 0.31;
        let (s, c) = angle.sin_cos();
        let (xx, xy, yx, yy) = (c * sx, s * sx, -s * sy, c * sy);
        assert_eq!(
            fast_clip.quad_visible_2d_rotated([x0, y0, z], [xx, xy], [yx, yy]),
            slow_clip.quad_visible_2d_rotated([x0, y0, z], [xx, xy], [yx, yy]),
            "rotated mismatch at ({x0}, {y0}, {z}, angle={angle})"
        );
        let model = Mat4::from_cols(
            glam::Vec4::new(xx, xy, 0., 0.),
            glam::Vec4::new(yx, yy, 0., 0.),
            glam::Vec4::Z,
            glam::Vec4::new(x0, y0, z, 1.),
        );
        assert_eq!(
            fast_clip.quad_visible(model),
            slow_clip.quad_visible(model),
            "quad_visible mismatch at i={i}"
        );
    }
    assert!(fast_clip.quad_visible_axis_aligned(f32::NAN, 0., 0., 1., 1.));
    assert!(fast_clip.quad_visible_axis_aligned(f32::INFINITY, 0., 0., 1., 1.));

    // 2) Parallel entity-sprite assembly (>= 512 entities) matches sequential bit-for-bit
    // and reuses pooled chunk_scratch across steady-state frames.
    let entities: Vec<RenderEntity> = (0..1_024usize)
        .map(|i| {
            let x = ((i % 32) as f32 - 16.0) * 0.7;
            let y = ((i / 32) as f32 - 16.0) * 0.7;
            let angle = if i.is_multiple_of(3) {
                0.0
            } else {
                (i as f32) * 0.19
            };
            let (s, c) = (angle * 0.5).sin_cos();
            serde_json::from_value(serde_json::json!({
                "id": format!("e8490000-0000-4000-8000-{i:012}"),
                "label": format!("S{i}"),
                "kind": "none",
                "translation": [x, y, (i % 5) as f32 * 0.1],
                "rotation": [0.0, 0.0, s, c],
                "scale": [1.0, 1.0, 1.0],
                "color": [1.0, 1.0, 1.0],
                "role": "object",
                "active": !i.is_multiple_of(19),
                "sprite": {
                    "texture": "a".repeat(64),
                    "size": [0.6, 0.8],
                    "anchor": [0.5, 0.5],
                    "tint": [1.0, 0.8, 0.6, if i.is_multiple_of(23) { 0.0 } else { 1.0 }],
                    "layer": (i % 7) as i32 - 3,
                    "flip_x": i.is_multiple_of(4),
                    "flip_y": i.is_multiple_of(6)
                }
            }))
            .unwrap()
        })
        .collect();

    let mut seq_quads = Vec::new();
    let mut seq_chunks = Vec::new();
    let seq_stats = assemble_into_with_scratch(
        &entities,
        Some(ortho),
        &mut seq_quads,
        &mut seq_chunks,
        false,
    )
    .unwrap();
    let mut par_quads = Vec::new();
    let mut par_chunks = Vec::new();
    let par_stats = assemble_into_with_scratch(
        &entities,
        Some(ortho),
        &mut par_quads,
        &mut par_chunks,
        true,
    )
    .unwrap();
    assert_eq!(par_stats.source_cells, seq_stats.source_cells);
    assert_eq!(par_stats.tested_quads, seq_stats.tested_quads);
    assert_eq!(par_stats.culled_sprites, seq_stats.culled_sprites);
    assert_eq!(par_stats.emitted_quads, seq_stats.emitted_quads);
    assert!(par_stats.culled_sprites > 200 && par_stats.emitted_quads > 100);
    assert_eq!(par_quads.len(), seq_quads.len());
    for (a, b) in par_quads.iter().zip(&seq_quads) {
        assert_eq!(a.entity, b.entity);
        assert_eq!(a.layer, b.layer);
        assert_eq!(a.depth.to_bits(), b.depth.to_bits());
        assert_eq!(a.index, b.index);
        assert_eq!(
            bytemuck::bytes_of(&a.instance),
            bytemuck::bytes_of(&b.instance)
        );
    }

    // Steady-state reuse keeps exact same chunk_scratch pointers/capacities.
    let ptrs_a: Vec<*const Quad<'_>> = par_chunks.iter().map(Vec::as_ptr).collect();
    let caps_a: Vec<usize> = par_chunks.iter().map(Vec::capacity).collect();
    let _ = assemble_into_with_scratch(
        &entities,
        Some(ortho),
        &mut par_quads,
        &mut par_chunks,
        true,
    )
    .unwrap();
    let ptrs_b: Vec<*const Quad<'_>> = par_chunks.iter().map(Vec::as_ptr).collect();
    let caps_b: Vec<usize> = par_chunks.iter().map(Vec::capacity).collect();
    assert_eq!(ptrs_a, ptrs_b);
    assert_eq!(caps_a, caps_b);

    // Painter sort preserves exact ordering parity.
    let mut keys_a = Vec::new();
    let mut keys_b = Vec::new();
    sort_quads_with_scratch(&mut seq_quads, &mut keys_a);
    sort_quads_with_scratch(&mut par_quads, &mut keys_b);
    for (a, b) in par_quads.iter().zip(&seq_quads) {
        assert_eq!(a.entity, b.entity);
        assert_eq!(a.layer, b.layer);
        assert_eq!(a.depth.to_bits(), b.depth.to_bits());
    }

    // 3) Mid-scale batch (768 sprites >= lowered PARALLEL_BATCH_THRESHOLD=512) matches sequential.
    let batches = engine_model::SpriteBatches2d {
        batches: vec![engine_model::SpriteBatch2d {
            texture: "b".repeat(64),
            layer: 1,
            blend: engine_model::SpriteBlend::Alpha,
            filter: "linear".into(),
            instances: (0..768u32)
                .map(|i| engine_model::SpriteInstance2d {
                    id: i + 1,
                    position: [
                        ((i % 32) as f32 - 16.0) * 0.6,
                        ((i / 32) as f32 - 12.0) * 0.6,
                        (i % 9) as f32 * 0.05,
                    ],
                    size: [0.5, 0.5],
                    rotation: if i.is_multiple_of(2) {
                        0.0
                    } else {
                        i as f32 * 0.11
                    },
                    ..Default::default()
                })
                .collect(),
        }],
    };
    let mut b_seq = Vec::new();
    let mut b_par = Vec::new();
    let mut b_seq_stats = VisibilityStatistics::default();
    let mut b_par_stats = VisibilityStatistics::default();
    let mut b_chunks = Vec::new();
    append_validated_batch_quads_impl(
        &batches,
        Some(ortho),
        &mut b_seq,
        &mut Vec::new(),
        &mut b_seq_stats,
        false,
    )
    .unwrap();
    append_validated_batch_quads_impl(
        &batches,
        Some(ortho),
        &mut b_par,
        &mut b_chunks,
        &mut b_par_stats,
        true,
    )
    .unwrap();
    assert_eq!(b_par_stats.tested_quads, b_seq_stats.tested_quads);
    assert_eq!(b_par_stats.culled_sprites, b_seq_stats.culled_sprites);
    assert_eq!(b_par.len(), b_seq.len());
    for (a, b) in b_par.iter().zip(&b_seq) {
        assert_eq!(
            bytemuck::bytes_of(&a.instance),
            bytemuck::bytes_of(&b.instance)
        );
    }
}
