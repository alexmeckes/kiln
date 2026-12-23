//! Browser-host `MOLDPAK1` HTTP `Range` streaming session over [`RangeCachePackSource`].
//!
//! Browsers issue async `fetch(..., { headers: { Range: 'bytes=...' } })` calls in JS,
//! ingest the returned byte spans via [`WasmMoldPackSession::ingest_range`], and then
//! drive synchronous index parsing and [`WorldStreamer`] queries without copying the full pack.

use crate::error;
use engine_assets::moldpack::{
    ByteRange, DEFAULT_INDEX_PREFETCH_BYTES, MOLDPAK_HEADER_BYTES, MoldPackHeader, MoldPackIndex,
    PackSource, RangeCachePackSource, RuntimeError, WorldStreamer, inspect_header_bytes,
    inspect_index_from_source, plan_directory_range, plan_index_prefetch_range,
    plan_missing_asset_ranges, plan_scene_ranges,
};
use serde::Serialize;
use serde::ser::SerializeSeq;
use std::borrow::Cow;
use std::cell::RefCell;
use std::rc::Rc;
use wasm_bindgen::prelude::*;

#[derive(Serialize)]
struct HeaderResponse {
    header: MoldPackHeader,
    next_directory_range: Option<ByteRange>,
}

#[derive(Serialize)]
struct IndexSummary<'a> {
    header: MoldPackHeader,
    assets: Vec<&'a str>,
    scenes: Vec<&'a str>,
    world_physics_nav: bool,
    compressed_textures: bool,
}

struct ByteRangesRef<'a>(&'a [(u64, usize)]);

impl Serialize for ByteRangesRef<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut seq = serializer.serialize_seq(Some(self.0.len()))?;
        for &(offset, len) in self.0 {
            seq.serialize_element(&ByteRange { offset, len })?;
        }
        seq.end()
    }
}

struct SharedPackSource(Rc<RefCell<RangeCachePackSource>>);

impl PackSource for SharedPackSource {
    fn total_len(&self) -> u64 {
        self.0.borrow().total_len()
    }

    fn read_range(&mut self, offset: u64, len: usize) -> Result<Vec<u8>, RuntimeError> {
        self.0.borrow_mut().read_range(offset, len)
    }

    fn bytes_read(&self) -> Option<u64> {
        self.0.borrow().bytes_read()
    }
}

/// Stateful browser session bridging async HTTP `Range` fetches to synchronous `mold-runtime`.
#[wasm_bindgen]
pub struct WasmMoldPackSession {
    cache: Rc<RefCell<RangeCachePackSource>>,
    header: Option<MoldPackHeader>,
    index: Option<MoldPackIndex>,
}

#[wasm_bindgen]
impl WasmMoldPackSession {
    /// Create a range-streaming session for a `.moldpack` archive of `total_len` bytes.
    #[wasm_bindgen(constructor)]
    pub fn new(total_len: u64) -> Result<Self, JsValue> {
        if total_len < MOLDPAK_HEADER_BYTES as u64 {
            return Err(error("MOLDPAK1 total_len must be at least 32 bytes"));
        }
        Ok(Self {
            cache: Rc::new(RefCell::new(RangeCachePackSource::new(total_len))),
            header: None,
            index: None,
        })
    }

    /// Return the initial prefix byte range (`0..min(total_len, 8192)`) to fetch first.
    pub fn initial_range_json(&self) -> Result<String, JsValue> {
        let range = plan_index_prefetch_range(
            self.cache.borrow().total_len(),
            DEFAULT_INDEX_PREFETCH_BYTES,
        );
        serde_json::to_string(&range).map_err(error)
    }

    /// Insert bytes fetched via HTTP `Range` at `offset` into the bounded local range cache.
    pub fn ingest_range(&mut self, offset: u64, bytes: &[u8]) -> Result<(), JsValue> {
        self.cache
            .borrow_mut()
            .insert_range(offset, bytes.to_vec())
            .map_err(error)
    }

