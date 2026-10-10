//! Authored cell collision. One stable entity owns one bounded compound collider.
use crate::{BodyKind2d, Collider2d, ColliderShape2d, RigidBody2d, types::bounded};
use engine_core::{Component, EngineBuilder, Transform};
use engine_model::{TileCollisionShape, validate_tile_collision_shape};
use rapier2d::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::json;

pub const TILE_COLLIDER2D: &str = "engine.tile_collider2d@1";
pub const MAX_TILE_CELLS2D: usize = 4096;
pub const MAX_SCENE_TILE_CELLS2D: usize = 16384;

/// Row-major cells, top row first. Local origin is the grid's top-left corner;
/// cells extend right (+X) and downward (-Y). Transform scale multiplies cell size.
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct TileCollider2d {
    pub size: [u32; 2],
    pub cell_size: [f32; 2],
    pub cells: Vec<bool>,
    /// Optional row-major overrides. Null retains the legacy full/empty cell;
    /// a nonnull shape requires an occupied cell in `cells`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shapes: Option<Vec<Option<TileCollisionShape>>>,
}

impl TileCollider2d {
    pub fn has_one_way(&self) -> bool {
        self.shapes.as_ref().is_some_and(|shapes| {
            shapes
                .iter()
                .any(|shape| matches!(shape, Some(TileCollisionShape::OneWayTop {})))
        })
    }

    fn shape_at(&self, index: usize) -> Option<&TileCollisionShape> {
        self.shapes
            .as_ref()
            .and_then(|shapes| shapes.get(index))
            .and_then(Option::as_ref)
    }

    /// Validate the stable start coordinate of a contiguous one-way surface
    /// without constructing collider geometry (also used by checkpoint checks).
    pub(crate) fn one_way_run(&self, first_cell: [u32; 2]) -> Option<u32> {
        let [column, row] = first_cell;
        if column >= self.size[0] || row >= self.size[1] {
            return None;
        }
        let start = (row as usize)
            .checked_mul(self.size[0] as usize)?
            .checked_add(column as usize)?;
        let is_one_way = |index| {
            self.cells.get(index) == Some(&true)
                && matches!(self.shape_at(index), Some(TileCollisionShape::OneWayTop {}))
        };
        if !is_one_way(start) || (column > 0 && is_one_way(start - 1)) {
            return None;
        }
        let mut length = 1;
        while column + length < self.size[0] && is_one_way(start + length as usize) {
            length += 1;
        }
        Some(length)
    }
}

pub(crate) fn validate(tile: &TileCollider2d) -> Result<(), String> {
    let count = u64::from(tile.size[0]) * u64::from(tile.size[1]);
    if !tile.size.iter().all(|n| (1..=128).contains(n))
        || count > MAX_TILE_CELLS2D as u64
        || count != tile.cells.len() as u64
        || !tile.cell_size.iter().all(|n| bounded(*n, 0.01, 100.))
        || !tile.cells.iter().any(|solid| *solid)
    {
        return Err("Tile collision requires size 1..128 per axis, at most 4096 row-major cells of matching length, cell size 0.01..100, and at least one solid cell".into());
    }
    if let Some(shapes) = &tile.shapes {
        if shapes.len() != tile.cells.len() {
            return Err(
                "Tile collision shapes must match the complete row-major cells length".into(),
            );
        }
        for (index, shape) in shapes.iter().enumerate() {
            if let Some(shape) = shape {
                if !tile.cells[index] {
                    return Err(format!(
                        "Tile collision shape at cell {index} requires cells[{index}] to be true"
                    ));
                }
                validate_tile_collision_shape(shape)
                    .map_err(|error| format!("Tile collision shape at cell {index}: {error}"))?;
            }
        }
    }
    Ok(())
}

pub(crate) fn validate_geometry(
    tile: &TileCollider2d,
    body: &RigidBody2d,
    collider: &Collider2d,
    transform: &Transform,
) -> Result<(), String> {
    validate(tile)?;
    if body.kind != BodyKind2d::Fixed || collider.shape != ColliderShape2d::Box {
        return Err("Tile collision requires a fixed body and box collider; the tile compound replaces that box".into());
    }
    for axis in 0..2 {
        let extent = tile.size[axis] as f32 * tile.cell_size[axis] * transform.scale[axis];
        if !bounded(extent, 0.001, 100000.) {
            return Err(
                "Tile collision world extent must be finite and at most 100000 meters per axis"
                    .into(),
            );
        }
    }
    if let Some(shapes) = &tile.shapes {
        let cell = [
            tile.cell_size[0] * transform.scale[0],
            tile.cell_size[1] * transform.scale[1],
        ];
        for (index, shape) in shapes.iter().enumerate() {
            if let Some(TileCollisionShape::Polygon { vertices }) = shape {
                let scaled: Vec<_> = vertices
                    .iter()
                    .map(|point| [point[0] * cell[0], point[1] * cell[1]])
                    .collect();
                engine_model::validate_convex_polygon2d(&scaled, 8)
                    .map_err(|error| format!("Scaled tile polygon at cell {index}: {error}"))?;
            }
        }
    }
    if tile.has_one_way() {
        let up = glam::Quat::from_array(transform.rotation) * glam::Vec3::Y;
        if (up - glam::Vec3::Y).length_squared() > 1e-8 {
            return Err("Tile maps with one-way top surfaces must remain world-upright".into());
        }
    }
    Ok(())
}

