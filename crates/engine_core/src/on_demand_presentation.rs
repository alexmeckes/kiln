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
}

/// Compact compressed-sparse-row adjacency list over row indices `0..N` for zero-alloc
/// O(1) steady-state graph traversal without UUID hashing or `BTreeMap` lookups.
#[derive(Clone, Default)]
struct CsrGraph {
    offsets: Vec<usize>,
    edges: Vec<usize>,
}

impl CsrGraph {
    fn from_adjacency(node_count: usize, lists: &[Vec<usize>]) -> Self {
        let total_edges: usize = lists.iter().map(Vec::len).sum();
        let mut offsets = Vec::with_capacity(node_count + 1);
        let mut edges = Vec::with_capacity(total_edges);
        offsets.push(0);
        for list in lists {
            edges.extend_from_slice(list);
            offsets.push(edges.len());
        }
        Self { offsets, edges }
    }

    #[inline]
    fn is_empty(&self) -> bool {
        self.edges.is_empty()
    }

    #[inline]
    fn neighbors(&self, pos: usize) -> &[usize] {
        if pos + 1 >= self.offsets.len() {
            return &[];
        }
        &self.edges[self.offsets[pos]..self.offsets[pos + 1]]
    }
}

/// Derived lookups keyed by referenced id, so a despawned id still finds its dependants.
#[derive(Clone, Default)]
struct DependencyIndex {
    /// Parent id -> child ids (from each live entity's parent reference).
    children: BTreeMap<String, Vec<String>>,
    /// Skin joint or sprite bone id -> owner ids.
    deformers: BTreeMap<String, BTreeSet<String>>,
    /// Row position `0..N` -> ECS `Entity` handle (parallel to `Rows::base`).
    entities: Vec<Entity>,
    /// Row position `0..N` -> whether the entity has a parent (parallel to `Rows::base`).
    has_parent: Vec<bool>,
    /// Row position `0..N` -> live child row positions.
    children_csr: CsrGraph,
    /// Row position `0..N` -> live skin/sprite-skin owner row positions.
    deformers_csr: CsrGraph,
}

impl DependencyIndex {
    fn build(world: &EngineWorld) -> Self {
        let mut index = Self::default();
        let n = world.entities.len();
        index.entities.reserve(n);
        index.has_parent.reserve(n);
        let mut id_to_pos: std::collections::HashMap<&str, usize> =
            std::collections::HashMap::with_capacity(n);
        for (pos, (id, meta)) in world.entities.iter().enumerate() {
            id_to_pos.insert(id.as_str(), pos);
            index.entities.push(meta.entity);
            index.has_parent.push(meta.parent.is_some());
            if let Some(parent) = &meta.parent {
                index
                    .children
                    .entry(parent.clone())
                    .or_default()
                    .push(id.clone());
            }
        }
        if !index.children.is_empty() {
            let mut adj = vec![Vec::new(); n];
            for (parent, kids) in &index.children {
                if let Some(&parent_pos) = id_to_pos.get(parent.as_str()) {
                    let slot = &mut adj[parent_pos];
                    slot.reserve(kids.len());
                    for kid in kids {
                        if let Some(&kid_pos) = id_to_pos.get(kid.as_str()) {
                            slot.push(kid_pos);
                        }
                    }
                }
            }
            index.children_csr = CsrGraph::from_adjacency(n, &adj);
        }
        index.deformers = Self::deformers(world);
        if !index.deformers.is_empty() {
            index.deformers_csr = Self::build_deformers_csr(n, &index.deformers, &id_to_pos);
        }
        index
    }
    fn with_updated_deformers(&self, world: &EngineWorld) -> Self {
        let deformers = Self::deformers(world);
        let n = world.entities.len();
        let deformers_csr = if deformers.is_empty() {
            CsrGraph::default()
        } else {
            let id_to_pos: std::collections::HashMap<&str, usize> = world
                .entities
                .keys()
                .enumerate()
                .map(|(pos, id)| (id.as_str(), pos))
                .collect();
            Self::build_deformers_csr(n, &deformers, &id_to_pos)
        };
        Self {
            children: self.children.clone(),
            deformers,
            entities: self.entities.clone(),
            has_parent: self.has_parent.clone(),
            children_csr: self.children_csr.clone(),
            deformers_csr,
        }
    }
    fn build_deformers_csr(
        node_count: usize,
        deformers: &BTreeMap<String, BTreeSet<String>>,
        id_to_pos: &std::collections::HashMap<&str, usize>,
    ) -> CsrGraph {
        let mut adj = vec![Vec::new(); node_count];
        for (joint, owners) in deformers {
            if let Some(&joint_pos) = id_to_pos.get(joint.as_str()) {
                let slot = &mut adj[joint_pos];
                slot.reserve(owners.len());
                for owner in owners {
                    if let Some(&owner_pos) = id_to_pos.get(owner.as_str()) {
                        slot.push(owner_pos);
                    }
                }
            }
        }
        CsrGraph::from_adjacency(node_count, &adj)
    }
    fn deformers(world: &EngineWorld) -> BTreeMap<String, BTreeSet<String>> {
        let mut deformers: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        if world.has_component_type::<Skin>() {
            for (owner, skin) in world.iter::<Skin>() {
                for joint in &skin.joints {
                    deformers
                        .entry(joint.clone())
                        .or_default()
                        .insert(owner.to_owned());
                }
            }
        }
        if world.has_component_type::<SpriteSkin2d>() {
            for (owner, skin) in world.iter::<SpriteSkin2d>() {
                for bone in &skin.bones {
                    deformers
                        .entry(bone.entity.clone())
                        .or_default()
                        .insert(owner.to_owned());
                }
            }
        }
        deformers
    }
}

/// Base and published rows, both in entity id order, and what the latest commit saw.
#[derive(Clone)]
struct Rows {
    /// Empty when `base_mirrors_published` is true (in which case `published` holds the
    /// exact base rows); populated lazily before the first modifier diverges `published`.
    base: Vec<RenderEntity>,
    base_mirrors_published: bool,
    index: DependencyIndex,
    /// `EngineWorld::presentation_reset_epoch` at the commit.
    reset_epoch: u64,
    /// `World` modifiers that ran at the commit: their output must be re-derived next step.
    world_modifiers: Vec<String>,
}

