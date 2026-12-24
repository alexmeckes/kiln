//! Dense per-tick variable/global/cooldown stores, variable name interner, and pooled
//! label cache for zero-allocation steady-state script ticks.

use crate::script_vm::eval::HostValueTag;
use crate::script_vm::{
    MAX_SAFE_INT, MAX_SCRIPT_ENTITIES_WITH_VARS, MAX_SCRIPT_ENTITY_VARS, MAX_SCRIPT_GLOBALS,
    MAX_SCRIPT_STRING_BYTES, ScriptState, ScriptValue, canonical_f64, is_finite_wire_f64,
    is_valid_script_name, is_valid_script_string, validate_script_value,
};
use engine_core::{EngineWorld, EntityHandle};
use std::collections::{BTreeMap, HashMap};
use std::hash::{BuildHasher, Hasher};
use std::sync::Arc;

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
    names: Vec<Arc<str>>,
    valid_names: Vec<bool>,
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
enum DenseVal {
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
    fn is_empty(self) -> bool {
        matches!(self, Self::Empty)
    }

    #[inline]
    fn bit_eq_scalar(self, other: Self) -> bool {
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
    fn to_script(self, str_buf: &str) -> ScriptValue {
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
    fn read_into(self, str_buf: &str, out_str: &mut String) -> Option<HostValueTag> {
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
    fn write_to_script_slot(self, str_buf: &str, slot: &mut ScriptValue) {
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
    fn from_validated_tag(tag: HostValueTag) -> Result<Self, String> {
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
    fn load_from_script(val: &ScriptValue, str_buf: &mut String) -> Self {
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

/// Per-tick dense shadow of `ScriptState::globals` + handle-keyed cooldown table.
///
/// Populated once per tick before scripted entities run and flushed back in-place at the
/// end of the tick so `ScriptState` serialization & `state_hash()` remain 100% bit-identical.
#[derive(Default)]
pub(super) struct DenseGlobalsStore {
    /// Non-cooldown globals indexed by `VarId(u16)`.
    slots: Vec<DenseVal>,
    /// Pooled string backing buffers parallel to `slots` (never dropped across ticks).
    str_bufs: Vec<String>,
    loaded_ids: Vec<u16>,
    dirty_ids: Vec<u16>,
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

    pub(super) fn load_from_state(
        &mut self,
        world: &EngineWorld,
        entity_handles: &[EntityHandle],
        state: &ScriptState,
        interner: &mut VarInterner,
    ) {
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

    pub(super) fn flush_and_clear(
        &mut self,
        world: &EngineWorld,
        state: &mut ScriptState,
        interner: &VarInterner,
    ) {
        use std::fmt::Write as _;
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

        for &var_id in &self.loaded_ids {
            self.slots[var_id as usize] = DenseVal::Empty;
        }
        self.loaded_ids.clear();

        for &h_idx in &self.cooldown_handles_used {
            self.cooldowns_by_handle[h_idx].clear();
        }
        self.cooldown_handles_used.clear();
        self.total_count = 0;
    }

    pub(super) fn cap(&mut self) {
        if self.cooldowns_by_handle.len() > 2_048 {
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

/// Per-entity dense `entity_vars` scratch indexed by `VarId(u16)`.
/// Lazily loaded once per entity on first `get_var`/`set_var` and flushed in-place on exit.
#[derive(Default)]
pub(super) struct DenseEntityVarsStore {
    pub(super) loaded: bool,
    existed_in_state: bool,
    var_count: usize,
    slots: Vec<DenseVal>,
    str_bufs: Vec<String>,
    loaded_ids: Vec<u16>,
    dirty_ids: Vec<u16>,
    dirty_flags: Vec<bool>,
}

impl DenseEntityVarsStore {
    fn ensure_capacity(&mut self, len: usize) {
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

    #[inline(always)]
    pub(super) fn ensure_loaded(
        &mut self,
        entity_id: &str,
        state: &ScriptState,
        interner: &mut VarInterner,
    ) {
        if !self.loaded {
            self.load_slow(entity_id, state, interner);
        }
    }

    #[inline(never)]
    fn load_slow(&mut self, entity_id: &str, state: &ScriptState, interner: &mut VarInterner) {
        self.loaded = true;
        if let Some(map) = state.entity_vars.get(entity_id) {
            self.existed_in_state = true;
            self.var_count = map.len();
            for (k, v) in map {
                let id = interner.intern(k);
                if id != INVALID_VAR_ID {
                    if self.slots.len() <= id as usize {
                        self.ensure_capacity(id as usize + 1);
                    }
                    let idx = id as usize;
                    if self.slots[idx].is_empty() {
                        self.loaded_ids.push(id);
                    }
                    self.slots[idx] = DenseVal::load_from_script(v, &mut self.str_bufs[idx]);
                }
            }
        } else {
            self.existed_in_state = false;
            self.var_count = 0;
        }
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
        entity_id: &str,
        var_id: u16,
        tag: HostValueTag,
        entities_with_vars_len: usize,
        interner: &VarInterner,
    ) -> Result<(), String> {
        let idx = var_id as usize;
        if !interner.valid_names[idx] {
            return Err(format!(
                "Invalid entity variable name '{}'",
                interner.names[idx]
            ));
        }
        let next = DenseVal::from_validated_tag(tag)?;
        if self.slots.len() <= idx {
            self.ensure_capacity(idx + 1);
        }
        let cur = self.slots[idx];
        if cur.is_empty() {
            if !self.existed_in_state
                && self.var_count == 0
                && entities_with_vars_len >= MAX_SCRIPT_ENTITIES_WITH_VARS
            {
                return Err(format!(
                    "ScriptState entity_vars entity limit ({MAX_SCRIPT_ENTITIES_WITH_VARS}) exceeded"
                ));
            }
            if self.var_count >= MAX_SCRIPT_ENTITY_VARS {
                return Err(format!(
                    "Entity variable limit ({MAX_SCRIPT_ENTITY_VARS}) exceeded for {entity_id}"
                ));
            }
            self.var_count += 1;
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
        entity_id: &str,
        var_id: u16,
        value: ScriptValue,
        entities_with_vars_len: usize,
        interner: &VarInterner,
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
        self.ensure_capacity(idx + 1);
        if self.slots[idx].is_empty() {
            if !self.existed_in_state
                && self.var_count == 0
                && entities_with_vars_len >= MAX_SCRIPT_ENTITIES_WITH_VARS
            {
                return Err(format!(
                    "ScriptState entity_vars entity limit ({MAX_SCRIPT_ENTITIES_WITH_VARS}) exceeded"
                ));
            }
            if self.var_count >= MAX_SCRIPT_ENTITY_VARS {
                return Err(format!(
                    "Entity variable limit ({MAX_SCRIPT_ENTITY_VARS}) exceeded for {entity_id}"
                ));
            }
            self.var_count += 1;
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
        entity_id: &str,
        var_id: u16,
        val: &str,
        entities_with_vars_len: usize,
        interner: &VarInterner,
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
        self.ensure_capacity(idx + 1);
        if self.slots[idx].is_empty() {
            if !self.existed_in_state
                && self.var_count == 0
                && entities_with_vars_len >= MAX_SCRIPT_ENTITIES_WITH_VARS
            {
                return Err(format!(
                    "ScriptState entity_vars entity limit ({MAX_SCRIPT_ENTITIES_WITH_VARS}) exceeded"
                ));
            }
            if self.var_count >= MAX_SCRIPT_ENTITY_VARS {
                return Err(format!(
                    "Entity variable limit ({MAX_SCRIPT_ENTITY_VARS}) exceeded for {entity_id}"
                ));
            }
            self.var_count += 1;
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

    pub(super) fn flush_and_clear(
        &mut self,
        entity_id: &str,
        state: &mut ScriptState,
        interner: &VarInterner,
    ) {
        if !self.loaded {
            return;
        }
        if !self.dirty_ids.is_empty() {
            if let Some(vars) = state.entity_vars.get_mut(entity_id) {
                for &var_id in &self.dirty_ids {
                    let idx = var_id as usize;
                    self.dirty_flags[idx] = false;
                    let val = self.slots[idx];
                    if !val.is_empty() {
                        let name = interner.names[idx].as_ref();
                        let str_buf = self.str_bufs[idx].as_str();
                        if let Some(slot) = vars.get_mut(name) {
                            val.write_to_script_slot(str_buf, slot);
                        } else {
                            vars.insert(name.to_owned(), val.to_script(str_buf));
                        }
                    }
                }
            } else {
                let mut vars = BTreeMap::new();
                for &var_id in &self.dirty_ids {
                    let idx = var_id as usize;
                    self.dirty_flags[idx] = false;
                    let val = self.slots[idx];
                    if !val.is_empty() {
                        let name = interner.names[idx].as_ref();
                        let str_buf = self.str_bufs[idx].as_str();
                        vars.insert(name.to_owned(), val.to_script(str_buf));
                    }
                }
                state.entity_vars.insert(entity_id.to_owned(), vars);
            }
            self.dirty_ids.clear();
        }
        for &var_id in &self.loaded_ids {
            self.slots[var_id as usize] = DenseVal::Empty;
        }
        self.loaded_ids.clear();
        self.loaded = false;
        self.existed_in_state = false;
        self.var_count = 0;
    }

    pub(super) fn cap(&mut self) {
        for s in &mut self.str_bufs {
            if s.capacity() > MAX_SCRIPT_STRING_BYTES {
                s.clear();
                s.shrink_to_fit();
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

/// Pooled per-tick label->handle lookup cache that retains `String` key buffers across ticks.
#[derive(Default)]
pub(super) struct PooledLabelCache {
    entries: Vec<(String, Option<EntityHandle>)>,
    len: usize,
}

impl PooledLabelCache {
    #[inline]
    pub(super) fn clear(&mut self) {
        self.len = 0;
    }

    #[inline]
    pub(super) fn get(&self, label: &str) -> Option<Option<EntityHandle>> {
        self.entries[..self.len]
            .iter()
            .find(|(k, _)| k.as_str() == label)
            .map(|(_, h)| *h)
    }

    pub(super) fn insert(&mut self, label: &str, handle: Option<EntityHandle>) {
        if self.len >= 64 {
            return;
        }
        if self.len < self.entries.len() {
            let slot = &mut self.entries[self.len];
            slot.0.clear();
            slot.0.push_str(label);
            slot.1 = handle;
        } else {
            self.entries.push((label.to_owned(), handle));
        }
        self.len += 1;
    }

    pub(super) fn cap(&mut self) {
        self.len = 0;
        if self.entries.len() > 64 {
            self.entries.truncate(64);
            self.entries.shrink_to_fit();
        }
        for (k, _) in &mut self.entries {
            if k.capacity() > 128 {
                k.clear();
                k.shrink_to_fit();
            }
        }
    }
}
