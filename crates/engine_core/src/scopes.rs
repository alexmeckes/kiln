//! Bounded action lifetimes independent of transform hierarchy and entity death.
use super::*;
use crate::deferred_commands::EntityLifetime;

pub const OWNERSHIP_SCOPES: &str = "engine.ownership_scopes@1";
pub const MAX_SCOPES: usize = 128;
pub const MAX_SCOPE_DEPTH: usize = 16;

/// Scene-local identity. IDs are never reused, including after explicit release.
/// Keep handles in registered state when they must survive checkpoint restore.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScopeId {
    scene_id: String,
    serial: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScopeCancellation {
    Explicit,
    OwnerExpired,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub enum ScopeStatus {
    Active,
    Cancelled { reason: ScopeCancellation },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScopeObservation {
    pub id: ScopeId,
    pub parent: Option<ScopeId>,
    pub owner: EntityLifetime,
    pub status: ScopeStatus,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Scopes {
    serial: u64,
    entries: BTreeMap<u64, ScopeObservation>,
}

pub type MessageCancellation = fn(&mut EngineWorld, &BTreeSet<ScopeId>, &ScopeCancellation);
pub type MessageReferences = fn(&EngineWorld, &BTreeSet<ScopeId>) -> bool;

/// Install only in factories that need shared cancellation across subsystems.
pub struct OwnershipScopesPlugin;
impl Plugin for OwnershipScopesPlugin {
    fn build(&self, builder: &mut EngineBuilder) -> Result<(), String> {
        builder.register_resource(OWNERSHIP_SCOPES, Scopes::default(), validate)?;
        builder
            .registry
            .resources
            .get_mut(OWNERSHIP_SCOPES)
            .unwrap()
            .descriptor["scope_contract"] = json!({
            "version": 1, "max_scopes": MAX_SCOPES, "max_depth": MAX_SCOPE_DEPTH,
            "owner": "same_entity_incarnation_through_ancestry",
            "cancel": "immediate_recursive_pending_work_only",
            "expiry": "accepted_boundary_before_deferred_and_after_deferred",
            "release": "cancelled_subtree_without_retained_adapter_references",
            "transfer": "scene_local_no_entity_only_transfer",
        });
        builder.add_resource_gated_restore_validator::<Scopes>(validate_world);
        Ok(())
    }
}

fn valid_id(id: &ScopeId) -> bool {
    id.serial > 0 && id.serial <= MAX_TICK && engine_model::is_canonical_uuid(&id.scene_id)
}

fn validate(scopes: &Scopes) -> Result<(), String> {
    if scopes.serial > MAX_TICK || scopes.entries.len() > MAX_SCOPES {
        return Err("Ownership scope capacity or serial exceeds bounds".into());
    }
    for (serial, scope) in &scopes.entries {
        if !valid_id(&scope.id)
            || *serial != scope.id.serial
            || *serial > scopes.serial
            || scope.owner.generation > MAX_TICK
            || !engine_model::is_canonical_uuid(&scope.owner.entity_id)
        {
            return Err("Invalid ownership scope identity or owner".into());
        }
        let mut cursor = scope;
        let mut depth = 1;
        while let Some(parent) = &cursor.parent {
            if !valid_id(parent)
                || parent.scene_id != scope.id.scene_id
                || parent.serial >= cursor.id.serial
            {
                return Err("Invalid ownership scope parent identity or ordering".into());
            }
            cursor = scopes
                .entries
                .get(&parent.serial)
                .ok_or("Missing scope parent")?;
            if cursor.id != *parent || cursor.owner != scope.owner {
                return Err("Ownership scope parent has a different owner".into());
            }
            if matches!(cursor.status, ScopeStatus::Cancelled { .. })
                && scope.status == ScopeStatus::Active
            {
                return Err("Active ownership scope descends from a cancelled scope".into());
            }
            depth += 1;
            if depth > MAX_SCOPE_DEPTH {
                return Err("Ownership scope nesting exceeds depth limit".into());
            }
        }
    }
    Ok(())
}

fn validate_world(world: &EngineWorld) -> Result<(), String> {
    let scopes = world
        .resource::<Scopes>()
        .ok_or("Missing ownership scopes")?;
    validate(scopes)?;
    let generation = world
        .resource::<entity_lifecycle::EntityLifecycle>()
        .unwrap()
        .serial;
    if scopes
        .entries
        .values()
        .any(|s| s.id.scene_id != world.scene_id || s.owner.generation > generation)
    {
        return Err("Ownership scope scene or owner history differs".into());
    }
    // Expired owners remain valid historical state until an accepted boundary.
    // Restoration and zero-time candidate edits never execute cancellation.
    Ok(())
}

fn check_handle(world: &EngineWorld, id: &ScopeId) -> Result<(), String> {
    if !valid_id(id) || id.scene_id != world.scene_id {
        return Err("Ownership scope handle belongs to another scene or is malformed".into());
    }
    Ok(())
}

fn record<'a>(world: &'a EngineWorld, id: &ScopeId) -> Option<&'a ScopeObservation> {
    if check_handle(world, id).is_err() {
        return None;
    }
    world
        .resource::<Scopes>()?
        .entries
        .get(&id.serial)
        .filter(|s| s.id == *id)
}

/// Status check for restore: an expired entity owner may still await its boundary.
pub(crate) fn scope_is_active(world: &EngineWorld, id: &ScopeId) -> bool {
    let mut current = record(world, id);
    for _ in 0..MAX_SCOPE_DEPTH {
        let Some(scope) = current else { return false };
        if scope.status != ScopeStatus::Active {
            return false;
        }
        match &scope.parent {
            None => return true,
            Some(parent) => current = record(world, parent),
        }
    }
    false
}

pub(crate) fn scope_is_live(world: &EngineWorld, id: &ScopeId) -> bool {
    scope_is_active(world, id)
        && record(world, id)
            .is_some_and(|s| world.entity_lifetime(&s.owner.entity_id).as_ref() == Some(&s.owner))
}

pub(crate) fn require_live_scope(
    world: &EngineWorld,
    id: &ScopeId,
) -> Result<EntityLifetime, String> {
    check_handle(world, id)?;
    if !scope_is_live(world, id) {
        return Err("Ownership scope is missing, cancelled or its owner expired".into());
    }
    Ok(record(world, id).unwrap().owner.clone())
}

pub(crate) fn validate_scope_binding(
    world: &EngineWorld,
    id: &ScopeId,
    owner: &EntityLifetime,
) -> Result<(), String> {
    check_handle(world, id)?;
    if record(world, id).is_none_or(|s| &s.owner != owner) {
        return Err("Operation ownership scope is missing or has a different incarnation".into());
    }
    Ok(())
}

fn subtree(scopes: &Scopes, id: &ScopeId) -> BTreeSet<ScopeId> {
    let mut selected = BTreeSet::from([id.clone()]);
    // Parent serials precede children, so this single ordered pass is complete.
    for scope in scopes.entries.values() {
        if scope.parent.as_ref().is_some_and(|p| selected.contains(p)) {
            selected.insert(scope.id.clone());
        }
    }
    selected
}

fn cancel_set(world: &mut EngineWorld, ids: &BTreeSet<ScopeId>, reason: ScopeCancellation) {
    // Registered adapters are trusted bounded subsystem mutations, never gameplay callbacks.
    time::cancel_scoped(world, ids, &reason);
    jobs::cancel_scoped(world, ids, &reason);
    value_modifiers::cancel_scoped(world, ids, &reason);
    deferred_commands::cancel_scoped(world, ids, &reason);
    for cancel in world.registry.scope_message_cancellations.clone() {
        cancel(world, ids, &reason);
    }
    let scopes = world.resource_mut::<Scopes>().unwrap();
    for id in ids {
        let scope = scopes.entries.get_mut(&id.serial).unwrap();
        if scope.status == ScopeStatus::Active {
            scope.status = ScopeStatus::Cancelled { reason };
        }
    }
}

impl EngineBuilder {
    /// Register a bounded subsystem cancellation adapter. Callbacks must only
    /// retire attached pending work, never invoke gameplay or publish effects.
    pub fn register_scope_adapter(
        &mut self,
        cancel: MessageCancellation,
        references: MessageReferences,
    ) -> &mut Self {
        self.registry.scope_message_cancellations.push(cancel);
        self.registry.scope_message_references.push(references);
        self
    }
}

impl EngineWorld {
    pub fn create_scope(
        &mut self,
        owner: &EntityLifetime,
        parent: Option<&ScopeId>,
    ) -> Result<ScopeId, String> {
        if self.entity_lifetime(&owner.entity_id).as_ref() != Some(owner) {
            return Err("Ownership scope entity incarnation is not live".into());
        }
        if let Some(parent) = parent
            && &require_live_scope(self, parent)? != owner
        {
            return Err("Nested ownership scopes must share the same entity incarnation".into());
        }
        let scopes = self
            .resource::<Scopes>()
            .ok_or("OwnershipScopesPlugin is not installed")?;
        if scopes.entries.len() >= MAX_SCOPES {
            return Err(
                "Ownership scope capacity reached; acknowledge work and release cancelled scopes"
                    .into(),
            );
        }
        let serial = scopes
            .serial
            .checked_add(1)
            .filter(|s| *s <= MAX_TICK)
            .ok_or("Ownership scope serial exhausted")?;
        let id = ScopeId {
            scene_id: self.scene_id.clone(),
            serial,
        };
        let mut candidate = scopes.clone();
        candidate.serial = serial;
        candidate.entries.insert(
            serial,
            ScopeObservation {
                id: id.clone(),
                parent: parent.cloned(),
                owner: owner.clone(),
                status: ScopeStatus::Active,
            },
        );
        validate(&candidate)?;
        *self.resource_mut::<Scopes>().unwrap() = candidate;
        Ok(id)
    }

    pub fn scope_observation(&self, id: &ScopeId) -> Result<Option<ScopeObservation>, String> {
        check_handle(self, id)?;
        Ok(record(self, id).cloned())
    }

    /// Immediately close this action and every descendant, preserving prior receipts.
    pub fn cancel_scope(&mut self, id: &ScopeId) -> Result<bool, String> {
        check_handle(self, id)?;
        let Some(scope) = record(self, id) else {
            return Ok(false);
        };
        if scope.status != ScopeStatus::Active {
            return Ok(false);
        }
        let ids = subtree(self.resource::<Scopes>().unwrap(), id);
        cancel_set(self, &ids, ScopeCancellation::Explicit);
        Ok(true)
    }

    /// Release a closed subtree after retained timer/job observations are taken.
    /// Historical deferred receipts and already published messages remain intact.
    pub fn release_scope(&mut self, id: &ScopeId) -> Result<bool, String> {
        check_handle(self, id)?;
        let Some(scope) = record(self, id) else {
            return Ok(false);
        };
        if scope.status == ScopeStatus::Active {
            return Err("Cancel an ownership scope before releasing it".into());
        }
        let scopes = self.resource::<Scopes>().unwrap();
        let ids = subtree(scopes, id);
        if ids
            .iter()
            .any(|id| scopes.entries[&id.serial].status == ScopeStatus::Active)
        {
            return Err("Cannot release an ownership scope with active descendants".into());
        }
        if time::has_scope_references(self, &ids)
            || jobs::has_scope_references(self, &ids)
            || value_modifiers::has_scope_references(self, &ids)
            || deferred_commands::has_scope_references(self, &ids)
            || self
                .registry
                .scope_message_references
                .iter()
                .any(|check| check(self, &ids))
        {
            return Err(
                "Ownership scope retains operations; acknowledge their terminal observations first"
                    .into(),
            );
        }
        self.resource_mut::<Scopes>()
            .unwrap()
            .entries
            .retain(|_, s| !ids.contains(&s.id));
        Ok(true)
    }
}

/// Called only at accepted runtime boundaries, never during restore/reconciliation.
pub(crate) fn expire(world: &mut EngineWorld) {
    let Some(scopes) = world.resource::<Scopes>() else {
        return;
    };
    if scopes.entries.is_empty() {
        return;
    }
    let mut expired: Option<BTreeSet<ScopeId>> = None;
    for scope in scopes.entries.values() {
        if scope.status == ScopeStatus::Active
            && world.entity_lifetime(&scope.owner.entity_id).as_ref() != Some(&scope.owner)
        {
            expired
                .get_or_insert_with(BTreeSet::new)
                .insert(scope.id.clone());
        }
    }
    if let Some(expired) = expired {
        cancel_set(world, &expired, ScopeCancellation::OwnerExpired);
    }
}
