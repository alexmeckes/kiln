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
    if [a, b]
        .iter()
        .any(|p| w.get::<crate::RigidBody2d>(&p.entity_id).is_none())
    {
        return Err("Collision exceptions require two bodies in the selected dimension".into());
    }
    collision_exceptions::insert_collision_exception::<2>(w, a, b)
}
pub(crate) fn reconcile(w: &mut EngineWorld) -> Result<(), String> {
    let next = collision_exceptions::retain_collision_exceptions::<2>(w, |w, id| {
        w.get::<crate::RigidBody2d>(id).is_some()
    })?;
    let state = w
        .resource_mut::<PhysicsState>()
        .ok_or("Missing physics state")?;
    if next.is_empty() && state.collision_exceptions.is_empty() {
        return Ok(());
    }
    // Filtering changes are not transform changes. Explicitly dirty affected
    // colliders so even resting/previously filtered pairs get reconsidered.
    // Rapier's hook setter alone does not mark narrow-phase groups dirty.
    let changed: BTreeSet<_> = next
        .iter()
        .filter(|p| !state.collision_exceptions.contains(p))
        .chain(
            state
                .collision_exceptions
                .iter()
                .filter(|p| !next.contains(p)),
        )
        .flat_map(|p| [&p.a.entity_id, &p.b.entity_id])
        .collect();
    for (id, link) in &state.links {
        let hooks = if next.iter().any(|p| p.other(id).is_some()) {
            ActiveHooks::FILTER_CONTACT_PAIRS | ActiveHooks::FILTER_INTERSECTION_PAIR
        } else {
            ActiveHooks::empty()
        };
        if changed.contains(id) || state.world.colliders[link.collider].active_hooks() != hooks {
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
    state.collision_exceptions = next;
    Ok(())
}
pub(crate) fn validate_applied(state: &PhysicsState) -> Result<(), String> {
    collision_exceptions::validate_pairs(&state.collision_exceptions)?;
    for p in &state.collision_exceptions {
        for pin in [&p.a, &p.b] {
            if state
                .links
                .get(&pin.entity_id)
                .is_none_or(|l| l.generation != pin.generation)
            {
                return Err(
                    "Applied collision exception disagrees with physical incarnation".into(),
                );
            }
        }
    }
    Ok(())
}
/// Physical caches are reconciled before this view is used; no UUID repinning.
pub(crate) fn excluded_colliders(state: &PhysicsState, id: &str) -> BTreeSet<(u32, u32)> {
    state
        .collision_exceptions
        .iter()
        .filter_map(|p| p.other(id))
        .filter_map(|p| {
            state
                .links
                .get(&p.entity_id)
                .filter(|l| l.generation == p.generation)
        })
        .map(|l| l.collider.into_raw_parts())
        .collect()
}
pub(crate) fn excludes(state: &PhysicsState, a: &str, b: &str) -> bool {
    state
        .collision_exceptions
        .iter()
        .any(|p| p.other(a).is_some_and(|pin| pin.entity_id == b))
}
type HandlePair = ((u32, u32), (u32, u32));
pub(crate) struct PairFilter(BTreeSet<HandlePair>);
fn key(a: ColliderHandle, b: ColliderHandle) -> HandlePair {
    let (a, b) = (a.into_raw_parts(), b.into_raw_parts());
    if a < b { (a, b) } else { (b, a) }
}
impl PairFilter {
    pub fn new(state: &PhysicsState) -> Self {
        Self(
            state
                .collision_exceptions
                .iter()
                .map(|CollisionException { a, b }| {
                    key(
                        state.links[&a.entity_id].collider,
                        state.links[&b.entity_id].collider,
                    )
                })
                .collect(),
        )
    }
}
impl PhysicsHooks for PairFilter {
    fn filter_contact_pair(&self, c: &PairFilterContext) -> Option<SolverFlags> {
        (!self.0.contains(&key(c.collider1, c.collider2))).then_some(SolverFlags::default())
    }
    fn filter_intersection_pair(&self, c: &PairFilterContext) -> bool {
        !self.0.contains(&key(c.collider1, c.collider2))
    }
}
