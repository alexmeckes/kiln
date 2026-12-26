//! Dense per-tick variable/global/cooldown stores, variable name interner, and pooled
//! label cache for zero-allocation steady-state script ticks.

use crate::script_vm::eval::HostValueTag;
use crate::script_vm::{
    MAX_SAFE_INT, MAX_SCRIPT_ENTITIES_WITH_VARS, MAX_SCRIPT_ENTITY_VARS, MAX_SCRIPT_GLOBALS,
    MAX_SCRIPT_STRING_BYTES, ScriptState, ScriptValue, canonical_f64, is_finite_wire_f64,
    is_valid_script_name, is_valid_script_string, validate_script_value,
};
use engine_core::{EngineWorld, EntityHandle, Transform};
use std::collections::{BTreeMap, HashMap};
use std::hash::{BuildHasher, Hasher};
use std::sync::Arc;

/// Fast deterministic 64-bit FxHash over an arbitrary byte slice (8-byte stride).
#[inline]
pub(super) fn fx_hash_bytes(bytes: &[u8]) -> u64 {
    const K: u64 = 0x517c_c1b7_2722_0a95;
    let mut h = bytes.len() as u64;
    let (chunks, rem) = bytes.as_chunks::<8>();
    for &chunk in chunks {
        let word = u64::from_le_bytes(chunk);
        h = (h.rotate_left(5) ^ word).wrapping_mul(K);
    }
    if !rem.is_empty() {
        let mut tail = 0u64;
        for (i, &b) in rem.iter().enumerate() {
            tail |= u64::from(b) << (i * 8);
        }
        h = (h.rotate_left(5) ^ tail).wrapping_mul(K);
    }
    h
}

/// Cross-tick cache coherence key for `ScriptState` dense shadows.
///
/// Any external mutation to `ScriptState` (`set_script_global`, `emit_script_signal`,
/// `resource_mut::<ScriptState>`, `restore`, `edited_candidate`), structural spawn/despawn
/// outside `step_scripts`, world switch, or interner reset changes this key and forces a
/// clean lazy reload from canonical `ScriptState`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ScriptStateWarmKey {
    pub(super) world_instance_id: u64,
    pub(super) world_swap_epoch: u64,
    pub(super) topology_epoch: u64,
    pub(super) script_state_version: u64,
    pub(super) interner_epoch: u64,
}

impl ScriptStateWarmKey {
    #[inline]
    pub(super) fn capture(world: &EngineWorld, interner_epoch: u64) -> Option<Self> {
        let script_state_version =
            world.resource_version_by_name(crate::script_vm::SCRIPT_STATE)?;
        Some(Self {
            world_instance_id: world.world_instance_id(),
            world_swap_epoch: world.world_swap_epoch(),
            topology_epoch: world.topology_epoch(),
            script_state_version,
            interner_epoch,
        })
    }
}

/// Fast, zero-dependency, deterministic non-cryptographic FxHash for internal caches/interners.
#[derive(Clone, Copy, Default)]
pub(super) struct FxBuildHasher;

pub(super) struct FxHasher {
    hash: u64,
}

impl BuildHasher for FxBuildHasher {
    type Hasher = FxHasher;

    #[inline(always)]
    fn build_hasher(&self) -> Self::Hasher {
        FxHasher { hash: 0 }
    }
}

impl Hasher for FxHasher {
    #[inline(always)]
    fn finish(&self) -> u64 {
        self.hash
    }

    #[inline(always)]
    fn write(&mut self, bytes: &[u8]) {
        const K: u64 = 0x517c_c1b7_2722_0a95;
        let mut h = self.hash;
        let (chunks, rem) = bytes.as_chunks::<8>();
        for &chunk in chunks {
            let word = u64::from_ne_bytes(chunk);
            h = (h.rotate_left(5) ^ word).wrapping_mul(K);
        }
        if !rem.is_empty() {
            let mut tail = 0u64;
            for (i, &b) in rem.iter().enumerate() {
                tail |= u64::from(b) << (i * 8);
            }
            h = (h.rotate_left(5) ^ tail).wrapping_mul(K);
        }
        self.hash = h;
    }

    #[inline(always)]
    fn write_usize(&mut self, i: usize) {
        const K: u64 = 0x517c_c1b7_2722_0a95;
        self.hash = (self.hash.rotate_left(5) ^ (i as u64)).wrapping_mul(K);
    }
}

/// Sentinel indicating a string literal could not be interned into a dense `u16` VarId.
pub(super) const INVALID_VAR_ID: u16 = u16::MAX;
const MAX_INTERNED_VARS: usize = 4_096;

/// Thread-local variable/global/cooldown name interner mapping strings to compact `u16` IDs.
#[derive(Default)]
pub(super) struct VarInterner {
    pub(super) names: Vec<Arc<str>>,
    pub(super) valid_names: Vec<bool>,
    valid_global_keys: Vec<bool>,
    pub(super) is_cd_prefix: Vec<bool>,
    lookup: HashMap<Arc<str>, u16, FxBuildHasher>,
    pub(super) epoch: u64,
}

impl VarInterner {
    #[inline]
    pub(super) fn get(&self, name: &str) -> Option<u16> {
        self.lookup.get(name).copied()
    }

    pub(super) fn intern(&mut self, name: &str) -> u16 {
        if let Some(&id) = self.lookup.get(name) {
            return id;
        }
        if self.names.len() >= (INVALID_VAR_ID as usize) {
            return INVALID_VAR_ID;
        }
        let id = self.names.len() as u16;
        let arc: Arc<str> = Arc::from(name);
        self.names.push(Arc::clone(&arc));
        self.valid_names.push(is_valid_script_name(name));
        self.valid_global_keys
            .push(crate::script_vm::is_valid_global_key(name));
        self.is_cd_prefix.push(name.starts_with("__cd:"));
        self.lookup.insert(arc, id);
        id
    }

    pub(super) fn intern_program_strings(&mut self, strings: &[Box<str>]) -> Arc<[u16]> {
        let mut ids = Vec::with_capacity(strings.len());
        for s in strings {
            ids.push(self.intern(s));
        }
        Arc::from(ids)
    }

    pub(super) fn maybe_reset_if_oversized(&mut self) {
        if self.names.len() > MAX_INTERNED_VARS {
            self.names.clear();
            self.valid_names.clear();
            self.valid_global_keys.clear();
            self.is_cd_prefix.clear();
            self.lookup.clear();
            self.epoch = self.epoch.wrapping_add(1);
        }
    }
}

/// Compact `Copy` scalar slot backing [`DenseGlobalsStore`] and [`DenseEntityVarsStore`].
///
/// String payloads live in a parallel pooled `Vec<String>` whose heap buffers are retained
/// across ticks so loading, reading, updating, and flushing string variables does zero heap
/// allocations in steady state.
#[derive(Clone, Copy, Debug, Default)]
pub(super) enum DenseVal {
    #[default]
    Empty,
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Vec2([f64; 2]),
    Vec3([f64; 3]),
    Str,
}

impl DenseVal {
    #[inline]
    pub(super) fn is_empty(self) -> bool {
        matches!(self, Self::Empty)
    }

