//! Cached rows, scratch buffers, and staging types for dirty-row presentation.
use super::FullPresentationReason;
use super::dependency_index::DependencyIndex;
use crate::*;

/// Base and published rows, both in entity id order, and what the latest commit saw.
#[derive(Clone)]
pub(super) struct Rows {
    /// Empty when `base_mirrors_published` is true (in which case `published` holds the
    /// exact base rows); populated lazily before the first modifier diverges `published`.
    pub(super) base: Vec<RenderEntity>,
    pub(super) base_mirrors_published: bool,
    pub(super) index: DependencyIndex,
    /// `EngineWorld::topology_token` at the commit for O(1) fast-restore topology checks.
    pub(super) topology_token: Arc<crate::fast_snapshot::TopologyToken>,
    /// `EngineWorld::presentation_reset_epoch` at the commit.
    pub(super) reset_epoch: u64,
    /// `World` modifiers that ran at the commit: their output must be re-derived next step.
    pub(super) world_modifiers: Vec<String>,
}

impl Rows {
    #[inline]
    pub(super) fn base_slice<'a>(&'a self, published: &'a [RenderEntity]) -> &'a [RenderEntity] {
        if self.base_mirrors_published {
            published
        } else {
            &self.base
        }
    }
}

/// Reusable scratch buffers for steady-state dirty-row presentation steps.
/// Kept out of clones so snapshotting or cloning `OnDemandPresentation` never duplicates scratch.
#[derive(Default)]
pub(super) struct PresentationScratch {
    pub(super) transforms: Vec<TransformPatch>,
    pub(super) full_patches: Vec<(usize, Option<RenderEntity>, RenderEntity)>,
    pub(super) gated_positions: Vec<usize>,
    pub(super) gated_fresh: Vec<RenderEntity>,
    pub(super) derived_scratch: Vec<RenderEntity>,
    pub(super) collapsed: Vec<(Entity, usize, bool)>,
    pub(super) active_gate_ids: Vec<bevy_ecs::component::ComponentId>,
    pub(super) dirty_all_pos: Vec<usize>,
    pub(super) dirty_full_pos: Vec<usize>,
    pub(super) moved_pos: Vec<usize>,
    pub(super) moved_topo: Vec<u32>,
    pub(super) topo_mats: Vec<Mat4>,
    pub(super) seen_moved_pos: Vec<usize>,
    pub(super) seen_marks: Vec<u32>,
    pub(super) seen_gen: u32,
    /// Recycled `RenderEntity` slots for in-place `update_presentation_row_in_place` reuse
    /// (preserving `String` and `Box<T>` capacities across steady-state refreshes without
    /// breaking fail-atomicity).
    pub(super) reuse_pool: Vec<RenderEntity>,
    /// Double-buffered `PerTick` staging rows for fail-atomic in-place rebuilds.
    pub(super) per_tick_staging: Vec<RenderEntity>,
    /// Reusable entity-position scratch buffer for O(dirty) `Engine::fast_restore`.
    pub(super) restore_positions: Vec<u32>,
}

impl Clone for PresentationScratch {
    fn clone(&self) -> Self {
        Self::default()
    }
}

#[inline]
pub(super) fn take_reusable_from(pool: &mut Vec<RenderEntity>, id: &str) -> Option<RenderEntity> {
    let len = pool.len();
    if len == 0 {
        return None;
    }
    let start = len.saturating_sub(64);
    if let Some(rel) = pool[start..].iter().rposition(|row| row.id == id) {
        return Some(pool.swap_remove(start + rel));
    }
    pool.pop()
}

fn cap_presentation_vec<T>(vec: &mut Vec<T>, max_cap: usize) {
    vec.clear();
    if vec.capacity() > max_cap {
        vec.shrink_to_fit();
    }
}

impl PresentationScratch {
    pub(super) fn clear(&mut self) {
        self.transforms.clear();
        self.full_patches.clear();
        self.gated_positions.clear();
        self.gated_fresh.clear();
        self.derived_scratch.clear();
        self.collapsed.clear();
        self.active_gate_ids.clear();
        self.dirty_all_pos.clear();
        self.dirty_full_pos.clear();
        self.moved_pos.clear();
        self.moved_topo.clear();
        self.seen_moved_pos.clear();
    }

