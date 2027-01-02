//! Sentinel decisions and demo controls. The reusable physics follower owns
//! routing, progress, blockage detection and capsule displacement submission.
use crate::{Drone, PLAYER, Phase, SignalState};
use engine_core::system_access::{ENTITIES, SystemWorld};
use engine_core::{
    Component, EngineBuilder, EngineWorld, SystemDescriptor, TickContext, Transform,
};
use engine_physics::{
    CHARACTER_MOTION, CharacterMotion, NAV_AGENT, NAVIGATION_AGENT_STATE, NavigationAgent,
    NavigationAgentState, PHYSICS_STATE, RIGID_BODY,
};
use glam::Vec3;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeSet;

pub const DRONE_NAVIGATION: &str = "signal.drone_navigation@1";
pub const DRONE_NAVIGATION_STATE: &str = "signal.drone_navigation_state@1";
pub const NAVIGATION_DEMO: &str = "signal.navigation_demo@1";
pub const NAVIGATION_DEMO_STATE: &str = "signal.navigation_demo_state@1";
pub const NAVIGATION_READOUT: &str = "signal.navigation_readout@1";

#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DroneNavigation {
    /// Body-center waypoints in the drone parent's frame, like Drone::home.
    pub patrol: Vec<[f32; 3]>,
    pub patrol_speed: f32,
    pub pursuit_speed: f32,
    pub detection_radius: f32,
    pub arrival_radius: f32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DroneNavigationMode {
    #[default]
    Patrol,
    Pursuit,
    Return,
    Inactive,
}

#[derive(Component, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DroneNavigationState {
    pub mode: DroneNavigationMode,
    pub patrol_index: u32,
}

#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NavigationDemo {
    pub detour: [f32; 3],
    pub unreachable: [f32; 3],
    pub home: [f32; 3],
    pub barrier: String,
}

#[derive(Component, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NavigationDemoState {
    pub held: BTreeSet<String>,
    pub barrier_closed: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NavigationReadout {
    pub route: String,
    pub motion: String,
}

fn bounded_point(point: &[f32; 3]) -> bool {
    point
        .iter()
        .all(|value| value.is_finite() && value.abs() <= 100_000.)
}

pub fn register_types(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_component::<DroneNavigation>(DRONE_NAVIGATION, json!({
        "requires":[crate::DRONE,engine_physics::NAV_AGENT],
        "description":"Sentinel game policy. Patrol/home points are parent-local body centers; destinations sent to the engine follower are world-space foot points.",
        "fields":{"patrol":"1..8 finite body-center points","patrol_speed":"0..12 metres/second","pursuit_speed":"0..12 metres/second","detection_radius":"0.1..100 metres","arrival_radius":"0.05..2 metres"}
    }), |value| {
        if value.patrol.is_empty() || value.patrol.len()>8 || !value.patrol.iter().all(bounded_point)
            || [value.patrol_speed,value.pursuit_speed].iter().any(|speed| !speed.is_finite() || !(0.0..=12.0).contains(speed))
            || !value.detection_radius.is_finite() || !(0.1..=100.).contains(&value.detection_radius)
            || !value.arrival_radius.is_finite() || !(0.05..=2.).contains(&value.arrival_radius) {
            return Err("Invalid bounded sentinel navigation policy".into());
        }
        Ok(())
    })?;
    builder.register_component::<DroneNavigationState>(DRONE_NAVIGATION_STATE, json!({
        "scope":"runtime","requires":[DRONE_NAVIGATION],
        "description":"Game-owned patrol/pursuit/return decision; generic navigation state holds the route and follower receipts.",
        "fields":{"mode":"patrol | pursuit | return | inactive","patrol_index":"0..7"}
    }), |state| if state.patrol_index < 8 { Ok(()) } else { Err("Patrol index exceeds bounded route".into()) })?;
    builder.register_component::<NavigationDemo>(NAVIGATION_DEMO, json!({
        "requires":[engine_physics::NAV_AGENT],"entity_references":["/barrier"],
        "description":"Standalone navigation demonstration goals are world-space foot points. A separate physical barrier can close the route without editing the navigation surface.",
        "fields":{"detour":"world foot point","unreachable":"world foot point on disconnected island","home":"world foot point","barrier":"stable entity UUID"}
    }), |demo| {
        if ![demo.detour,demo.unreachable,demo.home].iter().all(bounded_point) || demo.barrier.len()!=36 {
            return Err("Invalid navigation demonstration goals or barrier reference".into());
        }
        Ok(())
    })?;
    builder.register_component::<NavigationDemoState>(
        NAVIGATION_DEMO_STATE,
        json!({
            "scope":"runtime","requires":[NAVIGATION_DEMO],
            "fields":{"held":"edge-detected game actions","barrier_closed":"boolean"}
        }),
        |state| {
            if state.held.iter().any(|name| {
                !["nav_detour", "nav_unreachable", "nav_return", "nav_block"]
                    .contains(&name.as_str())
            }) {
                return Err("Unknown navigation demonstration button latch".into());
            }
            Ok(())
        },
    )?;
    Ok(())
}

