//! Eligibility for borrowing the exact built-in navigation state during validation.
//! This is a wire/roundtrip proof, not semantic validation. Ineligible values must
//! use their original serializer and JSON validator at the original codec slot.
use super::*;
use engine_features::{NavigationQuery2d, NavigationRoute2d, NavigationRouteStatus2d};

const SAFE_INTEGER: u64 = 9_007_199_254_740_991;

fn unsigned(value: u64) -> bool {
    value <= SAFE_INTEGER
}

fn vector<const N: usize>(value: &[f32; N]) -> bool {
    value
        .iter()
        .all(|value| value.is_finite() && f64::from(*value).abs() <= SAFE_INTEGER as f64)
}

/// All nested structs are destructured exhaustively so adding fields requires a
/// fresh audit. These built-ins use derived serde, string/unit-enum map keys and
/// lossless finite f32 roundtrips; omitted optional fields default back to None.
/// Nonfinite floats must fall back: serde_json emits null, which can change the
/// decoded value or its original diagnostic before semantic validation runs.
pub(super) fn eligible(value: &NavigationAgentState2d) -> bool {
    let NavigationAgentState2d {
        admitted_tick,
        request,
        status,
        reason,
        route,
        waypoint,
        planned_tick,
        replan_count,
        blocked_ticks,
        sample,
        last_motion,
    } = value;
    unsigned(*admitted_tick)
        && request_state(request)
        && navigation_status(status)
        && navigation_reason(reason)
        && route.as_ref().is_none_or(route_result)
        && u64::try_from(*waypoint).is_ok_and(unsigned)
        && planned_tick.is_none_or(unsigned)
        && unsigned(u64::from(*replan_count))
        && unsigned(u64::from(*blocked_ticks))
        && sample.as_ref().is_none_or(navigation_sample)
        && last_motion.as_ref().is_none_or(receipt)
}

fn navigation_status(value: &NavigationStatus2d) -> bool {
    match value {
        NavigationStatus2d::Idle
        | NavigationStatus2d::Disabled
        | NavigationStatus2d::Following
        | NavigationStatus2d::Pending
        | NavigationStatus2d::Arrived
        | NavigationStatus2d::Unreachable
        | NavigationStatus2d::Blocked => true,
    }
}

fn navigation_reason(value: &NavigationReason2d) -> bool {
    match value {
        NavigationReason2d::None
        | NavigationReason2d::Disabled
        | NavigationReason2d::NoDestination
        | NavigationReason2d::Following
        | NavigationReason2d::Arrived
        | NavigationReason2d::StartBlocked
        | NavigationReason2d::GoalBlocked
        | NavigationReason2d::Unreachable
        | NavigationReason2d::RouteLimit
        | NavigationReason2d::CollisionTimeout
        | NavigationReason2d::InitialOverlap
        | NavigationReason2d::ReplanLimit
        | NavigationReason2d::SourceChanged
        | NavigationReason2d::Planning
        | NavigationReason2d::QueueCapacity
        | NavigationReason2d::AdmissionBudget => true,
    }
}

fn request_kind(value: NavigationRequestKind2d) -> bool {
    match value {
        NavigationRequestKind2d::MoveTo | NavigationRequestKind2d::Cancel => true,
    }
}

fn request_state(value: &NavigationRequestState2d) -> bool {
    let NavigationRequestState2d {
        kind,
        revision,
        sampled_revision,
        submitted_tick,
    } = value;
    kind.is_none_or(request_kind)
        && unsigned(*revision)
        && unsigned(*sampled_revision)
        && submitted_tick.is_none_or(unsigned)
}

fn route_status(value: &NavigationRouteStatus2d) -> bool {
    match value {
        NavigationRouteStatus2d::Found
        | NavigationRouteStatus2d::StartBlocked
        | NavigationRouteStatus2d::GoalBlocked
        | NavigationRouteStatus2d::Unreachable
        | NavigationRouteStatus2d::RouteLimit => true,
    }
}

fn profile(value: &NavigationProfile2d) -> bool {
    let NavigationProfile2d { radius, skin_width } = value;
    vector(&[*radius, *skin_width])
}

