//! Opt-in measurements from completed solver contacts, never gameplay policy.
use engine_core::contact_observations::{
    ContactEvent, ContactPair, ContactPoint, MAX_CONTACT_PAIRS, MAX_CONTACT_POINTS,
    MAX_CONTACT_POINTS_PER_PAIR, contact_frame_name, contact_separation, publish_contacts,
    register_contact_observations,
};
use engine_core::messages::Message;
use engine_core::{EngineBuilder, EngineWorld, Plugin, SystemDescriptor, TickContext};
use rapier3d::prelude::SolverFlags;

/// Install after PhysicsPlugin. Notifications require an active subscriber before
/// the first contact; readers must acknowledge to bound channel retention.
#[derive(Default)]
pub struct PhysicsContactsPlugin {
    pub notifications: bool,
}
impl Plugin for PhysicsContactsPlugin {
    fn build(&self, builder: &mut EngineBuilder) -> Result<(), String> {
        if builder.resource_scope(crate::PHYSICS_STATE).is_none() {
            return Err("PhysicsContactsPlugin requires PhysicsPlugin first".into());
        }
        register_contact_observations::<3>(builder, self.notifications)?;
        let mut descriptor = SystemDescriptor::new("physics.contacts.observe")
            .after("physics.step")
            .reads(crate::PHYSICS_STATE)
            .writes(contact_frame_name::<3>());
        if self.notifications {
            descriptor = descriptor.writes(ContactEvent::<3>::NAME);
        }
        builder.add_system(descriptor, sample)?;
        Ok(())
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
            let mut stack_len = 0usize;
            let raw_contacts = &manifold.data.solver_contacts;
            let unique_ids: &[u32] = if raw_contacts.len() <= stack_ids.len() {
                for contact in raw_contacts {
                    stack_ids[stack_len] = contact.contact_id[0] & 0x7fff_ffff;
                    stack_len += 1;
                }
                let slice = &mut stack_ids[..stack_len];
                slice.sort_unstable();
                let mut dedup_len = 0usize;
                for i in 0..slice.len() {
                    if dedup_len == 0 || slice[i] != slice[dedup_len - 1] {
                        slice[dedup_len] = slice[i];
                        dedup_len += 1;
                    }
                }
                &stack_ids[..dedup_len]
            } else {
                overflow_ids.clear();
                overflow_ids.extend(
                    raw_contacts
                        .iter()
                        .map(|contact| contact.contact_id[0] & 0x7fff_ffff),
                );
                overflow_ids.sort_unstable();
                overflow_ids.dedup();
                &overflow_ids
            };
            for &id in unique_ids {
                if points.len() == MAX_CONTACT_POINTS_PER_PAIR || total_points == MAX_CONTACT_POINTS
                {
                    return Err("Contact point capacity exceeded".into());
                }
                let point = manifold
                    .points
                    .get(id as usize)
                    .ok_or("Invalid solver contact index")?;
                let p1 = manifold
                    .subshape_pos1()
                    .map_or(point.local_p1, |pose| pose.transform_point(point.local_p1));
                let p2 = manifold
                    .subshape_pos2()
                    .map_or(point.local_p2, |pose| pose.transform_point(point.local_p2));
                let p1 = c1.position().transform_point(p1);
                let p2 = c2.position().transform_point(p2);
                let normal = manifold.data.normal;
                let (mut first_point, mut second_point, mut normal) = (
                    [p1.x, p1.y, p1.z],
                    [p2.x, p2.y, p2.z],
                    [normal.x, normal.y, normal.z],
                );
                let (mut first_subshape, mut second_subshape) = (
                    (!clustered).then_some(manifold.subshape1),
                    (!clustered).then_some(manifold.subshape2),
                );
                if swapped {
                    std::mem::swap(&mut first_point, &mut second_point);
                    std::mem::swap(&mut first_subshape, &mut second_subshape);
                    normal = normal.map(|v| -v);
                }
                points.push(ContactPoint {
                    manifold: u32::try_from(ordinal)
                        .map_err(|_| "Contact manifold ordinal overflow")?,
                    contact: id,
                    first_subshape,
                    second_subshape,
                    first_point,
                    second_point,
                    normal,
                    separation: contact_separation(first_point, second_point, normal),
                    normal_impulse: measured.then_some(point.data.impulse),
                });
                total_points += 1;
            }
        }
        if points.is_empty() {
            continue;
        }
        let pin1 = engine_core::deferred_commands::EntityLifetime {
            entity_id: id1.to_owned(),
            generation: link1.generation,
        };
        let pin2 = engine_core::deferred_commands::EntityLifetime {
            entity_id: id2.to_owned(),
            generation: link2.generation,
        };
        let (first, second) = if swapped { (pin2, pin1) } else { (pin1, pin2) };
        pairs.push(ContactPair::new(first, second, points));
    }
    publish_contacts::<3>(world, pairs)
}
