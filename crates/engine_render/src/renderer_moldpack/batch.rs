//! Generation-tracked `EINS` instance batch caching for `WorldStreamer` [`InstanceBatch`]es.

use engine_assets::moldpack::InstanceBatch;
use engine_model::instances::{InstanceRecord, InstanceTable};
use glam::Mat4;
use sha2::Digest;
use std::collections::BTreeMap;

/// Convert a `WorldStreamer` [`InstanceBatch`] into a validated Kiln `EINS` [`InstanceTable`],
/// reusing caller-owned `records` scratch capacity when available.
fn fill_instance_batch_records(
    batch: &InstanceBatch,
    records: &mut Vec<InstanceRecord>,
) -> Result<([f32; 3], [f32; 3]), String> {
    if batch.transforms.is_empty() {
        return Err("InstanceBatch is empty".into());
    }
    let mut min = [f32::INFINITY; 3];
    let mut max = [f32::NEG_INFINITY; 3];
    records.clear();
    records.reserve(batch.transforms.len());

    for raw in &batch.transforms {
        let mat = Mat4::from_cols_array(raw);
        let (scale_vec, rot, pos) = mat.to_scale_rotation_translation();
        let position = pos.to_array();
        if !position.iter().all(|v| v.is_finite()) {
            return Err("InstanceBatch transform contains nonfinite translation".into());
        }
        for i in 0..3 {
            min[i] = min[i].min(position[i]);
            max[i] = max[i].max(position[i]);
        }
        let uniform_scale =
            ((scale_vec.x.abs() + scale_vec.y.abs() + scale_vec.z.abs()) / 3.0).clamp(1e-4, 1000.0);
        let rotation = rot.normalize().to_array();
        records.push(InstanceRecord {
            position,
            rotation,
            scale: uniform_scale,
            palette_row: 0,
            reveal_key: 0,
        });
    }
    Ok((min, max))
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct CachedMoldBatch {
    generation: u64,
    table_id: String,
    count: usize,
}

/// Tracks `WorldStreamer` dirty `InstanceBatch` generations so unchanged batches skip
/// `EINS` re-encoding and GPU instance-table uploads with zero heap allocations on
/// steady-state lookups.
#[derive(Clone, Debug, Default)]
pub struct MoldPackBatchCache {
    /// Two-level map keyed by borrowed `&str` asset name then `lod_index`, avoiding
    /// `(asset_name.to_owned(), lod_index)` allocations on every clean steady-state check.
    batches: BTreeMap<String, BTreeMap<usize, CachedMoldBatch>>,
    records_scratch: Vec<InstanceRecord>,
}

impl MoldPackBatchCache {
    /// Create an empty batch generation cache.
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of tracked `(asset_name, lod_index)` batch keys.
    pub fn len(&self) -> usize {
        self.batches.values().map(BTreeMap::len).sum()
    }

    /// `true` when no batches are tracked.
    pub fn is_empty(&self) -> bool {
        self.batches.values().all(BTreeMap::is_empty)
    }

    /// Invalidate cached instance batches for a single `asset_name` (used during live hot-reload).
    /// Returns the number of cached LOD entries evicted.
    pub fn invalidate_asset(&mut self, asset_name: &str) -> usize {
        self.batches.remove(asset_name).map_or(0, |lods| lods.len())
    }

    /// Invalidate all tracked instance batches without releasing scratch capacity.
    pub fn invalidate_all(&mut self) -> usize {
        let count = self.len();
        self.batches.clear();
        count
    }

    /// Look up the currently uploaded Kiln `EINS` table SHA-256 ID and instance count for a batch
    /// with zero heap allocations.
    pub fn table_id(&self, asset_name: &str, lod_index: usize) -> Option<(&str, usize)> {
        self.batches
            .get(asset_name)
            .and_then(|lods| lods.get(&lod_index))
            .map(|entry| (entry.table_id.as_str(), entry.count))
    }

    /// Check whether `batch` needs re-encoding and upload (`batch.dirty` or generation changed)
    /// with zero heap allocations.
    pub fn needs_upload(&self, batch: &InstanceBatch) -> bool {
        match self
            .batches
            .get(batch.asset_name.as_str())
            .and_then(|lods| lods.get(&batch.lod_index))
        {
            Some(existing) => batch.dirty || existing.generation != batch.generation,
            None => !batch.transforms.is_empty(),
        }
    }

    /// Encode `batch` into `(sha256_id, eins_bytes, count)` ONLY if dirty or generation-changed.
    /// Steady-state clean hits perform zero heap allocations.
    pub fn prepare_dirty_batch_table(
        &mut self,
        batch: &InstanceBatch,
    ) -> Result<Option<(String, Vec<u8>, usize)>, String> {
        if batch.transforms.is_empty() {
            if let Some(lods) = self.batches.get_mut(batch.asset_name.as_str()) {
                lods.remove(&batch.lod_index);
            }
            return Ok(None);
        }
        if !self.needs_upload(batch) {
            return Ok(None);
        }
        let mut records = std::mem::take(&mut self.records_scratch);
        let fill_res = fill_instance_batch_records(batch, &mut records);
        let (min, max) = match fill_res {
            Ok(bounds) => bounds,
            Err(err) => {
                records.clear();
                self.records_scratch = records;
                return Err(err);
            }
        };
        let count = records.len();
        let table = InstanceTable { min, max, records };
        let encoded = table.encode();
        let mut reused = table.records;
        reused.clear();
        self.records_scratch = reused;
        let bytes = encoded?;
        let id = format!("{:x}", sha2::Sha256::digest(&bytes));
        let entry = CachedMoldBatch {
            generation: batch.generation,
            table_id: id.clone(),
            count,
        };
        if let Some(lods) = self.batches.get_mut(batch.asset_name.as_str()) {
            lods.insert(batch.lod_index, entry);
        } else {
            let mut lods = BTreeMap::new();
            lods.insert(batch.lod_index, entry);
            self.batches.insert(batch.asset_name.clone(), lods);
        }
        Ok(Some((id, bytes, count)))
    }
}
