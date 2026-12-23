//! Direct wire-checked JSON encoders for 2D physics components.
use crate::*;

#[inline]
fn encode_vec2_checked(v: [f32; 2], name: &str) -> Result<serde_json::Value, String> {
    Ok(serde_json::Value::Array(vec![
        engine_core::f32_to_json_checked(v[0], name)?,
        engine_core::f32_to_json_checked(v[1], name)?,
    ]))
}

#[inline]
fn encode_grid_cell(cell: [u16; 2]) -> serde_json::Value {
    serde_json::Value::Array(vec![
        serde_json::Value::Number(cell[0].into()),
        serde_json::Value::Number(cell[1].into()),
    ])
}

pub(crate) fn encode_rigid_body2d_checked(
    body: &RigidBody2d,
    name: &str,
) -> Result<serde_json::Value, String> {
    let RigidBody2d {
        kind,
        mass,
        velocity,
        angular_velocity,
        gravity_scale,
        lock_rotation,
    } = body;
    let mut map = serde_json::Map::new();
    map.insert(
        "kind".into(),
        serde_json::Value::String(
            match kind {
                BodyKind2d::Dynamic => "dynamic",
                BodyKind2d::Fixed => "fixed",
                BodyKind2d::Kinematic => "kinematic",
            }
            .into(),
        ),
    );
    map.insert(
        "mass".into(),
        engine_core::f32_to_json_checked(*mass, name)?,
    );
    map.insert("velocity".into(), encode_vec2_checked(*velocity, name)?);
    map.insert(
        "angular_velocity".into(),
        engine_core::f32_to_json_checked(*angular_velocity, name)?,
    );
    map.insert(
        "gravity_scale".into(),
        engine_core::f32_to_json_checked(*gravity_scale, name)?,
    );
    map.insert(
        "lock_rotation".into(),
        serde_json::Value::Bool(*lock_rotation),
    );
    Ok(serde_json::Value::Object(map))
}

fn encode_convex_shape2d_checked(
    shape: &ConvexShape2d,
    name: &str,
) -> Result<serde_json::Value, String> {
    let mut map = serde_json::Map::new();
    match shape {
        ConvexShape2d::Box { size } => {
            map.insert("kind".into(), serde_json::Value::String("box".into()));
            map.insert("size".into(), encode_vec2_checked(*size, name)?);
        }
        ConvexShape2d::Circle { diameter } => {
            map.insert("kind".into(), serde_json::Value::String("circle".into()));
            map.insert(
                "diameter".into(),
                engine_core::f32_to_json_checked(*diameter, name)?,
            );
        }
        ConvexShape2d::Capsule { size } => {
            map.insert("kind".into(), serde_json::Value::String("capsule".into()));
            map.insert("size".into(), encode_vec2_checked(*size, name)?);
        }
        ConvexShape2d::Polygon { vertices } => {
            map.insert("kind".into(), serde_json::Value::String("polygon".into()));
            let mut verts = Vec::with_capacity(vertices.len());
            for &v in vertices {
                verts.push(encode_vec2_checked(v, name)?);
            }
            map.insert("vertices".into(), serde_json::Value::Array(verts));
        }
    }
    Ok(serde_json::Value::Object(map))
}

