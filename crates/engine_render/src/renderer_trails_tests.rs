//! Geometry and ordering tests use immutable feature projections, with no GPU or clock.
use super::{camera::Camera, particles, sprites, trails};
use engine_features::{ParticleBlend, TrailDimension, TrailRenderPoint, TrailRenderStrip};
use glam::Vec3;
use std::collections::BTreeSet;

const OWNER: &str = "00000000-0000-4000-8000-000000000001";

fn camera() -> Camera {
    Camera {
        flat_2d: true,
        yaw: 0.,
        pitch: 0.,
        perspective: false,
        ortho_height: 20.,
        ..Default::default()
    }
}
fn strip(points: &[[f32; 3]]) -> TrailRenderStrip {
    TrailRenderStrip {
        particle_serial: None,
        soft_distance: 0.,
        emitter: OWNER.into(),
        strip_serial: 0,
        dimension: TrailDimension::Xy,
        texture: None,
        blend: ParticleBlend::Alpha,
        layer: 0,
        points: points
            .iter()
            .enumerate()
            .map(|(index, position)| TrailRenderPoint {
                serial: index as u32,
                position: *position,
                width: 1.,
                color: [1., 0., 0., 0.5],
                u: index as f32 / (points.len() - 1).max(1) as f32,
            })
            .collect(),
    }
}
fn point(vertex: &trails::Vertex) -> Vec3 {
    Vec3::from_array(vertex.position)
}

fn cross_section(frame: &trails::Frame<'_>, chunk: usize, u: f32) -> [trails::Vertex; 2] {
    let chunk = &frame.chunks[chunk];
    let vertices = &frame.vertices[chunk.start as usize..chunk.end as usize];
    [0., 1.].map(|side| {
        *vertices
            .iter()
            .find(|vertex| vertex.uv == [u, side])
            .expect("segment retains both endpoint vertices")
    })
}
fn assert_valid_xy_triangles(frame: &trails::Frame<'_>) {
    for triangle in frame.vertices.as_chunks::<3>().0 {
        let area = (point(&triangle[1]) - point(&triangle[0]))
            .cross(point(&triangle[2]) - point(&triangle[0]))
            .z;
        assert!(area >= 0., "inverted segment triangle: {triangle:?}");
    }
}

#[test]
fn connected_taper_preserves_exact_shared_positions_colors_and_uvs() {
    let mut source = strip(&[[-3., 0., 0.], [0., 0., 0.], [0., 3., 0.]]);
    source.points[0].width = 2.;
    source.points[1].width = 1.;
    source.points[2].width = 0.;
    source.points[1].color = [0., 1., 0., 0.5];
    source.points[2].color = [0., 0., 1., 0.];
    let sources = [source];
    let before = serde_json::to_value(&sources).unwrap();
    let frame = trails::frame(
        &sources,
        &camera(),
        1.,
        &BTreeSet::new(),
        &Default::default(),
    )
    .unwrap();
    assert_eq!(frame.chunks.len(), 2);
    assert_eq!(frame.vertices.len(), 12);
    assert_eq!(frame.vertices[5], frame.vertices[6]);
    assert_eq!(frame.vertices[2], frame.vertices[7]);
    assert_eq!(frame.vertices[5].uv, [0.5, 0.]);
    assert_eq!(frame.vertices[2].uv, [0.5, 1.]);
    assert_eq!(frame.vertices[5].color, sources[0].points[1].color);
    assert_eq!(
        point(&frame.vertices[0]).distance(point(&frame.vertices[1])),
        2.
    );
    assert_eq!(point(&frame.vertices[8]), point(&frame.vertices[11]));
    assert_eq!(serde_json::to_value(&sources).unwrap(), before);
}

#[test]
fn short_wide_corners_narrow_without_bow_ties_or_overlapping_join_triangles() {
    let mut source = strip(&[[-0.1, 0., 0.], [0., 0., 0.], [0., 0.1, 0.], [0.1, 0.1, 0.]]);
    for point in &mut source.points {
        point.width = 10.;
    }
    let sources = [source];
    let frame = trails::frame(
        &sources,
        &camera(),
        1.,
        &BTreeSet::new(),
        &Default::default(),
    )
    .unwrap();
    assert_eq!(frame.chunks.len(), 3);
    assert_eq!(frame.vertices.len(), 18);
    assert_valid_xy_triangles(&frame);
    let first_join = cross_section(&frame, 0, sources[0].points[1].u);
    let offset = point(&first_join[0]);
    assert!(offset.x.abs() <= 0.051 && offset.y.abs() <= 0.051);
    assert_eq!(first_join, cross_section(&frame, 1, sources[0].points[1].u));
    assert_eq!(
        cross_section(&frame, 1, sources[0].points[2].u),
        cross_section(&frame, 2, sources[0].points[2].u)
    );
}

