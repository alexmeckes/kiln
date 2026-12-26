//! Hot/Cold Structure-of-Arrays (SoA) transform storage and lazy materialization tracking
//! for [`super::OnDemandPresentation`].
//!
//! Keeps per-tick `DirtyRows` transform updates inside compact contiguous arrays
//! (`world_matrices`: 64 B, `trs`: 40 B, `active`: 1 B, `flags`: 1 B) instead of striding
//! across ~600-byte cold `RenderEntity` structs, while materializing `&[RenderEntity]`
//! lazily on demand with zero steady-state allocations.

use super::scratch::TransformPatch;
use crate::{Mat4, Quat, RenderEntity, Vec3};

const HOT_FLAG_HAS_SKIN: u8 = 1 << 0;
const HOT_FLAG_HAS_WORLD_MATRIX: u8 = 1 << 1;

/// Compact hot decomposed transform matching `RenderEntity::{translation, rotation, scale}`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HotTrs {
    pub translation: [f32; 3],
    pub rotation: [f32; 4],
    pub scale: [f32; 3],
}

impl HotTrs {
    pub const IDENTITY: Self = Self {
        translation: [0.0; 3],
        rotation: [0.0, 0.0, 0.0, 1.0],
        scale: [1.0; 3],
    };
}

#[inline]
pub(super) fn flatten_mat4(m: [[f32; 4]; 4]) -> [f32; 16] {
    [
        m[0][0], m[0][1], m[0][2], m[0][3], m[1][0], m[1][1], m[1][2], m[1][3], m[2][0], m[2][1],
        m[2][2], m[2][3], m[3][0], m[3][1], m[3][2], m[3][3],
    ]
}

#[inline]
pub(super) fn unflatten_mat4(m: [f32; 16]) -> [[f32; 4]; 4] {
    [
        [m[0], m[1], m[2], m[3]],
        [m[4], m[5], m[6], m[7]],
        [m[8], m[9], m[10], m[11]],
        [m[12], m[13], m[14], m[15]],
    ]
}

#[inline]
fn extract_hot_tuple(row: &RenderEntity) -> ([f32; 16], HotTrs, bool, u8) {
    let mut flags = 0u8;
    if row.skin.is_some() || row.sprite_skin.is_some() {
        flags |= HOT_FLAG_HAS_SKIN;
    }
    let world_matrix = if let Some(mat) = row.world_matrix {
        flags |= HOT_FLAG_HAS_WORLD_MATRIX;
        flatten_mat4(mat)
    } else {
        Mat4::from_scale_rotation_translation(
            Vec3::from_array(row.scale),
            Quat::from_array(row.rotation),
            Vec3::from_array(row.translation),
        )
        .to_cols_array()
    };
    let trs = HotTrs {
        translation: row.translation,
        rotation: row.rotation,
        scale: row.scale,
    };
    (world_matrix, trs, row.active, flags)
}

/// Contiguous hot SoA arrays strictly parallel to canonical entity ID order (`0..N`).
#[derive(Clone, Default)]
pub(super) struct HotPresentationArrays {
    /// Column-major 4×4 world matrices (64 bytes = 1 cache line each).
    pub(super) world_matrices: Vec<[f32; 16]>,
    /// Decomposed hot transforms (40 bytes each).
    pub(super) trs: Vec<HotTrs>,
    /// Entity active visibility flags (1 byte each).
    pub(super) active: Vec<bool>,
    /// Per-row compact bitflags (`HOT_FLAG_HAS_SKIN`, `HOT_FLAG_HAS_WORLD_MATRIX`).
    pub(super) flags: Vec<u8>,
}

impl HotPresentationArrays {
    #[inline]
    pub(super) fn len(&self) -> usize {
        self.active.len()
    }

    pub(super) fn clear(&mut self) {
        self.world_matrices.clear();
        self.trs.clear();
        self.active.clear();
        self.flags.clear();
    }

    pub(super) fn with_capacity(cap: usize) -> Self {
        Self {
            world_matrices: Vec::with_capacity(cap),
            trs: Vec::with_capacity(cap),
            active: Vec::with_capacity(cap),
            flags: Vec::with_capacity(cap),
        }
    }

    #[inline]
    pub(super) fn push_raw(&mut self, mat: [f32; 16], trs: HotTrs, active: bool, flags: u8) {
        self.world_matrices.push(mat);
        self.trs.push(trs);
        self.active.push(active);
        self.flags.push(flags);
    }