    #[inline]
    pub(super) fn bit_eq_scalar(self, other: Self) -> bool {
        match (self, other) {
            (Self::Null, Self::Null) => true,
            (Self::Bool(a), Self::Bool(b)) => a == b,
            (Self::Int(a), Self::Int(b)) => a == b,
            (Self::Float(a), Self::Float(b)) => a.to_bits() == b.to_bits(),
            (Self::Vec2([ax, ay]), Self::Vec2([bx, by])) => {
                ax.to_bits() == bx.to_bits() && ay.to_bits() == by.to_bits()
            }
            (Self::Vec3([ax, ay, az]), Self::Vec3([bx, by, bz])) => {
                ax.to_bits() == bx.to_bits()
                    && ay.to_bits() == by.to_bits()
                    && az.to_bits() == bz.to_bits()
            }
            _ => false,
        }
    }

    #[inline]
    pub(super) fn to_script(self, str_buf: &str) -> ScriptValue {
        match self {
            Self::Empty | Self::Null => ScriptValue::Null,
            Self::Bool(b) => ScriptValue::Bool(b),
            Self::Int(i) => ScriptValue::Int(i),
            Self::Float(f) => ScriptValue::Float(f),
            Self::Vec2(v) => ScriptValue::Vec2(v),
            Self::Vec3(v) => ScriptValue::Vec3(v),
            Self::Str => ScriptValue::Str(str_buf.to_owned()),
        }
    }

    #[inline]
    pub(super) fn read_into(self, str_buf: &str, out_str: &mut String) -> Option<HostValueTag> {
        match self {
            Self::Empty => None,
            Self::Null => Some(HostValueTag::Null),
            Self::Bool(b) => Some(HostValueTag::Bool(b)),
            Self::Int(i) => Some(HostValueTag::Int(i)),
            Self::Float(f) => Some(HostValueTag::Float(f)),
            Self::Vec2(v) => Some(HostValueTag::Vec2(v)),
            Self::Vec3(v) => Some(HostValueTag::Vec3(v)),
            Self::Str => {
                out_str.push_str(str_buf);
                Some(HostValueTag::StrInBuf)
            }
        }
    }

    #[inline]
    pub(super) fn write_to_script_slot(self, str_buf: &str, slot: &mut ScriptValue) {
        match self {
            Self::Str => {
                if let ScriptValue::Str(dst) = slot {
                    dst.clear();
                    dst.push_str(str_buf);
                } else {
                    *slot = ScriptValue::Str(str_buf.to_owned());
                }
            }
            other => *slot = other.to_script(str_buf),
        }
    }

    #[inline]
    pub(super) fn from_validated_tag(tag: HostValueTag) -> Result<Self, String> {
        match tag {
            HostValueTag::Null | HostValueTag::StrInBuf => Ok(Self::Null),
            HostValueTag::Bool(b) => Ok(Self::Bool(b)),
            HostValueTag::Int(i) => {
                if (-MAX_SAFE_INT..=MAX_SAFE_INT).contains(&i) {
                    Ok(Self::Int(i))
                } else {
                    Err(format!(
                        "Script integer {i} exceeds JS-safe wire range +/-{MAX_SAFE_INT}"
                    ))
                }
            }
            HostValueTag::Float(f) => {
                if is_finite_wire_f64(f) {
                    Ok(Self::Float(canonical_f64(f)))
                } else {
                    Err("Script float must be finite and within JS-safe wire bounds".into())
                }
            }
            HostValueTag::Vec2([x, y]) => {
                if is_finite_wire_f64(x) && is_finite_wire_f64(y) {
                    Ok(Self::Vec2([canonical_f64(x), canonical_f64(y)]))
                } else {
                    Err("Script vec2 components must be finite and within wire bounds".into())
                }
            }
            HostValueTag::Vec3([x, y, z]) => {
                if is_finite_wire_f64(x) && is_finite_wire_f64(y) && is_finite_wire_f64(z) {
                    Ok(Self::Vec3([
                        canonical_f64(x),
                        canonical_f64(y),
                        canonical_f64(z),
                    ]))
                } else {
                    Err("Script vec3 components must be finite and within wire bounds".into())
                }
            }
        }
    }

    #[inline]
    pub(super) fn load_from_script(val: &ScriptValue, str_buf: &mut String) -> Self {
        match val {
            ScriptValue::Null => Self::Null,
            ScriptValue::Bool(b) => Self::Bool(*b),
            ScriptValue::Int(i) => Self::Int(*i),
            ScriptValue::Float(f) => Self::Float(*f),
            ScriptValue::Vec2(v) => Self::Vec2(*v),
            ScriptValue::Vec3(v) => Self::Vec3(*v),
            ScriptValue::Str(s) => {
                str_buf.clear();
                str_buf.push_str(s);
                Self::Str
            }
        }
    }
}

/// Lazily loaded, cross-tick warm dense shadow of `ScriptState::globals` + handle-keyed
/// cooldown table.
///
/// Only loads from `ScriptState::globals` on first global/cooldown access when cold, stays
/// warm across consecutive ticks while [`ScriptStateWarmKey`] matches, and writes back ONLY
/// dirty entries to `ScriptState::globals` so `state_hash()` remains 100% bit-identical.
#[derive(Default)]
pub(super) struct DenseGlobalsStore {
    pub(super) loaded: bool,
    pub(super) has_unshadowed_writes: bool,
    pub(super) warm_key: Option<ScriptStateWarmKey>,
    /// Non-cooldown globals indexed by `VarId(u16)`.
    slots: Vec<DenseVal>,
    /// Pooled string backing buffers parallel to `slots` (never dropped across ticks).
    str_bufs: Vec<String>,
    loaded_ids: Vec<u16>,
    pub(super) dirty_ids: Vec<u16>,
    dirty_flags: Vec<bool>,
    /// Live-entity cooldowns indexed by `EntityHandle::index()` -> `Vec<(cd_var_id, last_tick)>`.
    pub(super) cooldowns_by_handle: Vec<Vec<(u16, i64)>>,
    pub(super) cooldown_handles_used: Vec<usize>,
    pub(super) dirty_cooldowns: Vec<(EntityHandle, u16, i64)>,
    /// Exact key count matching `ScriptState::globals.len()` for capacity enforcement.
    pub(super) total_count: usize,
    cd_key_buf: String,
}

impl DenseGlobalsStore {
    fn ensure_var_capacity(&mut self, len: usize) {
        if self.slots.len() < len {
            self.slots.resize(len, DenseVal::Empty);
        }
        if self.str_bufs.len() < len {
            self.str_bufs.resize_with(len, String::new);
        }
        if self.dirty_flags.len() < len {
            self.dirty_flags.resize(len, false);
        }
    }

    #[inline]
    pub(super) fn sync_warm_key(&mut self, current: Option<ScriptStateWarmKey>) {
        if self.loaded && (self.has_unshadowed_writes || self.warm_key != current) {
            self.invalidate_and_clear();
        }
    }

    #[inline(always)]
    pub(super) fn ensure_loaded(
        &mut self,
        world: &EngineWorld,
        entity_handles: &[EntityHandle],
        state: &ScriptState,
        interner: &mut VarInterner,
    ) {
        if !self.loaded {
            self.load_from_state(world, entity_handles, state, interner);
        }
    }