#[test]
fn sharp_miters_have_a_fixed_bound_and_reversals_split_without_nan() {
    for end in [[-4., 0.2, 0.], [-4., 0., 0.], [0., 0., 0.]] {
        let sources = [strip(&[[-4., 0., 0.], [0., 0., 0.], end])];
        let frame = trails::frame(
            &sources,
            &camera(),
            1.,
            &BTreeSet::new(),
            &Default::default(),
        )
        .unwrap();
        assert!(!frame.vertices.is_empty());
        assert!(
            frame
                .vertices
                .iter()
                .all(|vertex| vertex.position.iter().all(|x| x.is_finite()))
        );
        for vertex in frame.vertices.iter().filter(|vertex| vertex.uv[0] == 0.5) {
            assert!(point(vertex).length() <= 1.00001);
        }
        if end == [-4., 0., 0.] {
            assert_eq!(frame.statistics.split_joins, 1);
        }
        if end == [0., 0., 0.] {
            assert_eq!(frame.statistics.degenerate_segments, 1);
        }
    }
}

#[test]
fn camera_parallel_segments_do_not_bridge_to_a_later_valid_segment() {
    let mut source = strip(&[[0., 0., -3.], [0., 0., 0.], [3., 0., 0.]]);
    source.dimension = TrailDimension::Billboard;
    let sources = [source];
    let frame = trails::frame(
        &sources,
        &camera(),
        1.,
        &BTreeSet::new(),
        &Default::default(),
    )
    .unwrap();
    assert_eq!(frame.statistics.degenerate_segments, 1);
    assert_eq!(frame.chunks.len(), 1);
    assert!(frame.vertices.iter().all(|vertex| vertex.uv[0] >= 0.5));
    let moved = Camera {
        flat_2d: false,
        yaw: 0.7,
        pitch: 0.4,
        ..camera()
    };
    let different =
        trails::frame(&sources, &moved, 1., &BTreeSet::new(), &Default::default()).unwrap();
    assert_eq!(different.chunks.len(), 2);
    assert_ne!(frame.vertices, different.vertices);
}

#[test]
fn partial_frustum_and_hidden_owners_preserve_source_data() {
    let sources = [strip(&[[-30., 0., 0.], [0., 0., 0.]])];
    let before = serde_json::to_value(&sources).unwrap();
    let frame = trails::frame(
        &sources,
        &camera(),
        1.,
        &BTreeSet::new(),
        &Default::default(),
    )
    .unwrap();
    assert_eq!(frame.chunks.len(), 1);
    let hidden = trails::frame(
        &sources,
        &camera(),
        1.,
        &BTreeSet::from([OWNER]),
        &Default::default(),
    )
    .unwrap();
    assert!(hidden.chunks.is_empty());
    assert_eq!(hidden.statistics.hidden_strips, 1);
    assert_eq!(hidden.statistics.culled_segments, 0);
    assert_eq!(serde_json::to_value(&sources).unwrap(), before);
}

#[test]
fn detached_admission_rejects_invalid_hidden_points_and_duplicate_identities() {
    let original = strip(&[[0., 0., 0.], [1., 0., 0.]]);
    for change in 0..7 {
        let mut source = original.clone();
        match change {
            0 => source.points[0].width = f32::NAN,
            1 => source.points[0].position[0] = 10_000_001.,
            2 => source.points[1].serial = 0,
            3 => source.points[0].u = 2.,
            4 => source.points[0].color[0] = -0.1,
            5 => source.texture = Some("not-an-asset".into()),
            _ => source.emitter = "not-a-uuid".into(),
        }
        assert!(
            trails::frame(
                &[source],
                &camera(),
                1.,
                &BTreeSet::from([OWNER]),
                &Default::default()
            )
            .is_err()
        );
    }
    assert!(
        trails::frame(
            &[original.clone(), original],
            &camera(),
            1.,
            &BTreeSet::new(),
            &Default::default()
        )
        .is_err()
    );
}

