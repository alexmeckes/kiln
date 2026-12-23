//! Browser-host `MOLDPAK1` HTTP `Range` streaming session over [`RangeCachePackSource`].
//!
//! Browsers issue async `fetch(..., { headers: { Range: 'bytes=...' } })` calls in JS,
//! ingest the returned byte spans via [`WasmMoldPackSession::ingest_range`], and then
//! drive synchronous index parsing and [`WorldStreamer`] queries without copying the full pack.

use crate::error;
use engine_assets::moldpack::{
    ByteRange, DEFAULT_INDEX_PREFETCH_BYTES, MOLDPAK_HEADER_BYTES, MoldPackHeader, MoldPackIndex,
    PackSource, RangeCachePackSource, WorldStreamer, inspect_header_bytes,
    inspect_index_from_source, plan_directory_range, plan_index_prefetch_range,
    plan_missing_asset_ranges, plan_scene_ranges,
};
use serde::Serialize;
use wasm_bindgen::prelude::*;

#[derive(Serialize)]
struct HeaderResponse {
    header: MoldPackHeader,
    next_directory_range: Option<ByteRange>,
}

#[derive(Serialize)]
struct IndexSummary {
    header: MoldPackHeader,
    assets: Vec<String>,
    scenes: Vec<String>,
    world_physics_nav: bool,
    compressed_textures: bool,
}

/// Stateful browser session bridging async HTTP `Range` fetches to synchronous `mold-runtime`.
#[wasm_bindgen]
pub struct WasmMoldPackSession {
    cache: RangeCachePackSource,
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
            cache: RangeCachePackSource::new(total_len),
            header: None,
            index: None,
        })
    }

    /// Return the initial prefix byte range (`0..min(total_len, 8192)`) to fetch first.
    pub fn initial_range_json(&self) -> Result<String, JsValue> {
        let range = plan_index_prefetch_range(self.cache.total_len(), DEFAULT_INDEX_PREFETCH_BYTES);
        serde_json::to_string(&range).map_err(error)
    }

    /// Insert bytes fetched via HTTP `Range` at `offset` into the bounded local range cache.
    pub fn ingest_range(&mut self, offset: u64, bytes: &[u8]) -> Result<(), JsValue> {
        self.cache
            .insert_range(offset, bytes.to_vec())
            .map_err(error)
    }

    /// Parse the cached 32-byte header and return any remaining directory byte range to fetch.
    pub fn parse_header_json(&mut self) -> Result<String, JsValue> {
        let prefix_len = self
            .cache
            .cached_bytes()
            .min(self.cache.total_len() as usize);
        let prefix = self.cache.read_range(0, prefix_len).map_err(error)?;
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
        let index = inspect_index_from_source(&mut self.cache).map_err(error)?;
        let summary = IndexSummary {
            header: index.header,
            assets: index.assets.iter().map(|a| a.name.clone()).collect(),
            scenes: index.scenes.iter().map(|s| s.name.clone()).collect(),
            world_physics_nav: index.world_physics_nav(),
            compressed_textures: index.compressed_textures(),
        };
        self.header = Some(index.header);
        self.index = Some(index);
        serde_json::to_string(&summary).map_err(error)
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
        let names: Vec<String> = serde_json::from_str(asset_names_json).map_err(error)?;
        let name_refs: Vec<&str> = names.iter().map(String::as_str).collect();
        let ranges: Vec<ByteRange> = plan_missing_asset_ranges(index, &name_refs, &self.cache)
            .map_err(error)?
            .into_iter()
            .map(|(offset, len)| ByteRange { offset, len })
            .collect();
        serde_json::to_string(&ranges).map_err(error)
    }

    /// Plan `(offset, len)` ranges for a JSON array of scene names.
    pub fn plan_scene_ranges_json(&self, scene_names_json: &str) -> Result<String, JsValue> {
        let index = self
            .index
            .as_ref()
            .ok_or_else(|| error("Call init_index_json before planning scene ranges"))?;
        let names: Vec<String> = serde_json::from_str(scene_names_json).map_err(error)?;
        let name_refs: Vec<&str> = names.iter().map(String::as_str).collect();
        let ranges: Vec<ByteRange> = plan_scene_ranges(index, &name_refs)
            .map_err(error)?
            .into_iter()
            .map(|(offset, len)| ByteRange { offset, len })
            .collect();
        serde_json::to_string(&ranges).map_err(error)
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
        let mut streamer = WorldStreamer::from_source(self.cache.clone()).map_err(error)?;
        let delta = streamer
            .update_camera([x, y, z], load_radius, unload_radius)
            .map_err(error)?;
        serde_json::to_string(&delta).map_err(error)
    }

    /// Evict cached bytes in `[offset, offset + len)` to stay inside browser memory budgets.
    pub fn evict_range(&mut self, offset: u64, len: usize) {
        self.cache.evict_range(offset, len);
    }

    /// Number of bytes currently resident in the local range cache.
    pub fn cached_bytes(&self) -> usize {
        self.cache.cached_bytes()
    }
}