pub(crate) fn encode_collider2d_checked(
    collider: &Collider2d,
    name: &str,
) -> Result<serde_json::Value, String> {
    let Collider2d {
        shape,
        vertices,
        parts,
        sensor,
        friction,
        restitution,
        memberships,
        filter,
    } = collider;
    let mut map = serde_json::Map::new();
    map.insert(
        "shape".into(),
        serde_json::Value::String(
            match shape {
                ColliderShape2d::Box => "box",
                ColliderShape2d::Circle => "circle",
                ColliderShape2d::Capsule => "capsule",
                ColliderShape2d::Polygon => "polygon",
                ColliderShape2d::Compound => "compound",
            }
            .into(),
        ),
    );
    if !vertices.is_empty() {
        let mut verts = Vec::with_capacity(vertices.len());
        for &v in vertices {
            verts.push(encode_vec2_checked(v, name)?);
        }
        map.insert("vertices".into(), serde_json::Value::Array(verts));
    }
    if !parts.is_empty() {
        let mut encoded_parts = Vec::with_capacity(parts.len());
        for part in parts {
            let ColliderPart2d {
                shape,
                translation,
                rotation,
            } = part;
            let mut part_map = serde_json::Map::new();
            part_map.insert("shape".into(), encode_convex_shape2d_checked(shape, name)?);
            part_map.insert(
                "translation".into(),
                encode_vec2_checked(*translation, name)?,
            );
            part_map.insert(
                "rotation".into(),
                engine_core::f32_to_json_checked(*rotation, name)?,
            );
            encoded_parts.push(serde_json::Value::Object(part_map));
        }
        map.insert("parts".into(), serde_json::Value::Array(encoded_parts));
    }
    map.insert("sensor".into(), serde_json::Value::Bool(*sensor));
    map.insert(
        "friction".into(),
        engine_core::f32_to_json_checked(*friction, name)?,
    );
    map.insert(
        "restitution".into(),
        engine_core::f32_to_json_checked(*restitution, name)?,
    );
    map.insert(
        "memberships".into(),
        serde_json::Value::Number((*memberships).into()),
    );
    map.insert("filter".into(), serde_json::Value::Number((*filter).into()));
    Ok(serde_json::Value::Object(map))
}

pub(crate) fn encode_top_down_controller2d_checked(
    controller: &TopDownController2d,
    name: &str,
) -> Result<serde_json::Value, String> {
    let TopDownController2d {
        max_speed,
        skin_width,
        max_slide_iterations,
    } = controller;
    let mut map = serde_json::Map::new();
    map.insert(
        "max_speed".into(),
        engine_core::f32_to_json_checked(*max_speed, name)?,
    );
    map.insert(
        "skin_width".into(),
        engine_core::f32_to_json_checked(*skin_width, name)?,
    );
    map.insert(
        "max_slide_iterations".into(),
        serde_json::Value::Number((*max_slide_iterations).into()),
    );
    Ok(serde_json::Value::Object(map))
}

#[inline]
fn intent_mode_str(mode: TopDownIntentMode2d) -> &'static str {
    match mode {
        TopDownIntentMode2d::Held => "held",
        TopDownIntentMode2d::Once => "once",
    }
}

fn encode_top_down_receipt2d_checked(
    receipt: &TopDownReceipt2d,
    name: &str,
) -> Result<serde_json::Value, String> {
    let TopDownReceipt2d {
        tick,
        intent_mode,
        start_position,
        end_position,
        requested_translation,
        applied_translation,
        blocked,
        started_overlapping,
        iteration_limit_reached,
        hits,
        hits_truncated,
    } = receipt;
    let mut map = serde_json::Map::new();
    map.insert(
        "tick".into(),
        engine_core::u64_to_json_checked(*tick, name)?,
    );
    map.insert(
        "intent_mode".into(),
        serde_json::Value::String(intent_mode_str(*intent_mode).into()),
    );
    map.insert(
        "start_position".into(),
        encode_vec2_checked(*start_position, name)?,
    );
    map.insert(
        "end_position".into(),
        encode_vec2_checked(*end_position, name)?,
    );
    map.insert(
        "requested_translation".into(),
        encode_vec2_checked(*requested_translation, name)?,
    );
    map.insert(
        "applied_translation".into(),
        encode_vec2_checked(*applied_translation, name)?,
    );
    map.insert("blocked".into(), serde_json::Value::Bool(*blocked));
    map.insert(
        "started_overlapping".into(),
        serde_json::Value::Bool(*started_overlapping),
    );
    map.insert(
        "iteration_limit_reached".into(),
        serde_json::Value::Bool(*iteration_limit_reached),
    );
    map.insert(
        "hits".into(),
        serde_json::Value::Array(
            hits.iter()
                .map(|id| serde_json::Value::String(id.clone()))
                .collect(),
        ),
    );
    map.insert(
        "hits_truncated".into(),
        serde_json::Value::Bool(*hits_truncated),
    );
    Ok(serde_json::Value::Object(map))
}

