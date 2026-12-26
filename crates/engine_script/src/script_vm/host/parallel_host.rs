//! Read-only world + per-entity scratch host for deterministic parallel `SelfOnly`
//! script batch evaluation.
//!
//! Each worker thread evaluates its assigned `SelfOnly` entities against an immutable
//! snapshot of `EngineWorld`, `ScriptSpatialIndex`, `ScriptLabelIndex`, `DenseGlobalsStore`,
//! and `EntityVarsShadow`, buffering only per-entity transform, variable, and cooldown
//! mutations into disjoint [`ParallelEntityOutput`] slots. The coordinator then commits
//! every output in strict ascending UUID order, guaranteeing 100% bit-exact parity with
//! sequential execution.

use super::stores::{
    DenseGlobalsStore, DenseVal, EntityVarBucket, INVALID_VAR_ID, ScriptLabelIndex,
    ScriptSpatialIndex, VarInterner,
};
use super::{canonical_f32, transform_scale, transform_yaw};
use crate::script_vm::eval::{EvalError, EvalOutcome, HostValueTag, ScriptHost};
use crate::script_vm::parser::Program;
use crate::script_vm::{
    DEFAULT_SCRIPT_ACTION_THRESHOLD, MAX_SCRIPT_ENTITIES_WITH_VARS, MAX_SCRIPT_ENTITY_VARS,
    MAX_SCRIPT_GLOBALS, MAX_SCRIPT_POSITION_ABS, MAX_SCRIPT_SCALE, MAX_SCRIPT_STRING_BYTES,
    MIN_SCRIPT_SCALE, ScriptComponent, ScriptState, ScriptValue, canonical_f64,
    is_valid_script_name, is_valid_script_string, validate_script_value,
};
use engine_core::{EngineWorld, EntityHandle, TickContext, Transform, activation::Activation};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::sync::Arc;

/// Input descriptor for one entity participating in a parallel `SelfOnly` batch.
pub(super) struct ParallelBatchItem {
    pub(super) entity_idx: usize,
    pub(super) handle: EntityHandle,
    pub(super) fuel_limit: u32,
    pub(super) program: Arc<Program>,
    pub(super) lit_var_ids: Arc<[u16]>,
}

/// One buffered entity-variable write produced during parallel `SelfOnly` evaluation.
pub(super) enum VarWriteKey {
    Interned(u16),
    Dynamic(String),
}

pub(super) struct VarWrite {
    pub(super) key: VarWriteKey,
    pub(super) value: DenseVal,
    pub(super) str_val: String,
}

/// One buffered cooldown write produced during parallel `SelfOnly` evaluation.
pub(super) enum CooldownWriteKey {
    Interned(u16),
    Dynamic(String),
}

pub(super) struct CooldownWrite {
    pub(super) key: CooldownWriteKey,
    pub(super) last_tick: i64,
    pub(super) is_new_key: bool,
}

/// Disjoint per-entity scratch output written by a single worker during parallel evaluation
/// and committed in ascending UUID order by the coordinator.
pub(super) struct ParallelEntityOutput {
    pub(super) handle: EntityHandle,
    pub(super) cached_transform: Option<Transform>,
    pub(super) transform_dirty: bool,
    pub(super) translation_dirty: bool,
    pub(super) existed_in_entity_vars: bool,
    pub(super) var_writes: Vec<VarWrite>,
    pub(super) cooldown_writes: Vec<CooldownWrite>,
    pub(super) eval_result: Option<Result<EvalOutcome, (EvalError, u32)>>,
}

impl ParallelEntityOutput {
    pub(super) fn new(
        handle: EntityHandle,
        cached_transform: Option<Transform>,
        existed_in_entity_vars: bool,
    ) -> Self {
        Self {
            handle,
            cached_transform,
            transform_dirty: false,
            translation_dirty: false,
            existed_in_entity_vars,
            var_writes: Vec::new(),
            cooldown_writes: Vec::new(),
            eval_result: None,
        }
    }
}

