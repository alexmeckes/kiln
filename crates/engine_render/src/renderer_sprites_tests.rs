use super::{sprite_entity, sprites};
use glam::{Mat4, Quat, Vec3};

#[test]
fn visibility_rejects_each_clip_plane_but_keeps_intersecting_geometry() {
    let mut entities = Vec::new();
    for (id, position) in [
        ("left", [-3., 0., 0.5]),
        ("right", [3., 0., 0.5]),
        ("bottom", [0., -3., 0.5]),
        ("top", [0., 3., 0.5]),
        ("near", [0., 0., -2.]),
        ("far", [0., 0., 3.]),
        ("edge", [1.5, 0., 0.5]),
        ("large", [3., 0., 0.5]),
        ("crossing-near", [0., 0., 0.]),
    ] {
        let mut entity = sprite_entity(id, 0, position[2]);
        entity.translation = position;
        if id == "large" {
            entity.sprite.as_mut().unwrap().size = [8., 8.];
        }
        if id == "crossing-near" {
            entity.rotation = Quat::from_rotation_y(0.8).to_array();
        }
        entities.push(entity);
    }
    let frame = sprites::visible_quads(&entities, Mat4::IDENTITY).unwrap();
    assert_eq!(frame.statistics.culled_sprites, 6);
    assert_eq!(
        frame.quads.iter().map(|q| q.entity).collect::<Vec<_>>(),
        ["crossing-near", "edge", "large"]
    );
    // Picking remains a query of the complete geometry, independent of a view.
    assert_eq!(
        sprites::pick(
            &sprites::quads(&entities[..6]).unwrap(),
            Vec3::new(3., 0., 10.),
            -Vec3::Z
        ),
        Some("right")
    );
}

#[test]
fn visibility_uses_composed_corners_and_preserves_exact_instance_data() {
    let mut entity = sprite_entity("sheared-reflection", 3, 0.5);
    entity.world_matrix = Some(
        Mat4::from_cols_array_2d(&[
            [-2., 0.4, 0., 0.],
            [1., 2., 0., 0.],
            [0., 0., 1., 0.],
            [1.2, 0., 0.5, 1.],
        ])
        .to_cols_array_2d(),
    );
    let sprite = entity.sprite.as_mut().unwrap();
    sprite.anchor = [0.1, 0.8];
    sprite.flip_x = true;
    sprite.uv_rect = [0.2, 0.3, 0.6, 0.9];
    let entities = [entity];
    let full = sprites::quads(&entities).unwrap();
    let visible = sprites::visible_quads(&entities, Mat4::IDENTITY).unwrap();
    assert_eq!(visible.quads.len(), 1);
    assert_eq!(visible.quads[0].instance.model, full[0].instance.model);
    assert_eq!(visible.quads[0].instance.uv_rect, full[0].instance.uv_rect);
    assert_eq!(visible.quads[0].instance.tint, full[0].instance.tint);
}

#[test]
fn tile_chunks_skip_work_without_changing_cell_identity_or_painter_order() {
    let mut map = sprite_entity("map", 0, 0.5);
    map.sprite = None;
    map.translation = [-64., 64., 0.5];
    map.tilemap = Some(Box::new(engine_core::Tilemap {
        texture: "a".repeat(64),
        columns: 128,
        tiles: (0..16_384)
            .map(|i| (i != 63 * 128 + 63).then_some(0))
            .collect(),
        ..Default::default()
    }));
    let entities = [map];
    let full = sprites::quads(&entities).unwrap();
    let visible = sprites::visible_quads(&entities, Mat4::IDENTITY).unwrap();
    let expected: Vec<_> = (62..=65)
        .flat_map(|row| (62..=65).map(move |column| row * 128 + column))
        .filter(|index| *index != 63 * 128 + 63)
        .collect();
    assert_eq!(
        visible.quads.iter().map(|q| q.index).collect::<Vec<_>>(),
        expected
    );
    assert_eq!(visible.statistics.visited_tile_cells, 1024);
    assert_eq!(visible.statistics.skipped_tile_cells, 15_360);
    for quad in &visible.quads {
        let original = full.iter().find(|old| old.index == quad.index).unwrap();
        assert_eq!(quad.instance.model, original.instance.model);
        assert_eq!(quad.instance.uv_rect, original.instance.uv_rect);
    }
    let moved_view = Mat4::from_translation(Vec3::new(-500., 0., 0.));
    let moved = sprites::visible_quads(&entities, moved_view).unwrap();
    assert!(moved.quads.is_empty());
    assert_eq!(moved.statistics.visited_tile_cells, 0);
    assert_eq!(moved.statistics.skipped_tile_cells, 16_384);
    let overview =
        sprites::visible_quads(&entities, Mat4::from_scale(Vec3::new(0.01, 0.01, 1.))).unwrap();
    assert_eq!(overview.statistics.skipped_tile_cells, 0);
    assert_eq!(overview.statistics.visited_tile_cells, 16_384);
    assert_eq!(overview.quads.len(), full.len());
    for (actual, original) in overview.quads.iter().zip(&full) {
        assert_eq!(actual.index, original.index);
        assert_eq!(actual.instance.model, original.instance.model);
    }
}

