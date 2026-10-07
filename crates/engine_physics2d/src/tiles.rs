//! Authored solid-cell collision. One stable entity owns one bounded compound collider.
use crate::{BodyKind2d, Collider2d, ColliderShape2d, RigidBody2d, types::bounded};
use engine_core::{Component, EngineBuilder, Transform};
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
    Ok(())
}

/// Horizontal runs merge adjacent tiles, avoiding redundant internal vertical seams.
/// Stable row/run order also pins compound child IDs across targets and rebuilds.
pub(crate) fn shape(tile: &TileCollider2d, transform: &Transform) -> ColliderBuilder {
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
            while x < width && cells[x] {
                x += 1;
            }
            let run_width = (x - start) as f32 * cell[0];
            let center = Vector::new(
                start as f32 * cell[0] + run_width * 0.5,
                -(row as f32 + 0.5) * cell[1],
            );
            parts.push((
                Pose::from_translation(center),
                SharedShape::cuboid(run_width * 0.5, cell[1] * 0.5),
            ));
        }
    }
    ColliderBuilder::compound(parts)
}

pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_component::<TileCollider2d>(TILE_COLLIDER2D, json!({
        "requires":[crate::RIGID_BODY2D, crate::COLLIDER2D, "engine.transform3d@1"],
        "description":"Fixed compound of solid rectangular cells. Origin top-left; row 0 top, +X right, -Y down. Collider box shape is replaced; sensor/material/masks remain active. One UUID per grid, not per tile. Reconcile edits before physics2d.step.",
        "fields":{
            "size":{"type":"integer_array","length":2,"minimum":1,"maximum":128},
            "cell_size":{"type":"number_array","length":2,"minimum":0.01,"maximum":100},
            "cells":{"type":"boolean_array","max_items":MAX_TILE_CELLS2D}
        },
        "scene_cell_limit":MAX_SCENE_TILE_CELLS2D
    }), validate)?;
    Ok(())
}
