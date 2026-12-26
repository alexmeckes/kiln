//! Read-only pre-wave snapshot (`ParallelSnapshot`) and per-entity scratch host
//! (`ParallelScriptHost`) for deterministic parallel script batch evaluation.
//!
//! Each worker thread evaluates its assigned entities against an immutable [`ParallelSnapshot`]
//! of `EngineWorld`, `ScriptSpatialIndex`, `ScriptLabelIndex`, `DenseGlobalsStore`, and
//! `EntityVarsShadow`, buffering per-entity transform, visual (`set_color`, `set_emissive`,
//! `set_sprite_tint`), entity-variable, cooldown, `game_add` delta, and ordered
//! event/cue/signal outputs into disjoint [`ParallelEntityOutput`] slots along with an exact
//! [`ParallelReadFootprint`]. The coordinator commits outputs in strict ascending UUID order,
//! replaying only any entity whose read footprint conflicts with an earlier mutation in the
//! same wave, guaranteeing 100% bit-exact parity (`1T == NT == sequential`).

use super::stores::{
    DenseGlobalsStore, DenseVal, EntityVarBucket, INVALID_VAR_ID, ScriptLabelIndex,
    ScriptSpatialIndex, VarInterner,
};
use super::{canonical_f32, transform_scale, transform_yaw};
use crate::script_vm::dense_vars::DenseEntityRow;
use crate::script_vm::eval::{EvalError, EvalOutcome, HostValueTag, ScriptHost};
use crate::script_vm::parser::Program;
use crate::script_vm::{
    DEFAULT_SCRIPT_ACTION_THRESHOLD, MAX_SAFE_INT, MAX_SCRIPT_ENTITIES_WITH_VARS,
    MAX_SCRIPT_ENTITY_VARS, MAX_SCRIPT_GLOBALS, MAX_SCRIPT_POSITION_ABS, MAX_SCRIPT_SCALE,
    MAX_SCRIPT_SIGNALS, MAX_SCRIPT_STRING_BYTES, MIN_SCRIPT_SCALE, ScriptComponent, ScriptState,
    ScriptValue, canonical_f64, is_finite_wire_f64, is_valid_global_key, is_valid_script_name,
    is_valid_script_string, validate_script_value,
};
use engine_core::{
    EngineWorld, EntityHandle, Material, Shape, Sprite, TickContext, Transform,
    activation::Activation,
};
use std::cell::RefCell;
use std::sync::Arc;

/// Immutable pre-wave world + index snapshot shared read-only across all worker threads.
pub(super) struct ParallelSnapshot<'a> {
    pub(super) world: &'a EngineWorld,
    pub(super) tick: &'a TickContext,
    pub(super) active_signals: &'a [String],
    pub(super) spatial_index: Option<&'a ScriptSpatialIndex>,
    pub(super) label_index: Option<&'a ScriptLabelIndex>,
    pub(super) dense_globals: &'a DenseGlobalsStore,
    pub(super) interner: &'a VarInterner,
    pub(super) state: &'a ScriptState,
    pub(super) entity_vars_shadow: &'a EntityVarsShadowRef<'a>,
    pub(super) has_activation: bool,
}

pub(super) type EntityVarsShadowRef<'a> = super::stores::EntityVarsShadow;

/// Input descriptor for one entity participating in a parallel script batch.
pub(super) struct ParallelBatchItem {
    pub(super) entity_idx: usize,
    pub(super) handle: EntityHandle,
    pub(super) fuel_limit: u32,
    pub(super) program: Arc<Program>,
    pub(super) lit_var_ids: Arc<[u16]>,
}

/// One buffered entity-variable or global key produced during parallel evaluation.
pub(super) enum VarWriteKey {
    Interned(u16),
    Dynamic(String),
}

pub(super) struct VarWrite {
    pub(super) key: VarWriteKey,
    pub(super) value: DenseVal,
    pub(super) str_val: String,
}

/// One buffered cooldown write produced during parallel evaluation.
pub(super) enum CooldownWriteKey {
    Interned(u16),
    Dynamic(String),
}

pub(super) struct CooldownWrite {
    pub(super) key: CooldownWriteKey,
    pub(super) last_tick: i64,
    pub(super) is_new_key: bool,
}

/// Numeric delta buffered for `game_add(key, delta)`.
#[derive(Clone, Copy, Debug)]
pub(super) enum GameAddDelta {
    Int(i64),
    Float(f64),
}

pub(super) struct GameAddWrite {
    pub(super) key: VarWriteKey,
    pub(super) delta: GameAddDelta,
    pub(super) is_new_key: bool,
}

pub(super) struct BufferedEvent {
    pub(super) name: String,
    pub(super) value: ScriptValue,
}

pub(super) struct BufferedCue {
    pub(super) cue: String,
    pub(super) pos: [f32; 3],
}

/// Filter describing which entities a spatial query inspected.
pub(super) enum SpatialQueryFilter {
    Any,
    NamePrefix(String),
    Component(String),
}

/// One spatial query executed by a parallel entity, used during commit to prove
/// whether any earlier entity's translation change in the same wave could affect the result.
pub(super) struct SpatialQueryFootprint {
    pub(super) center: [f64; 3],
    pub(super) radius: f64,
    pub(super) filter: SpatialQueryFilter,
}

/// Exact read dependencies recorded by a parallel entity against [`ParallelSnapshot`].
#[derive(Default)]
pub(super) struct ParallelReadFootprint {
    pub(super) read_transform_handles: Vec<EntityHandle>,
    pub(super) spatial_queries: Vec<SpatialQueryFootprint>,
    pub(super) read_globals: Vec<u16>,
    pub(super) read_dynamic_globals: Vec<String>,
    pub(super) read_cd_global: bool,
}

impl ParallelReadFootprint {
    #[inline]
    pub(super) fn clear(&mut self) {
        self.read_transform_handles.clear();
        self.spatial_queries.clear();
        self.read_globals.clear();
        self.read_dynamic_globals.clear();
        self.read_cd_global = false;
    }

    pub(super) fn cap(&mut self) {
        self.clear();
        if self.read_transform_handles.capacity() > 64 {
            self.read_transform_handles.shrink_to_fit();
        }
        if self.spatial_queries.capacity() > 32 {
            self.spatial_queries.shrink_to_fit();
        }
        if self.read_globals.capacity() > 64 {
            self.read_globals.shrink_to_fit();
        }
        if self.read_dynamic_globals.capacity() > 16 {
            self.read_dynamic_globals.shrink_to_fit();
        }
    }

    #[inline]
    pub(super) fn record_transform_handle(&mut self, handle: EntityHandle) {
        if !self.read_transform_handles.contains(&handle) {
            self.read_transform_handles.push(handle);
        }
    }

    #[inline]
    pub(super) fn record_global_id(&mut self, var_id: u16) {
        if !self.read_globals.contains(&var_id) {
            self.read_globals.push(var_id);
        }
    }

    #[inline]
    pub(super) fn record_dynamic_global(&mut self, key: &str) {
        if !self.read_dynamic_globals.iter().any(|k| k == key) {
            self.read_dynamic_globals.push(key.to_owned());
        }
    }
}

/// Disjoint per-entity scratch output written by a single worker during parallel evaluation
/// and committed in ascending UUID order by the coordinator.
pub(super) struct ParallelEntityOutput {
    pub(super) handle: EntityHandle,
    pub(super) initial_translation: [f32; 3],
    pub(super) cached_transform: Option<Transform>,
    pub(super) transform_dirty: bool,
    pub(super) translation_dirty: bool,
    pub(super) existed_in_entity_vars: bool,
    pub(super) color_write: Option<[f32; 3]>,
    pub(super) emissive_write: Option<[f32; 3]>,
    pub(super) sprite_tint_write: Option<[f32; 4]>,
    pub(super) var_writes: Vec<VarWrite>,
    pub(super) cooldown_writes: Vec<CooldownWrite>,
    pub(super) game_add_deltas: Vec<GameAddWrite>,
    pub(super) emitted_events: Vec<BufferedEvent>,
    pub(super) emitted_cues: Vec<BufferedCue>,
    pub(super) emitted_signals: Vec<String>,
    pub(super) read_footprint: ParallelReadFootprint,
    pub(super) eval_result: Option<Result<EvalOutcome, (EvalError, u32)>>,
}

