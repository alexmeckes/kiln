//! Pair policy shared by solver hooks and the dimensional character adapter.
use crate::state::PhysicsState;
use engine_core::collision_exceptions::{self, CollisionException};
use engine_core::{EngineWorld, deferred_commands::EntityLifetime};
use rapier2d::prelude::*;
use std::collections::BTreeSet;

pub(crate) fn active_hooks_for(state: &PhysicsState, id: &str) -> ActiveHooks {
    if state
        .collision_exceptions
        .iter()
        .any(|p| p.other(id).is_some())
    {
        ActiveHooks::FILTER_CONTACT_PAIRS | ActiveHooks::FILTER_INTERSECTION_PAIR
    } else {
        ActiveHooks::empty()
    }
}
/// Exclude a current unordered physical pair. Repeated identical requests are
/// idempotent. Changes apply at reconciliation, before movement and integration.
pub fn add_collision_exception(
    w: &mut EngineWorld,
    a: &EntityLifetime,
    b: &EntityLifetime,
) -> Result<bool, String> {
    collision_exceptions::add_for_body::<2, crate::RigidBody2d>(w, a, b)
}
pub(crate) fn reconcile(w: &mut EngineWorld) -> Result<(), String> {
    let next = collision_exceptions::retain_collision_exceptions::<2>(w, |w, id| {
        w.get::<crate::RigidBody2d>(id).is_some()
    })?;
    if next.is_empty()
        && w.resource::<PhysicsState>()
            .ok_or("Missing physics state")?
            .collision_exceptions
            .is_empty()
    {
        return Ok(());
    }
    let state = w
        .resource_mut::<PhysicsState>()
        .ok_or("Missing physics state")?;
    // Filtering changes are not transform changes. Explicitly dirty affected
    // colliders so even resting/previously filtered pairs get reconsidered.
    // Rapier's hook setter alone does not mark narrow-phase groups dirty.
    let changed = collision_exceptions::changed_entities(&state.collision_exceptions, &next);
    let mut mutated = false;
    for (id, link) in &state.links {
        let hooks = if next.iter().any(|p| p.other(id).is_some()) {
            ActiveHooks::FILTER_CONTACT_PAIRS | ActiveHooks::FILTER_INTERSECTION_PAIR
        } else {
            ActiveHooks::empty()
        };
        if changed.contains(id) || state.world.colliders[link.collider].active_hooks() != hooks {
            mutated = true;
            let collider = &mut state.world.colliders[link.collider];
            collider.set_active_hooks(hooks);
            let groups = collider.collision_groups();
            let temporary = InteractionGroups::new(
                !groups.memberships,
                groups.filter,
                InteractionTestMode::And,
            );
            collider.set_collision_groups(temporary);
            collider.set_collision_groups(groups);
            state.world.bodies[link.body].wake_up(true);
        }
    }
    if mutated || state.collision_exceptions != next {
        state.invalidate_character_cache();
        state.invalidate_top_down_cache();
        state.invalidate_pair_filter();
        state.invalidate_live_validation();
        state.contacts_synced_live = false;
    }
    state.collision_exceptions = next;
    Ok(())
}
pub(crate) fn validate_applied(state: &PhysicsState) -> Result<(), String> {
    collision_exceptions::validate_applied_pairs(&state.collision_exceptions, |id| {
        state.links.get(id).map(|l| l.generation)
    })
}
/// Physical caches are reconciled before this view is used; no UUID repinning.
pub(crate) fn excluded_colliders(state: &PhysicsState, id: &str) -> BTreeSet<(u32, u32)> {
    collision_exceptions::excluded_raw_handles(
        &state.collision_exceptions,
        id,
        |eid, generation| {
            state
                .links
                .get(eid)
                .filter(|l| l.generation == generation)
                .map(|l| l.collider.into_raw_parts())
        },
    )
}
pub(crate) fn excludes(state: &PhysicsState, a: &str, b: &str) -> bool {
    state
        .collision_exceptions
        .iter()
        .any(|p| p.other(a).is_some_and(|pin| pin.entity_id == b))
}
type HandlePair = ((u32, u32), (u32, u32));
pub(crate) struct PairFilter(Vec<HandlePair>);
fn key(a: ColliderHandle, b: ColliderHandle) -> HandlePair {
    collision_exceptions::handle_pair_key(a.into_raw_parts(), b.into_raw_parts())
}
impl PairFilter {
    pub fn new(state: &PhysicsState) -> Self {
        if state.collision_exceptions.is_empty() {
            return Self(Vec::new());
        }
        let mut pairs: Vec<HandlePair> = state
            .collision_exceptions
            .iter()
            .map(|CollisionException { a, b }| {
                key(
                    state.links[&a.entity_id].collider,
                    state.links[&b.entity_id].collider,
                )
            })
            .collect();
        pairs.sort_unstable();
        pairs.dedup();
        Self(pairs)
    }

    #[inline]
    fn is_excluded(&self, a: ColliderHandle, b: ColliderHandle) -> bool {
        !self.0.is_empty() && self.0.binary_search(&key(a, b)).is_ok()
    }
}
impl PhysicsHooks for PairFilter {
    fn filter_contact_pair(&self, c: &PairFilterContext) -> Option<SolverFlags> {
        (!self.is_excluded(c.collider1, c.collider2)).then_some(SolverFlags::default())
    }
    fn filter_intersection_pair(&self, c: &PairFilterContext) -> bool {
        !self.is_excluded(c.collider1, c.collider2)
    }
}