/// Exact reusable decomposition for the persistent compound and character-only
/// filtered queries. `first_cell` identifies one contiguous horizontal surface.
pub(crate) struct TileCollisionPart {
    pub pose: Pose,
    pub shape: SharedShape,
    pub first_cell: [u32; 2],
    pub one_way: bool,
}

/// Full boxes and one-way tops merge into separate horizontal runs. Polygons
/// remain individual cells. Row/start order pins both child and support identity.
pub(crate) fn collision_parts(
    tile: &TileCollider2d,
    transform: &Transform,
) -> Result<Vec<TileCollisionPart>, String> {
    let width = tile.size[0] as usize;
    let cell = [
        tile.cell_size[0] * transform.scale[0],
        tile.cell_size[1] * transform.scale[1],
    ];
    let mut parts = Vec::new();
    for (row, cells) in tile.cells.chunks_exact(width).enumerate() {
        let mut x = 0;
        while x < width {
            if !cells[x] {
                x += 1;
                continue;
            }
            let start = x;
            let index = row * width + x;
            if let Some(TileCollisionShape::Polygon { vertices }) = tile.shape_at(index) {
                let points = vertices
                    .iter()
                    .map(|point| Vector::new(point[0] * cell[0], point[1] * cell[1]))
                    .collect();
                let polygon =
                    rapier2d::parry::shape::ConvexPolygon::from_convex_polyline_unmodified(points)
                        .ok_or_else(|| format!("Cannot construct tile polygon at cell {index}"))?;
                parts.push(TileCollisionPart {
                    pose: Pose::from_translation(Vector::new(
                        x as f32 * cell[0],
                        -(row as f32) * cell[1],
                    )),
                    shape: SharedShape::new(polygon),
                    first_cell: [x as u32, row as u32],
                    one_way: false,
                });
                x += 1;
                continue;
            }
            let one_way = matches!(tile.shape_at(index), Some(TileCollisionShape::OneWayTop {}));
            while x < width
                && cells[x]
                && match tile.shape_at(row * width + x) {
                    None => !one_way,
                    Some(TileCollisionShape::OneWayTop {}) => one_way,
                    Some(TileCollisionShape::Polygon { .. }) => false,
                }
            {
                x += 1;
            }
            let run_width = (x - start) as f32 * cell[0];
            let center = Vector::new(
                start as f32 * cell[0] + run_width * 0.5,
                -(row as f32 + 0.5) * cell[1],
            );
            parts.push(TileCollisionPart {
                pose: Pose::from_translation(center),
                shape: SharedShape::cuboid(run_width * 0.5, cell[1] * 0.5),
                first_cell: [start as u32, row as u32],
                one_way,
            });
        }
    }
    Ok(parts)
}

pub(crate) fn shape(
    tile: &TileCollider2d,
    transform: &Transform,
) -> Result<ColliderBuilder, String> {
    Ok(ColliderBuilder::compound(
        collision_parts(tile, transform)?
            .into_iter()
            .map(|part| (part.pose, part.shape))
            .collect(),
    ))
}

pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_component::<TileCollider2d>(TILE_COLLIDER2D, json!({
        "requires":[crate::RIGID_BODY2D, crate::COLLIDER2D, "engine.transform3d@1"],
        "description":"Fixed compound of occupied cells, with optional normalized convex polygons or character-only one-way top runs. Origin top-left; row 0 top, +X right, -Y down. Collider box shape is replaced; sensor/material/masks remain active. One UUID per grid. Maps containing one-way tops must remain world-upright. Reconcile edits before physics2d.step.",
        "fields":{
            "size":{"type":"integer_array","length":2,"minimum":1,"maximum":128},
            "cell_size":{"type":"number_array","length":2,"minimum":0.01,"maximum":100},
            "cells":{"type":"boolean_array","max_items":MAX_TILE_CELLS2D},
            "shapes":{"type":"array","optional":true,"max_items":MAX_TILE_CELLS2D,"description":"Complete row-major overrides; null preserves legacy full/empty cell. Nonnull requires occupied cell: {kind:polygon,vertices:3..8 strictly convex counterclockwise XY points inside X0..1,Y-1..0} or {kind:one_way_top}. Adjacent one-way cells merge into one horizontal support/drop surface."}
        },
        "scene_cell_limit":MAX_SCENE_TILE_CELLS2D
    }), validate)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slope() -> TileCollisionShape {
        TileCollisionShape::Polygon {
            vertices: vec![[0., -1.], [1., -1.], [1., 0.]],
        }
    }

    fn grid() -> TileCollider2d {
        TileCollider2d {
            size: [8, 2],
            cell_size: [1., 1.],
            cells: vec![
                true, true, true, true, true, false, true, true, false, false, false, true, true,
                false, false, false,
            ],
            shapes: Some(vec![
                None,
                None,
                Some(slope()),
                Some(TileCollisionShape::OneWayTop {}),
                Some(TileCollisionShape::OneWayTop {}),
                None,
                Some(TileCollisionShape::OneWayTop {}),
                Some(TileCollisionShape::OneWayTop {}),
                None,
                None,
                None,
                Some(TileCollisionShape::OneWayTop {}),
                Some(TileCollisionShape::OneWayTop {}),
                None,
                None,
                None,
            ]),
        }
    }

    fn validate_world(tile: &TileCollider2d, transform: &Transform) -> Result<(), String> {
        validate_geometry(
            tile,
            &RigidBody2d {
                kind: BodyKind2d::Fixed,
                ..Default::default()
            },
            &Collider2d::default(),
            transform,
        )
    }

    #[test]
    fn mixed_geometry_preserves_row_major_parts_and_independent_one_way_runs() {
        let tile = grid();
        let transform = Transform {
            scale: [2., 3., 1.],
            ..Default::default()
        };
        validate_world(&tile, &transform).unwrap();
        let parts = collision_parts(&tile, &transform).unwrap();
        assert_eq!(
            parts
                .iter()
                .map(|part| (part.first_cell, part.one_way))
                .collect::<Vec<_>>(),
            vec![
                ([0, 0], false),
                ([2, 0], false),
                ([3, 0], true),
                ([6, 0], true),
                ([3, 1], true)
            ]
        );
        assert_eq!(parts[1].pose.translation, Vector::new(4., 0.));
        assert_eq!(
            parts[1].shape.as_convex_polygon().unwrap().points(),
            &[
                Vector::new(0., -3.),
                Vector::new(2., -3.),
                Vector::new(2., 0.)
            ]
        );
        assert_eq!(parts[2].pose.translation, Vector::new(8., -1.5));
        assert_eq!(tile.one_way_run([3, 0]), Some(2));
        assert_eq!(tile.one_way_run([6, 0]), Some(2));
        assert_eq!(tile.one_way_run([3, 1]), Some(2));
        for cell in [[4, 0], [7, 0], [0, 0], [2, 0], [5, 0], [8, 0], [3, 2]] {
            assert_eq!(
                tile.one_way_run(cell),
                None,
                "Invalid support start {cell:?}"
            );
        }
    }

    #[test]
    fn legacy_boolean_cells_keep_their_wire_shape_and_horizontal_compound() {
        let original = json!({"size":[3,1],"cell_size":[1.,1.],"cells":[true,true,false]});
        let tile: TileCollider2d = serde_json::from_value(original.clone()).unwrap();
        assert_eq!(serde_json::to_value(&tile).unwrap(), original);
        assert!(!tile.has_one_way());
        let parts = collision_parts(&tile, &Transform::default()).unwrap();
        assert_eq!(parts.len(), 1);
        assert_eq!(parts[0].first_cell, [0, 0]);
        assert_eq!(
            parts[0].shape.as_cuboid().unwrap().half_extents,
            Vector::new(1., 0.5)
        );
    }

    #[test]
    fn shape_overrides_require_occupied_cells_complete_dimensions_and_valid_polygons() {
        let mut tile = grid();
        tile.shapes.as_mut().unwrap().pop();
        assert!(validate(&tile).is_err());
        let mut tile = grid();
        tile.shapes.as_mut().unwrap()[5] = Some(TileCollisionShape::OneWayTop {});
        assert!(validate(&tile).is_err());
        for vertices in [
            vec![[0., 0.], [1., 0.], [1., -1.]],
            vec![[0., -1.], [1.1, -1.], [1., 0.]],
            vec![[0., -1.], [1., -1.], [0.5, -1.]],
        ] {
            let mut tile = grid();
            tile.shapes.as_mut().unwrap()[2] = Some(TileCollisionShape::Polygon { vertices });
            assert!(validate(&tile).is_err());
        }
    }

    #[test]
    fn rotated_slopes_are_allowed_but_one_way_maps_and_scaled_degeneracy_are_rejected() {
        let mut tile = grid();
        let rotated = Transform {
            rotation: glam::Quat::from_rotation_z(0.3).to_array(),
            ..Default::default()
        };
        assert!(validate_world(&tile, &rotated).is_err());
        for shape in tile.shapes.as_mut().unwrap() {
            if matches!(shape, Some(TileCollisionShape::OneWayTop {})) {
                *shape = None;
            }
        }
        validate_world(&tile, &rotated).unwrap();
        let too_small = Transform {
            scale: [0.001, 0.001, 1.],
            ..Default::default()
        };
        // The complete grid still meets the 0.001 world-extent minimum; its
        // individual polygon edges do not, so reject scaled geometry itself.
        tile.cell_size = [0.5, 0.5];
        assert!(validate_world(&tile, &too_small).is_err());
    }
}
