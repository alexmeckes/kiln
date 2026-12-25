//! Bridge from `mold-runtime` `MOLDPAK1` assets and `WorldStreamer` dirty `InstanceBatch`es
//! into Kiln's `SceneRenderer` GPU mesh, KTX2/BCn texture, and `EINS` instance table caches.

mod batch;
#[cfg(not(target_arch = "wasm32"))]
mod capture;
mod convert;
mod entities;
mod live;
#[cfg(test)]
mod tests;

pub use batch::MoldPackBatchCache;
#[cfg(not(target_arch = "wasm32"))]
pub use capture::{
    MoldPackCaptureConfig, MoldPackFrameDelta, MoldPackVisualCapture, compare_moldpack_captures,
};
pub(super) use convert::convert_pack_asset;
pub use engine_assets::moldpack::{
    BoneLocalTransform, BoneSocketAttachment, ClipBlendLayer, EvaluatedPose, MoldPackAnimBlender,
    MoldPackBoneSockets, MoldPackLodSelector, MoldPackPoseEvaluator, MoldPackWindParams,
    ResolvedSocketTransform,
};
#[cfg(test)]
use entities::base_moldpack_render_entity;
pub use entities::{
    build_moldpack_character_entities, moldpack_skinned_render_entity,
    moldpack_socket_render_entities,
};
pub use live::{MOLD_Z_UP_TO_KILN_Y_UP, MoldPackLiveActor, MoldPackLiveZone, MoldPackZoneInstance};

use super::{PreparedMesh, SceneRenderer};
use crate::{RenderError, error};
use engine_assets::moldpack::{
    InstanceBatch, PackAsset, PackCompressedTexture, load_moldpack_bytes,
};
use glam::Vec3;
use sha2::Digest;
use std::collections::BTreeMap;

/// Metadata for one imported LOD of a multi-LOD `MOLDPAK1` asset (including impostors).
#[derive(Clone, Debug, PartialEq)]
pub struct MoldPackImportedLod {
    pub lod_index: usize,
    pub asset_id: String,
    pub bounds_min: [f32; 3],
    pub bounds_max: [f32; 3],
    pub bounding_radius: f32,
}

/// Complete imported LOD chain (`LOD0`, `LOD1`, `LOD2 Impostor`, ...) for one `PackAsset`.
#[derive(Clone, Debug, PartialEq)]
pub struct MoldPackLodSet {
    pub asset_name: String,
    pub lods: Vec<MoldPackImportedLod>,
}

impl MoldPackLodSet {
    /// Select the registered GPU `asset_id` for a camera `distance` using `selector`.
    pub fn select_asset_id(&self, selector: &MoldPackLodSelector, distance: f32) -> Option<&str> {
        let base_radius = self.lods.first()?.bounding_radius;
        let idx = selector.select_lod_index(distance, base_radius, self.lods.len());
        self.lods.get(idx).map(|entry| entry.asset_id.as_str())
    }

    /// Select the registered GPU `asset_id` with hysteresis against `current_lod`.
    pub fn select_lod_with_hysteresis(
        &self,
        selector: &MoldPackLodSelector,
        distance: f32,
        current_lod: usize,
    ) -> Option<(usize, &str)> {
        let base_radius = self.lods.first()?.bounding_radius;
        let idx = selector.select_lod_index_with_hysteresis(
            distance,
            base_radius,
            self.lods.len(),
            current_lod,
        );
        self.lods
            .get(idx)
            .map(|entry| (idx, entry.asset_id.as_str()))
    }
}

/// Result of an atomic in-place `.moldpack` hot-reload on [`SceneRenderer`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MoldPackReloadReport {
    pub reloaded_assets: Vec<String>,
    pub geometry_generation: u64,
    pub invalidated_batches: usize,
}

impl SceneRenderer {
    /// Returns `true` when the active GPU device enabled `wgpu::Features::TEXTURE_COMPRESSION_BC`.
    pub fn bc_textures_supported(&self) -> bool {
        self.bc_textures_supported
    }

    /// Returns `true` when the active GPU device enabled `wgpu::Features::TEXTURE_COMPRESSION_ETC2`.
    pub fn etc2_textures_supported(&self) -> bool {
        self.etc2_textures_supported
    }

