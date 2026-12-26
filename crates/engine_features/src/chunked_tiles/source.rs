use super::*;
use engine_core::{Tilemap, Transform};
use sha2::{Digest, Sha256};

pub fn chunk_coordinate(value: &str) -> Result<[i32; 2], String> {
    let (x, y) = value
        .split_once(',')
        .ok_or("Chunk key must be column,row")?;
    let c = [
        x.parse().map_err(|_| "Invalid chunk column")?,
        y.parse().map_err(|_| "Invalid chunk row")?,
    ];
    if !valid_coord(c) || key(c) != value {
        return Err("Chunk keys require canonical signed decimal coordinates -32768..32767".into());
    }
    Ok(c)
}
pub fn chunk_entity_id(owner: &str, c: [i32; 2]) -> Result<String, String> {
    if !canonical_id(owner) || !valid_coord(c) {
        return Err("Invalid chunk identity inputs".into());
    }
    let bytes = Sha256::digest(format!("engine.level-chunk.v1:{owner}:{},{}", c[0], c[1]));
    let mut id: [u8; 16] = bytes[..16].try_into().unwrap();
    id[6] = (id[6] & 15) | 128;
    id[8] = (id[8] & 63) | 128;
    Ok(uuid::Uuid::from_bytes(id).to_string())
}
pub(super) fn map(source: &ChunkedLevelMap, c: [i32; 2]) -> Result<crate::LevelMap, String> {
    Ok(crate::LevelMap {
        tileset: source.tileset.clone(),
        size: source.chunk_size,
        cell_size: source.cell_size,
        cells: source
            .chunks
            .get(&key(c))
            .ok_or("Chunk not in source")?
            .clone(),
        stamps: BTreeMap::new(),
        layer: source.layer,
        tint: source.tint,
        filter: source.filter.clone(),
        animation_autoplay: source.animation_autoplay,
    })
}
pub fn validate_chunked_level_map(s: &ChunkedLevelMap) -> Result<(), String> {
    if s.chunks.len() + s.chunk_assets.len() == 0
        || s.chunks.len() + s.chunk_assets.len() > MAX_SOURCE_CHUNKS
        || s.chunk_size.iter().any(|n| !(1..=32).contains(n))
        || !valid_coord(s.initial_center)
        || s.origin.iter().any(|v| !v.is_finite() || v.abs() > 100000.)
        || s.focus.as_deref().is_some_and(|id| !canonical_id(id))
        || s.load_radius > 1
        || s.keep_radius < s.load_radius
        || s.keep_radius > 4
        || s.max_resident < (2 * s.load_radius + 1).pow(2)
        || s.max_resident > 16
    {
        return Err(
            "Chunk source exceeds bounded dimensions, coordinates or residency policy".into(),
        );
    }
    let sample = crate::LevelMap {
        tileset: s.tileset.clone(),
        size: s.chunk_size,
        cell_size: s.cell_size,
        cells: vec![None; (s.chunk_size[0] * s.chunk_size[1]) as usize],
        stamps: BTreeMap::new(),
        layer: s.layer,
        tint: s.tint,
        filter: s.filter.clone(),
        animation_autoplay: s.animation_autoplay,
    };
    crate::validate_level_map(&sample).map_err(|e| e.to_string())?;
    for (coordinate, asset) in &s.chunk_assets {
        chunk_coordinate(coordinate)?;
        if s.chunks.contains_key(coordinate)
            || asset.len() != 64
            || !asset
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err("External chunk coordinates must be disjoint from inline cells and reference lowercase SHA-256 assets".into());
        }
    }
    for (name, cells) in &s.chunks {
        let c = chunk_coordinate(name)?;
        if cells.len() != (s.chunk_size[0] * s.chunk_size[1]) as usize {
            return Err("Chunk requires a complete rectangle".into());
        }
        crate::validate_level_map(&map(s, c)?).map_err(|e| e.to_string())?;
    }
    for name in s.chunks.keys().chain(s.chunk_assets.keys()) {
        let c = chunk_coordinate(name)?;
        for (axis, coordinate) in c.iter().enumerate() {
            let sign = if axis == 0 { 1. } else { -1. };
            let extent = s.chunk_size[axis] as f32 * s.cell_size[axis];
            let base = s.origin[axis] + sign * *coordinate as f32 * extent;
            if !base.is_finite() || base.abs() > 99000. || (base + sign * extent).abs() > 100000. {
                return Err("Chunk geometry exceeds world bounds".into());
            }
        }
    }
    if crate::json_exceeds_limit(s, 4 * 1024 * 1024)? {
        return Err("Chunk source exceeds 4MiB".into());
    }
    Ok(())
}
static CHUNK_SOURCE_HASH_CACHE: crate::SourceHashCache<ChunkedLevelMap> =
    crate::SourceHashCache::new();

