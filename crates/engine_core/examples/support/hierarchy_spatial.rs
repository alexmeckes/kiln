//! Shared engine-only oracle, continuation and work-reduction fixture.
use engine_core::{
    Engine, EngineBuilder, EngineWorld, InputState, SystemDescriptor, Transform,
    activation::{Activation, ActivationPlugin},
    change_tracking::ChangeTrackingPlugin,
    spatial::{
        RetainedSpatialIndex, SpatialAnchor, SpatialDimensions, SpatialFilter, SpatialIndex,
        SpatialPlugin,
    },
};
use engine_model::{EntityDef, Scene};
use glam::{Mat4, Quat, Vec3};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

pub fn id(n: usize) -> String {
    format!("ca000000-0000-4000-8000-{n:012x}")
}
pub fn entity(n: usize, depth: usize) -> EntityDef {
    EntityDef {
        label: "Hierarchy probe".into(),
        parent: (!n.is_multiple_of(depth)).then(|| id(n - 1)),
        components: BTreeMap::from([
            (
                "engine.transform3d@1".into(),
                json!(Transform {
                    translation: [n as f32 / 16., 0.25, 0.],
                    rotation: Quat::from_rotation_z(0.0625).to_array(),
                    ..Default::default()
                }),
            ),
            (
                "engine.spatial_anchor@1".into(),
                json!(SpatialAnchor {
                    offset: [0.5, 0., 0.],
                    layers: 1 << (n % 3)
                }),
            ),
        ]),
    }
}
pub fn scene(count: usize, depth: usize) -> Scene {
    Scene {
        id: "ca000000-0000-4000-8000-ffffffffffff".into(),
        label: "Hierarchy and retained spatial fixture".into(),
        entities: (0..count).map(|n| (id(n), entity(n, depth))).collect(),
        schema_version: 1,
    }
}
pub fn builder(bench: bool) -> Result<EngineBuilder, String> {
    let mut b = EngineBuilder::new();
    b.add_plugin(ActivationPlugin)?;
    b.add_plugin(SpatialPlugin)?;
    b.add_plugin(ChangeTrackingPlugin::default())?;
    b.add_system(
        SystemDescriptor::new("fixture.hierarchy_edits"),
        if bench {
            |w, _| {
                w.get_mut::<Transform>(&id(0))
                    .ok_or("missing root")?
                    .translation[0] += 0.125;
                Ok(())
            }
        } else {
            |w, t| {
                match t.tick % 8 {
                    1 => {
                        w.get_mut::<Transform>(&id(0))
                            .ok_or("missing root")?
                            .translation[0] += 0.5
                    }
                    2 => w.set_entity_active(&id(0), false)?,
                    3 => w.set_parent(&id(7), Some(&id(8)))?,
                    4 => {
                        w.despawn(&id(23))?;
                        w.spawn(&id(23), entity(23, 8))?;
                    }
                    5 => {
                        w.remove_component::<SpatialAnchor>(&id(31))?;
                    }
                    6 => w.insert(
                        &id(31),
                        SpatialAnchor {
                            offset: [2., 0., 0.],
                            layers: 4,
                        },
                    )?,
                    7 => w.set_entity_active(&id(0), true)?,
                    _ => {}
                }
                Ok(())
            }
        },
    )?;
    Ok(b)
}