    /// Configure deterministic GPU foliage wind parameters (`COLOR_0` vertex sway in WGSL).
    pub fn set_moldpack_wind(&mut self, params: MoldPackWindParams) {
        if self.moldpack_wind != params {
            self.moldpack_wind = params;
            if self.shadows {
                self.shadow_cache.invalidate_all();
            }
        }
    }

    /// Current deterministic GPU foliage wind parameters.
    pub fn moldpack_wind(&self) -> MoldPackWindParams {
        self.moldpack_wind
    }

    /// Decode and upload one `MOLDPAK1` [`PackAsset`] LOD (with optional KTX2 BC1/BC4/BC5/BC7/ETC2
    /// textures) into Kiln's GPU mesh cache under a 64-character SHA-256 `asset_id`.
    pub fn import_moldpack_asset(
        &mut self,
        asset_id: &str,
        asset: &PackAsset,
        lod_index: usize,
        compressed_textures: &[PackCompressedTexture],
    ) -> Result<String, RenderError> {
        let prepared = PreparedMesh::from_moldpack_asset_with_features(
            asset,
            lod_index,
            compressed_textures,
            self.bc_textures_supported,
            self.etc2_textures_supported,
        )
        .map_err(error)?;
        self.import_prepared_mesh(asset_id, prepared)
    }

    /// Import every LOD (e.g. `LOD0`, `LOD1`, `LOD2` cross-card impostor) of a `MOLDPAK1`
    /// [`PackAsset`] under deterministic 64-character SHA-256 asset IDs derived from
    /// `(base_asset_id_prefix, asset.name, lod_index)`.
    pub fn import_moldpack_all_lods(
        &mut self,
        base_asset_id_prefix: &str,
        asset: &PackAsset,
        compressed_textures: &[PackCompressedTexture],
    ) -> Result<MoldPackLodSet, RenderError> {
        if asset.lods.is_empty() {
            return Err(error(format!(
                "PackAsset '{}' has no LOD meshes to import",
                asset.name
            )));
        }
        let mut lods = Vec::with_capacity(asset.lods.len());
        for (lod_index, mesh) in asset.lods.iter().enumerate() {
            let mut hasher = sha2::Sha256::new();
            hasher.update(base_asset_id_prefix.as_bytes());
            hasher.update(b":");
            hasher.update(asset.name.as_bytes());
            hasher.update(b":lod");
            hasher.update((lod_index as u64).to_le_bytes());
            let asset_id = format!("{:x}", hasher.finalize());
            self.import_moldpack_asset(&asset_id, asset, lod_index, compressed_textures)?;
            let min = Vec3::from_array(mesh.bounds.0);
            let max = Vec3::from_array(mesh.bounds.1);
            let radius = ((max - min).length() * 0.5).max(0.25);
            lods.push(MoldPackImportedLod {
                lod_index,
                asset_id,
                bounds_min: mesh.bounds.0,
                bounds_max: mesh.bounds.1,
                bounding_radius: radius,
            });
        }
        Ok(MoldPackLodSet {
            asset_name: asset.name.clone(),
            lods,
        })
    }

    /// Atomically hot-reload one `MOLDPAK1` [`PackAsset`] in-place under `asset_id` without
    /// tearing down the renderer or leaking old GPU resources.
    ///
    /// Validation and CPU preparation complete before mutating live renderer state; if GPU
    /// upload fails (for example, exceeding adapter limits or budgets), the previous resident
    /// asset is restored intact.
    pub fn reload_moldpack_asset(
        &mut self,
        asset_id: &str,
        asset: &PackAsset,
        lod_index: usize,
        compressed_textures: &[PackCompressedTexture],
        batch_cache: Option<&mut MoldPackBatchCache>,
    ) -> Result<MoldPackReloadReport, RenderError> {
        self.require_upload_idle()?;
        let prepared = PreparedMesh::from_moldpack_asset_with_features(
            asset,
            lod_index,
            compressed_textures,
            self.bc_textures_supported,
            self.etc2_textures_supported,
        )
        .map_err(error)?;

        let previous = self.assets.remove(asset_id);
        match self.import_prepared_mesh(asset_id, prepared) {
            Ok(_) => {
                if let Some(mut prev) = previous {
                    self.free_asset_mega_allocations(&mut prev);
                }
                let invalidated_batches =
                    batch_cache.map_or(0, |cache| cache.invalidate_asset(&asset.name));
                Ok(MoldPackReloadReport {
                    reloaded_assets: vec![asset_id.to_owned()],
                    geometry_generation: self.geometry_generation,
                    invalidated_batches,
                })
            }
            Err(err) => {
                if let Some(prev) = previous {
                    self.assets.insert(asset_id.to_owned(), prev);
                }
                Err(err)
            }
        }
    }