impl ParallelEntityOutput {
    pub(super) fn new(
        handle: EntityHandle,
        cached_transform: Option<Transform>,
        existed_in_entity_vars: bool,
    ) -> Self {
        let initial_translation = cached_transform
            .as_ref()
            .map_or([0.0; 3], |t| t.translation);
        Self {
            handle,
            initial_translation,
            cached_transform,
            transform_dirty: false,
            translation_dirty: false,
            existed_in_entity_vars,
            color_write: None,
            emissive_write: None,
            sprite_tint_write: None,
            var_writes: Vec::new(),
            cooldown_writes: Vec::new(),
            game_add_deltas: Vec::new(),
            emitted_events: Vec::new(),
            emitted_cues: Vec::new(),
            emitted_signals: Vec::new(),
            read_footprint: ParallelReadFootprint::default(),
            eval_result: None,
        }
    }

    /// Reuse this slot's allocated `Vec` buffers for the next tick/entity.
    #[inline]
    pub(super) fn reset(
        &mut self,
        handle: EntityHandle,
        cached_transform: Option<Transform>,
        existed_in_entity_vars: bool,
    ) {
        self.handle = handle;
        self.initial_translation = cached_transform
            .as_ref()
            .map_or([0.0; 3], |t| t.translation);
        self.cached_transform = cached_transform;
        self.transform_dirty = false;
        self.translation_dirty = false;
        self.existed_in_entity_vars = existed_in_entity_vars;
        self.color_write = None;
        self.emissive_write = None;
        self.sprite_tint_write = None;
        self.var_writes.clear();
        self.cooldown_writes.clear();
        self.game_add_deltas.clear();
        self.emitted_events.clear();
        self.emitted_cues.clear();
        self.emitted_signals.clear();
        self.read_footprint.clear();
        self.eval_result = None;
    }

    pub(super) fn clear_and_cap(&mut self) {
        self.cached_transform = None;
        self.color_write = None;
        self.emissive_write = None;
        self.sprite_tint_write = None;
        self.var_writes.clear();
        if self.var_writes.capacity() > 32 {
            self.var_writes.shrink_to_fit();
        }
        self.cooldown_writes.clear();
        if self.cooldown_writes.capacity() > 16 {
            self.cooldown_writes.shrink_to_fit();
        }
        self.game_add_deltas.clear();
        if self.game_add_deltas.capacity() > 16 {
            self.game_add_deltas.shrink_to_fit();
        }
        self.emitted_events.clear();
        if self.emitted_events.capacity() > 16 {
            self.emitted_events.shrink_to_fit();
        }
        self.emitted_cues.clear();
        if self.emitted_cues.capacity() > 16 {
            self.emitted_cues.shrink_to_fit();
        }
        self.emitted_signals.clear();
        if self.emitted_signals.capacity() > 16 {
            self.emitted_signals.shrink_to_fit();
        }
        self.read_footprint.cap();
        self.eval_result = None;
    }
}

pub(super) struct ParallelScriptHost<'a> {
    pub(super) snapshot: &'a ParallelSnapshot<'a>,
    pub(super) entity_handle: EntityHandle,
    pub(super) entity_id: &'a str,
    pub(super) lit_var_ids: &'a [u16],
    pub(super) initial_bucket: Option<&'a EntityVarBucket>,
    pub(super) initial_row: Option<&'a DenseEntityRow>,
    pub(super) radius_matches: &'a RefCell<Vec<(f64, EntityHandle)>>,
    pub(super) read_footprint: &'a RefCell<ParallelReadFootprint>,
    pub(super) output: &'a mut ParallelEntityOutput,
    pub(super) initial_var_count: usize,
    pub(super) added_var_count: usize,
    pub(super) added_global_count: usize,
}