    #[inline(never)]
    pub(super) fn load_from_state(
        &mut self,
        world: &EngineWorld,
        entity_handles: &[EntityHandle],
        state: &ScriptState,
        interner: &mut VarInterner,
    ) {
        if self.loaded {
            self.invalidate_and_clear();
        }
        self.loaded = true;
        self.has_unshadowed_writes = false;
        self.total_count = state.globals.len();
        if state.globals.is_empty() {
            return;
        }
        let mut last_cd: Option<(&str, u16)> = None;
        let mut last_uuid: Option<(&str, EntityHandle)> = None;
        let mut handle_cursor = 0usize;
        for (key, val) in &state.globals {
            if let Some(rest) = key.strip_prefix("__cd:")
                && let Some((uuid, cd_name)) = rest.split_once(':')
                && let ScriptValue::Int(last) = *val
                && last >= 0
            {
                let handle = if let Some((cached_uuid, cached_handle)) = last_uuid
                    && cached_uuid == uuid
                {
                    Some(cached_handle)
                } else {
                    while handle_cursor < entity_handles.len() {
                        let cand = entity_handles[handle_cursor];
                        match world.entity_id(cand) {
                            Some(cand_id) if cand_id < uuid => handle_cursor += 1,
                            _ => break,
                        }
                    }
                    let resolved = if handle_cursor < entity_handles.len()
                        && world.entity_id(entity_handles[handle_cursor]) == Some(uuid)
                    {
                        Some(entity_handles[handle_cursor])
                    } else {
                        world.entity_handle(uuid)
                    };
                    if let Some(h) = resolved {
                        last_uuid = Some((uuid, h));
                    }
                    resolved
                };
                if let Some(handle) = handle {
                    let cd_id = if let Some((cached_name, cached_id)) = last_cd
                        && cached_name == cd_name
                    {
                        cached_id
                    } else {
                        let id = interner.intern(cd_name);
                        last_cd = Some((cd_name, id));
                        id
                    };
                    if cd_id != INVALID_VAR_ID {
                        let h_idx = handle.index();
                        if self.cooldowns_by_handle.len() <= h_idx {
                            self.cooldowns_by_handle.resize_with(h_idx + 1, Vec::new);
                        }
                        let list = &mut self.cooldowns_by_handle[h_idx];
                        if list.is_empty() {
                            self.cooldown_handles_used.push(h_idx);
                        }
                        list.push((cd_id, last));
                        continue;
                    }
                }
            }
            let var_id = interner.intern(key);
            if var_id != INVALID_VAR_ID {
                self.ensure_var_capacity(var_id as usize + 1);
                let idx = var_id as usize;
                if self.slots[idx].is_empty() {
                    self.loaded_ids.push(var_id);
                }
                self.slots[idx] = DenseVal::load_from_script(val, &mut self.str_bufs[idx]);
            }
        }
    }

    #[inline]
    pub(super) fn cooldown_last_tick(&self, handle: EntityHandle, cd_id: u16) -> Option<i64> {
        self.cooldowns_by_handle
            .get(handle.index())?
            .iter()
            .find(|(id, _)| *id == cd_id)
            .map(|(_, last)| *last)
    }

    pub(super) fn apply_cooldown_write(
        &mut self,
        handle: EntityHandle,
        cd_id: u16,
        last_tick: i64,
    ) -> Result<(), String> {
        let h_idx = handle.index();
        if let Some(list) = self.cooldowns_by_handle.get_mut(h_idx)
            && let Some(entry) = list.iter_mut().find(|(id, _)| *id == cd_id)
        {
            entry.1 = last_tick;
            self.dirty_cooldowns.push((handle, cd_id, last_tick));
            return Ok(());
        }
        if self.total_count >= MAX_SCRIPT_GLOBALS {
            return Err(format!(
                "ScriptState globals capacity ({MAX_SCRIPT_GLOBALS}) exceeded"
            ));
        }
        self.total_count += 1;
        if self.cooldowns_by_handle.len() <= h_idx {
            self.cooldowns_by_handle.resize_with(h_idx + 1, Vec::new);
        }
        let list = &mut self.cooldowns_by_handle[h_idx];
        if list.is_empty() {
            self.cooldown_handles_used.push(h_idx);
        }
        list.push((cd_id, last_tick));
        self.dirty_cooldowns.push((handle, cd_id, last_tick));
        Ok(())
    }

    #[inline]
    pub(super) fn get_by_id(&self, var_id: u16) -> Option<ScriptValue> {
        let idx = var_id as usize;
        let slot = *self.slots.get(idx)?;
        if slot.is_empty() {
            None
        } else {
            Some(slot.to_script(self.str_bufs[idx].as_str()))
        }
    }

    #[inline(always)]
    pub(super) fn read_by_id_into(
        &self,
        var_id: u16,
        out_str: &mut String,
    ) -> Option<HostValueTag> {
        let idx = var_id as usize;
        match *self.slots.get(idx)? {
            DenseVal::Empty => None,
            DenseVal::Null => Some(HostValueTag::Null),
            DenseVal::Bool(b) => Some(HostValueTag::Bool(b)),
            DenseVal::Int(i) => Some(HostValueTag::Int(i)),
            DenseVal::Float(f) => Some(HostValueTag::Float(f)),
            DenseVal::Vec2(v) => Some(HostValueTag::Vec2(v)),
            DenseVal::Vec3(v) => Some(HostValueTag::Vec3(v)),
            DenseVal::Str => {
                out_str.push_str(self.str_bufs[idx].as_str());
                Some(HostValueTag::StrInBuf)
            }
        }
    }

    #[inline]
    pub(super) fn set_tag_by_id(
        &mut self,
        var_id: u16,
        tag: HostValueTag,
        interner: &VarInterner,
    ) -> Result<(), String> {
        let idx = var_id as usize;
        if !interner.valid_global_keys[idx] {
            return Err(format!(
                "Invalid global variable name '{}'",
                interner.names[idx]
            ));
        }
        let next = DenseVal::from_validated_tag(tag)?;
        if self.slots.len() <= idx {
            self.ensure_var_capacity(idx + 1);
        }
        let cur = self.slots[idx];
        if cur.is_empty() {
            if self.total_count >= MAX_SCRIPT_GLOBALS {
                return Err(format!(
                    "ScriptState globals capacity ({MAX_SCRIPT_GLOBALS}) exceeded"
                ));
            }
            self.total_count += 1;
            self.loaded_ids.push(var_id);
        } else if cur.bit_eq_scalar(next) {
            return Ok(());
        }
        self.slots[idx] = next;
        if !self.dirty_flags[idx] {
            self.dirty_flags[idx] = true;
            self.dirty_ids.push(var_id);
        }
        Ok(())
    }

    pub(super) fn set_by_id(
        &mut self,
        var_id: u16,
        value: ScriptValue,
        interner: &VarInterner,
    ) -> Result<(), String> {
        let idx = var_id as usize;
        if !interner.valid_global_keys[idx] {
            return Err(format!(
                "Invalid global variable name '{}'",
                interner.names[idx]
            ));
        }
        let value = value.canonicalize();
        validate_script_value(&value)?;
        self.ensure_var_capacity(idx + 1);
        let was_empty = self.slots[idx].is_empty();
        if was_empty {
            if self.total_count >= MAX_SCRIPT_GLOBALS {
                return Err(format!(
                    "ScriptState globals capacity ({MAX_SCRIPT_GLOBALS}) exceeded"
                ));
            }
            self.total_count += 1;
            self.loaded_ids.push(var_id);
        } else {
            match &value {
                ScriptValue::Str(s) => {
                    if matches!(self.slots[idx], DenseVal::Str) && self.str_bufs[idx] == *s {
                        return Ok(());
                    }
                }
                other => {
                    let next = match *other {
                        ScriptValue::Null => DenseVal::Null,
                        ScriptValue::Bool(b) => DenseVal::Bool(b),
                        ScriptValue::Int(i) => DenseVal::Int(i),
                        ScriptValue::Float(f) => DenseVal::Float(f),
                        ScriptValue::Vec2(v) => DenseVal::Vec2(v),
                        ScriptValue::Vec3(v) => DenseVal::Vec3(v),
                        ScriptValue::Str(_) => unreachable!(),
                    };
                    if self.slots[idx].bit_eq_scalar(next) {
                        return Ok(());
                    }
                }
            }
        }
        self.slots[idx] = DenseVal::load_from_script(&value, &mut self.str_bufs[idx]);
        if !self.dirty_flags[idx] {
            self.dirty_flags[idx] = true;
            self.dirty_ids.push(var_id);
        }
        Ok(())
    }