pub(super) struct ParallelScriptHost<'a> {
    pub(super) world: &'a EngineWorld,
    pub(super) tick: &'a TickContext,
    pub(super) entity_handle: EntityHandle,
    pub(super) entity_id: &'a str,
    pub(super) lit_var_ids: &'a [u16],
    pub(super) active_signals: &'a [String],
    pub(super) spatial_index: Option<&'a ScriptSpatialIndex>,
    pub(super) label_index: Option<&'a ScriptLabelIndex>,
    pub(super) dense_globals: &'a DenseGlobalsStore,
    pub(super) interner: &'a VarInterner,
    pub(super) state: &'a ScriptState,
    pub(super) initial_bucket: Option<&'a EntityVarBucket>,
    pub(super) initial_map: Option<&'a BTreeMap<String, ScriptValue>>,
    pub(super) has_activation: bool,
    pub(super) radius_matches: &'a RefCell<Vec<(f64, EntityHandle)>>,
    pub(super) output: &'a mut ParallelEntityOutput,
    pub(super) initial_var_count: usize,
    pub(super) added_var_count: usize,
    pub(super) added_cooldown_count: usize,
}

impl ParallelScriptHost<'_> {
    #[inline]
    fn is_handle_active_fast(&self, handle: EntityHandle) -> bool {
        if !self.has_activation {
            return true;
        }
        if self
            .world
            .get_by_handle::<Activation>(handle)
            .is_some_and(|a| !a.enabled)
        {
            return false;
        }
        if self.world.parent_by_handle(handle).is_none() {
            return true;
        }
        self.world
            .entity_id(handle)
            .is_some_and(|id| self.world.is_entity_active(id))
    }

    #[inline]
    fn resolve_handle(&self, id: &str) -> Option<EntityHandle> {
        if id == self.entity_id {
            Some(self.entity_handle)
        } else {
            self.world.entity_handle(id)
        }
    }

    fn find_local_var_by_id(&self, var_id: u16) -> Option<usize> {
        self.output.var_writes.iter().position(|w| match &w.key {
            VarWriteKey::Interned(id) => *id == var_id,
            VarWriteKey::Dynamic(name) => {
                name.as_str() == self.interner.names[var_id as usize].as_ref()
            }
        })
    }

    fn find_local_var_by_name(&self, key: &str) -> Option<usize> {
        let interned = self.interner.get(key);
        self.output.var_writes.iter().position(|w| match &w.key {
            VarWriteKey::Interned(id) => interned == Some(*id),
            VarWriteKey::Dynamic(name) => name.as_str() == key,
        })
    }

    fn initial_has_var(&self, key: &str, var_id: Option<u16>) -> bool {
        if let Some(bucket) = self.initial_bucket {
            var_id.is_some_and(|id| bucket.find_pos(id).is_some())
        } else if let Some(map) = self.initial_map {
            map.contains_key(key)
        } else {
            false
        }
    }

    fn read_initial_var_by_id(&self, var_id: u16, out_str: &mut String) -> Option<HostValueTag> {
        if let Some(bucket) = self.initial_bucket {
            return bucket.read_by_id_into(var_id, out_str);
        }
        let name = self.interner.names[var_id as usize].as_ref();
        self.initial_map
            .and_then(|m| m.get(name))
            .map(|v| HostValueTag::from_script_ref_into(v, out_str))
    }

    fn initial_var_matches_scalar(&self, var_id: u16, next: DenseVal) -> bool {
        if let Some(bucket) = self.initial_bucket {
            return bucket
                .find_pos(var_id)
                .is_some_and(|pos| bucket.vals[pos].bit_eq_scalar(next));
        }
        let name = self.interner.names[var_id as usize].as_ref();
        let Some(existing) = self.initial_map.and_then(|m| m.get(name)) else {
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
        let name = self.interner.names[var_id as usize].as_ref();
        self.initial_map
            .and_then(|m| m.get(name))
            .is_some_and(|v| matches!(v, ScriptValue::Str(s) if s == val))
    }

    fn check_new_var_capacity(&self) -> Result<(), String> {
        let total = self.initial_var_count + self.added_var_count;
        if !self.output.existed_in_entity_vars
            && total == 0
            && self.state.entity_vars.len() >= MAX_SCRIPT_ENTITIES_WITH_VARS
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
        if !self.interner.valid_names[idx] {
            return Err(format!(
                "Invalid entity variable name '{}'",
                self.interner.names[idx]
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
        let existed = self.initial_has_var(self.interner.names[idx].as_ref(), Some(var_id));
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
        if !self.interner.valid_names[idx] {
            return Err(format!(
                "Invalid entity variable name '{}'",
                self.interner.names[idx]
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
        let existed = self.initial_has_var(self.interner.names[idx].as_ref(), Some(var_id));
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

    fn find_nearest_entity_handle(
        &self,
        name_prefix: &str,
        max_radius: f64,
    ) -> Option<EntityHandle> {
        if !max_radius.is_finite() || max_radius < 0.0 {
            return None;
        }
        let origin = self.get_pos();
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
                    .world
                    .label_by_handle(handle)
                    .is_some_and(|label| label.starts_with(name_prefix));
                if !label_match
                    && !self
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
                            && self.world.entity_id(handle).unwrap_or("")
                                < self.world.entity_id(best_h).unwrap_or(""))
                }
            };
            if is_closer {
                best = Some((dist, handle));
            }
        };
        if let Some(spatial) = self.spatial_index {
            spatial.for_each_in_radius(origin, max_radius, consider);
        } else {
            for (handle, t) in self.world.iter_handles::<Transform>() {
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
            let Some(id) = self.world.entity_id(handle) else {
                return;
            };
            if !self.world.has_component_named(id, kind) || !self.is_handle_active_fast(handle) {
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
                        || (dist == best_dist && id < self.world.entity_id(best_h).unwrap_or(""))
                }
            };
            if is_closer {
                best = Some((dist, handle));
            }
        };
        if let Some(spatial) = self.spatial_index {
            if let Some(limit) = max_dist {
                spatial.for_each_in_radius(origin, limit, consider);
            } else {
                spatial.for_each_all(consider);
            }
        } else {
            for (handle, t) in self.world.iter_handles::<Transform>() {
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
            if dist.is_finite() && dist <= radius && self.world.entity_id(handle).is_some() {
                matches.push((dist, handle));
            }
        };
        if let Some(spatial) = self.spatial_index {
            spatial.for_each_in_radius(center, radius, consider);
        } else {
            for (handle, t) in self.world.iter_handles::<Transform>() {
                consider(handle, t.translation);
            }
        }
        matches.sort_by(|(da, ha), (db, hb)| {
            da.total_cmp(db).then_with(|| {
                self.world
                    .entity_id(*ha)
                    .unwrap_or("")
                    .cmp(self.world.entity_id(*hb).unwrap_or(""))
            })
        });
        matches.get(index).map(|(_, h)| *h)
    }

    fn find_entity_by_label_handle(&self, label: &str) -> Option<EntityHandle> {
        if label.is_empty() {
            return None;
        }
        if let Some(idx) = self.label_index {
            return idx.get_built(self.world, label);
        }
        self.world
            .handles()
            .iter()
            .copied()
            .find(|&h| self.world.label_by_handle(h) == Some(label))
    }
}

impl ScriptHost for ParallelScriptHost<'_> {
    fn entity_id(&self) -> &str {
        self.entity_id
    }

    fn tick(&self) -> u64 {
        self.tick.tick
    }

    fn dt(&self) -> f64 {
        f64::from(self.tick.dt)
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
        let handle = self.world.entity_handle(id)?;
        self.world.get_by_handle::<Transform>(handle).map(|t| {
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
            .and_then(|h| self.world.entity_id(h).map(str::to_owned))
    }

    fn copy_nearest_entity(&self, name_prefix: &str, max_radius: f64, out: &mut String) -> bool {
        if let Some(id) = self
            .find_nearest_entity_handle(name_prefix, max_radius)
            .and_then(|h| self.world.entity_id(h))
        {
            out.push_str(id);
            true
        } else {
            false
        }
    }

    fn entity_count(&self) -> usize {
        self.world.iter_handles::<Transform>().count()
    }

    fn count_entities_in_radius(&self, center: [f64; 3], radius: f64) -> usize {
        if !radius.is_finite() || radius < 0.0 {
            return 0;
        }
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
        if let Some(spatial) = self.spatial_index {
            spatial.for_each_in_radius(center, radius, consider);
        } else {
            for (handle, t) in self.world.iter_handles::<Transform>() {
                consider(handle, t.translation);
            }
        }
        count
    }

    fn find_entity_in_radius(&self, center: [f64; 3], radius: f64, index: usize) -> Option<String> {
        self.find_entity_in_radius_handle(center, radius, index)
            .and_then(|h| self.world.entity_id(h).map(str::to_owned))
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
            .and_then(|h| self.world.entity_id(h))
        {
            out.push_str(id);
            true
        } else {
            false
        }
    }

    fn find_entity_by_label(&self, label: &str) -> Option<String> {
        self.find_entity_by_label_handle(label)
            .and_then(|h| self.world.entity_id(h).map(str::to_owned))
    }

    fn copy_entity_by_label(&self, label: &str, out: &mut String) -> bool {
        if let Some(id) = self
            .find_entity_by_label_handle(label)
            .and_then(|h| self.world.entity_id(h))
        {
            out.push_str(id);
            true
        } else {
            false
        }
    }

    fn get_label(&self, entity_id: &str) -> Option<String> {
        let handle = self.resolve_handle(entity_id)?;
        self.world
            .label_by_handle(handle)
            .filter(|label| !label.is_empty())
            .map(str::to_owned)
    }

    fn copy_label(&self, entity_id: &str, out: &mut String) -> bool {
        if let Some(label) = self
            .resolve_handle(entity_id)
            .and_then(|h| self.world.label_by_handle(h))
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
        self.world.parent_by_handle(handle).map(str::to_owned)
    }

    fn copy_parent(&self, entity_id: &str, out: &mut String) -> bool {
        if let Some(parent) = self
            .resolve_handle(entity_id)
            .and_then(|h| self.world.parent_by_handle(h))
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
        self.world.children(entity_id).len()
    }

    fn has_component(&self, entity_id: &str, kind: &str) -> bool {
        if entity_id.is_empty() || kind.is_empty() {
            return false;
        }
        self.world.has_component_named(entity_id, kind)
    }

    fn count_entities_with_component(&self, kind: &str) -> usize {
        if kind.is_empty() {
            return 0;
        }
        let mut count = 0usize;
        for &handle in self.world.handles() {
            let Some(id) = self.world.entity_id(handle) else {
                continue;
            };
            if !self.is_handle_active_fast(handle) {
                continue;
            }
            if self.world.has_component_named(id, kind) {
                count += 1;
            }
        }
        count
    }

    fn find_nearest_with_component(&self, kind: &str, max_dist: Option<f64>) -> Option<String> {
        self.find_nearest_with_component_handle(kind, max_dist)
            .and_then(|h| self.world.entity_id(h).map(str::to_owned))
    }

    fn copy_nearest_with_component(
        &self,
        kind: &str,
        max_dist: Option<f64>,
        out: &mut String,
    ) -> bool {
        if let Some(id) = self
            .find_nearest_with_component_handle(kind, max_dist)
            .and_then(|h| self.world.entity_id(h))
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
        let handle = self.world.entity_handle(entity_id)?;
        self.world
            .get_by_handle::<Transform>(handle)
            .map(transform_yaw)
    }

    fn get_entity_scale(&self, entity_id: &str) -> Option<[f64; 3]> {
        if entity_id == self.entity_id {
            return self.output.cached_transform.as_ref().map(transform_scale);
        }
        let handle = self.world.entity_handle(entity_id)?;
        self.world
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
            let var_id = self.interner.get(key)?;
            return bucket.get_by_id(var_id);
        }
        self.initial_map.and_then(|m| m.get(key)).cloned()
    }

    fn set_var(&mut self, key: &str, value: ScriptValue) -> Result<(), String> {
        if let Some(var_id) = self.interner.get(key) {
            let idx = var_id as usize;
            if !self.interner.valid_names[idx] {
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
            return self.initial_map.and_then(|m| m.get(key)).cloned();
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
        if !self.dense_globals.loaded {
            return self.state.globals.get(key).cloned();
        }
        if key.starts_with("__cd:") {
            if let Some(rest) = key.strip_prefix("__cd:")
                && let Some((uuid, cd_name)) = rest.split_once(':')
                && let Some(handle) = self.world.entity_handle(uuid)
            {
                if handle == self.entity_handle {
                    for w in &self.output.cooldown_writes {
                        let matched = match &w.key {
                            CooldownWriteKey::Interned(id) => {
                                self.interner.names[*id as usize].as_ref() == cd_name
                            }
                            CooldownWriteKey::Dynamic(name) => name.as_str() == cd_name,
                        };
                        if matched {
                            return Some(ScriptValue::Int(w.last_tick));
                        }
                    }
                }
                if let Some(cd_id) = self.interner.get(cd_name)
                    && let Some(last) = self.dense_globals.cooldown_last_tick(handle, cd_id)
                {
                    return Some(ScriptValue::Int(last));
                }
            }
            return self.state.globals.get(key).cloned();
        }
        if let Some(var_id) = self.interner.get(key) {
            return self.dense_globals.get_by_id(var_id);
        }
        None
    }

    fn set_global(&mut self, _key: &str, _value: ScriptValue) -> Result<(), String> {
        Err("set_global is not allowed on ParallelScriptHost".into())
    }

    fn get_global_lit(&mut self, lit_idx: u16, key: &str) -> Option<ScriptValue> {
        if self.dense_globals.loaded
            && let Some(&var_id) = self.lit_var_ids.get(lit_idx as usize)
            && var_id != INVALID_VAR_ID
            && !self.interner.is_cd_prefix[var_id as usize]
        {
            return self.dense_globals.get_by_id(var_id);
        }
        self.get_global(key)
    }

    fn read_global_lit_fast(
        &mut self,
        lit_idx: u16,
        key: &str,
        out_str: &mut String,
    ) -> Option<HostValueTag> {
        if self.dense_globals.loaded
            && let Some(&var_id) = self.lit_var_ids.get(lit_idx as usize)
            && var_id != INVALID_VAR_ID
            && !self.interner.is_cd_prefix[var_id as usize]
        {
            return self.dense_globals.read_by_id_into(var_id, out_str);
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
            .or_else(|| self.interner.get(cd_name));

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
            if self.tick.tick.saturating_sub(last as u64) >= interval {
                self.output.cooldown_writes[pos].last_tick = self.tick.tick as i64;
                return Ok(Some(true));
            }
            return Ok(Some(false));
        }

        // Check existing cooldown in `dense_globals`.
        let existing_last = if let Some(id) = cd_id {
            self.dense_globals
                .cooldown_last_tick(self.entity_handle, id)
        } else {
            None
        };
        if let Some(last) = existing_last {
            if self.tick.tick.saturating_sub(last as u64) >= interval {
                let key = match cd_id {
                    Some(id) => CooldownWriteKey::Interned(id),
                    None => CooldownWriteKey::Dynamic(cd_name.to_owned()),
                };
                self.output.cooldown_writes.push(CooldownWrite {
                    key,
                    last_tick: self.tick.tick as i64,
                    is_new_key: false,
                });
                return Ok(Some(true));
            }
            return Ok(Some(false));
        }

        // First trigger -> new global key.
        if self.dense_globals.total_count + self.added_cooldown_count >= MAX_SCRIPT_GLOBALS {
            return Err(format!(
                "ScriptState globals capacity ({MAX_SCRIPT_GLOBALS}) exceeded"
            ));
        }
        self.added_cooldown_count += 1;
        let key = match cd_id {
            Some(id) => CooldownWriteKey::Interned(id),
            None => CooldownWriteKey::Dynamic(cd_name.to_owned()),
        };
        self.output.cooldown_writes.push(CooldownWrite {
            key,
            last_tick: self.tick.tick as i64,
            is_new_key: true,
        });
        Ok(Some(true))
    }

    fn get_param(&self, key: &str) -> Option<ScriptValue> {
        self.world
            .get_by_handle::<ScriptComponent>(self.entity_handle)
            .and_then(|c| c.params.get(key))
            .cloned()
    }

    fn read_param_fast(&self, key: &str, out_str: &mut String) -> Option<HostValueTag> {
        self.world
            .get_by_handle::<ScriptComponent>(self.entity_handle)
            .and_then(|c| c.params.get(key))
            .map(|v| HostValueTag::from_script_ref_into(v, out_str))
    }

    fn action_pressed(&self, name: &str) -> bool {
        self.tick.input.actions.get(name).copied().unwrap_or(0.0) >= DEFAULT_SCRIPT_ACTION_THRESHOLD
    }

    fn action_value(&self, name: &str) -> f64 {
        canonical_f64(f64::from(
            self.tick.input.actions.get(name).copied().unwrap_or(0.0),
        ))
    }

    fn input_pressed(&self, name: &str) -> bool {
        self.world.action_pressed(&self.tick.input, name)
    }

    fn emit_signal(&mut self, _name: &str) -> Result<(), String> {
        Err("emit_signal is not allowed on ParallelScriptHost".into())
    }

    fn has_signal(&self, name: &str) -> bool {
        self.active_signals.iter().any(|s| s == name)
    }

    fn emit_event(&mut self, _name: &str, _value: ScriptValue) -> Result<(), String> {
        Err("emit_event is not allowed on ParallelScriptHost".into())
    }

    fn play_cue(&mut self, _cue: &str) -> Result<(), String> {
        Err("play_cue is not allowed on ParallelScriptHost".into())
    }

    fn set_active(&mut self, _active: bool) -> Result<(), String> {
        Err("set_active is not allowed on ParallelScriptHost".into())
    }

    fn despawn_self(&mut self) {}
}
