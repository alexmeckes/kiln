//! [`WorldScriptHost`] and its [`ScriptHost`] trait implementation binding scripts to
//! `EngineWorld`, dense variable stores, inputs, signals, events, and audio cues.

use super::stores::{
    DenseGlobalsStore, DenseParamsStore, EntityVarsShadow, INVALID_VAR_ID, ScriptLabelIndex,
    ScriptSpatialIndex, VarInterner,
};
use super::{canonical_f32, transform_scale, transform_yaw};
use crate::script_vm::eval::{HostValueTag, ScriptHost};
use crate::script_vm::{
    DEFAULT_SCRIPT_ACTION_THRESHOLD, MAX_SCRIPT_CUES, MAX_SCRIPT_ENTITIES_WITH_VARS,
    MAX_SCRIPT_ENTITY_VARS, MAX_SCRIPT_EVENTS, MAX_SCRIPT_GLOBALS, MAX_SCRIPT_SIGNALS,
    ScriptComponent, ScriptCueRequest, ScriptEvent, ScriptState, ScriptValue, canonical_f64,
    is_valid_script_name, validate_script_value,
};
use engine_audio::audio_mixer::{AudioMixer, AudioPlayOptions};
use engine_core::{
    EngineWorld, EntityHandle, TickContext, Transform, activation::Activation, random::RandomStream,
};
use std::cell::RefCell;
use std::collections::BTreeMap;

pub(super) struct WorldScriptHost<'a> {
    pub(super) world: &'a mut EngineWorld,
    pub(super) tick: &'a TickContext,
    pub(super) entity_handle: EntityHandle,
    pub(super) entity_id: &'a str,
    pub(super) entity_handles: &'a [EntityHandle],
    pub(super) lit_var_ids: &'a [u16],
    pub(super) active_signals: &'a [String],
    pub(super) label_index: &'a RefCell<ScriptLabelIndex>,
    pub(super) spatial_index: &'a RefCell<ScriptSpatialIndex>,
    pub(super) radius_matches: &'a RefCell<Vec<(f64, EntityHandle)>>,
    pub(super) event_buf: &'a mut String,
    pub(super) state: &'a mut ScriptState,
    pub(super) interner: &'a mut VarInterner,
    pub(super) dense_globals: &'a mut DenseGlobalsStore,
    pub(super) entity_vars_shadow: &'a mut EntityVarsShadow,
    pub(super) dense_params: &'a DenseParamsStore,
    pub(super) cached_transform: Option<Transform>,
    pub(super) transform_dirty: bool,
    pub(super) translation_dirty: bool,
    pub(super) has_activation: bool,
    pub(super) despawn_requested: bool,
}

impl WorldScriptHost<'_> {
    /// Write an `Activation` override and refresh `has_activation`, which is stale once a
    /// script creates the world's first override mid-tick.
    fn set_activation_override(&mut self, entity_id: &str, active: bool) -> Result<(), String> {
        self.world.set_entity_active(entity_id, active)?;
        self.has_activation = self.world.has_activation_overrides();
        Ok(())
    }

    #[inline]
    pub(super) fn flush_transform(&mut self) {
        if self.transform_dirty {
            self.transform_dirty = false;
            if let (Some(cached), Some(dst)) = (
                self.cached_transform.as_ref(),
                self.world
                    .get_mut_by_handle::<Transform>(self.entity_handle),
            ) {
                dst.translation = cached.translation;
                dst.rotation = cached.rotation;
                dst.scale = cached.scale;
                if self.translation_dirty {
                    self.translation_dirty = false;
                    self.spatial_index
                        .borrow_mut()
                        .update_pos(self.entity_handle, cached.translation);
                }
            }
        }
    }
}

