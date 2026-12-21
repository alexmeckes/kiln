//! Shared physical workloads for native tests and exact native/Wasm comparison.
#![allow(dead_code)]
use engine_core::{EngineBuilder, InputState, Transform};
use engine_model::{EntityDef, Scene};
use engine_physics2d::*;
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub const A: &str = "b2d00000-0000-4000-8000-000000000001";
pub const B: &str = "b2d00000-0000-4000-8000-000000000002";
pub const JOINT: &str = "b2d00000-0000-4000-8000-000000000003";
pub const KINDS: [JointKind2d; 4] = [
    JointKind2d::Fixed,
    JointKind2d::Revolute,
    JointKind2d::Prismatic,
    JointKind2d::Spring,
];

pub fn builder() -> Result<EngineBuilder, String> {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(Physics2dPlugin)?;
    Ok(builder)
}
pub fn scene(kind: JointKind2d) -> Scene {
    let mut entities = BTreeMap::new();
    for (id, body_kind) in [(A, BodyKind2d::Fixed), (B, BodyKind2d::Dynamic)] {
        let mut transform = Transform {
            scale: [0.6, 1.2, 1.],
            ..Default::default()
        };
        if id == B {
            if kind == JointKind2d::Spring {
                transform.translation[0] = 3.;
            }
            if kind == JointKind2d::Revolute {
                transform.rotation = glam::Quat::from_rotation_z(1.19).to_array();
            }
        }
        entities.insert(
            id.into(),
            EntityDef {
                label: format!("{body_kind:?}"),
                parent: None,
                components: BTreeMap::from([
                    ("engine.transform3d@1".into(), json!(transform)),
                    (
                        RIGID_BODY2D.into(),
                        json!(RigidBody2d {
                            kind: body_kind,
                            gravity_scale: 0.,
                            ..Default::default()
                        }),
                    ),
                    (COLLIDER2D.into(), json!(Collider2d::default())),
                ]),
            },
        );
    }
    let mut config = json!({"kind":kind,"body_a":A,"body_b":B});
    match kind {
        JointKind2d::Revolute => {
            // At least one active asymmetric stop uses the native/Wasm-sensitive
            // center angle 0.56782 in Rapier's joint-limit row construction.
            config["limits"] = json!([0., 1.13564]);
            config["motor"] = json!({"target_position":0.,"target_velocity":2.,"stiffness":0.,"damping":5.,"max_force":30.});
        }
        JointKind2d::Prismatic => {
            config["limits"] = json!([-0.4, 1.2]);
            config["motor"] = json!({"target_position":0.8,"target_velocity":0.,"stiffness":35.,"damping":8.,"max_force":80.});
        }
        JointKind2d::Spring => {
            config["spring"] =
                json!({"rest_length":1.5,"stiffness":35.,"damping":5.,"max_force":100.});
        }
        JointKind2d::Rope => {
            config["rope"] = json!({"max_length":1.5});
        }
        JointKind2d::Fixed => {}
    }
    entities.insert(
        JOINT.into(),
        EntityDef {
            label: "Mechanism".into(),
            parent: None,
            components: BTreeMap::from([(PHYSICS_JOINT2D.into(), config)]),
        },
    );
    Scene {
        schema_version: 1,
        id: "b2d00000-0000-4000-8000-000000000000".into(),
        label: "2D joint conformance".into(),
        entities,
    }
}

pub fn run_conformance() -> Result<Value, String> {
    let mut workloads = Vec::new();
    for kind in KINDS {
        let source = scene(kind);
        let mut run = builder()?.build(source.clone(), 17)?;
        let mut samples = Vec::new();
        for tick in [0, 1, 30, 83, 180] {
            run.advance(tick - run.world().tick() as u32, InputState::default())?;
            samples.push(json!({"snapshot":run.snapshot()?,"checkpoint":run.checkpoint()?}));
        }
        let parsed = serde_json::from_str(
            &serde_json::to_string(&run.checkpoint()?).map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())?;
        let mut restored = builder()?.restore_checkpoint(source, parsed)?;
        run.advance(120, InputState::default())?;
        restored.advance(120, InputState::default())?;
        if run.snapshot()? != restored.snapshot()? || run.checkpoint()? != restored.checkpoint()? {
            return Err(format!(
                "2D {kind:?} joint checkpoint continuation mismatch"
            ));
        }
        let observation = run
            .world()
            .get::<JointState2d>(JOINT)
            .ok_or("Missing joint observation")?;
        if observation.anchor_error > 0.02 {
            return Err(format!(
                "2D {kind:?} joint did not constrain its anchors: {observation:?}"
            ));
        }
        workloads.push(json!({"kind":kind,"samples":samples,"continuation":run.snapshot()?,"continuation_checkpoint":run.checkpoint()?}));
    }
    Ok(json!({"workloads":workloads,"checkpoint_roundtrip":true}))
}