pub(crate) fn encode_top_down_motor2d_checked(
    motor: &TopDownMotor2d,
    name: &str,
) -> Result<serde_json::Value, String> {
    let TopDownMotor2d {
        desired_velocity,
        intent_mode,
        receipt,
    } = motor;
    let mut map = serde_json::Map::new();
    map.insert(
        "desired_velocity".into(),
        encode_vec2_checked(*desired_velocity, name)?,
    );
    map.insert(
        "intent_mode".into(),
        serde_json::Value::String(intent_mode_str(*intent_mode).into()),
    );
    map.insert(
        "receipt".into(),
        match receipt {
            Some(r) => encode_top_down_receipt2d_checked(r, name)?,
            None => serde_json::Value::Null,
        },
    );
    Ok(serde_json::Value::Object(map))
}

pub(crate) fn encode_navigation_agent2d_checked(
    agent: &NavigationAgent2d,
    name: &str,
) -> Result<serde_json::Value, String> {
    let NavigationAgent2d {
        grid,
        destination,
        speed,
        arrival_radius,
        enabled,
        excluded_cells,
        max_cost,
        blocked_timeout_ticks,
        replan_interval_ticks,
        max_replans,
    } = agent;
    let mut map = serde_json::Map::new();
    map.insert("grid".into(), serde_json::Value::String(grid.clone()));
    map.insert(
        "destination".into(),
        match destination {
            Some(pos) => encode_vec2_checked(*pos, name)?,
            None => serde_json::Value::Null,
        },
    );
    map.insert(
        "speed".into(),
        engine_core::f32_to_json_checked(*speed, name)?,
    );
    map.insert(
        "arrival_radius".into(),
        engine_core::f32_to_json_checked(*arrival_radius, name)?,
    );
    map.insert("enabled".into(), serde_json::Value::Bool(*enabled));
    map.insert(
        "excluded_cells".into(),
        serde_json::Value::Array(
            excluded_cells
                .iter()
                .copied()
                .map(encode_grid_cell)
                .collect(),
        ),
    );
    map.insert(
        "max_cost".into(),
        serde_json::Value::Number((*max_cost).into()),
    );
    map.insert(
        "blocked_timeout_ticks".into(),
        serde_json::Value::Number((*blocked_timeout_ticks).into()),
    );
    map.insert(
        "replan_interval_ticks".into(),
        serde_json::Value::Number((*replan_interval_ticks).into()),
    );
    map.insert(
        "max_replans".into(),
        serde_json::Value::Number((*max_replans).into()),
    );
    Ok(serde_json::Value::Object(map))
}

fn encode_navigation_profile2d_checked(
    profile: &engine_features::NavigationProfile2d,
    name: &str,
) -> Result<serde_json::Value, String> {
    let engine_features::NavigationProfile2d { radius, skin_width } = profile;
    let mut map = serde_json::Map::new();
    map.insert(
        "radius".into(),
        engine_core::f32_to_json_checked(*radius, name)?,
    );
    map.insert(
        "skin_width".into(),
        engine_core::f32_to_json_checked(*skin_width, name)?,
    );
    Ok(serde_json::Value::Object(map))
}