    /// Parse the cached 32-byte header and return any remaining directory byte range to fetch.
    pub fn parse_header_json(&mut self) -> Result<String, JsValue> {
        let mut cache = self.cache.borrow_mut();
        let prefix_len = cache.cached_bytes().min(cache.total_len() as usize);
        let prefix = cache.read_range(0, prefix_len).map_err(error)?;
        let header = inspect_header_bytes(&prefix[..MOLDPAK_HEADER_BYTES]).map_err(error)?;
        self.header = Some(header);
        let next_directory_range = plan_directory_range(&prefix).map_err(error)?;
        serde_json::to_string(&HeaderResponse {
            header,
            next_directory_range,
        })
        .map_err(error)
    }

    /// Parse the `MOLDPAK1` directory index from cached ranges and return its JSON summary.
    pub fn init_index_json(&mut self) -> Result<String, JsValue> {
        let index = inspect_index_from_source(&mut *self.cache.borrow_mut()).map_err(error)?;
        let json = serde_json::to_string(&IndexSummary {
            header: index.header,
            assets: index.assets.iter().map(|a| a.name.as_str()).collect(),
            scenes: index.scenes.iter().map(|s| s.name.as_str()).collect(),
            world_physics_nav: index.world_physics_nav(),
            compressed_textures: index.compressed_textures(),
        })
        .map_err(error)?;
        self.header = Some(index.header);
        self.index = Some(index);
        Ok(json)
    }

    /// Plan missing `(offset, len)` ranges for a JSON array of asset names not yet cached.
    pub fn plan_missing_asset_ranges_json(
        &self,
        asset_names_json: &str,
    ) -> Result<String, JsValue> {
        let index = self
            .index
            .as_ref()
            .ok_or_else(|| error("Call init_index_json before planning asset ranges"))?;
        let names: Vec<Cow<'_, str>> = serde_json::from_str(asset_names_json).map_err(error)?;
        let name_refs: Vec<&str> = names.iter().map(Cow::as_ref).collect();
        let cache = self.cache.borrow();
        let ranges = plan_missing_asset_ranges(index, &name_refs, &cache).map_err(error)?;
        serde_json::to_string(&ByteRangesRef(&ranges)).map_err(error)
    }

    /// Plan `(offset, len)` ranges for a JSON array of scene names.
    pub fn plan_scene_ranges_json(&self, scene_names_json: &str) -> Result<String, JsValue> {
        let index = self
            .index
            .as_ref()
            .ok_or_else(|| error("Call init_index_json before planning scene ranges"))?;
        let names: Vec<Cow<'_, str>> = serde_json::from_str(scene_names_json).map_err(error)?;
        let name_refs: Vec<&str> = names.iter().map(Cow::as_ref).collect();
        let ranges = plan_scene_ranges(index, &name_refs).map_err(error)?;
        serde_json::to_string(&ByteRangesRef(&ranges)).map_err(error)
    }

    /// Update a `WorldStreamer` snapshot over currently cached ranges and return the delta JSON.
    pub fn stream_camera_json(
        &self,
        x: f32,
        y: f32,
        z: f32,
        load_radius: f32,
        unload_radius: f32,
    ) -> Result<String, JsValue> {
        let mut streamer =
            WorldStreamer::from_source(SharedPackSource(Rc::clone(&self.cache))).map_err(error)?;
        let delta = streamer
            .update_camera([x, y, z], load_radius, unload_radius)
            .map_err(error)?;
        serde_json::to_string(&delta).map_err(error)
    }

    /// Evict cached bytes in `[offset, offset + len)` to stay inside browser memory budgets.
    pub fn evict_range(&mut self, offset: u64, len: usize) {
        self.cache.borrow_mut().evict_range(offset, len);
    }

