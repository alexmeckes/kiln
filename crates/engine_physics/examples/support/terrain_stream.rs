#![allow(dead_code)]
use engine_core::{Engine, EngineBuilder, InputState, Terrain, Transform};
use engine_features::terrain::stream::*;
use engine_features::{FeaturesPlugin, chunk_page_plan, prepare_chunk_pages};
use engine_model::{TerrainDefinition, TerrainLayer};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
pub const OWNER: &str = "e7410000-0000-4000-8000-000000000001";
pub fn fixture() -> (engine_model::Scene, BTreeMap<String, String>) {
    let mut pages = BTreeMap::new();
    let mut entries = BTreeMap::new();
    for x in [0, 2] {
        let source = TerrainDefinition {
            samples: [5, 5],
            size: [4., 4.],
            heights: vec![x as f32 * 0.25; 25],
            layers: vec![TerrainLayer {
                color: [0.2, 0.7, 0.1],
                roughness: 0.8,
                metallic: 0.,
                texture: None,
            }],
            weights: vec![],
            holes: vec![],
            lod_distances: vec![10., 30.],
            lod_transition: 0.25,
        };
        let bytes = serde_json::to_string(&TerrainPage::from_source(&source)).unwrap();
        let hash = format!("{:x}", Sha256::digest(bytes.as_bytes()));
        pages.insert(hash.clone(), bytes);
        entries.insert(format!("{x},0"), hash);
    }
    let manifest = TerrainStream {
        samples: [5, 5],
        size: [4., 4.],
        layers: vec![TerrainLayer {
            color: [0.2, 0.7, 0.1],
            roughness: 0.8,
            metallic: 0.,
            texture: None,
        }],
        lod_distances: vec![10., 30.],
        lod_transition: 0.25,
        pages: entries,
        origin: [0.; 3],
        focus: None,
        initial_center: [0, 0],
        load_radius: 0,
        keep_radius: 0,
        max_resident: 1,
        physics: true,
    };
    let scene=serde_json::from_value(json!({"schema_version":1,"id":"e7410000-0000-4000-8000-000000000000","label":"Paged terrain fixture","entities":{OWNER:{"label":"Terrain pages","parent":null,"components":{"engine.transform3d@1":Transform::default(),TERRAIN_STREAM:manifest}}}})).unwrap();
    (scene, pages)
}
pub fn builder() -> EngineBuilder {
    let mut b = EngineBuilder::new();
    b.add_plugin(engine_physics::PhysicsPlugin).unwrap();
    b.add_plugin(FeaturesPlugin).unwrap();
    b
}
pub fn admit(e: &Engine, pages: &BTreeMap<String, String>) -> Result<Engine, String> {
    let plan = chunk_page_plan(e)?;
    let selected = plan
        .terrain
        .iter()
        .flat_map(|p| p.assets.iter())
        .map(|id| (id.clone(), pages[id].clone()))
        .collect();
    prepare_chunk_pages(e, &plan, &selected)
}
pub fn run() -> Result<Value, String> {
    let (scene, pages) = fixture();
    let mut e = builder().build(scene, 7)?;
    if !engine_features::needs_chunk_pages(e.world())? {
        return Err("Initial terrain page admission missing".into());
    }
    e = admit(&e, &pages)?;
    let first = terrain_chunk_id(OWNER, [0, 0])?;
    let second = terrain_chunk_id(OWNER, [2, 0])?;
    e = e.edited_candidate(|w| {
        let hash = w.get::<Terrain>(&first).unwrap().0.source_hash()?;
        engine_features::terrain::deform(
            w,
            &first,
            &hash,
            &[
                engine_model::TerrainBrush::Raise {
                    center: [0., 0.],
                    radius: 1.,
                    delta: 2.,
                },
                engine_model::TerrainBrush::Cut {
                    center: [0.5, 0.5],
                    radius: 0.2,
                },
            ],
        )?;
        Ok(())
    })?;
    let edited = e.world().get::<Terrain>(&first).unwrap().clone();
    let saved = e.checkpoint()?;
    let mut restored = e.restored_candidate(saved.clone())?;
    for _ in 0..3 {
        e.step(InputState::default())?;
        restored.step(InputState::default())?;
        if e.checkpoint()? != restored.checkpoint()? {
            return Err("Paged terrain save diverged".into());
        }
    }
    e = e.edited_candidate(|w| request_center(w, OWNER, [2, 0]))?;
    let pending = e.checkpoint()?;
    let plan = chunk_page_plan(&e)?;
    if prepare_chunk_pages(&e, &plan, &BTreeMap::new()).is_ok() || e.checkpoint()? != pending {
        return Err("Incomplete page delivery changed live terrain".into());
    }
    e = admit(&e, &pages)?;
    if e.world().contains(&first)
        || !e.world().contains(&second)
        || e.world()
            .get::<TerrainStreamState>(OWNER)
            .unwrap()
            .pages
            .len()
            != 1
    {
        return Err("Terrain residency failed to evict old page".into());
    }
    let away = e.checkpoint()?;
    let mut restored = e.restored_candidate(away.clone())?;
    for runtime in [&mut e, &mut restored] {
        *runtime = runtime.edited_candidate(|w| request_center(w, OWNER, [0, 0]))?;
        *runtime = admit(runtime, &pages)?;
    }
    if e.world().get::<Terrain>(&first) != Some(&edited)
        || e.checkpoint()? != restored.checkpoint()?
    {
        return Err("Unloaded terrain edits were lost or reload diverged".into());
    }
    e.step(InputState::default())?;
    restored.step(InputState::default())?;
    if e.checkpoint()? != restored.checkpoint()? {
        return Err("Reloaded physics continuation diverged".into());
    }
    Ok(json!({"saved":saved,"away":away,"returned":e.checkpoint()?}))
}
