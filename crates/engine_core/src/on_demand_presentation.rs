//! Dirty-row presentation (`docs/engine-contracts.md`
//! "Presentation"). Presentation stays a step product: each step recomputes only the rows
//! whose output can have changed since the previous step, and every other row is the row
//! computed earlier, which is bit-identical because a row is a pure function of inputs that
//! did not change. A drawn frame reads `Engine::presentation_ref` and rebuilds nothing.
//!
//! A row is dirty at a step when, since the previous step boundary (`tick_dirty`):
//! 1. a registered component on its entity changed, was added or removed, or the entity was
//!    spawned, despawned, reparented or recycled;
//! 2. its world matrix can have changed: it or an ancestor had a `Transform` change or a
//!    structural change (the subtree, through a child index keyed by referenced parent id);
//! 3. it carries a `Skin` or `SpriteSkin2d` whose joint or bone is matrix-dirty (rule 2),
//!    through a reverse index keyed by referenced id, so a despawned joint id still finds
//!    its owners (rule 5 of the decision: invalid worlds fault on the same tick as PerTick);
//! 4. a modifier scope says so (`PresentationModifierScope`).
//!
//! The cache keeps base rows (`EngineWorld::presentation_row`, before any modifier) apart
//! from the published rows, because modifiers are not idempotent: a published row is always
//! re-derived from its base row with every applicable modifier in name order, never patched.
//! All fallible work of a step runs into scratch; the cache commits only after every row and
//! modifier succeeded, so a faulting step leaves the last good list published.
//!
//! Debug builds (`debug_assertions`) also run the full `EngineWorld::presentation` after every
//! dirty-row step and fault with `presentation cache divergence: <id>` on any difference.
//! Nothing here is state: no checkpoint, hash, snapshot shape or catalog entry changes.
use crate::*;

mod dependency_index;
mod direct_compute;
mod fallback_compute;
mod hot_soa;
mod scratch;

use dependency_index::DependencyIndex;
pub use hot_soa::HotTrs;
use hot_soa::{
    HotPresentationArrays, PendingHotSync, apply_structural_patch_with_hot, flatten_mat4,
};
use scratch::{Commit, PresentationScratch, Rows};

/// How `Engine` maintains its published presentation after each step. Host configuration,
/// never catalog identity or state; every candidate engine inherits it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PresentationMode {
    /// Recompute only rows whose inputs changed this step (the default).
    #[default]
    DirtyRows,
    /// Rebuild every row at every step (the legacy path; a reference and kill switch).
    PerTick,
    /// Skip all per-step presentation maintenance (zero dirty-row, matrix, or modifier work)
    /// for headless batch simulation. Switching back to `DirtyRows` or `PerTick` rebuilds
    /// presentation rows on the next step.
    Disabled,
}

/// What a presentation modifier's output depends on. Given at registration, never part of
/// the catalog: modifier names alone stay in `catalog_hash`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PresentationModifierScope {
    /// Each row's output depends only on that row and its own entity's components and world
    /// matrix. Runs over the step's dirty rows, as one slice in id order.
    RowLocal,
    /// Each row's output depends only on that row, its own entity and the named registered
    /// components and resources anywhere in the world, never on other rows of the slice. Runs
    /// over every row at a step where a named value changed or a structural change happened,
    /// otherwise over the dirty rows like `RowLocal`.
    Rows { reads: Vec<String> },
    /// Anything (the legacy contract). Runs over every row at every step, or with
    /// `when_present: Some(component)` only at steps where some entity has that component;
    /// it must change nothing when no entity has it.
    World { when_present: Option<String> },
}

/// Why the latest full pass re-derived every published row.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind", content = "name")]
pub enum FullPresentationReason {
    /// `EngineBuilder::build`.
    Build,
    /// A restored candidate (restore, save load, pause toggle).
    Restore,
    /// An edited candidate.
    Edit,
    /// `Engine::replace_resources`.
    ReplaceResources,
    /// `EngineWorld::mark_presentation_discontinuity` during the step.
    Discontinuity,
    /// The ECS world was replaced during the step (entity batch, pause toggle).
    WorldSwapped,
    /// The first dirty-row step after `PresentationMode::PerTick`.
    ModeChange,
    /// `PresentationMode::PerTick` rebuilds every row at every step.
    PerTick,
    /// A non-`RowLocal` modifier ran over every row (base rows still only where dirty).
    Modifier(String),
}

/// Presentation maintenance so far. Diagnostics only; never state.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PresentationReceipt {
    pub mode: PresentationMode,
    /// Published rows.
    pub rows: usize,
    /// Base rows the latest step recomputed (every row on a full row rebuild).
    pub dirty_rows_last_step: usize,
    /// Dirty rows updated via the copy-only transform patch path on the latest step.
    pub transform_patched_last_step: usize,
    /// Rows rebuilt via `presentation_row` on the latest step.
    pub full_rebuilt_last_step: usize,
    /// Presentation modifiers invoked on the latest step.
    pub modifiers_run_last_step: usize,
    /// Builds, candidates and steps that re-derived every published row.
    pub full_passes: u64,
    pub last_full_reason: Option<FullPresentationReason>,
}

/// A registered modifier and its scope.
#[derive(Clone)]
pub(crate) struct ScopedModifier {
    pub(crate) run: PresentationModifier,
    pub(crate) scope: PresentationModifierScope,
    /// Optional component gate resolved at registration (`World { when_present }` or
    /// `add_scoped_presentation_modifier_when_present`).
    pub(crate) gate: Option<TypeId>,
    /// True for gated `RowLocal`/`Rows` modifiers: promises rows without `gate` are untouched,
    /// allowing mixed-world dirty-row partitioning to keep unmatched rows on `TransformPatch`.
    pub(crate) per_row_gate: bool,
}

impl EngineBuilder {
    /// Register a named, versioned read-only presentation projection with the scope its
    /// output depends on (`PresentationModifierScope`). Modifiers run in name order over
    /// the rows of each step; the scope only decides which rows a step re-derives. Names in
    /// the scope must already be registered. The scope is host-independent and never enters
    /// the catalog, so changing it changes no identity.
    pub fn add_scoped_presentation_modifier(
        &mut self,
        name: &str,
        scope: PresentationModifierScope,
        modifier: PresentationModifier,
    ) -> Result<&mut Self, String> {
        self.add_scoped_presentation_modifier_inner(name, scope, None, modifier)
    }