impl ScriptHost for WorldScriptHost<'_> {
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
        self.cached_transform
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
        self.set_pos_impl(pos)
    }

    fn translate(&mut self, delta: [f64; 3]) -> Result<(), String> {
        self.translate_impl(delta)
    }
    fn get_entity_pos(&self, id: &str) -> Option<[f64; 3]> {
        if id == self.entity_id {
            return self.cached_transform.as_ref().map(|t| {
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

    fn set_entity_pos(&mut self, id: &str, pos: [f64; 3]) -> Result<bool, String> {
        self.set_entity_pos_impl(id, pos)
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
        self.count_entities_in_radius_impl(center, radius)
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
            if !self.is_entity_active_fast(id) {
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
            return self.cached_transform.as_ref().map(transform_yaw);
        }
        let handle = self.world.entity_handle(entity_id)?;
        self.world
            .get_by_handle::<Transform>(handle)
            .map(transform_yaw)
    }

    fn get_entity_scale(&self, entity_id: &str) -> Option<[f64; 3]> {
        if entity_id == self.entity_id {
            return self.cached_transform.as_ref().map(transform_scale);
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
        self.cached_transform
            .as_ref()
            .map(transform_yaw)
            .unwrap_or(0.0)
    }

    fn set_rotation(&mut self, yaw_rad: f64) -> Result<(), String> {
        self.set_rotation_impl(yaw_rad)
    }

    fn set_rotation_euler(&mut self, rx: f64, ry: f64, rz: f64) -> Result<(), String> {
        self.set_rotation_euler_impl(rx, ry, rz)
    }

    fn look_at(&mut self, target: [f64; 3]) -> Result<(), String> {
        self.look_at_impl(target)
    }
    #[inline]
    fn get_scale(&self) -> [f64; 3] {
        self.cached_transform
            .as_ref()
            .map(transform_scale)
            .unwrap_or([1.0, 1.0, 1.0])
    }

    fn set_scale(&mut self, scale: [f64; 3]) -> Result<(), String> {
        self.set_scale_impl(scale)
    }
    fn get_var(&self, key: &str) -> Option<ScriptValue> {
        if let Some(bucket) = self
            .entity_vars_shadow
            .get_loaded_bucket(self.entity_handle)
        {
            let var_id = self.interner.get(key)?;
            return bucket.get_by_id(var_id);
        }
        self.state
            .entity_vars
            .get(self.entity_id)
            .and_then(|vars| vars.get(key))
            .cloned()
    }

    fn set_var(&mut self, key: &str, value: ScriptValue) -> Result<(), String> {
        let var_id = self.interner.intern(key);
        if var_id != INVALID_VAR_ID {
            return self.entity_vars_shadow.set_by_id(
                self.entity_handle,
                self.entity_id,
                var_id,
                value,
                self.state,
                self.interner,
            );
        }
        // Fallback only if interner hit 65,535 distinct names.
        self.entity_vars_shadow.has_unshadowed_writes = true;
        if !is_valid_script_name(key) {
            return Err(format!("Invalid entity variable name '{key}'"));
        }
        let value = value.canonicalize();
        validate_script_value(&value)?;
        if let Some(vars) = self.state.entity_vars.get_mut(self.entity_id) {
            if let Some(slot) = vars.get_mut(key) {
                *slot = value;
                return Ok(());
            }
            if vars.len() >= MAX_SCRIPT_ENTITY_VARS {
                return Err(format!(
                    "Entity variable limit ({MAX_SCRIPT_ENTITY_VARS}) exceeded for {}",
                    self.entity_id
                ));
            }
            vars.insert(key.to_owned(), value);
            return Ok(());
        }
        if self.state.entity_vars.len() >= MAX_SCRIPT_ENTITIES_WITH_VARS {
            return Err(format!(
                "ScriptState entity_vars entity limit ({MAX_SCRIPT_ENTITIES_WITH_VARS}) exceeded"
            ));
        }
        let mut vars = BTreeMap::new();
        vars.insert(key.to_owned(), value);
        self.state
            .entity_vars
            .insert(self.entity_id.to_owned(), vars);
        Ok(())
    }

    fn get_var_lit(&mut self, lit_idx: u16, key: &str) -> Option<ScriptValue> {
        if let Some(&var_id) = self.lit_var_ids.get(lit_idx as usize)
            && var_id != INVALID_VAR_ID
            && let Some(bucket) = self.entity_vars_shadow.ensure_loaded(
                self.entity_handle,
                self.entity_id,
                self.state,
                self.interner,
            )
        {
            return bucket.get_by_id(var_id);
        }
        self.get_var(key)
    }

    fn set_var_lit(&mut self, lit_idx: u16, key: &str, value: ScriptValue) -> Result<(), String> {
        if let Some(&var_id) = self.lit_var_ids.get(lit_idx as usize)
            && var_id != INVALID_VAR_ID
        {
            return self.entity_vars_shadow.set_by_id(
                self.entity_handle,
                self.entity_id,
                var_id,
                value,
                self.state,
                self.interner,
            );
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
            && let Some(bucket) = self.entity_vars_shadow.ensure_loaded(
                self.entity_handle,
                self.entity_id,
                self.state,
                self.interner,
            )
        {
            return bucket.read_by_id_into(var_id, out_str);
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
            return self.entity_vars_shadow.set_tag_by_id(
                self.entity_handle,
                self.entity_id,
                var_id,
                tag,
                self.state,
                self.interner,
            );
        }
        self.set_var(key, tag.into_script())
    }

    fn set_var_lit_str(&mut self, lit_idx: u16, key: &str, val: &str) -> Result<(), String> {
        if let Some(&var_id) = self.lit_var_ids.get(lit_idx as usize)
            && var_id != INVALID_VAR_ID
        {
            return self.entity_vars_shadow.set_str_by_id(
                self.entity_handle,
                self.entity_id,
                var_id,
                val,
                self.state,
                self.interner,
            );
        }
        self.set_var(key, ScriptValue::Str(val.to_owned()))
    }

    fn get_global(&self, key: &str) -> Option<ScriptValue> {
        if !self.dense_globals.loaded {
            return self.state.globals.get(key).cloned();
        }
        if key.starts_with("__cd:") {
            return self.get_cd_global_fallback(key);
        }
        if let Some(var_id) = self.interner.get(key) {
            return self.dense_globals.get_by_id(var_id);
        }
        None
    }

    fn set_global(&mut self, key: &str, value: ScriptValue) -> Result<(), String> {
        self.dense_globals.ensure_loaded(
            self.world,
            self.entity_handles,
            self.state,
            self.interner,
        );
        if key.starts_with("__cd:") {
            if !crate::script_vm::is_valid_global_key(key) {
                return Err(format!("Invalid global variable name '{key}'"));
            }
            let value = value.canonicalize();
            validate_script_value(&value)?;
            if let Some(rest) = key.strip_prefix("__cd:")
                && let Some((uuid, cd_name)) = rest.split_once(':')
                && let Some(handle) = self.world.entity_handle(uuid)
                && let ScriptValue::Int(last) = value
                && last >= 0
            {
                let cd_id = self.interner.intern(cd_name);
                if cd_id != INVALID_VAR_ID {
                    return self.dense_globals.apply_cooldown_write(handle, cd_id, last);
                }
            }
            self.dense_globals.has_unshadowed_writes = true;
            if let Some(slot) = self.state.globals.get_mut(key) {
                *slot = value;
                return Ok(());
            }
            if self.dense_globals.total_count >= MAX_SCRIPT_GLOBALS {
                return Err(format!(
                    "ScriptState globals capacity ({MAX_SCRIPT_GLOBALS}) exceeded"
                ));
            }
            self.dense_globals.total_count += 1;
            self.state.globals.insert(key.to_owned(), value);
            return Ok(());
        }
        let var_id = self.interner.intern(key);
        if var_id != INVALID_VAR_ID {
            return self.dense_globals.set_by_id(var_id, value, self.interner);
        }
        self.dense_globals.has_unshadowed_writes = true;
        if !crate::script_vm::is_valid_global_key(key) {
            return Err(format!("Invalid global variable name '{key}'"));
        }
        let value = value.canonicalize();
        validate_script_value(&value)?;
        if let Some(slot) = self.state.globals.get_mut(key) {
            *slot = value;
            return Ok(());
        }
        if self.dense_globals.total_count >= MAX_SCRIPT_GLOBALS {
            return Err(format!(
                "ScriptState globals capacity ({MAX_SCRIPT_GLOBALS}) exceeded"
            ));
        }
        self.dense_globals.total_count += 1;
        self.state.globals.insert(key.to_owned(), value);
        Ok(())
    }

    fn get_global_lit(&mut self, lit_idx: u16, key: &str) -> Option<ScriptValue> {
        self.dense_globals.ensure_loaded(
            self.world,
            self.entity_handles,
            self.state,
            self.interner,
        );
        if let Some(&var_id) = self.lit_var_ids.get(lit_idx as usize)
            && var_id != INVALID_VAR_ID
            && !self.interner.is_cd_prefix[var_id as usize]
        {
            return self.dense_globals.get_by_id(var_id);
        }
        self.get_global(key)
    }

    fn set_global_lit(
        &mut self,
        lit_idx: u16,
        key: &str,
        value: ScriptValue,
    ) -> Result<(), String> {
        self.dense_globals.ensure_loaded(
            self.world,
            self.entity_handles,
            self.state,
            self.interner,
        );
        if let Some(&var_id) = self.lit_var_ids.get(lit_idx as usize)
            && var_id != INVALID_VAR_ID
            && !self.interner.is_cd_prefix[var_id as usize]
        {
            return self.dense_globals.set_by_id(var_id, value, self.interner);
        }
        self.set_global(key, value)
    }

    fn get_var_or_lit(&mut self, lit_idx: u16, key: &str) -> Option<ScriptValue> {
        self.dense_globals.ensure_loaded(
            self.world,
            self.entity_handles,
            self.state,
            self.interner,
        );
        if let Some(&var_id) = self.lit_var_ids.get(lit_idx as usize)
            && var_id != INVALID_VAR_ID
            && !self.interner.is_cd_prefix[var_id as usize]
        {
            if let Some(val) = self.dense_globals.get_by_id(var_id) {
                return Some(val);
            }
            if let Some(bucket) = self.entity_vars_shadow.ensure_loaded(
                self.entity_handle,
                self.entity_id,
                self.state,
                self.interner,
            ) {
                return bucket.get_by_id(var_id);
            }
        }
        self.get_global(key).or_else(|| self.get_var(key))
    }

    #[inline]
    fn read_global_lit_fast(
        &mut self,
        lit_idx: u16,
        key: &str,
        out_str: &mut String,
    ) -> Option<HostValueTag> {
        self.dense_globals.ensure_loaded(
            self.world,
            self.entity_handles,
            self.state,
            self.interner,
        );
        if let Some(&var_id) = self.lit_var_ids.get(lit_idx as usize)
            && var_id != INVALID_VAR_ID
            && !self.interner.is_cd_prefix[var_id as usize]
        {
            return self.dense_globals.read_by_id_into(var_id, out_str);
        }
        self.get_global(key)
            .map(|v| HostValueTag::from_script_into(v, out_str))
    }

    #[inline]
    fn set_global_lit_tag(
        &mut self,
        lit_idx: u16,
        key: &str,
        tag: HostValueTag,
    ) -> Result<(), String> {
        self.dense_globals.ensure_loaded(
            self.world,
            self.entity_handles,
            self.state,
            self.interner,
        );
        if let Some(&var_id) = self.lit_var_ids.get(lit_idx as usize)
            && var_id != INVALID_VAR_ID
            && !self.interner.is_cd_prefix[var_id as usize]
        {
            return self.dense_globals.set_tag_by_id(var_id, tag, self.interner);
        }
        self.set_global(key, tag.into_script())
    }

    fn set_global_lit_str(&mut self, lit_idx: u16, key: &str, val: &str) -> Result<(), String> {
        self.dense_globals.ensure_loaded(
            self.world,
            self.entity_handles,
            self.state,
            self.interner,
        );
        if let Some(&var_id) = self.lit_var_ids.get(lit_idx as usize)
            && var_id != INVALID_VAR_ID
            && !self.interner.is_cd_prefix[var_id as usize]
        {
            return self.dense_globals.set_str_by_id(var_id, val, self.interner);
        }
        self.set_global(key, ScriptValue::Str(val.to_owned()))
    }

    fn read_var_or_lit_fast(
        &mut self,
        lit_idx: u16,
        key: &str,
        out_str: &mut String,
    ) -> Option<HostValueTag> {
        self.dense_globals.ensure_loaded(
            self.world,
            self.entity_handles,
            self.state,
            self.interner,
        );
        if let Some(&var_id) = self.lit_var_ids.get(lit_idx as usize)
            && var_id != INVALID_VAR_ID
            && !self.interner.is_cd_prefix[var_id as usize]
        {
            if let Some(tag) = self.dense_globals.read_by_id_into(var_id, out_str) {
                return Some(tag);
            }
            if let Some(bucket) = self.entity_vars_shadow.ensure_loaded(
                self.entity_handle,
                self.entity_id,
                self.state,
                self.interner,
            ) {
                return bucket.read_by_id_into(var_id, out_str);
            }
        }
        self.get_global(key)
            .or_else(|| self.get_var(key))
            .map(|v| HostValueTag::from_script_into(v, out_str))
    }

    fn cooldown_ready_fast(
        &mut self,
        lit_idx: Option<u16>,
        cd_name: &str,
        interval: u64,
    ) -> Result<Option<bool>, String> {
        self.dense_globals.ensure_loaded(
            self.world,
            self.entity_handles,
            self.state,
            self.interner,
        );
        let cd_id = if let Some(idx) = lit_idx
            && let Some(&id) = self.lit_var_ids.get(idx as usize)
            && id != INVALID_VAR_ID
        {
            id
        } else {
            self.interner.intern(cd_name)
        };
        if cd_id == INVALID_VAR_ID {
            return Ok(None);
        }
        let ready = self.dense_globals.cooldown_ready(
            self.entity_handle,
            cd_id,
            self.tick.tick,
            interval,
        )?;
        Ok(Some(ready))
    }

    fn get_param(&self, key: &str) -> Option<ScriptValue> {
        self.world
            .get_by_handle::<ScriptComponent>(self.entity_handle)
            .and_then(|c| c.params.get(key))
            .cloned()
    }

    fn read_param_fast(&self, key: &str, out_str: &mut String) -> Option<HostValueTag> {
        if self.dense_params.is_empty() {
            return None;
        }
        if let Some(var_id) = self.interner.get(key) {
            return self.dense_params.read_by_id_into(var_id, out_str);
        }
        self.world
            .get_by_handle::<ScriptComponent>(self.entity_handle)
            .and_then(|c| c.params.get(key))
            .map(|v| HostValueTag::from_script_ref_into(v, out_str))
    }

    #[inline]
    fn read_param_lit_fast(
        &self,
        lit_idx: u16,
        key: &str,
        out_str: &mut String,
    ) -> Option<HostValueTag> {
        if self.dense_params.is_empty() {
            return None;
        }
        if let Some(&var_id) = self.lit_var_ids.get(lit_idx as usize)
            && var_id != INVALID_VAR_ID
        {
            return self.dense_params.read_by_id_into(var_id, out_str);
        }
        self.read_param_fast(key, out_str)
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

    fn next_rand_f32(&mut self) -> f64 {
        const SCRIPT_RNG_DOMAIN: u64 = 0x5343_5249_5054_524E;
        let seed = self.world.seed() ^ SCRIPT_RNG_DOMAIN;
        let stream = self
            .state
            .rng
            .get_or_insert_with(|| RandomStream::seeded(seed));
        canonical_f64(f64::from(stream.unit_f32()))
    }

    fn emit_signal(&mut self, name: &str) -> Result<(), String> {
        if !is_valid_script_name(name) {
            return Err(format!("Invalid signal name '{name}'"));
        }
        if self.state.next_tick_signals.len() >= MAX_SCRIPT_SIGNALS {
            return Err(format!(
                "ScriptState next_tick_signals capacity ({MAX_SCRIPT_SIGNALS}) exceeded"
            ));
        }
        self.state.next_tick_signals.push(name.to_owned());
        Ok(())
    }

    fn has_signal(&self, name: &str) -> bool {
        self.active_signals.iter().any(|s| s == name)
    }

    fn emit_event(&mut self, name: &str, value: ScriptValue) -> Result<(), String> {
        use std::fmt::Write as _;
        if !is_valid_script_name(name) {
            return Err(format!("Invalid event name '{name}'"));
        }
        let value = value.canonicalize();
        validate_script_value(&value)?;
        self.event_buf.clear();
        let _ = write!(&mut self.event_buf, "{name}=");
        match &value {
            ScriptValue::Null => self.event_buf.push_str("null"),
            ScriptValue::Bool(true) => self.event_buf.push_str("true"),
            ScriptValue::Bool(false) => self.event_buf.push_str("false"),
            ScriptValue::Int(i) => {
                let _ = write!(&mut self.event_buf, "{i}");
            }
            _ => {
                let value_text = serde_json::to_string(&value).unwrap_or_else(|_| "null".into());
                self.event_buf.push_str(&value_text);
            }
        }
        self.world.emit(
            "script.event",
            self.entity_id,
            None,
            self.event_buf.as_str(),
        );
        if self.state.last_events.len() == MAX_SCRIPT_EVENTS {
            self.state.last_events.remove(0);
        }
        self.state.last_events.push(ScriptEvent {
            tick: self.tick.tick,
            entity_id: self.entity_id.to_owned(),
            name: name.to_owned(),
            value,
        });
        Ok(())
    }

    fn play_cue(&mut self, cue: &str) -> Result<(), String> {
        if !is_valid_script_name(cue) {
            return Err(format!("Invalid audio cue name '{cue}'"));
        }
        if self.state.last_cues.len() == MAX_SCRIPT_CUES {
            self.state.last_cues.remove(0);
        }
        self.state.last_cues.push(ScriptCueRequest {
            entity_id: self.entity_id.to_owned(),
            cue: cue.to_owned(),
            tick: self.tick.tick,
        });
        // Dispatch to an active registered AudioMixer if present without hard-requiring AudioPlugin.
        if self.world.has_component_type::<AudioMixer>() {
            let mixer_match =
                self.world
                    .iter_handles::<AudioMixer>()
                    .find_map(|(handle, mixer)| {
                        if !self.is_handle_active_fast(handle) {
                            return None;
                        }
                        let sound_cue = mixer.cues.get(cue)?;
                        let id = self.world.entity_id(handle)?;
                        Some((id.to_owned(), sound_cue.spatial.is_some()))
                    });
            if let Some((mixer_id, is_spatial)) = mixer_match {
                let options = AudioPlayOptions {
                    position: is_spatial.then(|| {
                        self.cached_transform
                            .as_ref()
                            .map_or([0.0; 3], |t| t.translation)
                    }),
                    gain: 1.0,
                };
                let _ = engine_audio::audio_mixer::play_cue(self.world, &mixer_id, cue, options);
            }
        }
        Ok(())
    }

    fn set_color(&mut self, color: [f64; 3]) -> Result<bool, String> {
        self.set_color_impl(color)
    }

    fn set_emissive(&mut self, emissive: [f64; 3]) -> Result<bool, String> {
        self.set_emissive_impl(emissive)
    }

    fn set_sprite_tint(&mut self, tint: [f64; 4]) -> Result<bool, String> {
        self.set_sprite_tint_impl(tint)
    }

    fn set_ui_text(&mut self, entity_id: &str, text: &str) -> Result<bool, String> {
        self.set_ui_text_impl(entity_id, text)
    }
    fn trigger_camera_shake(&mut self, intensity: f64) -> Result<bool, String> {
        if !intensity.is_finite() || intensity < 0.0 {
            return Err("trigger_camera_shake intensity must be finite and >= 0".into());
        }
        let amount = canonical_f32(intensity.clamp(0.0, 1.0) as f32);
        if amount <= 0.0 {
            return Ok(false);
        }
        let count = crate::trigger_camera_shakes(self.world, amount);
        Ok(count > 0)
    }

    fn set_active(&mut self, active: bool) -> Result<(), String> {
        if self
            .world
            .get_by_handle::<Activation>(self.entity_handle)
            .is_some_and(|a| a.enabled == active)
        {
            return Ok(());
        }
        self.set_activation_override(self.entity_id, active)
    }

    fn set_entity_active(&mut self, entity_id: &str, active: bool) -> Result<bool, String> {
        let Some(handle) = (!entity_id.is_empty())
            .then(|| self.resolve_handle(entity_id))
            .flatten()
        else {
            return Ok(false);
        };
        if self
            .world
            .get_by_handle::<Activation>(handle)
            .is_some_and(|a| a.enabled == active)
        {
            return Ok(true);
        }
        self.set_activation_override(entity_id, active)?;
        Ok(true)
    }

    fn set_visible(&mut self, entity_id: &str, visible: bool) -> Result<bool, String> {
        self.set_visible_impl(entity_id, visible)
    }

    fn spawn_primitive(
        &mut self,
        kind: &str,
        pos: [f64; 3],
        label: Option<&str>,
        color: Option<[f64; 3]>,
        scale: Option<[f64; 3]>,
    ) -> Result<String, String> {
        self.spawn_primitive_impl(kind, pos, label, color, scale)
    }

    fn despawn_entity(&mut self, entity_id: &str) -> Result<bool, String> {
        self.despawn_entity_impl(entity_id)
    }
    fn despawn_self(&mut self) {
        self.despawn_requested = true;
    }
}