impl ParallelScriptHost<'_> {
    #[inline]
    fn is_handle_active_fast(&self, handle: EntityHandle) -> bool {
        if !self.snapshot.has_activation {
            return true;
        }
        if self
            .snapshot
            .world
            .get_by_handle::<Activation>(handle)
            .is_some_and(|a| !a.enabled)
        {
            return false;
        }
        if self.snapshot.world.parent_by_handle(handle).is_none() {
            return true;
        }
        self.snapshot
            .world
            .entity_id(handle)
            .is_some_and(|id| self.snapshot.world.is_entity_active(id))
    }

    #[inline]
    fn resolve_handle(&self, id: &str) -> Option<EntityHandle> {
        if id == self.entity_id {
            Some(self.entity_handle)
        } else {
            self.snapshot.world.entity_handle(id)
        }
    }

    fn find_local_var_by_id(&self, var_id: u16) -> Option<usize> {
        self.output.var_writes.iter().position(|w| match &w.key {
            VarWriteKey::Interned(id) => *id == var_id,
            VarWriteKey::Dynamic(name) => {
                name.as_str() == self.snapshot.interner.names[var_id as usize].as_ref()
            }
        })
    }

    fn find_local_var_by_name(&self, key: &str) -> Option<usize> {
        let interned = self.snapshot.interner.get(key);
        self.output.var_writes.iter().position(|w| match &w.key {
            VarWriteKey::Interned(id) => interned == Some(*id),
            VarWriteKey::Dynamic(name) => name.as_str() == key,
        })
    }

    fn initial_has_var(&self, key: &str, var_id: Option<u16>) -> bool {
        if let Some(bucket) = self.initial_bucket {
            var_id.is_some_and(|id| bucket.find_pos(id).is_some())
        } else if let Some(row) = self.initial_row {
            row.find_name(key).is_some()
        } else {
            false
        }
    }

    fn read_initial_var_by_id(&self, var_id: u16, out_str: &mut String) -> Option<HostValueTag> {
        if let Some(bucket) = self.initial_bucket {
            return bucket.read_by_id_into(var_id, out_str);
        }
        let name = self.snapshot.interner.names[var_id as usize].as_ref();
        let row = self.initial_row?;
        let pos = row.find_name(name)?;
        Some(HostValueTag::from_script_ref_into(
            &row.var_vals[pos],
            out_str,
        ))
    }

    fn initial_var_matches_scalar(&self, var_id: u16, next: DenseVal) -> bool {
        if let Some(bucket) = self.initial_bucket {
            return bucket
                .find_pos(var_id)
                .is_some_and(|pos| bucket.vals[pos].bit_eq_scalar(next));
        }
        let name = self.snapshot.interner.names[var_id as usize].as_ref();
        let Some(existing) = self
            .initial_row
            .and_then(|r| r.find_name(name).map(|p| &r.var_vals[p]))
        else {
            return false;
        };
        match (existing, next) {
            (ScriptValue::Null, DenseVal::Null) => true,
            (ScriptValue::Bool(a), DenseVal::Bool(b)) => *a == b,
            (ScriptValue::Int(a), DenseVal::Int(b)) => *a == b,
            (ScriptValue::Float(a), DenseVal::Float(b)) => a.to_bits() == b.to_bits(),
            (ScriptValue::Vec2([ax, ay]), DenseVal::Vec2([bx, by])) => {
                ax.to_bits() == bx.to_bits() && ay.to_bits() == by.to_bits()
            }
            (ScriptValue::Vec3([ax, ay, az]), DenseVal::Vec3([bx, by, bz])) => {
                ax.to_bits() == bx.to_bits()
                    && ay.to_bits() == by.to_bits()
                    && az.to_bits() == bz.to_bits()
            }
            _ => false,
        }
    }

    fn initial_var_matches_str(&self, var_id: u16, val: &str) -> bool {
        if let Some(bucket) = self.initial_bucket {
            return bucket.find_pos(var_id).is_some_and(|pos| {
                matches!(bucket.vals[pos], DenseVal::Str) && bucket.strs[pos] == val
            });
        }
        let name = self.snapshot.interner.names[var_id as usize].as_ref();
        self.initial_row
            .and_then(|r| r.find_name(name).map(|p| &r.var_vals[p]))
            .is_some_and(|v| matches!(v, ScriptValue::Str(s) if s == val))
    }

    fn check_new_var_capacity(&self) -> Result<(), String> {
        let total = self.initial_var_count + self.added_var_count;
        if !self.output.existed_in_entity_vars
            && total == 0
            && self.snapshot.state.entity_vars.row_count() >= MAX_SCRIPT_ENTITIES_WITH_VARS
        {
            return Err(format!(
                "ScriptState entity_vars entity limit ({MAX_SCRIPT_ENTITIES_WITH_VARS}) exceeded"
            ));
        }
        if total >= MAX_SCRIPT_ENTITY_VARS {
            return Err(format!(
                "Entity variable limit ({MAX_SCRIPT_ENTITY_VARS}) exceeded for {}",
                self.entity_id
            ));
        }
        Ok(())
    }

    fn set_var_interned_tag(&mut self, var_id: u16, tag: HostValueTag) -> Result<(), String> {
        let idx = var_id as usize;
        if !self.snapshot.interner.valid_names[idx] {
            return Err(format!(
                "Invalid entity variable name '{}'",
                self.snapshot.interner.names[idx]
            ));
        }
        let next = DenseVal::from_validated_tag(tag)?;
        if let Some(pos) = self.find_local_var_by_id(var_id) {
            self.output.var_writes[pos].value = next;
            self.output.var_writes[pos].str_val.clear();
            return Ok(());
        }
        if self.initial_var_matches_scalar(var_id, next) {
            return Ok(());
        }
        let existed =
            self.initial_has_var(self.snapshot.interner.names[idx].as_ref(), Some(var_id));
        if !existed {
            self.check_new_var_capacity()?;
            self.added_var_count += 1;
        }
        self.output.var_writes.push(VarWrite {
            key: VarWriteKey::Interned(var_id),
            value: next,
            str_val: String::new(),
        });
        Ok(())
    }

    fn set_var_interned_str(&mut self, var_id: u16, val: &str) -> Result<(), String> {
        let idx = var_id as usize;
        if !self.snapshot.interner.valid_names[idx] {
            return Err(format!(
                "Invalid entity variable name '{}'",
                self.snapshot.interner.names[idx]
            ));
        }
        if !is_valid_script_string(val) {
            return Err(format!(
                "Script string must be at most {MAX_SCRIPT_STRING_BYTES} printable bytes"
            ));
        }
        if let Some(pos) = self.find_local_var_by_id(var_id) {
            let slot = &mut self.output.var_writes[pos];
            slot.value = DenseVal::Str;
            slot.str_val.clear();
            slot.str_val.push_str(val);
            return Ok(());
        }
        if self.initial_var_matches_str(var_id, val) {
            return Ok(());
        }
        let existed =
            self.initial_has_var(self.snapshot.interner.names[idx].as_ref(), Some(var_id));
        if !existed {
            self.check_new_var_capacity()?;
            self.added_var_count += 1;
        }
        self.output.var_writes.push(VarWrite {
            key: VarWriteKey::Interned(var_id),
            value: DenseVal::Str,
            str_val: val.to_owned(),
        });
        Ok(())
    }

    /// Reconstruct the local value of a global key if this entity already issued `game_add`
    /// on it during this tick.
    fn local_game_add_value(&self, var_id: Option<u16>, key: &str) -> Option<HostValueTag> {
        if self.output.game_add_deltas.is_empty() {
            return None;
        }
        let mut matched_any = false;
        let mut cur = self
            .read_snapshot_global_numeric(var_id, key)
            .unwrap_or(HostValueTag::Int(0));
        for w in &self.output.game_add_deltas {
            let matches = match &w.key {
                VarWriteKey::Interned(id) => var_id == Some(*id),
                VarWriteKey::Dynamic(name) => name.as_str() == key,
            };
            if !matches {
                continue;
            }
            matched_any = true;
            cur = apply_game_add_tag(cur, w.delta)?;
        }
        matched_any.then_some(cur)
    }

    fn read_snapshot_global_numeric(&self, var_id: Option<u16>, key: &str) -> Option<HostValueTag> {
        if self.snapshot.dense_globals.loaded
            && !key.starts_with("__cd:")
            && let Some(id) = var_id
        {
            let mut dummy = String::new();
            return self.snapshot.dense_globals.read_by_id_into(id, &mut dummy);
        }
        let v = self.snapshot.state.globals.get(key)?;
        Some(match *v {
            ScriptValue::Null => HostValueTag::Null,
            ScriptValue::Bool(b) => HostValueTag::Bool(b),
            ScriptValue::Int(i) => HostValueTag::Int(i),
            ScriptValue::Float(f) => HostValueTag::Float(f),
            ScriptValue::Str(_) => HostValueTag::StrInBuf,
            ScriptValue::Vec2(v2) => HostValueTag::Vec2(v2),
            ScriptValue::Vec3(v3) => HostValueTag::Vec3(v3),
        })
    }

    fn find_nearest_entity_handle(
        &self,
        name_prefix: &str,
        max_radius: f64,
    ) -> Option<EntityHandle> {
        if !max_radius.is_finite() || max_radius < 0.0 {
            return None;
        }
        let origin = self.get_pos();
        self.read_footprint
            .borrow_mut()
            .spatial_queries
            .push(SpatialQueryFootprint {
                center: origin,
                radius: max_radius,
                filter: if name_prefix.is_empty() {
                    SpatialQueryFilter::Any
                } else {
                    SpatialQueryFilter::NamePrefix(name_prefix.to_owned())
                },
            });
        let [ox, oy, oz] = origin;
        let mut best: Option<(f64, EntityHandle)> = None;
        let mut consider = |handle: EntityHandle, pos: [f32; 3]| {
            if handle == self.entity_handle {
                return;
            }
            let dx = f64::from(pos[0]) - ox;
            if dx.abs() > max_radius {
                return;
            }
            let dy = f64::from(pos[1]) - oy;
            if dy.abs() > max_radius {
                return;
            }
            let dz = f64::from(pos[2]) - oz;
            if dz.abs() > max_radius {
                return;
            }
            if !name_prefix.is_empty() {
                let label_match = self
                    .snapshot
                    .world
                    .label_by_handle(handle)
                    .is_some_and(|label| label.starts_with(name_prefix));
                if !label_match
                    && !self
                        .snapshot
                        .world
                        .entity_id(handle)
                        .is_some_and(|id| id.starts_with(name_prefix))
                {
                    return;
                }
            }
            if !self.is_handle_active_fast(handle) {
                return;
            }
            let dist = libm::sqrt(dx * dx + dy * dy + dz * dz);
            if !dist.is_finite() || dist > max_radius {
                return;
            }
            let is_closer = match best {
                None => true,
                Some((best_dist, best_h)) => {
                    dist < best_dist
                        || (dist == best_dist
                            && self.snapshot.world.entity_id(handle).unwrap_or("")
                                < self.snapshot.world.entity_id(best_h).unwrap_or(""))
                }
            };
            if is_closer {
                best = Some((dist, handle));
            }
        };
        if let Some(spatial) = self.snapshot.spatial_index {
            spatial.for_each_in_radius(origin, max_radius, consider);
        } else {
            for (handle, t) in self.snapshot.world.iter_handles::<Transform>() {
                consider(handle, t.translation);
            }
        }
        best.map(|(_, h)| h)
    }

    fn find_nearest_with_component_handle(
        &self,
        kind: &str,
        max_dist: Option<f64>,
    ) -> Option<EntityHandle> {
        if kind.is_empty() {
            return None;
        }
        if let Some(limit) = max_dist
            && (!limit.is_finite() || limit < 0.0)
        {
            return None;
        }
        let origin = self.get_pos();
        self.read_footprint
            .borrow_mut()
            .spatial_queries
            .push(SpatialQueryFootprint {
                center: origin,
                radius: max_dist.unwrap_or(f64::INFINITY),
                filter: SpatialQueryFilter::Component(kind.to_owned()),
            });
        let [ox, oy, oz] = origin;
        let mut best: Option<(f64, EntityHandle)> = None;
        let mut consider = |handle: EntityHandle, pos: [f32; 3]| {
            if handle == self.entity_handle {
                return;
            }
            let dx = f64::from(pos[0]) - ox;
            let dy = f64::from(pos[1]) - oy;
            let dz = f64::from(pos[2]) - oz;
            if let Some(limit) = max_dist
                && (dx.abs() > limit || dy.abs() > limit || dz.abs() > limit)
            {
                return;
            }
            let Some(id) = self.snapshot.world.entity_id(handle) else {
                return;
            };
            if !self.snapshot.world.has_component_named(id, kind)
                || !self.is_handle_active_fast(handle)
            {
                return;
            }
            let dist = libm::sqrt(dx * dx + dy * dy + dz * dz);
            if !dist.is_finite() || max_dist.is_some_and(|limit| dist > limit) {
                return;
            }
            let is_closer = match best {
                None => true,
                Some((best_dist, best_h)) => {
                    dist < best_dist
                        || (dist == best_dist
                            && id < self.snapshot.world.entity_id(best_h).unwrap_or(""))
                }
            };
            if is_closer {
                best = Some((dist, handle));
            }
        };
        if let Some(spatial) = self.snapshot.spatial_index {
            if let Some(limit) = max_dist {
                spatial.for_each_in_radius(origin, limit, consider);
            } else {
                spatial.for_each_all(consider);
            }
        } else {
            for (handle, t) in self.snapshot.world.iter_handles::<Transform>() {
                consider(handle, t.translation);
            }
        }
        best.map(|(_, h)| h)
    }

    fn find_entity_in_radius_handle(
        &self,
        center: [f64; 3],
        radius: f64,
        index: usize,
    ) -> Option<EntityHandle> {
        if !radius.is_finite() || radius < 0.0 {
            return None;
        }
        self.read_footprint
            .borrow_mut()
            .spatial_queries
            .push(SpatialQueryFootprint {
                center,
                radius,
                filter: SpatialQueryFilter::Any,
            });
        let mut matches = self.radius_matches.borrow_mut();
        matches.clear();
        let mut consider = |handle: EntityHandle, pos: [f32; 3]| {
            if handle == self.entity_handle {
                return;
            }
            let dx = f64::from(pos[0]) - center[0];
            if dx.abs() > radius {
                return;
            }
            let dy = f64::from(pos[1]) - center[1];
            if dy.abs() > radius {
                return;
            }
            let dz = f64::from(pos[2]) - center[2];
            if dz.abs() > radius {
                return;
            }
            if !self.is_handle_active_fast(handle) {
                return;
            }
            let dist = libm::sqrt(dx * dx + dy * dy + dz * dz);
            if dist.is_finite() && dist <= radius && self.snapshot.world.entity_id(handle).is_some()
            {
                matches.push((dist, handle));
            }
        };
        if let Some(spatial) = self.snapshot.spatial_index {
            spatial.for_each_in_radius(center, radius, consider);
        } else {
            for (handle, t) in self.snapshot.world.iter_handles::<Transform>() {
                consider(handle, t.translation);
            }
        }
        matches.sort_by(|(da, ha), (db, hb)| {
            da.total_cmp(db).then_with(|| {
                self.snapshot
                    .world
                    .entity_id(*ha)
                    .unwrap_or("")
                    .cmp(self.snapshot.world.entity_id(*hb).unwrap_or(""))
            })
        });
        matches.get(index).map(|(_, h)| *h)
    }

    fn find_entity_by_label_handle(&self, label: &str) -> Option<EntityHandle> {
        if label.is_empty() {
            return None;
        }
        if let Some(idx) = self.snapshot.label_index {
            return idx.get_built(self.snapshot.world, label);
        }
        self.snapshot
            .world
            .handles()
            .iter()
            .copied()
            .find(|&h| self.snapshot.world.label_by_handle(h) == Some(label))
    }
}