    /// Register a scoped presentation modifier gated on `when_present` being present on an
    /// entity. When no entity in the world carries `when_present`, the modifier is skipped
    /// completely. For `RowLocal` and `Rows` scopes, the modifier must leave rows whose entity
    /// does not carry `when_present` unchanged so mixed worlds can keep unmatched moving rows
    /// on the zero-clone transform patch fast path.
    pub fn add_scoped_presentation_modifier_when_present(
        &mut self,
        name: &str,
        scope: PresentationModifierScope,
        when_present: impl Into<String>,
        modifier: PresentationModifier,
    ) -> Result<&mut Self, String> {
        self.add_scoped_presentation_modifier_inner(
            name,
            scope,
            Some(when_present.into()),
            modifier,
        )
    }

    fn add_scoped_presentation_modifier_inner(
        &mut self,
        name: &str,
        scope: PresentationModifierScope,
        explicit_gate: Option<String>,
        modifier: PresentationModifier,
    ) -> Result<&mut Self, String> {
        if name.is_empty() || name.len() > 128 || name.chars().any(char::is_control) {
            return Err("Presentation modifier names must contain 1..128 printable bytes".into());
        }
        if self.registry.presentation_modifiers.contains_key(name) {
            return Err(format!("Duplicate presentation modifier {name}"));
        }
        let scope_gate = match &scope {
            PresentationModifierScope::RowLocal
            | PresentationModifierScope::World { when_present: None } => None,
            PresentationModifierScope::Rows { reads } => {
                if let Some(unknown) = reads.iter().find(|read| {
                    !self.registry.components.contains_key(*read)
                        && !self.registry.resources.contains_key(*read)
                }) {
                    return Err(format!(
                        "Presentation modifier {name} reads unregistered {unknown}"
                    ));
                }
                None
            }
            PresentationModifierScope::World {
                when_present: Some(component),
            } => Some(component.clone()),
        };
        let gate_name = match (scope_gate, explicit_gate) {
            (Some(a), Some(b)) if a != b => {
                return Err(format!(
                    "Presentation modifier {name} has conflicting gates {a} and {b}"
                ));
            }
            (Some(a), _) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        };
        let gate = match gate_name {
            Some(component) => Some(
                self.registry
                    .components
                    .get(&component)
                    .ok_or_else(|| {
                        format!("Presentation modifier {name} gate {component} is not registered")
                    })?
                    .ty,
            ),
            None => None,
        };
        let per_row_gate =
            gate.is_some() && !matches!(scope, PresentationModifierScope::World { .. });
        self.registry.presentation_modifiers.insert(
            name.into(),
            ScopedModifier {
                run: modifier,
                scope,
                gate,
                per_row_gate,
            },
        );
        Ok(self)
    }
}

impl EngineWorld {
    /// Run the selected modifiers over `rows` in name order with the legacy error format.
    /// Returns the number of modifiers executed.
    pub(crate) fn run_presentation_modifiers(
        &self,
        rows: &mut [RenderEntity],
        select: impl Fn(&str, &ScopedModifier) -> bool,
    ) -> Result<usize, String> {
        let mut count = 0usize;
        for (name, modifier) in &self.registry.presentation_modifiers {
            if select(name, modifier) {
                (modifier.run)(self, rows)
                    .map_err(|error| format!("Presentation {name}: {error}"))?;
                count += 1;
            }
        }
        Ok(count)
    }

    /// Some entity has a component of this type. Archetype membership over-approximates
    /// (an extra `true` only runs a modifier that changes nothing), never under-approximates.
    fn component_present(&self, ty: TypeId) -> bool {
        self.ecs.components().get_id(ty).is_some_and(|component| {
            self.ecs
                .archetypes()
                .iter()
                .any(|archetype| !archetype.is_empty() && archetype.contains(component))
        })
    }

    /// The `World` modifiers whose gate holds now.
    fn active_world_modifiers(&self) -> Vec<String> {
        self.registry
            .presentation_modifiers
            .iter()
            .filter(|(_, modifier)| match modifier.scope {
                PresentationModifierScope::World { .. } => {
                    modifier.gate.is_none_or(|ty| self.component_present(ty))
                }
                _ => false,
            })
            .map(|(name, _)| name.clone())
            .collect()
    }

    /// The live entity id matching `id` (borrowed from the world), if any.
    #[inline]
    fn live_id(&self, id: &str) -> Option<&str> {
        self.entities.live_id(id)
    }
}

/// The engine's published presentation and the hot/cold SoA dirty-row cache behind it.
#[derive(Default)]
pub(crate) struct OnDemandPresentation {
    mode: PresentationMode,
    /// Compact hot SoA arrays updated directly on transform-only ticks without touching
    /// ~600-byte cold `RenderEntity` rows.
    hot: HotPresentationArrays,
    /// Cold `RenderEntity` backing storage; moved into `materialized` with zero copies
    /// on first `published()` call after a mutation, and reclaimed on the next step.
    cold_published: std::sync::Mutex<Vec<RenderEntity>>,
    /// Lazily materialized `&[RenderEntity]` view synced from `hot` on demand.
    materialized: std::sync::OnceLock<Vec<RenderEntity>>,
    /// Rows where `hot` holds newer transforms than `cold_published`.
    pending_hot_sync: PendingHotSync,
    /// Rows where `hot` holds newer transforms than `rows.base` when `!base_mirrors_published`.
    pending_base_sync: PendingHotSync,
    /// `None` under `PerTick` or before the first full build: the next dirty-row step
    /// rebuilds every row.
    rows: Option<Rows>,
    scratch: PresentationScratch,
    dirty_rows_last_step: usize,
    pub(crate) transform_patched_last_step: usize,
    full_rebuilt_last_step: usize,
    modifiers_run_last_step: usize,
    full_passes: u64,
    last_full_reason: Option<FullPresentationReason>,
    presentation_revision: u64,
    last_dirty_indices: Vec<usize>,
    last_dirty_indices_exact: bool,
    /// Test hook: drop this id from every dirty set (proves the debug divergence check).
    #[cfg(test)]
    pub(crate) suppress_dirty: Option<String>,
}

