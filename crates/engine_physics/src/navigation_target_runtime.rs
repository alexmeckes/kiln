//! Sample before route admission; a held passage completes before target updates.
use super::*;
pub(super) fn point(origin: [f32; 3], offset: [f32; 3]) -> [f32; 3] {
    std::array::from_fn(|i| origin[i] + offset[i])
}
fn distance_squared(a: [f32; 3], b: [f32; 3]) -> f32 {
    (a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)
}
fn within(
    world: &EngineWorld,
    id: &str,
    sample: &TargetSample,
    radius: f32,
) -> Result<bool, String> {
    let controller = world
        .get::<CharacterController>(id)
        .ok_or("Target follower lost controller")?;
    let planar =
        (sample.foot[0] - sample.point[0]).powi(2) + (sample.foot[2] - sample.point[2]).powi(2);
    Ok(planar <= radius * radius
        && (sample.foot[1] - sample.point[1]).abs()
            <= controller.ground_snap + controller.skin_width + 0.05)
}
fn at_final_region(world: &EngineWorld, id: &str) -> bool {
    world.get::<NavigationAgentState>(id).is_some_and(|s| {
        s.route.as_ref().is_some_and(|r| {
            r.status == engine_features::NavigationRouteStatus::Found
                && s.waypoint >= r.waypoints.len().saturating_sub(1)
        }) && matches!(
            s.status,
            NavigationStatus::Following | NavigationStatus::Arrived
        )
    })
}
// Reserved interiors are transit space. A follower waits outside until its
// target leaves, instead of repeatedly crossing to chase a point inside a door.
struct BoundInterior {
    mesh: String,
    min: [f32; 3],
    max: [f32; 3],
}
fn target_in_passage(interiors: &[BoundInterior], mesh: &str, point: [f32; 3]) -> bool {
    interiors
        .iter()
        .any(|p| p.mesh == mesh && (0..3).all(|i| point[i] >= p.min[i] && point[i] <= p.max[i]))
}
fn stop(
    world: &mut EngineWorld,
    id: &str,
    t: &mut Target,
    phase: NavigationTargetPhase,
) -> Result<(), String> {
    t.issued_revision = cancel_navigation_point(world, id)?;
    t.issued_goal = None;
    t.phase = phase;
    Ok(())
}
fn bound_interiors(world: &EngineWorld) -> Vec<BoundInterior> {
    // Sample the at-most-16 reserved interiors once, not once per follower.
    world
        .query::<NavigationPassageRoute>()
        .iter()
        .filter(|id| world.is_entity_active(id))
        .filter_map(|id| world.get::<NavigationPassage>(id))
        .map(|passage| BoundInterior {
            mesh: passage.mesh.clone(),
            min: passage.min,
            max: passage.max,
        })
        .collect()
}

fn ordered_followers(state: &Targets) -> Vec<String> {
    let mut ids: Vec<_> = state.actors.keys().cloned().collect();
    if let Some(cursor) = &state.cursor {
        let start = ids.partition_point(|id| id <= cursor);
        let len = ids.len();
        if len > 0 {
            ids.rotate_left(start % len);
        }
    }
    ids
}

pub(super) fn prepare(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    let interiors = bound_interiors(world);
    let state = world.resource::<Targets>().unwrap();
    let ids = ordered_followers(state);
    let mut cursor = state.cursor.clone();
    let mut updates = 0;
    for id in ids {
        let mut target = world.resource::<Targets>().unwrap().actors[&id].clone();
        if !live(world, &target.actor) {
            world.resource_mut::<Targets>().unwrap().actors.remove(&id);
            continue;
        }
        if !target.phase.owns() {
            continue;
        }
        if prepare_target(
            world,
            &id,
            &mut target,
            context.tick,
            &interiors,
            updates < MAX_NAVIGATION_TARGET_UPDATES,
        )? {
            updates += 1;
            cursor = Some(id.clone());
        }
        world
            .resource_mut::<Targets>()
            .unwrap()
            .actors
            .insert(id, target);
    }
    let state = world.resource_mut::<Targets>().unwrap();
    state.prepared_tick = Some(context.tick);
    state.updates_this_tick = updates;
    state.cursor = cursor;
    Ok(())
}