/// Apply a `GameAddDelta` onto a current `HostValueTag` using exact deterministic arithmetic,
/// returning `None` on type mismatch, integer overflow, or non-finite/out-of-wire float.
#[inline]
pub(super) fn apply_game_add_tag(
    current: HostValueTag,
    delta: GameAddDelta,
) -> Option<HostValueTag> {
    match (current, delta) {
        (HostValueTag::Null, GameAddDelta::Int(d)) => (-MAX_SAFE_INT..=MAX_SAFE_INT)
            .contains(&d)
            .then_some(HostValueTag::Int(d)),
        (HostValueTag::Null, GameAddDelta::Float(d)) => {
            is_finite_wire_f64(d).then_some(HostValueTag::Float(canonical_f64(d)))
        }
        (HostValueTag::Int(c), GameAddDelta::Int(d)) => c
            .checked_add(d)
            .filter(|v| (-MAX_SAFE_INT..=MAX_SAFE_INT).contains(v))
            .map(HostValueTag::Int),
        (HostValueTag::Int(c), GameAddDelta::Float(d)) => {
            let v = (c as f64) + d;
            is_finite_wire_f64(v).then_some(HostValueTag::Float(canonical_f64(v)))
        }
        (HostValueTag::Float(c), GameAddDelta::Int(d)) => {
            let v = c + (d as f64);
            is_finite_wire_f64(v).then_some(HostValueTag::Float(canonical_f64(v)))
        }
        (HostValueTag::Float(c), GameAddDelta::Float(d)) => {
            let v = c + d;
            is_finite_wire_f64(v).then_some(HostValueTag::Float(canonical_f64(v)))
        }
        _ => None,
    }
}

