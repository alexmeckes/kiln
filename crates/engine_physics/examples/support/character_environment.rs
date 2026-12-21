#![allow(dead_code)]
#[path = "../../../engine_features/examples/support/ik_demo.rs"]
pub mod rig;
use engine_core::{EngineBuilder, InputState, SystemDescriptor, Transform};
use engine_features::*;
use engine_model::{EntityDef, Scene};
use engine_physics::*;
use glam::Quat;
use serde_json::{Value, json};
use std::collections::BTreeMap;
pub const BODY: &str = "78000000-0000-4000-8000-000000000001";
pub const FLOOR: &str = "78000000-0000-4000-8000-000000000002";
pub const WALL: &str = "78000000-0000-4000-8000-000000000003";
pub fn scene(slope: bool, moving: bool, balance: bool, blocked: bool) -> Scene {
    let mut s = rig::scene(false);
    s.entities.get_mut(rig::RIG_ID).unwrap().components.insert(
        "engine.transform3d@1".into(),
        json!(Transform {
            translation: [0., 1., 0.],
            ..Default::default()
        }),
    );
    s.entities.get_mut(rig::POLE).unwrap().components.insert(
        "engine.transform3d@1".into(),
        json!(Transform {
            translation: [0., 1., 2.],
            ..Default::default()
        }),
    );
    let mut body = physical([0., 0.93, 0.], [0.8, 1.8, 0.8], false, "capsule");
    body.components.insert(
        CHARACTER_CONTROLLER.into(),
        json!(CharacterController::default()),
    );
    body.components
        .insert(CHARACTER_MOTOR.into(), json!(CharacterMotor::default()));
    body.components
        .insert(CHARACTER_MOTION.into(), json!(CharacterMotion::default()));
    let mut floor = physical([0., -0.25, 0.], [6., 0.5, 6.], moving, "box");
    if moving {
        floor
            .components
            .insert(CHARACTER_PLATFORM.into(), json!({}));
        floor.components.get_mut(RIGID_BODY).unwrap()["velocity"] = json!([0.1, 0., 0.]);
    }
    if slope {
        floor.components.get_mut("engine.transform3d@1").unwrap()["rotation"] =
            json!(Quat::from_rotation_z(0.2).to_array());
    }
    s.entities.insert(FLOOR.into(), floor);
    if balance {
        body.components.insert(
            CHARACTER_BALANCE.into(),
            json!(CharacterBalance {
                probes: vec![rig::IK.into()],
                desired_velocity: if blocked { [3., 0.] } else { [0., 0.] },
                center_offset: [0.5, 0., 0.],
                gain: 10.,
                max_correction_speed: 0.3,
                enabled: true
            }),
        );
    }
    s.entities.insert(BODY.into(), body);
    if blocked {
        s.entities.insert(
            WALL.into(),
            physical([1., 1., 0.], [0.4, 4., 4.], false, "box"),
        );
    }
    let c = &mut s.entities.get_mut(rig::IK).unwrap().components;
    c.insert(
        FOOT_PLANT.into(),
        json!(FootPlant {
            tracking: true,
            contact: None,
            generation: 0,
            blend_ticks: 6
        }),
    );
    c.insert(
        JOINT_CONSTRAINT.into(),
        json!(JointConstraint {
            rig: rig::RIG_ID.into(),
            joint: rig::TIP.into(),
            order: 0,
            kind: JointConstraintKind::AlignNormal {
                normal: [0., 1., 0.],
                axis: [0., 1., 0.]
            },
            weight: 1.,
            enabled: true
        }),
    );
    c.insert(
        GROUND_PROBE.into(),
        json!(GroundProbe {
            body: BODY.into(),
            offset: [0., 0., 0.],
            above: 0.5,
            below: 0.5,
            snap_distance: 0.3,
            max_slope_radians: 0.8,
            sole_height: 0.02,
            max_anchor_drift: 0.2,
            memberships: u32::MAX,
            filter: u32::MAX,
            generation: 0,
            enabled: true
        }),
    );
    s
}
fn physical(translation: [f32; 3], scale: [f32; 3], moving: bool, shape: &str) -> EntityDef {
    EntityDef {
        label: "Character environment proof".into(),
        parent: None,
        components: BTreeMap::from([
            (
                "engine.transform3d@1".into(),
                json!(Transform {
                    translation,
                    scale,
                    ..Default::default()
                }),
            ),
            (
                RIGID_BODY.into(),
                json!(RigidBody {
                    kind: if moving || shape == "capsule" {
                        "kinematic"
                    } else {
                        "fixed"
                    }
                    .into(),
                    ..Default::default()
                }),
            ),
            (
                COLLIDER.into(),
                json!(Collider {
                    shape: shape.into(),
                    sensor: false
                }),
            ),
        ]),
    }
}
pub fn builder() -> Result<EngineBuilder, String> {
    let mut b = EngineBuilder::new();
    b.add_plugin(PhysicsPlugin)?;
    b.add_plugin(FeaturesPlugin)?;
    b.add_plugin(PhysicsCharacterEnvironmentPlugin)?;
    for action in [
        "pause",
        "resume",
        "release",
        "replant",
        "filter",
        "enable_filter",
    ] {
        b.register_action(action, "Environment fixture controls", 0., 1.)?;
    }
    b.add_system(
        SystemDescriptor::new("environment.controls").before("physics.grounding"),
        |w, c| {
            // Explicit presentation rig follows the physical capsule. No body writes.
            let t = w.get::<Transform>(BODY).unwrap().translation;
            w.get_mut::<Transform>(rig::RIG_ID).unwrap().translation = [t[0], t[1] + 0.07, t[2]];
            if c.input.action("pause") > 0. {
                pause_rig(w, rig::RIG_ID)?;
            }
            if c.input.action("resume") > 0. {
                resume_rig(w, rig::RIG_ID)?;
            }
            let p = w.get_mut::<GroundProbe>(rig::IK).unwrap();
            if c.input.action("release") > 0. {
                p.enabled = false;
            }
            if c.input.action("replant") > 0. {
                p.enabled = true;
                p.generation += 1;
            }
            if c.input.action("filter") > 0. {
                p.filter = 0;
            }
            if c.input.action("enable_filter") > 0. {
                p.filter = u32::MAX;
            }
            Ok(())
        },
    )?;
    Ok(b)
}
pub fn conformance() -> Result<Value, String> {
    let mut cases = Vec::new();
    for (slope, moving, balance, blocked) in [
        (true, false, false, false),
        (false, true, false, false),
        (false, false, true, false),
        (false, false, true, true),
    ] {
        let source = scene(slope, moving, balance, blocked);
        let mut e = builder()?.build(source.clone(), 4)?;
        e.advance(12, InputState::default())?;
        let save = e.checkpoint()?;
        let save = serde_json::from_str(&serde_json::to_string(&save).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
        let mut r = builder()?.restore_checkpoint(source.clone(), save)?;
        let mut frames = Vec::new();
        let mut contact = false;
        let mut tilted = false;
        let mut capped = false;
        let mut was_blocked = false;
        let mut empty = false;
        for tick in 0..90 {
            let actions = match tick {
                1 => vec![("pause", 1.)],
                4 => vec![("release", 1.)],
                8 => vec![("resume", 1.)],
                12 => vec![("replant", 1.)],
                30 => vec![("filter", 1.)],
                34 => vec![("enable_filter", 1.)],
                _ => vec![],
            };
            let input = InputState {
                actions: actions
                    .into_iter()
                    .map(|(s, v)| (s.to_owned(), v))
                    .collect(),
                messages: vec![],
            };
            e.step(input.clone())?;
            r.step(input)?;
            if e.checkpoint()? != r.checkpoint()? {
                return Err("Character environment save continuation diverged".into());
            }
            let p = e.world().get::<GroundProbeState>(rig::IK).unwrap();
            if let Some(c) = e.world().get::<JointConstraintState>(rig::IK)
                && c.sampled.enabled
                && c.sampled_tick == p.tick
            {
                let axis = e
                    .world()
                    .world_matrix(rig::TIP)?
                    .transform_vector3(glam::Vec3::Y)
                    .normalize();
                if (axis - glam::Vec3::from_array(p.normal)).length() > 0.00001 {
                    return Err(
                        "Solved foot orientation does not match sampled surface normal".into(),
                    );
                }
            }
            contact |= p.contact.is_some();
            tilted |= p.normal[0].abs() > 0.1;
            if let Some(s) = e
                .world()
                .get::<CharacterBalanceState>(BODY)
                .and_then(|s| s.sample.as_ref())
            {
                capped |= s.output.correction_capped;
                empty |= s.output.no_support;
                was_blocked |= s.receipt.as_ref().unwrap().blocked;
            }
            frames.push(e.snapshot()?);
            if [3, 6, 10, 32, 40].contains(&tick) {
                r = builder()?.restore_checkpoint(source.clone(), e.checkpoint()?)?;
            }
        }
        if !contact || slope && !tilted || balance && (!capped || !empty) || blocked && !was_blocked
        {
            return Err(format!(
                "Fixture missed required contact/tilt/cap/no-support/block observations: {contact} {tilted} {capped} {empty} {was_blocked}"
            ));
        }
        cases.push(json!({"slope":slope,"moving":moving,"balance":balance,"blocked":blocked,"frames":frames,"checkpoint":e.checkpoint()?}));
    }
    Ok(json!({"cases":cases,"zero_edit":zero_edit()?}))
}

pub fn zero_edit() -> Result<Value, String> {
    let source = scene(false, true, true, false);
    let mut e = builder().unwrap().build(source.clone(), 1).unwrap();
    e.advance(5, engine_core::InputState::default()).unwrap();
    let before = e.checkpoint().unwrap();
    let mut edited = e
        .edited_candidate(|w| {
            w.get_mut::<GroundProbe>(rig::IK).unwrap().enabled = false;
            w.get_mut::<CharacterBalance>(BODY)
                .unwrap()
                .desired_velocity = [0.5, 0.];
            w.get_mut::<engine_core::Transform>(FLOOR)
                .unwrap()
                .translation[0] += 0.2;
            Ok(())
        })
        .unwrap();
    assert_eq!(edited.tick(), e.tick());
    assert!(
        edited
            .world()
            .get::<GroundProbeState>(rig::IK)
            .unwrap()
            .contact
            .is_none()
    );
    assert_eq!(
        edited.world().get::<FootPlantState>(rig::IK),
        e.world().get::<FootPlantState>(rig::IK)
    );
    let mut r = builder()
        .unwrap()
        .restore_checkpoint(source, edited.checkpoint().unwrap())
        .unwrap();
    edited.step(engine_core::InputState::default()).unwrap();
    r.step(engine_core::InputState::default()).unwrap();
    assert_eq!(r.checkpoint().unwrap(), edited.checkpoint().unwrap());
    assert_eq!(e.checkpoint().unwrap(), before);
    Ok(json!({"before":before,"after":edited.checkpoint()?}))
}
