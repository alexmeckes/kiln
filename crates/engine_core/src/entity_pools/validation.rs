//! Bounds, closed-fragment admission and transient reset decoding.
//! Repeated world validation may warm caches, but never publishes live entities.
use super::*;

fn decimal_digits(mut n: u64) -> usize {
    let mut digits = 1;
    while n >= 10 {
        n /= 10;
        digits += 1;
    }
    digits
}

pub(super) fn validate_ledger(pools: &Pools) -> Result<(), String> {
    if pools.serial > MAX_TICK || pools.pools.len() > MAX_ENTITY_POOLS {
        return Err("Entity pool count/serial exceeds bounds".into());
    }
    let mut member_ids = BTreeSet::new();
    let mut slot_count = 0;
    for (serial, slots) in &pools.pools {
        if *serial == 0 || *serial > pools.serial || slots.is_empty() {
            return Err("Invalid entity pool identity/capacity".into());
        }
        slot_count += slots.len();
        for slot in slots {
            if slot.reset.is_empty() || slot.generation.is_some_and(|g| g == 0 || g > MAX_TICK) {
                return Err("Invalid entity pool slot or lease generation".into());
            }
            for id in slot.reset.keys() {
                if !engine_model::is_canonical_uuid(id) || !member_ids.insert(id) {
                    return Err("Entity pool slots require unique canonical UUIDs".into());
                }
            }
        }
    }
    // Reserve enough wire space for every idle slot's largest future generation.
    // Acquisition then cannot fail its byte budget after publishing live entities.
    let generation_width = decimal_digits(MAX_TICK);
    let lease_headroom: usize = pools
        .pools
        .values()
        .flatten()
        .map(|slot| generation_width.saturating_sub(slot.generation.map_or(4, decimal_digits)))
        .sum();
    if slot_count > MAX_ENTITY_POOL_SLOTS
        || member_ids.len() > MAX_ENTITY_POOL_MEMBERS
        || crate::canonical_hash::json_byte_len(pools)? + lease_headroom > MAX_ENTITY_POOL_BYTES
    {
        return Err("Entity pool slot/member/byte capacity exceeded".into());
    }
    Ok(())
}
pub(super) fn prewarm(world: &EngineWorld, slot: &Slot) -> Result<(), String> {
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
    let mut members = Vec::with_capacity(reset.len());
    let mut component_types = Vec::new();
    for (id, definition) in reset {
        let meta = &prepared.entities[id];
        let mut copies = Vec::with_capacity(definition.components.len());
        for name in definition.components.keys() {
            let binding = &world.registry.components[name];
            copies.push(binding.copy);
            if !component_types.contains(&binding.ty) {
                component_types.push(binding.ty);
            }
        }
        members.push(PreparedMember {
            id: id.clone(),
            source: meta.entity,
            label: meta.label.clone(),
            parent: meta.parent.clone(),
            canonical_uuid: meta.canonical_uuid,
            label_valid: meta.label_valid,
            copies,
        });
    }
    let _ = slot.warmed.set(PreparedSlot {
        ecs: prepared.ecs,
        members,
        component_types,
    });
    Ok(())
}
pub(super) fn validate_world(world: &EngineWorld) -> Result<(), String> {
    let pools = pools(world)?;
    validate_ledger(pools)?;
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
