#[allow(dead_code)]
#[path = "network_world_fixture.rs"]
pub mod base;
#[allow(dead_code)]
#[path = "../../../engine_physics/examples/support/terrain_stream.rs"]
mod terrain;
use engine_core::SystemDescriptor;
use engine_features::terrain::stream::*;
use engine_runtime::{
    network::*,
    session::{SessionSave, WorldBundle, WorldSession},
};
use serde_json::{Value, json};
use std::collections::BTreeMap;
pub fn bundle() -> (WorldBundle, BTreeMap<String, String>) {
    let mut bundle = base::bundle();
    let (source, pages) = terrain::fixture();
    let mut entity = source.entities[terrain::OWNER].clone();
    entity.components.insert(NETWORK_VISIBILITY.into(),json!({"audience":"public","presentation":true,"streamed_children":true,"always_relevant":true}));
    bundle
        .scenes
        .get_mut(base::ROOT)
        .unwrap()
        .entities
        .insert(terrain::OWNER.into(), entity.clone());
    entity.components.get_mut(TERRAIN_STREAM).unwrap()["initial_center"] = json!([2, 0]);
    bundle
        .scenes
        .get_mut(base::DEST)
        .unwrap()
        .entities
        .insert(terrain::OWNER.into(), entity);
    (bundle, pages)
}
pub fn builder() -> Result<engine_core::EngineBuilder, String> {
    let mut b = base::builder()?;
    b.add_plugin(engine_physics::PhysicsPlugin)?;
    b.add_system(
        SystemDescriptor::new("fixture.page_request").before("features.sequence"),
        |w, t| {
            if t.tick == 2 {
                for id in w.query::<TerrainStream>() {
                    request_center(w, &id, [2, 0])?;
                }
            }
            Ok(())
        },
    )?;
    Ok(b)
}
pub fn server(
    save: Option<SessionSave>,
) -> Result<(NetworkServer, BTreeMap<String, String>), String> {
    let (bundle, pages) = bundle();
    let world = if let Some(save) = save {
        WorldSession::from_builder_save(bundle, save, builder()?)
    } else {
        WorldSession::from_builder(bundle, 7, builder()?)
    }
    .map_err(|e| e.to_string())?;
    Ok((base::server_from_world(world)?, pages))
}
pub fn deliver(server: &mut NetworkServer, pages: &BTreeMap<String, String>) -> Result<(), String> {
    let plan = server.page_plan()?.ok_or("Expected page admission")?;
    let requested = plan
        .pages
        .terrain
        .iter()
        .flat_map(|p| p.assets.iter())
        .map(|id| (id.clone(), pages[id].clone()))
        .collect();
    server.admit_pages(&plan, &requested)
}
pub fn run() -> Result<Value, String> {
    let (mut s, pages) = server(None)?;
    let before = s.simulation().engine().checkpoint()?;
    s.tick()?;
    if s.simulation().engine().checkpoint()? != before {
        return Err("Missing pages advanced authority".into());
    }
    let initial = s.page_plan()?.ok_or("Initial plan missing")?;
    if s.admit_pages(&initial, &BTreeMap::new()).is_ok()
        || s.simulation().engine().checkpoint()? != before
    {
        return Err("Bad page delivery changed authority".into());
    }
    deliver(&mut s, &pages)?;
    if s.admit_pages(&initial, &pages).is_ok() {
        return Err("Stale page plan accepted".into());
    }
    let identity = s.view_identity()?;
    let a = s.connect_view("alice", &base::ticket("alice"), &identity)?;
    let b = s.connect_view("bob", &base::ticket("bob"), &identity)?;
    if !a
        .entities
        .values()
        .any(|e| e.presentation.as_ref().is_some_and(|r| r.terrain.is_some()))
    {
        return Err("Reviewed generated terrain not visible".into());
    }
    for _ in 0..3 {
        s.tick()?;
    }
    let awaiting = s.simulation().engine().tick();
    s.tick()?;
    if s.simulation().engine().tick() != awaiting {
        return Err("Changed page center did not freeze".into());
    }
    deliver(&mut s, &pages)?;
    s.tick()?;
    let checkpoint = s.save_world("network terrain")?;
    let (mut restored, _) = server(Some(checkpoint.clone()))?;
    for _ in 0..3 {
        s.tick()?;
        restored.tick()?;
        if json!(s.save_world("same")?) != json!(restored.save_world("same")?) {
            return Err("Page save continuation changed".into());
        }
    }
    let epoch = s
        .prepare_world_transition(base::OUT, s.world_observation().unwrap().epoch)?
        .epoch;
    if s.prepared_world_view("alice", &base::ticket("alice"), a.generation, epoch)
        .is_ok()
        || s.ready_for_world("alice", &base::ticket("alice"), a.generation, epoch)
            .is_ok()
        || s.activate_ready_world()?
    {
        return Err("Unadmitted destination passed barrier".into());
    }
    deliver(&mut s, &pages)?;
    let candidate = s.prepared_world_view("alice", &base::ticket("alice"), a.generation, epoch)?;
    s.ready_for_world("alice", &base::ticket("alice"), a.generation, epoch)?;
    if s.activate_ready_world()? {
        return Err("Missing peer readiness ignored".into());
    }
    s.ready_for_world("bob", &base::ticket("bob"), b.generation, epoch)?;
    if !s.activate_ready_world()? {
        return Err("Admitted destination did not activate".into());
    }
    Ok(
        json!({"initial_plan":initial,"candidate":candidate,"checkpoint":checkpoint,"final":s.save_world("final")?,"restored":true}),
    )
}