fn encode_navigation_route_result2d_checked(
    result: &engine_features::NavigationRouteResult2d,
    name: &str,
) -> Result<serde_json::Value, String> {
    let engine_features::NavigationRouteResult2d {
        source_hash,
        preparation_hash,
        query,
        status,
        reason,
        route,
    } = result;
    let engine_features::NavigationQuery2d {
        start,
        goal,
        profile,
        excluded_cells,
        max_cost,
    } = query;
    let mut query_map = serde_json::Map::new();
    query_map.insert("start".into(), encode_vec2_checked(*start, name)?);
    query_map.insert("goal".into(), encode_vec2_checked(*goal, name)?);
    query_map.insert(
        "profile".into(),
        encode_navigation_profile2d_checked(profile, name)?,
    );
    query_map.insert(
        "excluded_cells".into(),
        serde_json::Value::Array(
            excluded_cells
                .iter()
                .copied()
                .map(encode_grid_cell)
                .collect(),
        ),
    );
    query_map.insert(
        "max_cost".into(),
        serde_json::Value::Number((*max_cost).into()),
    );

    let mut map = serde_json::Map::new();
    map.insert(
        "source_hash".into(),
        serde_json::Value::String(source_hash.clone()),
    );
    map.insert(
        "preparation_hash".into(),
        serde_json::Value::String(preparation_hash.clone()),
    );
    map.insert("query".into(), serde_json::Value::Object(query_map));
    map.insert(
        "status".into(),
        serde_json::Value::String(
            match status {
                engine_features::NavigationRouteStatus2d::Found => "found",
                engine_features::NavigationRouteStatus2d::StartBlocked => "start_blocked",
                engine_features::NavigationRouteStatus2d::GoalBlocked => "goal_blocked",
                engine_features::NavigationRouteStatus2d::Unreachable => "unreachable",
                engine_features::NavigationRouteStatus2d::RouteLimit => "route_limit",
            }
            .into(),
        ),
    );
    map.insert("reason".into(), serde_json::Value::String(reason.clone()));
    map.insert(
        "route".into(),
        match route {
            Some(engine_features::NavigationRoute2d {
                cells,
                waypoints,
                cost,
            }) => {
                let mut route_map = serde_json::Map::new();
                route_map.insert(
                    "cells".into(),
                    serde_json::Value::Array(cells.iter().copied().map(encode_grid_cell).collect()),
                );
                let mut wps = Vec::with_capacity(waypoints.len());
                for &wp in waypoints {
                    wps.push(encode_vec2_checked(wp, name)?);
                }
                route_map.insert("waypoints".into(), serde_json::Value::Array(wps));
                route_map.insert("cost".into(), serde_json::Value::Number((*cost).into()));
                serde_json::Value::Object(route_map)
            }
            None => serde_json::Value::Null,
        },
    );
    Ok(serde_json::Value::Object(map))
}

fn encode_navigation_crowd_sample2d_checked(
    crowd: &NavigationCrowdSample2d,
    name: &str,
) -> Result<serde_json::Value, String> {
    let NavigationCrowdSample2d {
        owner,
        policy:
            NavigationCrowd2d {
                neighbor_distance,
                horizon_ticks,
                priority,
            },
        neighbors,
        clear,
    } = crowd;
    let mut policy_map = serde_json::Map::new();
    policy_map.insert(
        "neighbor_distance".into(),
        engine_core::f32_to_json_checked(*neighbor_distance, name)?,
    );
    policy_map.insert(
        "horizon_ticks".into(),
        serde_json::Value::Number((*horizon_ticks).into()),
    );
    policy_map.insert(
        "priority".into(),
        serde_json::Value::Number((*priority).into()),
    );
    let mut encoded_neighbors = Vec::with_capacity(neighbors.len());
    for neighbor in neighbors {
        let NavigationNeighbor2d {
            entity,
            position,
            velocity,
            radius,
            priority,
        } = neighbor;
        let mut nmap = serde_json::Map::new();
        nmap.insert("entity".into(), serde_json::Value::String(entity.clone()));
        nmap.insert("position".into(), encode_vec2_checked(*position, name)?);
        nmap.insert("velocity".into(), encode_vec2_checked(*velocity, name)?);
        nmap.insert(
            "radius".into(),
            engine_core::f32_to_json_checked(*radius, name)?,
        );
        nmap.insert(
            "priority".into(),
            serde_json::Value::Number((*priority).into()),
        );
        encoded_neighbors.push(serde_json::Value::Object(nmap));
    }
    let mut map = serde_json::Map::new();
    map.insert("owner".into(), serde_json::Value::String(owner.clone()));
    map.insert("policy".into(), serde_json::Value::Object(policy_map));
    map.insert(
        "neighbors".into(),
        serde_json::Value::Array(encoded_neighbors),
    );
    map.insert(
        "clear".into(),
        serde_json::Value::Array(clear.iter().copied().map(serde_json::Value::Bool).collect()),
    );
    Ok(serde_json::Value::Object(map))
}

