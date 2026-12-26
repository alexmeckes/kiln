//! Bounded geometry residency over a larger semantic tile source. Authored chunks
//! are immutable between explicit restarts; sampled animation remains presentation.
use engine_core::{Component, EngineBuilder, PresentationModifierScope};
use engine_model::{AssetKind, AssetPathSegment, AssetReferenceDeclaration, EntityDef};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
mod pages;
mod runtime;
pub use pages::{
    ChunkPageOwnerPlan, ChunkPagePlan, TileChunkPage, chunk_page_plan, parse_tile_chunk_page,
    prepare_chunk_pages, resolve_chunk_pages,
};
pub use pages::{needs_chunk_pages, required as chunk_page_assets};
mod source;
pub(crate) use runtime::{initialize, reconcile, validate_world};
pub use runtime::{request_chunk_center, restart_chunked_level_map};
pub use source::{
    chunk_coordinate, chunk_entity_id, chunk_source_hash, project_chunk, select_chunks,
    validate_chunked_level_map,
};

pub const CHUNKED_LEVEL_MAP: &str = "engine.chunked_level_map@1";
pub const CHUNK_STREAM_STATE: &str = "engine.chunk_stream_state@1";
pub const LEVEL_CHUNK: &str = "engine.level_chunk@1";
pub const MAX_SOURCE_CHUNKS: usize = 128;
pub const MAX_RESIDENT_CHUNKS: usize = 16;
#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChunkedLevelMap {
    pub tileset: crate::Tileset,
    pub chunk_size: [u32; 2],
    pub cell_size: [f32; 2],
    /// Canonical signed decimal "column,row" keys. Every chunk has a full rectangle.
    pub chunks: BTreeMap<String, Vec<Option<String>>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub chunk_assets: BTreeMap<String, String>,
    pub origin: [f32; 2],
    pub initial_center: [i32; 2],
    pub focus: Option<String>,
    pub load_radius: u32,
    pub keep_radius: u32,
    pub max_resident: u32,
    pub layer: i32,
    pub tint: [f32; 4],
    pub filter: String,
    pub animation_autoplay: bool,
}
#[derive(Component, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LevelChunk {
    pub owner: String,
    pub coordinate: [i32; 2],
}
#[derive(Component, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChunkStreamState {
    pub source_hash: String,
    pub requested_center: [i32; 2],
    pub sampled_center: [i32; 2],
    pub previous: BTreeSet<[i32; 2]>,
    pub resident: BTreeSet<[i32; 2]>,
    pub position_ticks: u64,
    pub playing: bool,
    #[serde(default = "default_ready", skip_serializing_if = "is_ready")]
    pub ready: bool,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub pages: BTreeMap<String, String>,
}
fn default_ready() -> bool {
    true
}
fn is_ready(v: &bool) -> bool {
    *v
}
fn canonical_id(id: &str) -> bool {
    engine_model::is_canonical_uuid(id)
}
fn valid_coord(c: [i32; 2]) -> bool {
    c.iter().all(|x| (-32768..=32767).contains(x))
}
fn key(c: [i32; 2]) -> String {
    format!("{},{}", c[0], c[1])
}
fn state_valid(s: &ChunkStreamState) -> Result<(), String> {
    if s.source_hash.len() != 64
        || !s
            .source_hash
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        || !valid_coord(s.requested_center)
        || !valid_coord(s.sampled_center)
        || s.previous.len() > MAX_RESIDENT_CHUNKS
        || s.resident.len() > MAX_RESIDENT_CHUNKS
        || s.previous
            .iter()
            .chain(&s.resident)
            .any(|c| !valid_coord(*c))
        || s.position_ticks > engine_core::MAX_TICK
    {
        return Err("Invalid chunk stream hash, coordinates, residency or clock".into());
    }
    Ok(())
}
pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_component::<ChunkedLevelMap>(CHUNKED_LEVEL_MAP,json!({
        "requires":["engine.transform3d@1"],"entity_references":["/focus"],
        "description":"Larger semantic tile source with bounded generated render/collision children. Identity nonphysical owner; explicit world origin, +X columns/-Y rows. Inline cells or immutable tile_chunk page hashes; hosts admit complete resident and terrain-halo pages atomically. Prepare via engine tiles; source changes require explicit runtime restart.",
        "fields":{"tileset":"shared LevelMap Tileset, including terrain and frame animations","chunk_size":"[1..32,1..32]","cell_size":"[0.01..100,0.01..100]","chunks":"inline canonical signed column,row keys to complete row-major arrays of tile names or null", "chunk_assets":"optional disjoint coordinate -> tile_chunk SHA-256 map; total inline + external <=128 chunks, manifest <=4MiB","origin":"bounded world XY top-left","initial_center":"signed chunk coordinates -32768..32767","focus":"entity UUID or null; sampled world XY position","load_radius":"0..1","keep_radius":"load_radius..4","max_resident":"full load square..16","layer":"-10000..10000","tint":"RGBA 0..1","filter":"nearest|linear","animation_autoplay":"boolean"}
    }),validate_chunked_level_map)?;
    builder.register_component_asset_references(
        CHUNKED_LEVEL_MAP,
        vec![
            AssetReferenceDeclaration::new(
                AssetKind::Texture,
                vec![
                    AssetPathSegment::field("tileset"),
                    AssetPathSegment::field("texture"),
                ],
            ),
            AssetReferenceDeclaration::new(
                AssetKind::TileChunk,
                vec![
                    AssetPathSegment::optional_field("chunk_assets"),
                    AssetPathSegment::object_values(128),
                ],
            ),
        ],
    )?;
    builder.register_component::<LevelChunk>(LEVEL_CHUNK,json!({"scope":"runtime","requires":["engine.transform3d@1","engine.tilemap@1"],"entity_references":["/owner"],"description":"Generated geometry owned exclusively by a chunked source; stable ID derives from owner and coordinate. No authored or game-specific child state."}),|v|if canonical_id(&v.owner)&&valid_coord(v.coordinate){Ok(())}else{Err("Invalid generated chunk owner/coordinate".into())})?;
    builder.register_component::<ChunkStreamState>(CHUNK_STREAM_STATE,json!({"scope":"runtime","requires":[CHUNKED_LEVEL_MAP],"description":"Source-bound selection history, requested center, initial readiness, shared integer animation clock and exact resident/halo page bytes. Restore verifies hashes and complete projection; no wall-clock state."}),state_valid)?;
    builder
        .model_registry_mut()
        .register_scene_validator("engine.chunked_level_map.scene@1", runtime::validate_scene)?;
    // Rows (CONT-5): a chunk row also reads its owner's `ChunkedLevelMap` frame
    // animations and `ChunkStreamState` clock, which live on another entity.
    builder.add_scoped_presentation_modifier_when_present(
        "engine.chunked_level_map.animation@1",
        PresentationModifierScope::Rows {
            reads: vec![CHUNKED_LEVEL_MAP.into(), CHUNK_STREAM_STATE.into()],
        },
        LEVEL_CHUNK,
        runtime::project_animation,
    )?;
    Ok(())
}