impl Clone for OnDemandPresentation {
    fn clone(&self) -> Self {
        let (cold_vec, pending_hot_sync) = if let Some(mat) = self.materialized.get() {
            (mat.clone(), PendingHotSync::default())
        } else {
            (
                self.cold_published
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone(),
                self.pending_hot_sync.clone(),
            )
        };
        Self {
            mode: self.mode,
            hot: self.hot.clone(),
            cold_published: std::sync::Mutex::new(cold_vec),
            materialized: std::sync::OnceLock::new(),
            pending_hot_sync,
            pending_base_sync: self.pending_base_sync.clone(),
            rows: self.rows.clone(),
            scratch: self.scratch.clone(),
            dirty_rows_last_step: self.dirty_rows_last_step,
            transform_patched_last_step: self.transform_patched_last_step,
            full_rebuilt_last_step: self.full_rebuilt_last_step,
            modifiers_run_last_step: self.modifiers_run_last_step,
            full_passes: self.full_passes,
            last_full_reason: self.last_full_reason.clone(),
            presentation_revision: self.presentation_revision,
            last_dirty_indices: self.last_dirty_indices.clone(),
            last_dirty_indices_exact: self.last_dirty_indices_exact,
            #[cfg(test)]
            suppress_dirty: self.suppress_dirty.clone(),
        }
    }
}

impl OnDemandPresentation {
    pub(crate) fn with_mode(mode: PresentationMode) -> Self {
        Self {
            mode,
            ..Self::default()
        }
    }

    #[inline]
    fn reclaim_materialized(&mut self) {
        if let Some(vec) = self.materialized.take() {
            *self
                .cold_published
                .get_mut()
                .unwrap_or_else(|e| e.into_inner()) = vec;
            self.pending_hot_sync.clear();
        }
    }

    #[inline]
    fn flush_pending_cold_and_base(&mut self) {
        self.reclaim_materialized();
        if !self.pending_hot_sync.is_empty() {
            let cold = self
                .cold_published
                .get_mut()
                .unwrap_or_else(|e| e.into_inner());
            self.pending_hot_sync.sync_into(&self.hot, cold);
            self.pending_hot_sync.clear();
        }
        if !self.pending_base_sync.is_empty() {
            if let Some(rows) = self.rows.as_mut()
                && !rows.base_mirrors_published
            {
                self.pending_base_sync.sync_into(&self.hot, &mut rows.base);
            }
            self.pending_base_sync.clear();
        }
    }

    /// Lazily materialize and borrow `&[RenderEntity]`, syncing any pending hot SoA
    /// transforms into the existing `Vec<RenderEntity>` with zero heap allocations.
    pub(crate) fn published(&self) -> &[RenderEntity] {
        if let Some(slice) = self.materialized.get() {
            return slice.as_slice();
        }
        self.materialized
            .get_or_init(|| {
                let mut vec = std::mem::take(
                    &mut *self
                        .cold_published
                        .lock()
                        .unwrap_or_else(|e| e.into_inner()),
                );
                if !self.pending_hot_sync.is_empty() {
                    self.pending_hot_sync.sync_into(&self.hot, &mut vec);
                }
                vec
            })
            .as_slice()
    }

    /// Zero-copy contiguous column-major 4×4 world matrices in canonical entity ID order.
    #[inline]
    pub(crate) fn hot_world_matrices(&self) -> &[[f32; 16]] {
        &self.hot.world_matrices
    }

    /// Zero-copy contiguous hot TRS transforms in canonical entity ID order.
    #[inline]
    pub(crate) fn hot_trs(&self) -> &[HotTrs] {
        &self.hot.trs
    }

    /// Zero-copy contiguous entity active flags in canonical entity ID order.
    #[inline]
    pub(crate) fn hot_active(&self) -> &[bool] {
        &self.hot.active
    }

    #[cfg(test)]
    pub(crate) fn is_materialized(&self) -> bool {
        self.materialized.get().is_some()
    }

    #[cfg(test)]
    pub(crate) fn pending_hot_sync_len(&self) -> usize {
        self.pending_hot_sync.pending_len(self.hot.len())
    }

    pub(crate) fn revision(&self) -> u64 {
        self.presentation_revision
    }
    pub(crate) fn last_dirty_indices(&self) -> Option<&[usize]> {
        self.last_dirty_indices_exact
            .then_some(self.last_dirty_indices.as_slice())
    }
    pub(crate) fn mode(&self) -> PresentationMode {
        self.mode
    }
    /// Switching to `DirtyRows` makes the next step rebuild every row; the published list is
    /// unchanged until then. Switching to `Disabled` drops cached presentation state so
    /// headless stepping performs zero presentation work.
    pub(crate) fn set_mode(&mut self, mode: PresentationMode) {
        self.mode = mode;
        match mode {
            PresentationMode::DirtyRows => {}
            PresentationMode::PerTick => {
                self.rows = None;
                self.pending_base_sync.clear();
            }
            PresentationMode::Disabled => {
                self.reclaim_materialized();
                self.cold_published
                    .get_mut()
                    .unwrap_or_else(|e| e.into_inner())
                    .clear();
                self.hot.clear();
                self.pending_hot_sync.clear_and_cap(0);
                self.pending_base_sync.clear_and_cap(0);
                self.rows = None;
                self.scratch.clear_and_cap(0);
                self.dirty_rows_last_step = 0;
                self.transform_patched_last_step = 0;
                self.full_rebuilt_last_step = 0;
                self.modifiers_run_last_step = 0;
                self.last_dirty_indices.clear();
                self.last_dirty_indices_exact = false;
                self.presentation_revision = self.presentation_revision.wrapping_add(1);
            }
        }
    }
    #[cfg(test)]
    pub(crate) fn scratch_metrics(&self) -> [(usize, usize); 4] {
        [
            (
                self.scratch.transforms.as_ptr() as usize,
                self.scratch.transforms.capacity(),
            ),
            (
                self.scratch.dirty_all_pos.as_ptr() as usize,
                self.scratch.dirty_all_pos.capacity(),
            ),
            (
                self.scratch.moved_pos.as_ptr() as usize,
                self.scratch.moved_pos.capacity(),
            ),
            (
                self.scratch.seen_marks.as_ptr() as usize,
                self.scratch.seen_marks.capacity(),
            ),
        ]
    }

    #[cfg(test)]
    pub(crate) fn reuse_pool_len(&self) -> usize {
        self.scratch.reuse_pool.len()
    }

    #[cfg(test)]
    pub(crate) fn base_mirrors_published(&self) -> bool {
        self.rows
            .as_ref()
            .is_some_and(|rows| rows.base_mirrors_published)
    }

