#[allow(dead_code)]
#[path = "ik_demo.rs"]
pub mod fixture;
use engine_core::{EngineBuilder, SystemDescriptor, Transform};
use engine_features::*;
use engine_model::{EntityDef, Scene};
use glam::Quat;
use serde_json::json;
use std::collections::BTreeMap;
pub const OTHER: &str = "79000000-0000-4000-8000-000000000021";
pub const OTHER_TIP: &str = "79000000-0000-4000-8000-000000000022";
pub const OTHER_TARGET: &str = "79000000-0000-4000-8000-000000000023";
pub const SURFACE: &str = "79000000-0000-4000-8000-000000000024";
fn entity(t: Transform) -> EntityDef {
    EntityDef {
        label: "Advanced animation fixture".into(),
        parent: None,
        components: BTreeMap::from([("engine.transform3d@1".into(), json!(t))]),
    }
}
pub fn body_scene(graph: bool) -> Scene {
    let mut s = fixture::scene(graph);
    s.entities
        .get_mut(fixture::IK)
        .unwrap()
        .components
        .remove(TWO_BONE_IK);
    for (id, parent, name, position) in [
        (OTHER, fixture::UPPER, "other", [0., 1., 0.]),
        (OTHER_TIP, OTHER, "other_tip", [0., 1., 0.]),
    ] {
        let t = Transform {
            translation: position,
            ..Default::default()
        };
        let mut e = entity(t.clone());
        e.parent = Some(parent.into());
        e.components.insert(
            JOINT.into(),
            json!(Joint {
                rig: fixture::RIG_ID.into(),
                name: name.into(),
                rest: t
            }),
        );
        s.entities.insert(id.into(), e);
    }
    s.entities.insert(
        OTHER_TARGET.into(),
        entity(Transform {
            translation: [1.5, 2.4, 0.2],
            ..Default::default()
        }),
    );
    s.entities.get_mut(fixture::IK).unwrap().components.insert(
        FULL_BODY_IK.into(),
        json!(FullBodyIk {
            rig: fixture::RIG_ID.into(),
            root_joint: fixture::UPPER.into(),
            iterations: 16,
            max_root_offset: 0.2,
            enabled: true,
            effectors: vec![
                BodyEffector {
                    chain: vec![
                        fixture::UPPER.into(),
                        fixture::MIDDLE.into(),
                        fixture::TIP.into()
                    ],
                    target: fixture::TARGET.into(),
                    weight: 1.
                },
                BodyEffector {
                    chain: vec![fixture::UPPER.into(), OTHER.into(), OTHER_TIP.into()],
                    target: OTHER_TARGET.into(),
                    weight: 1.
                }
            ]
        }),
    );
    s
}
pub fn surface_scene() -> Scene {
    let mut s = fixture::scene(false);
    s.entities.insert(
        SURFACE.into(),
        entity(Transform {
            translation: [2., 1., 0.],
            ..Default::default()
        }),
    );
    let c = &mut s.entities.get_mut(fixture::IK).unwrap().components;
    c.insert(
        FOOT_PLANT.into(),
        json!(FootPlant {
            tracking: false,
            contact: Some([3., 2., 0.]),
            generation: 0,
            blend_ticks: 0
        }),
    );
    c.insert(
        FOOT_PLANT_SURFACE.into(),
        json!(FootPlantSurface {
            surface: SURFACE.into()
        }),
    );
    s
}
pub fn surface_builder() -> EngineBuilder {
    let mut b = fixture::builder().unwrap();
    b.add_system(
        SystemDescriptor::new("surface.motion").before("ik.controls"),
        |w, c| {
            let t = w.get_mut::<Transform>(SURFACE).unwrap();
            t.translation[0] = 2. + c.tick as f32 / 200.;
            t.rotation = Quat::from_rotation_z(c.tick as f32 / 100.).to_array();
            Ok(())
        },
    )
    .unwrap();
    b
}