    pub(super) fn set_str_by_id(
        &mut self,
        var_id: u16,
        val: &str,
        interner: &VarInterner,
    ) -> Result<(), String> {
        let idx = var_id as usize;
        if !interner.valid_global_keys[idx] {
            return Err(format!(
                "Invalid global variable name '{}'",
                interner.names[idx]
            ));
        }
        if !is_valid_script_string(val) {
            return Err(format!(
                "Script string must be at most {MAX_SCRIPT_STRING_BYTES} printable bytes"
            ));
        }
        self.ensure_var_capacity(idx + 1);
        if self.slots[idx].is_empty() {
            if self.total_count >= MAX_SCRIPT_GLOBALS {
                return Err(format!(
                    "ScriptState globals capacity ({MAX_SCRIPT_GLOBALS}) exceeded"
                ));
            }
            self.total_count += 1;
            self.loaded_ids.push(var_id);
        } else if matches!(self.slots[idx], DenseVal::Str) && self.str_bufs[idx] == val {
            return Ok(());
        }
        self.str_bufs[idx].clear();
        self.str_bufs[idx].push_str(val);
        self.slots[idx] = DenseVal::Str;
        if !self.dirty_flags[idx] {
            self.dirty_flags[idx] = true;
            self.dirty_ids.push(var_id);
        }
        Ok(())
    }

    pub(super) fn cooldown_ready(
        &mut self,
        handle: EntityHandle,
        cd_id: u16,
        current_tick: u64,
        interval: u64,
    ) -> Result<bool, String> {
        let h_idx = handle.index();
        if let Some(list) = self.cooldowns_by_handle.get_mut(h_idx)
            && let Some(entry) = list.iter_mut().find(|(id, _)| *id == cd_id)
        {
            if current_tick.saturating_sub(entry.1 as u64) >= interval {
                let next = current_tick as i64;
                entry.1 = next;
                self.dirty_cooldowns.push((handle, cd_id, next));
                return Ok(true);
            }
            return Ok(false);
        }
        // First time this entity triggers this cooldown -> inserts a new global key.
        if self.total_count >= MAX_SCRIPT_GLOBALS {
            return Err(format!(
                "ScriptState globals capacity ({MAX_SCRIPT_GLOBALS}) exceeded"
            ));
        }
        self.total_count += 1;
        if self.cooldowns_by_handle.len() <= h_idx {
            self.cooldowns_by_handle.resize_with(h_idx + 1, Vec::new);
        }
        let list = &mut self.cooldowns_by_handle[h_idx];
        if list.is_empty() {
            self.cooldown_handles_used.push(h_idx);
        }
        let next = current_tick as i64;
        list.push((cd_id, next));
        self.dirty_cooldowns.push((handle, cd_id, next));
        Ok(true)
    }

    pub(super) fn flush_cooldowns_for_handle(
        &mut self,
        target: EntityHandle,
        uuid: &str,
        state: &mut ScriptState,
        interner: &VarInterner,
    ) {
        use std::fmt::Write as _;
        let mut write_idx = 0usize;
        for read_idx in 0..self.dirty_cooldowns.len() {
            let entry = self.dirty_cooldowns[read_idx];
            if entry.0 == target {
                let cd_name = interner.names[entry.1 as usize].as_ref();
                self.cd_key_buf.clear();
                let _ = write!(&mut self.cd_key_buf, "__cd:{uuid}:{cd_name}");
                let val = ScriptValue::Int(entry.2);
                if let Some(slot) = state.globals.get_mut(self.cd_key_buf.as_str()) {
                    *slot = val;
                } else {
                    state.globals.insert(self.cd_key_buf.clone(), val);
                }
            } else {
                self.dirty_cooldowns[write_idx] = entry;
                write_idx += 1;
            }
        }
        self.dirty_cooldowns.truncate(write_idx);
        if let Some(list) = self.cooldowns_by_handle.get_mut(target.index()) {
            list.clear();
        }
    }

    /// Flush only dirty globals & dirty cooldowns to `state.globals` while keeping the
    /// dense shadow warm across consecutive ticks.
    pub(super) fn flush_dirty_to_state(
        &mut self,
        world: &EngineWorld,
        state: &mut ScriptState,
        interner: &VarInterner,
    ) {
        if !self.loaded {
            return;
        }
        use std::fmt::Write as _;
        if !self.dirty_ids.is_empty() {
            for &var_id in &self.dirty_ids {
                let idx = var_id as usize;
                self.dirty_flags[idx] = false;
                let val = self.slots[idx];
                if !val.is_empty() {
                    let name = interner.names[idx].as_ref();
                    let str_buf = self.str_bufs[idx].as_str();
                    if let Some(slot) = state.globals.get_mut(name) {
                        val.write_to_script_slot(str_buf, slot);
                    } else {
                        state
                            .globals
                            .insert(name.to_owned(), val.to_script(str_buf));
                    }
                }
            }
            self.dirty_ids.clear();
        }

        if !self.dirty_cooldowns.is_empty() {
            for &(handle, cd_id, last_tick) in &self.dirty_cooldowns {
                if let Some(uuid) = world.entity_id(handle) {
                    let cd_name = interner.names[cd_id as usize].as_ref();
                    self.cd_key_buf.clear();
                    let _ = write!(&mut self.cd_key_buf, "__cd:{uuid}:{cd_name}");
                    let val = ScriptValue::Int(last_tick);
                    if let Some(slot) = state.globals.get_mut(self.cd_key_buf.as_str()) {
                        *slot = val;
                    } else {
                        state.globals.insert(self.cd_key_buf.clone(), val);
                    }
                }
            }
            self.dirty_cooldowns.clear();
        }
    }

    pub(super) fn invalidate_and_clear(&mut self) {
        for &var_id in &self.dirty_ids {
            self.dirty_flags[var_id as usize] = false;
        }
        self.dirty_ids.clear();
        self.dirty_cooldowns.clear();
        for &var_id in &self.loaded_ids {
            self.slots[var_id as usize] = DenseVal::Empty;
        }
        self.loaded_ids.clear();
        for &h_idx in &self.cooldown_handles_used {
            self.cooldowns_by_handle[h_idx].clear();
        }
        self.cooldown_handles_used.clear();
        self.total_count = 0;
        self.loaded = false;
        self.has_unshadowed_writes = false;
        self.warm_key = None;
    }

    pub(super) fn flush_and_clear(
        &mut self,
        world: &EngineWorld,
        state: &mut ScriptState,
        interner: &VarInterner,
    ) {
        self.flush_dirty_to_state(world, state, interner);
        self.invalidate_and_clear();
    }

