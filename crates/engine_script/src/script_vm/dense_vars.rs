//! Dense handle-indexed per-entity script variable storage with lazy canonical
//! `BTreeMap` materialization for checkpoints, snapshots, hashing, and external inspection.

use super::{
    MAX_SCRIPT_ENTITIES_WITH_VARS, MAX_SCRIPT_ENTITY_VARS, ScriptValue, validate_script_value,
};
use engine_core::EntityHandle;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::collections::BTreeMap;
use std::fmt;
use std::ops::{Deref, Index};
use std::sync::{Arc, OnceLock};

const EMPTY_ROW_IDX: u16 = u16::MAX;
const MAX_DENSE_HANDLE_INDEX: usize = 16_384;

/// One entity's dense variable row inside [`DenseEntityVars`].
#[derive(Clone, Debug)]
pub(crate) struct DenseEntityRow {
    pub(crate) entity_id: String,
    pub(crate) var_names: Vec<Arc<str>>,
    pub(crate) var_vals: Vec<ScriptValue>,
}

impl DenseEntityRow {
    fn new(entity_id: String) -> Self {
        Self {
            entity_id,
            var_names: Vec::new(),
            var_vals: Vec::new(),
        }
    }

    #[inline]
    pub(crate) fn find_name(&self, name: &str) -> Option<usize> {
        self.var_names.iter().position(|n| n.as_ref() == name)
    }

    #[inline]
    pub(crate) fn len(&self) -> usize {
        self.var_names.len()
    }

    #[inline]
    pub(crate) fn iter(&self) -> impl Iterator<Item = (&str, &ScriptValue)> {
        self.var_names
            .iter()
            .zip(self.var_vals.iter())
            .map(|(n, v)| (n.as_ref(), v))
    }

    /// Update an existing variable slot in-place (reusing `String` capacity) or insert a new slot.
    pub(crate) fn set_arc_name(&mut self, name: &Arc<str>, value: ScriptValue) {
        if let Some(pos) = self.find_name(name.as_ref()) {
            match (&mut self.var_vals[pos], value) {
                (ScriptValue::Str(dst), ScriptValue::Str(src)) => {
                    dst.clear();
                    dst.push_str(&src);
                }
                (slot, val) => *slot = val,
            }
        } else {
            self.var_names.push(Arc::clone(name));
            self.var_vals.push(value);
        }
    }

    /// Update an existing variable slot in-place with a borrowed string (zero heap alloc if existing).
    pub(crate) fn set_str_arc_name(&mut self, name: &Arc<str>, val: &str) {
        if let Some(pos) = self.find_name(name.as_ref()) {
            if let ScriptValue::Str(dst) = &mut self.var_vals[pos] {
                dst.clear();
                dst.push_str(val);
            } else {
                self.var_vals[pos] = ScriptValue::Str(val.to_owned());
            }
        } else {
            self.var_names.push(Arc::clone(name));
            self.var_vals.push(ScriptValue::Str(val.to_owned()));
        }
    }
}

/// Handle-indexed dense storage for `ScriptState::entity_vars`.
///
/// During steady-state simulation, all variable reads and writes operate on compact flat
/// `Vec` rows indexed directly by `EntityHandle::index()` with zero `BTreeMap` lookups or
/// key allocations. A canonical `BTreeMap<String, BTreeMap<String, ScriptValue>>` is lazily
/// materialized into `OnceLock` only when checkpointing, snapshotting, hashing, serializing,
/// or reading via `Deref`/`Index` — preserving 100% bit-identical JSON and state hashes.
#[derive(Default)]
pub struct DenseEntityVars {
    rows: Vec<DenseEntityRow>,
    handle_to_row: Vec<u16>,
    materialized: OnceLock<BTreeMap<String, BTreeMap<String, ScriptValue>>>,
}

impl DenseEntityVars {
    /// Create an empty dense entity variable table.
    pub fn new() -> Self {
        Self::default()
    }

    #[inline]
    fn invalidate_materialized(&mut self) {
        if self.materialized.get().is_some() {
            let _ = self.materialized.take();
        }
    }

    /// Materialize (or return cached) canonical `BTreeMap<String, BTreeMap<String, ScriptValue>>`.
    #[inline]
    pub fn as_btree(&self) -> &BTreeMap<String, BTreeMap<String, ScriptValue>> {
        self.materialized.get_or_init(|| self.build_btree())
    }