fn encode_navigation_sample2d_checked(
    sample: &NavigationSample2d,
    name: &str,
) -> Result<serde_json::Value, String> {
    let NavigationSample2d {
        tick,
        request_revision,
        source_hash,
        preparation_hash,
        settings,
        profile,
        controller,
        start,
        target,
        velocity,
        requested_translation,
        crowd,
    } = sample;
    let mut map = serde_json::Map::new();
    map.insert(
        "tick".into(),
        engine_core::u64_to_json_checked(*tick, name)?,
    );
    map.insert(
        "request_revision".into(),
        engine_core::u64_to_json_checked(*request_revision, name)?,
    );
    map.insert(
        "source_hash".into(),
        serde_json::Value::String(source_hash.clone()),
    );
    map.insert(
        "preparation_hash".into(),
        serde_json::Value::String(preparation_hash.clone()),
    );
    map.insert(
        "settings".into(),
        encode_navigation_agent2d_checked(settings, name)?,
    );
    map.insert(
        "profile".into(),
        encode_navigation_profile2d_checked(profile, name)?,
    );
    map.insert(
        "controller".into(),
        encode_top_down_controller2d_checked(controller, name)?,
    );
    map.insert("start".into(), encode_vec2_checked(*start, name)?);
    map.insert(
        "target".into(),
        match target {
            Some(pos) => encode_vec2_checked(*pos, name)?,
            None => serde_json::Value::Null,
        },
    );
    map.insert("velocity".into(), encode_vec2_checked(*velocity, name)?);
    map.insert(
        "requested_translation".into(),
        encode_vec2_checked(*requested_translation, name)?,
    );
    if let Some(crowd) = crowd {
        map.insert(
            "crowd".into(),
            encode_navigation_crowd_sample2d_checked(crowd, name)?,
        );
    }
    Ok(serde_json::Value::Object(map))
}

