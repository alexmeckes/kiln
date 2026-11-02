//! Frozen occupancy, waypoint handoff, post-physics release and cold validation.
use super::*;
struct Envelope {
    foot: [f32; 3],
    radius: f32,
    height: f32,
}
fn envelope(world: &EngineWorld, id: &str) -> Result<Envelope, String> {
    let a = world
        .get::<NavigationAgent>(id)
        .ok_or("Passage actor requires navigation")?;
    let p = profile(world, id, a)?;
    Ok(Envelope {
        foot: navigation_agent_foot(world, id)?,
        radius: p.radius,
        height: p.height,
    })
}
fn intersects(source: &NavigationPassage, e: &Envelope) -> bool {
    e.foot[1] < source.max[1]
        && e.foot[1] + e.height > source.min[1]
        && [0, 2]
            .into_iter()
            .all(|i| e.foot[i] + e.radius >= source.min[i] && e.foot[i] - e.radius <= source.max[i])
}
pub(super) fn occupied(
    world: &EngineWorld,
    source: &NavigationPassage,
    id: &str,
) -> Result<bool, String> {
    Ok(intersects(source, &envelope(world, id)?))
}

pub(super) fn pool_live(world: &EngineWorld, p: &Pool) -> bool {
    live(world, &p.owner)
        && world.is_entity_active(&p.owner.entity_id)
        && world.get::<NavigationPassage>(&p.owner.entity_id) == Some(&p.source)
}
pub(super) fn synchronize(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    let ids = world.query::<NavigationPassage>();
    if ids.len() > MAX_NAVIGATION_PASSAGES {
        return Err("At most 16 navigation passages".into());
    }
    let mut state = world.resource::<Passages>().unwrap().clone();
    // Historical pools stay until their requests are acknowledged. New incarnations
    // never inherit old capacity, captured geometry, scopes or receipts.
    for p in &state.pools {
        if (!live(world, &p.owner) || world.get::<NavigationPassage>(&p.owner.entity_id).is_none())
            && world.reservation_pool(&p.id)?.is_some()
        {
            world.remove_reservation_pool(&p.id)?;
        }
    }
    state.pools.retain(|p| {
        live(world, &p.owner)
            && world.get::<NavigationPassage>(&p.owner.entity_id) == Some(&p.source)
            || state.requests.values().any(|r| r.pool == p.id)
    });
    for id in ids {
        let owner = world.entity_lifetime(&id).unwrap();
        let source = world.get::<NavigationPassage>(&id).unwrap().clone();
        validate_source(&source)?;
        if world.get::<NavigationMesh>(&source.mesh).is_none() {
            return Err("Passage mesh is missing".into());
        }
        if let Some(p) = state.pools.iter_mut().find(|p| p.owner == owner) {
            if p.source != source {
                return Err("Retire passage requests before editing passage geometry".into());
            }
        } else {
            if state.pools.len() == MAX_NAVIGATION_PASSAGES {
                return Err("Acknowledge retired passage requests before adding pools".into());
            }
            state.pools.push(Pool {
                id: world.create_reservation_pool(&owner, 1)?,
                owner,
                source,
            });
        }
    }
    *world.resource_mut::<Passages>().unwrap() = state;
    Ok(())
}

