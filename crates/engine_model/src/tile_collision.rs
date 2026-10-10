//! Shared authored cell geometry for level-map preparation and 2D physics.
use serde::{Deserialize, Serialize};

/// Overrides one occupied cell's full rectangular collision. Coordinates are
/// relative to its top-left: X in 0..1 and Y in -1..0. One-way geometry remains
/// solid to ordinary physics and queries; characters apply the top-only policy.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum TileCollisionShape {
    Polygon { vertices: Vec<[f32; 2]> },
    // An empty struct variant retains deny_unknown_fields; Serde's internally
    // tagged unit variants otherwise ignore unexpected payload properties.
    OneWayTop {},
}

pub fn validate_tile_collision_shape(shape: &TileCollisionShape) -> Result<(), String> {
    if let TileCollisionShape::Polygon { vertices } = shape {
        crate::validate_convex_polygon2d(vertices, 8)?;
        if vertices
            .iter()
            .any(|point| !(0.0..=1.0).contains(&point[0]) || !(-1.0..=0.0).contains(&point[1]))
        {
            return Err(
                "Tile polygon vertices must remain inside the normalized cell: X 0..1, Y -1..0"
                    .into(),
            );
        }
    }
    Ok(())
}