pub fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    register_types(builder)?;
    builder.register_resource(
        NAVIGATION_READOUT,
        NavigationReadout::default(),
        |readout| {
            if readout.route.len() > 512 || readout.motion.len() > 512 {
                Err("Navigation readout exceeds its bound".into())
            } else {
                Ok(())
            }
        },
    )?;
    for (name, description) in [
        (
            "nav_detour",
            "Route the navigation demonstration around its fixed wall",
        ),
        (
            "nav_unreachable",
            "Request the disconnected navigation island",
        ),
        (
            "nav_return",
            "Return the navigation demonstration to its starting point",
        ),
        (
            "nav_block",
            "Toggle a physical barrier across the navigation corridor",
        ),
    ] {
        builder.register_action(name, description, 0., 1.)?;
    }
    builder.add_checked_system(
        SystemDescriptor::new("signal.navigation")
            .after("signal.controls")
            .before("navigation.follow")
            .reads(ENTITIES)
            .reads(crate::STATE)
            .reads(crate::DRONE)
            .reads(DRONE_NAVIGATION)
            .reads(NAVIGATION_DEMO)
            .reads(RIGID_BODY)
            .reads(PHYSICS_STATE)
            // The demonstration moves its own barrier.
            .writes("engine.transform3d@1")
            .writes(NAV_AGENT)
            .writes(DRONE_NAVIGATION_STATE)
            .writes(NAVIGATION_DEMO_STATE),
        update,
    )?;
    builder.add_checked_system(
        SystemDescriptor::new("signal.navigation_readout")
            .after("navigation.complete")
            .before("features.ui")
            .reads(ENTITIES)
            .reads("engine.transform3d@1")
            .reads(NAVIGATION_DEMO)
            .reads(NAVIGATION_AGENT_STATE)
            .reads(CHARACTER_MOTION)
            .writes(NAVIGATION_READOUT),
        readout,
    )?;
    builder.add_named_restore_validator("signal.navigation", validate_state)?;
    Ok(())
}

fn body_foot(world: &SystemWorld<'_>, id: &str, center: Vec3) -> Result<Vec3, String> {
    let height = world.world_matrix(id)?.transform_vector3(Vec3::Y).length();
    Ok(center - Vec3::Y * height * 0.5)
}

fn local_body_center(world: &SystemWorld<'_>, id: &str, point: [f32; 3]) -> Result<Vec3, String> {
    Ok(if let Some(parent) = world.parent(id)? {
        world
            .world_matrix(parent)?
            .transform_point3(Vec3::from_array(point))
    } else {
        Vec3::from_array(point)
    })
}

fn update(world: &mut SystemWorld<'_>, context: &TickContext) -> Result<(), String> {
    update_demo(world, context)?;
    let active = world
        .resource::<SignalState>()?
        .is_some_and(|state| state.phase == Phase::Playing);
    let player = match world.get::<Transform>(PLAYER)? {
        Some(_) => Some(crate::rules::origin(world.world_matrix(PLAYER)?)),
        None => None,
    };
    for id in world.query::<DroneNavigation>()? {
        let policy = world.get::<DroneNavigation>(&id)?.unwrap().clone();
        let drone = world
            .get::<Drone>(&id)?
            .ok_or("Navigation policy requires its sentinel")?
            .clone();
        let current = crate::rules::origin(world.world_matrix(&id)?);
        let mut state = world
            .get::<DroneNavigationState>(&id)?
            .cloned()
            .unwrap_or_default();
        if state.patrol_index as usize >= policy.patrol.len() {
            return Err("Saved patrol index exceeds authored points".into());
        }
        let home = local_body_center(world, &id, drone.home)?;
        let pursuing = active
            && drone.health > 0
            && player.is_some_and(|target| target.distance(current) < policy.detection_radius);
        let target = if !active || drone.health == 0 {
            state.mode = DroneNavigationMode::Inactive;
            None
        } else if pursuing {
            state.mode = DroneNavigationMode::Pursuit;
            Some(player.unwrap())
        } else {
            if state.mode == DroneNavigationMode::Pursuit {
                state.mode = DroneNavigationMode::Return;
            }
            if state.mode == DroneNavigationMode::Return
                && current.distance(home) > policy.arrival_radius
            {
                Some(home)
            } else {
                state.mode = DroneNavigationMode::Patrol;
                let mut point =
                    local_body_center(world, &id, policy.patrol[state.patrol_index as usize])?;
                if current.distance(point) <= policy.arrival_radius {
                    state.patrol_index = (state.patrol_index + 1) % policy.patrol.len() as u32;
                    point =
                        local_body_center(world, &id, policy.patrol[state.patrol_index as usize])?;
                }
                Some(point)
            }
        };
        // A pursuit target uses the player's own physical foot. Patrol/home
        // points describe this sentinel's body center and use its capsule height.
        let destination = if state.mode == DroneNavigationMode::Pursuit {
            Some(engine_physics::navigation_agent_foot(world, PLAYER)?)
        } else {
            target
                .map(|point| body_foot(world, &id, point).map(|point| point.to_array()))
                .transpose()?
        };
        let agent = world
            .get_mut::<NavigationAgent>(&id)?
            .ok_or("Sentinel lacks navigation follower")?;
        agent.destination = destination;
        agent.enabled = destination.is_some();
        agent.speed = if state.mode == DroneNavigationMode::Pursuit {
            policy.pursuit_speed
        } else {
            policy.patrol_speed
        };
        agent.arrival_radius = policy.arrival_radius;
        world.insert(&id, state)?;
    }
    Ok(())
}