    #[cfg(test)]
    pub(crate) fn direct_compute_for_test(&mut self, world: &EngineWorld) -> Result<bool, String> {
        self.reclaim_materialized();
        let rows = self.rows.as_ref().expect("Dirty-row cache present");
        let changes = StepChanges::read(world, rows);
        let cold = self
            .cold_published
            .get_mut()
            .unwrap_or_else(|e| e.into_inner());
        let outcome = Self::try_compute_direct_flat(
            world,
            rows,
            &self.hot,
            cold,
            &changes,
            &mut self.scratch,
            self.suppress_dirty.is_some(),
        );
        match outcome {
            Some(Ok(_)) => Ok(true),
            Some(Err(err)) => Err(err),
            None => Ok(false),
        }
    }

    pub(crate) fn receipt(&self) -> PresentationReceipt {
        PresentationReceipt {
            mode: self.mode,
            rows: self.hot.len(),
            dirty_rows_last_step: self.dirty_rows_last_step,
            transform_patched_last_step: self.transform_patched_last_step,
            full_rebuilt_last_step: self.full_rebuilt_last_step,
            modifiers_run_last_step: self.modifiers_run_last_step,
            full_passes: self.full_passes,
            last_full_reason: self.last_full_reason.clone(),
        }
    }

    pub(crate) fn take_restore_positions_scratch(&mut self) -> Vec<u32> {
        let mut buf = std::mem::take(&mut self.scratch.restore_positions);
        buf.clear();
        buf
    }

    pub(crate) fn return_restore_positions_scratch(&mut self, mut buf: Vec<u32>) {
        buf.clear();
        let cap = self
            .hot
            .len()
            .saturating_mul(2)
            .clamp(256, engine_model::MAX_ENTITIES * 2);
        if buf.capacity() > cap {
            buf.shrink_to_fit();
        }
        self.scratch.restore_positions = buf;
    }

    /// Refresh presentation after `Engine::fast_restore`, patching only the O(dirty)
    /// restored rows in-place into compact hot SoA arrays when topology, hierarchy, and
    /// modifiers allow, or reusing existing `RenderEntity` allocations in-place on
    /// same-topology restores.
    pub(crate) fn restore_from_fast_snapshot(
        &mut self,
        world: &EngineWorld,
        delta: crate::fast_snapshot::FastRestoreDelta,
        positions: &mut Vec<u32>,
    ) -> Result<(), String> {
        if self.mode == PresentationMode::Disabled {
            return Ok(());
        }
        self.reclaim_materialized();
        if delta.same_topology
            && self.mode == PresentationMode::DirtyRows
            && let Some(rows) = self.rows.as_ref()
            && Arc::ptr_eq(&rows.topology_token, &world.topology_token)
            && self.hot.len() == world.entities.len()
        {
            let has_modifiers = !world.registry.presentation_modifiers.is_empty();
            if delta.transform_only
                && delta.has_exact_positions
                && !rows.index.has_graph()
                && !has_modifiers
                && !world.has_component_type::<Skin>()
                && !world.has_component_type::<SpriteSkin2d>()
            {
                if positions.len() > 1 {
                    positions.sort_unstable();
                    positions.dedup();
                }
                self.scratch.transforms.clear();
                self.scratch.transforms.reserve(positions.len());
                for &pos in positions.iter() {
                    let pos_usize = pos as usize;
                    let entity = rows.index.entities[pos_usize];
                    let (transform, world_matrix) =
                        world.root_presentation_transform_entity(entity)?;
                    self.scratch.transforms.push(scratch::TransformPatch {
                        position: pos_usize,
                        translation: transform.translation,
                        rotation: transform.rotation,
                        scale: transform.scale,
                        world_matrix,
                    });
                }
                let rows = self.rows.as_mut().expect("Dirty-row cache present");
                let track_base = !rows.base_mirrors_published;
                for patch in self.scratch.transforms.drain(..) {
                    self.hot.apply_transform_patch(&patch);
                    self.pending_hot_sync.mark_index(patch.position);
                    if track_base {
                        self.pending_base_sync.mark_index(patch.position);
                    }
                }
                rows.reset_epoch = world.presentation_reset_epoch();
                self.dirty_rows_last_step = positions.len();
                self.transform_patched_last_step = positions.len();
                self.full_rebuilt_last_step = 0;
                self.modifiers_run_last_step = 0;
                self.full_passes += 1;
                self.last_full_reason = Some(FullPresentationReason::Restore);
                self.last_dirty_indices.clear();
                self.last_dirty_indices
                    .extend(positions.iter().map(|&p| p as usize));
                self.last_dirty_indices_exact = true;
                self.presentation_revision = self.presentation_revision.wrapping_add(1);
                #[cfg(debug_assertions)]
                {
                    let cold = self
                        .cold_published
                        .get_mut()
                        .unwrap_or_else(|e| e.into_inner());
                    let hot = &self.hot;
                    let pending = &self.pending_hot_sync;
                    check_divergence(
                        world,
                        |index| {
                            let row = cold.get(index)?;
                            if pending.contains(index) {
                                let mut synced = row.clone();
                                hot.sync_row_into(index, &mut synced);
                                Some(std::borrow::Cow::Owned(synced))
                            } else {
                                Some(std::borrow::Cow::Borrowed(row))
                            }
                        },
                        cold.len(),
                    )?;
                }
                return Ok(());
            }
            if !has_modifiers && !delta.skin_changed && rows.base_mirrors_published {
                let masks = world.presentation_arch_masks();
                let cold = self
                    .cold_published
                    .get_mut()
                    .unwrap_or_else(|e| e.into_inner());
                for (slot, (id, meta)) in cold.iter_mut().zip(&world.entities) {
                    world.update_presentation_row_in_place_with_masks(id, meta, slot, &masks)?;
                }
                self.hot.rebuild_from_rows(cold);
                self.pending_hot_sync.clear();
                self.pending_base_sync.clear();
                let row_count = cold.len();
                let rows = self.rows.as_mut().expect("Dirty-row cache present");
                rows.reset_epoch = world.presentation_reset_epoch();
                self.dirty_rows_last_step = row_count;
                self.transform_patched_last_step = 0;
                self.full_rebuilt_last_step = row_count;
                self.modifiers_run_last_step = 0;
                self.full_passes += 1;
                self.last_full_reason = Some(FullPresentationReason::Restore);
                self.last_dirty_indices.clear();
                self.last_dirty_indices_exact = false;
                self.presentation_revision = self.presentation_revision.wrapping_add(1);
                #[cfg(debug_assertions)]
                {
                    let cold = self
                        .cold_published
                        .get_mut()
                        .unwrap_or_else(|e| e.into_inner());
                    check_divergence(
                        world,
                        |index| cold.get(index).map(std::borrow::Cow::Borrowed),
                        cold.len(),
                    )?;
                }
                return Ok(());
            }
        }
        *self = self.rebuilt(world, FullPresentationReason::Restore)?;
        Ok(())
    }