    pub(super) fn cap(&mut self) {
        if !self.loaded && self.cooldowns_by_handle.len() > 2_048 {
            self.cooldowns_by_handle.truncate(2_048);
            self.cooldowns_by_handle.shrink_to_fit();
        }
        if self.cd_key_buf.capacity() > 160 {
            self.cd_key_buf.clear();
            self.cd_key_buf.shrink_to_fit();
        }
        for s in &mut self.str_bufs {
            if s.capacity() > MAX_SCRIPT_STRING_BYTES {
                s.clear();
                s.shrink_to_fit();
            }
        }
    }
}

const MAX_ENTITY_VAR_SHADOW_SLOTS: usize = 16_384;

/// Per-handle dense shadow of one entity's `ScriptState::entity_vars[id]` entries.
/// Retains loaded slots across ticks while [`ScriptStateWarmKey`] is unchanged and flushes
/// ONLY dirty variable slots back to canonical `ScriptState::entity_vars`.
#[derive(Default)]
pub(super) struct EntityVarBucket {
    pub(super) loaded: bool,
    pub(super) existed_in_state: bool,
    pub(super) any_dirty: bool,
    pub(super) var_ids: Vec<u16>,
    pub(super) vals: Vec<DenseVal>,
    pub(super) strs: Vec<String>,
    pub(super) dirty: Vec<bool>,
}

impl EntityVarBucket {
    fn clear(&mut self) {
        self.loaded = false;
        self.existed_in_state = false;
        self.any_dirty = false;
        self.var_ids.clear();
        self.vals.clear();
        self.dirty.clear();
    }

    #[inline]
    pub(super) fn find_pos(&self, var_id: u16) -> Option<usize> {
        self.var_ids.iter().position(|&id| id == var_id)
    }

    #[inline]
    pub(super) fn get_by_id(&self, var_id: u16) -> Option<ScriptValue> {
        let pos = self.find_pos(var_id)?;
        Some(self.vals[pos].to_script(self.strs[pos].as_str()))
    }

    #[inline]
    pub(super) fn read_by_id_into(
        &self,
        var_id: u16,
        out_str: &mut String,
    ) -> Option<HostValueTag> {
        let pos = self.find_pos(var_id)?;
        self.vals[pos].read_into(self.strs[pos].as_str(), out_str)
    }

    #[inline]
    pub(super) fn var_count(&self) -> usize {
        self.var_ids.len()
    }
}

/// Cross-tick per-handle dense shadow of `ScriptState::entity_vars`.
#[derive(Default)]
pub(super) struct EntityVarsShadow {
    pub(super) warm_key: Option<ScriptStateWarmKey>,
    pub(super) has_unshadowed_writes: bool,
    buckets: Vec<EntityVarBucket>,
    used_handles: Vec<usize>,
}

impl EntityVarsShadow {
    #[inline]
    pub(super) fn sync_warm_key(&mut self, current: Option<ScriptStateWarmKey>) {
        if !self.used_handles.is_empty() && (self.has_unshadowed_writes || self.warm_key != current)
        {
            self.invalidate_all();
        }
    }

    pub(super) fn invalidate_all(&mut self) {
        for &h_idx in &self.used_handles {
            if let Some(bucket) = self.buckets.get_mut(h_idx) {
                bucket.clear();
            }
        }
        self.used_handles.clear();
        self.has_unshadowed_writes = false;
        self.warm_key = None;
    }

    #[inline]
    pub(super) fn invalidate_handle(&mut self, handle: EntityHandle) {
        if let Some(bucket) = self.buckets.get_mut(handle.index()) {
            bucket.clear();
        }
    }

    #[inline]
    pub(super) fn get_loaded_bucket(&self, handle: EntityHandle) -> Option<&EntityVarBucket> {
        self.buckets.get(handle.index()).filter(|b| b.loaded)
    }

    pub(super) fn ensure_loaded(
        &mut self,
        handle: EntityHandle,
        entity_id: &str,
        state: &ScriptState,
        interner: &mut VarInterner,
    ) -> Option<&mut EntityVarBucket> {
        let h_idx = handle.index();
        if h_idx >= MAX_ENTITY_VAR_SHADOW_SLOTS {
            return None;
        }
        if self.buckets.len() <= h_idx {
            self.buckets
                .resize_with(h_idx + 1, EntityVarBucket::default);
        }
        let bucket = &mut self.buckets[h_idx];
        if !bucket.loaded {
            bucket.loaded = true;
            bucket.any_dirty = false;
            bucket.var_ids.clear();
            bucket.vals.clear();
            bucket.dirty.clear();
            self.used_handles.push(h_idx);
            if let Some(row) = state.entity_vars.get_row(handle, entity_id) {
                bucket.existed_in_state = true;
                for (k, v) in row.iter() {
                    let id = interner.intern(k);
                    if id != INVALID_VAR_ID {
                        let pos = bucket.var_ids.len();
                        if bucket.strs.len() <= pos {
                            bucket.strs.resize_with(pos + 1, String::new);
                        }
                        let dv = DenseVal::load_from_script(v, &mut bucket.strs[pos]);
                        bucket.var_ids.push(id);
                        bucket.vals.push(dv);
                        bucket.dirty.push(false);
                    }
                }
            } else {
                bucket.existed_in_state = false;
            }
        }
        Some(bucket)
    }

    pub(super) fn set_tag_by_id(
        &mut self,
        handle: EntityHandle,
        entity_id: &str,
        var_id: u16,
        tag: HostValueTag,
        state: &ScriptState,
        interner: &mut VarInterner,
    ) -> Result<(), String> {
        let idx = var_id as usize;
        if !interner.valid_names[idx] {
            return Err(format!(
                "Invalid entity variable name '{}'",
                interner.names[idx]
            ));
        }
        let next = DenseVal::from_validated_tag(tag)?;
        let entities_with_vars_len = state.entity_vars.row_count();
        let Some(bucket) = self.ensure_loaded(handle, entity_id, state, interner) else {
            return Err("Entity handle exceeded shadow var capacity".into());
        };
        if let Some(pos) = bucket.find_pos(var_id) {
            if bucket.vals[pos].bit_eq_scalar(next) {
                return Ok(());
            }
            bucket.vals[pos] = next;
            bucket.dirty[pos] = true;
            bucket.any_dirty = true;
            return Ok(());
        }
        if !bucket.existed_in_state
            && bucket.var_ids.is_empty()
            && entities_with_vars_len >= MAX_SCRIPT_ENTITIES_WITH_VARS
        {
            return Err(format!(
                "ScriptState entity_vars entity limit ({MAX_SCRIPT_ENTITIES_WITH_VARS}) exceeded"
            ));
        }
        if bucket.var_ids.len() >= MAX_SCRIPT_ENTITY_VARS {
            return Err(format!(
                "Entity variable limit ({MAX_SCRIPT_ENTITY_VARS}) exceeded for {entity_id}"
            ));
        }
        let pos = bucket.var_ids.len();
        if bucket.strs.len() <= pos {
            bucket.strs.resize_with(pos + 1, String::new);
        }
        bucket.var_ids.push(var_id);
        bucket.vals.push(next);
        bucket.dirty.push(true);
        bucket.any_dirty = true;
        Ok(())
    }

