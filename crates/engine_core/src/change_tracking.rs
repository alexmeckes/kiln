//! Incremental, bounded mutation observations. Values are never serialized to
//! discover changes; successful mutable access is conservatively a write.
use super::*;
use std::collections::VecDeque;

pub const CHANGE_TRACKING: &str = "engine.change_tracking@1";
pub const MAX_CHANGE_RECORDS: usize = 4096;
pub const MAX_CHANGE_BYTES: usize = 1024 * 1024;
pub const MAX_CHANGE_CURSORS: usize = 64;
const MAX_NAME_BYTES: usize = 256;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ChangeKind {
    EntityAdded,
    EntityRemoved,
    EntityChanged,
    ComponentAdded {
        component: String,
    },
    ComponentChanged {
        component: String,
    },
    ComponentRemoved {
        component: String,
    },
    ResourceChanged {
        resource: String,
    },
    ParentChanged,
    /// The entity's composed world transform may have changed. This does not
    /// claim its authored local Transform was written.
    WorldTransformInvalidated,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChangeRecord {
    pub revision: u64,
    pub tick: u64,
    /// None only for resource changes. Removed IDs/generations are provenance.
    pub entity_id: Option<String>,
    pub generation: Option<u64>,
    pub change: ChangeKind,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChangeBatch {
    pub scene_id: String,
    pub through_revision: u64,
    pub records: Vec<ChangeRecord>,
}
/// A serializable scene-stamped boundary. Prefer this to bare revisions when
/// retaining observations outside the consumer's scene-local resource.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChangeObservation {
    pub scene_id: String,
    pub revision: u64,
    /// Host-local discontinuity observation, not simulation/checkpoint authority.
    pub reset_epoch: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChangeReadError {
    Disabled,
    UnknownCursor,
    ForeignScene,
    ResetRequired { observed: u64, current: u64 },
    InvalidRevision,
    ResyncRequired { oldest_available: u64, current: u64 },
    RevisionExhausted,
}
impl std::fmt::Display for ChangeReadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for ChangeReadError {}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ChangeTracking {
    capacity: usize,
    revision: u64,
    /// All revisions <= floor have been evicted (or deliberately omitted).
    floor: u64,
    exhausted: bool,
    records: VecDeque<ChangeRecord>,
    bytes: usize,
    cursors: BTreeMap<String, u64>,
}
impl ChangeTracking {
    fn new(capacity: usize) -> Self {
        Self {
            capacity,
            revision: 0,
            floor: 0,
            exhausted: false,
            records: VecDeque::new(),
            bytes: 0,
            cursors: BTreeMap::new(),
        }
    }
    fn append(
        &mut self,
        tick: u64,
        entity_id: Option<&str>,
        generation: Option<u64>,
        change: ChangeKind,
    ) {
        let Some(revision) = self.revision.checked_add(1).filter(|n| *n <= MAX_TICK) else {
            self.exhausted = true;
            return;
        };
        self.revision = revision;
        let record = ChangeRecord {
            revision,
            tick,
            entity_id: entity_id.map(str::to_owned),
            generation,
            change,
        };
        // Serialize one bounded metadata record for accounting, never component
        // values or the scene. Unknown/oversized names force explicit resync.
        let bytes = serialized_byte_len(&record).unwrap_or(MAX_CHANGE_BYTES + 1);
        if !valid_names(&record.change) || bytes > MAX_CHANGE_BYTES {
            self.records.clear();
            self.bytes = 0;
            self.floor = revision;
            return;
        }
        while self.records.len() >= self.capacity || self.bytes + bytes > MAX_CHANGE_BYTES {
            let removed = self.records.pop_front().expect("nonzero journal capacity");
            self.bytes -= serialized_byte_len(&removed).unwrap();
            self.floor = removed.revision;
        }
        self.bytes += bytes;
        self.records.push_back(record);
    }
    fn validate_after(&self, after: u64) -> Result<(), ChangeReadError> {
        if self.exhausted {
            return Err(ChangeReadError::RevisionExhausted);
        }
        if after > self.revision {
            return Err(ChangeReadError::InvalidRevision);
        }
        if after < self.floor {
            return Err(ChangeReadError::ResyncRequired {
                oldest_available: self.floor + 1,
                current: self.revision,
            });
        }
        Ok(())
    }
    fn read(&self, after: u64, scene_id: &str) -> Result<ChangeBatch, ChangeReadError> {
        self.validate_after(after)?;
        Ok(ChangeBatch {
            scene_id: scene_id.into(),
            through_revision: self.revision,
            records: self
                .records
                // Retained revisions are contiguous from floor + 1. Indexing
                // that suffix avoids rescanning old history at every boundary.
                .range((after - self.floor) as usize..)
                .cloned()
                .collect(),
        })
    }
}
struct CountingWriter(usize);

impl std::io::Write for CountingWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0 += buf.len();
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn serialized_byte_len(record: &ChangeRecord) -> Result<usize, serde_json::Error> {
    let mut writer = CountingWriter(0);
    serde_json::to_writer(&mut writer, record)?;
    Ok(writer.0)
}

fn is_canonical_uuid(id: &str) -> bool {
    let bytes = id.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    bytes.iter().enumerate().all(|(i, &b)| match i {
        8 | 13 | 18 | 23 => b == b'-',
        _ => b.is_ascii_digit() || (b'a'..=b'f').contains(&b),
    })
}

fn valid_names(kind: &ChangeKind) -> bool {
    let name = match kind {
        ChangeKind::ComponentAdded { component }
        | ChangeKind::ComponentChanged { component }
        | ChangeKind::ComponentRemoved { component } => Some(component),
        ChangeKind::ResourceChanged { resource } => Some(resource),
        _ => None,
    };
    name.is_none_or(|n| !n.is_empty() && n.len() <= MAX_NAME_BYTES)
}
fn validate(state: &ChangeTracking) -> Result<(), String> {
    if state.capacity == 0
        || state.capacity > MAX_CHANGE_RECORDS
        || state.revision > MAX_TICK
        || state.floor > state.revision
        || state.records.len() > state.capacity
        || state.bytes > MAX_CHANGE_BYTES
        || state.cursors.len() > MAX_CHANGE_CURSORS
        || (state.exhausted && state.revision != MAX_TICK)
    {
        return Err("Invalid change tracking bounds".into());
    }
    if state
        .cursors
        .iter()
        .any(|(name, rev)| name.is_empty() || name.len() > 96 || *rev > state.revision)
    {
        return Err("Invalid change tracking cursor".into());
    }
    let mut previous = state.floor;
    let mut bytes = 0;
    for record in &state.records {
        if record.revision != previous + 1
            || record.revision > state.revision
            || record.tick > MAX_TICK
            || !valid_names(&record.change)
        {
            return Err("Invalid change tracking record ordering".into());
        }
        let resource = matches!(record.change, ChangeKind::ResourceChanged { .. });
        if resource != record.entity_id.is_none()
            || resource != record.generation.is_none()
            || record
                .entity_id
                .as_ref()
                .is_some_and(|id| !is_canonical_uuid(id))
            || record.generation.is_some_and(|g| g > MAX_TICK)
        {
            return Err("Invalid change tracking entity identity".into());
        }
        bytes += serialized_byte_len(record).map_err(|e| e.to_string())?;
        previous = record.revision;
    }
    if previous != state.revision || bytes != state.bytes {
        return Err("Invalid change tracking retained history accounting".into());
    }
    Ok(())
}
fn validate_world(world: &EngineWorld) -> Result<(), String> {
    let Some(state) = world.change_tracking() else {
        return Ok(());
    };
    if world.registry.resources[CHANGE_TRACKING].descriptor["initial"]["capacity"].as_u64()
        != Some(state.capacity as u64)
    {
        return Err("Change tracking capacity differs from registered configuration".into());
    }
    let serial = world
        .resource::<entity_lifecycle::EntityLifecycle>()
        .unwrap()
        .serial;
    for record in &state.records {
        if record.tick > world.tick() || record.generation.is_some_and(|g| g > serial) {
            return Err("Change record exceeds world clock or incarnation serial".into());
        }
        let known = match &record.change {
            ChangeKind::ComponentAdded { component }
            | ChangeKind::ComponentChanged { component }
            | ChangeKind::ComponentRemoved { component } => {
                world.registry.components.contains_key(component)
            }
            ChangeKind::ResourceChanged { resource } => {
                resource != CHANGE_TRACKING && world.registry.resources.contains_key(resource)
            }
            _ => true,
        };
        if !known {
            return Err("Change record references an unknown contract".into());
        }
    }
    Ok(())
}

/// Opt-in journals have no systems or startup callbacks. Capacity participates in
/// catalog identity; retained metadata and named cursors are checkpoint state.
pub struct ChangeTrackingPlugin {
    capacity: usize,
}
impl Default for ChangeTrackingPlugin {
    fn default() -> Self {
        Self {
            capacity: MAX_CHANGE_RECORDS,
        }
    }
}
impl ChangeTrackingPlugin {
    pub fn with_capacity(capacity: usize) -> Self {
        Self { capacity }
    }
}
impl Plugin for ChangeTrackingPlugin {
    fn build(&self, builder: &mut EngineBuilder) -> Result<(), String> {
        builder.register_resource(
            CHANGE_TRACKING,
            ChangeTracking::new(self.capacity),
            validate,
        )?;
        Ok(())
    }
}

impl EngineWorld {
    pub(crate) fn validate_change_tracking(&self) -> Result<(), String> {
        validate_world(self)
    }
    pub(crate) fn change_tracking_enabled(&self) -> bool {
        self.change_tracking_enabled
    }
    fn change_tracking(&self) -> Option<&ChangeTracking> {
        if !self.change_tracking_enabled {
            return None;
        }
        self.resource_by_name(CHANGE_TRACKING)?.downcast_ref()
    }
    fn change_tracking_mut(&mut self) -> Option<&mut ChangeTracking> {
        if !self.change_tracking_enabled {
            return None;
        }
        let slot = self.resource_slot_by_name(CHANGE_TRACKING)?;
        self.tick_dirty.touch_resource(slot);
        self.resources.get_mut(slot)?.downcast_mut()
    }
    pub fn change_revision(&self) -> Result<u64, ChangeReadError> {
        Ok(self
            .change_tracking()
            .ok_or(ChangeReadError::Disabled)?
            .revision)
    }
    /// Read retained metadata after a caller-owned revision. A bare revision is
    /// local to this scene runtime and must not be transplanted from another.
    pub fn changes_since(&self, after_revision: u64) -> Result<ChangeBatch, ChangeReadError> {
        self.change_tracking()
            .ok_or(ChangeReadError::Disabled)?
            .read(after_revision, self.scene_id())
    }
    pub fn observe_changes(&self) -> Result<ChangeObservation, ChangeReadError> {
        Ok(ChangeObservation {
            scene_id: self.scene_id().into(),
            revision: self.change_revision()?,
            reset_epoch: self.presentation_reset_epoch(),
        })
    }
    pub fn changes_after(
        &self,
        observation: &ChangeObservation,
    ) -> Result<ChangeBatch, ChangeReadError> {
        if observation.scene_id != self.scene_id() {
            return Err(ChangeReadError::ForeignScene);
        }
        if observation.reset_epoch != self.presentation_reset_epoch() {
            return Err(ChangeReadError::ResetRequired {
                observed: observation.reset_epoch,
                current: self.presentation_reset_epoch(),
            });
        }
        self.changes_since(observation.revision)
    }
    /// Start an independent subscriber at the current boundary. Obtain the
    /// caller's initial baseline before subscribing, under the same world borrow.
    pub fn subscribe_changes(&mut self, name: &str) -> Result<u64, String> {
        let state = self
            .change_tracking_mut()
            .ok_or("Change tracking disabled")?;
        if name.is_empty()
            || name.len() > 96
            || state.cursors.contains_key(name)
            || state.cursors.len() == MAX_CHANGE_CURSORS
        {
            return Err("Invalid, duplicate or excess change cursor".into());
        }
        state.cursors.insert(name.into(), state.revision);
        Ok(state.revision)
    }
    pub fn read_change_cursor(&self, name: &str) -> Result<ChangeBatch, ChangeReadError> {
        let state = self.change_tracking().ok_or(ChangeReadError::Disabled)?;
        state.read(
            *state
                .cursors
                .get(name)
                .ok_or(ChangeReadError::UnknownCursor)?,
            self.scene_id(),
        )
    }
    pub fn acknowledge_changes(
        &mut self,
        name: &str,
        through_revision: u64,
    ) -> Result<(), ChangeReadError> {
        let state = self
            .change_tracking_mut()
            .ok_or(ChangeReadError::Disabled)?;
        let current = *state
            .cursors
            .get(name)
            .ok_or(ChangeReadError::UnknownCursor)?;
        state.validate_after(current)?;
        if through_revision < current || through_revision > state.revision {
            return Err(ChangeReadError::InvalidRevision);
        }
        state.cursors.insert(name.into(), through_revision);
        Ok(())
    }
    /// Explicitly acknowledge loss after independently rebuilding the consumer's
    /// baseline. This never pretends evicted records were delivered.
    pub fn resync_change_cursor(&mut self, name: &str) -> Result<u64, ChangeReadError> {
        let state = self
            .change_tracking_mut()
            .ok_or(ChangeReadError::Disabled)?;
        let cursor = state
            .cursors
            .get_mut(name)
            .ok_or(ChangeReadError::UnknownCursor)?;
        *cursor = state.revision;
        Ok(*cursor)
    }
    pub fn unsubscribe_changes(&mut self, name: &str) -> bool {
        self.change_tracking_mut()
            .is_some_and(|s| s.cursors.remove(name).is_some())
    }
    pub(crate) fn record_resource_change(&mut self, name: &str) {
        // Every internal resource replacement reports here (validation dirty set).
        if let Some(slot) = self.resource_slot_by_name(name) {
            self.tick_dirty.touch_resource(slot);
        }
        if name == CHANGE_TRACKING || !self.change_tracking_enabled {
            return;
        }
        let tick = self.tick;
        if let Some(state) = self.change_tracking_mut() {
            state.append(
                tick,
                None,
                None,
                ChangeKind::ResourceChanged {
                    resource: name.into(),
                },
            );
        }
    }
    pub(crate) fn record_entity_change(&mut self, id: &str, change: ChangeKind) {
        if !self.change_tracking_enabled {
            return;
        }
        let generation = self.entity_generation(id);
        let tick = self.tick;
        if let Some(generation) = generation {
            self.change_tracking_mut()
                .unwrap()
                .append(tick, Some(id), Some(generation), change);
        }
    }
    pub(crate) fn record_component_change(&mut self, id: &str, name: &str, change: ChangeKind) {
        self.record_entity_change(id, change);
        if name == "engine.transform3d@1" {
            self.invalidate_world_transform(id);
        }
    }
    pub(crate) fn invalidate_world_transform(&mut self, id: &str) {
        if !self.change_tracking_enabled {
            return;
        }
        for descendant in self.subtree_ids(&BTreeSet::from([id.to_owned()])) {
            self.record_entity_change(&descendant, ChangeKind::WorldTransformInvalidated);
        }
    }
    pub(crate) fn tracked_component_names(&self, id: &str) -> BTreeSet<String> {
        let Some(meta) = self.entities.get(id) else {
            return BTreeSet::new();
        };
        self.registry
            .components
            .iter()
            .filter(|(_, binding)| {
                self.ecs
                    .components()
                    .get_id(binding.ty)
                    .is_some_and(|c| self.ecs.entity(meta.entity).contains_id(c))
            })
            .map(|(name, _)| name.clone())
            .collect()
    }
    pub(crate) fn record_entity_added(&mut self, id: &str) {
        if !self.change_tracking_enabled {
            return;
        }
        self.record_entity_change(id, ChangeKind::EntityAdded);
        for component in self.tracked_component_names(id) {
            self.record_entity_change(id, ChangeKind::ComponentAdded { component });
        }
        self.invalidate_world_transform(id);
    }
    pub(crate) fn record_entity_removed(&mut self, id: &str) {
        if !self.change_tracking_enabled {
            return;
        }
        for component in self.tracked_component_names(id) {
            self.record_entity_change(id, ChangeKind::ComponentRemoved { component });
        }
        self.record_entity_change(id, ChangeKind::EntityRemoved);
    }
}