impl Rows {
    #[inline]
    fn base_slice<'a>(&'a self, published: &'a [RenderEntity]) -> &'a [RenderEntity] {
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
struct PresentationScratch {
    transforms: Vec<TransformPatch>,
    full_patches: Vec<(usize, Option<RenderEntity>, RenderEntity)>,
    gated_positions: Vec<usize>,
    gated_fresh: Vec<RenderEntity>,
    derived_scratch: Vec<RenderEntity>,
    collapsed: Vec<(Entity, usize, bool)>,
    active_gate_ids: Vec<bevy_ecs::component::ComponentId>,
    dirty_all_pos: Vec<usize>,
    dirty_full_pos: Vec<usize>,
    moved_pos: Vec<usize>,
    seen_moved_pos: Vec<usize>,
    seen_marks: Vec<u32>,
    seen_gen: u32,
    /// Recycled `RenderEntity` slots for in-place `update_presentation_row_in_place` reuse
    /// (preserving `String` and `Box<T>` capacities across steady-state refreshes without
    /// breaking fail-atomicity).
    reuse_pool: Vec<RenderEntity>,
    /// Double-buffered `PerTick` staging rows for fail-atomic in-place rebuilds.
    per_tick_staging: Vec<RenderEntity>,
}

impl Clone for PresentationScratch {
    fn clone(&self) -> Self {
        Self::default()
    }
}

fn cap_presentation_vec<T>(vec: &mut Vec<T>, max_cap: usize) {
    vec.clear();
    if vec.capacity() > max_cap {
        vec.shrink_to_fit();
    }
}

impl PresentationScratch {
    fn clear(&mut self) {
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
        self.seen_moved_pos.clear();
    }

    fn clear_and_cap(&mut self, entity_count: usize) {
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
        cap_presentation_vec(&mut self.seen_moved_pos, cap);
        if self.seen_marks.capacity() > cap {
            self.seen_marks.clear();
            self.seen_marks.shrink_to_fit();
            self.seen_gen = 0;
        }
        let reuse_cap = entity_count.clamp(64, engine_model::MAX_ENTITIES);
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
    }

    #[inline]
    fn begin_seen_pass(&mut self, node_count: usize) -> u32 {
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

/// The engine's published presentation and the dirty-row cache behind it.
#[derive(Clone, Default)]
pub(crate) struct OnDemandPresentation {
    mode: PresentationMode,
    published: Vec<RenderEntity>,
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
    /// Test hook: drop this id from every dirty set (proves the debug divergence check).
    #[cfg(test)]
    pub(crate) suppress_dirty: Option<String>,
}

/// Copy-only transform patch for a row whose only change was its world transform.
#[derive(Clone, Copy)]
struct TransformPatch {
    position: usize,
    translation: [f32; 3],
    rotation: [f32; 4],
    scale: [f32; 3],
    world_matrix: [[f32; 4]; 4],
}

impl TransformPatch {
    const ZERO: Self = Self {
        position: 0,
        translation: [0.0; 3],
        rotation: [0.0; 4],
        scale: [0.0; 3],
        world_matrix: [[0.0; 4]; 4],
    };

    fn apply(&self, row: &mut RenderEntity) {
        row.translation = self.translation;
        row.rotation = self.rotation;
        row.scale = self.scale;
        row.world_matrix = Some(self.world_matrix);
    }
}

/// Live ids dirty on this step, split by whether a full `presentation_row` rebuild is required.
/// Both vectors are strictly sorted and deduplicated in entity id order.
struct DirtySet<'w> {
    all: Vec<&'w str>,
    full_row: Vec<&'w str>,
}

impl DirtySet<'_> {
    #[inline]
    fn contains_full(&self, id: &str) -> bool {
        self.full_row.binary_search(&id).is_ok()
    }
}

struct ComputeStats {
    transform_patched: usize,
    full_rebuilt: usize,
    modifiers_run: usize,
}

/// What a successful dirty-row step commits.
enum Commit {
    /// New base and published lists (a structural change or a full modifier pass).
    Replace {
        base: Vec<RenderEntity>,
        base_mirrors_published: bool,
        published: Vec<RenderEntity>,
    },
    /// Incremental row patches staged in `OnDemandPresentation::scratch` (`transforms` and
    /// `full_patches`), each sorted in ascending row index order.
    PatchScratch,
}

impl OnDemandPresentation {
    pub(crate) fn with_mode(mode: PresentationMode) -> Self {
        Self {
            mode,
            ..Self::default()
        }
    }
    pub(crate) fn published(&self) -> &[RenderEntity] {
        &self.published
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
            }
            PresentationMode::Disabled => {
                self.published.clear();
                self.rows = None;
                self.scratch.clear_and_cap(0);
                self.dirty_rows_last_step = 0;
                self.transform_patched_last_step = 0;
                self.full_rebuilt_last_step = 0;
                self.modifiers_run_last_step = 0;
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

    pub(crate) fn receipt(&self) -> PresentationReceipt {
        PresentationReceipt {
            mode: self.mode,
            rows: self.published.len(),
            dirty_rows_last_step: self.dirty_rows_last_step,
            transform_patched_last_step: self.transform_patched_last_step,
            full_rebuilt_last_step: self.full_rebuilt_last_step,
            modifiers_run_last_step: self.modifiers_run_last_step,
            full_passes: self.full_passes,
            last_full_reason: self.last_full_reason.clone(),
        }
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
        let (reason, modifiers_run) = if self.mode == PresentationMode::PerTick {
            let entity_count = world.entities.len();
            let ran = if self.scratch.per_tick_staging.len() == entity_count && entity_count > 0 {
                // Fail-atomic in-place rebuild into staging buffer, reusing `String`
                // and `Box<T>` heap allocations across steady-state PerTick frames.
                for (slot, (id, meta)) in self
                    .scratch
                    .per_tick_staging
                    .iter_mut()
                    .zip(&world.entities)
                {
                    world.update_presentation_row_in_place(id, meta, slot)?;
                }
                let ran = world
                    .run_presentation_modifiers(&mut self.scratch.per_tick_staging, |_, _| true)?;
                std::mem::swap(&mut self.published, &mut self.scratch.per_tick_staging);
                ran
            } else {
                let mut entities = world.base_presentation_rows()?;
                let ran = world.run_presentation_modifiers(&mut entities, |_, _| true)?;
                let old_published = std::mem::replace(&mut self.published, entities);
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
            self.published = published;
            self.rows = Some(Rows {
                base: base_vec,
                base_mirrors_published,
                index: DependencyIndex::build(world),
                reset_epoch: world.presentation_reset_epoch(),
                world_modifiers,
            });
            (reason, ran)
        };
        self.dirty_rows_last_step = self.published.len();
        self.transform_patched_last_step = 0;
        self.full_rebuilt_last_step = self.published.len();
        self.modifiers_run_last_step = modifiers_run;
        self.full_passes += 1;
        self.last_full_reason = Some(reason);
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
            check_divergence(
                world,
                |index| next.published.get(index).map(std::borrow::Cow::Borrowed),
                next.published.len(),
            )?;
            *self = next;
            return Ok(());
        }
        if !world.has_computed_dirty() {
            world.compute_dirty_values();
        }
        let rows = self.rows.as_ref().expect("Dirty-row cache present");
        let changes = StepChanges::read(world, rows);
        #[cfg(test)]
        let suppress_dirty = self.suppress_dirty.as_deref();
        let scratch = &mut self.scratch;
        let (dirty_count, (commit, full, stats)) = match Self::try_compute_direct_flat(
            world,
            rows,
            &self.published,
            &changes,
            scratch,
            #[cfg(test)]
            suppress_dirty.is_some(),
        ) {
            Some(Ok((dirty_count, computed))) => (dirty_count, computed),
            Some(Err(error)) => {
                scratch.clear();
                #[cfg(debug_assertions)]
                check_failure(world, &error)?;
                return Err(error);
            }
            None => {
                let dirty = Self::dirty_rows(
                    world,
                    rows,
                    &changes,
                    #[cfg(test)]
                    suppress_dirty,
                );
                let computed =
                    match Self::compute(world, rows, &self.published, &changes, &dirty, scratch) {
                        Ok(computed) => computed,
                        Err(error) => {
                            scratch.clear();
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
            let would_be = |position: usize| -> Option<std::borrow::Cow<'_, RenderEntity>> {
                match &commit {
                    Commit::Replace { published, .. } => {
                        published.get(position).map(std::borrow::Cow::Borrowed)
                    }
                    Commit::PatchScratch => {
                        if let Ok(found) = self
                            .scratch
                            .transforms
                            .binary_search_by_key(&position, |patch| patch.position)
                        {
                            let mut row = self.published.get(position)?.clone();
                            self.scratch.transforms[found].apply(&mut row);
                            Some(std::borrow::Cow::Owned(row))
                        } else if let Ok(found) = self
                            .scratch
                            .full_patches
                            .binary_search_by_key(&position, |(index, _, _)| *index)
                        {
                            Some(std::borrow::Cow::Borrowed(
                                &self.scratch.full_patches[found].2,
                            ))
                        } else {
                            self.published.get(position).map(std::borrow::Cow::Borrowed)
                        }
                    }
                }
            };
            let len = match &commit {
                Commit::Replace { published, .. } => published.len(),
                Commit::PatchScratch => self.published.len(),
            };
            check_divergence(world, would_be, len)?;
        }
        let entity_count = self.published.len();
        let rows = self.rows.as_mut().expect("Dirty-row cache present");
        match commit {
            Commit::Replace {
                base,
                base_mirrors_published,
                published,
            } => {
                let next_count = published.len();
                rows.base = base;
                rows.base_mirrors_published = base_mirrors_published;
                self.published = published;
                self.scratch.clear_and_cap(next_count);
            }
            Commit::PatchScratch => {
                let reuse_cap = entity_count.clamp(64, engine_model::MAX_ENTITIES);
                if rows.base_mirrors_published && stats.modifiers_run > 0 {
                    rows.base = self.published.clone();
                    rows.base_mirrors_published = false;
                }
                if rows.base_mirrors_published {
                    const PARALLEL_COMMIT_THRESHOLD: usize = 512;
                    const PARALLEL_COMMIT_MIN_CHUNK: usize = 64;
                    if self.scratch.transforms.len() == self.published.len()
                        && self.published.len() >= PARALLEL_COMMIT_THRESHOLD
                        && parallel::worker_count() > 1
                    {
                        let transforms = &self.scratch.transforms;
                        let _ = parallel::try_for_each_chunk_mut(
                            &mut self.published,
                            PARALLEL_COMMIT_MIN_CHUNK,
                            |offset, slice| {
                                let len = slice.len();
                                for (idx, (row, patch)) in slice
                                    .iter_mut()
                                    .zip(&transforms[offset..offset + len])
                                    .enumerate()
                                {
                                    debug_assert_eq!(patch.position, offset + idx);
                                    patch.apply(row);
                                }
                                Ok::<(), ()>(())
                            },
                        );
                        self.scratch.transforms.clear();
                    } else {
                        for patch in self.scratch.transforms.drain(..) {
                            patch.apply(&mut self.published[patch.position]);
                        }
                    }
                    for (position, _base, published) in self.scratch.full_patches.drain(..) {
                        let old_pub = std::mem::replace(&mut self.published[position], published);
                        if self.scratch.reuse_pool.len() < reuse_cap {
                            self.scratch.reuse_pool.push(old_pub);
                        }
                    }
                } else {
                    for patch in self.scratch.transforms.drain(..) {
                        patch.apply(&mut rows.base[patch.position]);
                        patch.apply(&mut self.published[patch.position]);
                    }
                    for (position, base, published) in self.scratch.full_patches.drain(..) {
                        let next_base = base.unwrap_or_else(|| published.clone());
                        let old_base = std::mem::replace(&mut rows.base[position], next_base);
                        if self.scratch.reuse_pool.len() < reuse_cap {
                            self.scratch.reuse_pool.push(old_base);
                        }
                        let old_pub = std::mem::replace(&mut self.published[position], published);
                        if self.scratch.reuse_pool.len() < reuse_cap {
                            self.scratch.reuse_pool.push(old_pub);
                        }
                    }
                }
                self.scratch.clear_and_cap(entity_count);
            }
        }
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
            published: Vec::new(),
            rows: None,
            scratch: PresentationScratch::default(),
            dirty_rows_last_step: 0,
            transform_patched_last_step: 0,
            full_rebuilt_last_step: 0,
            modifiers_run_last_step: 0,
            full_passes: self.full_passes,
            last_full_reason: self.last_full_reason.clone(),
            #[cfg(test)]
            suppress_dirty: self.suppress_dirty.clone(),
        }
    }

    /// Live ids whose base row must be recomputed or transform-patched this step, in id order.
    fn dirty_rows<'w>(
        world: &'w EngineWorld,
        rows: &Rows,
        changes: &StepChanges<'w>,
        #[cfg(test)] suppress_dirty: Option<&str>,
    ) -> DirtySet<'w> {
        let mut all: Vec<&'w str> = Vec::new();
        let mut full_row: Vec<&'w str> = Vec::new();
        let has_graph = !rows.index.children.is_empty()
            || !rows.index.deformers.is_empty()
            || changes
                .index
                .as_ref()
                .is_some_and(|idx| !idx.children.is_empty() || !idx.deformers.is_empty());
        // Ids whose world matrix (and every descendant's) can have changed. Structural
        // ids may name entities that are gone: the previous commit's index still knows
        // their dependants, the current entities' index knows the new ones.
        let mut moved: Vec<&'w str> = Vec::new();
        // `computed_dirty_components` yields live entities in sorted entity-id order.
        for (id, name) in world.computed_dirty_components() {
            if all.last() != Some(&id) {
                all.push(id);
            }
            if Some(name) == changes.transform {
                if has_graph {
                    moved.push(id);
                }
            } else if full_row.last() != Some(&id) {
                full_row.push(id);
            }
        }
        let mut needs_sort_all = false;
        let mut needs_sort_full = false;
        if !changes.structural.is_empty() {
            needs_sort_all = true;
            needs_sort_full = true;
            for &id in &changes.structural {
                if world.contains(id) {
                    all.push(id);
                    full_row.push(id);
                }
                if has_graph {
                    moved.push(id);
                }
            }
        }
        if has_graph && !moved.is_empty() {
            let indexes = [Some(&rows.index), changes.index.as_ref()];
            let mut seen = std::collections::HashSet::with_capacity(moved.len());
            while let Some(id) = moved.pop() {
                if !seen.insert(id) {
                    continue;
                }
                if world.contains(id) {
                    all.push(id);
                    needs_sort_all = true;
                }
                for index in indexes.iter().flatten() {
                    if let Some(children) = index.children.get(id) {
                        moved.extend(children.iter().filter_map(|child| world.live_id(child)));
                    }
                }
            }
            let has_deformers = indexes
                .iter()
                .flatten()
                .any(|index| !index.deformers.is_empty());
            if has_deformers {
                for id in &seen {
                    for index in indexes.iter().flatten() {
                        if let Some(owners) = index.deformers.get(*id) {
                            for owner in owners.iter().filter_map(|owner| world.live_id(owner)) {
                                all.push(owner);
                                full_row.push(owner);
                                needs_sort_all = true;
                                needs_sort_full = true;
                            }
                        }
                    }
                }
            }
        }
        if needs_sort_all {
            all.sort_unstable();
            all.dedup();
        }
        if needs_sort_full {
            full_row.sort_unstable();
            full_row.dedup();
        }
        #[cfg(test)]
        if let Some(suppressed) = suppress_dirty {
            if let Ok(idx) = all.binary_search(&suppressed) {
                all.remove(idx);
            }
            if let Ok(idx) = full_row.binary_search(&suppressed) {
                full_row.remove(idx);
            }
        }
        DirtySet { all, full_row }
    }

    /// Direct steady-state fast path (flat AND hierarchical/skinned worlds): when there are
    /// no structural changes, no full modifier pass, and all active modifiers are per-row gated,
    /// resolve dirty row indices and propagate hierarchy/deformer subtrees directly in
    /// `PresentationScratch` using flat CSR `usize` graphs and generation-stamped `seen_marks`,
    /// eliminating per-tick `DirtySet`, `HashSet`, and `BTreeMap<String>` lookup overhead.
    fn try_compute_direct_flat(
        world: &EngineWorld,
        rows: &Rows,
        published: &[RenderEntity],
        changes: &StepChanges<'_>,
        scratch: &mut PresentationScratch,
        #[cfg(test)] has_suppress_dirty: bool,
    ) -> Option<Result<DirectFlatOutcome, String>> {
        if !changes.structural.is_empty() {
            return None;
        }
        let has_graph = !rows.index.children.is_empty()
            || !rows.index.deformers.is_empty()
            || changes
                .index
                .as_ref()
                .is_some_and(|idx| !idx.children.is_empty() || !idx.deformers.is_empty());
        #[cfg(test)]
        if has_suppress_dirty {
            return None;
        }
        if !changes.world_modifiers.is_empty()
            || !rows.world_modifiers.is_empty()
            || changes.rows_trigger(world).is_some()
        {
            return None;
        }
        scratch.clear();
        let mut entries = world.computed_dirty_entries().peekable();
        if entries.peek().is_none() {
            return Some(Ok((
                0,
                (
                    Commit::PatchScratch,
                    None,
                    ComputeStats {
                        transform_patched: 0,
                        full_rebuilt: 0,
                        modifiers_run: 0,
                    },
                ),
            )));
        }
        let select = |name: &str, modifier: &ScopedModifier| match modifier.scope {
            PresentationModifierScope::World { .. } => {
                changes.world_modifiers.iter().any(|active| active == name)
            }
            PresentationModifierScope::RowLocal | PresentationModifierScope::Rows { .. } => {
                modifier.gate.is_none_or(|ty| world.component_present(ty))
            }
        };
        let mut has_active_modifiers = false;
        for (name, modifier) in &world.registry.presentation_modifiers {
            if select(name, modifier) {
                has_active_modifiers = true;
                if modifier.per_row_gate
                    && let Some(ty) = modifier.gate
                    && let Some(comp_id) = world.ecs.components().get_id(ty)
                {
                    if !scratch.active_gate_ids.contains(&comp_id) {
                        scratch.active_gate_ids.push(comp_id);
                    }
                } else {
                    return None;
                }
            }
        }
        let base_rows = rows.base_slice(published);
        debug_assert_eq!(base_rows.len(), world.entities.len());
        let world_has_skins =
            world.has_component_type::<Skin>() || world.has_component_type::<SpriteSkin2d>();
        if has_graph {
            let result = (|| {
                const PARALLEL_PRESENTATION_THRESHOLD: usize = 512;
                const PARALLEL_PRESENTATION_MIN_CHUNK: usize = 64;

                let transform_ty = TypeId::of::<Transform>();
                for (_, position, ty, _) in entries {
                    if scratch.dirty_all_pos.last() != Some(&position) {
                        scratch.dirty_all_pos.push(position);
                    }
                    if ty == transform_ty {
                        scratch.moved_pos.push(position);
                    } else if scratch.dirty_full_pos.last() != Some(&position) {
                        scratch.dirty_full_pos.push(position);
                    }
                }
                let mut needs_sort_all = false;
                let mut needs_sort_full = false;
                if !scratch.moved_pos.is_empty() {
                    let mark = scratch.begin_seen_pass(base_rows.len());
                    while let Some(pos) = scratch.moved_pos.pop() {
                        if scratch.seen_marks[pos] == mark {
                            continue;
                        }
                        scratch.seen_marks[pos] = mark;
                        scratch.dirty_all_pos.push(pos);
                        scratch.seen_moved_pos.push(pos);
                        needs_sort_all = true;
                        scratch
                            .moved_pos
                            .extend_from_slice(rows.index.children_csr.neighbors(pos));
                    }
                    let has_deformers = !rows.index.deformers_csr.is_empty()
                        || changes
                            .index
                            .as_ref()
                            .is_some_and(|idx| !idx.deformers_csr.is_empty());
                    if has_deformers {
                        for &pos in &scratch.seen_moved_pos {
                            for &owner_pos in rows.index.deformers_csr.neighbors(pos) {
                                scratch.dirty_all_pos.push(owner_pos);
                                scratch.dirty_full_pos.push(owner_pos);
                                needs_sort_all = true;
                                needs_sort_full = true;
                            }
                            if let Some(next_idx) = changes.index.as_ref() {
                                for &owner_pos in next_idx.deformers_csr.neighbors(pos) {
                                    scratch.dirty_all_pos.push(owner_pos);
                                    scratch.dirty_full_pos.push(owner_pos);
                                    needs_sort_all = true;
                                    needs_sort_full = true;
                                }
                            }
                        }
                    }
                }
                if needs_sort_all {
                    scratch.dirty_all_pos.sort_unstable();
                    scratch.dirty_all_pos.dedup();
                }
                if needs_sort_full {
                    scratch.dirty_full_pos.sort_unstable();
                    scratch.dirty_full_pos.dedup();
                }

                let dirty_count = scratch.dirty_all_pos.len();
                let mut full_rebuilt = 0usize;
                let entities = &rows.index.entities;
                let has_parent = &rows.index.has_parent;

                if dirty_count >= PARALLEL_PRESENTATION_THRESHOLD && parallel::worker_count() > 1 {
                    let all_pure_transform = !has_active_modifiers
                        && scratch.dirty_full_pos.is_empty()
                        && (!world_has_skins
                            || scratch.dirty_all_pos.iter().all(|&pos| {
                                let cached = &base_rows[pos];
                                cached.skin.is_none() && cached.sprite_skin.is_none()
                            }));
                    if all_pure_transform {
                        scratch.transforms.resize(dirty_count, TransformPatch::ZERO);
                        let dirty_all = &scratch.dirty_all_pos;
                        parallel::try_for_each_chunk_mut(
                            &mut scratch.transforms,
                            PARALLEL_PRESENTATION_MIN_CHUNK,
                            |offset, out| {
                                let len = out.len();
                                for (slot, &position) in
                                    out.iter_mut().zip(&dirty_all[offset..offset + len])
                                {
                                    let cached = &base_rows[position];
                                    let (transform, world_matrix) = world
                                        .presentation_transform_for(
                                            &cached.id,
                                            entities[position],
                                            has_parent[position],
                                        )?;
                                    *slot = TransformPatch {
                                        position,
                                        translation: transform.translation,
                                        rotation: transform.rotation,
                                        scale: transform.scale,
                                        world_matrix,
                                    };
                                }
                                Ok::<(), String>(())
                            },
                        )?;
                    } else {
                        let gate_ids = &scratch.active_gate_ids;
                        let dirty_all = &scratch.dirty_all_pos;
                        let dirty_full = &scratch.dirty_full_pos;
                        let chunks: Vec<Result<PatchChunk, String>> = parallel::map_chunks(
                            dirty_all.len(),
                            PARALLEL_PRESENTATION_MIN_CHUNK,
                            |range| {
                                let mut chunk = PatchChunk::default();
                                for &position in &dirty_all[range] {
                                    let cached = &base_rows[position];
                                    let entity = entities[position];
                                    let row_needs_modifier = has_active_modifiers && {
                                        let entity_ref = world.ecs.entity(entity);
                                        let archetype = entity_ref.archetype();
                                        gate_ids.iter().any(|&comp_id| archetype.contains(comp_id))
                                    };
                                    if dirty_full.binary_search(&position).is_err()
                                        && cached.skin.is_none()
                                        && cached.sprite_skin.is_none()
                                    {
                                        let (transform, world_matrix) = world
                                            .presentation_transform_for(
                                                &cached.id,
                                                entity,
                                                has_parent[position],
                                            )?;
                                        if !row_needs_modifier {
                                            chunk.transforms.push(TransformPatch {
                                                position,
                                                translation: transform.translation,
                                                rotation: transform.rotation,
                                                scale: transform.scale,
                                                world_matrix,
                                            });
                                        } else {
                                            let mut row = cached.clone();
                                            row.translation = transform.translation;
                                            row.rotation = transform.rotation;
                                            row.scale = transform.scale;
                                            row.world_matrix = Some(world_matrix);
                                            chunk.gated_positions.push(position);
                                            chunk.gated_fresh.push(row);
                                        }
                                    } else {
                                        chunk.full_rebuilt += 1;
                                        let id = cached.id.as_str();
                                        let meta = &world.entities[id];
                                        let row = world.presentation_row(id, meta)?;
                                        if row_needs_modifier {
                                            chunk.gated_positions.push(position);
                                            chunk.gated_fresh.push(row);
                                        } else {
                                            let base_opt =
                                                (!rows.base_mirrors_published).then(|| row.clone());
                                            chunk.full_patches.push((position, base_opt, row));
                                        }
                                    }
                                }
                                Ok(chunk)
                            },
                        );
                        for chunk in chunks {
                            let chunk = chunk?;
                            scratch.transforms.extend(chunk.transforms);
                            scratch.full_patches.extend(chunk.full_patches);
                            scratch.gated_positions.extend(chunk.gated_positions);
                            scratch.gated_fresh.extend(chunk.gated_fresh);
                            full_rebuilt += chunk.full_rebuilt;
                        }
                    }
                } else {
                    scratch
                        .transforms
                        .reserve(dirty_count.saturating_sub(scratch.dirty_full_pos.len()));
                    let mut full_idx = 0usize;
                    let full_len = scratch.dirty_full_pos.len();
                    for idx in 0..dirty_count {
                        let position = scratch.dirty_all_pos[idx];
                        while full_idx < full_len && scratch.dirty_full_pos[full_idx] < position {
                            full_idx += 1;
                        }
                        let is_full =
                            full_idx < full_len && scratch.dirty_full_pos[full_idx] == position;
                        let cached = &base_rows[position];
                        let entity = entities[position];
                        let row_needs_modifier = has_active_modifiers && {
                            let entity_ref = world.ecs.entity(entity);
                            let archetype = entity_ref.archetype();
                            scratch
                                .active_gate_ids
                                .iter()
                                .any(|&comp_id| archetype.contains(comp_id))
                        };
                        if !is_full && cached.skin.is_none() && cached.sprite_skin.is_none() {
                            let (transform, world_matrix) = world.presentation_transform_for(
                                &cached.id,
                                entity,
                                has_parent[position],
                            )?;
                            if !row_needs_modifier {
                                scratch.transforms.push(TransformPatch {
                                    position,
                                    translation: transform.translation,
                                    rotation: transform.rotation,
                                    scale: transform.scale,
                                    world_matrix,
                                });
                            } else {
                                let mut row = cached.clone();
                                row.translation = transform.translation;
                                row.rotation = transform.rotation;
                                row.scale = transform.scale;
                                row.world_matrix = Some(world_matrix);
                                scratch.gated_positions.push(position);
                                scratch.gated_fresh.push(row);
                            }
                        } else {
                            full_rebuilt += 1;
                            let id = cached.id.as_str();
                            let meta = &world.entities[id];
                            let row = if let Some(mut slot) = scratch.reuse_pool.pop() {
                                world.update_presentation_row_in_place(id, meta, &mut slot)?;
                                slot
                            } else {
                                world.presentation_row(id, meta)?
                            };
                            if row_needs_modifier {
                                scratch.gated_positions.push(position);
                                scratch.gated_fresh.push(row);
                            } else {
                                let base_opt = (!rows.base_mirrors_published).then(|| {
                                    if let Some(mut slot) = scratch.reuse_pool.pop() {
                                        let _ = world
                                            .update_presentation_row_in_place(id, meta, &mut slot);
                                        slot
                                    } else {
                                        row.clone()
                                    }
                                });
                                scratch.full_patches.push((position, base_opt, row));
                            }
                        }
                    }
                }

                let modifiers_run = if !scratch.gated_fresh.is_empty() {
                    scratch.derived_scratch.clone_from(&scratch.gated_fresh);
                    let ran =
                        world.run_presentation_modifiers(&mut scratch.derived_scratch, select)?;
                    let had_unmatched_full = !scratch.full_patches.is_empty();
                    scratch.full_patches.reserve(scratch.gated_fresh.len());
                    for ((position, base), published) in scratch
                        .gated_positions
                        .drain(..)
                        .zip(scratch.gated_fresh.drain(..))
                        .zip(scratch.derived_scratch.drain(..))
                    {
                        scratch.full_patches.push((position, Some(base), published));
                    }
                    if had_unmatched_full {
                        scratch
                            .full_patches
                            .sort_unstable_by_key(|(pos, _, _)| *pos);
                    }
                    ran
                } else {
                    0
                };
                let transform_patched = scratch.transforms.len();
                Ok((
                    dirty_count,
                    (
                        Commit::PatchScratch,
                        None,
                        ComputeStats {
                            transform_patched,
                            full_rebuilt,
                            modifiers_run,
                        },
                    ),
                ))
            })();
            return Some(result);
        }
        let result = (|| {
            const PARALLEL_PRESENTATION_THRESHOLD: usize = 512;
            const PARALLEL_PRESENTATION_MIN_CHUNK: usize = 64;

            let mut dirty_count = 0usize;
            let mut full_rebuilt = 0usize;
            let transform_ty = TypeId::of::<Transform>();
            if entries.len() >= PARALLEL_PRESENTATION_THRESHOLD && parallel::worker_count() > 1 {
                scratch.collapsed.reserve(entries.len());
                let mut all_pure_transform = !has_active_modifiers;
                while let Some((entity, position, ty, _)) = entries.next() {
                    let mut transform_only = ty == transform_ty;
                    while let Some(&(_, next_pos, next_ty, _)) = entries.peek() {
                        if next_pos != position {
                            break;
                        }
                        if next_ty != transform_ty {
                            transform_only = false;
                        }
                        entries.next();
                    }
                    if all_pure_transform
                        && (!transform_only
                            || (world_has_skins && {
                                let cached = &base_rows[position];
                                cached.skin.is_some() || cached.sprite_skin.is_some()
                            }))
                    {
                        all_pure_transform = false;
                    }
                    scratch.collapsed.push((entity, position, transform_only));
                }
                dirty_count = scratch.collapsed.len();
                if dirty_count >= PARALLEL_PRESENTATION_THRESHOLD && all_pure_transform {
                    scratch.transforms.resize(dirty_count, TransformPatch::ZERO);
                    let collapsed = &scratch.collapsed;
                    parallel::try_for_each_chunk_mut(
                        &mut scratch.transforms,
                        PARALLEL_PRESENTATION_MIN_CHUNK,
                        |offset, out| {
                            let len = out.len();
                            for (slot, &(entity, position, _)) in
                                out.iter_mut().zip(&collapsed[offset..offset + len])
                            {
                                let (transform, world_matrix) =
                                    world.root_presentation_transform_entity(entity)?;
                                *slot = TransformPatch {
                                    position,
                                    translation: transform.translation,
                                    rotation: transform.rotation,
                                    scale: transform.scale,
                                    world_matrix,
                                };
                            }
                            Ok::<(), String>(())
                        },
                    )?;
                } else if dirty_count >= PARALLEL_PRESENTATION_THRESHOLD {
                    let gate_ids = &scratch.active_gate_ids;
                    let collapsed = &scratch.collapsed;
                    let chunks: Vec<Result<PatchChunk, String>> = parallel::map_chunks(
                        collapsed.len(),
                        PARALLEL_PRESENTATION_MIN_CHUNK,
                        |range| {
                            let mut chunk = PatchChunk::default();
                            for &(entity, position, transform_only) in &collapsed[range] {
                                let cached = &base_rows[position];
                                let row_needs_modifier = has_active_modifiers && {
                                    let entity_ref = world.ecs.entity(entity);
                                    let archetype = entity_ref.archetype();
                                    gate_ids.iter().any(|&comp_id| archetype.contains(comp_id))
                                };
                                if transform_only
                                    && (!world_has_skins
                                        || (cached.skin.is_none() && cached.sprite_skin.is_none()))
                                {
                                    debug_assert!(
                                        world.entities[cached.id.as_str()].parent.is_none()
                                    );
                                    let (transform, world_matrix) =
                                        world.root_presentation_transform_entity(entity)?;
                                    if !row_needs_modifier {
                                        chunk.transforms.push(TransformPatch {
                                            position,
                                            translation: transform.translation,
                                            rotation: transform.rotation,
                                            scale: transform.scale,
                                            world_matrix,
                                        });
                                    } else {
                                        let mut row = cached.clone();
                                        row.translation = transform.translation;
                                        row.rotation = transform.rotation;
                                        row.scale = transform.scale;
                                        row.world_matrix = Some(world_matrix);
                                        chunk.gated_positions.push(position);
                                        chunk.gated_fresh.push(row);
                                    }
                                } else {
                                    chunk.full_rebuilt += 1;
                                    let id = cached.id.as_str();
                                    let meta = &world.entities[id];
                                    let row = world.presentation_row(id, meta)?;
                                    if row_needs_modifier {
                                        chunk.gated_positions.push(position);
                                        chunk.gated_fresh.push(row);
                                    } else {
                                        let base_opt =
                                            (!rows.base_mirrors_published).then(|| row.clone());
                                        chunk.full_patches.push((position, base_opt, row));
                                    }
                                }
                            }
                            Ok(chunk)
                        },
                    );
                    for chunk in chunks {
                        let chunk = chunk?;
                        scratch.transforms.extend(chunk.transforms);
                        scratch.full_patches.extend(chunk.full_patches);
                        scratch.gated_positions.extend(chunk.gated_positions);
                        scratch.gated_fresh.extend(chunk.gated_fresh);
                        full_rebuilt += chunk.full_rebuilt;
                    }
                } else {
                    for &(entity, position, transform_only) in &scratch.collapsed {
                        let row_needs_modifier = has_active_modifiers && {
                            let entity_ref = world.ecs.entity(entity);
                            let archetype = entity_ref.archetype();
                            scratch
                                .active_gate_ids
                                .iter()
                                .any(|&comp_id| archetype.contains(comp_id))
                        };
                        if transform_only
                            && (!world_has_skins || {
                                let cached = &base_rows[position];
                                cached.skin.is_none() && cached.sprite_skin.is_none()
                            })
                        {
                            let (transform, world_matrix) =
                                world.root_presentation_transform_entity(entity)?;
                            if !row_needs_modifier {
                                scratch.transforms.push(TransformPatch {
                                    position,
                                    translation: transform.translation,
                                    rotation: transform.rotation,
                                    scale: transform.scale,
                                    world_matrix,
                                });
                            } else {
                                let mut row = base_rows[position].clone();
                                row.translation = transform.translation;
                                row.rotation = transform.rotation;
                                row.scale = transform.scale;
                                row.world_matrix = Some(world_matrix);
                                scratch.gated_positions.push(position);
                                scratch.gated_fresh.push(row);
                            }
                        } else {
                            full_rebuilt += 1;
                            let id = base_rows[position].id.as_str();
                            let meta = &world.entities[id];
                            let row = if let Some(mut slot) = scratch.reuse_pool.pop() {
                                world.update_presentation_row_in_place(id, meta, &mut slot)?;
                                slot
                            } else {
                                world.presentation_row(id, meta)?
                            };
                            if row_needs_modifier {
                                scratch.gated_positions.push(position);
                                scratch.gated_fresh.push(row);
                            } else {
                                let base_opt = (!rows.base_mirrors_published).then(|| {
                                    if let Some(mut slot) = scratch.reuse_pool.pop() {
                                        let _ = world
                                            .update_presentation_row_in_place(id, meta, &mut slot);
                                        slot
                                    } else {
                                        row.clone()
                                    }
                                });
                                scratch.full_patches.push((position, base_opt, row));
                            }
                        }
                    }
                }
            } else {
                while let Some((entity, position, ty, _)) = entries.next() {
                    let mut transform_only = ty == transform_ty;
                    while let Some(&(_, next_pos, next_ty, _)) = entries.peek() {
                        if next_pos != position {
                            break;
                        }
                        if next_ty != transform_ty {
                            transform_only = false;
                        }
                        entries.next();
                    }
                    dirty_count += 1;
                    let row_needs_modifier = has_active_modifiers && {
                        let entity_ref = world.ecs.entity(entity);
                        let archetype = entity_ref.archetype();
                        scratch
                            .active_gate_ids
                            .iter()
                            .any(|&comp_id| archetype.contains(comp_id))
                    };
                    if transform_only
                        && (!world_has_skins || {
                            let cached = &base_rows[position];
                            cached.skin.is_none() && cached.sprite_skin.is_none()
                        })
                    {
                        let (transform, world_matrix) =
                            world.root_presentation_transform_entity(entity)?;
                        if !row_needs_modifier {
                            if scratch.transforms.is_empty() {
                                scratch.transforms.reserve(entries.len() + 1);
                            }
                            scratch.transforms.push(TransformPatch {
                                position,
                                translation: transform.translation,
                                rotation: transform.rotation,
                                scale: transform.scale,
                                world_matrix,
                            });
                        } else {
                            let mut row = base_rows[position].clone();
                            row.translation = transform.translation;
                            row.rotation = transform.rotation;
                            row.scale = transform.scale;
                            row.world_matrix = Some(world_matrix);
                            scratch.gated_positions.push(position);
                            scratch.gated_fresh.push(row);
                        }
                    } else {
                        full_rebuilt += 1;
                        let id = base_rows[position].id.as_str();
                        let meta = &world.entities[id];
                        let row = if let Some(mut slot) = scratch.reuse_pool.pop() {
                            world.update_presentation_row_in_place(id, meta, &mut slot)?;
                            slot
                        } else {
                            world.presentation_row(id, meta)?
                        };
                        if row_needs_modifier {
                            scratch.gated_positions.push(position);
                            scratch.gated_fresh.push(row);
                        } else {
                            let base_opt = (!rows.base_mirrors_published).then(|| {
                                if let Some(mut slot) = scratch.reuse_pool.pop() {
                                    let _ =
                                        world.update_presentation_row_in_place(id, meta, &mut slot);
                                    slot
                                } else {
                                    row.clone()
                                }
                            });
                            scratch.full_patches.push((position, base_opt, row));
                        }
                    }
                }
            }
            let modifiers_run = if !scratch.gated_fresh.is_empty() {
                scratch.derived_scratch.clone_from(&scratch.gated_fresh);
                let ran = world.run_presentation_modifiers(&mut scratch.derived_scratch, select)?;
                let had_unmatched_full = !scratch.full_patches.is_empty();
                scratch.full_patches.reserve(scratch.gated_fresh.len());
                for ((position, base), published) in scratch
                    .gated_positions
                    .drain(..)
                    .zip(scratch.gated_fresh.drain(..))
                    .zip(scratch.derived_scratch.drain(..))
                {
                    scratch.full_patches.push((position, Some(base), published));
                }
                if had_unmatched_full {
                    scratch
                        .full_patches
                        .sort_unstable_by_key(|(pos, _, _)| *pos);
                }
                ran
            } else {
                0
            };
            let transform_patched = scratch.transforms.len();
            Ok((
                dirty_count,
                (
                    Commit::PatchScratch,
                    None,
                    ComputeStats {
                        transform_patched,
                        full_rebuilt,
                        modifiers_run,
                    },
                ),
            ))
        })();
        Some(result)
    }

    /// All fallible work of a dirty-row step, into scratch.
    fn compute(
        world: &EngineWorld,
        rows: &Rows,
        published_rows: &[RenderEntity],
        changes: &StepChanges<'_>,
        dirty: &DirtySet<'_>,
        scratch: &mut PresentationScratch,
    ) -> Result<(Commit, Option<FullPresentationReason>, ComputeStats), String> {
        scratch.clear();
        // Any non-`RowLocal` pass re-derives every row: a `World` modifier active now or at
        // the previous commit (whose output must disappear when its gate closes), or a
        // `Rows` modifier whose declared names changed.
        let full = changes
            .world_modifiers
            .first()
            .or(rows.world_modifiers.first())
            .cloned()
            .or_else(|| changes.rows_trigger(world))
            .map(FullPresentationReason::Modifier);
        let select = |name: &str, modifier: &ScopedModifier| match modifier.scope {
            PresentationModifierScope::World { .. } => {
                changes.world_modifiers.iter().any(|active| active == name)
            }
            PresentationModifierScope::RowLocal | PresentationModifierScope::Rows { .. } => {
                modifier.gate.is_none_or(|ty| world.component_present(ty))
            }
        };
        let mut has_active_modifiers = false;
        let mut all_active_per_row_gated = true;
        for (name, modifier) in &world.registry.presentation_modifiers {
            if select(name, modifier) {
                has_active_modifiers = true;
                if modifier.per_row_gate
                    && let Some(ty) = modifier.gate
                    && let Some(comp_id) = world.ecs.components().get_id(ty)
                {
                    if !scratch.active_gate_ids.contains(&comp_id) {
                        scratch.active_gate_ids.push(comp_id);
                    }
                } else {
                    all_active_per_row_gated = false;
                }
            }
        }

        // Zero-clone fast path (and mixed-world per-row partitioning):
        // no structural changes, no full modifier pass, and either no active modifiers at all
        // OR every active modifier is per-row gated on an entity component.
        const PARALLEL_PRESENTATION_THRESHOLD: usize = 512;
        const PARALLEL_PRESENTATION_MIN_CHUNK: usize = 64;
        let base_rows = rows.base_slice(published_rows);

        if changes.structural.is_empty()
            && full.is_none()
            && (!has_active_modifiers || all_active_per_row_gated)
        {
            scratch
                .transforms
                .reserve(dirty.all.len().saturating_sub(dirty.full_row.len()));
            scratch.full_patches.reserve(dirty.full_row.len());
            let mut base_cursor = 0usize;
            let mut full_rebuilt = 0usize;
            if dirty.all.len() >= PARALLEL_PRESENTATION_THRESHOLD && parallel::worker_count() > 1 {
                let mut resolved: Vec<(&str, usize)> = Vec::with_capacity(dirty.all.len());
                let mut all_pure_transform = !has_active_modifiers && dirty.full_row.is_empty();
                for &id in &dirty.all {
                    let position = advance_cursor(base_rows, &mut base_cursor, id)
                        .expect("No structural change");
                    if all_pure_transform {
                        let cached = &base_rows[position];
                        if cached.skin.is_some() || cached.sprite_skin.is_some() {
                            all_pure_transform = false;
                        }
                    }
                    resolved.push((id, position));
                }
                if all_pure_transform {
                    scratch
                        .transforms
                        .resize(resolved.len(), TransformPatch::ZERO);
                    parallel::try_for_each_chunk_mut(
                        &mut scratch.transforms,
                        PARALLEL_PRESENTATION_MIN_CHUNK,
                        |offset, out| {
                            let len = out.len();
                            for (slot, &(id, position)) in
                                out.iter_mut().zip(&resolved[offset..offset + len])
                            {
                                let meta = &world.entities[id];
                                let (transform, world_matrix) =
                                    world.presentation_transform(id, meta)?;
                                *slot = TransformPatch {
                                    position,
                                    translation: transform.translation,
                                    rotation: transform.rotation,
                                    scale: transform.scale,
                                    world_matrix,
                                };
                            }
                            Ok::<(), String>(())
                        },
                    )?;
                } else {
                    let gate_ids = &scratch.active_gate_ids;
                    let chunks: Vec<Result<PatchChunk, String>> = parallel::map_chunks(
                        resolved.len(),
                        PARALLEL_PRESENTATION_MIN_CHUNK,
                        |range| {
                            let mut chunk = PatchChunk::default();
                            for &(id, position) in &resolved[range] {
                                let meta = &world.entities[id];
                                let cached = &base_rows[position];
                                let row_needs_modifier = has_active_modifiers && {
                                    let entity_ref = world.ecs.entity(meta.entity);
                                    let archetype = entity_ref.archetype();
                                    gate_ids.iter().any(|&comp_id| archetype.contains(comp_id))
                                };
                                if !dirty.contains_full(id)
                                    && cached.skin.is_none()
                                    && cached.sprite_skin.is_none()
                                {
                                    let (transform, world_matrix) =
                                        world.presentation_transform(id, meta)?;
                                    if !row_needs_modifier {
                                        chunk.transforms.push(TransformPatch {
                                            position,
                                            translation: transform.translation,
                                            rotation: transform.rotation,
                                            scale: transform.scale,
                                            world_matrix,
                                        });
                                    } else {
                                        let mut row = cached.clone();
                                        row.translation = transform.translation;
                                        row.rotation = transform.rotation;
                                        row.scale = transform.scale;
                                        row.world_matrix = Some(world_matrix);
                                        chunk.gated_positions.push(position);
                                        chunk.gated_fresh.push(row);
                                    }
                                } else {
                                    chunk.full_rebuilt += 1;
                                    let row = world.presentation_row(id, meta)?;
                                    if row_needs_modifier {
                                        chunk.gated_positions.push(position);
                                        chunk.gated_fresh.push(row);
                                    } else {
                                        let base_opt =
                                            (!rows.base_mirrors_published).then(|| row.clone());
                                        chunk.full_patches.push((position, base_opt, row));
                                    }
                                }
                            }
                            Ok(chunk)
                        },
                    );
                    for chunk in chunks {
                        let chunk = chunk?;
                        scratch.transforms.extend(chunk.transforms);
                        scratch.full_patches.extend(chunk.full_patches);
                        scratch.gated_positions.extend(chunk.gated_positions);
                        scratch.gated_fresh.extend(chunk.gated_fresh);
                        full_rebuilt += chunk.full_rebuilt;
                    }
                }
            } else {
                for &id in &dirty.all {
                    let position = advance_cursor(base_rows, &mut base_cursor, id)
                        .expect("No structural change");
                    let meta = &world.entities[id];
                    let cached = &base_rows[position];
                    let row_needs_modifier = has_active_modifiers && {
                        let entity_ref = world.ecs.entity(meta.entity);
                        let archetype = entity_ref.archetype();
                        scratch
                            .active_gate_ids
                            .iter()
                            .any(|&comp_id| archetype.contains(comp_id))
                    };
                    if !dirty.contains_full(id)
                        && cached.skin.is_none()
                        && cached.sprite_skin.is_none()
                    {
                        let (transform, world_matrix) = world.presentation_transform(id, meta)?;
                        if !row_needs_modifier {
                            scratch.transforms.push(TransformPatch {
                                position,
                                translation: transform.translation,
                                rotation: transform.rotation,
                                scale: transform.scale,
                                world_matrix,
                            });
                        } else {
                            let mut row = cached.clone();
                            row.translation = transform.translation;
                            row.rotation = transform.rotation;
                            row.scale = transform.scale;
                            row.world_matrix = Some(world_matrix);
                            scratch.gated_positions.push(position);
                            scratch.gated_fresh.push(row);
                        }
                    } else {
                        full_rebuilt += 1;
                        let row = if let Some(mut slot) = scratch.reuse_pool.pop() {
                            world.update_presentation_row_in_place(id, meta, &mut slot)?;
                            slot
                        } else {
                            world.presentation_row(id, meta)?
                        };
                        if row_needs_modifier {
                            scratch.gated_positions.push(position);
                            scratch.gated_fresh.push(row);
                        } else {
                            let base_opt = (!rows.base_mirrors_published).then(|| {
                                if let Some(mut slot) = scratch.reuse_pool.pop() {
                                    let _ =
                                        world.update_presentation_row_in_place(id, meta, &mut slot);
                                    slot
                                } else {
                                    row.clone()
                                }
                            });
                            scratch.full_patches.push((position, base_opt, row));
                        }
                    }
                }
            }
            let modifiers_run = if !scratch.gated_fresh.is_empty() {
                scratch.derived_scratch.clone_from(&scratch.gated_fresh);
                let ran = world.run_presentation_modifiers(&mut scratch.derived_scratch, select)?;
                let had_unmatched_full = !scratch.full_patches.is_empty();
                scratch.full_patches.reserve(scratch.gated_fresh.len());
                for ((position, base), published) in scratch
                    .gated_positions
                    .drain(..)
                    .zip(scratch.gated_fresh.drain(..))
                    .zip(scratch.derived_scratch.drain(..))
                {
                    scratch.full_patches.push((position, Some(base), published));
                }
                if had_unmatched_full {
                    scratch
                        .full_patches
                        .sort_unstable_by_key(|(pos, _, _)| *pos);
                }
                ran
            } else {
                0
            };
            let transform_patched = scratch.transforms.len();
            return Ok((
                Commit::PatchScratch,
                None,
                ComputeStats {
                    transform_patched,
                    full_rebuilt,
                    modifiers_run,
                },
            ));
        }

        // Base rows first, in id order, so the first failing row is the full build's.
        // Transform-only rows with an existing cached base row clone and patch only their
        // transform fields instead of rebuilding every component in `presentation_row`.
        let mut fresh = Vec::with_capacity(dirty.all.len());
        let mut base_cursor = 0usize;
        let mut transform_patched = 0usize;
        let mut full_rebuilt = 0usize;
        let structural_empty = changes.structural.is_empty();
        if dirty.all.len() >= PARALLEL_PRESENTATION_THRESHOLD && parallel::worker_count() > 1 {
            let mut resolved: Vec<(&str, Option<usize>)> = Vec::with_capacity(dirty.all.len());
            for &id in &dirty.all {
                let cached_pos = if dirty.contains_full(id) {
                    None
                } else if structural_empty {
                    advance_cursor(base_rows, &mut base_cursor, id)
                } else {
                    base_rows
                        .binary_search_by(|row| row.id.as_str().cmp(id))
                        .ok()
                };
                resolved.push((id, cached_pos));
            }
            type FreshChunk = (Vec<RenderEntity>, usize, usize);
            let chunks: Vec<Result<FreshChunk, String>> =
                parallel::map_chunks(resolved.len(), PARALLEL_PRESENTATION_MIN_CHUNK, |range| {
                    let mut rows_out = Vec::with_capacity(range.len());
                    let mut patched = 0usize;
                    let mut rebuilt = 0usize;
                    for &(id, cached_pos) in &resolved[range] {
                        if let Some(position) = cached_pos
                            && base_rows[position].skin.is_none()
                            && base_rows[position].sprite_skin.is_none()
                        {
                            let (transform, world_matrix) =
                                world.presentation_transform(id, &world.entities[id])?;
                            let mut row = base_rows[position].clone();
                            row.translation = transform.translation;
                            row.rotation = transform.rotation;
                            row.scale = transform.scale;
                            row.world_matrix = Some(world_matrix);
                            patched += 1;
                            rows_out.push(row);
                        } else {
                            rebuilt += 1;
                            rows_out.push(world.presentation_row(id, &world.entities[id])?);
                        }
                    }
                    Ok((rows_out, patched, rebuilt))
                });
            for chunk in chunks {
                let (rows_out, patched, rebuilt) = chunk?;
                fresh.extend(rows_out);
                transform_patched += patched;
                full_rebuilt += rebuilt;
            }
        } else {
            for &id in &dirty.all {
                let cached_pos = if dirty.contains_full(id) {
                    None
                } else if structural_empty {
                    advance_cursor(base_rows, &mut base_cursor, id)
                } else {
                    base_rows
                        .binary_search_by(|row| row.id.as_str().cmp(id))
                        .ok()
                };
                if let Some(position) = cached_pos
                    && base_rows[position].skin.is_none()
                    && base_rows[position].sprite_skin.is_none()
                {
                    let (transform, world_matrix) =
                        world.presentation_transform(id, &world.entities[id])?;
                    let mut row = base_rows[position].clone();
                    row.translation = transform.translation;
                    row.rotation = transform.rotation;
                    row.scale = transform.scale;
                    row.world_matrix = Some(world_matrix);
                    transform_patched += 1;
                    fresh.push(row);
                } else {
                    full_rebuilt += 1;
                    fresh.push(world.presentation_row(id, &world.entities[id])?);
                }
            }
        }
        if !changes.structural.is_empty() || full.is_some() {
            // New base list in entity id order: fresh rows where dirty, the cached row
            // otherwise (by id: both lists are sorted by id).
            let mut fresh = fresh.into_iter().peekable();
            let mut base = Vec::with_capacity(world.entities.len());
            let mut old_cursor = 0usize;
            for id in world.entities.keys() {
                match fresh.next_if(|row| &row.id == id) {
                    Some(row) => base.push(row),
                    None => {
                        let position = advance_cursor(base_rows, &mut old_cursor, id)
                            .expect("Clean rows are cached");
                        base.push(base_rows[position].clone());
                    }
                }
            }
            let (base_out, base_mirrors_published, published, modifiers_run) = if full.is_some() {
                if !has_active_modifiers {
                    (Vec::new(), true, base, 0)
                } else {
                    let mut published = base.clone();
                    let ran = world.run_presentation_modifiers(&mut published, select)?;
                    (base, false, published, ran)
                }
            } else if !has_active_modifiers && rows.base_mirrors_published {
                (Vec::new(), true, base, 0)
            } else {
                // Structural change without a full pass: re-derive the dirty rows as one
                // slice, reuse every other published row by id.
                let mut derived: Vec<RenderEntity> = Vec::with_capacity(dirty.all.len());
                let mut dirty_idx = 0usize;
                for row in &base {
                    while dirty_idx < dirty.all.len() && dirty.all[dirty_idx] < row.id.as_str() {
                        dirty_idx += 1;
                    }
                    if dirty_idx < dirty.all.len() && dirty.all[dirty_idx] == row.id.as_str() {
                        derived.push(row.clone());
                        dirty_idx += 1;
                    }
                }
                let ran = if !derived.is_empty() {
                    world.run_presentation_modifiers(&mut derived, select)?
                } else {
                    0
                };
                let mut derived = derived.into_iter().peekable();
                let mut pub_cursor = 0usize;
                let published = base
                    .iter()
                    .map(|row| {
                        derived
                            .next_if(|next| next.id == row.id)
                            .unwrap_or_else(|| {
                                let position =
                                    advance_cursor(published_rows, &mut pub_cursor, &row.id)
                                        .expect("Clean rows are published");
                                published_rows[position].clone()
                            })
                    })
                    .collect();
                (base, false, published, ran)
            };
            return Ok((
                Commit::Replace {
                    base: base_out,
                    base_mirrors_published,
                    published,
                },
                full,
                ComputeStats {
                    transform_patched,
                    full_rebuilt,
                    modifiers_run,
                },
            ));
        }
        // A step without dirty rows runs no modifier: every published row stands.
        let mut derived = fresh.clone();
        let modifiers_run = if !derived.is_empty() {
            world.run_presentation_modifiers(&mut derived, select)?
        } else {
            0
        };
        let mut base_cursor = 0usize;
        scratch.full_patches.reserve(fresh.len());
        for (base, published) in fresh.into_iter().zip(derived) {
            let position = advance_cursor(base_rows, &mut base_cursor, &base.id)
                .expect("No structural change");
            scratch.full_patches.push((position, Some(base), published));
        }
        Ok((
            Commit::PatchScratch,
            None,
            ComputeStats {
                transform_patched,
                full_rebuilt,
                modifiers_run,
            },
        ))
    }
}

/// What changed since the previous step boundary, read once per step.
struct StepChanges<'w> {
    /// Structural marks, including despawned ids.
    structural: Vec<&'w str>,
    /// The registered `Transform` name.
    transform: Option<&'w str>,
    /// The dependency index after this step, when its inputs changed.
    index: Option<DependencyIndex>,
    /// `World` modifiers whose gate holds now.
    world_modifiers: Vec<String>,
}

impl<'w> StepChanges<'w> {
    fn read(world: &'w EngineWorld, rows: &Rows) -> Self {
        let structural: Vec<_> = world.structural_changes().collect();
        let has_skin_or_deformers = !rows.index.deformers.is_empty()
            || world.has_component_type::<Skin>()
            || world.has_component_type::<SpriteSkin2d>();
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

impl EngineWorld {
    /// The live entity id matching `id` (borrowed from the world), if any.
    #[inline]
    fn live_id(&self, id: &str) -> Option<&str> {
        self.entity_index
            .get_key_value(id)
            .map(|(key, _)| key.as_str())
    }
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

type DirectFlatOutcome = (
    usize,
    (Commit, Option<FullPresentationReason>, ComputeStats),
);

#[derive(Default)]
struct PatchChunk {
    transforms: Vec<TransformPatch>,
    full_patches: Vec<(usize, Option<RenderEntity>, RenderEntity)>,
    gated_positions: Vec<usize>,
    gated_fresh: Vec<RenderEntity>,
    full_rebuilt: usize,
}
