//! Optional authored behavior capabilities for the existing 3D capsule follower.
//! Controls submit policy through navigation's public API. Conditions consume the
//! preceding completed follower sample, never diagnostic events or body guesses.
use crate::navigation::{
    NAV_AGENT, NAVIGATION_AGENT_STATE, NavigationAgent, NavigationRequestKind, NavigationStatus,
    cancel_navigation, inspect_navigation_request, move_navigation_to,
};
use engine_features::{BehaviorCapabilityDescriptor, BehaviorRegistry, BehaviorValueType};
use engine_model::Scene;
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Destination {
    x: f64,
    y: f64,
    z: f64,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Empty {}

fn descriptor(
    name: &str,
    description: &str,
    arguments: &[(&str, BehaviorValueType)],
    command: bool,
) -> BehaviorCapabilityDescriptor {
    let mut reads = vec![NAV_AGENT.into(), NAVIGATION_AGENT_STATE.into()];
    if command {
        reads.extend([
            crate::CHARACTER_CONTROLLER.into(),
            crate::CHARACTER_MOTOR.into(),
            crate::CHARACTER_MOTION.into(),
            crate::CHARACTER_ROOT_MOTION.into(),
            "engine.transform3d@1".into(),
        ]);
    }
    BehaviorCapabilityDescriptor {
        name: name.into(),
        version: 1,
        description: description.into(),
        arguments: arguments
            .iter()
            .map(|(name, kind)| ((*name).into(), *kind))
            .collect(),
        required_component: Some(NAV_AGENT.into()),
        reads,
        writes: if command {
            vec![NAV_AGENT.into(), NAVIGATION_AGENT_STATE.into()]
        } else {
            Vec::new()
        },
    }
}

fn validate_target(scene: &Scene, id: &str) -> Result<(), String> {
    let entity = scene
        .entities
        .get(id)
        .ok_or("Navigation behavior target is missing")?;
    for component in [
        NAV_AGENT,
        crate::CHARACTER_CONTROLLER,
        crate::CHARACTER_MOTOR,
        crate::CHARACTER_MOTION,
    ] {
        if !entity.components.contains_key(component) {
            return Err(format!("Navigation behavior target requires {component}"));
        }
    }
    if entity.components.contains_key(crate::CHARACTER_ROOT_MOTION) {
        return Err("Navigation and root motion cannot share displacement authority".into());
    }
    let agent: NavigationAgent = serde_json::from_value(entity.components[NAV_AGENT].clone())
        .map_err(|error| error.to_string())?;
    if !scene.entities.get(&agent.mesh).is_some_and(|mesh| {
        mesh.components
            .contains_key(engine_features::NAVIGATION_MESH)
    }) {
        return Err("Navigation behavior target requires its declared navigation mesh".into());
    }
    Ok(())
}

/// Add these capabilities before installing the behavior registry and FeaturesPlugin.
/// Also install PhysicsPlugin and PhysicsNavigationPlugin. These operations address
/// the static-world XYZ navigation follower; they do not implement XY/grid movement.
pub fn register_navigation_behaviors(registry: &mut BehaviorRegistry) -> Result<(), String> {
    registry.register_command(
        descriptor(
            "navigation.move_to",
            "Submit a fresh world-foot XYZ destination to the 3D capsule follower. Same-goal requests retry; requires PhysicsNavigationPlugin. Physics owns displacement.",
            &[("x", BehaviorValueType::Number), ("y", BehaviorValueType::Number), ("z", BehaviorValueType::Number)],
            true,
        ),
        |args: &Destination| {
            if [args.x, args.y, args.z].iter().all(|value| value.is_finite() && value.abs() <= 100_000.) {
                Ok(())
            } else {
                Err("Navigation destinations must be finite world coordinates within ±100000 meters".into())
            }
        },
        |scene, id, _: &Destination| validate_target(scene, id),
        |world, id, args, _| move_navigation_to(world, id, [args.x as f32, args.y as f32, args.z as f32]).map(|_| ()),
    )?;
    registry.register_command(
        descriptor(
            "navigation.cancel",
            "Cancel the logical route and release entity-target tracking. An owned passage clears physically before stopping; airborne gravity continues. A pending cancellation cannot report the old arrival.",
            &[],
            true,
        ),
        |_: &Empty| Ok(()),
        |scene, id, _: &Empty| validate_target(scene, id),
        |world, id, _: &Empty, _| cancel_navigation(world, id).map(|_| ()),
    )?;
    for (name, description) in [
        (
            "navigation.arrived",
            "The current request has a completed arrived sample.",
        ),
        (
            "navigation.blocked",
            "The current request exhausted physical progress or traversal retries.",
        ),
        (
            "navigation.failed",
            "The current request is unreachable or physically blocked; inspect its retained route and reason.",
        ),
        (
            "navigation.following",
            "The current request has a completed following sample.",
        ),
        (
            "navigation.pending",
            "A new request or policy has not yet received its matching completed follower sample.",
        ),
        (
            "navigation.cancelled",
            "The latest explicit cancel request has been sampled with no destination. Direct policy clears do not synthesize cancellation; gravity remains authoritative.",
        ),
    ] {
        registry.register_condition(
            descriptor(name, description, &[], false),
            |_: &Empty| Ok(()),
            |scene, id, _: &Empty| validate_target(scene, id),
            move |world, id, _: &Empty, _| {
                let observation = inspect_navigation_request(world, id)?;
                Ok(match name {
                    "navigation.pending" => observation.pending,
                    "navigation.arrived" => {
                        !observation.pending && observation.status == NavigationStatus::Arrived
                    }
                    "navigation.blocked" => {
                        !observation.pending && observation.status == NavigationStatus::Blocked
                    }
                    "navigation.failed" => {
                        !observation.pending
                            && matches!(
                                observation.status,
                                NavigationStatus::Unreachable | NavigationStatus::Blocked
                            )
                    }
                    "navigation.following" => {
                        !observation.pending && observation.status == NavigationStatus::Following
                    }
                    "navigation.cancelled" => {
                        !observation.pending
                            && observation.kind == Some(NavigationRequestKind::Cancel)
                            && observation.destination.is_none()
                    }
                    _ => unreachable!("Only declared navigation conditions are registered"),
                })
            },
        )?;
    }
    Ok(())
}
