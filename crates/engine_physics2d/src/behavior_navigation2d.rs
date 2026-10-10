//! Registered behavior controls for the dedicated XY top-down follower.
//! Controls submit policy through navigation's public API. Conditions consume the
//! preceding completed follower sample, never diagnostic events or body guesses.
use super::{
    NAVIGATION_AGENT_STATE2D, NAVIGATION_AGENT2D, NavigationAgent2d, NavigationRequestKind2d,
    NavigationStatus2d, cancel_navigation2d, inspect_navigation2d_request, move_navigation2d_to,
};
use engine_features::{BehaviorCapabilityDescriptor, BehaviorRegistry, BehaviorValueType};
use engine_model::Scene;
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Destination {
    x: f64,
    y: f64,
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
    let mut reads = vec![NAVIGATION_AGENT2D.into(), NAVIGATION_AGENT_STATE2D.into()];
    if command {
        reads.extend([
            crate::TOP_DOWN_CONTROLLER2D.into(),
            crate::TOP_DOWN_MOTOR2D.into(),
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
        required_component: Some(NAVIGATION_AGENT2D.into()),
        reads,
        writes: if command {
            vec![
                NAVIGATION_AGENT2D.into(),
                NAVIGATION_AGENT_STATE2D.into(),
                crate::TOP_DOWN_MOTOR2D.into(),
            ]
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
        NAVIGATION_AGENT2D,
        crate::TOP_DOWN_CONTROLLER2D,
        crate::TOP_DOWN_MOTOR2D,
    ] {
        if !entity.components.contains_key(component) {
            return Err(format!("Navigation behavior target requires {component}"));
        }
    }
    let agent: NavigationAgent2d =
        serde_json::from_value(entity.components[NAVIGATION_AGENT2D].clone())
            .map_err(|error| error.to_string())?;
    if !scene.entities.get(&agent.grid).is_some_and(|mesh| {
        mesh.components
            .contains_key(engine_features::NAVIGATION_GRID2D)
    }) {
        return Err("Navigation behavior target requires its declared navigation grid".into());
    }
    Ok(())
}

/// Add these capabilities before installing the behavior registry and FeaturesPlugin.
/// Also install Physics2dPlugin and PhysicsNavigation2dPlugin. These operations address
/// the dedicated world XY grid follower, with physics as the displacement authority.
pub fn register_navigation2d_behaviors(registry: &mut BehaviorRegistry) -> Result<(), String> {
    registry.register_command(
        descriptor(
            "navigation2d.move_to",
            "Submit a fresh world XY destination to the swept-circle follower. Same-goal requests retry; requires PhysicsNavigation2dPlugin. Physics owns displacement.",
            &[("x", BehaviorValueType::Number), ("y", BehaviorValueType::Number)],
            true,
        ),
        |args: &Destination| {
            if [args.x, args.y].iter().all(|value| value.is_finite() && value.abs() <= 100_000.) {
                Ok(())
            } else {
                Err("Navigation destinations must be finite world coordinates within ±100000 meters".into())
            }
        },
        |scene, id, _: &Destination| validate_target(scene, id),
        |world, id, args, _| move_navigation2d_to(world, id, [args.x as f32, args.y as f32]).map(|_| ()),
    )?;
    registry.register_command(
        descriptor(
            "navigation2d.cancel",
            "Cancel future route displacement and any queued command. A pending cancellation cannot report an old arrival.",
            &[],
            true,
        ),
        |_: &Empty| Ok(()),
        |scene, id, _: &Empty| validate_target(scene, id),
        |world, id, _: &Empty, _| cancel_navigation2d(world, id).map(|_| ()),
    )?;
    for (name, description) in [
        (
            "navigation2d.arrived",
            "The current request has a completed arrived sample.",
        ),
        (
            "navigation2d.blocked",
            "The current request exhausted physical progress or routing retries.",
        ),
        (
            "navigation2d.failed",
            "The current request is unreachable or physically blocked; inspect its retained route and reason.",
        ),
        (
            "navigation2d.following",
            "The current request has a completed following sample.",
        ),
        (
            "navigation2d.pending",
            "A new request or policy has not yet received its matching completed follower sample.",
        ),
        (
            "navigation2d.cancelled",
            "The latest explicit cancel request has been sampled with no destination. Direct policy clears do not synthesize cancellation.",
        ),
    ] {
        registry.register_condition(
            descriptor(name, description, &[], false),
            |_: &Empty| Ok(()),
            |scene, id, _: &Empty| validate_target(scene, id),
            move |world, id, _: &Empty, _| {
                let observation = inspect_navigation2d_request(world, id)?;
                Ok(match name {
                    "navigation2d.pending" => observation.pending,
                    "navigation2d.arrived" => {
                        !observation.pending && observation.status == NavigationStatus2d::Arrived
                    }
                    "navigation2d.blocked" => {
                        !observation.pending && observation.status == NavigationStatus2d::Blocked
                    }
                    "navigation2d.failed" => {
                        !observation.pending
                            && matches!(
                                observation.status,
                                NavigationStatus2d::Unreachable | NavigationStatus2d::Blocked
                            )
                    }
                    "navigation2d.following" => {
                        !observation.pending && observation.status == NavigationStatus2d::Following
                    }
                    "navigation2d.cancelled" => {
                        !observation.pending
                            && observation.kind == Some(NavigationRequestKind2d::Cancel)
                            && observation.destination.is_none()
                    }
                    _ => unreachable!("Only declared navigation conditions are registered"),
                })
            },
        )?;
    }
    Ok(())
}
