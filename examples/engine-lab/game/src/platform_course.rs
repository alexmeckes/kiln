//! Platform course policy: button edges, bounded lift paths and readable progress.
//! Collision, one-way admission and rider carry belong to engine_physics2d.
use engine_core::{
    Component, EngineBuilder, EngineWorld, SystemDescriptor, TickContext, Transform,
};
use engine_physics2d::{BodyKind2d, CharacterMotor2d, RigidBody2d};
use serde::{Deserialize, Serialize};
use serde_json::json;

pub const RIDER: &str = "lab.platform_rider@1";
pub const MOTION: &str = "lab.platform_motion@1";
pub const STATE: &str = "lab.platform_course@1";

#[derive(Component, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlatformRider {
    pub spawn: [f32; 2],
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Axis {
    Horizontal,
    Vertical,
}

impl Axis {
    fn index(self) -> usize {
        match self {
            Self::Horizontal => 0,
            Self::Vertical => 1,
        }
    }
}

#[derive(Component, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlatformMotion {
    pub axis: Axis,
    pub minimum: f32,
    pub maximum: f32,
    pub speed: f32,
}

/// Held inputs and respawn decisions survive save/load. Readouts are game-owned
/// projections of the completed motor receipt, never another motion authority.
#[derive(Default, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlatformCourseState {
    pub jump_held: bool,
    pub drop_held: bool,
    pub restart_held: bool,
    pub respawn_pending: bool,
    pub won: bool,
    pub falls: u32,
    pub instruction: String,
    pub support: String,
    pub carry: String,
}

pub fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_component::<PlatformRider>(
        RIDER,
        json!({
            "requires":["engine.character_motor2d@1","engine.transform3d@1"],
            "fields":{"spawn":{"type":"number_array","length":2,"minimum":-100,"maximum":100}}
        }),
        |rider| {
            if rider
                .spawn
                .iter()
                .all(|value| value.is_finite() && value.abs() <= 100.)
            {
                Ok(())
            } else {
                Err("Platform rider spawn must be finite within +/-100".into())
            }
        },
    )?;
    builder.register_component::<PlatformMotion>(MOTION, json!({
        "requires":["engine.character_platform2d@1","engine.rigid_body2d@1","engine.transform3d@1"],
        "fields":{"axis":{"enum":["horizontal","vertical"]},
            "minimum":{"type":"number","minimum":-100,"maximum":100},
            "maximum":{"type":"number","minimum":-100,"maximum":100},
            "speed":{"type":"number","minimum":0.1,"maximum":6}}
    }), |motion| {
        if [motion.minimum,motion.maximum,motion.speed].iter().all(|v|v.is_finite())
            && motion.minimum >= -100. && motion.maximum <= 100.
            && motion.maximum - motion.minimum >= 1. && (0.1..=6.).contains(&motion.speed)
        { Ok(()) } else { Err("Platform paths need ordered endpoints within +/-100, a span of at least one meter and speed 0.1..6".into()) }
    })?;
    builder.model_registry_mut().register_scene_validator(
        "lab.platform_course.scene@1",
        |scene| {
            let mut diagnostics = Vec::new();
            let mut riders = 0;
            let mut lifts = 0;
            for (id, entity) in &scene.entities {
                let rider = entity.components.contains_key(RIDER);
                let lift = entity.components.contains_key(MOTION);
                riders += usize::from(rider);
                lifts += usize::from(lift);
                if (rider || lift) && entity.parent.is_some() {
                    diagnostics.push(engine_model::Diagnostic::new(
                        "platform_course_root",
                        format!("/entities/{id}/parent"),
                        "Lab paths and spawn points use root-space coordinates",
                    ));
                }
                if lift
                    && entity
                        .components
                        .get("engine.rigid_body2d@1")
                        .is_none_or(|body| body["kind"] != "kinematic")
                {
                    diagnostics.push(engine_model::Diagnostic::new(
                        "platform_course_kinematic",
                        format!("/entities/{id}/components/{MOTION}"),
                        "Moving lab platforms require kinematic bodies",
                    ));
                }
            }
            if riders > 1 || lifts > 16 {
                diagnostics.push(engine_model::Diagnostic::new(
                    "platform_course_capacity",
                    "/entities",
                    "A platform course supports one rider and at most 16 lifts",
                ));
            }
            diagnostics
        },
    )?;
    builder.register_resource(STATE, PlatformCourseState::default(), |state| {
        if state.falls <= 1_000_000
            && [&state.instruction, &state.support, &state.carry]
                .iter()
                .all(|text| text.len() <= 512)
        {
            Ok(())
        } else {
            Err("Platform course state exceeds readout or fall bounds".into())
        }
    })?;
    for (name, description, minimum) in [
        ("lab.platform_move", "Walk the platform course", -1.),
        ("lab.platform_jump", "Jump on a button press", 0.),
        (
            "lab.platform_drop",
            "Drop through the current one-way support",
            0.,
        ),
        ("lab.platform_restart", "Return to the boarding point", 0.),
    ] {
        builder.register_action(name, description, minimum, 1.)?;
    }
    builder.add_system(
        SystemDescriptor::new("lab.platform_controls")
            .after("lab.controls")
            .before("physics2d.step")
            .reads(RIDER)
            .reads(MOTION)
            .writes(STATE)
            .writes("engine.rigid_body2d@1")
            .writes("engine.character_motor2d@1")
            .writes("engine.transform3d@1"),
        controls,
    )?;
    builder.add_system(
        SystemDescriptor::new("lab.platform_readout")
            .after("physics2d.step")
            .before("features.ui")
            .reads(RIDER)
            .reads("engine.character_motor2d@1")
            .reads("engine.transform3d@1")
            .writes(STATE),
        readout,
    )?;
    Ok(())
}

