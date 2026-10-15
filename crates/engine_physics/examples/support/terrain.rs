use engine_core::{EngineBuilder, InputState, Terrain, Transform};
use engine_model::{TerrainDefinition, TerrainLayer};
use engine_physics::*;
use serde_json::{Value, json};
pub const GROUND: &str = "e7400000-0000-4000-8000-000000000001";
pub const BALL: &str = "e7400000-0000-4000-8000-000000000002";
pub fn source() -> TerrainDefinition {
    TerrainDefinition {
        holes: vec![],
        lod_transition: 0.,
        samples: [9, 9],
        size: [8., 8.],
        heights: (0..81).map(|i| ((i % 9) as f32 - 4.).abs() * 0.1).collect(),
        layers: vec![TerrainLayer {
            texture: None,
            color: [0.2, 0.6, 0.1],
            roughness: 0.8,
            metallic: 0.,
        }],
        weights: vec![],
        lod_distances: vec![10., 30.],
    }
}
pub fn scene() -> engine_model::Scene {
    serde_json::from_value(json!({"schema_version":1,"id":"e7400000-0000-4000-8000-000000000000","label":"Terrain fixture","entities":{
        GROUND:{"label":"Terrain","components":{"engine.transform3d@1":Transform::default(),engine_model::TERRAIN:source(),RIGID_BODY:RigidBody{kind:"fixed".into(),..Default::default()},COLLIDER:Collider{shape:"heightfield".into(),sensor:false}}},
        BALL:{"label":"Ball","components":{"engine.transform3d@1":Transform{translation:[0.,3.,0.],scale:[0.5;3],..Default::default()},RIGID_BODY:RigidBody::default(),COLLIDER:Collider{shape:"sphere".into(),sensor:false}}}
    }})).unwrap()
}
pub fn builder() -> EngineBuilder {
    let mut b = EngineBuilder::new();
    b.add_plugin(PhysicsPlugin).unwrap();
    b
}
pub fn run() -> Result<Value, String> {
    let mut e = builder().build(scene(), 17)?;
    e.advance(70, InputState::default())?;
    let saved = e.checkpoint()?;
    let mut restored = e.restored_candidate(saved.clone())?;
    let mut frames = Vec::new();
    for tick in 0..100 {
        e.step(InputState::default())?;
        restored.step(InputState::default())?;
        if e.checkpoint()? != restored.checkpoint()? {
            return Err("Terrain solver continuation diverged".into());
        }
        if tick % 20 == 0 {
            frames.push(e.snapshot()?);
        }
    }
    let y = e.world().get::<Transform>(BALL).unwrap().translation[1];
    if !(0.23..0.31).contains(&y) {
        return Err(format!("Ball failed to rest on heightfield: {y}"));
    }
    let before = e.checkpoint()?;
    let _ = e.world().presentation()?;
    if before != e.checkpoint()? {
        return Err("Terrain presentation mutated simulation".into());
    }
    let edited = e.edited_candidate(|world| {
        world
            .get_mut::<Terrain>(GROUND)
            .unwrap()
            .0
            .heights
            .iter_mut()
            .for_each(|h| *h += 0.5);
        Ok(())
    })?;
    if edited.world().tick() != e.world().tick() {
        return Err("Terrain edit advanced clock".into());
    }
    edited.restored_candidate(edited.checkpoint()?)?;
    let mut cut = edited.edited_candidate(|world| {
        let old = &world.get::<Terrain>(GROUND).unwrap().0;
        let candidate = old.brushed(
            &old.source_hash()?,
            &[engine_model::TerrainBrush::Cut {
                center: [0., 0.],
                radius: 1.1,
            }],
        )?;
        world.insert(GROUND, Terrain(candidate))?;
        world.get_mut::<Transform>(BALL).unwrap().translation = [0., 3., 0.];
        Ok(())
    })?;
    cut.advance(90, InputState::default())?;
    if cut.world().get::<Transform>(BALL).unwrap().translation[1] >= -2. {
        return Err("Terrain cut did not remove physical support".into());
    }
    let cut_save = cut.checkpoint()?;
    let mut resumed = cut.restored_candidate(cut_save.clone())?;
    for _ in 0..20 {
        cut.step(InputState::default())?;
        resumed.step(InputState::default())?;
        if cut.checkpoint()? != resumed.checkpoint()? {
            return Err("Cut terrain save diverged".into());
        }
    }
    Ok(
        json!({"saved":saved,"frames":frames,"final":e.checkpoint()?,"edited":edited.checkpoint()?,"cut":cut_save,"cut_continued":cut.checkpoint()?}),
    )
}
