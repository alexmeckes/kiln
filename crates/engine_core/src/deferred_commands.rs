//! Bounded structural work owned by one entity incarnation. The kernel flushes
//! once after pause admission and before every scheduled consumer. This queue is
//! scene-local authority; it never transfers as an ordinary session resource.
use super::*;

pub const DEFERRED_COMMANDS: &str = "engine.deferred_commands@1";
pub const MAX_DEFERRED_COMMANDS: usize = 64;
pub const MAX_DEFERRED_BYTES: usize = 512 * 1024;
const MAX_ERROR_BYTES: usize = 512;

/// Ticket identity is local to one runtime scene. Acknowledging a result never
/// rewinds the serial, so a stale ticket cannot cancel later work in that scene.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct DeferredCommandId(u64);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EntityLifetime {
    pub entity_id: String,
    pub generation: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeferredCancellation {
    Explicit,
    OwnerExpired,
    TargetExpired,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub enum DeferredOutcome {
    Applied,
    Cancelled { reason: DeferredCancellation },
    Rejected { error: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeferredReceipt {
    pub id: DeferredCommandId,
    /// Provenance, not a live entity reference: results survive owner destruction.
    pub owner: EntityLifetime,
    pub outcome: DeferredOutcome,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PendingCommand {
    owner: EntityLifetime,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    scope: Option<crate::scopes::ScopeId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    atomic: Option<crate::atomic_commands::AtomicPayload>,
    batch: EntityBatch,
    /// Live endpoints observed during enqueue, including the removal closure.
    guards: BTreeMap<String, u64>,
    removed: BTreeSet<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DeferredCommands {
    serial: u64,
    // Integer JSON object keys round-trip exactly within MAX_TICK.
    pending: BTreeMap<DeferredCommandId, PendingCommand>,
    receipts: BTreeMap<DeferredCommandId, DeferredReceipt>,
}

/// Opt in through `builder.add_plugin(DeferredCommandsPlugin)`. No game rules,
/// callbacks or arbitrary closures can enter the saved command queue.
pub struct DeferredCommandsPlugin;
impl Plugin for DeferredCommandsPlugin {
    fn build(&self, builder: &mut EngineBuilder) -> Result<(), String> {
        builder.register_resource(
            DEFERRED_COMMANDS,
            DeferredCommands::default(),
            validate_queue,
        )?;
        builder.add_resource_gated_restore_validator::<DeferredCommands>(validate_world);
        Ok(())
    }
}

fn valid_entity_id(value: &str) -> bool {
    engine_model::is_canonical_uuid(value)
}

fn valid_lifetime(lifetime: &EntityLifetime) -> bool {
    valid_entity_id(&lifetime.entity_id) && lifetime.generation <= MAX_TICK
}

fn validate_queue(queue: &DeferredCommands) -> Result<(), String> {
    if queue.serial > MAX_TICK
        || queue.pending.len() + queue.receipts.len() > MAX_DEFERRED_COMMANDS
        || queue
            .pending
            .keys()
            .chain(queue.receipts.keys())
            .any(|id| id.0 == 0 || id.0 > queue.serial)
        || queue
            .pending
            .keys()
            .any(|id| queue.receipts.contains_key(id))
        || crate::canonical_hash::json_byte_len(&queue.pending)? > MAX_DEFERRED_BYTES
    {
        return Err("Invalid deferred command capacity or ticket identity".into());
    }
    for command in queue.pending.values() {
        if let Some(atomic) = &command.atomic {
            crate::atomic_commands::validate_shape(atomic, &command.batch, &command.removed)?;
        }
        if !valid_lifetime(&command.owner)
            || command.guards.len() > engine_model::MAX_ENTITIES
            || command
                .guards
                .iter()
                .any(|(id, generation)| !valid_entity_id(id) || *generation > MAX_TICK)
            || command
                .removed
                .iter()
                .any(|id| !command.guards.contains_key(id))
            || !command.batch.despawn.is_subset(&command.removed)
            || command
                .batch
                .replace
                .keys()
                .any(|id| !command.guards.contains_key(id) || command.removed.contains(id))
            || command
                .batch
                .spawn
                .keys()
                .any(|id| command.guards.contains_key(id))
            || command.batch.spawn.len() + command.batch.replace.len() + command.batch.despawn.len()
                > engine_model::MAX_ENTITIES
        {
            return Err("Invalid deferred lifetime or batch guards".into());
        }
    }
    for (id, receipt) in &queue.receipts {
        if receipt.id != *id
            || !valid_lifetime(&receipt.owner)
            || matches!(&receipt.outcome, DeferredOutcome::Rejected { error } if error.len() > MAX_ERROR_BYTES)
        {
            return Err("Invalid deferred receipt".into());
        }
    }
    Ok(())
}

/// All entity links outside newly created fragments need incarnation guards.
/// Historical UUID strings remain untouched, following the component registry.
fn batch_endpoints(world: &EngineWorld, batch: &EntityBatch) -> Result<BTreeSet<String>, String> {
    let mut ids: BTreeSet<_> = batch
        .replace
        .keys()
        .chain(batch.despawn.iter())
        .cloned()
        .collect();
    for entity in batch.spawn.values().chain(batch.replace.values()) {
        ids.extend(entity.parent.iter().cloned());
        for reference in world
            .registry
            .model
            .entity_references(entity)
            .map_err(|errors| serde_json::to_string(&errors).unwrap())?
        {
            ids.insert(reference.entity_id);
        }
    }
    ids.retain(|id| !batch.spawn.contains_key(id));
    Ok(ids)
}

fn validate_world(world: &EngineWorld) -> Result<(), String> {
    let Some(queue) = world.resource::<DeferredCommands>() else {
        return Ok(());
    };
    validate_queue(queue)?;
    let serial = world
        .resource::<entity_lifecycle::EntityLifecycle>()
        .unwrap()
        .serial;
    for command in queue.pending.values() {
        if let Some(atomic) = &command.atomic {
            crate::atomic_commands::validate_payload(
                world,
                atomic,
                &command.batch,
                &command.removed,
            )?;
            crate::atomic_commands::validate_component_guards(atomic, &command.guards)?;
            if crate::atomic_commands::component_endpoints(world, atomic, &command.batch)?
                .iter()
                .any(|id| !command.guards.contains_key(id))
            {
                return Err(
                    "Atomic component endpoint is missing its captured incarnation guard".into(),
                );
            }
        }
        if let Some(scope) = &command.scope {
            crate::scopes::validate_scope_binding(world, scope, &command.owner)?;
            if !crate::scopes::scope_is_active(world, scope) {
                return Err("Pending deferred command belongs to a closed ownership scope".into());
            }
        }
        for (id, entity) in command
            .batch
            .spawn
            .iter()
            .chain(command.batch.replace.iter())
        {
            if !valid_entity_id(id) {
                return Err("Deferred batch has invalid entity identity".into());
            }
            for (name, value) in &entity.components {
                if !world
                    .registry
                    .model
                    .validate_component(name, value)
                    .is_empty()
                {
                    return Err(format!("Deferred batch has invalid component {name}"));
                }
            }
        }
        if command.owner.generation > serial
            || command.guards.values().any(|g| *g > serial)
            || batch_endpoints(world, &command.batch)?
                .iter()
                .any(|id| !command.guards.contains_key(id))
        {
            return Err(
                "Deferred command has impossible incarnation or missing endpoint guard".into(),
            );
        }
    }
    if queue.receipts.values().any(|r| r.owner.generation > serial) {
        return Err("Deferred receipt has impossible owner incarnation".into());
    }
    // Stale owners/targets are intentionally restorable: cancellation belongs to
    // the next real boundary, never to checkpoint inspection or zero-time edits.
    Ok(())
}

impl EngineWorld {
    /// Validate incarnation provenance without requiring that its entity is live.
    /// Restore uses this to retain expired work until its next accepted boundary.
    pub fn validate_entity_lifetime_history(&self, owner: &EntityLifetime) -> Result<(), String> {
        if !valid_lifetime(owner)
            || owner.generation
                > self
                    .resource::<entity_lifecycle::EntityLifecycle>()
                    .unwrap()
                    .serial
        {
            return Err("Invalid entity lifetime history".into());
        }
        Ok(())
    }

    pub fn entity_lifetime(&self, id: &str) -> Option<EntityLifetime> {
        self.entity_generation(id).map(|generation| EntityLifetime {
            entity_id: id.into(),
            generation,
        })
    }

    /// Enqueue a batch valid against the current world. Existing endpoints are
    /// pinned to their incarnations; spawning a dependent group requires one batch.
    /// Enqueue never changes entities and consumes no ticket on failure.
    pub fn defer_entity_batch(
        &mut self,
        owner: &EntityLifetime,
        batch: EntityBatch,
    ) -> Result<DeferredCommandId, String> {
        self.defer_entity_batch_with_scope(owner, batch, None)
    }
    /// Queue structural work under the exact captured owner of a live scope.
    /// Scope metadata participates in the complete admission byte envelope.
    pub fn defer_scoped_entity_batch(
        &mut self,
        scope: &crate::scopes::ScopeId,
        batch: EntityBatch,
    ) -> Result<DeferredCommandId, String> {
        let owner = crate::scopes::require_live_scope(self, scope)?;
        self.defer_entity_batch_with_scope(&owner, batch, Some(scope))
    }
    fn defer_entity_batch_with_scope(
        &mut self,
        owner: &EntityLifetime,
        batch: EntityBatch,
        scope: Option<&crate::scopes::ScopeId>,
    ) -> Result<DeferredCommandId, String> {
        self.defer_entity_batch_with_atomic(owner, batch, scope, None)
    }
    pub(crate) fn defer_entity_batch_with_atomic(
        &mut self,
        owner: &EntityLifetime,
        batch: EntityBatch,
        scope: Option<&crate::scopes::ScopeId>,
        mut atomic: Option<crate::atomic_commands::AtomicPayload>,
    ) -> Result<DeferredCommandId, String> {
        let queue = self
            .resource::<DeferredCommands>()
            .ok_or("Install DeferredCommandsPlugin first")?;
        if queue.pending.len() + queue.receipts.len() >= MAX_DEFERRED_COMMANDS {
            return Err("Deferred command capacity reached; acknowledge receipts".into());
        }
        if self.entity_lifetime(&owner.entity_id).as_ref() != Some(owner) {
            return Err("Deferred command owner incarnation is not live".into());
        }
        let owner = owner.clone();
        let id = DeferredCommandId(
            queue
                .serial
                .checked_add(1)
                .filter(|id| *id <= MAX_TICK)
                .ok_or("Deferred ticket serial exhausted")?,
        );
        let removed = if let Some(payload) = &atomic {
            crate::atomic_commands::prepare_entities(self, &batch, payload)?
                .map(|prepared| prepared.removed)
                .unwrap_or_default()
        } else {
            self.prepare_entity_batch(batch.clone())?.removed
        };
        let mut endpoints = batch_endpoints(self, &batch)?;
        endpoints.extend(removed.iter().cloned());
        if let Some(payload) = &atomic {
            endpoints.extend(crate::atomic_commands::component_endpoints(
                self, payload, &batch,
            )?);
        }
        let guards = endpoints
            .into_iter()
            .map(|id| {
                self.entity_generation(&id)
                    .map(|generation| (id, generation))
                    .ok_or("Deferred endpoint is not live".to_owned())
            })
            .collect::<Result<_, _>>()?;
        if let Some(payload) = &mut atomic {
            crate::atomic_commands::capture_sources(self, payload, &batch, &removed)?;
        }
        let causal_entry = self.causal_recorder.is_some().then(|| {
            let writes = atomic.as_ref().map(|p| p.causal_component_writes());
            let (ins_raw, rem_raw) = writes.map(|w| (w.inserted, w.removed)).unwrap_or_default();
            let make_ref =
                |(entity_id, component): (String, String)| causal_trace::CausalComponentRef {
                    entity_label: self.label(&entity_id).map(str::to_owned),
                    entity_id,
                    component,
                };
            causal_trace::CausalDeferredCommand {
                command_id: id.0,
                owner_entity: owner.entity_id.clone(),
                owner_label: self.label(&owner.entity_id).map(str::to_owned),
                owner_generation: owner.generation,
                outcome: "enqueued".into(),
                spawned: batch.spawn.keys().cloned().collect(),
                replaced: batch.replace.keys().cloned().collect(),
                despawned: removed.iter().cloned().collect(),
                inserted_components: ins_raw.into_iter().map(make_ref).collect(),
                removed_components: rem_raw.into_iter().map(make_ref).collect(),
            }
        });
        let mut candidate = queue.clone();
        candidate.serial = id.0;
        candidate.pending.insert(
            id,
            PendingCommand {
                owner,
                scope: scope.cloned(),
                atomic,
                batch,
                guards,
                removed,
            },
        );
        validate_queue(&candidate)?;
        *self.resource_mut::<DeferredCommands>().unwrap() = candidate;
        if let (Some(rec), Some(entry)) = (&mut self.causal_recorder, causal_entry) {
            rec.deferred_commands_enqueued.push(entry);
        }
        Ok(id)
    }

    /// Pending tickets and durable results are separate; None can mean pending,
    /// already acknowledged or unknown. Inspect pending IDs when distinguishing them.
    pub fn deferred_receipt(&self, id: DeferredCommandId) -> Option<&DeferredReceipt> {
        self.resource::<DeferredCommands>()?.receipts.get(&id)
    }
    pub fn deferred_receipts(&self) -> impl Iterator<Item = &DeferredReceipt> {
        self.resource::<DeferredCommands>()
            .into_iter()
            .flat_map(|queue| queue.receipts.values())
    }
    pub fn pending_deferred_commands(&self) -> Vec<DeferredCommandId> {
        self.resource::<DeferredCommands>()
            .map(|q| q.pending.keys().copied().collect())
            .unwrap_or_default()
    }
    /// Explicit acknowledgement releases capacity. Results are never silently evicted.
    pub fn take_deferred_receipt(&mut self, id: DeferredCommandId) -> Option<DeferredReceipt> {
        self.resource_mut::<DeferredCommands>()?
            .receipts
            .remove(&id)
    }
    /// Idempotent: false for completed, acknowledged or unknown tickets.
    pub fn cancel_deferred_command(&mut self, id: DeferredCommandId) -> bool {
        let Some(queue) = self.resource_mut::<DeferredCommands>() else {
            return false;
        };
        let Some(command) = queue.pending.remove(&id) else {
            return false;
        };
        queue.receipts.insert(
            id,
            DeferredReceipt {
                id,
                owner: command.owner,
                outcome: DeferredOutcome::Cancelled {
                    reason: DeferredCancellation::Explicit,
                },
            },
        );
        true
    }
    /// Cancel only this captured incarnation, never a replacement sharing its UUID.
    pub fn cancel_deferred_owned(&mut self, owner: &EntityLifetime) -> usize {
        let ids: Vec<_> = self
            .resource::<DeferredCommands>()
            .map(|q| {
                q.pending
                    .iter()
                    .filter(|(_, c)| &c.owner == owner)
                    .map(|(id, _)| *id)
                    .collect()
            })
            .unwrap_or_default();
        for id in &ids {
            self.cancel_deferred_command(*id);
        }
        ids.len()
    }
}

pub(crate) fn flush(world: &mut EngineWorld) -> Result<(), String> {
    validate_world(world)?;
    let ids = world.pending_deferred_commands();
    for id in ids {
        let command = world
            .resource_mut::<DeferredCommands>()
            .unwrap()
            .pending
            .remove(&id)
            .unwrap();
        let mut causal_entry = world.causal_recorder.is_some().then(|| {
            let writes = command.atomic.as_ref().map(|p| p.causal_component_writes());
            let (ins_raw, rem_raw) = writes.map(|w| (w.inserted, w.removed)).unwrap_or_default();
            let make_ref =
                |(entity_id, component): (String, String)| causal_trace::CausalComponentRef {
                    entity_label: world.label(&entity_id).map(str::to_owned),
                    entity_id,
                    component,
                };
            causal_trace::CausalDeferredCommand {
                command_id: id.0,
                owner_entity: command.owner.entity_id.clone(),
                owner_label: world.label(&command.owner.entity_id).map(str::to_owned),
                owner_generation: command.owner.generation,
                outcome: String::new(),
                spawned: command.batch.spawn.keys().cloned().collect(),
                replaced: command.batch.replace.keys().cloned().collect(),
                despawned: command.removed.iter().cloned().collect(),
                inserted_components: ins_raw.into_iter().map(make_ref).collect(),
                removed_components: rem_raw.into_iter().map(make_ref).collect(),
            }
        });
        let outcome =
            if world.entity_lifetime(&command.owner.entity_id).as_ref() != Some(&command.owner) {
                DeferredOutcome::Cancelled {
                    reason: DeferredCancellation::OwnerExpired,
                }
            } else if command
                .guards
                .iter()
                .any(|(id, generation)| world.entity_generation(id) != Some(*generation))
            {
                DeferredOutcome::Cancelled {
                    reason: DeferredCancellation::TargetExpired,
                }
            } else {
                // Revalidate the complete removal closure and final candidate. Newly
                // attached children are never swept into a previously queued removal.
                let result = if let Some(atomic) = command.atomic {
                    crate::atomic_commands::apply(world, command.batch, atomic, &command.removed)
                } else {
                    world
                        .prepare_entity_batch(command.batch)
                        .and_then(|prepared| {
                            if prepared.removed != command.removed {
                                Err("Deferred destruction subtree changed".into())
                            } else {
                                world.commit_entity_batch(prepared).map(|_| ())
                            }
                        })
                };
                match result {
                    Ok(()) => DeferredOutcome::Applied,
                    Err(mut error) => {
                        let mut end = error.len().min(MAX_ERROR_BYTES);
                        while !error.is_char_boundary(end) {
                            end -= 1;
                        }
                        error.truncate(end);
                        DeferredOutcome::Rejected { error }
                    }
                }
            };
        if let (Some(rec), Some(mut entry)) = (&mut world.causal_recorder, causal_entry.take()) {
            entry.outcome = match &outcome {
                DeferredOutcome::Applied => "applied".into(),
                DeferredOutcome::Cancelled { .. } => "cancelled".into(),
                DeferredOutcome::Rejected { .. } => "rejected".into(),
            };
            rec.deferred_commands_applied.push(entry);
        }
        world
            .resource_mut::<DeferredCommands>()
            .unwrap()
            .receipts
            .insert(
                id,
                DeferredReceipt {
                    id,
                    owner: command.owner,
                    outcome,
                },
            );
    }
    Ok(())
}

/// Cancel queued structural effects synchronously. Durable receipts keep owner
/// provenance but no scope reference, matching ordinary receipt semantics.
pub(crate) fn cancel_scoped(
    world: &mut EngineWorld,
    scopes: &BTreeSet<crate::scopes::ScopeId>,
    reason: &crate::scopes::ScopeCancellation,
) {
    let Some(queue) = world.resource_mut::<DeferredCommands>() else {
        return;
    };
    let ids: Vec<_> = queue
        .pending
        .iter()
        .filter(|(_, command)| {
            command
                .scope
                .as_ref()
                .is_some_and(|scope| scopes.contains(scope))
        })
        .map(|(id, _)| *id)
        .collect();
    for id in ids {
        let command = queue.pending.remove(&id).unwrap();
        queue.receipts.insert(
            id,
            DeferredReceipt {
                id,
                owner: command.owner,
                outcome: DeferredOutcome::Cancelled {
                    reason: match reason {
                        crate::scopes::ScopeCancellation::OwnerExpired => {
                            DeferredCancellation::OwnerExpired
                        }
                        crate::scopes::ScopeCancellation::Explicit => {
                            DeferredCancellation::Explicit
                        }
                    },
                },
            },
        );
    }
}
pub(crate) fn has_scope_references(
    world: &EngineWorld,
    scopes: &BTreeSet<crate::scopes::ScopeId>,
) -> bool {
    world.resource::<DeferredCommands>().is_some_and(|queue| {
        queue.pending.values().any(|command| {
            command
                .scope
                .as_ref()
                .is_some_and(|scope| scopes.contains(scope))
        })
    })
}