    /// Every row of `world` rebuilt, keeping this cache's mode and counters. Fallible and
    /// side-effect free: callers assign the result only when their whole admission succeeds.
    pub(crate) fn rebuilt(
        &self,
        world: &EngineWorld,
        reason: FullPresentationReason,
    ) -> Result<Self, String> {
        let mut next = self.clone_settings();
        if next.mode == PresentationMode::Disabled {
            return Ok(next);
        }
        next.rebuild(world, reason)?;
        Ok(next)
    }

    fn rebuild(
        &mut self,
        world: &EngineWorld,
        reason: FullPresentationReason,
    ) -> Result<(), String> {
        self.reclaim_materialized();
        let (reason, modifiers_run) = if self.mode == PresentationMode::PerTick {
            let entity_count = world.entities.len();
            let ran = if self.scratch.per_tick_staging.len() == entity_count && entity_count > 0 {
                // Fail-atomic in-place rebuild into staging buffer, reusing `String`
                // and `Box<T>` heap allocations across steady-state PerTick frames.
                let masks = world.presentation_arch_masks();
                for (slot, (id, meta)) in self
                    .scratch
                    .per_tick_staging
                    .iter_mut()
                    .zip(&world.entities)
                {
                    world.update_presentation_row_in_place_with_masks(id, meta, slot, &masks)?;
                }
                let ran = world
                    .run_presentation_modifiers(&mut self.scratch.per_tick_staging, |_, _| true)?;
                let cold = self
                    .cold_published
                    .get_mut()
                    .unwrap_or_else(|e| e.into_inner());
                std::mem::swap(cold, &mut self.scratch.per_tick_staging);
                ran
            } else {
                let mut entities = world.base_presentation_rows()?;
                let ran = world.run_presentation_modifiers(&mut entities, |_, _| true)?;
                let cold = self
                    .cold_published
                    .get_mut()
                    .unwrap_or_else(|e| e.into_inner());
                let old_published = std::mem::replace(cold, entities);
                if old_published.len() == entity_count && entity_count <= engine_model::MAX_ENTITIES
                {
                    self.scratch.per_tick_staging = old_published;
                } else {
                    self.scratch.per_tick_staging.clear();
                }
                ran
            };
            self.rows = None;
            (reason, ran)
        } else {
            let base = world.base_presentation_rows()?;
            let world_modifiers = world.active_world_modifiers();
            let select = |name: &str, modifier: &ScopedModifier| match modifier.scope {
                PresentationModifierScope::World { .. } => {
                    world_modifiers.iter().any(|active| active == name)
                }
                PresentationModifierScope::RowLocal | PresentationModifierScope::Rows { .. } => {
                    modifier.gate.is_none_or(|ty| world.component_present(ty))
                }
            };
            let any_selected = world
                .registry
                .presentation_modifiers
                .iter()
                .any(|(name, modifier)| select(name, modifier));
            let (published, base_vec, base_mirrors_published, ran) = if !any_selected {
                (base, Vec::new(), true, 0)
            } else {
                let mut published = base.clone();
                let ran = world.run_presentation_modifiers(&mut published, select)?;
                (published, base, false, ran)
            };
            *self
                .cold_published
                .get_mut()
                .unwrap_or_else(|e| e.into_inner()) = published;
            self.rows = Some(Rows {
                base: base_vec,
                base_mirrors_published,
                index: DependencyIndex::build(world),
                topology_token: Arc::clone(&world.topology_token),
                reset_epoch: world.presentation_reset_epoch(),
                world_modifiers,
            });
            (reason, ran)
        };
        let cold = self
            .cold_published
            .get_mut()
            .unwrap_or_else(|e| e.into_inner());
        self.hot.rebuild_from_rows(cold);
        self.pending_hot_sync.clear();
        self.pending_base_sync.clear();
        let row_count = cold.len();
        self.dirty_rows_last_step = row_count;
        self.transform_patched_last_step = 0;
        self.full_rebuilt_last_step = row_count;
        self.modifiers_run_last_step = modifiers_run;
        self.full_passes += 1;
        self.last_full_reason = Some(reason);
        self.last_dirty_indices.clear();
        self.last_dirty_indices_exact = false;
        self.presentation_revision = self.presentation_revision.wrapping_add(1);
        Ok(())
    }