impl ScriptHost for ParallelScriptHost<'_> {
    fn entity_id(&self) -> &str {
        self.entity_id
    }

    fn tick(&self) -> u64 {
        self.snapshot.tick.tick
    }

    fn dt(&self) -> f64 {
        f64::from(self.snapshot.tick.dt)
    }

    #[inline]
    fn get_pos(&self) -> [f64; 3] {
        self.output
            .cached_transform
            .as_ref()
            .map(|t| {
                [
                    canonical_f64(f64::from(t.translation[0])),
                    canonical_f64(f64::from(t.translation[1])),
                    canonical_f64(f64::from(t.translation[2])),
                ]
            })
            .unwrap_or([0.0, 0.0, 0.0])
    }

    fn set_pos(&mut self, pos: [f64; 3]) -> Result<(), String> {
        if !pos
            .iter()
            .all(|v| v.is_finite() && v.abs() <= MAX_SCRIPT_POSITION_ABS)
        {
            return Err(format!(
                "set_pos coordinates must be finite within +/-{MAX_SCRIPT_POSITION_ABS}"
            ));
        }
        let next = [
            canonical_f32(pos[0] as f32),
            canonical_f32(pos[1] as f32),
            canonical_f32(pos[2] as f32),
        ];
        let Some(transform) = self.output.cached_transform.as_mut() else {
            return Err(format!(
                "set_pos requires {} on entity {}",
                engine_model::TRANSFORM,
                self.entity_id
            ));
        };
        if transform.translation.map(f32::to_bits) == next.map(f32::to_bits) {
            return Ok(());
        }
        transform.translation = next;
        self.output.transform_dirty = true;
        self.output.translation_dirty = true;
        Ok(())
    }

    fn translate(&mut self, delta: [f64; 3]) -> Result<(), String> {
        if !delta
            .iter()
            .all(|v| v.is_finite() && v.abs() <= MAX_SCRIPT_POSITION_ABS)
        {
            return Err(format!(
                "translate delta must be finite within +/-{MAX_SCRIPT_POSITION_ABS}"
            ));
        }
        let Some(transform) = self.output.cached_transform.as_mut() else {
            return Err(format!(
                "translate requires {} on entity {}",
                engine_model::TRANSFORM,
                self.entity_id
            ));
        };
        let mut next = [0.0_f32; 3];
        for ((dst, cur), d) in next.iter_mut().zip(transform.translation).zip(delta) {
            let val = f64::from(cur) + d;
            if !val.is_finite() || val.abs() > MAX_SCRIPT_POSITION_ABS {
                return Err(format!(
                    "translate produced out-of-bounds transform (limit +/-{MAX_SCRIPT_POSITION_ABS})"
                ));
            }
            *dst = canonical_f32(val as f32);
        }
        if transform.translation.map(f32::to_bits) == next.map(f32::to_bits) {
            return Ok(());
        }
        transform.translation = next;
        self.output.transform_dirty = true;
        self.output.translation_dirty = true;
        Ok(())
    }

    fn get_entity_pos(&self, id: &str) -> Option<[f64; 3]> {
        if id == self.entity_id {
            return self.output.cached_transform.as_ref().map(|t| {
                [
                    canonical_f64(f64::from(t.translation[0])),
                    canonical_f64(f64::from(t.translation[1])),
                    canonical_f64(f64::from(t.translation[2])),
                ]
            });
        }
        let handle = self.snapshot.world.entity_handle(id)?;
        self.read_footprint
            .borrow_mut()
            .record_transform_handle(handle);
        self.snapshot
            .world
            .get_by_handle::<Transform>(handle)
            .map(|t| {
                [
                    canonical_f64(f64::from(t.translation[0])),
                    canonical_f64(f64::from(t.translation[1])),
                    canonical_f64(f64::from(t.translation[2])),
                ]
            })
    }

    fn set_entity_pos(&mut self, _id: &str, _pos: [f64; 3]) -> Result<bool, String> {
        Err("set_entity_pos is not allowed on ParallelScriptHost".into())
    }

    fn find_nearest_entity(&self, name_prefix: &str, max_radius: f64) -> Option<String> {
        self.find_nearest_entity_handle(name_prefix, max_radius)
            .and_then(|h| self.snapshot.world.entity_id(h).map(str::to_owned))
    }

    fn copy_nearest_entity(&self, name_prefix: &str, max_radius: f64, out: &mut String) -> bool {
        if let Some(id) = self
            .find_nearest_entity_handle(name_prefix, max_radius)
            .and_then(|h| self.snapshot.world.entity_id(h))
        {
            out.push_str(id);
            true
        } else {
            false
        }
    }

    fn entity_count(&self) -> usize {
        self.snapshot.world.iter_handles::<Transform>().count()
    }

    fn count_entities_in_radius(&self, center: [f64; 3], radius: f64) -> usize {
        if !radius.is_finite() || radius < 0.0 {
            return 0;
        }
        self.read_footprint
            .borrow_mut()
            .spatial_queries
            .push(SpatialQueryFootprint {
                center,
                radius,
                filter: SpatialQueryFilter::Any,
            });
        let mut count = 0usize;
        let mut consider = |handle: EntityHandle, pos: [f32; 3]| {
            if handle == self.entity_handle {
                return;
            }
            let dx = f64::from(pos[0]) - center[0];
            if dx.abs() > radius {
                return;
            }
            let dy = f64::from(pos[1]) - center[1];
            if dy.abs() > radius {
                return;
            }
            let dz = f64::from(pos[2]) - center[2];
            if dz.abs() > radius {
                return;
            }
            if !self.is_handle_active_fast(handle) {
                return;
            }
            let dist = libm::sqrt(dx * dx + dy * dy + dz * dz);
            if dist.is_finite() && dist <= radius {
                count += 1;
            }
        };
        if let Some(spatial) = self.snapshot.spatial_index {
            spatial.for_each_in_radius(center, radius, consider);
        } else {
            for (handle, t) in self.snapshot.world.iter_handles::<Transform>() {
                consider(handle, t.translation);
            }
        }
        count
    }

    fn find_entity_in_radius(&self, center: [f64; 3], radius: f64, index: usize) -> Option<String> {
        self.find_entity_in_radius_handle(center, radius, index)
            .and_then(|h| self.snapshot.world.entity_id(h).map(str::to_owned))
    }

    fn copy_entity_in_radius(
        &self,
        center: [f64; 3],
        radius: f64,
        index: usize,
        out: &mut String,
    ) -> bool {
        if let Some(id) = self
            .find_entity_in_radius_handle(center, radius, index)
            .and_then(|h| self.snapshot.world.entity_id(h))
        {
            out.push_str(id);
            true
        } else {
            false
        }
    }

    fn find_entity_by_label(&self, label: &str) -> Option<String> {
        self.find_entity_by_label_handle(label)
            .and_then(|h| self.snapshot.world.entity_id(h).map(str::to_owned))
    }

    fn copy_entity_by_label(&self, label: &str, out: &mut String) -> bool {
        if let Some(id) = self
            .find_entity_by_label_handle(label)
            .and_then(|h| self.snapshot.world.entity_id(h))
        {
            out.push_str(id);
            true
        } else {
            false
        }
    }

    fn get_label(&self, entity_id: &str) -> Option<String> {
        let handle = self.resolve_handle(entity_id)?;
        self.snapshot
            .world
            .label_by_handle(handle)
            .filter(|label| !label.is_empty())
            .map(str::to_owned)
    }

    fn copy_label(&self, entity_id: &str, out: &mut String) -> bool {
        if let Some(label) = self
            .resolve_handle(entity_id)
            .and_then(|h| self.snapshot.world.label_by_handle(h))
            .filter(|label| !label.is_empty())
        {
            out.push_str(label);
            true
        } else {
            false
        }
    }

    fn get_parent(&self, entity_id: &str) -> Option<String> {
        let handle = self.resolve_handle(entity_id)?;
        self.snapshot
            .world
            .parent_by_handle(handle)
            .map(str::to_owned)
    }

    fn copy_parent(&self, entity_id: &str, out: &mut String) -> bool {
        if let Some(parent) = self
            .resolve_handle(entity_id)
            .and_then(|h| self.snapshot.world.parent_by_handle(h))
        {
            out.push_str(parent);
            true
        } else {
            false
        }
    }

    fn get_children_count(&self, entity_id: &str) -> usize {
        if self.resolve_handle(entity_id).is_none() {
            return 0;
        }
        self.snapshot.world.children(entity_id).len()
    }

    fn has_component(&self, entity_id: &str, kind: &str) -> bool {
        if entity_id.is_empty() || kind.is_empty() {
            return false;
        }
        self.snapshot.world.has_component_named(entity_id, kind)
    }

    fn count_entities_with_component(&self, kind: &str) -> usize {
        if kind.is_empty() {
            return 0;
        }
        let mut count = 0usize;
        for &handle in self.snapshot.world.handles() {
            let Some(id) = self.snapshot.world.entity_id(handle) else {
                continue;
            };
            if !self.is_handle_active_fast(handle) {
                continue;
            }
            if self.snapshot.world.has_component_named(id, kind) {
                count += 1;
            }
        }
        count
    }

    fn find_nearest_with_component(&self, kind: &str, max_dist: Option<f64>) -> Option<String> {
        self.find_nearest_with_component_handle(kind, max_dist)
            .and_then(|h| self.snapshot.world.entity_id(h).map(str::to_owned))
    }

    fn copy_nearest_with_component(
        &self,
        kind: &str,
        max_dist: Option<f64>,
        out: &mut String,
    ) -> bool {
        if let Some(id) = self
            .find_nearest_with_component_handle(kind, max_dist)
            .and_then(|h| self.snapshot.world.entity_id(h))
        {
            out.push_str(id);
            true
        } else {
            false
        }
    }

    fn get_entity_rotation(&self, entity_id: &str) -> Option<f64> {
        if entity_id == self.entity_id {
            return self.output.cached_transform.as_ref().map(transform_yaw);
        }
        let handle = self.snapshot.world.entity_handle(entity_id)?;
        self.read_footprint
            .borrow_mut()
            .record_transform_handle(handle);
        self.snapshot
            .world
            .get_by_handle::<Transform>(handle)
            .map(transform_yaw)
    }

    fn get_entity_scale(&self, entity_id: &str) -> Option<[f64; 3]> {
        if entity_id == self.entity_id {
            return self.output.cached_transform.as_ref().map(transform_scale);
        }
        let handle = self.snapshot.world.entity_handle(entity_id)?;
        self.read_footprint
            .borrow_mut()
            .record_transform_handle(handle);
        self.snapshot
            .world
            .get_by_handle::<Transform>(handle)
            .map(transform_scale)
    }

    fn is_active(&self, entity_id: &str) -> bool {
        let Some(handle) = self.resolve_handle(entity_id) else {
            return false;
        };
        self.is_handle_active_fast(handle)
    }

    #[inline]
    fn get_rotation(&self) -> f64 {
        self.output
            .cached_transform
            .as_ref()
            .map(transform_yaw)
            .unwrap_or(0.0)
    }

    fn set_rotation(&mut self, yaw_rad: f64) -> Result<(), String> {
        if !yaw_rad.is_finite() {
            return Err("set_rotation yaw must be finite".into());
        }
        let half = yaw_rad * 0.5;
        let next = [
            0.0,
            canonical_f32(libm::sin(half) as f32),
            0.0,
            canonical_f32(libm::cos(half) as f32),
        ];
        let Some(transform) = self.output.cached_transform.as_mut() else {
            return Err(format!(
                "set_rotation requires {} on entity {}",
                engine_model::TRANSFORM,
                self.entity_id
            ));
        };
        if transform.rotation.map(f32::to_bits) == next.map(f32::to_bits) {
            return Ok(());
        }
        transform.rotation = next;
        self.output.transform_dirty = true;
        Ok(())
    }

    fn set_rotation_euler(&mut self, rx: f64, ry: f64, rz: f64) -> Result<(), String> {
        if !rx.is_finite() || !ry.is_finite() || !rz.is_finite() {
            return Err("set_rotation_euler angles must be finite".into());
        }
        if self.output.cached_transform.is_none() {
            return Err(format!(
                "set_rotation_euler requires {} on entity {}",
                engine_model::TRANSFORM,
                self.entity_id
            ));
        }
        let (sx, cx) = (libm::sin(rx * 0.5), libm::cos(rx * 0.5));
        let (sy, cy) = (libm::sin(ry * 0.5), libm::cos(ry * 0.5));
        let (sz, cz) = (libm::sin(rz * 0.5), libm::cos(rz * 0.5));
        let qx = sx * cy * cz - cx * sy * sz;
        let qy = cx * sy * cz + sx * cy * sz;
        let qz = cx * cy * sz - sx * sy * cz;
        let qw = cx * cy * cz + sx * sy * sz;
        let norm = libm::sqrt(qx * qx + qy * qy + qz * qz + qw * qw);
        if norm == 0.0 || !norm.is_finite() {
            return Err("set_rotation_euler produced degenerate quaternion".into());
        }
        let next = [
            canonical_f32((qx / norm) as f32),
            canonical_f32((qy / norm) as f32),
            canonical_f32((qz / norm) as f32),
            canonical_f32((qw / norm) as f32),
        ];
        if let Some(transform) = self.output.cached_transform.as_mut() {
            transform.rotation = next;
            self.output.transform_dirty = true;
        }
        Ok(())
    }

    fn look_at(&mut self, target: [f64; 3]) -> Result<(), String> {
        if !target
            .iter()
            .all(|v| v.is_finite() && v.abs() <= MAX_SCRIPT_POSITION_ABS)
        {
            return Err(format!(
                "look_at target coordinates must be finite within +/-{MAX_SCRIPT_POSITION_ABS}"
            ));
        }
        let translation = self
            .output
            .cached_transform
            .as_ref()
            .ok_or_else(|| {
                format!(
                    "look_at requires {} on entity {}",
                    engine_model::TRANSFORM,
                    self.entity_id
                )
            })?
            .translation;
        let dx = target[0] - f64::from(translation[0]);
        let dy = target[1] - f64::from(translation[1]);
        let dz = target[2] - f64::from(translation[2]);
        let dist_sq = dx * dx + dy * dy + dz * dz;
        if !dist_sq.is_finite() || dist_sq < 1e-12 {
            return Ok(());
        }
        let inv_dist = 1.0 / libm::sqrt(dist_sq);
        let fwd = [dx * inv_dist, dy * inv_dist, dz * inv_dist];
        let z_axis = [-fwd[0], -fwd[1], -fwd[2]];
        let up_ref = if libm::fabs(fwd[1]) > 0.9999 {
            [0.0, 0.0, 1.0]
        } else {
            [0.0, 1.0, 0.0]
        };
        let rx = up_ref[1] * z_axis[2] - up_ref[2] * z_axis[1];
        let ry = up_ref[2] * z_axis[0] - up_ref[0] * z_axis[2];
        let rz = up_ref[0] * z_axis[1] - up_ref[1] * z_axis[0];
        let r_len = libm::sqrt(rx * rx + ry * ry + rz * rz);
        if !r_len.is_finite() || r_len < 1e-12 {
            return Ok(());
        }
        let x_axis = [rx / r_len, ry / r_len, rz / r_len];
        let y_axis = [
            z_axis[1] * x_axis[2] - z_axis[2] * x_axis[1],
            z_axis[2] * x_axis[0] - z_axis[0] * x_axis[2],
            z_axis[0] * x_axis[1] - z_axis[1] * x_axis[0],
        ];
        let (m00, m10, m20) = (x_axis[0], x_axis[1], x_axis[2]);
        let (m01, m11, m21) = (y_axis[0], y_axis[1], y_axis[2]);
        let (m02, m12, m22) = (z_axis[0], z_axis[1], z_axis[2]);
        let trace = m00 + m11 + m22;
        let (qx, qy, qz, qw) = if trace > 0.0 {
            let s = 2.0 * libm::sqrt(trace + 1.0);
            ((m21 - m12) / s, (m02 - m20) / s, (m10 - m01) / s, 0.25 * s)
        } else if m00 > m11 && m00 > m22 {
            let s = 2.0 * libm::sqrt(1.0 + m00 - m11 - m22);
            (0.25 * s, (m01 + m10) / s, (m02 + m20) / s, (m21 - m12) / s)
        } else if m11 > m22 {
            let s = 2.0 * libm::sqrt(1.0 + m11 - m00 - m22);
            ((m01 + m10) / s, 0.25 * s, (m12 + m21) / s, (m02 - m20) / s)
        } else {
            let s = 2.0 * libm::sqrt(1.0 + m22 - m00 - m11);
            ((m02 + m20) / s, (m12 + m21) / s, 0.25 * s, (m10 - m01) / s)
        };
        let norm = libm::sqrt(qx * qx + qy * qy + qz * qz + qw * qw);
        if !norm.is_finite() || norm < 1e-12 {
            return Ok(());
        }
        let next = [
            canonical_f32((qx / norm) as f32),
            canonical_f32((qy / norm) as f32),
            canonical_f32((qz / norm) as f32),
            canonical_f32((qw / norm) as f32),
        ];
        if let Some(transform) = self.output.cached_transform.as_mut() {
            transform.rotation = next;
            self.output.transform_dirty = true;
        }
        Ok(())
    }

    #[inline]
    fn get_scale(&self) -> [f64; 3] {
        self.output
            .cached_transform
            .as_ref()
            .map(transform_scale)
            .unwrap_or([1.0, 1.0, 1.0])
    }

    fn set_scale(&mut self, scale: [f64; 3]) -> Result<(), String> {
        if !scale
            .iter()
            .all(|v| v.is_finite() && (MIN_SCRIPT_SCALE..=MAX_SCRIPT_SCALE).contains(v))
        {
            return Err(format!(
                "set_scale components must be finite within {MIN_SCRIPT_SCALE}..={MAX_SCRIPT_SCALE}"
            ));
        }
        let next = [
            canonical_f32(scale[0] as f32),
            canonical_f32(scale[1] as f32),
            canonical_f32(scale[2] as f32),
        ];
        let Some(transform) = self.output.cached_transform.as_mut() else {
            return Err(format!(
                "set_scale requires {} on entity {}",
                engine_model::TRANSFORM,
                self.entity_id
            ));
        };
        if transform.scale.map(f32::to_bits) == next.map(f32::to_bits) {
            return Ok(());
        }
        transform.scale = next;
        self.output.transform_dirty = true;
        Ok(())
    }

    fn get_var(&self, key: &str) -> Option<ScriptValue> {
        if let Some(pos) = self.find_local_var_by_name(key) {
            let w = &self.output.var_writes[pos];
            return Some(w.value.to_script(w.str_val.as_str()));
        }
        if let Some(bucket) = self.initial_bucket {
            let var_id = self.snapshot.interner.get(key)?;
            return bucket.get_by_id(var_id);
        }
        self.initial_row
            .and_then(|r| r.find_name(key).map(|p| r.var_vals[p].clone()))
    }

    fn set_var(&mut self, key: &str, value: ScriptValue) -> Result<(), String> {
        if let Some(var_id) = self.snapshot.interner.get(key) {
            let idx = var_id as usize;
            if !self.snapshot.interner.valid_names[idx] {
                return Err(format!("Invalid entity variable name '{key}'"));
            }
            let value = value.canonicalize();
            validate_script_value(&value)?;
            let mut str_val = String::new();
            let dv = DenseVal::load_from_script(&value, &mut str_val);
            if let Some(pos) = self.find_local_var_by_id(var_id) {
                self.output.var_writes[pos].value = dv;
                self.output.var_writes[pos].str_val = str_val;
                return Ok(());
            }
            let same = match dv {
                DenseVal::Str => self.initial_var_matches_str(var_id, &str_val),
                other => self.initial_var_matches_scalar(var_id, other),
            };
            if same {
                return Ok(());
            }
            let existed = self.initial_has_var(key, Some(var_id));
            if !existed {
                self.check_new_var_capacity()?;
                self.added_var_count += 1;
            }
            self.output.var_writes.push(VarWrite {
                key: VarWriteKey::Interned(var_id),
                value: dv,
                str_val,
            });
            return Ok(());
        }
        if !is_valid_script_name(key) {
            return Err(format!("Invalid entity variable name '{key}'"));
        }
        let value = value.canonicalize();
        validate_script_value(&value)?;
        let mut str_val = String::new();
        let dv = DenseVal::load_from_script(&value, &mut str_val);
        if let Some(pos) = self.find_local_var_by_name(key) {
            self.output.var_writes[pos].value = dv;
            self.output.var_writes[pos].str_val = str_val;
            return Ok(());
        }
        let existed = self.initial_has_var(key, None);
        if !existed {
            self.check_new_var_capacity()?;
            self.added_var_count += 1;
        }
        self.output.var_writes.push(VarWrite {
            key: VarWriteKey::Dynamic(key.to_owned()),
            value: dv,
            str_val,
        });
        Ok(())
    }

    fn get_var_lit(&mut self, lit_idx: u16, key: &str) -> Option<ScriptValue> {
        if let Some(&var_id) = self.lit_var_ids.get(lit_idx as usize)
            && var_id != INVALID_VAR_ID
        {
            if let Some(pos) = self.find_local_var_by_id(var_id) {
                let w = &self.output.var_writes[pos];
                return Some(w.value.to_script(w.str_val.as_str()));
            }
            if let Some(bucket) = self.initial_bucket {
                return bucket.get_by_id(var_id);
            }
            return self
                .initial_row
                .and_then(|r| r.find_name(key).map(|p| r.var_vals[p].clone()));
        }
        self.get_var(key)
    }

    fn set_var_lit(&mut self, lit_idx: u16, key: &str, value: ScriptValue) -> Result<(), String> {
        if let Some(&var_id) = self.lit_var_ids.get(lit_idx as usize)
            && var_id != INVALID_VAR_ID
        {
            let value = value.canonicalize();
            validate_script_value(&value)?;
            let mut str_val = String::new();
            let dv = DenseVal::load_from_script(&value, &mut str_val);
            if matches!(dv, DenseVal::Str) {
                return self.set_var_interned_str(var_id, &str_val);
            }
            let tag = match dv {
                DenseVal::Empty | DenseVal::Null => HostValueTag::Null,
                DenseVal::Bool(b) => HostValueTag::Bool(b),
                DenseVal::Int(i) => HostValueTag::Int(i),
                DenseVal::Float(f) => HostValueTag::Float(f),
                DenseVal::Vec2(v) => HostValueTag::Vec2(v),
                DenseVal::Vec3(v) => HostValueTag::Vec3(v),
                DenseVal::Str => unreachable!(),
            };
            return self.set_var_interned_tag(var_id, tag);
        }
        self.set_var(key, value)
    }

    #[inline]
    fn read_var_lit_fast(
        &mut self,
        lit_idx: u16,
        key: &str,
        out_str: &mut String,
    ) -> Option<HostValueTag> {
        if let Some(&var_id) = self.lit_var_ids.get(lit_idx as usize)
            && var_id != INVALID_VAR_ID
        {
            if let Some(pos) = self.find_local_var_by_id(var_id) {
                let w = &self.output.var_writes[pos];
                return w.value.read_into(w.str_val.as_str(), out_str);
            }
            return self.read_initial_var_by_id(var_id, out_str);
        }
        self.get_var(key)
            .map(|v| HostValueTag::from_script_into(v, out_str))
    }

    #[inline]
    fn set_var_lit_tag(
        &mut self,
        lit_idx: u16,
        key: &str,
        tag: HostValueTag,
    ) -> Result<(), String> {
        if let Some(&var_id) = self.lit_var_ids.get(lit_idx as usize)
            && var_id != INVALID_VAR_ID
        {
            return self.set_var_interned_tag(var_id, tag);
        }
        self.set_var(key, tag.into_script())
    }

    fn set_var_lit_str(&mut self, lit_idx: u16, key: &str, val: &str) -> Result<(), String> {
        if let Some(&var_id) = self.lit_var_ids.get(lit_idx as usize)
            && var_id != INVALID_VAR_ID
        {
            return self.set_var_interned_str(var_id, val);
        }
        self.set_var(key, ScriptValue::Str(val.to_owned()))
    }

    fn get_global(&self, key: &str) -> Option<ScriptValue> {
        if key.starts_with("__cd:") {
            self.read_footprint.borrow_mut().read_cd_global = true;
            if self.snapshot.dense_globals.loaded
                && let Some(rest) = key.strip_prefix("__cd:")
                && let Some((uuid, cd_name)) = rest.split_once(':')
                && let Some(handle) = self.snapshot.world.entity_handle(uuid)
            {
                if handle == self.entity_handle {
                    for w in &self.output.cooldown_writes {
                        let matched = match &w.key {
                            CooldownWriteKey::Interned(id) => {
                                self.snapshot.interner.names[*id as usize].as_ref() == cd_name
                            }
                            CooldownWriteKey::Dynamic(name) => name.as_str() == cd_name,
                        };
                        if matched {
                            return Some(ScriptValue::Int(w.last_tick));
                        }
                    }
                }
                if let Some(cd_id) = self.snapshot.interner.get(cd_name)
                    && let Some(last) = self
                        .snapshot
                        .dense_globals
                        .cooldown_last_tick(handle, cd_id)
                {
                    return Some(ScriptValue::Int(last));
                }
            }
            return self.snapshot.state.globals.get(key).cloned();
        }
        let var_id = self.snapshot.interner.get(key);
        if let Some(id) = var_id {
            self.read_footprint.borrow_mut().record_global_id(id);
        } else {
            self.read_footprint.borrow_mut().record_dynamic_global(key);
        }
        if let Some(local_tag) = self.local_game_add_value(var_id, key) {
            return Some(local_tag.into_script());
        }
        if !self.snapshot.dense_globals.loaded {
            return self.snapshot.state.globals.get(key).cloned();
        }
        var_id.and_then(|id| self.snapshot.dense_globals.get_by_id(id))
    }

    fn set_global(&mut self, _key: &str, _value: ScriptValue) -> Result<(), String> {
        Err("set_global is not allowed on ParallelScriptHost".into())
    }

    fn get_global_lit(&mut self, lit_idx: u16, key: &str) -> Option<ScriptValue> {
        if self.snapshot.dense_globals.loaded
            && let Some(&var_id) = self.lit_var_ids.get(lit_idx as usize)
            && var_id != INVALID_VAR_ID
            && !self.snapshot.interner.is_cd_prefix[var_id as usize]
        {
            self.read_footprint.borrow_mut().record_global_id(var_id);
            if let Some(local_tag) = self.local_game_add_value(Some(var_id), key) {
                return Some(local_tag.into_script());
            }
            return self.snapshot.dense_globals.get_by_id(var_id);
        }
        self.get_global(key)
    }

    fn read_global_lit_fast(
        &mut self,
        lit_idx: u16,
        key: &str,
        out_str: &mut String,
    ) -> Option<HostValueTag> {
        if self.snapshot.dense_globals.loaded
            && let Some(&var_id) = self.lit_var_ids.get(lit_idx as usize)
            && var_id != INVALID_VAR_ID
            && !self.snapshot.interner.is_cd_prefix[var_id as usize]
        {
            self.read_footprint.borrow_mut().record_global_id(var_id);
            if let Some(local_tag) = self.local_game_add_value(Some(var_id), key) {
                return Some(local_tag);
            }
            return self.snapshot.dense_globals.read_by_id_into(var_id, out_str);
        }
        self.get_global(key)
            .map(|v| HostValueTag::from_script_into(v, out_str))
    }

    fn get_var_or_lit(&mut self, lit_idx: u16, key: &str) -> Option<ScriptValue> {
        self.get_global_lit(lit_idx, key)
            .or_else(|| self.get_var_lit(lit_idx, key))
    }

    fn read_var_or_lit_fast(
        &mut self,
        lit_idx: u16,
        key: &str,
        out_str: &mut String,
    ) -> Option<HostValueTag> {
        if let Some(tag) = self.read_global_lit_fast(lit_idx, key, out_str) {
            return Some(tag);
        }
        self.read_var_lit_fast(lit_idx, key, out_str)
    }

    fn cooldown_ready_fast(
        &mut self,
        lit_idx: Option<u16>,
        cd_name: &str,
        interval: u64,
    ) -> Result<Option<bool>, String> {
        let cd_id = lit_idx
            .and_then(|idx| self.lit_var_ids.get(idx as usize).copied())
            .filter(|&id| id != INVALID_VAR_ID)
            .or_else(|| self.snapshot.interner.get(cd_name));

        // Check local buffered cooldown writes for this entity first.
        if let Some(pos) = self
            .output
            .cooldown_writes
            .iter()
            .position(|w| match &w.key {
                CooldownWriteKey::Interned(id) => cd_id == Some(*id),
                CooldownWriteKey::Dynamic(name) => name.as_str() == cd_name,
            })
        {
            let last = self.output.cooldown_writes[pos].last_tick;
            if self.snapshot.tick.tick.saturating_sub(last as u64) >= interval {
                self.output.cooldown_writes[pos].last_tick = self.snapshot.tick.tick as i64;
                return Ok(Some(true));
            }
            return Ok(Some(false));
        }

        // Check existing cooldown in `dense_globals`.
        let existing_last = if let Some(id) = cd_id {
            self.snapshot
                .dense_globals
                .cooldown_last_tick(self.entity_handle, id)
        } else {
            None
        };
        if let Some(last) = existing_last {
            if self.snapshot.tick.tick.saturating_sub(last as u64) >= interval {
                let key = match cd_id {
                    Some(id) => CooldownWriteKey::Interned(id),
                    None => CooldownWriteKey::Dynamic(cd_name.to_owned()),
                };
                self.output.cooldown_writes.push(CooldownWrite {
                    key,
                    last_tick: self.snapshot.tick.tick as i64,
                    is_new_key: false,
                });
                return Ok(Some(true));
            }
            return Ok(Some(false));
        }

        // First trigger -> new global key.
        if self.snapshot.dense_globals.total_count + self.added_global_count >= MAX_SCRIPT_GLOBALS {
            return Err(format!(
                "ScriptState globals capacity ({MAX_SCRIPT_GLOBALS}) exceeded"
            ));
        }
        self.added_global_count += 1;
        let key = match cd_id {
            Some(id) => CooldownWriteKey::Interned(id),
            None => CooldownWriteKey::Dynamic(cd_name.to_owned()),
        };
        self.output.cooldown_writes.push(CooldownWrite {
            key,
            last_tick: self.snapshot.tick.tick as i64,
            is_new_key: true,
        });
        Ok(Some(true))
    }

    fn game_add_fast(
        &mut self,
        lit_idx: Option<u16>,
        key: &str,
        delta: HostValueTag,
        result_observed: bool,
    ) -> Result<Option<HostValueTag>, String> {
        if key.starts_with("__cd:") {
            // Rare cooldown-key mutation via `game_add` -> mark conflict and fall back.
            self.read_footprint.borrow_mut().read_cd_global = true;
            return Ok(None);
        }
        let delta_val = match delta {
            HostValueTag::Int(d) => GameAddDelta::Int(d),
            HostValueTag::Float(d) => GameAddDelta::Float(d),
            _ => return Ok(None),
        };
        if !is_valid_global_key(key) {
            return Err(format!("Invalid global variable name '{key}'"));
        }
        let var_id = lit_idx
            .and_then(|idx| self.lit_var_ids.get(idx as usize).copied())
            .filter(|&id| id != INVALID_VAR_ID)
            .or_else(|| self.snapshot.interner.get(key));

        let snapshot_existing = self.read_snapshot_global_numeric(var_id, key);
        let existed_before = snapshot_existing.is_some()
            || self.output.game_add_deltas.iter().any(|w| match &w.key {
                VarWriteKey::Interned(id) => var_id == Some(*id),
                VarWriteKey::Dynamic(name) => name.as_str() == key,
            });
        let current = self
            .local_game_add_value(var_id, key)
            .or(snapshot_existing)
            .unwrap_or(HostValueTag::Int(0));

        // Validate exact arithmetic (falls back to evaluator on type error / overflow / NaN).
        let Some(next_tag) = apply_game_add_tag(current, delta_val) else {
            return Ok(None);
        };

        if !existed_before {
            if self.snapshot.dense_globals.total_count + self.added_global_count
                >= MAX_SCRIPT_GLOBALS
            {
                return Err(format!(
                    "ScriptState globals capacity ({MAX_SCRIPT_GLOBALS}) exceeded"
                ));
            }
            self.added_global_count += 1;
        }

        if result_observed {
            if let Some(id) = var_id {
                self.read_footprint.borrow_mut().record_global_id(id);
            } else {
                self.read_footprint.borrow_mut().record_dynamic_global(key);
            }
        }

        let write_key = match var_id {
            Some(id) => VarWriteKey::Interned(id),
            None => VarWriteKey::Dynamic(key.to_owned()),
        };
        self.output.game_add_deltas.push(GameAddWrite {
            key: write_key,
            delta: delta_val,
            is_new_key: !existed_before,
        });
        Ok(Some(next_tag))
    }

    fn get_param(&self, key: &str) -> Option<ScriptValue> {
        self.snapshot
            .world
            .get_by_handle::<ScriptComponent>(self.entity_handle)
            .and_then(|c| c.params.get(key))
            .cloned()
    }

    fn read_param_fast(&self, key: &str, out_str: &mut String) -> Option<HostValueTag> {
        self.snapshot
            .world
            .get_by_handle::<ScriptComponent>(self.entity_handle)
            .and_then(|c| c.params.get(key))
            .map(|v| HostValueTag::from_script_ref_into(v, out_str))
    }

    fn action_pressed(&self, name: &str) -> bool {
        self.snapshot
            .tick
            .input
            .actions
            .get(name)
            .copied()
            .unwrap_or(0.0)
            >= DEFAULT_SCRIPT_ACTION_THRESHOLD
    }

    fn action_value(&self, name: &str) -> f64 {
        canonical_f64(f64::from(
            self.snapshot
                .tick
                .input
                .actions
                .get(name)
                .copied()
                .unwrap_or(0.0),
        ))
    }

    fn input_pressed(&self, name: &str) -> bool {
        self.snapshot
            .world
            .action_pressed(&self.snapshot.tick.input, name)
    }

    fn emit_signal(&mut self, name: &str) -> Result<(), String> {
        if !is_valid_script_name(name) {
            return Err(format!("Invalid signal name '{name}'"));
        }
        if self.snapshot.state.next_tick_signals.len() + self.output.emitted_signals.len()
            >= MAX_SCRIPT_SIGNALS
        {
            return Err(format!(
                "ScriptState next_tick_signals capacity ({MAX_SCRIPT_SIGNALS}) exceeded"
            ));
        }
        self.output.emitted_signals.push(name.to_owned());
        Ok(())
    }

    fn has_signal(&self, name: &str) -> bool {
        self.snapshot.active_signals.iter().any(|s| s == name)
    }

    fn emit_event(&mut self, name: &str, value: ScriptValue) -> Result<(), String> {
        if !is_valid_script_name(name) {
            return Err(format!("Invalid event name '{name}'"));
        }
        let value = value.canonicalize();
        validate_script_value(&value)?;
        self.output.emitted_events.push(BufferedEvent {
            name: name.to_owned(),
            value,
        });
        Ok(())
    }

    fn play_cue(&mut self, cue: &str) -> Result<(), String> {
        if !is_valid_script_name(cue) {
            return Err(format!("Invalid audio cue name '{cue}'"));
        }
        let pos = self
            .output
            .cached_transform
            .as_ref()
            .map_or([0.0; 3], |t| t.translation);
        self.output.emitted_cues.push(BufferedCue {
            cue: cue.to_owned(),
            pos,
        });
        Ok(())
    }

    fn set_color(&mut self, color: [f64; 3]) -> Result<bool, String> {
        if !color.iter().all(|v| v.is_finite()) {
            return Err("set_color RGB components must be finite".into());
        }
        let rgb = [
            canonical_f32(color[0].clamp(0.0, 1.0) as f32),
            canonical_f32(color[1].clamp(0.0, 1.0) as f32),
            canonical_f32(color[2].clamp(0.0, 1.0) as f32),
        ];
        let has_shape = self
            .snapshot
            .world
            .get_by_handle::<Shape>(self.entity_handle)
            .is_some();
        let has_material = self
            .snapshot
            .world
            .get_by_handle::<Material>(self.entity_handle)
            .is_some();
        if has_shape || has_material {
            self.output.color_write = Some(rgb);
            Ok(true)
        } else {
            Ok(false)
        }
    }

    fn set_emissive(&mut self, emissive: [f64; 3]) -> Result<bool, String> {
        if !emissive.iter().all(|v| v.is_finite()) {
            return Err("set_emissive RGB components must be finite".into());
        }
        let rgb = [
            canonical_f32(emissive[0].clamp(0.0, 10.0) as f32),
            canonical_f32(emissive[1].clamp(0.0, 10.0) as f32),
            canonical_f32(emissive[2].clamp(0.0, 10.0) as f32),
        ];
        if self
            .snapshot
            .world
            .get_by_handle::<Material>(self.entity_handle)
            .is_some()
        {
            self.output.emissive_write = Some(rgb);
            Ok(true)
        } else {
            Ok(false)
        }
    }

    fn set_sprite_tint(&mut self, tint: [f64; 4]) -> Result<bool, String> {
        if !tint.iter().all(|v| v.is_finite()) {
            return Err("set_sprite_tint RGBA components must be finite".into());
        }
        let rgba = [
            canonical_f32(tint[0].clamp(0.0, 1.0) as f32),
            canonical_f32(tint[1].clamp(0.0, 1.0) as f32),
            canonical_f32(tint[2].clamp(0.0, 1.0) as f32),
            canonical_f32(tint[3].clamp(0.0, 1.0) as f32),
        ];
        if self
            .snapshot
            .world
            .get_by_handle::<Sprite>(self.entity_handle)
            .is_some()
        {
            self.output.sprite_tint_write = Some(rgba);
            Ok(true)
        } else {
            Ok(false)
        }
    }

    fn set_active(&mut self, _active: bool) -> Result<(), String> {
        Err("set_active is not allowed on ParallelScriptHost".into())
    }

    fn despawn_self(&mut self) {}
}