    /// Number of bytes currently resident in the local range cache.
    pub fn cached_bytes(&self) -> usize {
        self.cache.borrow().cached_bytes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_assets::moldpack::{
        MoldPack, PackAsset, PackMaterial, PackMesh, PackScene, PackSceneInstance, PackSubMesh,
    };

    fn sample_indexed_archive() -> Vec<u8> {
        let pack = MoldPack {
            assets: vec![PackAsset {
                name: "pillar".into(),
                materials: vec![PackMaterial::default()],
                textures: Vec::new(),
                lods: vec![PackMesh {
                    name: "pillar_lod0".into(),
                    lod_level: 0,
                    positions: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
                    normals: vec![[0.0, 0.0, 1.0]; 3],
                    uvs: vec![[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]],
                    tangents: vec![[1.0, 0.0, 0.0, 1.0]; 3],
                    colors: Vec::new(),
                    indices: vec![0, 1, 2],
                    submeshes: vec![PackSubMesh {
                        material_index: 0,
                        material_slot: 0,
                        index_offset: 0,
                        index_count: 3,
                    }],
                    bounds: ([0.0, 0.0, 0.0], [1.0, 1.0, 0.0]),
                    max_distance_error: 0.0,
                    max_normal_error_deg: 0.0,
                }],
                colliders: Vec::new(),
                skin: None,
            }],
            scenes: vec![PackScene {
                name: "courtyard".into(),
                bounds: ([0.0; 3], [10.0, 10.0, 5.0]),
                instances: vec![PackSceneInstance {
                    name: "pillar_0".into(),
                    prototype: "pillar".into(),
                    layer: "architecture".into(),
                    translation: [1.0, 2.0, 0.0],
                    rotation_quat: [0.0, 0.0, 0.0, 1.0],
                    scale: [1.0, 1.0, 1.0],
                    matrix: [
                        1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 1.0, 2.0, 0.0,
                        1.0,
                    ],
                }],
            }],
        };
        pack.to_bytes().unwrap()
    }

    #[test]
    fn byte_ranges_ref_serializes_identically_to_vec_byte_range() {
        let pairs = [(0u64, 64usize), (128, 512)];
        let as_vec: Vec<ByteRange> = pairs
            .iter()
            .map(|&(offset, len)| ByteRange { offset, len })
            .collect();
        assert_eq!(
            serde_json::to_string(&ByteRangesRef(&pairs)).unwrap(),
            serde_json::to_string(&as_vec).unwrap()
        );
    }

    #[test]
    fn moldpack_session_borrowed_streaming_and_planning_parity() {
        let archive = sample_indexed_archive();
        let mut session = WasmMoldPackSession::new(archive.len() as u64).ok().unwrap();
        let initial: ByteRange =
            serde_json::from_str(&session.initial_range_json().ok().unwrap()).unwrap();
        assert_eq!(initial.offset, 0);
        assert_eq!(initial.len, archive.len());

        session.ingest_range(0, &archive).ok().unwrap();
        assert_eq!(session.cached_bytes(), archive.len());

        let header_json = session.parse_header_json().ok().unwrap();
        let header_val: serde_json::Value = serde_json::from_str(&header_json).unwrap();
        assert!(header_val["next_directory_range"].is_null());

        let index_json = session.init_index_json().ok().unwrap();
        let index_val: serde_json::Value = serde_json::from_str(&index_json).unwrap();
        assert_eq!(index_val["assets"], serde_json::json!(["pillar"]));
        assert_eq!(index_val["scenes"], serde_json::json!(["courtyard"]));

        // Full archive is resident -> no missing ranges for pillar, scene range is non-empty.
        let missing: Vec<ByteRange> = serde_json::from_str(
            &session
                .plan_missing_asset_ranges_json(r#"["pillar"]"#)
                .ok()
                .unwrap(),
        )
        .unwrap();
        assert!(missing.is_empty());

        let scene_ranges: Vec<ByteRange> = serde_json::from_str(
            &session
                .plan_scene_ranges_json(r#"["courtyard"]"#)
                .ok()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(scene_ranges.len(), 1);

        // Repeated camera streaming borrows cache without cloning and stays deterministic.
        let delta1 = session
            .stream_camera_json(1.0, 2.0, 0.0, 20.0, 30.0)
            .ok()
            .unwrap();
        let delta2 = session
            .stream_camera_json(1.0, 2.0, 0.0, 20.0, 30.0)
            .ok()
            .unwrap();
        assert_eq!(delta1, delta2);
        let delta_val: serde_json::Value = serde_json::from_str(&delta1).unwrap();
        assert!(
            delta_val.is_object(),
            "expected StreamingDelta JSON object: {delta1}"
        );
        assert!(
            delta1.contains("pillar"),
            "expected pillar in StreamingDelta: {delta1}"
        );
        assert_eq!(session.cached_bytes(), archive.len());
    }
}