    /// The step tail's presentation phase. On error nothing changes: the published list
    /// stays the last good list, and the caller quarantines the step.
    pub(crate) fn step(&mut self, world: &mut EngineWorld) -> Result<(), String> {
        if self.mode == PresentationMode::Disabled {
            return Ok(());
        }
        if self.mode == PresentationMode::PerTick {
            return self.rebuild(world, FullPresentationReason::PerTick);
        }
        let reason = match &self.rows {
            None => Some(FullPresentationReason::ModeChange),
            Some(_) if world.world_swapped() => Some(FullPresentationReason::WorldSwapped),
            Some(rows) if rows.reset_epoch != world.presentation_reset_epoch() => {
                Some(FullPresentationReason::Discontinuity)
            }
            Some(_) => None,
        };
        if let Some(reason) = reason {
            let mut next = self.clone_settings();
            next.rebuild(world, reason)?;
            #[cfg(debug_assertions)]
            {
                let next_cold = next
                    .cold_published
                    .get_mut()
                    .unwrap_or_else(|e| e.into_inner());
                check_divergence(
                    world,
                    |index| next_cold.get(index).map(std::borrow::Cow::Borrowed),
                    next_cold.len(),
                )?;
            }
            *self = next;
            return Ok(());
        }
        if !world.has_computed_dirty() {
            world.compute_dirty_values();
        }
        self.reclaim_materialized();
        let changes =
            StepChanges::read(world, self.rows.as_ref().expect("Dirty-row cache present"));
        #[cfg(test)]
        let has_suppress_dirty = self.suppress_dirty.is_some();
        let direct_outcome = {
            let rows = self.rows.as_ref().expect("Dirty-row cache present");
            let cold = self
                .cold_published
                .get_mut()
                .unwrap_or_else(|e| e.into_inner());
            Self::try_compute_direct_flat(
                world,
                rows,
                &self.hot,
                cold,
                &changes,
                &mut self.scratch,
                #[cfg(test)]
                has_suppress_dirty,
            )
        };
        let (dirty_count, (commit, full, stats)) = match direct_outcome {
            Some(Ok((dirty_count, computed))) => (dirty_count, computed),
            Some(Err(error)) => {
                self.scratch.clear();
                #[cfg(debug_assertions)]
                check_failure(world, &error)?;
                return Err(error);
            }
            None => {
                // Fallback paths (structural edits, world/Rows modifiers) read cold rows
                // directly, so materialize pending hot SoA deltas into cold/base first.
                self.flush_pending_cold_and_base();
                #[cfg(test)]
                let suppress_dirty = self.suppress_dirty.as_deref();
                let rows = self.rows.as_ref().expect("Dirty-row cache present");
                let cold = self
                    .cold_published
                    .get_mut()
                    .unwrap_or_else(|e| e.into_inner());
                let dirty = Self::dirty_rows(
                    world,
                    rows,
                    &changes,
                    #[cfg(test)]
                    suppress_dirty,
                );
                let computed =
                    match Self::compute(world, rows, cold, &changes, &dirty, &mut self.scratch) {
                        Ok(computed) => computed,
                        Err(error) => {
                            self.scratch.clear();
                            #[cfg(debug_assertions)]
                            check_failure(world, &error)?;
                            return Err(error);
                        }
                    };
                (dirty.all.len(), computed)
            }
        };
        #[cfg(debug_assertions)]
        {
            let cold = self
                .cold_published
                .get_mut()
                .unwrap_or_else(|e| e.into_inner());
            let merged_structural: Option<Vec<&RenderEntity>> = match &commit {
                Commit::StructuralPatch {
                    removed_positions,
                    fresh_published,
                    ..
                } => {
                    let mut out = Vec::with_capacity(
                        cold.len().saturating_sub(removed_positions.len()) + fresh_published.len(),
                    );
                    let mut rem_iter = removed_positions.iter().copied().peekable();
                    let mut fresh_iter = fresh_published.iter().peekable();
                    for (old_idx, old_row) in cold.iter().enumerate() {
                        if rem_iter.peek() == Some(&old_idx) {
                            rem_iter.next();
                            continue;
                        }
                        while let Some(&next_fresh) = fresh_iter.peek() {
                            if next_fresh.id < old_row.id {
                                out.push(fresh_iter.next().unwrap());
                            } else {
                                break;
                            }
                        }
                        if fresh_iter.peek().is_some_and(|next| next.id == old_row.id) {
                            out.push(fresh_iter.next().unwrap());
                        } else {
                            out.push(old_row);
                        }
                    }
                    out.extend(fresh_iter);
                    Some(out)
                }
                _ => None,
            };
            let hot = &self.hot;
            let pending = &self.pending_hot_sync;
            let scratch_transforms = &self.scratch.transforms;
            let scratch_full_patches = &self.scratch.full_patches;
            let would_be = |position: usize| -> Option<std::borrow::Cow<'_, RenderEntity>> {
                match &commit {
                    Commit::Replace { published, .. } => {
                        published.get(position).map(std::borrow::Cow::Borrowed)
                    }
                    Commit::StructuralPatch { .. } => merged_structural
                        .as_deref()
                        .and_then(|rows| rows.get(position).copied())
                        .map(std::borrow::Cow::Borrowed),
                    Commit::PatchScratch => {
                        if let Ok(found) = scratch_transforms
                            .binary_search_by_key(&position, |patch| patch.position)
                        {
                            let mut row = cold.get(position)?.clone();
                            scratch_transforms[found].apply(&mut row);
                            Some(std::borrow::Cow::Owned(row))
                        } else if let Ok(found) = scratch_full_patches
                            .binary_search_by_key(&position, |(index, _, _)| *index)
                        {
                            Some(std::borrow::Cow::Borrowed(&scratch_full_patches[found].2))
                        } else if pending.contains(position) {
                            let mut row = cold.get(position)?.clone();
                            hot.sync_row_into(position, &mut row);
                            Some(std::borrow::Cow::Owned(row))
                        } else {
                            cold.get(position).map(std::borrow::Cow::Borrowed)
                        }
                    }
                }
            };
            let len = match &commit {
                Commit::Replace { published, .. } => published.len(),
                Commit::StructuralPatch { .. } => merged_structural.as_ref().map_or(0, Vec::len),
                Commit::PatchScratch => cold.len(),
            };
            check_divergence(world, would_be, len)?;
        }
        let entity_count = self.hot.len();
        match commit {
            Commit::Replace {
                base,
                base_mirrors_published,
                published,
            } => {
                let next_count = published.len();
                let rows = self.rows.as_mut().expect("Dirty-row cache present");
                rows.base = base;
                rows.base_mirrors_published = base_mirrors_published;
                rows.topology_token = Arc::clone(&world.topology_token);
                self.hot.rebuild_from_rows(&published);
                *self
                    .cold_published
                    .get_mut()
                    .unwrap_or_else(|e| e.into_inner()) = published;
                self.pending_hot_sync.clear_and_cap(next_count);
                self.pending_base_sync.clear_and_cap(next_count);
                self.scratch.clear_and_cap(next_count);
                self.last_dirty_indices.clear();
                self.last_dirty_indices_exact = false;
                self.presentation_revision = self.presentation_revision.wrapping_add(1);
            }
            Commit::StructuralPatch {
                removed_positions,
                base_mirrors_published,
                fresh_base,
                fresh_published,
            } => {
                let cold = self
                    .cold_published
                    .get_mut()
                    .unwrap_or_else(|e| e.into_inner());
                apply_structural_patch_with_hot(
                    cold,
                    &mut self.hot,
                    &removed_positions,
                    fresh_published,
                );
                let next_count = cold.len();
                let rows = self.rows.as_mut().expect("Dirty-row cache present");
                if base_mirrors_published {
                    rows.base.clear();
                } else {
                    apply_structural_patch(&mut rows.base, &removed_positions, fresh_base);
                }
                rows.base_mirrors_published = base_mirrors_published;
                rows.topology_token = Arc::clone(&world.topology_token);
                self.pending_hot_sync.clear_and_cap(next_count);
                self.pending_base_sync.clear_and_cap(next_count);
                self.scratch.clear_and_cap(next_count);
                self.last_dirty_indices.clear();
                self.last_dirty_indices_exact = false;
                self.presentation_revision = self.presentation_revision.wrapping_add(1);
            }
            Commit::PatchScratch => {
                self.last_dirty_indices.clear();
                let mut exact_dirty = true;
                let reuse_cap = entity_count
                    .saturating_mul(2)
                    .clamp(64, engine_model::MAX_ENTITIES * 2);
                let need_base_split = self
                    .rows
                    .as_ref()
                    .is_some_and(|rows| rows.base_mirrors_published && stats.modifiers_run > 0);
                if need_base_split {
                    self.flush_pending_cold_and_base();
                    let cold = self
                        .cold_published
                        .get_mut()
                        .unwrap_or_else(|e| e.into_inner());
                    let rows = self.rows.as_mut().expect("Dirty-row cache present");
                    rows.base = cold.clone();
                    rows.base_mirrors_published = false;
                }
                let base_mirrors_published = self
                    .rows
                    .as_ref()
                    .expect("Dirty-row cache present")
                    .base_mirrors_published;
                const PARALLEL_COMMIT_THRESHOLD: usize = 512;
                const PARALLEL_COMMIT_MIN_CHUNK: usize = 64;
                if self.scratch.transforms.len() == entity_count
                    && entity_count >= PARALLEL_COMMIT_THRESHOLD
                    && parallel::worker_count() > 1
                {
                    exact_dirty = false;
                    let transforms = &self.scratch.transforms;
                    let _ = parallel::try_for_each_chunk_mut(
                        &mut self.hot.world_matrices,
                        PARALLEL_COMMIT_MIN_CHUNK,
                        |offset, slice| {
                            let len = slice.len();
                            for (idx, (mat, patch)) in slice
                                .iter_mut()
                                .zip(&transforms[offset..offset + len])
                                .enumerate()
                            {
                                debug_assert_eq!(patch.position, offset + idx);
                                *mat = flatten_mat4(patch.world_matrix);
                            }
                            Ok::<(), ()>(())
                        },
                    );
                    let _ = parallel::try_for_each_chunk_mut(
                        &mut self.hot.trs,
                        PARALLEL_COMMIT_MIN_CHUNK,
                        |offset, slice| {
                            let len = slice.len();
                            for (trs, patch) in
                                slice.iter_mut().zip(&transforms[offset..offset + len])
                            {
                                *trs = HotTrs {
                                    translation: patch.translation,
                                    rotation: patch.rotation,
                                    scale: patch.scale,
                                };
                            }
                            Ok::<(), ()>(())
                        },
                    );
                    self.hot.mark_all_world_matrices_present();
                    self.pending_hot_sync.mark_all();
                    if !base_mirrors_published {
                        self.pending_base_sync.mark_all();
                    }
                    self.scratch.transforms.clear();
                } else {
                    for patch in self.scratch.transforms.drain(..) {
                        self.last_dirty_indices.push(patch.position);
                        self.hot.apply_transform_patch(&patch);
                        self.pending_hot_sync.mark_index(patch.position);
                        if !base_mirrors_published {
                            self.pending_base_sync.mark_index(patch.position);
                        }
                    }
                }
                if !self.scratch.full_patches.is_empty() {
                    if !base_mirrors_published && !self.pending_base_sync.is_empty() {
                        let rows = self.rows.as_mut().expect("Dirty-row cache present");
                        self.pending_base_sync.sync_into(&self.hot, &mut rows.base);
                        self.pending_base_sync.clear();
                    }
                    let cold = self
                        .cold_published
                        .get_mut()
                        .unwrap_or_else(|e| e.into_inner());
                    if base_mirrors_published {
                        for (position, _base, published) in self.scratch.full_patches.drain(..) {
                            if exact_dirty {
                                self.last_dirty_indices.push(position);
                            }
                            self.hot.apply_full_row(position, &published);
                            let old_pub = std::mem::replace(&mut cold[position], published);
                            if self.scratch.reuse_pool.len() < reuse_cap {
                                self.scratch.reuse_pool.push(old_pub);
                            }
                        }
                    } else {
                        let rows = self.rows.as_mut().expect("Dirty-row cache present");
                        for (position, base, published) in self.scratch.full_patches.drain(..) {
                            if exact_dirty {
                                self.last_dirty_indices.push(position);
                            }
                            self.hot.apply_full_row(position, &published);
                            let next_base = base.unwrap_or_else(|| published.clone());
                            let old_base = std::mem::replace(&mut rows.base[position], next_base);
                            if self.scratch.reuse_pool.len() < reuse_cap {
                                self.scratch.reuse_pool.push(old_base);
                            }
                            let old_pub = std::mem::replace(&mut cold[position], published);
                            if self.scratch.reuse_pool.len() < reuse_cap {
                                self.scratch.reuse_pool.push(old_pub);
                            }
                        }
                    }
                }
                self.last_dirty_indices_exact = exact_dirty;
                self.presentation_revision = self.presentation_revision.wrapping_add(1);
                self.scratch.clear_and_cap(entity_count);
            }
        }
        let rows = self.rows.as_mut().expect("Dirty-row cache present");
        if let Some(index) = changes.index {
            rows.index = index;
        }
        rows.world_modifiers = changes.world_modifiers;
        self.dirty_rows_last_step = dirty_count;
        self.transform_patched_last_step = stats.transform_patched;
        self.full_rebuilt_last_step = stats.full_rebuilt;
        self.modifiers_run_last_step = stats.modifiers_run;
        if let Some(reason) = full {
            self.full_passes += 1;
            self.last_full_reason = Some(reason);
        }
        Ok(())
    }

    /// A fresh cache with this one's mode and counters (the step's full-rebuild scratch).
    fn clone_settings(&self) -> Self {
        Self {
            mode: self.mode,
            hot: HotPresentationArrays::default(),
            cold_published: std::sync::Mutex::new(Vec::new()),
            materialized: std::sync::OnceLock::new(),
            pending_hot_sync: PendingHotSync::default(),
            pending_base_sync: PendingHotSync::default(),
            rows: None,
            scratch: PresentationScratch::default(),
            dirty_rows_last_step: 0,
            transform_patched_last_step: 0,
            full_rebuilt_last_step: 0,
            modifiers_run_last_step: 0,
            full_passes: self.full_passes,
            last_full_reason: self.last_full_reason.clone(),
            presentation_revision: self.presentation_revision,
            last_dirty_indices: Vec::new(),
            last_dirty_indices_exact: false,
            #[cfg(test)]
            suppress_dirty: self.suppress_dirty.clone(),
        }
    }
}