pub(crate) fn encode_navigation_agent_state2d_checked(
    state: &NavigationAgentState2d,
    name: &str,
) -> Result<serde_json::Value, String> {
    let NavigationAgentState2d {
        admitted_tick,
        request:
            NavigationRequestState2d {
                kind,
                revision,
                sampled_revision,
                submitted_tick,
            },
        status,
        reason,
        route,
        waypoint,
        planned_tick,
        replan_count,
        blocked_ticks,
        sample,
        last_motion,
    } = state;
    let mut req_map = serde_json::Map::new();
    req_map.insert(
        "kind".into(),
        match kind {
            Some(NavigationRequestKind2d::MoveTo) => serde_json::Value::String("move_to".into()),
            Some(NavigationRequestKind2d::Cancel) => serde_json::Value::String("cancel".into()),
            None => serde_json::Value::Null,
        },
    );
    req_map.insert(
        "revision".into(),
        engine_core::u64_to_json_checked(*revision, name)?,
    );
    req_map.insert(
        "sampled_revision".into(),
        engine_core::u64_to_json_checked(*sampled_revision, name)?,
    );
    req_map.insert(
        "submitted_tick".into(),
        match submitted_tick {
            Some(t) => engine_core::u64_to_json_checked(*t, name)?,
            None => serde_json::Value::Null,
        },
    );

    let mut map = serde_json::Map::new();
    map.insert(
        "admitted_tick".into(),
        engine_core::u64_to_json_checked(*admitted_tick, name)?,
    );
    map.insert("request".into(), serde_json::Value::Object(req_map));
    map.insert(
        "status".into(),
        serde_json::Value::String(
            match status {
                NavigationStatus2d::Idle => "idle",
                NavigationStatus2d::Disabled => "disabled",
                NavigationStatus2d::Following => "following",
                NavigationStatus2d::Pending => "pending",
                NavigationStatus2d::Arrived => "arrived",
                NavigationStatus2d::Unreachable => "unreachable",
                NavigationStatus2d::Blocked => "blocked",
            }
            .into(),
        ),
    );
    map.insert(
        "reason".into(),
        serde_json::Value::String(
            match reason {
                NavigationReason2d::None => "none",
                NavigationReason2d::Disabled => "disabled",
                NavigationReason2d::NoDestination => "no_destination",
                NavigationReason2d::Following => "following",
                NavigationReason2d::Arrived => "arrived",
                NavigationReason2d::StartBlocked => "start_blocked",
                NavigationReason2d::GoalBlocked => "goal_blocked",
                NavigationReason2d::Unreachable => "unreachable",
                NavigationReason2d::RouteLimit => "route_limit",
                NavigationReason2d::CollisionTimeout => "collision_timeout",
                NavigationReason2d::InitialOverlap => "initial_overlap",
                NavigationReason2d::ReplanLimit => "replan_limit",
                NavigationReason2d::SourceChanged => "source_changed",
                NavigationReason2d::Planning => "planning",
                NavigationReason2d::QueueCapacity => "queue_capacity",
                NavigationReason2d::AdmissionBudget => "admission_budget",
            }
            .into(),
        ),
    );
    map.insert(
        "route".into(),
        match route {
            Some(r) => encode_navigation_route_result2d_checked(r, name)?,
            None => serde_json::Value::Null,
        },
    );
    map.insert(
        "waypoint".into(),
        engine_core::u64_to_json_checked(*waypoint as u64, name)?,
    );
    map.insert(
        "planned_tick".into(),
        match planned_tick {
            Some(t) => engine_core::u64_to_json_checked(*t, name)?,
            None => serde_json::Value::Null,
        },
    );
    map.insert(
        "replan_count".into(),
        serde_json::Value::Number((*replan_count).into()),
    );
    map.insert(
        "blocked_ticks".into(),
        serde_json::Value::Number((*blocked_ticks).into()),
    );
    map.insert(
        "sample".into(),
        match sample {
            Some(s) => encode_navigation_sample2d_checked(s, name)?,
            None => serde_json::Value::Null,
        },
    );
    map.insert(
        "last_motion".into(),
        match last_motion {
            Some(m) => encode_top_down_receipt2d_checked(m, name)?,
            None => serde_json::Value::Null,
        },
    );
    Ok(serde_json::Value::Object(map))
}

impl engine_core::CheckedComponentEncoder for RigidBody2d {
    fn encode_checked(&self, name: &str) -> Result<serde_json::Value, String> {
        encode_rigid_body2d_checked(self, name)
    }
}

impl engine_core::CheckedComponentEncoder for Collider2d {
    fn encode_checked(&self, name: &str) -> Result<serde_json::Value, String> {
        encode_collider2d_checked(self, name)
    }
}

impl engine_core::CheckedComponentEncoder for TopDownController2d {
    fn encode_checked(&self, name: &str) -> Result<serde_json::Value, String> {
        encode_top_down_controller2d_checked(self, name)
    }
}

impl engine_core::CheckedComponentEncoder for TopDownMotor2d {
    fn encode_checked(&self, name: &str) -> Result<serde_json::Value, String> {
        encode_top_down_motor2d_checked(self, name)
    }
}

impl engine_core::CheckedComponentEncoder for NavigationAgent2d {
    fn encode_checked(&self, name: &str) -> Result<serde_json::Value, String> {
        encode_navigation_agent2d_checked(self, name)
    }
}

impl engine_core::CheckedComponentEncoder for NavigationAgentState2d {
    fn encode_checked(&self, name: &str) -> Result<serde_json::Value, String> {
        encode_navigation_agent_state2d_checked(self, name)
    }
}