    /// Atomically decode and hot-reload all assets mapped in `asset_ids_by_name` from updated
    /// `.moldpack` bytes in-place without tearing down the renderer.
    ///
    /// Every mapped asset is decoded and validated before any live renderer cache entry is
    /// replaced; on any error, all previously loaded assets remain intact.
    pub fn reload_moldpack_bytes(
        &mut self,
        bytes: &[u8],
        asset_ids_by_name: &BTreeMap<String, String>,
        lod_index: usize,
        mut batch_cache: Option<&mut MoldPackBatchCache>,
    ) -> Result<MoldPackReloadReport, RenderError> {
        self.require_upload_idle()?;
        let loaded = load_moldpack_bytes(bytes).map_err(error)?;

        // Stage 1: Validate & prepare every target asset off-renderer before mutating state.
        let mut staged: Vec<(String, String, PreparedMesh)> =
            Vec::with_capacity(asset_ids_by_name.len());
        for (asset_name, asset_id) in asset_ids_by_name {
            let asset = loaded
                .pack
                .assets
                .iter()
                .find(|a| &a.name == asset_name)
                .ok_or_else(|| {
                    error(format!(
                        "Hot-reload MOLDPAK1 archive does not contain asset '{asset_name}'"
                    ))
                })?;
            let prepared = PreparedMesh::from_moldpack_asset_with_features(
                asset,
                lod_index,
                &loaded.compressed_textures,
                self.bc_textures_supported,
                self.etc2_textures_supported,
            )
            .map_err(error)?;
            staged.push((asset_name.clone(), asset_id.clone(), prepared));
        }

        // Stage 2: Swap assets in-place with full rollback if any upload fails.
        let mut stashed = Vec::with_capacity(staged.len());
        let mut reloaded_assets = Vec::with_capacity(staged.len());
        let mut invalidated_batches = 0usize;

        for (asset_name, asset_id, prepared) in staged {
            let previous = self.assets.remove(&asset_id);
            match self.import_prepared_mesh(&asset_id, prepared) {
                Ok(_) => {
                    stashed.push((asset_id.clone(), previous));
                    reloaded_assets.push(asset_id);
                    if let Some(cache) = batch_cache.as_deref_mut() {
                        invalidated_batches += cache.invalidate_asset(&asset_name);
                    }
                }
                Err(err) => {
                    if let Some(prev) = previous {
                        self.assets.insert(asset_id, prev);
                    }
                    for (prev_id, prev_asset) in stashed.into_iter().rev() {
                        if let Some(prev) = prev_asset {
                            if let (_, Some(mut newly_imported)) =
                                self.assets.insert_replace(prev_id, prev)
                            {
                                self.free_asset_mega_allocations(&mut newly_imported);
                            }
                        } else if let Some(mut newly_imported) = self.assets.remove(&prev_id) {
                            self.free_asset_mega_allocations(&mut newly_imported);
                        }
                    }
                    return Err(err);
                }
            }
        }

        for (_, prev_asset) in stashed {
            if let Some(mut prev) = prev_asset {
                self.free_asset_mega_allocations(&mut prev);
            }
        }
        Ok(MoldPackReloadReport {
            reloaded_assets,
            geometry_generation: self.geometry_generation,
            invalidated_batches,
        })
    }

    /// Upload a `WorldStreamer` [`InstanceBatch`] into Kiln's `EINS` instance table cache only
    /// when `batch.dirty` or its monotonic generation has advanced (zero-alloc on clean frames).
    pub fn import_moldpack_instance_batch(
        &mut self,
        batch: &InstanceBatch,
        cache: &mut MoldPackBatchCache,
    ) -> Result<Option<(String, usize)>, RenderError> {
        let Some((id, bytes, count)) = cache.prepare_dirty_batch_table(batch).map_err(error)?
        else {
            return Ok(None);
        };
        self.import_instance_table(&id, &bytes)?;
        Ok(Some((id, count)))
    }
}
