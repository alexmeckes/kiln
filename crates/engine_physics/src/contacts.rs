//! Opt-in measurements from completed solver contacts, never gameplay policy.
use engine_core::contact_observations::{
    ContactPointInput, MAX_CONTACT_PAIRS, MAX_CONTACT_POINTS, MAX_CONTACT_POINTS_PER_PAIR,
    build_contact_pair, build_contact_point, build_contacts_plugin, dedup_solver_contact_ids,
    publish_contacts,
};
use engine_core::{EngineBuilder, EngineWorld, Plugin, TickContext};
use rapier3d::prelude::SolverFlags;

/// Install after PhysicsPlugin. Notifications require an active subscriber before
/// the first contact; readers must acknowledge to bound channel retention.
#[derive(Default)]
pub struct PhysicsContactsPlugin {
    pub notifications: bool,
}
impl Plugin for PhysicsContactsPlugin {
    fn build(&self, builder: &mut EngineBuilder) -> Result<(), String> {
        build_contacts_plugin::<3>(
            builder,
            crate::PHYSICS_STATE,
            "PhysicsContactsPlugin requires PhysicsPlugin first",
            "physics.contacts.observe",
            "physics.step",
            self.notifications,
            sample,
        )
    }
}

fn sample(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    if context.dt <= 0. {
        return Ok(());
    }
    let state = world
        .resource::<crate::PhysicsState>()
        .ok_or("Missing solver state")?;
    let mut pairs = Vec::new();
    let mut total_points = 0;
    let mut overflow_ids = Vec::new();
    for pair in state
        .world
        .contact_pairs()
        .filter(|p| p.has_any_active_contact())
    {
        let (Some(id1), Some(id2)) = (
            state.collider_entity(pair.collider1),
            state.collider_entity(pair.collider2),
        ) else {
            continue;
        };
        let (Some(link1), Some(link2)) = (state.links.get(id1), state.links.get(id2)) else {
            continue;
        };
        if !link1.enabled || !link2.enabled {
            continue;
        }
        let c1 = &state.world.colliders[pair.collider1];
        let c2 = &state.world.colliders[pair.collider2];
        if c1.is_sensor() || c2.is_sensor() {
            continue;
        }
        if pairs.len() == MAX_CONTACT_PAIRS {
            return Err("Contact pair capacity exceeded".into());
        }
        let swapped = id1 > id2;
        // Sleeping manifolds retain cached impulses. Only expose values when an
        // enabled dynamic participant demonstrably performed current-step work.
        let awake_dynamic = [link1.body, link2.body].iter().any(|h| {
            let body = &state.world.bodies[*h];
            body.is_dynamic() && body.is_enabled() && !body.is_sleeping()
        });
        let clustered = pair.rigid().is_some_and(|r| !r.solver_clusters.is_empty());
        let mut points = Vec::new();
        for (ordinal, manifold) in pair.solver_manifolds().iter().enumerate() {
            let measured = awake_dynamic
                && manifold
                    .data
                    .solver_flags
                    .contains(SolverFlags::COMPUTE_RIGID_IMPULSES);
            // Rapier tags the high bit as NEW_CONTACT_BIT; lower bits address
            // tracked geometric contacts. Solver anchors are not world points.
            let mut stack_ids = [0u32; 16];
            let unique_ids = dedup_solver_contact_ids(
                manifold
                    .data
                    .solver_contacts
                    .iter()
                    .map(|c| c.contact_id[0]),
                &mut stack_ids,
                &mut overflow_ids,
            );
            for &id in unique_ids {
                if points.len() == MAX_CONTACT_POINTS_PER_PAIR || total_points == MAX_CONTACT_POINTS
                {
                    return Err("Contact point capacity exceeded".into());
                }
                let point = manifold
                    .points
                    .get(id as usize)
                    .ok_or("Invalid solver contact index")?;
                let p1 = c1.position().transform_point(
                    manifold
                        .subshape_pos1()
                        .map_or(point.local_p1, |pose| pose.transform_point(point.local_p1)),
                );
                let p2 = c2.position().transform_point(
                    manifold
                        .subshape_pos2()
                        .map_or(point.local_p2, |pose| pose.transform_point(point.local_p2)),
                );
                let normal = manifold.data.normal;
                points.push(build_contact_point(ContactPointInput {
                    ordinal,
                    contact: id,
                    clustered,
                    subshape1: manifold.subshape1,
                    subshape2: manifold.subshape2,
                    first_point: [p1.x, p1.y, p1.z],
                    second_point: [p2.x, p2.y, p2.z],
                    normal: [normal.x, normal.y, normal.z],
                    swapped,
                    normal_impulse: measured.then_some(point.data.impulse),
                })?);
                total_points += 1;
            }
        }
        if points.is_empty() {
            continue;
        }
        pairs.push(build_contact_pair(
            id1,
            link1.generation,
            id2,
            link2.generation,
            swapped,
            points,
        ));
    }
    publish_contacts::<3>(world, pairs)
}