#[test]
fn all_strips_share_the_per_owner_budget_and_geometry_has_an_exact_global_bound() {
    let mut sources = Vec::new();
    for owner in 0..32 {
        let positions: Vec<_> = (0..128)
            .map(|index| [-6. + index as f32 * 0.09, owner as f32 * 0.01, 0.])
            .collect();
        let mut source = strip(&positions);
        source.emitter = format!("00000000-0000-4000-8000-{owner:012x}");
        sources.push(source);
    }
    let frame = trails::frame(
        &sources,
        &camera(),
        1.,
        &BTreeSet::new(),
        &Default::default(),
    )
    .unwrap();
    assert_eq!(frame.vertices.len(), trails::MAX_VERTICES);
    assert_eq!(frame.statistics.points, trails::MAX_POINTS);
    let mut extra = strip(&[[0., 0., 0.]]);
    extra.emitter = sources[0].emitter.clone();
    extra.strip_serial = 128;
    extra.points[0].serial = 128;
    sources.push(extra);
    assert!(
        trails::frame(
            &sources,
            &camera(),
            1.,
            &BTreeSet::new(),
            &Default::default()
        )
        .is_err()
    );
}

#[test]
fn xy_merge_breaks_compatible_sprite_batches_at_each_intervening_ribbon() {
    let entities = [
        super::sprite_entity("back", -1, 0.),
        super::sprite_entity("front", 1, 0.),
    ];
    let quads = sprites::quads(&entities).unwrap();
    let sources = [strip(&[[-1., 0., 0.], [1., 0., 0.]])];
    let frame = trails::frame(
        &sources,
        &camera(),
        1.,
        &BTreeSet::new(),
        &Default::default(),
    )
    .unwrap();
    let draws = trails::xy_draws(&quads, &frame.chunks);
    assert_eq!(draws.len(), 3);
    assert!(matches!(draws[0], trails::XyDraw::Quads(batch) if batch.start == 0 && batch.end == 1));
    assert!(matches!(draws[1], trails::XyDraw::Trail(batch) if batch.start == 0 && batch.end == 6));
    assert!(matches!(draws[2], trails::XyDraw::Quads(batch) if batch.start == 1 && batch.end == 2));
}

#[test]
fn transparent_trails_share_depth_order_and_preserve_legacy_exact_ties() {
    use particles::{TransparentEntry as Entry, TransparentItem as Item};
    let mut entries = [
        Entry {
            depth: 5.,
            entity: OWNER,
            index: 0,
            item: Item::Trail(0),
        },
        Entry {
            depth: 5.,
            entity: OWNER,
            index: 2,
            item: Item::Particle(0),
        },
        Entry {
            depth: 5.,
            entity: OWNER,
            index: 3,
            item: Item::Mesh(0),
        },
        Entry {
            depth: 8.,
            entity: OWNER,
            index: 1,
            item: Item::Trail(1),
        },
    ];
    particles::sort_transparent(&mut entries);
    assert_eq!(
        entries.map(|entry| entry.item),
        [
            Item::Trail(1),
            Item::Mesh(0),
            Item::Particle(0),
            Item::Trail(0)
        ]
    );
}

#[test]
fn depth_slanted_turns_use_projected_lengths_for_short_corner_narrowing() {
    let mut source = strip(&[[-1., 0., 0.], [0., 0., 100.], [0., 1., 200.]]);
    for point in &mut source.points {
        point.width = 10.;
    }
    let sources = [source];
    let camera = Camera {
        distance: 1000.,
        ..camera()
    };
    let frame =
        trails::frame(&sources, &camera, 1., &BTreeSet::new(), &Default::default()).unwrap();
    assert_eq!(frame.chunks.len(), 2);
    assert_eq!(frame.statistics.degenerate_segments, 0);
    assert_valid_xy_triangles(&frame);
    let shared = cross_section(&frame, 0, 0.5);
    let offset = point(&shared[0]) - Vec3::new(0., 0., 100.);
    assert!(offset.x.abs() <= 0.501 && offset.y.abs() <= 0.501);
    assert_eq!(shared, cross_section(&frame, 1, 0.5));
}

#[test]
fn adjacent_increasing_ranges_batch_without_merging_across_another_draw() {
    let sources = [strip(&[[-3., 0., 0.], [0., 0., 0.], [3., 0., 0.]])];
    let frame = trails::frame(
        &sources,
        &camera(),
        1.,
        &BTreeSet::new(),
        &Default::default(),
    )
    .unwrap();
    let draws = trails::xy_draws(&[], &frame.chunks);
    assert_eq!(draws.len(), 1);
    assert!(
        matches!(draws[0], trails::XyDraw::Trail(batch) if batch.start == 0 && batch.end == 12)
    );
    let mut descending = trails::Batch::new(&frame.chunks[1]);
    assert!(!descending.append(&frame.chunks[0]));
}

