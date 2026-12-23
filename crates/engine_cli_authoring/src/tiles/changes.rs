//! Complete cell comparisons for an authored map replacement. Resolution stays
//! in engine_features; this module only classifies the before/after evidence.
use super::tile_error;
use crate::CliError;
use engine_features::{LevelMap, ResolvedTileCell};
use serde::Serialize;
use std::collections::BTreeMap;

#[derive(Default)]
struct CellVersions {
    before: Option<ResolvedTileCell>,
    after: Option<ResolvedTileCell>,
}

/// Coordinates, rather than flat indices, preserve the meaning of changes when
/// a replacement changes map width. Missing rows describe removed/added bounds.
#[derive(Debug, Serialize)]
struct TileCellChange {
    cell: [u32; 2],
    before: Option<ResolvedTileCell>,
    after: Option<ResolvedTileCell>,
    source_changed: bool,
    visual_changed: bool,
    solid_changed: bool,
    resolution_changed: bool,
}

#[derive(Debug, Default, Serialize)]
pub(super) struct TileChanges {
    compared_cells: usize,
    changed_cells: usize,
    source_cells: usize,
    visual_cells: usize,
    solid_cells: usize,
    resolution_cells: usize,
    cells: Vec<TileCellChange>,
}

fn cell_definition<'a>(
    map: Option<&'a LevelMap>,
    cell: Option<&ResolvedTileCell>,
) -> Option<&'a engine_features::TileDefinition> {
    map?.tileset.tiles.get(cell?.tile.as_ref()?)
}

fn same_cell_presentation(before: &LevelMap, after: &LevelMap) -> bool {
    before.tileset.texture == after.tileset.texture
        && before.tileset.atlas_columns == after.tileset.atlas_columns
        && before.tileset.atlas_rows == after.tileset.atlas_rows
        && before.cell_size == after.cell_size
        && before.tint == after.tint
        && before.layer == after.layer
        && before.filter == after.filter
}

/// Only the animation selected by the resolved terrain frame affects this cell.
/// Unused clips remain validated source, but do not inflate changed-cell evidence.
fn cell_animation<'a>(
    map: Option<&'a LevelMap>,
    cell: Option<&ResolvedTileCell>,
) -> Option<(&'a engine_features::TileAnimationClip, bool)> {
    let map = map?;
    let frame = cell?.frame?;
    map.tileset
        .frame_animations
        .iter()
        .find(|animation| animation.base_frame == frame)
        .map(|animation| (&animation.clip, map.animation_autoplay))
}

pub(super) fn cell_changes(
    original: Option<&LevelMap>,
    candidate: &LevelMap,
    resolved: &[ResolvedTileCell],
) -> Result<TileChanges, CliError> {
    let before = original
        .map(engine_features::resolve_level_map)
        .transpose()
        .map_err(tile_error)?
        .unwrap_or_default();
    // The union contains at most two bounded maps (8192 cells). Sorting Y then X
    // gives the same row-major order even when either rectangle changes shape.
    let mut coordinates = BTreeMap::<(u32, u32), CellVersions>::new();
    for cell in before {
        let coordinate = (cell.cell[1], cell.cell[0]);
        coordinates.entry(coordinate).or_default().before = Some(cell);
    }
    for cell in resolved {
        coordinates
            .entry((cell.cell[1], cell.cell[0]))
            .or_default()
            .after = Some(cell.clone());
    }
    let same_presentation = original.is_some_and(|map| same_cell_presentation(map, candidate));
    let same_geometry = original.is_some_and(|map| map.cell_size == candidate.cell_size);
    let mut changes = TileChanges {
        compared_cells: coordinates.len(),
        ..Default::default()
    };
    for ((y, x), CellVersions { before, after }) in coordinates {
        let old = before.as_ref();
        let new = after.as_ref();
        let animation_changed =
            cell_animation(original, old) != cell_animation(Some(candidate), new);
        let source_changed = old.map(|cell| &cell.tile) != new.map(|cell| &cell.tile)
            || cell_definition(original, old) != cell_definition(Some(candidate), new)
            || animation_changed;
        let old_frame = old.and_then(|cell| cell.frame);
        let new_frame = new.and_then(|cell| cell.frame);
        let visual_changed = old_frame != new_frame
            || animation_changed
            || ((old_frame.is_some() || new_frame.is_some()) && !same_presentation);
        let old_solid = old.is_some_and(|cell| cell.solid);
        let new_solid = new.is_some_and(|cell| cell.solid);
        let solid_changed = old_solid != new_solid
            || old.and_then(|cell| cell.collision.as_ref())
                != new.and_then(|cell| cell.collision.as_ref())
            || ((old_solid || new_solid) && !same_geometry);
        let resolution_changed = old.and_then(|cell| cell.terrain.as_ref())
            != new.and_then(|cell| cell.terrain.as_ref());
        if !(source_changed || visual_changed || solid_changed || resolution_changed) {
            continue;
        }
        changes.source_cells += usize::from(source_changed);
        changes.visual_cells += usize::from(visual_changed);
        changes.solid_cells += usize::from(solid_changed);
        changes.resolution_cells += usize::from(resolution_changed);
        changes.cells.push(TileCellChange {
            cell: [x, y],
            before,
            after,
            source_changed,
            visual_changed,
            solid_changed,
            resolution_changed,
        });
    }
    changes.changed_cells = changes.cells.len();
    Ok(changes)
}