    pub(super) fn clear_and_cap(&mut self, entity_count: usize) {
        let cap = entity_count
            .saturating_mul(2)
            .clamp(256, engine_model::MAX_ENTITIES * 2);
        cap_presentation_vec(&mut self.transforms, cap);
        cap_presentation_vec(&mut self.full_patches, cap);
        cap_presentation_vec(&mut self.gated_positions, cap);
        cap_presentation_vec(&mut self.gated_fresh, cap);
        cap_presentation_vec(&mut self.derived_scratch, cap);
        cap_presentation_vec(&mut self.collapsed, cap);
        cap_presentation_vec(&mut self.active_gate_ids, 256);
        cap_presentation_vec(&mut self.dirty_all_pos, cap);
        cap_presentation_vec(&mut self.dirty_full_pos, cap);
        cap_presentation_vec(&mut self.moved_pos, cap);
        cap_presentation_vec(&mut self.moved_topo, cap);
        if self.topo_mats.capacity() > cap {
            self.topo_mats.clear();
            self.topo_mats.shrink_to_fit();
        }
        cap_presentation_vec(&mut self.seen_moved_pos, cap);
        if self.seen_marks.capacity() > cap {
            self.seen_marks.clear();
            self.seen_marks.shrink_to_fit();
            self.seen_gen = 0;
        }
        let reuse_cap = entity_count
            .saturating_mul(2)
            .clamp(64, engine_model::MAX_ENTITIES * 2);
        if self.reuse_pool.len() > reuse_cap {
            self.reuse_pool.truncate(reuse_cap);
        }
        if self.reuse_pool.capacity() > reuse_cap.saturating_mul(2) {
            self.reuse_pool.shrink_to_fit();
        }
        if !self.per_tick_staging.is_empty() && self.per_tick_staging.capacity() > cap {
            self.per_tick_staging.clear();
            self.per_tick_staging.shrink_to_fit();
        }
        cap_presentation_vec(&mut self.restore_positions, cap);
    }

    /// Pop a pooled `RenderEntity` slot, preferring an exact entity-id match from the
    /// recent tail so entity-specific `Box<T>` / `String` allocations (`Light`, `Skin`,
    /// `MaterialFeatures`, `Sprite`, `Surface`, etc.) stay warm across steady-state ticks
    /// instead of thrashing under LIFO order reversal.
    #[inline]
    pub(super) fn take_reusable(&mut self, id: &str) -> Option<RenderEntity> {
        take_reusable_from(&mut self.reuse_pool, id)
    }

    #[inline]
    pub(super) fn begin_seen_pass(&mut self, node_count: usize) -> u32 {
        if self.seen_marks.len() < node_count {
            self.seen_marks.resize(node_count, 0);
        }
        self.seen_gen = self.seen_gen.wrapping_add(1);
        if self.seen_gen == 0 {
            self.seen_marks.fill(0);
            self.seen_gen = 1;
        }
        self.seen_gen
    }
}

/// Copy-only transform patch for a row whose only change was its world transform.
#[derive(Clone, Copy)]
pub(super) struct TransformPatch {
    pub(super) position: usize,
    pub(super) translation: [f32; 3],
    pub(super) rotation: [f32; 4],
    pub(super) scale: [f32; 3],
    pub(super) world_matrix: [[f32; 4]; 4],
}

impl TransformPatch {
    pub(super) const ZERO: Self = Self {
        position: 0,
        translation: [0.0; 3],
        rotation: [0.0; 4],
        scale: [0.0; 3],
        world_matrix: [[0.0; 4]; 4],
    };

    #[cfg(debug_assertions)]
    pub(super) fn apply(&self, row: &mut RenderEntity) {
        row.translation = self.translation;
        row.rotation = self.rotation;
        row.scale = self.scale;
        row.world_matrix = Some(self.world_matrix);
    }
}

/// Live ids dirty on this step, split by whether a full `presentation_row` rebuild is required.
/// Both vectors are strictly sorted and deduplicated in entity id order.
pub(super) struct DirtySet<'w> {
    pub(super) all: Vec<&'w str>,
    pub(super) full_row: Vec<&'w str>,
}

impl DirtySet<'_> {
    #[inline]
    pub(super) fn contains_full(&self, id: &str) -> bool {
        self.full_row.binary_search(&id).is_ok()
    }
}

pub(super) struct ComputeStats {
    pub(super) transform_patched: usize,
    pub(super) full_rebuilt: usize,
    pub(super) modifiers_run: usize,
}

/// What a successful dirty-row step commits.
pub(super) enum Commit {
    /// New base and published lists (a full modifier pass or base/published split).
    Replace {
        base: Vec<RenderEntity>,
        base_mirrors_published: bool,
        published: Vec<RenderEntity>,
    },
    /// Incremental row patches staged in `OnDemandPresentation::scratch` (`transforms` and
    /// `full_patches`), each sorted in ascending row index order.
    PatchScratch,
    /// Fail-atomic incremental structural patch (for structural changes with no full pass):
    /// moves unchanged `RenderEntity` rows in-place with zero deep clones.
    StructuralPatch {
        removed_positions: Vec<usize>,
        base_mirrors_published: bool,
        fresh_base: Vec<RenderEntity>,
        fresh_published: Vec<RenderEntity>,
    },
}

pub(super) type DirectFlatOutcome = (
    usize,
    (Commit, Option<FullPresentationReason>, ComputeStats),
);

#[derive(Default)]
pub(super) struct PatchChunk {
    pub(super) transforms: Vec<TransformPatch>,
    pub(super) full_patches: Vec<(usize, Option<RenderEntity>, RenderEntity)>,
    pub(super) gated_positions: Vec<usize>,
    pub(super) gated_fresh: Vec<RenderEntity>,
    pub(super) full_rebuilt: usize,
}