#[test]
fn particle_births_and_standalone_ribbons_use_separate_identity_namespaces() {
    let standalone = strip(&[[0., 0., 0.], [1., 0., 0.]]);
    let mut first = standalone.clone();
    first.particle_serial = Some(0);
    let mut second = standalone.clone();
    second.particle_serial = Some(1);
    let sources = [standalone.clone(), first.clone(), second];
    let frame = trails::frame(
        &sources,
        &camera(),
        1.,
        &BTreeSet::new(),
        &Default::default(),
    )
    .unwrap();
    assert_eq!(frame.statistics.strips, 3);
    assert_eq!(frame.statistics.points, 6);
    assert!(
        trails::frame(
            &[first.clone(), first],
            &camera(),
            1.,
            &BTreeSet::new(),
            &Default::default()
        )
        .is_err()
    );
    let positions: Vec<_> = (0..65).map(|i| [i as f32 * 0.01, 0., 0.]).collect();
    let mut oversized = strip(&positions);
    oversized.particle_serial = Some(2);
    assert!(
        trails::frame(
            &[oversized],
            &camera(),
            1.,
            &BTreeSet::new(),
            &Default::default()
        )
        .is_err()
    );
}

#[test]
fn soft_ribbon_vertices_request_depth_only_for_visible_valid_geometry() {
    let mut source = strip(&[[-1., 0., 0.], [1., 0., 0.]]);
    source.dimension = TrailDimension::Billboard;
    source.soft_distance = 0.7;
    let sources = [source.clone()];
    let frame = trails::frame(
        &sources,
        &camera(),
        1.,
        &BTreeSet::new(),
        &Default::default(),
    )
    .unwrap();
    assert!(frame.needs_soft_depth);
    assert!(frame.vertices.iter().all(|v| v.soft_distance == 0.7));
    assert!(
        !trails::frame(
            &sources,
            &camera(),
            1.,
            &BTreeSet::from([OWNER]),
            &Default::default()
        )
        .unwrap()
        .needs_soft_depth
    );
    let mut transparent = source.clone();
    for p in &mut transparent.points {
        p.color[3] = 0.;
    }
    assert!(
        !trails::frame(
            &[transparent],
            &camera(),
            1.,
            &BTreeSet::new(),
            &Default::default()
        )
        .unwrap()
        .needs_soft_depth
    );
    for distance in [0., -1., f32::NAN, 100.1] {
        let mut changed = source.clone();
        changed.soft_distance = distance;
        let sources = [changed];
        let result = trails::frame(
            &sources,
            &camera(),
            1.,
            &BTreeSet::new(),
            &Default::default(),
        );
        if distance == 0. {
            assert!(!result.unwrap().needs_soft_depth)
        } else {
            assert!(result.is_err())
        }
    }
    source.dimension = TrailDimension::Xy;
    assert!(
        trails::frame(
            &[source],
            &camera(),
            1.,
            &BTreeSet::from([OWNER]),
            &Default::default()
        )
        .is_err()
    );
}

#[test]
fn effect_surfaces_preserve_transparent_geometry_and_split_ordered_batches() {
    let mut a = strip(&[[-1., 0., 0.], [0., 0., 0.]]);
    a.points.iter_mut().for_each(|p| p.color[3] = 0.);
    let mut b = a.clone();
    b.emitter = "00000000-0000-4000-8000-000000000002".into();
    let red = engine_model::SurfaceDefinition {
        program: "a".repeat(64),
        parameters: [("amount".into(), serde_json::json!(0.2))].into(),
    };
    let blue = engine_model::SurfaceDefinition {
        program: red.program.clone(),
        parameters: [("amount".into(), serde_json::json!(0.8))].into(),
    };
    let bindings = [(OWNER, &red), (b.emitter.as_str(), &blue)].into();
    let strips = [a.clone(), b.clone()];
    let frame = trails::frame(&strips, &camera(), 1., &Default::default(), &bindings).unwrap();
    assert_eq!(
        frame.chunks.len(),
        2,
        "Fragment programs may restore zero source alpha"
    );
    let mut batch = trails::Batch::new(&frame.chunks[0]);
    assert!(
        !batch.append(&frame.chunks[1]),
        "Distinct overrides must not merge"
    );
    let input = [super::particle_instance(OWNER)];
    let mut input = input;
    input[0].color[3] = 0.;
    let frame = particles::frame(&input, &camera(), 1., &Default::default(), &bindings).unwrap();
    assert_eq!(frame.billboards.len(), 1);
    assert_eq!(frame.billboards[0].quad.surface, Some(&red));
    let frame =
        particles::frame(&input, &camera(), 1., &BTreeSet::from([OWNER]), &bindings).unwrap();
    assert!(
        frame.billboards.is_empty(),
        "Material cannot revive an inactive owner"
    );
}