/// Preserves the pre-cache implementation, including multiplication order.
pub fn reference_matrix(world: &EngineWorld, id: &str) -> Result<Mat4, String> {
    let mut chain = vec![];
    let mut current = Some(id);
    let mut seen = BTreeSet::new();
    while let Some(id) = current {
        if !seen.insert(id) {
            return Err("Hierarchy cycle".into());
        }
        if !world.contains(id) {
            return Err("Unknown parent entity".into());
        }
        chain.push(world.get::<Transform>(id));
        current = world.parent(id);
    }
    let mut matrix = Mat4::IDENTITY;
    for t in chain.into_iter().rev().flatten() {
        matrix *= Mat4::from_scale_rotation_translation(
            Vec3::from_array(t.scale),
            Quat::from_array(t.rotation),
            Vec3::from_array(t.translation),
        );
    }
    if !matrix.is_finite() {
        return Err(format!("Entity {id} has a non-finite world matrix"));
    }
    Ok(matrix)
}
pub fn reference_active(world: &EngineWorld, id: &str) -> bool {
    if !world.contains(id) {
        return false;
    }
    let mut current = Some(id);
    let mut remaining = engine_model::MAX_ENTITIES + 1;
    while let Some(node) = current {
        if remaining == 0 {
            return false;
        }
        remaining -= 1;
        if world.get::<Activation>(node).is_some_and(|a| !a.enabled) {
            return false;
        }
        current = world.parent(node);
    }
    true
}
pub fn query(index: &SpatialIndex<'_>) -> Result<Value, String> {
    let active = SpatialFilter::default();
    let all = SpatialFilter {
        active_only: false,
        layers: 5,
    };
    Ok(json!({
        "radius": index.radius([0.;3], 10000., active, 512)?,
        "box": index.aabb([-10000.;3], [10000.;3], all, 512)?,
        "nearest": index.nearest([10., 2., -1.], 10000., active, 8)?
    }))
}
fn observe(e: &Engine, cache: &mut RetainedSpatialIndex) -> Result<Value, String> {
    let before = e.checkpoint()?;
    let w = e.world();
    let transforms: Vec<_> = w.ids().into_iter().map(|id| {
        let matrix = w.world_matrix(&id)?;
        assert_eq!(matrix.to_cols_array().map(f32::to_bits), reference_matrix(w, &id)?.to_cols_array().map(f32::to_bits));
        assert_eq!(w.is_entity_active(&id), reference_active(w, &id));
        Ok(json!({"id":id,"matrix_bits":matrix.to_cols_array().map(f32::to_bits),"active":w.is_entity_active(&id)}))
    }).collect::<Result<_, String>>()?;
    let hits = query(&cache.sample(w)?)?;
    assert_eq!(
        hits,
        query(&SpatialIndex::sample(w, SpatialDimensions::Xyz)?)?
    );
    assert_eq!(
        serde_json::to_value(before).unwrap(),
        serde_json::to_value(e.checkpoint()?).unwrap()
    );
    Ok(
        json!({"transforms":transforms,"hits":hits,"snapshot":e.snapshot()?,"checkpoint":e.checkpoint()?}),
    )
}
pub fn run() -> Result<Value, String> {
    let mut tape = vec![];
    for phase in 0..8 {
        let mut e = builder(false)?.build(scene(32, 8), 7)?;
        let mut cache = RetainedSpatialIndex::new(SpatialDimensions::Xyz);
        for _ in 0..phase {
            cache.sample(e.world())?;
            e.step(InputState::default())?;
        }
        let initial = observe(&e, &mut cache)?;
        let checkpoint =
            serde_json::from_value(serde_json::to_value(e.checkpoint()?).unwrap()).unwrap();
        let mut restored = builder(false)?.build(scene(32, 8), 7)?;
        restored.restore(checkpoint)?;
        // Deliberately reuse a cache sampled from a distinct same-scene world.
        let mut restored_cache = RetainedSpatialIndex::new(SpatialDimensions::Xyz);
        restored_cache.sample(e.world())?;
        assert_eq!(initial, observe(&restored, &mut restored_cache)?);
        let mut continuation = vec![];
        for _ in 0..4 {
            e.step(InputState::default())?;
            restored.step(InputState::default())?;
            let actual = observe(&e, &mut cache)?;
            assert_eq!(actual, observe(&restored, &mut restored_cache)?);
            continuation.push(actual);
        }
        tape.push(json!({"phase":phase,"initial":initial,"continuation":continuation}));
    }
    Ok(json!({"passed":true,"tape":tape}))
}