/// What changed since the previous step boundary, read once per step.
struct StepChanges<'w> {
    /// Structural marks, including despawned ids.
    structural: Vec<&'w str>,
    /// The registered `Transform` name.
    transform: Option<&'w str>,
    /// Whether any live entity carries `Skin` or `SpriteSkin2d` (cached once per step).
    world_has_skins: bool,
    /// The dependency index after this step, when its inputs changed.
    index: Option<DependencyIndex>,
    /// `World` modifiers whose gate holds now.
    world_modifiers: Vec<String>,
}

impl<'w> StepChanges<'w> {
    fn read(world: &'w EngineWorld, rows: &Rows) -> Self {
        let structural: Vec<_> = world.structural_changes().collect();
        let world_has_skins =
            world.has_component_type::<Skin>() || world.has_component_type::<SpriteSkin2d>();
        let has_skin_or_deformers = rows.index.has_deformers() || world_has_skins;
        let index = if !structural.is_empty() {
            Some(DependencyIndex::build(world))
        } else if has_skin_or_deformers
            && world.computed_dirty_entries().any(|(_, _, ty, _)| {
                ty == TypeId::of::<Skin>() || ty == TypeId::of::<SpriteSkin2d>()
            })
        {
            Some(rows.index.with_updated_deformers(world))
        } else {
            None
        };
        Self {
            structural,
            transform: world
                .registry
                .component_names_by_type
                .get(&TypeId::of::<Transform>())
                .map(String::as_str),
            world_has_skins,
            index,
            world_modifiers: world.active_world_modifiers(),
        }
    }

