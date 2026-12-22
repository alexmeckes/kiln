//! Named tiles and guarded level preparation share one authored source. Generated
//! render/physics components are an exact projection, never a second editable map.
use engine_core::{Component, EngineBuilder, Tilemap};
pub use engine_model::TileCollisionShape;
use engine_model::{AssetKind, AssetPathSegment, AssetReferenceDeclaration, Diagnostic, Scene};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

mod prepare;
mod terrain;
pub use prepare::{TileEdit, prepare_level_map};
pub(crate) use terrain::frames_with_neighbors_validated;
pub use terrain::{
    ResolvedTerrainCell, ResolvedTileCell, TerrainMode, TerrainRule, TerrainSummary,
    legal_terrain_masks, level_map_terrain_summary, resolve_level_map,
};

pub const LEVEL_MAP: &str = "engine.level_map@1";
pub const MAX_LEVEL_CELLS: usize = 4096;
pub const MAX_LEVEL_MAPS: usize = 16;
pub const LEVEL_DERIVED_COMPONENTS: [&str; 4] = [
    "engine.tilemap@1",
    "engine.tile_collider2d@1",
    "engine.rigid_body2d@1",
    "engine.collider2d@1",
];

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct TileDefinition {
    pub frame: u32,
    #[serde(default)]
    pub solid: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub collision: Option<TileCollisionShape>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terrain: Option<TerrainRule>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Tileset {
    pub texture: String,
    pub atlas_columns: u32,
    pub atlas_rows: u32,
    pub tiles: BTreeMap<String, TileDefinition>,
    /// Explicit unique base frames. Animation follows terrain resolution.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub frame_animations: Vec<crate::TileFrameAnimation>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct RoomStamp {
    pub size: [u32; 2],
    pub cells: Vec<Option<String>>,
}
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct LevelMap {
    pub tileset: Tileset,
    pub size: [u32; 2],
    pub cell_size: [f32; 2],
    pub cells: Vec<Option<String>>,
    #[serde(default)]
    pub stamps: BTreeMap<String, RoomStamp>,
    #[serde(default)]
    pub layer: i32,
    #[serde(default = "white")]
    pub tint: [f32; 4],
    #[serde(default = "nearest")]
    pub filter: String,
    #[serde(default = "enabled", skip_serializing_if = "is_enabled")]
    pub animation_autoplay: bool,
}
fn enabled() -> bool {
    true
}
fn is_enabled(value: &bool) -> bool {
    *value
}
fn white() -> [f32; 4] {
    [1.; 4]
}
fn nearest() -> String {
    "nearest".into()
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct TileDiagnostic {
    pub code: String,
    pub path: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cell: Option<[u32; 2]>,
}
impl std::fmt::Display for TileDiagnostic {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(out, "{}: {} ({})", self.code, self.message, self.path)
    }
}
impl std::error::Error for TileDiagnostic {}
fn error(
    code: &str,
    path: impl Into<String>,
    message: &str,
    cell: Option<[u32; 2]>,
) -> TileDiagnostic {
    TileDiagnostic {
        code: code.into(),
        path: path.into(),
        message: message.into(),
        cell,
    }
}
fn name_valid(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_.-".contains(&c))
}
fn check_cells(
    size: [u32; 2],
    cells: &[Option<String>],
    tiles: &BTreeMap<String, TileDefinition>,
    path: &str,
) -> Result<(), TileDiagnostic> {
    let count = u64::from(size[0]) * u64::from(size[1]);
    if !size.iter().all(|n| (1..=128).contains(n))
        || count > MAX_LEVEL_CELLS as u64
        || count != cells.len() as u64
    {
        return Err(error(
            "tiles_dimensions",
            format!("{path}/size"),
            "Size must be 1..128 per axis with at most 4096 complete row-major cells",
            None,
        ));
    }
    for (index, tile) in cells.iter().enumerate() {
        if let Some(tile) = tile
            && !tiles.contains_key(tile)
        {
            return Err(error(
                "tiles_unknown_tile",
                format!("{path}/cells/{index}"),
                &format!("Unknown tile '{tile}'"),
                Some([index as u32 % size[0], index as u32 / size[0]]),
            ));
        }
    }
    Ok(())
}
/// Returns the first precise error. Scene validation also rejects independent
/// edits to any derived component, including when all solid cells are erased.
pub fn validate_level_map(map: &LevelMap) -> Result<(), TileDiagnostic> {
    if !crate::asset_id(&map.tileset.texture)
        || !(1..=256).contains(&map.tileset.atlas_columns)
        || !(1..=256).contains(&map.tileset.atlas_rows)
        || map.tileset.tiles.is_empty()
        || map.tileset.tiles.len() > 256
    {
        return Err(error(
            "tiles_tileset",
            "/tileset",
            "Tileset needs a texture SHA-256, 1..256 atlas axes and 1..256 named definitions",
            None,
        ));
    }
    crate::tile_animation::validate_definitions(map)?;
    for (name, tile) in &map.tileset.tiles {
        let path = format!("/tileset/tiles/{name}");
        if !name_valid(name)
            || tile.frame >= map.tileset.atlas_columns * map.tileset.atlas_rows
            || tile.tags.len() > 16
            || tile.tags.iter().any(|tag| !name_valid(tag))
            || tile.tags.iter().collect::<BTreeSet<_>>().len() != tile.tags.len()
        {
            return Err(error(
                "tiles_definition",
                path,
                "Names/tags use 1..64 ASCII letters, digits, '.', '_' or '-'; frames must be inside atlas, tags unique and at most 16",
                None,
            ));
        }
        if let Some(rule) = &tile.terrain {
            terrain::validate_rule(
                rule,
                map.tileset.atlas_columns * map.tileset.atlas_rows,
                &format!("{path}/terrain"),
            )?;
        }
        if let Some(collision) = &tile.collision {
            if !tile.solid {
                return Err(error(
                    "tiles_collision",
                    format!("{path}/collision"),
                    "A collision override requires solid:true",
                    None,
                ));
            }
            engine_model::validate_tile_collision_shape(collision).map_err(|message| {
                error(
                    "tiles_collision",
                    format!("{path}/collision"),
                    &message,
                    None,
                )
            })?;
        }
    }
    if !map
        .cell_size
        .iter()
        .all(|n| n.is_finite() && (0.01..=100.).contains(n))
        || !(-10000..=10000).contains(&map.layer)
        || !map
            .tint
            .iter()
            .all(|n| n.is_finite() && (0.0..=1.).contains(n))
        || !matches!(map.filter.as_str(), "nearest" | "linear")
    {
        return Err(error(
            "tiles_presentation",
            "",
            "Cell size must be 0.01..100; layer +/-10000, tint 0..1 and filter nearest/linear",
            None,
        ));
    }
    check_cells(map.size, &map.cells, &map.tileset.tiles, "")?;
    if map.stamps.len() > 64
        || map
            .stamps
            .values()
            .map(|stamp| stamp.cells.len())
            .sum::<usize>()
            > 16384
    {
        return Err(error(
            "tiles_stamp_capacity",
            "/stamps",
            "At most 64 stamps and 16384 total stamp cells",
            None,
        ));
    }
    for (name, stamp) in &map.stamps {
        if !name_valid(name) {
            return Err(error(
                "tiles_stamp_name",
                "/stamps",
                "Stamp name must be a bounded identifier",
                None,
            ));
        }
        check_cells(
            stamp.size,
            &stamp.cells,
            &map.tileset.tiles,
            &format!("/stamps/{name}"),
        )?;
    }
    Ok(())
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct LevelMapSummary {
    pub size: [u32; 2],
    pub occupied_cells: usize,
    pub solid_cells: usize,
    pub tags: BTreeMap<String, Vec<[u32; 2]>>,
}
pub fn level_map_summary(map: &LevelMap) -> Result<LevelMapSummary, TileDiagnostic> {
    validate_level_map(map)?;
    let mut out = LevelMapSummary {
        size: map.size,
        occupied_cells: 0,
        solid_cells: 0,
        tags: BTreeMap::new(),
    };
    for (i, name) in map.cells.iter().enumerate() {
        if let Some(name) = name {
            let tile = &map.tileset.tiles[name];
            out.occupied_cells += 1;
            out.solid_cells += usize::from(tile.solid);
            for tag in &tile.tags {
                out.tags
                    .entry(tag.clone())
                    .or_default()
                    .push([i as u32 % map.size[0], i as u32 / map.size[0]]);
            }
        }
    }
    Ok(out)
}
/// Fixed physics wire contracts are deliberately derived here without depending
/// on Rapier. A selected application must register Physics2dPlugin to admit solids.
/// All fields are explicit so runtime default normalization preserves ownership.
pub fn level_map_components(map: &LevelMap) -> Result<BTreeMap<String, Value>, TileDiagnostic> {
    validate_level_map(map)?;
    let encode = |value: Result<Value, serde_json::Error>| {
        value.map_err(|_| error("tiles_encoding", "", "Cannot encode level map", None))
    };
    let tilemap = Tilemap {
        texture: map.tileset.texture.clone(),
        tile_size: map.cell_size,
        atlas_columns: map.tileset.atlas_columns,
        atlas_rows: map.tileset.atlas_rows,
        columns: map.size[0],
        tiles: terrain::frames_validated(map),
        tint: map.tint,
        layer: map.layer,
        filter: map.filter.clone(),
    };
    let mut out = BTreeMap::from([
        (LEVEL_MAP.into(), encode(serde_json::to_value(map))?),
        (
            "engine.tilemap@1".into(),
            encode(serde_json::to_value(tilemap))?,
        ),
    ]);
    let cells: Vec<_> = map
        .cells
        .iter()
        .map(|name| {
            name.as_ref()
                .is_some_and(|name| map.tileset.tiles[name].solid)
        })
        .collect();
    if cells.iter().any(|solid| *solid) {
        let shapes: Vec<_> = map
            .cells
            .iter()
            .map(|name| {
                name.as_ref()
                    .and_then(|name| map.tileset.tiles[name].collision.clone())
            })
            .collect();
        let mut collision = json!({"size":map.size,"cell_size":map.cell_size,"cells":cells});
        // Preserve legacy projection bytes when every occupied cell is a full
        // box, including maps with unused special definitions in their tileset.
        if shapes.iter().any(Option::is_some) {
            collision["shapes"] = encode(serde_json::to_value(shapes))?;
        }
        out.insert("engine.tile_collider2d@1".into(), collision);
        out.insert("engine.rigid_body2d@1".into(), json!({"kind":"fixed","mass":1.,"velocity":[0.,0.],"angular_velocity":0.,"gravity_scale":1.,"lock_rotation":false}));
        out.insert("engine.collider2d@1".into(), json!({"shape":"box","sensor":false,"friction":0.6_f32,"restitution":0.,"memberships":u32::MAX,"filter":u32::MAX}));
    }
    Ok(out)
}
pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_component::<LevelMap>(LEVEL_MAP, json!({
        "requires":["engine.transform3d@1","engine.tilemap@1"],
        "description":"Named reusable tileset, row-major map and room stamps. Top-left local origin; +X right, -Y down. Owns tilemap and optional fixed 2D collision components; edits must regenerate the complete projection with engine tiles prepare.",
        "fields":{
            "tileset":{"texture":"texture asset SHA-256","atlas_columns":"1..256","atlas_rows":"1..256","tiles":"1..256 identifier keys -> {frame: atlas index, solid: boolean, collision?: {kind:polygon,vertices:3..8 strictly convex counterclockwise points X0..1,Y-1..0}|{kind:one_way_top}, tags: up to16 unique identifiers, terrain?: {group: identifier, mode: cardinal|blob, frames: complete canonical decimal mask -> atlas frame}}. Collision override requires solid:true; absent means full cell. One-way maps must remain world-upright; ordinary physics/rays still see full occupied cells.","frame_animations":crate::tile_animation::tile_frame_animations_schema()},
            "size":{"type":"integer_array","length":2,"minimum":1,"maximum":128},
            "cell_size":{"type":"number_array","length":2,"minimum":0.01,"maximum":100},
            "cells":{"type":"array","max_length":MAX_LEVEL_CELLS,"items":"named tile or null, complete row-major rectangle"},
            "stamps":{"type":"object","max_properties":64,"description":"identifier -> {size:[width,height],cells:[named tile|null]}; at most16384 total cells"},
            "layer":{"type":"integer","minimum":-10000,"maximum":10000,"default":0},
            "tint":{"type":"number_array","length":4,"minimum":0,"maximum":1,"default":[1,1,1,1]},
            "filter":{"enum":["nearest","linear"],"default":"nearest"},
            "animation_autoplay":{"type":"boolean","default":true,"description":"Initial shared tile-animation clock playback; existing clocks require explicit runtime controls."}
        },
        "terrain_rules":{
            "connection":"Only terrain-annotated definitions with equal group connect; semantic names and modes may differ. Empty, outside and manual cells disconnect. Frame resolution never changes cells, solid flags or tags.",
            "group":"1..64 ASCII letters, digits, '.', '_' or '-'",
            "bits":{"north":1,"east":2,"south":4,"west":8,"north_east":16,"south_east":32,"south_west":64,"north_west":128},
            "diagonals":"Blob diagonals connect only when both adjacent cardinals connect",
            "cardinal_masks":legal_terrain_masks(TerrainMode::Cardinal),
            "blob_masks":legal_terrain_masks(TerrainMode::Blob),
            "coverage":"Exactly16 cardinal or47 blob masks; every frame inside the atlas, including unused rules; no fallback. Base frame remains required and is used only by manual tiles."
        }
    }), |map| validate_level_map(map).map_err(|error| error.to_string()))?;
    builder.register_component_asset_references(
        LEVEL_MAP,
        vec![AssetReferenceDeclaration::new(
            AssetKind::Texture,
            vec![
                AssetPathSegment::field("tileset"),
                AssetPathSegment::field("texture"),
            ],
        )],
    )?;
    builder
        .model_registry_mut()
        .register_scene_validator("engine.level_map.projection@1", validate_scene)?;
    Ok(())
}
fn validate_scene(scene: &Scene) -> Vec<Diagnostic> {
    let mut out = vec![];
    let mut count = 0;
    let mut cells = 0;
    for (id, entity) in &scene.entities {
        let Some(value) = entity.components.get(LEVEL_MAP) else {
            continue;
        };
        count += 1;
        let Ok(map) = <LevelMap as serde::Deserialize>::deserialize(value) else {
            continue;
        };
        let Ok(expected) = level_map_components(&map) else {
            continue;
        };
        cells += map.cells.len();
        for component in LEVEL_DERIVED_COMPONENTS {
            // Canonical semantic hashing normalizes signed zero and integral JSON
            // spellings without hiding any represented floating-point difference.
            let equal = match (expected.get(component), entity.components.get(component)) {
                (None, None) => true,
                (Some(a), Some(b)) => {
                    engine_core::canonical_hash(a).ok() == engine_core::canonical_hash(b).ok()
                }
                _ => false,
            };
            if !equal {
                out.push(Diagnostic::new("tiles_projection_drift", format!("/entities/{id}/components/{component}"), "Level map owns this generated component; prepare and apply the complete source/projection edit together"));
            }
        }
    }
    if count > MAX_LEVEL_MAPS || cells > 16384 {
        out.push(Diagnostic::new(
            "tiles_scene_capacity",
            "/entities",
            "At most16 level maps and16384 total level cells",
        ));
    }
    out
}
