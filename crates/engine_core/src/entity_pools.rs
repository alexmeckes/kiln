//! Bounded scene-local spawn slots. Idle definitions are not live ECS entities.
//! Slots reuse prepared identities, never entity incarnations or solver authority.
use super::*;
use crate::deferred_commands::EntityLifetime;

pub const ENTITY_POOLS: &str = "engine.entity_pools@1";
pub const MAX_ENTITY_POOLS: usize = 32;
pub const MAX_ENTITY_POOL_SLOTS: usize = 256;
pub const MAX_ENTITY_POOL_MEMBERS: usize = 1024;
pub const MAX_ENTITY_POOL_BYTES: usize = 1024 * 1024;

/// Handle within one scene/checkpoint lineage. Removed pool serials never recycle.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EntityPoolId {
    scene_id: String,
    serial: u64,
}
/// Capture this receipt on acquire. A slot index or UUID alone cannot return a lease.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EntityPoolLease {
    pub pool: EntityPoolId,
    pub slot: usize,
    pub members: Vec<EntityLifetime>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntityPoolObservation {
    pub capacity: usize,
    pub occupied: Vec<EntityPoolLease>,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Slot {
    /// Complete, closed fragment, e.g. a prefab expanded once before pool creation.
    reset: BTreeMap<String, EntityDef>,
    generation: Option<u64>,
    // Immutable private definitions: repeated tick validation need not decode them again.
    // Checkpoint decoding creates an empty cache; it is never saved authority.
    #[serde(skip)]
    warmed: Arc<std::sync::OnceLock<PreparedSlot>>,
}
struct PreparedSlot {
    ecs: EcsWorld,
    entities: BTreeMap<String, EntityMeta>,
}
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Pools {
    serial: u64,
    pools: BTreeMap<u64, Vec<Slot>>,
}

pub struct EntityPoolsPlugin;
impl Plugin for EntityPoolsPlugin {
    fn build(&self, builder: &mut EngineBuilder) -> Result<(), String> {
        builder.register_resource(ENTITY_POOLS, Pools::default(), validate)?;
        builder
            .registry
            .resources
            .get_mut(ENTITY_POOLS)
            .unwrap()
            .descriptor["entity_pool_contract"] = json!({
            "version": 1, "max_pools": MAX_ENTITY_POOLS, "max_slots_total": MAX_ENTITY_POOL_SLOTS,
            "max_members_total": MAX_ENTITY_POOL_MEMBERS, "max_bytes": MAX_ENTITY_POOL_BYTES,
            "acquire": "lowest_idle_slot_or_none; checked_spawn; fresh_incarnation",
            "reset": "complete_closed_fragment; no_callbacks; prepared_prefab_expansions_supported",
            "return": "exact_lease; checked_reference_repair; reject_foreign_descendants_or_replacements",
            "idle": "definitions_only; absent_from_ECS_physics_queries_and_presentation",
            "prewarm": "retain_decoded_reset_components; no_live_ECS_GPU_or_solver_retention",
            "restore": "validate_only; preserve_occupied_and_expired_leases; no_cleanup_or_acquire",
            "ownership": "scene_local; explicit_return; remove_only_when_idle"
        });
        builder.add_restore_validator(validate_world);
        Ok(())
    }
}
fn validate(pools: &Pools) -> Result<(), String> {
    if pools.serial > MAX_TICK || pools.pools.len() > MAX_ENTITY_POOLS {
        return Err("Entity pool count/serial exceeds bounds".into());
    }
    let mut ids = BTreeSet::new();
    let mut slots = 0;
    for (serial, members) in &pools.pools {
        if *serial == 0 || *serial > pools.serial || members.is_empty() {
            return Err("Invalid entity pool identity/capacity".into());
        }
        slots += members.len();
        for slot in members {
            if slot.reset.is_empty() || slot.generation.is_some_and(|g| g == 0 || g > MAX_TICK) {
                return Err("Invalid entity pool slot or lease generation".into());
            }
            for id in slot.reset.keys() {
                if !uuid::Uuid::parse_str(id).is_ok_and(|u| u.to_string() == *id) || !ids.insert(id)
                {
                    return Err("Entity pool slots require unique canonical UUIDs".into());
                }
            }
        }
    }
    // Reserve enough wire space for every idle slot's largest future generation.
    // Acquisition then cannot fail its byte budget after publishing live entities.
    let generation_width = MAX_TICK.to_string().len();
    let lease_headroom: usize = pools
        .pools
        .values()
        .flatten()
        .map(|slot| {
            generation_width.saturating_sub(slot.generation.map_or(4, |g| g.to_string().len()))
        })
        .sum();
    if slots > MAX_ENTITY_POOL_SLOTS
        || ids.len() > MAX_ENTITY_POOL_MEMBERS
        || serde_json::to_vec(pools).map_err(|e| e.to_string())?.len() + lease_headroom
            > MAX_ENTITY_POOL_BYTES
    {
        return Err("Entity pool slot/member/byte capacity exceeded".into());
    }
    Ok(())
}
fn pools(world: &EngineWorld) -> Result<&Pools, String> {
    world
        .resource::<Pools>()
        .ok_or_else(|| "EntityPoolsPlugin is not installed".into())
}
fn prewarm(world: &EngineWorld, slot: &Slot) -> Result<(), String> {
    if slot.warmed.get().is_some() {
        return Ok(());
    }
    let reset = &slot.reset;
    for entity in reset.values() {
        if entity
            .parent
            .as_ref()
            .is_some_and(|id| !reset.contains_key(id))
        {
            return Err("Entity pool fragment has an external parent".into());
        }
        for reference in world
            .registry
            .model
            .entity_references(entity)
            .map_err(|e| format!("{e:?}"))?
        {
            if !reset.contains_key(&reference.entity_id) {
                return Err("Entity pool fragment has an external component reference".into());
            }
        }
    }
    // Exercise runtime codecs as well as model validation without live publication.
    let prepared = EngineWorld::from_scene(
        Scene {
            schema_version: 1,
            id: world.scene_id.clone(),
            label: "Entity pool reset".into(),
            entities: reset.clone(),
        },
        world.seed,
        world.registry.clone(),
    )?;
    let _ = slot.warmed.set(PreparedSlot {
        ecs: prepared.ecs,
        entities: prepared.entities,
    });
    Ok(())
}
fn validate_world(world: &EngineWorld) -> Result<(), String> {
    let pools = pools(world)?;
    validate(pools)?;
    let serial = world
        .resource::<entity_lifecycle::EntityLifecycle>()
        .unwrap()
        .serial;
    for slot in pools.pools.values().flatten() {
        if slot.generation.is_some_and(|g| g > serial) {
            return Err("Entity pool lease generation is from the future".into());
        }
        prewarm(world, slot)?;
    }
    // Missing/replaced live members remain historical leases until explicit return.
    // Validation must never attach a historical lease to a replacement incarnation.
    Ok(())
}
fn slots<'a>(world: &'a EngineWorld, id: &EntityPoolId) -> Result<&'a [Slot], String> {
    if id.scene_id != world.scene_id {
        return Err("Entity pool belongs to another scene".into());
    }
    pools(world)?
        .pools
        .get(&id.serial)
        .map(Vec::as_slice)
        .ok_or_else(|| "Unknown entity pool".into())
}
fn lease(pool: &EntityPoolId, index: usize, slot: &Slot) -> Option<EntityPoolLease> {
    slot.generation.map(|generation| EntityPoolLease {
        pool: pool.clone(),
        slot: index,
        members: slot
            .reset
            .keys()
            .map(|id| EntityLifetime {
                entity_id: id.clone(),
                generation,
            })
            .collect(),
    })
}
impl EngineWorld {
    /// Prewarm explicit closed fragments in slot order. Expand prefabs once with
    /// distinct instance IDs before calling. Failure publishes nothing.
    pub fn create_entity_pool(
        &mut self,
        fragments: Vec<BTreeMap<String, EntityDef>>,
    ) -> Result<EntityPoolId, String> {
        let mut candidate = pools(self)?.clone();
        let serial = candidate
            .serial
            .checked_add(1)
            .filter(|n| *n <= MAX_TICK)
            .ok_or("Entity pool serial exhausted")?;
        candidate.serial = serial;
        candidate.pools.insert(
            serial,
            fragments
                .into_iter()
                .map(|reset| Slot {
                    reset,
                    generation: None,
                    warmed: Arc::default(),
                })
                .collect(),
        );
        validate(&candidate)?;
        for slot in &candidate.pools[&serial] {
            if slot.reset.keys().any(|id| self.contains(id)) {
                return Err("Entity pool slot identity is already live".into());
            }
            prewarm(self, slot)?;
        }
        *self.resource_mut::<Pools>().unwrap() = candidate;
        Ok(EntityPoolId {
            scene_id: self.scene_id.clone(),
            serial,
        })
    }
    pub fn entity_pool(&self, id: &EntityPoolId) -> Result<EntityPoolObservation, String> {
        let slots = slots(self, id)?;
        Ok(EntityPoolObservation {
            capacity: slots.len(),
            occupied: slots
                .iter()
                .enumerate()
                .filter_map(|(i, s)| lease(id, i, s))
                .collect(),
        })
    }
    /// Exhaustion is None, never growth or implicit eviction. Immediate structural
    /// mutation: call before subsystem consumers (or in an edited candidate).
    pub fn acquire_entity_pool(
        &mut self,
        id: &EntityPoolId,
    ) -> Result<Option<EntityPoolLease>, String> {
        let Some((index, slot)) = slots(self, id)?
            .iter()
            .enumerate()
            .find(|(_, s)| s.generation.is_none())
        else {
            return Ok(None);
        };
        prewarm(self, slot)?;
        if slot.reset.keys().any(|id| self.contains(id)) {
            return Err("Entity pool slot identity is already live".into());
        }
        let warmed = slot.warmed.clone();
        let ids: Vec<_> = slot.reset.keys().cloned().collect();
        let mut scene = self.scene()?;
        scene.entities.extend(slot.reset.clone());
        let generation = self.next_generation()?;
        // Keep complete current-scene admission. Only runtime component decoding
        // is reused; registry validators and foreign-ID checks are never skipped.
        let errors = scene.validate_with_registry(&self.registry.model);
        if !errors.is_empty() {
            return Err(serde_json::to_string(&errors).unwrap());
        }
        let prepared = warmed.get().unwrap();
        for id in &ids {
            let definition = scene.entities.remove(id).unwrap();
            let entity = self
                .ecs
                .spawn(typed_queries::RuntimeEntityId(Arc::from(id.as_str())))
                .id();
            let source = prepared.entities[id].entity;
            for name in definition.components.keys() {
                (self.registry.components[name].copy)(&prepared.ecs, source, &mut self.ecs, entity);
            }
            self.entities.insert(
                id.clone(),
                EntityMeta {
                    entity,
                    label: definition.label,
                    parent: definition.parent,
                },
            );
        }
        self.attach_hierarchy(ids.iter().cloned());
        self.record_spawn(&ids, generation);
        for id in &ids {
            self.record_entity_added(id);
        }
        self.mark_presentation_structure_change(ids);
        let slot = &mut self
            .resource_mut::<Pools>()
            .unwrap()
            .pools
            .get_mut(&id.serial)
            .unwrap()[index];
        slot.generation = Some(generation);
        Ok(lease(id, index, slot))
    }
    /// Full reset is applied on the next acquire. No previous live component,
    /// velocity, child or runtime callback is retained in the idle definitions.
    pub fn return_entity_pool(&mut self, receipt: &EntityPoolLease) -> Result<(), String> {
        self.return_entity_pool_with_repairs(receipt, BTreeMap::new())
    }
    /// Repair surviving declared references atomically with return. Unrelated
    /// descendants and replacement incarnations reject instead of being destroyed.
    pub fn return_entity_pool_with_repairs(
        &mut self,
        receipt: &EntityPoolLease,
        repairs: BTreeMap<String, EntityDef>,
    ) -> Result<(), String> {
        let slot = slots(self, &receipt.pool)?
            .get(receipt.slot)
            .ok_or("Unknown entity pool slot")?;
        if lease(&receipt.pool, receipt.slot, slot).as_ref() != Some(receipt) {
            return Err("Stale or malformed entity pool lease".into());
        }
        let mut live = BTreeSet::new();
        for member in &receipt.members {
            if let Some(generation) = self.entity_generation(&member.entity_id) {
                if generation != member.generation {
                    return Err("Entity pool member was replaced by another incarnation".into());
                }
                live.insert(member.entity_id.clone());
            }
        }
        if self.subtree_ids(&live) != live {
            return Err("Entity pool return would remove foreign descendants".into());
        }
        self.apply_entity_batch(EntityBatch {
            despawn: live,
            replace: repairs,
            ..Default::default()
        })?;
        self.resource_mut::<Pools>()
            .unwrap()
            .pools
            .get_mut(&receipt.pool.serial)
            .unwrap()[receipt.slot]
            .generation = None;
        Ok(())
    }
    /// Removing a pool is explicit and allowed only after every lease is returned.
    pub fn remove_entity_pool(&mut self, id: &EntityPoolId) -> Result<(), String> {
        if slots(self, id)?
            .iter()
            .any(|slot| slot.generation.is_some())
        {
            return Err("Return all entity pool leases before removing the pool".into());
        }
        self.resource_mut::<Pools>()
            .unwrap()
            .pools
            .remove(&id.serial);
        Ok(())
    }
}