    /// The first `Rows` modifier whose declared names changed this step (the first one on
    /// a structural change). Uses `TickDirty`'s per-codec flags and touched resources with
    /// zero heap allocation.
    fn rows_trigger(&self, world: &EngineWorld) -> Option<String> {
        for (name, modifier) in &world.registry.presentation_modifiers {
            let PresentationModifierScope::Rows { reads } = &modifier.scope else {
                continue;
            };
            if modifier.gate.is_some_and(|ty| !world.component_present(ty)) {
                continue;
            }
            if !self.structural.is_empty() {
                return Some(name.clone());
            }
            if reads.iter().any(|read| {
                world.is_component_dirty_by_name(read) || world.is_resource_touched_by_name(read)
            }) {
                return Some(name.clone());
            }
        }
        None
    }
}

/// Patch a sorted `Vec<RenderEntity>` in-place for a structural delta (removed indices
/// and sorted fresh spawned/modified rows) with zero deep clones of unchanged rows.
fn apply_structural_patch(
    rows: &mut Vec<RenderEntity>,
    removed_positions: &[usize],
    fresh: Vec<RenderEntity>,
) {
    if removed_positions.len() + fresh.len() <= 8 {
        for &pos in removed_positions.iter().rev() {
            rows.remove(pos);
        }
        for row in fresh {
            match rows.binary_search_by(|existing| existing.id.cmp(&row.id)) {
                Ok(pos) => rows[pos] = row,
                Err(pos) => rows.insert(pos, row),
            }
        }
        return;
    }
    let old = std::mem::take(rows);
    let mut out =
        Vec::with_capacity(old.len().saturating_sub(removed_positions.len()) + fresh.len());
    let mut rem_iter = removed_positions.iter().copied().peekable();
    let mut fresh_iter = fresh.into_iter().peekable();
    for (old_idx, old_row) in old.into_iter().enumerate() {
        if rem_iter.peek() == Some(&old_idx) {
            rem_iter.next();
            continue;
        }
        while let Some(next_fresh) = fresh_iter.peek() {
            if next_fresh.id < old_row.id {
                out.push(fresh_iter.next().unwrap());
            } else {
                break;
            }
        }
        if fresh_iter.peek().is_some_and(|next| next.id == old_row.id) {
            out.push(fresh_iter.next().unwrap());
        } else {
            out.push(old_row);
        }
    }
    out.extend(fresh_iter);
    *rows = out;
}

/// Advance a monotonic cursor in a sorted `RenderEntity` slice to `id` via O(1)
/// consecutive match + exponential (galloping) merge search.
fn advance_cursor(rows: &[RenderEntity], cursor: &mut usize, id: &str) -> Option<usize> {
    let mut i = *cursor;
    if i >= rows.len() {
        return None;
    }
    if rows[i].id.as_str() == id {
        *cursor = i + 1;
        return Some(i);
    }
    let mut step = 1usize;
    while i.saturating_add(step) < rows.len() && rows[i + step].id.as_str() < id {
        i += step;
        step <<= 1;
    }
    let hi = i.saturating_add(step).saturating_add(1).min(rows.len());
    let offset = rows[i..hi]
        .binary_search_by(|row| row.id.as_str().cmp(id))
        .ok()?;
    let pos = i + offset;
    *cursor = pos + 1;
    Some(pos)
}

/// Debug equivalence net: the full build must equal the list a dirty-row step publishes.
#[cfg(debug_assertions)]
fn check_divergence<'a>(
    world: &EngineWorld,
    would_be: impl Fn(usize) -> Option<std::borrow::Cow<'a, RenderEntity>>,
    len: usize,
) -> Result<(), String> {
    let full = world
        .presentation()
        .map_err(|error| format!("presentation cache divergence: full build failed: {error}"))?;
    for (position, expected) in full.iter().enumerate() {
        if would_be(position).as_deref() != Some(expected) {
            return Err(format!("presentation cache divergence: {}", expected.id));
        }
    }
    if len != full.len() {
        let extra = would_be(full.len())
            .map(|row| row.id.clone())
            .unwrap_or_else(|| "<missing>".into());
        return Err(format!("presentation cache divergence: {extra}"));
    }
    Ok(())
}

/// Debug equivalence net for a failing step: the full build must fail with the same message.
#[cfg(debug_assertions)]
fn check_failure(world: &EngineWorld, error: &str) -> Result<(), String> {
    match world.presentation() {
        Err(full) if full == error => Ok(()),
        Err(full) => Err(format!(
            "presentation cache divergence: dirty rows failed with {error:?}, the full build with {full:?}"
        )),
        Ok(_) => Err(format!(
            "presentation cache divergence: dirty rows failed with {error:?}, the full build succeeded"
        )),
    }
}