fn query(value: &NavigationQuery2d) -> bool {
    let NavigationQuery2d {
        start,
        goal,
        profile: clearance,
        excluded_cells: _,
        max_cost,
    } = value;
    // GridCell is [u16; 2], so every cell is inherently wire-safe and its
    // BTreeSet serialization/deserialization preserves canonical ordering.
    vector(start) && vector(goal) && profile(clearance) && unsigned(u64::from(*max_cost))
}

fn route(value: &NavigationRoute2d) -> bool {
    let NavigationRoute2d {
        cells: _,
        waypoints,
        cost,
    } = value;
    waypoints.iter().all(vector) && unsigned(u64::from(*cost))
}

fn route_result(value: &NavigationRouteResult2d) -> bool {
    let NavigationRouteResult2d {
        source_hash: _,
        preparation_hash: _,
        query: request,
        status,
        reason: _,
        route: path,
    } = value;
    query(request) && route_status(status) && path.as_ref().is_none_or(route)
}

fn agent(value: &NavigationAgent2d) -> bool {
    let NavigationAgent2d {
        grid: _,
        destination,
        speed,
        arrival_radius,
        enabled: _,
        excluded_cells: _,
        max_cost,
        blocked_timeout_ticks,
        replan_interval_ticks,
        max_replans,
    } = value;
    destination.as_ref().is_none_or(vector)
        && vector(&[*speed, *arrival_radius])
        && unsigned(u64::from(*max_cost))
        && unsigned(u64::from(*blocked_timeout_ticks))
        && unsigned(u64::from(*replan_interval_ticks))
        && unsigned(u64::from(*max_replans))
}

fn controller(value: &TopDownController2d) -> bool {
    let TopDownController2d {
        max_speed,
        skin_width,
        max_slide_iterations,
    } = value;
    vector(&[*max_speed, *skin_width]) && unsigned(u64::from(*max_slide_iterations))
}

fn crowd_policy(value: &NavigationCrowd2d) -> bool {
    let NavigationCrowd2d {
        neighbor_distance,
        horizon_ticks,
        priority: _,
    } = value;
    // Priority is i16 and therefore always inside the shared numeric bound.
    vector(&[*neighbor_distance]) && unsigned(u64::from(*horizon_ticks))
}

fn neighbor(value: &NavigationNeighbor2d) -> bool {
    let NavigationNeighbor2d {
        entity: _,
        position,
        velocity,
        radius,
        priority: _,
    } = value;
    vector(position) && vector(velocity) && vector(&[*radius])
}

fn crowd_sample(value: &NavigationCrowdSample2d) -> bool {
    let NavigationCrowdSample2d {
        owner: _,
        policy,
        neighbors,
        clear: _,
    } = value;
    crowd_policy(policy) && neighbors.iter().all(neighbor)
}

fn navigation_sample(value: &NavigationSample2d) -> bool {
    let NavigationSample2d {
        tick,
        request_revision,
        source_hash: _,
        preparation_hash: _,
        settings,
        profile: clearance,
        controller: motor,
        start,
        target,
        velocity,
        requested_translation,
        crowd,
    } = value;
    unsigned(*tick)
        && unsigned(*request_revision)
        && agent(settings)
        && profile(clearance)
        && controller(motor)
        && vector(start)
        && target.as_ref().is_none_or(vector)
        && vector(velocity)
        && vector(requested_translation)
        && crowd.as_ref().is_none_or(crowd_sample)
}

fn intent_mode(value: &crate::TopDownIntentMode2d) -> bool {
    match value {
        crate::TopDownIntentMode2d::Held | crate::TopDownIntentMode2d::Once => true,
    }
}

fn receipt(value: &TopDownReceipt2d) -> bool {
    let TopDownReceipt2d {
        tick,
        intent_mode: mode,
        start_position,
        end_position,
        requested_translation,
        applied_translation,
        blocked: _,
        started_overlapping: _,
        iteration_limit_reached: _,
        hits: _,
        hits_truncated: _,
    } = value;
    unsigned(*tick)
        && intent_mode(mode)
        && vector(start_position)
        && vector(end_position)
        && vector(requested_translation)
        && vector(applied_translation)
}

#[cfg(test)]
#[path = "navigation2d_live_validation_tests.rs"]
mod tests;
