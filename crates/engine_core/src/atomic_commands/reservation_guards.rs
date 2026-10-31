//! Read-only authorization at the existing atomic boundary, not grant consumption.
use super::*;
use crate::reservations::ReservationId;

pub const MAX_ATOMIC_RESERVATION_GUARDS: usize = 32;

impl EngineBuilder {
    /// Install both plugins first. Explicit opt-in preserves catalogs of factories
    /// that do not use reservation guards, regardless of plugin installation order.
    pub fn enable_atomic_reservation_guards(&mut self) -> Result<&mut Self, String> {
        let atomic = registry(&self.registry)?;
        if atomic.reservation_guards {
            return Err("Atomic reservation guards already enabled".into());
        }
        if !self
            .registry
            .resources
            .contains_key(crate::reservations::RESERVATIONS)
        {
            return Err(
                "Install ReservationsPlugin before enabling atomic reservation guards".into(),
            );
        }
        self.registry
            .atomic_commands
            .as_mut()
            .unwrap()
            .reservation_guards = true;
        refresh_descriptor(self);
        Ok(self)
    }
}
impl AtomicCommandBatch {
    /// Require this exact grant at submission and immediately before atomic effects.
    /// This neither consumes the grant nor grants permission to mutate its ledger.
    pub fn guard_reservation(
        &mut self,
        world: &EngineWorld,
        id: &ReservationId,
    ) -> Result<&mut Self, String> {
        if self.reservation_guards.len() >= MAX_ATOMIC_RESERVATION_GUARDS
            || self.reservation_guards.contains(id)
        {
            return Err("Atomic reservation guard capacity reached or request repeated".into());
        }
        check_live(world, std::slice::from_ref(id))?;
        self.reservation_guards.push(id.clone());
        Ok(self)
    }
}
pub(super) fn read_names(guards: &[ReservationId]) -> impl Iterator<Item = &str> + '_ {
    [
        system_access::RESERVATIONS,
        system_access::SCOPES,
        system_access::ENTITIES,
    ]
    .into_iter()
    .filter(move |_| !guards.is_empty())
}
pub(super) fn validate_shape(guards: &[ReservationId]) -> Result<(), String> {
    if guards.len() > MAX_ATOMIC_RESERVATION_GUARDS
        || guards
            .iter()
            .enumerate()
            .any(|(i, id)| guards[..i].contains(id))
    {
        return Err("Atomic reservation guard capacity reached or request repeated".into());
    }
    Ok(())
}
pub(super) fn validate_saved(world: &EngineWorld, guards: &[ReservationId]) -> Result<(), String> {
    if guards.is_empty() {
        return Ok(());
    }
    if !registry(&world.registry)?.reservation_guards {
        return Err("Atomic reservation guards have not opted in".into());
    }
    for id in guards {
        // A released/taken receipt is legitimate stale pending history. Never
        // recreate or refresh a grant while restoring its queued consumer.
        crate::reservations::validate_request_history(world, id)?;
    }
    Ok(())
}
pub(super) fn check_live(world: &EngineWorld, guards: &[ReservationId]) -> Result<(), String> {
    validate_saved(world, guards)?;
    for id in guards {
        if !world.reservation_is_held(id)? {
            return Err("Atomic reservation guard is no longer live and granted".into());
        }
    }
    Ok(())
}