pub(crate) fn install(builder: &mut EngineBuilder) -> Result<(), String> {
    let physics = builder.resource_scope("engine.physics2d.state@1").is_some();
    let mut start = engine_core::SystemDescriptor::new("features.chunks.initialize")
        .before("features.initialize")
        .reads(CHUNKED_LEVEL_MAP)
        .writes(CHUNK_STREAM_STATE);
    let mut reconciliation = engine_core::SystemDescriptor::new("features.chunks.reconcile")
        .before("features.reconcile")
        .reads(CHUNKED_LEVEL_MAP)
        .writes(CHUNK_STREAM_STATE);
    let mut step = engine_core::SystemDescriptor::new("features.chunks")
        .after("features.behavior")
        .reads(engine_core::system_access::ENTITIES)
        .reads(CHUNKED_LEVEL_MAP)
        .writes(CHUNK_STREAM_STATE)
        .writes(LEVEL_CHUNK)
        .writes(engine_model::TRANSFORM);
    if physics {
        start = start.before("physics2d.initialize");
        reconciliation = reconciliation.before("physics2d.reconcile");
        step = step.before("physics2d.step");
    }
    builder.add_startup_system(start, initialize)?;
    builder.add_reconcile_system(reconciliation, reconcile)?;
    builder.add_parallel_write_system_when(step, runtime::is_active, runtime::update_parallel)?;
    for opt_write in [
        "engine.tilemap@1",
        "engine.rigid_body2d@1",
        "engine.collider2d@1",
        "engine.tile_collider2d@1",
    ] {
        builder.add_optional_system_write("features.chunks", opt_write)?;
    }
    Ok(())
}
