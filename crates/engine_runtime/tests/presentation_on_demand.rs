//! CONT-5: interpolation samples are taken from the world after every tick and copy
//! `presentation_ref()` once per frame; dirty-row presentation leaves them unchanged.
use engine_core::{
    EngineBuilder, EngineWorld, InputState, PresentationMode, SystemDescriptor, TickContext,
    Transform,
};
use engine_model::{EntityDef, Scene};
use engine_runtime::presentation::PresentationHistory;
use glam::Quat;
use std::collections::BTreeMap;

const ROOT: &str = "c5100000-0000-4000-8000-000000000001";
const MESH: &str = "c5100000-0000-4000-8000-000000000002";
const JOINT: &str = "c5100000-0000-4000-8000-000000000003";
const STILL: &str = "c5100000-0000-4000-8000-000000000004";
const LATE: &str = "c5100000-0000-4000-8000-000000000005";

fn entity(parent: Option<&str>, transform: Transform) -> EntityDef {
    EntityDef {
        label: "Interpolated".into(),
        parent: parent.map(str::to_owned),
        components: BTreeMap::from([(
            "engine.transform3d@1".into(),
            serde_json::to_value(transform).unwrap(),
        )]),
    }
}
fn pose(world: &mut EngineWorld, ctx: &TickContext) -> Result<(), String> {
    world.get_mut::<Transform>(ROOT).unwrap().translation[0] += 0.5;
    world.get_mut::<Transform>(JOINT).unwrap().rotation =
        Quat::from_rotation_z((ctx.tick + 1) as f32 * 0.3).to_array();
    match ctx.tick {
        4 => world.spawn(LATE, entity(Some(ROOT), Transform::default()))?,
        8 => {
            world.get_mut::<Transform>(ROOT).unwrap().translation[1] += 40.;
            world.mark_presentation_discontinuity();
        }
        12 => {
            world.despawn(LATE)?;
        }
        _ => {}
    }
    Ok(())
}
fn scene() -> Scene {
    let mut mesh = entity(Some(ROOT), Transform::default());
    mesh.components.insert(
        "engine.mesh@1".into(),
        serde_json::json!({"asset": "0".repeat(64), "node_index": 0}),
    );
    mesh.components.insert(
        "engine.skin@1".into(),
        serde_json::json!({"skin_index": 0, "joints": [JOINT]}),
    );
    Scene {
        schema_version: 1,
        id: "c5100000-0000-4000-8000-000000000000".into(),
        label: "Dirty-row interpolation".into(),
        entities: BTreeMap::from([
            (ROOT.into(), entity(None, Transform::default())),
            (MESH.into(), mesh),
            (JOINT.into(), entity(Some(ROOT), Transform::default())),
            (STILL.into(), entity(None, Transform::default())),
        ]),
    }
}

#[test]
fn interpolation_samples_unchanged() {
    let mut builder = EngineBuilder::new();
    builder
        .add_system(SystemDescriptor::new("cont5.pose"), pose)
        .unwrap();
    let mut dirty = builder.clone().build(scene(), 3).unwrap();
    let mut per_tick = builder.build(scene(), 3).unwrap();
    per_tick.set_presentation_mode(PresentationMode::PerTick);
    let (mut a, mut b) = (
        PresentationHistory::default(),
        PresentationHistory::default(),
    );
    a.set_enabled(true, &dirty);
    b.set_enabled(true, &per_tick);
    for _ in 0..16 {
        dirty.step(InputState::default()).unwrap();
        per_tick.step(InputState::default()).unwrap();
        a.observe(&dirty);
        b.observe(&per_tick);
        for alpha in [0., 0.5, 1.] {
            let left = a.sample(&dirty, alpha, true).unwrap();
            let right = b.sample(&per_tick, alpha, true).unwrap();
            assert_eq!(
                left.entities,
                right.entities,
                "tick {} alpha {alpha}",
                dirty.tick()
            );
            let cols = |m: &Option<BTreeMap<String, glam::Mat4>>| {
                m.as_ref().map(|m| {
                    m.iter()
                        .map(|(id, m)| (id.clone(), m.to_cols_array().map(f32::to_bits)))
                        .collect::<Vec<_>>()
                })
            };
            assert_eq!(cols(&left.matrices), cols(&right.matrices));
            assert!(left.matrices.is_some());
        }
    }
    assert!(dirty.presentation_receipt().dirty_rows_last_step < dirty.presentation_ref().len());
}