    pub(super) fn set_str_by_id(
        &mut self,
        handle: EntityHandle,
        entity_id: &str,
        var_id: u16,
        val: &str,
        state: &ScriptState,
        interner: &mut VarInterner,
    ) -> Result<(), String> {
        let idx = var_id as usize;
        if !interner.valid_names[idx] {
            return Err(format!(
                "Invalid entity variable name '{}'",
                interner.names[idx]
            ));
        }
        if !is_valid_script_string(val) {
            return Err(format!(
                "Script string must be at most {MAX_SCRIPT_STRING_BYTES} printable bytes"
            ));
        }
        let entities_with_vars_len = state.entity_vars.row_count();
        let Some(bucket) = self.ensure_loaded(handle, entity_id, state, interner) else {
            return Err("Entity handle exceeded shadow var capacity".into());
        };
        if let Some(pos) = bucket.find_pos(var_id) {
            if matches!(bucket.vals[pos], DenseVal::Str) && bucket.strs[pos] == val {
                return Ok(());
            }
            bucket.strs[pos].clear();
            bucket.strs[pos].push_str(val);
            bucket.vals[pos] = DenseVal::Str;
            bucket.dirty[pos] = true;
            bucket.any_dirty = true;
            return Ok(());
        }
        if !bucket.existed_in_state
            && bucket.var_ids.is_empty()
            && entities_with_vars_len >= MAX_SCRIPT_ENTITIES_WITH_VARS
        {
            return Err(format!(
                "ScriptState entity_vars entity limit ({MAX_SCRIPT_ENTITIES_WITH_VARS}) exceeded"
            ));
        }
        if bucket.var_ids.len() >= MAX_SCRIPT_ENTITY_VARS {
            return Err(format!(
                "Entity variable limit ({MAX_SCRIPT_ENTITY_VARS}) exceeded for {entity_id}"
            ));
        }
        let pos = bucket.var_ids.len();
        if bucket.strs.len() <= pos {
            bucket.strs.resize_with(pos + 1, String::new);
        }
        bucket.strs[pos].clear();
        bucket.strs[pos].push_str(val);
        bucket.var_ids.push(var_id);
        bucket.vals.push(DenseVal::Str);
        bucket.dirty.push(true);
        bucket.any_dirty = true;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn set_dense_val_by_id(
        &mut self,
        handle: EntityHandle,
        entity_id: &str,
        var_id: u16,
        next: DenseVal,
        str_val: &str,
        state: &ScriptState,
        interner: &mut VarInterner,
    ) -> Result<(), String> {
        if matches!(next, DenseVal::Str) {
            return self.set_str_by_id(handle, entity_id, var_id, str_val, state, interner);
        }
        let idx = var_id as usize;
        if !interner.valid_names[idx] {
            return Err(format!(
                "Invalid entity variable name '{}'",
                interner.names[idx]
            ));
        }
        let entities_with_vars_len = state.entity_vars.row_count();
        let Some(bucket) = self.ensure_loaded(handle, entity_id, state, interner) else {
            return Err("Entity handle exceeded shadow var capacity".into());
        };
        if let Some(pos) = bucket.find_pos(var_id) {
            if bucket.vals[pos].bit_eq_scalar(next) {
                return Ok(());
            }
            bucket.vals[pos] = next;
            bucket.dirty[pos] = true;
            bucket.any_dirty = true;
            return Ok(());
        }
        if !bucket.existed_in_state
            && bucket.var_ids.is_empty()
            && entities_with_vars_len >= MAX_SCRIPT_ENTITIES_WITH_VARS
        {
            return Err(format!(
                "ScriptState entity_vars entity limit ({MAX_SCRIPT_ENTITIES_WITH_VARS}) exceeded"
            ));
        }
        if bucket.var_ids.len() >= MAX_SCRIPT_ENTITY_VARS {
            return Err(format!(
                "Entity variable limit ({MAX_SCRIPT_ENTITY_VARS}) exceeded for {entity_id}"
            ));
        }
        let pos = bucket.var_ids.len();
        if bucket.strs.len() <= pos {
            bucket.strs.resize_with(pos + 1, String::new);
        }
        bucket.var_ids.push(var_id);
        bucket.vals.push(next);
        bucket.dirty.push(true);
        bucket.any_dirty = true;
        Ok(())
    }

    pub(super) fn set_by_id(
        &mut self,
        handle: EntityHandle,
        entity_id: &str,
        var_id: u16,
        value: ScriptValue,
        state: &ScriptState,
        interner: &mut VarInterner,
    ) -> Result<(), String> {
        let idx = var_id as usize;
        if !interner.valid_names[idx] {
            return Err(format!(
                "Invalid entity variable name '{}'",
                interner.names[idx]
            ));
        }
        let value = value.canonicalize();
        validate_script_value(&value)?;
        let entities_with_vars_len = state.entity_vars.row_count();
        let Some(bucket) = self.ensure_loaded(handle, entity_id, state, interner) else {
            return Err("Entity handle exceeded shadow var capacity".into());
        };
        if let Some(pos) = bucket.find_pos(var_id) {
            match &value {
                ScriptValue::Str(s) => {
                    if matches!(bucket.vals[pos], DenseVal::Str) && bucket.strs[pos] == *s {
                        return Ok(());
                    }
                }
                other => {
                    let next = match *other {
                        ScriptValue::Null => DenseVal::Null,
                        ScriptValue::Bool(b) => DenseVal::Bool(b),
                        ScriptValue::Int(i) => DenseVal::Int(i),
                        ScriptValue::Float(f) => DenseVal::Float(f),
                        ScriptValue::Vec2(v) => DenseVal::Vec2(v),
                        ScriptValue::Vec3(v) => DenseVal::Vec3(v),
                        ScriptValue::Str(_) => unreachable!(),
                    };
                    if bucket.vals[pos].bit_eq_scalar(next) {
                        return Ok(());
                    }
                }
            }
            bucket.vals[pos] = DenseVal::load_from_script(&value, &mut bucket.strs[pos]);
            bucket.dirty[pos] = true;
            bucket.any_dirty = true;
            return Ok(());
        }
        if !bucket.existed_in_state
            && bucket.var_ids.is_empty()
            && entities_with_vars_len >= MAX_SCRIPT_ENTITIES_WITH_VARS
        {
            return Err(format!(
                "ScriptState entity_vars entity limit ({MAX_SCRIPT_ENTITIES_WITH_VARS}) exceeded"
            ));
        }
        if bucket.var_ids.len() >= MAX_SCRIPT_ENTITY_VARS {
            return Err(format!(
                "Entity variable limit ({MAX_SCRIPT_ENTITY_VARS}) exceeded for {entity_id}"
            ));
        }
        let pos = bucket.var_ids.len();
        if bucket.strs.len() <= pos {
            bucket.strs.resize_with(pos + 1, String::new);
        }
        let dv = DenseVal::load_from_script(&value, &mut bucket.strs[pos]);
        bucket.var_ids.push(var_id);
        bucket.vals.push(dv);
        bucket.dirty.push(true);
        bucket.any_dirty = true;
        Ok(())
    }

    /// Flush ONLY dirty variable slots for `handle` back into dense `state.entity_vars`,
    /// leaving the bucket warm for subsequent ticks without materializing any `BTreeMap`.
    #[inline]
    pub(super) fn flush_entity_dirty(
        &mut self,
        handle: EntityHandle,
        entity_id: &str,
        state: &mut ScriptState,
        interner: &VarInterner,
    ) {
        let Some(bucket) = self.buckets.get_mut(handle.index()) else {
            return;
        };
        if !bucket.loaded || !bucket.any_dirty {
            return;
        }
        let row = state.entity_vars.get_or_insert_row_mut(handle, entity_id);
        for pos in 0..bucket.var_ids.len() {
            if !bucket.dirty[pos] {
                continue;
            }
            bucket.dirty[pos] = false;
            let var_id = bucket.var_ids[pos];
            let name_arc = &interner.names[var_id as usize];
            let val = bucket.vals[pos];
            if matches!(val, DenseVal::Str) {
                row.set_str_arc_name(name_arc, bucket.strs[pos].as_str());
            } else {
                row.set_arc_name(name_arc, val.to_script(""));
            }
        }
        bucket.existed_in_state = true;
        bucket.any_dirty = false;
    }

    pub(super) fn cap(&mut self) {
        for &h_idx in &self.used_handles {
            if let Some(bucket) = self.buckets.get_mut(h_idx) {
                for s in &mut bucket.strs {
                    if s.capacity() > MAX_SCRIPT_STRING_BYTES {
                        s.clear();
                        s.shrink_to_fit();
                    }
                }
            }
        }
    }
}

/// Reusable per-entity dense parameter table (`MAX_SCRIPT_PARAMS <= 32`) avoiding
/// repeated ECS component fetches and `BTreeMap` string lookups on `get_param()`.
#[derive(Default)]
pub(super) struct DenseParamsStore {
    entries: Vec<(u16, DenseVal)>,
    str_bufs: Vec<String>,
}

impl DenseParamsStore {
    #[inline]
    pub(super) fn clear(&mut self) {
        self.entries.clear();
    }