fn controls(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    for id in world.query::<PlatformMotion>() {
        let path = world.get::<PlatformMotion>(&id).unwrap().clone();
        let axis = path.axis.index();
        let position = world
            .get::<Transform>(&id)
            .ok_or("Platform needs a transform")?
            .translation[axis];
        let body = world
            .get::<RigidBody2d>(&id)
            .ok_or("Platform needs a body")?;
        if body.kind != BodyKind2d::Kinematic {
            return Err("Lab platform motion requires kinematic authority".into());
        }
        // Slow only the final step to an endpoint. Reversing its velocity on the
        // following tick keeps the solver authoritative; no path teleport occurs.
        let direction = if position <= path.minimum + 0.0001 {
            1.
        } else if position >= path.maximum - 0.0001 || body.velocity[axis] < 0. {
            -1.
        } else {
            1.
        };
        let destination =
            (position + direction * path.speed * context.dt).clamp(path.minimum, path.maximum);
        let mut velocity = [0.; 2];
        velocity[axis] = (destination - position) / context.dt;
        engine_physics2d::set_velocity(world, &id, velocity, 0.)?;
    }
    let riders = world.query::<PlatformRider>();
    if riders.is_empty() {
        return Ok(());
    }
    let jump = context.input.action("lab.platform_jump") > 0.;
    let drop = context.input.action("lab.platform_drop") > 0.;
    let restart = context.input.action("lab.platform_restart") > 0.;
    let state = world.resource_mut::<PlatformCourseState>().unwrap();
    let jump_pressed = jump && !state.jump_held;
    let drop_pressed = drop && !state.drop_held;
    let restart_pressed = restart && !state.restart_held;
    let respawn = restart_pressed || state.respawn_pending;
    state.jump_held = jump;
    state.drop_held = drop;
    state.restart_held = restart;
    state.respawn_pending = false;
    if restart_pressed {
        state.won = false;
        state.falls = 0;
    }
    for id in riders {
        if respawn {
            let spawn = world.get::<PlatformRider>(&id).unwrap().spawn;
            let pose = world
                .get_mut::<Transform>(&id)
                .ok_or("Rider needs a transform")?;
            pose.translation[0] = spawn[0];
            pose.translation[1] = spawn[1];
            *world
                .get_mut::<CharacterMotor2d>(&id)
                .ok_or("Rider needs a motor")? = CharacterMotor2d::default();
        }
        let motor = world
            .get_mut::<CharacterMotor2d>(&id)
            .ok_or("Rider needs a motor")?;
        motor.desired_velocity = context.input.action("lab.platform_move") * 5.5;
        motor.jump = jump_pressed;
        motor.drop_through = drop_pressed;
    }
    Ok(())
}

fn readout(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    for id in world.query::<PlatformRider>() {
        let position = world
            .get::<Transform>(&id)
            .ok_or("Rider needs a transform")?
            .translation;
        let motor = world
            .get::<CharacterMotor2d>(&id)
            .ok_or("Rider needs a motor")?
            .clone();
        let state = world.resource_mut::<PlatformCourseState>().unwrap();
        if position[1] < -3. || position[0].abs() > 17. {
            state.falls = state.falls.saturating_add(1).min(1_000_000);
            state.respawn_pending = true;
        }
        if position[0] > 10.5 && position[1] > 8.7 && motor.grounded {
            state.won = true;
        }
        state.instruction = if state.won {
            "SUMMIT REACHED  /  R to return to the start".into()
        } else {
            format!(
                "Ride the ferry, take the lift, climb the ledges  /  Falls {}",
                state.falls
            )
        };
        state.support = format!(
            "Support {}  |  grounded {}  |  drop ignore {}  |  blocked carrier {}",
            motor
                .support
                .as_deref()
                .map(|id| &id[id.len().saturating_sub(4)..])
                .unwrap_or("none"),
            motor.grounded,
            motor
                .ignored_platform
                .as_deref()
                .map(|id| &id[id.len().saturating_sub(4)..])
                .unwrap_or("none"),
            motor
                .blocked_platform
                .as_deref()
                .map(|id| &id[id.len().saturating_sub(4)..])
                .unwrap_or("none")
        );
        state.carry = format!(
            "Carry requested [{:+.3}, {:+.3}]  /  applied [{:+.3}, {:+.3}]  /  blocked {}",
            motor.requested_carry[0],
            motor.requested_carry[1],
            motor.applied_carry[0],
            motor.applied_carry[1],
            motor.carry_blocked
        );
    }
    Ok(())
}