/// Returns whether this target consumed one destination-update slot. Cancellation
/// and holding are safety/intent decisions and never wait for that search budget.
fn prepare_target(
    world: &mut EngineWorld,
    id: &str,
    target: &mut Target,
    tick: u64,
    interiors: &[BoundInterior],
    update_available: bool,
) -> Result<bool, String> {
    let mut updated = false;
    // Loss is latched, including same-UUID replacement. It bypasses search budgets
    // so a queued actor cannot keep chasing stale data.
    if !live(world, &target.target)
        || !world.is_entity_active(&target.target.entity_id)
        || world.get::<Transform>(&target.target.entity_id).is_none()
    {
        stop(world, id, target, NavigationTargetPhase::Lost)?;
    } else {
        let origin = world.world_transform(&target.target.entity_id)?.translation;
        let sample = TargetSample {
            tick,
            origin,
            point: point(origin, target.settings.offset),
            foot: navigation_agent_foot(world, id)?,
        };
        if !finite_point(&sample.point) {
            return Err("Target offset exceeds navigation coordinate bounds".into());
        }
        target.sample = Some(sample.clone());
        let agent = world
            .get::<NavigationAgent>(id)
            .ok_or("Target follower lost NavigationAgent")?;
        let owned = passage_owned(world, id)?;
        let in_passage = target_in_passage(interiors, &agent.mesh, sample.point);
        if world.is_entity_active(id) && agent.enabled && !owned {
            updated =
                prepare_destination(world, id, target, &sample, in_passage, update_available)?;
        }
    }
    target.was_passage_owned = passage_owned(world, id)?;
    Ok(updated)
}

fn prepare_destination(
    world: &mut EngineWorld,
    id: &str,
    target: &mut Target,
    sample: &TargetSample,
    in_passage: bool,
    update_available: bool,
) -> Result<bool, String> {
    if target.was_passage_owned
        && target.issued_goal.is_some()
        && target.issued_goal != Some(sample.point)
    {
        // Withdraw the obsolete continuation even when the next update must wait.
        // Otherwise it can select the just-cleared doorway in reverse.
        stop(world, id, target, NavigationTargetPhase::Following)?;
    }
    if in_passage {
        if target.issued_goal.is_some() {
            stop(
                world,
                id,
                target,
                NavigationTargetPhase::WaitingForTargetExit,
            )?;
        } else {
            target.phase = NavigationTargetPhase::WaitingForTargetExit;
        }
        return Ok(false);
    }
    if target.phase == NavigationTargetPhase::WaitingForTargetExit {
        target.phase = NavigationTargetPhase::Following;
    }
    let navigation = inspect_navigation_request(world, id)?;
    let holding = target.phase == NavigationTargetPhase::Holding;
    if !holding
        && !navigation.pending
        && at_final_region(world, id)
        && within(world, id, sample, target.settings.stopping_distance)?
    {
        stop(world, id, target, NavigationTargetPhase::Holding)?;
        return Ok(false);
    }
    let outside_resume = !within(world, id, sample, target.settings.resume_distance)?;
    let moved = target.issued_goal.is_none_or(|goal| {
        distance_squared(goal, sample.point) >= target.settings.movement_threshold.powi(2)
    });
    // A sub-threshold shift can leave the old goal arrived outside stopping range.
    let catch_up = navigation.status == NavigationStatus::Arrived
        && !within(world, id, sample, target.settings.stopping_distance)?
        && target.issued_goal != Some(sample.point);
    let due = target.last_update_tick.is_none_or(|last| {
        sample.tick.saturating_sub(last) >= u64::from(target.settings.update_interval)
    });
    // An unsampled point continuation may be replaced; an actual asynchronous
    // search finishes first so moving targets cannot continually starve its work.
    let planning_pending = world
        .get::<NavigationAgentState>(id)
        .is_some_and(|state| state.status == NavigationStatus::Pending);
    let needs_destination = if holding {
        outside_resume
    } else {
        moved || catch_up
    };
    if !update_available || !due || planning_pending || !needs_destination {
        return Ok(false);
    }

    target.issued_revision = move_navigation_point(world, id, sample.point)?;
    target.issued_goal = Some(sample.point);
    target.last_update_tick = Some(sample.tick);
    target.updates = target
        .updates
        .checked_add(1)
        .filter(|count| *count <= engine_core::MAX_TICK)
        .ok_or("Target update counter exhausted")?;
    target.phase = NavigationTargetPhase::Following;
    Ok(true)
}
