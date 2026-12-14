//! Immutable source pages and guarded, whole-selection admission.
use super::*;
use engine_core::{Engine, EngineWorld};
use sha2::{Digest, Sha256};
pub const MAX_CHUNK_PAGE_BYTES: usize = 64 * 1024;
const MAX_PAGE_CACHE_BYTES: usize = 4 * 1024 * 1024;
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TileChunkPage {
    pub format: String,
    pub version: u32,
    pub size: [u32; 2],
    pub cells: Vec<Option<String>>,
}
pub fn parse_tile_chunk_page(bytes: &[u8]) -> Result<TileChunkPage, String> {
    let value = engine_model::parse_unique_json(
        std::str::from_utf8(bytes).map_err(|e| e.to_string())?,
        MAX_CHUNK_PAGE_BYTES,
    )?;
    let page: TileChunkPage = serde_json::from_value(value).map_err(|e| e.to_string())?;
    if page.format != "engine-tile-chunk"
        || page.version != 1
        || page.size.iter().any(|n| !(1..=32).contains(n))
        || page.cells.len() != (page.size[0] * page.size[1]) as usize
        || page
            .cells
            .iter()
            .flatten()
            .any(|s| s.is_empty() || s.len() > 128 || s.chars().any(char::is_control))
    {
        return Err(
            "Tile page requires engine-tile-chunk v1, a 1..32 rectangle and bounded tile names"
                .into(),
        );
    }
    Ok(page)
}
pub fn required(source: &ChunkedLevelMap, resident: &BTreeSet<[i32; 2]>) -> BTreeSet<String> {
    source
        .chunk_assets
        .iter()
        .filter_map(|(key, asset)| {
            let c = chunk_coordinate(key).ok()?;
            resident
                .iter()
                .any(|r| c[0].abs_diff(r[0]) <= 1 && c[1].abs_diff(r[1]) <= 1)
                .then(|| asset.clone())
        })
        .collect()
}
pub fn resolve_chunk_pages(
    source: &ChunkedLevelMap,
    pages: &BTreeMap<String, String>,
    resident: &BTreeSet<[i32; 2]>,
) -> Result<ChunkedLevelMap, String> {
    resolve_chunk_pages_cow(source, pages, resident).map(std::borrow::Cow::into_owned)
}
pub(super) fn resolve_chunk_pages_cow<'a>(
    source: &'a ChunkedLevelMap,
    pages: &BTreeMap<String, String>,
    resident: &BTreeSet<[i32; 2]>,
) -> Result<std::borrow::Cow<'a, ChunkedLevelMap>, String> {
    if source.chunk_assets.is_empty() && pages.is_empty() {
        if !source.chunks.is_empty() {
            validate_chunked_level_map(source)?;
        }
        return Ok(std::borrow::Cow::Borrowed(source));
    }
    let required = required(source, resident);
    if pages.len() != required.len()
        || !pages.keys().eq(required.iter())
        || pages.values().map(String::len).sum::<usize>() > MAX_PAGE_CACHE_BYTES
    {
        return Err("Chunk cache must contain exactly the required resident/terrain-halo pages within 4 MiB".into());
    }
    let mut decoded = BTreeMap::new();
    for (id, bytes) in pages {
        if format!("{:x}", Sha256::digest(bytes.as_bytes())) != *id {
            return Err("Chunk page content hash mismatch".into());
        }
        let page = parse_tile_chunk_page(bytes.as_bytes())?;
        if page.size != source.chunk_size {
            return Err("Chunk page dimensions differ from the manifest".into());
        }
        decoded.insert(id, page);
    }
    let mut resolved = source.clone();
    resolved.chunk_assets.clear();
    for (coordinate, asset) in &source.chunk_assets {
        if let Some(page) = decoded.get(asset) {
            resolved
                .chunks
                .insert(coordinate.clone(), page.cells.clone());
        }
    }
    // Validate tile names, terrain, collisions and extent with the same source
    // validator as inline chunks. A genuinely empty selection has no projection.
    if !resolved.chunks.is_empty() {
        validate_chunked_level_map(&resolved)?;
    }
    Ok(std::borrow::Cow::Owned(resolved))
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChunkPageOwnerPlan {
    pub owner: String,
    pub source_hash: String,
    pub center: [i32; 2],
    pub previous: BTreeSet<[i32; 2]>,
    pub resident: BTreeSet<[i32; 2]>,
    pub assets: BTreeSet<String>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChunkPagePlan {
    pub world_state_hash: String,
    pub owners: Vec<ChunkPageOwnerPlan>,
    #[serde(default)]
    pub terrain: Vec<crate::terrain::stream::TerrainPagePlan>,
}
fn owner_plan(world: &EngineWorld, owner: &str) -> Result<ChunkPageOwnerPlan, String> {
    let source = world
        .get::<ChunkedLevelMap>(owner)
        .ok_or("Missing chunk owner")?;
    let state = world
        .get::<ChunkStreamState>(owner)
        .ok_or("Missing chunk state")?;
    let center = runtime::center(world, source, state)?;
    let resident = select_chunks(source, center, &state.resident)?;
    Ok(ChunkPageOwnerPlan {
        owner: owner.into(),
        source_hash: chunk_source_hash(source)?,
        center,
        previous: state.resident.clone(),
        assets: required(source, &resident),
        resident,
    })
}
pub fn chunk_page_plan(engine: &Engine) -> Result<ChunkPagePlan, String> {
    let world = engine.world();
    let mut owners = Vec::new();
    if world.has_component_type::<ChunkedLevelMap>() {
        for (owner, _) in world.iter::<ChunkedLevelMap>() {
            let plan = owner_plan(world, owner)?;
            let state = world.get::<ChunkStreamState>(owner).unwrap();
            if !state.ready || plan.assets.iter().any(|id| !state.pages.contains_key(id)) {
                owners.push(plan);
            }
        }
    }
    Ok(ChunkPagePlan {
        world_state_hash: engine.state_hash()?,
        owners,
        terrain: crate::terrain::stream::plans(world)?,
    })
}
/// Pure preparation: no startup, clock advancement or partial live changes.
/// The caller admits this engine only after its ordinary host/GPU checks succeed.
pub fn prepare_chunk_pages(
    engine: &Engine,
    plan: &ChunkPagePlan,
    pages: &BTreeMap<String, String>,
) -> Result<Engine, String> {
    if *plan != chunk_page_plan(engine)? {
        return Err("Chunk page plan is stale; reconsider the complete current selection".into());
    }
    let wanted: BTreeSet<_> = plan
        .owners
        .iter()
        .flat_map(|p| p.assets.iter().cloned())
        .chain(plan.terrain.iter().flat_map(|p| p.assets.iter().cloned()))
        .collect();
    if pages.len() != wanted.len() || !pages.keys().eq(wanted.iter()) {
        return Err("Page delivery must match the complete requested asset set".into());
    }
    if pages.values().map(String::len).sum::<usize>() > 8 * 1024 * 1024 {
        return Err("Complete page delivery exceeds8MiB".into());
    }
    engine.edited_candidate(|world| {
        for owner in &plan.owners {
            let source = world.get::<ChunkedLevelMap>(&owner.owner).unwrap().clone();
            let mut state = world.get::<ChunkStreamState>(&owner.owner).unwrap().clone();
            state.pages = owner
                .assets
                .iter()
                .map(|id| (id.clone(), pages[id].clone()))
                .collect();
            let resolved = resolve_chunk_pages(&source, &state.pages, &owner.resident)?;
            state.previous = owner.previous.clone();
            state.resident = owner.resident.clone();
            state.sampled_center = owner.center;
            state.ready = true;
            runtime::install(world, &owner.owner, &resolved, state, false)?;
        }
        crate::terrain::stream::deliver(world, &plan.terrain, pages)?;
        Ok(())
    })
}

/// Cheap host preflight; unlike a delivery plan this does not hash a snapshot.
pub fn needs_chunk_pages(world: &EngineWorld) -> Result<bool, String> {
    if crate::terrain::stream::needs_pages(world)? {
        return Ok(true);
    }
    if !world.has_component_type::<ChunkedLevelMap>() {
        return Ok(false);
    }
    for (owner, source) in world.iter::<ChunkedLevelMap>() {
        if source.chunk_assets.is_empty() {
            continue;
        }
        let state = world
            .get::<ChunkStreamState>(owner)
            .ok_or("Missing chunk state")?;
        let selected = select_chunks(
            source,
            runtime::center(world, source, state)?,
            &state.resident,
        )?;
        if !state.ready
            || required(source, &selected)
                .iter()
                .any(|id| !state.pages.contains_key(id))
        {
            return Ok(true);
        }
    }
    Ok(false)
}