fn update_demo(world: &mut SystemWorld<'_>, context: &TickContext) -> Result<(), String> {
    for id in world.query::<NavigationDemo>()? {
        let demo = world.get::<NavigationDemo>(&id)?.unwrap().clone();
        let mut state = world
            .get::<NavigationDemoState>(&id)?
            .cloned()
            .unwrap_or_default();
        let held: BTreeSet<_> = ["nav_detour", "nav_unreachable", "nav_return", "nav_block"]
            .into_iter()
            .filter(|action| context.input.action(action) > 0.5)
            .map(String::from)
            .collect();
        for (action, point) in [
            ("nav_detour", demo.detour),
            ("nav_unreachable", demo.unreachable),
            ("nav_return", demo.home),
        ] {
            if held.contains(action) && !state.held.contains(action) {
                let agent = world
                    .get_mut::<NavigationAgent>(&id)?
                    .ok_or("Demonstration lacks navigation follower")?;
                agent.destination = Some(point);
                agent.enabled = true;
            }
        }
        if held.contains("nav_block") && !state.held.contains("nav_block") {
            state.barrier_closed = !state.barrier_closed;
            world
                .get_mut::<Transform>(&demo.barrier)?
                .ok_or("Demonstration barrier is missing")?
                .translation[1] = if state.barrier_closed { 1. } else { 12. };
            world.mark_presentation_discontinuity()?;
        }
        state.held = held;
        world.insert(&id, state)?;
    }
    Ok(())
}

fn readout(world: &mut SystemWorld<'_>, _: &TickContext) -> Result<(), String> {
    let Some(id) = world.query::<NavigationDemo>()?.into_iter().next() else {
        return Ok(());
    };
    let position = crate::rules::origin(world.world_matrix(&id)?);
    let motion = world
        .get::<CharacterMotion>(&id)?
        .and_then(|motion| motion.receipt.as_ref());
    let follower = world.get::<NavigationAgentState>(&id)?;
    let route = follower.map_or_else(
        || "Waiting for navigation follower".into(),
        |state| {
            format!(
                "{:?} · waypoint {}/{} · retries {} · {} · position [{:.2}, {:.2}, {:.2}]",
                state.status,
                state.waypoint,
                state
                    .route
                    .as_ref()
                    .map_or(0, |route| route.waypoints.len()),
                state.replan_count,
                state.reason.chars().take(80).collect::<String>(),
                position.x,
                position.y,
                position.z
            )
        },
    );
    let observation = NavigationReadout {
        route,
        motion: motion.map_or_else(
            || "No movement request yet".into(),
            |receipt| {
                format!(
                    "Requested XZ [{:.3}, {:.3}] · applied [{:.3}, {:.3}] · blocked {}",
                    receipt.requested_displacement[0],
                    receipt.requested_displacement[2],
                    receipt.applied_displacement[0],
                    receipt.applied_displacement[2],
                    receipt.blocked
                )
            },
        ),
    };
    *world
        .resource_mut::<NavigationReadout>()?
        .ok_or("Missing navigation readout")? = observation;
    Ok(())
}

fn validate_state(world: &EngineWorld) -> Result<(), String> {
    for id in world.query::<DroneNavigationState>() {
        let state = world.get::<DroneNavigationState>(&id).unwrap();
        let policy = world
            .get::<DroneNavigation>(&id)
            .ok_or("Saved sentinel decision has no policy")?;
        if state.patrol_index as usize >= policy.patrol.len() {
            return Err("Saved patrol index exceeds authored points".into());
        }
    }
    for id in world.query::<NavigationDemo>() {
        let demo = world.get::<NavigationDemo>(&id).unwrap();
        if world.get::<Transform>(&demo.barrier).is_none() {
            return Err("Navigation demonstration requires its physical barrier".into());
        }
    }
    Ok(())
}