    #[inline]
    pub(super) fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub(super) fn load_from_map(
        &mut self,
        params: &BTreeMap<String, ScriptValue>,
        interner: &mut VarInterner,
    ) {
        self.entries.clear();
        if params.is_empty() {
            return;
        }
        if self.str_bufs.len() < params.len() {
            self.str_bufs.resize_with(params.len(), String::new);
        }
        for (slot_i, (k, v)) in params.iter().enumerate() {
            let var_id = interner.intern(k);
            if var_id != INVALID_VAR_ID {
                let dv = DenseVal::load_from_script(v, &mut self.str_bufs[slot_i]);
                self.entries.push((var_id, dv));
            }
        }
    }

    #[inline]
    pub(super) fn read_by_id_into(
        &self,
        var_id: u16,
        out_str: &mut String,
    ) -> Option<HostValueTag> {
        for (slot_i, &(id, dv)) in self.entries.iter().enumerate() {
            if id == var_id {
                return dv.read_into(self.str_bufs[slot_i].as_str(), out_str);
            }
        }
        None
    }

    pub(super) fn cap(&mut self) {
        self.entries.clear();
        if self.entries.capacity() > 64 {
            self.entries.shrink_to_fit();
        }
        for s in &mut self.str_bufs {
            if s.capacity() > MAX_SCRIPT_STRING_BYTES {
                s.clear();
                s.shrink_to_fit();
            }
        }
    }
}

/// Lazily built, unbounded per-tick `label -> lowest-UUID EntityHandle` index replacing the
/// 64-entry linear `PooledLabelCache`. Updates incrementally on `spawn` and `despawn`.
#[derive(Default)]
pub(super) struct ScriptLabelIndex {
    built: bool,
    by_label: HashMap<String, EntityHandle, FxBuildHasher>,
}

impl ScriptLabelIndex {
    #[inline]
    pub(super) fn clear(&mut self) {
        self.built = false;
        self.by_label.clear();
    }

    pub(super) fn ensure_built(&mut self, world: &EngineWorld) {
        if self.built {
            return;
        }
        self.built = true;
        self.by_label.clear();
        // `world.handles()` is in ascending UUID order, so first-seen wins canonical tie-breaking.
        for &h in world.handles() {
            if let Some(label) = world.label_by_handle(h)
                && !label.is_empty()
                && !self.by_label.contains_key(label)
            {
                self.by_label.insert(label.to_owned(), h);
            }
        }
    }

    #[inline]
    pub(super) fn get(&mut self, world: &EngineWorld, label: &str) -> Option<EntityHandle> {
        if label.is_empty() {
            return None;
        }
        self.ensure_built(world);
        self.by_label
            .get(label)
            .copied()
            .filter(|&h| world.contains_handle(h))
    }

    #[inline]
    pub(super) fn get_built(&self, world: &EngineWorld, label: &str) -> Option<EntityHandle> {
        if label.is_empty() {
            return None;
        }
        self.by_label
            .get(label)
            .copied()
            .filter(|&h| world.contains_handle(h))
    }

    pub(super) fn on_spawn(&mut self, world: &EngineWorld, handle: EntityHandle, label: &str) {
        if !self.built || label.is_empty() {
            return;
        }
        if let Some(existing) = self.by_label.get_mut(label) {
            let new_id = world.entity_id(handle).unwrap_or("");
            let old_id = world.entity_id(*existing).unwrap_or("");
            if !world.contains_handle(*existing) || new_id < old_id {
                *existing = handle;
            }
        } else {
            self.by_label.insert(label.to_owned(), handle);
        }
    }

    pub(super) fn on_despawn(
        &mut self,
        world: &EngineWorld,
        handle: EntityHandle,
        old_label: Option<&str>,
    ) {
        if !self.built {
            return;
        }
        let Some(label) = old_label.filter(|l| !l.is_empty()) else {
            return;
        };
        if self.by_label.get(label) == Some(&handle) {
            self.by_label.remove(label);
            if let Some(replacement) = world
                .handles()
                .iter()
                .copied()
                .find(|&h| h != handle && world.label_by_handle(h) == Some(label))
            {
                self.by_label.insert(label.to_owned(), replacement);
            }
        }
    }

    pub(super) fn cap(&mut self) {
        self.built = false;
        self.by_label.clear();
        if self.by_label.capacity() > 1024 {
            self.by_label.shrink_to(1024);
        }
    }
}

#[derive(Clone, Copy)]
struct SpatialEntry {
    handle: EntityHandle,
    pos: [f32; 3],
    cell: (i32, i32, i32),
}

#[inline]
fn script_cell_coord(value: f64, inv_cell_size: f64) -> i32 {
    libm::floor(value * inv_cell_size).clamp(-1_000_000_000.0, 1_000_000_000.0) as i32
}

#[inline]
fn script_cell_key(pos: [f32; 3], inv_cell_size: f64) -> (i32, i32, i32) {
    (
        script_cell_coord(f64::from(pos[0]), inv_cell_size),
        script_cell_coord(f64::from(pos[1]), inv_cell_size),
        script_cell_coord(f64::from(pos[2]), inv_cell_size),
    )
}

/// Lazily built, incrementally maintained per-tick 3D spatial hash grid for `engine_script`
/// spatial queries (`find_nearest_entity`, `find_nearest_with_component`,
/// `find_entity_in_radius`, `count_entities_in_radius`).
#[derive(Default)]
pub(super) struct ScriptSpatialIndex {
    built: bool,
    cell_size: f64,
    inv_cell_size: f64,
    entries: Vec<SpatialEntry>,
    handle_to_entry: Vec<u32>,
    cell_map: HashMap<(i32, i32, i32), u32, FxBuildHasher>,
    cell_buckets: Vec<Vec<u32>>,
    used_buckets: usize,
}

impl ScriptSpatialIndex {
    #[inline]
    pub(super) fn is_built(&self) -> bool {
        self.built
    }