    #[inline]
    pub(super) fn push_row(&mut self, row: &RenderEntity) {
        let (mat, trs, active, flags) = extract_hot_tuple(row);
        self.push_raw(mat, trs, active, flags);
    }

    #[inline]
    pub(super) fn insert_row(&mut self, pos: usize, row: &RenderEntity) {
        let (mat, trs, active, flags) = extract_hot_tuple(row);
        self.world_matrices.insert(pos, mat);
        self.trs.insert(pos, trs);
        self.active.insert(pos, active);
        self.flags.insert(pos, flags);
    }

    #[inline]
    pub(super) fn remove(&mut self, pos: usize) {
        self.world_matrices.remove(pos);
        self.trs.remove(pos);
        self.active.remove(pos);
        self.flags.remove(pos);
    }

    /// Rebuild all hot SoA slices in-place from `rows`, reusing existing Vec capacities.
    pub(super) fn rebuild_from_rows(&mut self, rows: &[RenderEntity]) {
        self.clear();
        let len = rows.len();
        self.world_matrices.reserve(len);
        self.trs.reserve(len);
        self.active.reserve(len);
        self.flags.reserve(len);
        for row in rows {
            self.push_row(row);
        }
    }

    #[inline]
    pub(super) fn has_skin(&self, pos: usize) -> bool {
        (self.flags[pos] & HOT_FLAG_HAS_SKIN) != 0
    }

    #[inline]
    pub(super) fn world_matrix_mat4(&self, pos: usize) -> Mat4 {
        Mat4::from_cols_array(&self.world_matrices[pos])
    }

    #[inline]
    pub(super) fn apply_transform_patch(&mut self, patch: &TransformPatch) {
        let pos = patch.position;
        self.world_matrices[pos] = flatten_mat4(patch.world_matrix);
        self.trs[pos] = HotTrs {
            translation: patch.translation,
            rotation: patch.rotation,
            scale: patch.scale,
        };
        self.flags[pos] |= HOT_FLAG_HAS_WORLD_MATRIX;
    }

    #[inline]
    pub(super) fn mark_all_world_matrices_present(&mut self) {
        for flag in &mut self.flags {
            *flag |= HOT_FLAG_HAS_WORLD_MATRIX;
        }
    }

    #[inline]
    pub(super) fn apply_full_row(&mut self, pos: usize, row: &RenderEntity) {
        let (mat, trs, active, flags) = extract_hot_tuple(row);
        self.world_matrices[pos] = mat;
        self.trs[pos] = trs;
        self.active[pos] = active;
        self.flags[pos] = flags;
    }

    /// Sync hot transform fields for `pos` into cold `RenderEntity`.
    #[inline]
    pub(super) fn sync_row_into(&self, pos: usize, row: &mut RenderEntity) {
        let trs = self.trs[pos];
        row.translation = trs.translation;
        row.rotation = trs.rotation;
        row.scale = trs.scale;
        row.world_matrix = if (self.flags[pos] & HOT_FLAG_HAS_WORLD_MATRIX) != 0 {
            Some(unflatten_mat4(self.world_matrices[pos]))
        } else {
            None
        };
    }
}

/// Deduplicated set of row indices where [`HotPresentationArrays`] holds newer transform
/// values than a cold `Vec<RenderEntity>` buffer.
#[derive(Clone, Default)]
pub(super) struct PendingHotSync {
    pub(super) indices: Vec<usize>,
    bits: Vec<u64>,
    pub(super) all: bool,
}

impl PendingHotSync {
    #[inline]
    pub(super) fn is_empty(&self) -> bool {
        !self.all && self.indices.is_empty()
    }

    #[cfg(test)]
    #[inline]
    pub(super) fn pending_len(&self, total_rows: usize) -> usize {
        if self.all {
            total_rows
        } else {
            self.indices.len()
        }
    }

    #[inline]
    pub(super) fn clear(&mut self) {
        if self.all {
            self.bits.fill(0);
            self.all = false;
        } else {
            for &pos in &self.indices {
                let word = pos >> 6;
                if let Some(slot) = self.bits.get_mut(word) {
                    *slot = 0;
                }
            }
        }
        self.indices.clear();
    }