fn compute_chunk_source_hash(s: &ChunkedLevelMap) -> Result<String, String> {
    validate_chunked_level_map(s)?;
    engine_core::canonical_hash(s)
}

pub fn chunk_source_hash(s: &ChunkedLevelMap) -> Result<String, String> {
    CHUNK_SOURCE_HASH_CACHE.get_or_compute(
        s,
        |cached, source| cached == source,
        Clone::clone,
        compute_chunk_source_hash,
    )
}

pub(super) fn chunk_source_hash_matches(
    s: &ChunkedLevelMap,
    expected: &str,
) -> Result<bool, String> {
    CHUNK_SOURCE_HASH_CACHE.matches_hash(
        s,
        expected,
        |cached, source| cached == source,
        Clone::clone,
        compute_chunk_source_hash,
    )
}

fn distance(a: [i32; 2], b: [i32; 2]) -> u32 {
    a[0].abs_diff(b[0]).max(a[1].abs_diff(b[1]))
}
pub fn select_chunks(
    s: &ChunkedLevelMap,
    center: [i32; 2],
    previous: &BTreeSet<[i32; 2]>,
) -> Result<BTreeSet<[i32; 2]>, String> {
    validate_chunked_level_map(s)?;
    select_chunks_validated(s, center, previous)
}
pub(super) fn select_chunks_validated(
    s: &ChunkedLevelMap,
    center: [i32; 2],
    previous: &BTreeSet<[i32; 2]>,
) -> Result<BTreeSet<[i32; 2]>, String> {
    if !valid_coord(center)
        || previous.len() > 16
        || previous
            .iter()
            .any(|c| !s.chunks.contains_key(&key(*c)) && !s.chunk_assets.contains_key(&key(*c)))
    {
        return Err("Invalid previous chunk residency or center".into());
    }
    let mut required = BTreeSet::new();
    let mut retained = Vec::new();
    for name in s.chunks.keys().chain(s.chunk_assets.keys()) {
        let c = chunk_coordinate(name)?;
        let d = distance(c, center);
        if d <= s.load_radius {
            required.insert(c);
        } else if d <= s.keep_radius && previous.contains(&c) {
            retained.push((d, c));
        }
    }
    retained.sort();
    for (_, c) in retained {
        if required.len() >= s.max_resident as usize {
            break;
        }
        required.insert(c);
    }
    Ok(required)
}
fn same_group(s: &ChunkedLevelMap, cell: [i32; 2], group: &str) -> bool {
    let size = s.chunk_size.map(|n| n as i32);
    let c = [cell[0].div_euclid(size[0]), cell[1].div_euclid(size[1])];
    let Some(cells) = s.chunks.get(&key(c)) else {
        return false;
    };
    let index = (cell[1].rem_euclid(size[1]) * size[0] + cell[0].rem_euclid(size[0])) as usize;
    cells[index]
        .as_ref()
        .and_then(|name| s.tileset.tiles[name].terrain.as_ref())
        .is_some_and(|rule| rule.group == group)
}
pub fn project_chunk(s: &ChunkedLevelMap, owner: &str, c: [i32; 2]) -> Result<EntityDef, String> {
    validate_chunked_level_map(s)?;
    chunk_entity_id(owner, c)?;
    project_validated(s, owner, c)
}
pub(super) fn project_validated(
    s: &ChunkedLevelMap,
    owner: &str,
    c: [i32; 2],
) -> Result<EntityDef, String> {
    if !pages::required(s, &BTreeSet::from([c])).is_empty() {
        return Err("Resolve the complete resident/terrain-halo page set before projection".into());
    }
    let map = map(s, c)?;
    let mut components = crate::level_map_components(&map).map_err(|e| e.to_string())?;
    components.remove(crate::LEVEL_MAP);
    let mut tilemap: Tilemap = serde_json::from_value(components["engine.tilemap@1"].clone())
        .map_err(|e| e.to_string())?;
    tilemap.tiles = crate::tiles::frames_with_neighbors_validated(&map, |x, y, group| {
        same_group(
            s,
            [
                c[0] * s.chunk_size[0] as i32 + x,
                c[1] * s.chunk_size[1] as i32 + y,
            ],
            group,
        )
    });
    components.insert("engine.tilemap@1".into(), json!(tilemap));
    components.insert(
        "engine.transform3d@1".into(),
        json!(Transform {
            translation: [
                s.origin[0] + c[0] as f32 * s.chunk_size[0] as f32 * s.cell_size[0],
                s.origin[1] - c[1] as f32 * s.chunk_size[1] as f32 * s.cell_size[1],
                0.
            ],
            ..Default::default()
        }),
    );
    components.insert(
        LEVEL_CHUNK.into(),
        json!(LevelChunk {
            owner: owner.into(),
            coordinate: c
        }),
    );
    Ok(EntityDef {
        label: format!("Chunk {},{}", c[0], c[1]),
        parent: Some(owner.into()),
        components,
    })
}