#[test]
fn wave38_trail_frustum_culling_culls_offscreen_keeps_boundary_and_non_finite() {
    let cam = Camera {
        perspective: false,
        ortho_height: 4.0,
        distance: 10.0,
        near: 0.1,
        far: 50.0,
        ..Camera::default()
    };
    let frustum = super::gpu_bounds::FrustumPlanes::new(cam.matrix(1.0));

    let visible_strip = strip(&[[-1.0, 0.0, 0.0], [1.0, 0.0, 0.0]]);
    let mut offscreen_strip = strip(&[[15.0, 0.0, 0.0], [20.0, 0.0, 0.0]]);
    offscreen_strip.emitter = "74000000-0000-4000-8000-000000000099".into();
    let boundary_strip = strip(&[[1.9, 0.0, 0.0], [5.0, 0.0, 0.0]]);
    // Centerline at x=2.4 is outside [-2, 2], but width=0.6 * MAX_MITER_MULTIPLE(2) = 0.6 pad
    // extends the conservative AABB down to x=1.8 inside [-2, 2].
    let mut miter_edge = strip(&[[2.4, -0.5, 0.0], [2.4, 0.5, 0.0]]);
    for p in &mut miter_edge.points {
        p.width = 0.6;
    }
    let mut non_finite = strip(&[[f32::NAN, 0.0, 0.0], [1.0, 0.0, 0.0]]);
    non_finite.points[0].position[0] = f32::NAN;

    assert!(trails::strip_is_visible(&visible_strip, Some(&frustum)));
    assert!(!trails::strip_is_visible(&offscreen_strip, Some(&frustum)));
    assert!(trails::strip_is_visible(&boundary_strip, Some(&frustum)));
    assert!(trails::strip_is_visible(&miter_edge, Some(&frustum)));
    assert!(trails::strip_is_visible(&non_finite, Some(&frustum)));
    assert!(trails::strip_is_visible(&offscreen_strip, None));

    let vis_only = trails::frame(
        std::slice::from_ref(&visible_strip),
        &cam,
        1.0,
        &BTreeSet::new(),
        &Default::default(),
    )
    .unwrap();
    let mixed_strips = [visible_strip.clone(), offscreen_strip];
    let mixed = trails::frame(
        &mixed_strips,
        &cam,
        1.0,
        &BTreeSet::new(),
        &Default::default(),
    )
    .unwrap();
    assert_eq!(vis_only.statistics.culled_strips, 0);
    assert_eq!(mixed.statistics.culled_strips, 1);
    assert_eq!(mixed.statistics.visible_strips, 1);
    assert_eq!(
        vis_only.vertices, mixed.vertices,
        "off-screen culled trail strip must leave visible vertices 100% bit-exact"
    );
}