    #[cold]
    fn build_btree(&self) -> BTreeMap<String, BTreeMap<String, ScriptValue>> {
        let mut out = BTreeMap::new();
        for row in &self.rows {
            let mut vars = BTreeMap::new();
            for (name, val) in row.var_names.iter().zip(row.var_vals.iter()) {
                vars.insert(name.as_ref().to_owned(), val.clone());
            }
            out.insert(row.entity_id.clone(), vars);
        }
        out
    }

    /// Number of entities that currently have stored variables (without materializing `BTreeMap`).
    #[inline]
    pub(crate) fn row_count(&self) -> usize {
        self.rows.len()
    }

    /// Iterate all dense rows without triggering `BTreeMap` materialization.
    #[inline]
    pub(crate) fn iter_rows_dense(&self) -> &[DenseEntityRow] {
        &self.rows
    }

    #[cfg(test)]
    pub(crate) fn is_materialized(&self) -> bool {
        self.materialized.get().is_some()
    }

    /// Look up the row index for `(handle, entity_id)` in O(1) when bound, or bind lazily.
    #[inline]
    pub(crate) fn find_row_idx(&self, handle: EntityHandle, entity_id: &str) -> Option<usize> {
        let h_idx = handle.index();
        if let Some(&slot) = self.handle_to_row.get(h_idx)
            && slot != EMPTY_ROW_IDX
        {
            let row_idx = slot as usize;
            if let Some(row) = self.rows.get(row_idx)
                && row.entity_id == entity_id
            {
                return Some(row_idx);
            }
        }
        self.rows.iter().position(|r| r.entity_id == entity_id)
    }

    #[inline]
    pub(crate) fn get_row(&self, handle: EntityHandle, entity_id: &str) -> Option<&DenseEntityRow> {
        let idx = self.find_row_idx(handle, entity_id)?;
        self.rows.get(idx)
    }

    #[inline]
    pub(crate) fn get_var_by_handle(
        &self,
        handle: EntityHandle,
        entity_id: &str,
        key: &str,
    ) -> Option<&ScriptValue> {
        let row = self.get_row(handle, entity_id)?;
        let pos = row.find_name(key)?;
        row.var_vals.get(pos)
    }

    #[inline]
    pub(crate) fn contains_entity_dense(&self, handle: EntityHandle, entity_id: &str) -> bool {
        self.find_row_idx(handle, entity_id).is_some()
    }

    /// Bind `handle.index() -> row_idx` in `handle_to_row` if within dense slot range.
    #[inline]
    fn bind_handle(&mut self, handle: EntityHandle, row_idx: usize) {
        let h_idx = handle.index();
        if h_idx < MAX_DENSE_HANDLE_INDEX && row_idx < (EMPTY_ROW_IDX as usize) {
            if self.handle_to_row.len() <= h_idx {
                self.handle_to_row.resize(h_idx + 1, EMPTY_ROW_IDX);
            }
            self.handle_to_row[h_idx] = row_idx as u16;
        }
    }

    /// Get or create the dense row for `(handle, entity_id)` without touching `BTreeMap`.
    #[inline]
    pub(crate) fn get_or_insert_row_mut(
        &mut self,
        handle: EntityHandle,
        entity_id: &str,
    ) -> &mut DenseEntityRow {
        self.invalidate_materialized();
        let h_idx = handle.index();
        if let Some(&slot) = self.handle_to_row.get(h_idx)
            && slot != EMPTY_ROW_IDX
        {
            let row_idx = slot as usize;
            if row_idx < self.rows.len() && self.rows[row_idx].entity_id == entity_id {
                return &mut self.rows[row_idx];
            }
        }
        if let Some(row_idx) = self.rows.iter().position(|r| r.entity_id == entity_id) {
            self.bind_handle(handle, row_idx);
            return &mut self.rows[row_idx];
        }
        let row_idx = self.rows.len();
        self.rows.push(DenseEntityRow::new(entity_id.to_owned()));
        self.bind_handle(handle, row_idx);
        &mut self.rows[row_idx]
    }

