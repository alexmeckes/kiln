use super::*;
use engine_core::contact_observations::inspect_contacts;
use engine_physics::*;
use engine_physics2d::{COLLIDER2D, RIGID_BODY2D, RigidBody2d};

const FLOOR: &str = "dc020000-0000-4000-8000-000000000010";
const BODY: &str = "dc020000-0000-4000-8000-000000000011";
const RUNNER: &str = "dc020000-0000-4000-8000-000000000012";
const CARRIAGE: &str = "dc020000-0000-4000-8000-000000000013";
const RAIL: &str = "dc020000-0000-4000-8000-000000000014";

pub fn controls(builder: &mut EngineBuilder, case: Replay) -> Result<(), String> {
    let input = SystemDescriptor::new("replay.steer");
    if case == Physics3d {
        builder.add_system(
            input.before("physics.step").writes(CHARACTER_MOTOR),
            |world, ctx| {
                let motor = world
                    .get_mut::<CharacterMotor>(RUNNER)
                    .ok_or("missing runner")?;
                motor.desired_velocity = [2. + ctx.input.action("drive"), 1.];
                Ok(())
            },
        )?;
    } else {
        builder.add_system(
            input.before("physics2d.step").writes(RIGID_BODY2D),
            |world, ctx| {
                let body = world.get_mut::<RigidBody2d>(BODY).ok_or("missing slider")?;
                body.velocity[0] += ctx.input.action("drive") / 16.;
                Ok(())
            },
        )?;
    }
    Ok(())
}

pub fn add_2d(scene: &mut Scene) {
    scene.entities.insert(
        FLOOR.into(),
        entity(
            "Floor",
            [
                (TRANSFORM, pose([0., -0.5, 0.], [16., 1., 1.])),
                (RIGID_BODY2D, json!({"kind":"fixed"})),
                (COLLIDER2D, json!({"shape":"box"})),
            ],
        ),
    );
    scene.entities.insert(
        BODY.into(),
        entity(
            "Slider",
            [
                (TRANSFORM, pose([0., 0.6, 0.], [1.; 3])),
                (
                    RIGID_BODY2D,
                    json!({"kind":"dynamic","velocity":[3.,-1.],"lock_rotation":true}),
                ),
                (COLLIDER2D, json!({"shape":"box","friction":0.25})),
            ],
        ),
    );
}

pub fn floor(scene: &mut Scene) {
    scene.entities.insert(
        FLOOR.into(),
        entity(
            "Floor",
            [
                (TRANSFORM, pose([0., -0.5, 0.], [16., 1., 16.])),
                (
                    RIGID_BODY,
                    json!(RigidBody {
                        kind: "fixed".into(),
                        ..Default::default()
                    }),
                ),
                (COLLIDER, json!({"shape":"box","sensor":false})),
            ],
        ),
    );
}

pub fn character(position: [f32; 3]) -> EntityDef {
    entity(
        "Runner",
        [
            (TRANSFORM, pose(position, [0.8, 1.8, 0.8])),
            (
                RIGID_BODY,
                json!(RigidBody {
                    kind: "kinematic".into(),
                    ..Default::default()
                }),
            ),
            (COLLIDER, json!({"shape":"capsule","sensor":false})),
            (CHARACTER_CONTROLLER, json!(CharacterController::default())),
            (CHARACTER_MOTOR, json!(CharacterMotor::default())),
        ],
    )
}

pub fn add_3d(scene: &mut Scene) {
    floor(scene);
    scene
        .entities
        .insert(RUNNER.into(), character([-3., 1., 0.]));
    scene.entities.insert(
        BODY.into(),
        entity(
            "Falling block",
            [
                (TRANSFORM, pose([0., 0.6, 0.], [1.; 3])),
                (
                    RIGID_BODY,
                    json!(RigidBody {
                        velocity: [0., -1., 0.],
                        restitution: 0.,
                        ..Default::default()
                    }),
                ),
                (COLLIDER, json!({"shape":"box","sensor":false})),
            ],
        ),
    );
    scene.entities.insert(
        CARRIAGE.into(),
        entity(
            "Carriage",
            [
                (TRANSFORM, pose([2., 2., 0.], [0.5; 3])),
                (RIGID_BODY, json!(RigidBody::default())),
                (COLLIDER, json!({"shape":"sphere","sensor":false})),
            ],
        ),
    );
    scene.entities.insert(RAIL.into(), entity("Motorized rail", [
        (PHYSICS_JOINT, json!({
            "kind":"prismatic", "body_a":FLOOR, "body_b":CARRIAGE,
            "local_frame_a":{"translation":[2.,2.5,0.], "rotation":[0.,0.,0.,1.]},
            "motor":{"target_position":0., "target_velocity":1., "stiffness":0., "damping":12., "max_force":100.}
        })),
    ]));
}

fn contact<const D: u8>(engine: &Engine) -> Result<(), String> {
    if !inspect_contacts::<D>(engine.world())?
        .pairs
        .iter()
        .any(|p| {
            p.first.entity_id == FLOOR
                && p.second.entity_id == BODY
                && p.total_normal_impulse.is_some_and(|v| v > 0.)
        })
    {
        return Err("missing measured floor contact impulse".into());
    }
    Ok(())
}

pub fn verify_2d(engine: &Engine) -> Result<(), String> {
    contact::<2>(engine)?;
    let body = engine
        .world()
        .get::<RigidBody2d>(BODY)
        .ok_or("missing slider")?;
    if !(body.velocity[0] > 0. && body.velocity[0] < 3. && body.velocity[1] > -1.) {
        return Err("slider did not respond to friction and normal force".into());
    }
    Ok(())
}

pub fn verify_3d(engine: &Engine) -> Result<(), String> {
    contact::<3>(engine)?;
    let world = engine.world();
    let motor = world
        .get::<CharacterMotor>(RUNNER)
        .ok_or("missing character motor")?;
    if !motor.grounded || motor.support.as_deref() != Some(FLOOR) || motor.applied_velocity[0] <= 0.
    {
        return Err(format!("character did not walk on floor: {motor:?}"));
    }
    let rail = world.get::<JointState>(RAIL).ok_or("missing rail")?;
    if !rail.position.is_some_and(|x| x > 0.)
        || rail.linear_impulse <= 0.
        || world
            .get::<Transform>(CARRIAGE)
            .is_none_or(|t| t.translation[0] <= 2.)
    {
        return Err(format!("rail did not drive and support carriage: {rail:?}"));
    }
    Ok(())
}