#[test]
fn offscreen_admission_still_checks_complete_capacity_and_map_dimensions() {
    let mut map = sprite_entity("map", 0, 0.5);
    map.sprite = None;
    map.translation[0] = 1_000_000.;
    map.tilemap = Some(Box::new(engine_core::Tilemap {
        columns: 128,
        tiles: vec![None; engine_model::MAX_2D_QUADS + 1],
        ..Default::default()
    }));
    assert!(
        sprites::visible_quads(&[map.clone()], Mat4::IDENTITY)
            .err()
            .unwrap()
            .contains("65,536")
    );
    map.tilemap.as_mut().unwrap().tiles = vec![Some(0); 129];
    let frame = sprites::visible_quads(std::slice::from_ref(&map), Mat4::IDENTITY).unwrap();
    assert_eq!(
        frame.statistics.skipped_tile_cells, 129,
        "partial raw row counted once"
    );
    map.tilemap.as_mut().unwrap().columns = 0;
    assert!(sprites::visible_quads(&[map], Mat4::IDENTITY).is_err());
}

#[test]
fn perspective_and_large_camera_translation_keep_visible_geometry() {
    let mut entity = sprite_entity("visible", 0, -2.);
    let projection = Mat4::perspective_rh(0.8, 1., 0.1, 100.);
    assert_eq!(
        sprites::visible_quads(&[entity.clone()], projection)
            .unwrap()
            .quads
            .len(),
        1
    );
    entity.translation[2] = 2.;
    assert!(
        sprites::visible_quads(&[entity.clone()], projection)
            .unwrap()
            .quads
            .is_empty()
    );
    entity.translation = [1_000_000., 0., 0.5];
    let view = Mat4::from_translation(Vec3::new(-1_000_000., 0., 0.));
    assert_eq!(
        sprites::visible_quads(&[entity], view).unwrap().quads.len(),
        1
    );
}

/// A camera-plane sprite keeps the painter key (layer, world Z, UUID): the draw
/// path, which assembles with a view, and picking, which assembles without one,
/// order the same quads, including against an XY sprite in the same layer.
#[test]
fn camera_plane_sprites_paint_and_pick_in_one_world_z_order() {
    let mut entities = Vec::new();
    for (id, at, camera_plane) in [
        ("near-x", [2., 0., 1.], true),
        ("xy", [0., 0., 1.5], false),
        ("far-x", [-2., 0., 2.], true),
    ] {
        let mut entity = sprite_entity(id, 0, at[2]);
        entity.translation = at;
        if camera_plane {
            entity.sprite.as_mut().unwrap().orientation =
                engine_model::SpriteOrientation::CameraPlane;
        }
        entities.push(entity);
    }
    // Looking down -X, so view depth runs opposite to the authored world-Z order.
    let view = Mat4::perspective_rh(1.6, 1., 0.1, 100.)
        * Mat4::look_at_rh(Vec3::new(10., 0., 1.5), Vec3::new(0., 0., 1.5), Vec3::Y);
    fn order(quads: &[sprites::Quad<'_>]) -> Vec<String> {
        quads.iter().map(|q| q.entity.to_string()).collect()
    }
    let drawn = sprites::visible_quads(&entities, view).unwrap();
    let picked = sprites::quads(&entities).unwrap();
    assert_eq!(order(&drawn.quads), ["near-x", "xy", "far-x"]);
    assert_eq!(order(&drawn.quads), order(&picked));
}

#[test]
fn wave36_frustum_cull_2d_sprite_quads_culls_offscreen_keeps_edges_and_preserves_order() {
    let mut entities = Vec::new();
    for (id, layer, pos) in [
        ("off-left", 0, [-12.0, 0.0, 0.0]),
        ("vis-first", 0, [-0.5, 0.0, 0.0]),
        ("edge-right", 1, [2.1, 0.0, 0.0]),
        ("off-top", 1, [0.0, 12.0, 0.0]),
        ("vis-last", 2, [0.5, 0.25, 0.0]),
        ("off-far", 2, [0.0, 0.0, -40.0]),
    ] {
        let mut e = sprite_entity(id, layer, pos[2]);
        e.translation = pos;
        e.sprite.as_mut().unwrap().size = [1.0, 1.0];
        entities.push(e);
    }
    let mut quads = sprites::quads(&entities).unwrap();
    assert_eq!(quads.len(), 6);

    // Frustum = None must never cull anything.
    assert_eq!(sprites::cull_quads_against_frustum(&mut quads, None), 0);
    assert_eq!(quads.len(), 6);

    // Orthographic view covering x in [-2, 2], y in [-2, 2], z in [-10, 10].
    let view = Mat4::orthographic_rh(-2.0, 2.0, -2.0, 2.0, 0.1, 20.0)
        * Mat4::look_at_rh(Vec3::new(0.0, 0.0, 10.0), Vec3::ZERO, Vec3::Y);
    let frustum = super::gpu_bounds::FrustumPlanes::new(view);

    // Non-finite quad transform must never be culled.
    let mut non_finite = quads[0];
    non_finite.entity = "nan-safe";
    non_finite.instance.model[3][0] = f32::NAN;
    quads.push(non_finite);

    let culled = sprites::cull_quads_against_frustum(&mut quads, Some(&frustum));
    assert_eq!(culled, 3, "expected 3 off-screen quads culled");
    let remaining: Vec<&str> = quads.iter().map(|q| q.entity).collect();
    assert_eq!(
        remaining,
        ["vis-first", "edge-right", "vis-last", "nan-safe"],
        "partially visible edge, non-finite, and visible quads must preserve exact painter order"
    );
}