fn arrived(world: &EngineWorld, id: &str, target: [f32; 3]) -> Result<bool, String> {
    let a = world
        .get::<NavigationAgent>(id)
        .ok_or("Passage actor missing")?;
    let foot = navigation_agent_foot(world, id)?;
    Ok(
        glam::Vec3::from_array(foot).distance(glam::Vec3::from_array(target))
            <= a.arrival_radius + 0.05
            && world
                .get::<NavigationAgentState>(id)
                .is_some_and(|s| s.status == NavigationStatus::Arrived),
    )
}
pub(super) fn prepare(world: &mut EngineWorld, c: &TickContext) -> Result<(), String> {
    synchronize(world, c)?;
    let state = world.resource::<Passages>().unwrap().clone();
    if state
        .requests
        .values()
        .all(|r| r.observation.phase.terminal())
    {
        return Ok(());
    }
    // Freeze physical envelopes once; per-pool occupancy is shared by all waiters.
    // This avoids repeating profile/hierarchy reads for every requester pair.
    let physical = world
        .query::<NavigationAgent>()
        .into_iter()
        .map(|id| Ok((id.clone(), envelope(world, &id)?)))
        .collect::<Result<BTreeMap<_, _>, String>>()?;
    let occupants: Vec<BTreeSet<String>> = state
        .pools
        .iter()
        .map(|p| {
            physical
                .iter()
                .filter(|(_, e)| intersects(&p.source, e))
                .map(|(id, _)| id.clone())
                .collect()
        })
        .collect();
    for (id, mut r) in state.requests {
        if r.observation.phase.terminal() {
            continue;
        }
        let pool_index = state.pools.iter().position(|p| p.id == r.pool).unwrap();
        let p = &state.pools[pool_index];
        if !live(world, &r.observation.actor) {
            finish(world, &mut r, true)?;
        } else {
            let inside = occupants[pool_index].contains(&id);
            let held = world.reservation_is_held(&r.observation.request)?;
            let available = pool_live(world, p);
            let receipt = world
                .reservation_observation(&r.observation.request)?
                .ok_or("Passage reservation receipt was removed externally")?;
            if !available
                || matches!(
                    receipt.status,
                    ReservationStatus::Cancelled { .. } | ReservationStatus::Released
                )
            {
                r.observation.withdrawn = true;
            }
            if r.observation.withdrawn
                && !inside
                && r.observation.phase != NavigationPassagePhase::Clearing
            {
                finish(world, &mut r, true)?;
            } else {
                if r.observation.withdrawn {
                    r.observation.phase = NavigationPassagePhase::Clearing;
                }
                let dimensions = &physical[&id];
                let exit = p.source.ends[1 - r.observation.side].exit;
                let exit_blocked = held
                    && physical.iter().any(|(other, e)| {
                        other != &id
                            && e.foot[1] < exit[1] + dimensions.height
                            && exit[1] < e.foot[1] + e.height
                            && glam::Vec2::new(e.foot[0] - exit[0], e.foot[2] - exit[2]).length()
                                < e.radius + dimensions.radius + 0.05
                    });
                let obstruction =
                    occupants[pool_index].iter().any(|other| other != &id) || exit_blocked;
                let permitted = inside
                    || r.observation.phase == NavigationPassagePhase::Clearing
                    || (held && available && !obstruction);
                r.gate = if permitted {
                    None
                } else {
                    Some(gate_for(&p.source, r.observation.side, dimensions.radius))
                };
                let end = &p.source.ends[r.observation.side];
                if r.observation.phase == NavigationPassagePhase::Waiting
                    && permitted
                    && arrived(world, &id, end.waiting[r.observation.waiting_slot])?
                {
                    r.observation.phase = NavigationPassagePhase::Approaching;
                }
                if r.observation.phase == NavigationPassagePhase::Approaching
                    && permitted
                    && arrived(world, &id, end.entry)?
                {
                    r.observation.phase = NavigationPassagePhase::Crossing;
                }
                let target = match r.observation.phase {
                    NavigationPassagePhase::Waiting => end.waiting[r.observation.waiting_slot],
                    NavigationPassagePhase::Approaching => end.entry,
                    NavigationPassagePhase::Crossing | NavigationPassagePhase::Clearing => {
                        p.source.ends[1 - r.observation.side].exit
                    }
                    _ => unreachable!(),
                };
                issue(world, &mut r, Some(target))?;
                r.observation.blocked = (held && obstruction)
                    || !world.is_entity_active(&id)
                    || world.get::<NavigationAgentState>(&id).is_some_and(|s| {
                        matches!(
                            s.status,
                            NavigationStatus::Blocked | NavigationStatus::Unreachable
                        )
                    });
            }
        }
        world
            .resource_mut::<Passages>()
            .unwrap()
            .requests
            .insert(id, r);
    }
    Ok(())
}
pub(super) fn complete(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    let state = world.resource::<Passages>().unwrap().clone();
    for (id, mut r) in state.requests {
        if !matches!(
            r.observation.phase,
            NavigationPassagePhase::Crossing | NavigationPassagePhase::Clearing
        ) || !live(world, &r.observation.actor)
        {
            continue;
        }
        let p = state.pools.iter().find(|p| p.id == r.pool).unwrap();
        let dimensions = profile(world, &id, world.get::<NavigationAgent>(&id).unwrap())?;
        if outside(
            &p.source,
            1 - r.observation.side,
            navigation_agent_foot(world, &id)?,
            dimensions.radius,
        ) && arrived(world, &id, p.source.ends[1 - r.observation.side].exit)?
        {
            let cancelled = r.observation.withdrawn;
            finish(world, &mut r, cancelled)?;
            world
                .resource_mut::<Passages>()
                .unwrap()
                .requests
                .insert(id, r);
        }
    }
    Ok(())
}
pub(super) fn validate_world(world: &EngineWorld) -> Result<(), String> {
    let s = world
        .resource::<Passages>()
        .ok_or("Passage state missing")?;
    validate_state(s)?;
    for p in &s.pools {
        world.validate_entity_lifetime_history(&p.owner)?;
        if let Some(pool) = world.reservation_pool(&p.id)?
            && (pool.owner != p.owner || pool.capacity != 1)
        {
            return Err("Passage pool owner/capacity mismatch".into());
        }
        if live(world, &p.owner)
            && let Some(source) = world.get::<NavigationPassage>(&p.owner.entity_id)
            && source != &p.source
        {
            return Err("Retire passage requests/pool before editing its captured geometry".into());
        }
    }
    for r in s.requests.values() {
        let o = &r.observation;
        if r.sampled_tick.is_some_and(|tick| tick > world.tick()) {
            return Err("Passage sampling clock is in the future".into());
        }
        world.validate_entity_lifetime_history(&o.actor)?;
        let receipt = world
            .reservation_observation(&o.request)?
            .ok_or("Passage receipt missing")?;
        if receipt.owner != o.actor
            || receipt.pool != r.pool
            || receipt.units != 1
            || (receipt.scope.is_some() && receipt.scope.as_ref() != Some(&r.scope))
        {
            return Err("Passage reservation binding mismatch".into());
        }
        if live(world, &o.actor)
            && let Some(sample) = world
                .get::<NavigationAgentState>(&o.actor.entity_id)
                .and_then(|s| s.sample.as_ref())
            && r.sampled_tick == Some(sample.tick)
            && sample.passage_gate != r.sampled_gate
        {
            return Err("Navigation sample differs from its saved passage gate".into());
        }
        if o.phase.terminal()
            && (matches!(
                receipt.status,
                ReservationStatus::Waiting | ReservationStatus::Granted
            ) || world.scope_observation(&r.scope)?.is_some())
        {
            return Err("Terminal passage retains live capacity or scope".into());
        }
        if o.phase == NavigationPassagePhase::Completed
            && receipt.status != ReservationStatus::Released
        {
            return Err("Completed passage has no release receipt".into());
        }
        if !o.phase.terminal() && live(world, &o.actor) {
            let agent = world
                .get::<NavigationAgent>(&o.actor.entity_id)
                .ok_or("Active passage actor lost navigation")?;
            let p = s.pools.iter().find(|p| p.id == r.pool).unwrap();
            let end = &p.source.ends[o.side];
            let expected_target = match o.phase {
                NavigationPassagePhase::Waiting => end.waiting[o.waiting_slot],
                NavigationPassagePhase::Approaching => end.entry,
                NavigationPassagePhase::Crossing | NavigationPassagePhase::Clearing => {
                    p.source.ends[1 - o.side].exit
                }
                _ => unreachable!(),
            };
            if r.issued_target != Some(expected_target)
                || agent.destination != r.issued_target
                || agent.mesh != p.source.mesh
                || agent.traversal
            {
                return Err("Active passage owns the actor's walking destination and mesh".into());
            }
        }
    }
    Ok(())
}