#[test]
fn wave42_zero_alloc_trail_validation_parity_and_scratch_capacity_stability() {
    let make_uuid = |n: usize| format!("74000000-0000-4000-8000-{n:012x}");
    let mut scratch = trails::Scratch::default();
    let cam = camera();

    // Interleaved standalone + particle-attached strips with multiple strips per history.
    let mut mixed = Vec::new();
    for i in 0..8usize {
        let mut s1 = strip(&[[-1.0, i as f32 * 0.1, 0.0], [0.0, i as f32 * 0.1, 0.0]]);
        s1.emitter = make_uuid(i + 1);
        s1.strip_serial = 1;
        s1.points[0].serial = 1;
        s1.points[1].serial = 2;
        mixed.push(s1);

        let mut p1 = strip(&[[0.0, i as f32 * 0.1, 0.0], [1.0, i as f32 * 0.1, 0.0]]);
        p1.emitter = make_uuid(i + 100);
        p1.particle_serial = Some((i as u32) + 1);
        p1.strip_serial = 1;
        p1.points[0].serial = 1;
        p1.points[1].serial = 2;
        mixed.push(p1);
    }
    // Second strip for emitter 1 with strictly advancing serials.
    let mut s1_next = strip(&[[0.2, 0.0, 0.0], [1.2, 0.0, 0.0]]);
    s1_next.emitter = make_uuid(1);
    s1_next.strip_serial = 5;
    s1_next.points[0].serial = 5;
    s1_next.points[1].serial = 6;
    mixed.push(s1_next);

    // Warm up scratch and verify zero pointer/capacity growth across repeated frames.
    let mut chunks = Vec::new();
    trails::fill_frame_sorted(&mixed, &cam, 1.0, &[], &[], &mut scratch, &mut chunks).unwrap();
    let warm_ptr = scratch.order.as_ptr();
    let warm_cap = scratch.order.capacity();
    assert!(warm_cap >= mixed.len());
    for _ in 0..16 {
        trails::fill_frame_sorted(&mixed, &cam, 1.0, &[], &[], &mut scratch, &mut chunks).unwrap();
        assert_eq!(scratch.order.as_ptr(), warm_ptr);
        assert_eq!(scratch.order.capacity(), warm_cap);
    }

    // Duplicate (emitter, particle_serial, strip_serial) rejected even on empty strips.
    let mut dup_empty = vec![strip(&[]), strip(&[])];
    dup_empty[0].strip_serial = 7;
    dup_empty[1].strip_serial = 7;
    assert!(
        trails::validate_with_scratch(&dup_empty, &mut scratch.order)
            .unwrap_err()
            .contains("duplicate strip")
    );

    // Out-of-order point serial across strips of same history rejected identically.
    let mut out_of_order = vec![
        strip(&[[0.0, 0.0, 0.0], [1.0, 0.0, 0.0]]),
        strip(&[[1.0, 0.0, 0.0], [2.0, 0.0, 0.0]]),
    ];
    out_of_order[0].strip_serial = 10;
    out_of_order[0].points[0].serial = 10;
    out_of_order[0].points[1].serial = 11;
    out_of_order[1].strip_serial = 2;
    out_of_order[1].points[0].serial = 2;
    out_of_order[1].points[1].serial = 3;
    assert!(
        trails::validate_with_scratch(&out_of_order, &mut scratch.order)
            .unwrap_err()
            .contains("invalid point serial")
    );

    // Exceeding MAX_EMITTERS (32) standalone emitters rejected.
    let too_many_standalone: Vec<TrailRenderStrip> = (0..=trails::MAX_EMITTERS)
        .map(|i| {
            let mut s = strip(&[[0.0, 0.0, 0.0], [1.0, 0.0, 0.0]]);
            s.emitter = make_uuid(i + 1);
            s
        })
        .collect();
    assert!(
        trails::validate_with_scratch(&too_many_standalone, &mut scratch.order)
            .unwrap_err()
            .contains("owner/history bounds")
    );

    // Exceeding 256 particle histories on a single owner rejected.
    let too_many_histories: Vec<TrailRenderStrip> = (0..257u32)
        .map(|p| {
            let mut s = strip(&[[0.0, 0.0, 0.0], [1.0, 0.0, 0.0]]);
            s.emitter = make_uuid(1);
            s.particle_serial = Some(p);
            s
        })
        .collect();
    assert!(
        trails::validate_with_scratch(&too_many_histories, &mut scratch.order)
            .unwrap_err()
            .contains("owner/history bounds")
    );

    // Exceeding 64 particle owners rejected.
    let too_many_particle_owners: Vec<TrailRenderStrip> = (0..65usize)
        .map(|i| {
            let mut s = strip(&[[0.0, 0.0, 0.0], [1.0, 0.0, 0.0]]);
            s.emitter = make_uuid(i + 1);
            s.particle_serial = Some(1);
            s
        })
        .collect();
    assert!(
        trails::validate_with_scratch(&too_many_particle_owners, &mut scratch.order)
            .unwrap_err()
            .contains("owner/history bounds")
    );

    // Exceeding 64 points on a single particle history rejected.
    let mut big_particle = strip(&[]);
    big_particle.particle_serial = Some(1);
    big_particle.points = (1..=65u32)
        .map(|i| TrailRenderPoint {
            serial: i,
            position: [i as f32 * 0.1, 0.0, 0.0],
            width: 0.2,
            color: [1.0; 4],
            u: (i - 1) as f32 / 64.0,
        })
        .collect();
    assert!(
        trails::validate_with_scratch(&[big_particle], &mut scratch.order)
            .unwrap_err()
            .contains("per-history point bounds")
    );
}
