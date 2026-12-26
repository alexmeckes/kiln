//! Bounded scene-local spawn slots. Idle definitions are not live ECS entities.
//! Slots reuse prepared identities, never entity incarnations or solver authority.
use crate::{
    EngineBuilder, EngineWorld, EntityBatch, EntityMeta, MAX_TICK, Plugin,
    deferred_commands::EntityLifetime, entity_lifecycle, typed_queries,
};
use bevy_ecs::{entity::Entity, world::World as EcsWorld};
use engine_model::{EntityDef, Scene};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, OnceLock},
};

mod validation;
use validation::{prewarm, validate_ledger, validate_world};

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
    warmed: Arc<OnceLock<PreparedSlot>>,
}
struct PreparedMember {
    id: String,
    source: Entity,
    label: String,
    parent: Option<String>,
    canonical_uuid: bool,
    label_valid: bool,
    copies: Vec<fn(&EcsWorld, Entity, &mut EcsWorld, Entity)>,
}

struct PreparedSlot {
    ecs: EcsWorld,
    members: Vec<PreparedMember>,
    component_types: Vec<std::any::TypeId>,
}
impl PreparedSlot {
    /// Called only after the complete candidate scene passes admission. Registered
    /// component clones are trusted and infallible; publication preserves UUID order.
    fn insert_members(&self, world: &mut EngineWorld) -> Vec<String> {
        let mut ids = Vec::with_capacity(self.members.len());
        let mut inserted_handles = Vec::with_capacity(self.members.len());
        for member in &self.members {
            let id_arc: Arc<str> = Arc::from(member.id.as_str());
            let uuid = crate::entity_table::parse_canonical_uuid(&member.id);
            let entity = world
                .ecs
                .spawn(typed_queries::RuntimeEntityId {
                    id: Arc::clone(&id_arc),
                    uuid,
                    handle: crate::EntityHandle(u32::MAX),
                })
                .id();
            for &copy in &member.copies {
                copy(&self.ecs, member.source, &mut world.ecs, entity);
            }
            let handle = world.entities.insert(
                id_arc,
                EntityMeta {
                    entity,
                    label: member.label.clone(),
                    parent: member.parent.clone(),
                    canonical_uuid: member.canonical_uuid,
                    label_valid: member.label_valid,
                },
            );
            world
                .ecs
                .get_mut::<typed_queries::RuntimeEntityId>(entity)
                .expect("pooled entity has RuntimeEntityId")
                .handle = handle;
            inserted_handles.push(handle);
            ids.push(member.id.clone());
        }
        if !ids.is_empty() {
            let mut touched: Vec<bevy_ecs::component::ComponentId> =
                Vec::with_capacity(self.component_types.len() + 1);
            if let Some(rt_id) = world
                .ecs
                .components()
                .get_id(std::any::TypeId::of::<typed_queries::RuntimeEntityId>())
            {
                touched.push(rt_id);
            }
            for &ty in &self.component_types {
                if let Some(comp_id) = world.ecs.components().get_id(ty) {
                    touched.push(comp_id);
                }
            }
            world.bump_topology_for_components(&touched);
            for handle in inserted_handles {
                world.tick_dirty.record_spawned_handle(handle);
            }
        }
        ids
    }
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
        builder.register_resource(ENTITY_POOLS, Pools::default(), validate_ledger)?;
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
        builder.add_resource_gated_restore_validator::<Pools>(validate_world);
        Ok(())
    }
}
fn pools(world: &EngineWorld) -> Result<&Pools, String> {
    world
        .resource::<Pools>()
        .ok_or_else(|| "EntityPoolsPlugin is not installed".into())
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
/// Resolve only surviving members of the exact lease. Foreign children and
/// replacement incarnations must be handled explicitly by the caller.
fn returnable_members(
    world: &EngineWorld,
    receipt: &EntityPoolLease,
) -> Result<BTreeSet<String>, String> {
    let slot = slots(world, &receipt.pool)?
        .get(receipt.slot)
        .ok_or("Unknown entity pool slot")?;
    if lease(&receipt.pool, receipt.slot, slot).as_ref() != Some(receipt) {
        return Err("Stale or malformed entity pool lease".into());
    }
    let mut live = BTreeSet::new();
    for member in &receipt.members {
        if let Some(generation) = world.entity_generation(&member.entity_id) {
            if generation != member.generation {
                return Err("Entity pool member was replaced by another incarnation".into());
            }
            live.insert(member.entity_id.clone());
        }
    }
    if world.subtree_ids(&live) != live {
        return Err("Entity pool return would remove foreign descendants".into());
    }
    Ok(live)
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
        validate_ledger(&candidate)?;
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
    /// Inspect capacity and retained leases, including externally destroyed members.
    pub fn entity_pool(&self, id: &EntityPoolId) -> Result<EntityPoolObservation, String> {
        let slots = slots(self, id)?;
        Ok(EntityPoolObservation {
            capacity: slots.len(),
            occupied: slots
                .iter()
                .enumerate()
                .filter_map(|(index, slot)| lease(id, index, slot))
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
            .find(|(_, slot)| slot.generation.is_none())
        else {
            return Ok(None);
        };
        prewarm(self, slot)?;
        if slot.reset.keys().any(|id| self.contains(id)) {
            return Err("Entity pool slot identity is already live".into());
        }
        let warmed = slot.warmed.clone();
        // Keep complete current-scene admission. Only runtime component decoding
        // is reused; registry validators and foreign-ID checks are never skipped.
        self.validate_spawn_definitions(&slot.reset)?;
        let generation = self.next_generation()?;
        let prepared = warmed.get().unwrap();
        let ids = prepared.insert_members(self);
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
        let live = returnable_members(self, receipt)?;
        if repairs.is_empty() {
            if !live.is_empty() && !self.try_despawn_checked_in_place(&live)? {
                self.apply_entity_batch(EntityBatch {
                    despawn: live,
                    ..Default::default()
                })?;
            }
        } else {
            self.apply_entity_batch(EntityBatch {
                despawn: live,
                replace: repairs,
                ..Default::default()
            })?;
        }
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
