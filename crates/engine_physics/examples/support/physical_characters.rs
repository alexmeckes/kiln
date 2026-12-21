#![allow(dead_code)]
use engine_core::{EngineBuilder, InputState, SystemDescriptor, Transform};
use engine_features::*;
use engine_physics::*;
use serde_json::{Value, json};
pub const RIG_ID: &str = "e7700000-0000-4000-8000-000000000001";
pub const HIP: &str = "e7700000-0000-4000-8000-000000000002";
pub const HEAD: &str = "e7700000-0000-4000-8000-000000000003";
pub const BODY_A: &str = "e7700000-0000-4000-8000-000000000004";
pub const BODY_B: &str = "e7700000-0000-4000-8000-000000000005";
pub const JOINT_ID: &str = "e7700000-0000-4000-8000-000000000006";
pub const CAR: &str = "e7700000-0000-4000-8000-000000000007";
pub const FLOOR: &str = "e7700000-0000-4000-8000-000000000008";
fn t(p: [f32; 3], s: [f32; 3]) -> Transform {
    Transform {
        translation: p,
        scale: s,
        ..Default::default()
    }
}
pub fn vehicle() -> Vehicle {
    Vehicle {
        drivetrain: None,
        wheels: [
            [-0.7, 0., 0.9],
            [0.7, 0., 0.9],
            [-0.7, 0., -0.9],
            [0.7, 0., -0.9],
        ]
        .into_iter()
        .enumerate()
        .map(|(i, connection)| VehicleWheel {
            contact: WheelContact::Ray,
            inertia: 1.,
            connection,
            radius: 0.25,
            suspension_length: 0.7,
            spring: 1500.,
            damping: 100.,
            max_suspension_force: 2000.,
            friction: 1.5,
            driven: true,
            steering: i < 2,
        })
        .collect(),
        engine_force: 100.,
        brake_force: 800.,
        max_steer: 0.6,
        groups: CollisionGroups::default(),
    }
}
pub fn scene() -> engine_model::Scene {
    serde_json::from_value(json!({"schema_version":1,"id":"e7700000-0000-4000-8000-000000000000","label":"Physical character and vehicle engine fixture","entities":{
 RIG_ID:{"label":"Ragdoll rig","components":{"engine.transform3d@1":t([-4.,0.,0.],[1.;3]),RIG:{"autoplay":"idle","clips":{"idle":{"duration_ticks":60,"looped":true,"tracks":[{"joint":"hip","property":"translation","keys":[{"tick":0,"value":[0.,3.,0.]},{"tick":60,"value":[0.,3.,0.]}]}]}}},RAGDOLL:{"bones":[{"joint":HIP,"body":BODY_A},{"joint":HEAD,"body":BODY_B}],"constraints":[JOINT_ID]}}},
 HIP:{"label":"Hip","parent":RIG_ID,"components":{"engine.transform3d@1":t([0.,3.,0.],[1.;3]),JOINT:{"rig":RIG_ID,"name":"hip","rest":t([0.,3.,0.],[1.;3])}}},
 HEAD:{"label":"Head","parent":HIP,"components":{"engine.transform3d@1":t([0.,0.7,0.],[1.;3]),JOINT:{"rig":RIG_ID,"name":"head","rest":t([0.,0.7,0.],[1.;3])}}},
 BODY_A:{"label":"Hip collider","components":{"engine.transform3d@1":t([-4.,3.,0.],[0.5;3]),RIGID_BODY:RigidBody{kind:"kinematic".into(),..Default::default()},COLLIDER:Collider{shape:"box".into(),sensor:false}}},
 BODY_B:{"label":"Head collider","components":{"engine.transform3d@1":t([-4.,3.7,0.],[0.5;3]),RIGID_BODY:RigidBody{kind:"kinematic".into(),..Default::default()},COLLIDER:Collider{shape:"sphere".into(),sensor:false}}},
 JOINT_ID:{"label":"Ragdoll joint","components":{PHYSICS_JOINT:{"kind":"spherical","body_a":BODY_A,"body_b":BODY_B,"enabled":false,"local_frame_a":{"translation":[0.,0.35,0.],"rotation":[0.,0.,0.,1.]},"local_frame_b":{"translation":[0.,-0.35,0.],"rotation":[0.,0.,0.,1.]}}}},
 CAR:{"label":"Chassis","components":{"engine.transform3d@1":t([0.,0.75,0.],[1.6,0.3,2.]),RIGID_BODY:RigidBody{mass:100.,friction:0.4,..Default::default()},COLLIDER:Collider{shape:"box".into(),sensor:false},VEHICLE:vehicle(),VEHICLE_CONTROL:VehicleControl::default()}},
 FLOOR:{"label":"Road","components":{"engine.transform3d@1":t([0.,-0.5,0.],[100.,1.,100.]),RIGID_BODY:RigidBody{kind:"fixed".into(),..Default::default()},COLLIDER:Collider{shape:"box".into(),sensor:false}}}
 }})).unwrap()
}
pub fn builder(first: bool) -> EngineBuilder {
    let mut b = EngineBuilder::new();
    if first {
        b.add_plugin(FeaturesPlugin).unwrap();
    }
    b.add_plugin(PhysicsPlugin).unwrap();
    if !first {
        b.add_plugin(FeaturesPlugin).unwrap();
    }
    b.add_plugin(PhysicsCharacterEnvironmentPlugin).unwrap();
    b.add_plugin(PhysicsRagdollPlugin).unwrap();
    for a in ["fall", "recover", "drive", "brake", "steer", "queue"] {
        b.register_action(a, "Fixture input", -1., 1.).unwrap();
    }
    b.add_system(
        SystemDescriptor::new("fixture.controls")
            .before("physics.ragdoll.controls")
            .before("physics.step"),
        |w, c| {
            if c.input.action("fall") > 0. {
                request_ragdoll(w, RIG_ID, RagdollRequest::Physical)?;
            }
            if c.input.action("recover") > 0. {
                request_ragdoll(
                    w,
                    RIG_ID,
                    RagdollRequest::Recover {
                        clip: "idle".into(),
                        fade_ticks: 20,
                    },
                )?;
            }
            let control = w.get_mut::<VehicleControl>(CAR).unwrap();
            control.throttle = c.input.action("drive");
            control.brake = c.input.action("brake");
            control.steering = c.input.action("steer");
            Ok(())
        },
    )
    .unwrap();
    b.add_system(
        SystemDescriptor::new("fixture.pending").after("physics.ragdoll.complete"),
        |w, c| {
            if c.input.action("queue") > 0. {
                request_ragdoll(w, RIG_ID, RagdollRequest::Physical)?;
            }
            Ok(())
        },
    )
    .unwrap();
    b
}
pub fn input(values: &[(&str, f32)]) -> InputState {
    InputState {
        actions: values.iter().map(|(k, v)| (k.to_string(), *v)).collect(),
        ..Default::default()
    }
}
pub fn run() -> Result<Value, String> {
    let mut cases = vec![];
    for first in [false, true] {
        let mut e = builder(first).build(scene(), 81)?;
        e.step(input(&[("queue", 1.)]))?;
        let pending = e.checkpoint()?;
        let mut other = e.restored_candidate(pending.clone())?;
        let mut frames = vec![];
        for i in 0..150 {
            let intent = if i == 75 {
                input(&[("recover", 1.)])
            } else if i < 65 {
                input(&[("drive", 1.), ("steer", 0.15)])
            } else {
                input(&[("brake", 1.)])
            };
            e.step(intent.clone())?;
            other.step(intent)?;
            if e.checkpoint()? != other.checkpoint()? {
                return Err(format!("Physical continuation diverged at{i}"));
            }
            if i == 50 {
                if e.world().get::<Transform>(BODY_A).unwrap().translation[1] > 1. {
                    return Err("Ragdoll did not fall onto solver floor".into());
                }
                if e.world().get::<Transform>(CAR).unwrap().translation[2] < 0.5 {
                    return Err("Driven vehicle did not travel".into());
                }
            }
            if [20, 50, 76, 84, 100, 149].contains(&i) {
                let checkpoint = e.checkpoint()?;
                let reconciled = e.edited_candidate(|_| Ok(()))?;
                if reconciled.checkpoint()? != checkpoint {
                    return Err("Zero-time physical reconciliation changed history".into());
                }

                let restored = e.restored_candidate(checkpoint.clone())?;
                if checkpoint != restored.checkpoint()? {
                    return Err("Physical/recovery restore altered save".into());
                }
                frames.push(json!({"snapshot":e.snapshot()?,"checkpoint":checkpoint}));
            }
        }
        let r = e.world().get::<RagdollState>(RIG_ID).unwrap();
        if r.mode != RagdollMode::Animated
            || (e.world().get::<Transform>(BODY_A).unwrap().translation[1] - 3.).abs() > 0.001
        {
            return Err("Recovery did not return to animation".into());
        }
        let v = e.world().get::<VehicleState>(CAR).unwrap();
        if !v
            .wheels
            .iter()
            .any(|w| w.hit.is_some() && w.suspension_force > 0.)
        {
            return Err("Vehicle suspension not grounded".into());
        }
        cases.push(json!({"pending":pending,"frames":frames,"final":e.checkpoint()?}));
    }
    Ok(json!({"cases":cases}))
}