    /// Fallback unshadowed write by `(handle, entity_id, key)` enforcing exact bounds.
    pub(crate) fn set_unshadowed(
        &mut self,
        handle: EntityHandle,
        entity_id: &str,
        key: &str,
        value: ScriptValue,
    ) -> Result<(), String> {
        let value = value.canonicalize();
        validate_script_value(&value)?;
        if let Some(row_idx) = self.find_row_idx(handle, entity_id) {
            self.invalidate_materialized();
            self.bind_handle(handle, row_idx);
            let row = &mut self.rows[row_idx];
            if let Some(pos) = row.find_name(key) {
                row.var_vals[pos] = value;
                return Ok(());
            }
            if row.len() >= MAX_SCRIPT_ENTITY_VARS {
                return Err(format!(
                    "Entity variable limit ({MAX_SCRIPT_ENTITY_VARS}) exceeded for {entity_id}"
                ));
            }
            row.var_names.push(Arc::from(key));
            row.var_vals.push(value);
            return Ok(());
        }
        if self.rows.len() >= MAX_SCRIPT_ENTITIES_WITH_VARS {
            return Err(format!(
                "ScriptState entity_vars entity limit ({MAX_SCRIPT_ENTITIES_WITH_VARS}) exceeded"
            ));
        }
        self.invalidate_materialized();
        let row_idx = self.rows.len();
        let mut row = DenseEntityRow::new(entity_id.to_owned());
        row.var_names.push(Arc::from(key));
        row.var_vals.push(value);
        self.rows.push(row);
        self.bind_handle(handle, row_idx);
        Ok(())
    }

    /// Remove an entity's variable row (e.g. on despawn) without materializing `BTreeMap`.
    pub(crate) fn remove_entity(&mut self, handle: Option<EntityHandle>, entity_id: &str) -> bool {
        let row_idx = match handle {
            Some(h) => self.find_row_idx(h, entity_id),
            None => self.rows.iter().position(|r| r.entity_id == entity_id),
        };
        let Some(idx) = row_idx else {
            return false;
        };
        self.invalidate_materialized();
        let last_idx = self.rows.len() - 1;
        self.rows.swap_remove(idx);
        // Clear any handle binding pointing to removed/moved rows; lazy re-bind on next access.
        for slot in &mut self.handle_to_row {
            if *slot as usize == idx {
                *slot = EMPTY_ROW_IDX;
            } else if *slot as usize == last_idx {
                *slot = idx as u16;
            }
        }
        true
    }
}

impl Clone for DenseEntityVars {
    fn clone(&self) -> Self {
        Self {
            rows: self.rows.clone(),
            handle_to_row: self.handle_to_row.clone(),
            materialized: OnceLock::new(),
        }
    }
}

impl fmt::Debug for DenseEntityVars {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.as_btree().fmt(f)
    }
}

impl PartialEq for DenseEntityVars {
    fn eq(&self, other: &Self) -> bool {
        self.as_btree() == other.as_btree()
    }
}

impl Deref for DenseEntityVars {
    type Target = BTreeMap<String, BTreeMap<String, ScriptValue>>;

    #[inline]
    fn deref(&self) -> &Self::Target {
        self.as_btree()
    }
}

impl<'a> IntoIterator for &'a DenseEntityVars {
    type Item = (&'a String, &'a BTreeMap<String, ScriptValue>);
    type IntoIter = std::collections::btree_map::Iter<'a, String, BTreeMap<String, ScriptValue>>;

    #[inline]
    fn into_iter(self) -> Self::IntoIter {
        self.as_btree().iter()
    }
}

impl Index<&str> for DenseEntityVars {
    type Output = BTreeMap<String, ScriptValue>;

    #[inline]
    fn index(&self, key: &str) -> &Self::Output {
        &self.as_btree()[key]
    }
}

impl Index<&String> for DenseEntityVars {
    type Output = BTreeMap<String, ScriptValue>;

    #[inline]
    fn index(&self, key: &String) -> &Self::Output {
        &self.as_btree()[key.as_str()]
    }
}

impl From<BTreeMap<String, BTreeMap<String, ScriptValue>>> for DenseEntityVars {
    fn from(map: BTreeMap<String, BTreeMap<String, ScriptValue>>) -> Self {
        let mut rows = Vec::with_capacity(map.len());
        for (entity_id, vars) in map {
            let mut row = DenseEntityRow::new(entity_id);
            row.var_names.reserve(vars.len());
            row.var_vals.reserve(vars.len());
            for (k, v) in vars {
                row.var_names.push(Arc::from(k));
                row.var_vals.push(v);
            }
            rows.push(row);
        }
        Self {
            rows,
            handle_to_row: Vec::new(),
            materialized: OnceLock::new(),
        }
    }
}

impl Serialize for DenseEntityVars {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.as_btree().serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for DenseEntityVars {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let map = BTreeMap::<String, BTreeMap<String, ScriptValue>>::deserialize(deserializer)?;
        Ok(Self::from(map))
    }
}