    pub(super) fn clear_and_cap(&mut self, entity_count: usize) {
        self.clear();
        let cap = entity_count
            .saturating_mul(2)
            .clamp(256, engine_model::MAX_ENTITIES * 2);
        if self.indices.capacity() > cap {
            self.indices.shrink_to_fit();
        }
        let bit_cap = (cap >> 6).max(8);
        if self.bits.capacity() > bit_cap {
            self.bits.clear();
            self.bits.shrink_to_fit();
        }
    }

    #[inline]
    pub(super) fn mark_index(&mut self, pos: usize) {
        if self.all {
            return;
        }
        let word = pos >> 6;
        let bit = 1u64 << (pos & 63);
        if word >= self.bits.len() {
            self.bits.resize(word + 1, 0);
        }
        if (self.bits[word] & bit) == 0 {
            self.bits[word] |= bit;
            self.indices.push(pos);
        }
    }

    #[inline]
    pub(super) fn mark_all(&mut self) {
        self.all = true;
        self.indices.clear();
    }

    #[cfg(debug_assertions)]
    #[inline]
    pub(super) fn contains(&self, pos: usize) -> bool {
        if self.all {
            return true;
        }
        let word = pos >> 6;
        let bit = 1u64 << (pos & 63);
        self.bits.get(word).is_some_and(|w| (*w & bit) != 0)
    }

    pub(super) fn sync_into(&self, hot: &HotPresentationArrays, rows: &mut [RenderEntity]) {
        if self.all {
            for (pos, row) in rows.iter_mut().enumerate() {
                hot.sync_row_into(pos, row);
            }
        } else {
            for &pos in &self.indices {
                if let Some(row) = rows.get_mut(pos) {
                    hot.sync_row_into(pos, row);
                }
            }
        }
    }
}

/// Patch a sorted `Vec<RenderEntity>` AND its parallel [`HotPresentationArrays`] in lockstep
/// for a structural delta with zero deep clones of unchanged rows.
pub(super) fn apply_structural_patch_with_hot(
    rows: &mut Vec<RenderEntity>,
    hot: &mut HotPresentationArrays,
    removed_positions: &[usize],
    fresh: Vec<RenderEntity>,
) {
    if removed_positions.len() + fresh.len() <= 8 {
        for &pos in removed_positions.iter().rev() {
            rows.remove(pos);
            hot.remove(pos);
        }
        for row in fresh {
            match rows.binary_search_by(|existing| existing.id.cmp(&row.id)) {
                Ok(pos) => {
                    hot.apply_full_row(pos, &row);
                    rows[pos] = row;
                }
                Err(pos) => {
                    hot.insert_row(pos, &row);
                    rows.insert(pos, row);
                }
            }
        }
        return;
    }
    let old_rows = std::mem::take(rows);
    let old_hot = std::mem::take(hot);
    let out_cap = old_rows
        .len()
        .saturating_sub(removed_positions.len())
        .saturating_add(fresh.len());
    let mut out_rows = Vec::with_capacity(out_cap);
    let mut out_hot = HotPresentationArrays::with_capacity(out_cap);
    let mut rem_iter = removed_positions.iter().copied().peekable();
    let mut fresh_iter = fresh.into_iter().peekable();
    for (old_idx, old_row) in old_rows.into_iter().enumerate() {
        if rem_iter.peek() == Some(&old_idx) {
            rem_iter.next();
            continue;
        }
        while let Some(next_fresh) = fresh_iter.peek() {
            if next_fresh.id < old_row.id {
                let fresh_row = fresh_iter.next().unwrap();
                out_hot.push_row(&fresh_row);
                out_rows.push(fresh_row);
            } else {
                break;
            }
        }
        if fresh_iter.peek().is_some_and(|next| next.id == old_row.id) {
            let fresh_row = fresh_iter.next().unwrap();
            out_hot.push_row(&fresh_row);
            out_rows.push(fresh_row);
        } else {
            out_hot.push_raw(
                old_hot.world_matrices[old_idx],
                old_hot.trs[old_idx],
                old_hot.active[old_idx],
                old_hot.flags[old_idx],
            );
            out_rows.push(old_row);
        }
    }
    for fresh_row in fresh_iter {
        out_hot.push_row(&fresh_row);
        out_rows.push(fresh_row);
    }
    *rows = out_rows;
    *hot = out_hot;
}
