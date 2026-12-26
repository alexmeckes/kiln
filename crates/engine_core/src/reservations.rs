//! Scene-local scarce capacity with scoped ownership and deterministic FIFO admission.
//! A grant coordinates game code; it never moves actors or enforces physical access.
use super::*;
use crate::{
    deferred_commands::EntityLifetime,
    scopes::{ScopeCancellation, ScopeId},
};

pub const RESERVATIONS: &str = "engine.reservations@1";
pub const MAX_RESERVATION_POOLS: usize = 64;
pub const MAX_RESERVATIONS: usize = 256;
pub const MAX_POOL_CAPACITY: u16 = 1024;
pub const MAX_RESERVATION_BYTES: usize = 256 * 1024;

/// Identity within one scene's checkpoint lineage; serials never recycle.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReservationPoolId {
    scene_id: String,
    serial: u64,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReservationId {
    scene_id: String,
    serial: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReservationCancellation {
    ScopeCancelled,
    OwnerExpired,
    PoolRemoved,
    PoolExpired,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub enum ReservationStatus {
    Waiting,
    Granted,
    Released,
    Cancelled { reason: ReservationCancellation },
}
impl ReservationStatus {
    fn active(&self) -> bool {
        matches!(self, Self::Waiting | Self::Granted)
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReservationObservation {
    pub id: ReservationId,
    pub pool: ReservationPoolId,
    /// Historical claimant incarnation, retained even after cancellation.
    pub owner: EntityLifetime,
    /// Detached on termination so receipts do not prevent scope retirement.
    pub scope: Option<ScopeId>,
    pub units: u16,
    pub status: ReservationStatus,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReservationPoolObservation {
    pub id: ReservationPoolId,
    pub owner: EntityLifetime,
    pub capacity: u16,
    pub held_units: u16,
    /// Oldest first. Requests are all-or-nothing; a large head blocks smaller followers.
    pub waiting: Vec<ReservationId>,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Pool {
    owner: EntityLifetime,
    capacity: u16,
}
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Ledger {
    pool_serial: u64,
    request_serial: u64,
    pools: BTreeMap<u64, Pool>,
    requests: BTreeMap<u64, ReservationObservation>,
}

pub struct ReservationsPlugin;
impl Plugin for ReservationsPlugin {
    fn build(&self, builder: &mut EngineBuilder) -> Result<(), String> {
        if !builder
            .registry
            .resources
            .contains_key(scopes::OWNERSHIP_SCOPES)
        {
            return Err("ReservationsPlugin requires OwnershipScopesPlugin first".into());
        }
        builder.register_resource(RESERVATIONS, Ledger::default(), validate)?;
        builder
            .registry
            .resources
            .get_mut(RESERVATIONS)
            .unwrap()
            .descriptor["reservation_contract"] = json!({
            "version":1, "max_pools":MAX_RESERVATION_POOLS, "max_requests_including_receipts":MAX_RESERVATIONS,
            "max_capacity":MAX_POOL_CAPACITY, "max_bytes":MAX_RESERVATION_BYTES,
            "queue":"strict_fifo_request_serial_all_or_nothing_no_bypass",
            "grant":"accepted_boundary_after_deferred_and_scope_expiry_including_pause",
            "release":"immediate_capacity_release_terminal_receipt_until_taken",
            "ownership":"pool_entity_incarnation_and_claimant_scope",
            "restore":"validate_only_no_grants_or_cleanup", "transfer":"scene_local",
        });
        builder.register_scope_adapter(cancel_scoped, has_scope_references);
        builder.add_resource_gated_restore_validator::<Ledger>(validate_world);
        Ok(())
    }
}
fn valid_uuid(id: &str) -> bool {
    engine_model::is_canonical_uuid(id)
}
fn valid_owner(owner: &EntityLifetime) -> bool {
    valid_uuid(&owner.entity_id) && owner.generation <= MAX_TICK
}
fn valid_handle(scene: &str, serial: u64) -> bool {
    valid_uuid(scene) && serial > 0 && serial <= MAX_TICK
}
fn validate(ledger: &Ledger) -> Result<(), String> {
    if ledger.pool_serial > MAX_TICK
        || ledger.request_serial > MAX_TICK
        || ledger.pools.len() > MAX_RESERVATION_POOLS
        || ledger.requests.len() > MAX_RESERVATIONS
    {
        return Err("Reservation capacity or serial exceeds bounds".into());
    }
    for (id, pool) in &ledger.pools {
        if *id == 0
            || *id > ledger.pool_serial
            || !valid_owner(&pool.owner)
            || pool.capacity == 0
            || pool.capacity > MAX_POOL_CAPACITY
        {
            return Err("Invalid reservation pool identity, owner or capacity".into());
        }
    }
    let mut held = BTreeMap::<u64, u16>::new();
    let mut waiting = BTreeSet::new();
    for (serial, request) in &ledger.requests {
        if *serial != request.id.serial
            || *serial > ledger.request_serial
            || !valid_handle(&request.id.scene_id, *serial)
            || !valid_handle(&request.pool.scene_id, request.pool.serial)
            || request.pool.scene_id != request.id.scene_id
            || request.pool.serial > ledger.pool_serial
            || !valid_owner(&request.owner)
            || request.units == 0
            || request.units > MAX_POOL_CAPACITY
            || request.scope.is_some() != request.status.active()
        {
            return Err("Invalid reservation identity, scope or units".into());
        }
        if request.status.active() {
            let pool = ledger
                .pools
                .get(&request.pool.serial)
                .ok_or("Active reservation has no pool")?;
            if request.units > pool.capacity {
                return Err("Reservation exceeds pool capacity".into());
            }
            if request.status == ReservationStatus::Waiting {
                waiting.insert(request.pool.serial);
            } else {
                if waiting.contains(&request.pool.serial) {
                    return Err("Reservation grant bypasses an older waiter".into());
                }
                let total = held.entry(request.pool.serial).or_default();
                *total = total
                    .checked_add(request.units)
                    .filter(|n| *n <= pool.capacity)
                    .ok_or("Granted reservations exceed capacity")?;
            }
        }
    }
    // Fixed cardinality bounds already bound traversal; wire admission is shared
    // by initial registration, runtime creation and checkpoint decoding.
    if crate::canonical_hash::json_byte_len(ledger)? > MAX_RESERVATION_BYTES {
        return Err("Reservation ledger exceeds byte capacity".into());
    }
    Ok(())
}
fn ledger(world: &EngineWorld) -> Result<&Ledger, String> {
    world
        .resource::<Ledger>()
        .ok_or_else(|| "ReservationsPlugin is not installed".into())
}
fn validate_world(world: &EngineWorld) -> Result<(), String> {
    let ledger = ledger(world)?;
    validate(ledger)?;
    let generation = world
        .resource::<entity_lifecycle::EntityLifecycle>()
        .unwrap()
        .serial;
    for pool in ledger.pools.values() {
        if pool.owner.generation > generation {
            return Err("Reservation pool owner is from the future".into());
        }
    }
    for request in ledger.requests.values() {
        if request.id.scene_id != world.scene_id || request.owner.generation > generation {
            return Err("Reservation scene or owner history differs".into());
        }
        if let Some(scope) = &request.scope {
            scopes::validate_scope_binding(world, scope, &request.owner)?;
            if !scopes::scope_is_active(world, scope) {
                return Err("Active reservation belongs to cancelled scope".into());
            }
        }
    }
    // Expired pool/claimant incarnations are saved history until the next boundary.
    Ok(())
}
fn check_handle(world: &EngineWorld, scene: &str, serial: u64) -> Result<(), String> {
    if !valid_handle(scene, serial) || scene != world.scene_id {
        return Err("Reservation handle belongs to another scene or is malformed".into());
    }
    Ok(())
}
/// Validate saved references without requiring a retained receipt or live grant.
pub(crate) fn validate_request_history(
    world: &EngineWorld,
    id: &ReservationId,
) -> Result<(), String> {
    check_handle(world, &id.scene_id, id.serial)?;
    if id.serial > ledger(world)?.request_serial {
        return Err("Reservation request is from the future".into());
    }
    Ok(())
}
fn terminate(request: &mut ReservationObservation, status: ReservationStatus) {
    request.status = status;
    request.scope = None;
}
fn cancel_scoped(world: &mut EngineWorld, ids: &BTreeSet<ScopeId>, reason: &ScopeCancellation) {
    let Some(ledger) = world.resource_mut::<Ledger>() else {
        return;
    };
    let reason = match reason {
        ScopeCancellation::Explicit => ReservationCancellation::ScopeCancelled,
        ScopeCancellation::OwnerExpired => ReservationCancellation::OwnerExpired,
    };
    for request in ledger.requests.values_mut() {
        if request
            .scope
            .as_ref()
            .is_some_and(|scope| ids.contains(scope))
        {
            terminate(request, ReservationStatus::Cancelled { reason });
        }
    }
}
fn has_scope_references(world: &EngineWorld, ids: &BTreeSet<ScopeId>) -> bool {
    world.resource::<Ledger>().is_some_and(|ledger| {
        ledger
            .requests
            .values()
            .any(|r| r.scope.as_ref().is_some_and(|scope| ids.contains(scope)))
    })
}
fn remove_pool(ledger: &mut Ledger, serial: u64, reason: ReservationCancellation) {
    ledger.pools.remove(&serial);
    for request in ledger.requests.values_mut() {
        if request.pool.serial == serial && request.status.active() {
            terminate(request, ReservationStatus::Cancelled { reason });
        }
    }
}

impl EngineWorld {
    pub fn create_reservation_pool(
        &mut self,
        owner: &EntityLifetime,
        capacity: u16,
    ) -> Result<ReservationPoolId, String> {
        if self.entity_lifetime(&owner.entity_id).as_ref() != Some(owner) {
            return Err("Reservation pool owner incarnation is not live".into());
        }
        let mut candidate = ledger(self)?.clone();
        if candidate.pools.len() >= MAX_RESERVATION_POOLS {
            return Err("Reservation pool capacity reached".into());
        }
        let serial = candidate
            .pool_serial
            .checked_add(1)
            .filter(|n| *n <= MAX_TICK)
            .ok_or("Reservation pool serial exhausted")?;
        candidate.pool_serial = serial;
        candidate.pools.insert(
            serial,
            Pool {
                owner: owner.clone(),
                capacity,
            },
        );
        validate(&candidate)?;
        *self.resource_mut::<Ledger>().unwrap() = candidate;
        Ok(ReservationPoolId {
            scene_id: self.scene_id.clone(),
            serial,
        })
    }
    pub fn reservation_pool(
        &self,
        id: &ReservationPoolId,
    ) -> Result<Option<ReservationPoolObservation>, String> {
        check_handle(self, &id.scene_id, id.serial)?;
        let ledger = ledger(self)?;
        let Some(pool) = ledger.pools.get(&id.serial) else {
            return Ok(None);
        };
        let mut observation = ReservationPoolObservation {
            id: id.clone(),
            owner: pool.owner.clone(),
            capacity: pool.capacity,
            held_units: 0,
            waiting: Vec::new(),
        };
        for request in ledger.requests.values().filter(|r| r.pool == *id) {
            match request.status {
                ReservationStatus::Granted => observation.held_units += request.units,
                ReservationStatus::Waiting => observation.waiting.push(request.id.clone()),
                _ => (),
            }
        }
        Ok(Some(observation))
    }
    pub fn remove_reservation_pool(&mut self, id: &ReservationPoolId) -> Result<bool, String> {
        check_handle(self, &id.scene_id, id.serial)?;
        if !ledger(self)?.pools.contains_key(&id.serial) {
            return Ok(false);
        }
        remove_pool(
            self.resource_mut::<Ledger>().unwrap(),
            id.serial,
            ReservationCancellation::PoolRemoved,
        );
        Ok(true)
    }
    pub fn request_reservation(
        &mut self,
        pool: &ReservationPoolId,
        scope: &ScopeId,
        units: u16,
    ) -> Result<ReservationId, String> {
        check_handle(self, &pool.scene_id, pool.serial)?;
        let owner = scopes::require_live_scope(self, scope)?;
        let current = ledger(self)?;
        let source = current
            .pools
            .get(&pool.serial)
            .ok_or("Reservation pool is missing")?;
        if self.entity_lifetime(&source.owner.entity_id).as_ref() != Some(&source.owner) {
            return Err("Reservation pool owner incarnation expired".into());
        }
        if current.requests.len() >= MAX_RESERVATIONS {
            return Err("Reservation capacity reached; take terminal receipts".into());
        }
        let serial = current
            .request_serial
            .checked_add(1)
            .filter(|n| *n <= MAX_TICK)
            .ok_or("Reservation request serial exhausted")?;
        let id = ReservationId {
            scene_id: self.scene_id.clone(),
            serial,
        };
        let mut candidate = current.clone();
        candidate.request_serial = serial;
        candidate.requests.insert(
            serial,
            ReservationObservation {
                id: id.clone(),
                pool: pool.clone(),
                owner,
                scope: Some(scope.clone()),
                units,
                status: ReservationStatus::Waiting,
            },
        );
        validate(&candidate)?;
        *self.resource_mut::<Ledger>().unwrap() = candidate;
        Ok(id)
    }
    pub fn reservation_observation(
        &self,
        id: &ReservationId,
    ) -> Result<Option<ReservationObservation>, String> {
        check_handle(self, &id.scene_id, id.serial)?;
        Ok(ledger(self)?.requests.get(&id.serial).cloned())
    }
    /// A saved observation may await expiry; use this live check before consuming a grant.
    pub fn reservation_is_held(&self, id: &ReservationId) -> Result<bool, String> {
        check_handle(self, &id.scene_id, id.serial)?;
        let ledger = ledger(self)?;
        let Some(request) = ledger.requests.get(&id.serial) else {
            return Ok(false);
        };
        Ok(request.status == ReservationStatus::Granted
            && request
                .scope
                .as_ref()
                .is_some_and(|s| scopes::scope_is_live(self, s))
            && ledger.pools.get(&request.pool.serial).is_some_and(|p| {
                self.entity_lifetime(&p.owner.entity_id).as_ref() == Some(&p.owner)
            }))
    }
    /// Withdraw a waiter or relinquish a grant. Retain the terminal receipt until taken.
    pub fn release_reservation(&mut self, id: &ReservationId) -> Result<bool, String> {
        check_handle(self, &id.scene_id, id.serial)?;
        let active = ledger(self)?
            .requests
            .get(&id.serial)
            .is_some_and(|r| r.status.active());
        if !active {
            return Ok(false);
        }
        terminate(
            self.resource_mut::<Ledger>()
                .unwrap()
                .requests
                .get_mut(&id.serial)
                .unwrap(),
            ReservationStatus::Released,
        );
        Ok(true)
    }
    pub fn take_reservation_receipt(
        &mut self,
        id: &ReservationId,
    ) -> Result<Option<ReservationObservation>, String> {
        check_handle(self, &id.scene_id, id.serial)?;
        if ledger(self)?
            .requests
            .get(&id.serial)
            .is_some_and(|r| r.status.active())
        {
            return Err("Release or cancel a reservation before taking its receipt".into());
        }
        Ok(self
            .resource_mut::<Ledger>()
            .unwrap()
            .requests
            .remove(&id.serial))
    }
}

/// Grant only after both scope expiry and deferred destruction have settled.
/// Release/cancellation never grant synchronously, and restoration never calls this.
pub(crate) fn advance(world: &mut EngineWorld) {
    let Some(current) = world.resource::<Ledger>() else {
        return;
    };
    if current.pools.is_empty() {
        return;
    }
    let mut expired: Vec<u64> = Vec::new();
    for (&id, pool) in &current.pools {
        if world.entity_lifetime(&pool.owner.entity_id).as_ref() != Some(&pool.owner) {
            expired.push(id);
        }
    }
    let has_waiting = current
        .requests
        .values()
        .any(|r| r.status == ReservationStatus::Waiting);
    if expired.is_empty() && !has_waiting {
        return;
    }
    if expired.is_empty() {
        let can_grant = current.pools.iter().any(|(serial, pool)| {
            let held: u16 = current
                .requests
                .values()
                .filter(|r| r.pool.serial == *serial && r.status == ReservationStatus::Granted)
                .map(|r| r.units)
                .sum();
            let remaining = pool.capacity - held;
            current
                .requests
                .values()
                .find(|r| r.pool.serial == *serial && r.status == ReservationStatus::Waiting)
                .is_some_and(|first| first.units <= remaining)
        });
        if !can_grant {
            return;
        }
    }
    let ledger = world.resource_mut::<Ledger>().unwrap();
    for serial in expired {
        remove_pool(ledger, serial, ReservationCancellation::PoolExpired);
    }
    if !has_waiting {
        return;
    }
    for (serial, pool) in &ledger.pools {
        let held: u16 = ledger
            .requests
            .values()
            .filter(|r| r.pool.serial == *serial && r.status == ReservationStatus::Granted)
            .map(|r| r.units)
            .sum();
        let mut remaining = pool.capacity - held;
        for request in ledger
            .requests
            .values_mut()
            .filter(|r| r.pool.serial == *serial && r.status == ReservationStatus::Waiting)
        {
            if request.units > remaining {
                break;
            }
            remaining -= request.units;
            request.status = ReservationStatus::Granted;
        }
    }
}