    pub(super) fn clear(&mut self) {
        self.built = false;
        for entry in &self.entries {
            if let Some(slot) = self.handle_to_entry.get_mut(entry.handle.index()) {
                *slot = u32::MAX;
            }
        }
        self.entries.clear();
        self.cell_map.clear();
        for bucket in &mut self.cell_buckets[..self.used_buckets] {
            bucket.clear();
        }
        self.used_buckets = 0;
    }

    pub(super) fn ensure_built(&mut self, world: &EngineWorld, hint_radius: f64) {
        if self.built {
            return;
        }
        self.built = true;
        self.cell_size = if hint_radius.is_finite() && hint_radius > 0.0 {
            hint_radius.clamp(2.0, 32.0)
        } else {
            8.0
        };
        self.inv_cell_size = 1.0 / self.cell_size;
        for (handle, t) in world.iter_handles::<Transform>() {
            self.insert_unchecked(handle, t.translation);
        }
    }

    fn push_to_cell(&mut self, cell: (i32, i32, i32), entry_idx: u32) {
        if let Some(&bucket_idx) = self.cell_map.get(&cell) {
            self.cell_buckets[bucket_idx as usize].push(entry_idx);
        } else {
            let bucket_idx = self.used_buckets;
            self.used_buckets += 1;
            if self.cell_buckets.len() <= bucket_idx {
                self.cell_buckets.push(Vec::new());
            }
            self.cell_buckets[bucket_idx].push(entry_idx);
            self.cell_map.insert(cell, bucket_idx as u32);
        }
    }

    fn remove_from_cell(&mut self, cell: (i32, i32, i32), entry_idx: u32) {
        if let Some(&bucket_idx) = self.cell_map.get(&cell) {
            let bucket = &mut self.cell_buckets[bucket_idx as usize];
            if let Some(pos) = bucket.iter().position(|&e| e == entry_idx) {
                bucket.swap_remove(pos);
            }
        }
    }

    fn replace_in_cell(&mut self, cell: (i32, i32, i32), old_idx: u32, new_idx: u32) {
        if let Some(&bucket_idx) = self.cell_map.get(&cell) {
            let bucket = &mut self.cell_buckets[bucket_idx as usize];
            if let Some(slot) = bucket.iter_mut().find(|e| **e == old_idx) {
                *slot = new_idx;
            }
        }
    }

    fn insert_unchecked(&mut self, handle: EntityHandle, pos: [f32; 3]) {
        let h_idx = handle.index();
        if self.handle_to_entry.len() <= h_idx {
            self.handle_to_entry.resize(h_idx + 1, u32::MAX);
        }
        let cell = script_cell_key(pos, self.inv_cell_size);
        let entry_idx = self.entries.len() as u32;
        self.entries.push(SpatialEntry { handle, pos, cell });
        self.handle_to_entry[h_idx] = entry_idx;
        self.push_to_cell(cell, entry_idx);
    }

    #[inline]
    pub(super) fn insert(&mut self, handle: EntityHandle, pos: [f32; 3]) {
        if !self.built {
            return;
        }
        let h_idx = handle.index();
        if self
            .handle_to_entry
            .get(h_idx)
            .is_some_and(|&slot| slot != u32::MAX)
        {
            self.update_pos(handle, pos);
            return;
        }
        self.insert_unchecked(handle, pos);
    }

    #[inline]
    pub(super) fn update_pos(&mut self, handle: EntityHandle, new_pos: [f32; 3]) {
        if !self.built {
            return;
        }
        let Some(&entry_idx) = self.handle_to_entry.get(handle.index()) else {
            return;
        };
        if entry_idx == u32::MAX {
            return;
        }
        let idx = entry_idx as usize;
        let old_cell = self.entries[idx].cell;
        let new_cell = script_cell_key(new_pos, self.inv_cell_size);
        self.entries[idx].pos = new_pos;
        if old_cell != new_cell {
            self.remove_from_cell(old_cell, entry_idx);
            self.push_to_cell(new_cell, entry_idx);
            self.entries[idx].cell = new_cell;
        }
    }

    pub(super) fn remove(&mut self, handle: EntityHandle) {
        if !self.built {
            return;
        }
        let h_idx = handle.index();
        let Some(&entry_idx) = self.handle_to_entry.get(h_idx) else {
            return;
        };
        if entry_idx == u32::MAX {
            return;
        }
        let idx = entry_idx as usize;
        let old_cell = self.entries[idx].cell;
        self.remove_from_cell(old_cell, entry_idx);
        self.handle_to_entry[h_idx] = u32::MAX;
        let last_idx = (self.entries.len() - 1) as u32;
        self.entries.swap_remove(idx);
        if entry_idx != last_idx {
            let moved = self.entries[idx];
            self.handle_to_entry[moved.handle.index()] = entry_idx;
            self.replace_in_cell(moved.cell, last_idx, entry_idx);
        }
    }

    #[inline]
    pub(super) fn for_each_in_radius(
        &self,
        center: [f64; 3],
        radius: f64,
        mut f: impl FnMut(EntityHandle, [f32; 3]),
    ) {
        if !radius.is_finite() || radius < 0.0 || self.entries.is_empty() {
            return;
        }
        let pad = radius * 1.000_001 + 1e-6;
        let min_cx = script_cell_coord(center[0] - pad, self.inv_cell_size);
        let max_cx = script_cell_coord(center[0] + pad, self.inv_cell_size);
        let min_cy = script_cell_coord(center[1] - pad, self.inv_cell_size);
        let max_cy = script_cell_coord(center[1] + pad, self.inv_cell_size);
        let min_cz = script_cell_coord(center[2] - pad, self.inv_cell_size);
        let max_cz = script_cell_coord(center[2] + pad, self.inv_cell_size);
        let cell_count = (i64::from(max_cx) - i64::from(min_cx) + 1)
            .saturating_mul(i64::from(max_cy) - i64::from(min_cy) + 1)
            .saturating_mul(i64::from(max_cz) - i64::from(min_cz) + 1);
        if cell_count > 512 || cell_count >= self.entries.len() as i64 {
            for entry in &self.entries {
                f(entry.handle, entry.pos);
            }
            return;
        }
        for cx in min_cx..=max_cx {
            for cy in min_cy..=max_cy {
                for cz in min_cz..=max_cz {
                    if let Some(&bucket_idx) = self.cell_map.get(&(cx, cy, cz)) {
                        for &e_idx in &self.cell_buckets[bucket_idx as usize] {
                            let entry = self.entries[e_idx as usize];
                            f(entry.handle, entry.pos);
                        }
                    }
                }
            }
        }
    }

    #[inline]
    pub(super) fn for_each_all(&self, mut f: impl FnMut(EntityHandle, [f32; 3])) {
        for entry in &self.entries {
            f(entry.handle, entry.pos);
        }
    }

    pub(super) fn cap(&mut self) {
        self.clear();
        if self.entries.capacity() > 1024 {
            self.entries.shrink_to(1024);
        }
        if self.handle_to_entry.len() > 2048 {
            self.handle_to_entry.truncate(2048);
            self.handle_to_entry.shrink_to_fit();
        }
        if self.cell_map.capacity() > 1024 {
            self.cell_map.shrink_to(1024);
        }
        if self.cell_buckets.len() > 512 {
            self.cell_buckets.truncate(512);
            self.cell_buckets.shrink_to_fit();
        }
    }
}
