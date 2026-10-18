use super::*;
use crate::native::PlayerRuntime;
#[allow(dead_code)]
#[path = "../../examples/support/native_pages.rs"]
mod fixture;
use engine_core::{InputState, Terrain};
use engine_features::terrain::stream::{TerrainStreamState, terrain_chunk_id};
use std::time::{Duration, Instant};

fn package() -> (tempfile::TempDir, VerifiedPackage, PlayerRuntime) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().canonicalize().unwrap().join("resources");
    fixture::write_package(&path).unwrap();
    let package =
        crate::verify_native_package(&path.join("desktop.json"), &path.join("player")).unwrap();
    let runtime = PlayerRuntime::from_package(&package).unwrap();
    super::super::admission::verify_content(&package, &runtime).unwrap();
    (dir, package, runtime)
}
fn delivery(loader: &mut PageLoader, plan: &ChunkPagePlan) -> Result<BTreeMap<String, String>> {
    loader.select(plan)?;
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        loader.poll()?;
        if let Some(pages) = loader.delivery(plan)? {
            return Ok(pages);
        }
        assert!(Instant::now() < deadline, "Page workers did not settle");
        std::thread::sleep(Duration::from_millis(1));
    }
}
fn admit(loader: &mut PageLoader, runtime: &mut PlayerRuntime) {
    let plan = engine_features::chunk_page_plan(runtime.engine()).unwrap();
    let pages = delivery(loader, &plan).unwrap();
    *runtime = runtime.chunk_page_candidate(&plan, &pages).unwrap();
    loader.cancel();
}
fn center(runtime: &mut PlayerRuntime, x: i32) {
    let PlayerRuntime::Scene(s) = runtime else {
        unreachable!()
    };
    *s.engine_mut() = s
        .engine()
        .edited_candidate(|w| {
            engine_features::request_chunk_center(w, fixture::TILES, [x, 0])?;
            engine_features::terrain::stream::request_center(w, fixture::TERRAIN, [x, 0])
        })
        .unwrap();
}
#[test]
fn duplicate_index_ids_are_rejected_before_worker_selection() {
    let (_dir, mut package, _) = package();
    let mut entries: Vec<serde_json::Value> =
        serde_json::from_slice(package.file("assets.index.json").unwrap()).unwrap();
    entries.push(entries[0].clone());
    package.files.insert(
        "assets.index.json".into(),
        Arc::from(serde_json::to_vec(&entries).unwrap()),
    );
    assert!(matches!(PageLoader::new(package), Err(error) if error.contains("Duplicate resource")));
}

#[test]
fn dormant_pages_must_match_their_owner_manifest() {
    let (_dir, mut package, runtime) = package();
    let mut scene: engine_model::Scene =
        serde_json::from_slice(package.file("scene.json").unwrap()).unwrap();
    // Valid page bytes still fail when the owning manifest expects other dimensions.
    scene
        .entities
        .get_mut(fixture::TILES)
        .unwrap()
        .components
        .get_mut(engine_features::CHUNKED_LEVEL_MAP)
        .unwrap()["chunk_size"] = serde_json::json!([3, 2]);
    package.files.insert(
        "scene.json".into(),
        Arc::from(serde_json::to_vec(&scene).unwrap()),
    );
    assert!(
        super::super::admission::verify_content(&package, &runtime)
            .unwrap_err()
            .contains("Page dimensions differ from source")
    );
}

#[test]
fn native_delivery_traversal_eviction_edit_restore_and_solver_continuation() {
    let (_dir, package, mut runtime) = package();
    let mut loader = PageLoader::new(package).unwrap();
    assert!(
        runtime
            .step(InputState::default())
            .unwrap_err()
            .contains("page admission")
    );
    admit(&mut loader, &mut runtime);
    let first = terrain_chunk_id(fixture::TERRAIN, [0, 0]).unwrap();
    let PlayerRuntime::Scene(s) = &mut runtime else {
        unreachable!()
    };
    *s.engine_mut() = s
        .engine()
        .edited_candidate(|w| {
            let revision = w.get::<Terrain>(&first).unwrap().0.source_hash()?;
            engine_features::terrain::deform(
                w,
                &first,
                &revision,
                &[engine_model::TerrainBrush::Raise {
                    center: [0., 0.],
                    radius: 1.,
                    delta: 2.,
                }],
            )?;
            Ok(())
        })
        .unwrap();
    let edited = runtime
        .engine()
        .world()
        .get::<Terrain>(&first)
        .unwrap()
        .clone();
    center(&mut runtime, 2);
    admit(&mut loader, &mut runtime);
    assert!(!runtime.engine().world().contains(&first));
    assert_eq!(
        runtime
            .engine()
            .world()
            .get::<TerrainStreamState>(fixture::TERRAIN)
            .unwrap()
            .pages
            .len(),
        1
    );
    let save = runtime.save().unwrap();
    let mut restored = runtime.restored(save).unwrap();
    for current in [&mut runtime, &mut restored] {
        center(current, 0);
        admit(&mut loader, current);
        assert_eq!(
            current.engine().world().get::<Terrain>(&first),
            Some(&edited)
        );
    }
    for _ in 0..10 {
        runtime.step(InputState::default()).unwrap();
        restored.step(InputState::default()).unwrap();
        assert_eq!(
            runtime.observation().unwrap(),
            restored.observation().unwrap()
        );
    }
    assert_eq!(loader.status().resident_decoded, 0);
}
#[test]
fn cancelled_and_replaced_selection_cannot_publish_old_delivery() {
    let (_dir, package, mut runtime) = package();
    let mut loader = PageLoader::new(package).unwrap();
    let old = engine_features::chunk_page_plan(runtime.engine()).unwrap();
    loader.select(&old).unwrap();
    loader.poll().unwrap();
    assert!(loader.status().in_flight > 0);
    let reserved = loader.status().reserved_decoded;
    loader.cancel();
    assert_eq!(loader.status().reserved_decoded, reserved);
    assert!(loader.delivery(&old).is_err());
    center(&mut runtime, 2);
    let next = engine_features::chunk_page_plan(runtime.engine()).unwrap();
    let bytes = delivery(&mut loader, &next).unwrap();
    assert!(loader.status().discarded > 0);
    assert!(runtime.chunk_page_candidate(&old, &bytes).is_err());
    assert!(runtime.chunk_page_candidate(&next, &bytes).is_ok());
    assert!(loader.status().resident_decoded <= 8 * 1024 * 1024);
}
#[test]
fn changed_disk_page_fails_without_mutating_runtime() {
    let (dir, package, runtime) = package();
    let plan = engine_features::chunk_page_plan(runtime.engine()).unwrap();
    let id = plan.terrain[0].assets.first().unwrap();
    std::fs::write(
        dir.path().join(format!("resources/player/assets/{id}")),
        b"corrupt",
    )
    .unwrap();
    let before = runtime.observation().unwrap();
    let mut loader = PageLoader::new(package).unwrap();
    assert!(delivery(&mut loader, &plan).is_err());
    assert_eq!(runtime.observation().unwrap(), before);
}
#[test]
fn oversized_delivery_is_rejected_before_starting_workers() {
    let (_dir, package, runtime) = package();
    let mut loader = PageLoader::new(package).unwrap();
    let plan = engine_features::chunk_page_plan(runtime.engine()).unwrap();
    let id = plan.terrain[0].assets.first().unwrap();
    loader.assets.get_mut(id).unwrap().bytes = 2 * 1024 * 1024 + 1;
    assert!(loader.select(&plan).is_err());
    assert_eq!(loader.status().started, 0);
}

#[test]
fn prepared_world_pages_keep_session_ticket_and_saved_authority() {
    use engine_runtime::session::{WorldBundle, WorldSession};
    let (_dir, package, _) = package();
    let mut loader = PageLoader::new(package).unwrap();
    let mut bundle: WorldBundle = serde_json::from_str(include_str!(
        "../../../../scripts/fixtures/resource-loading.json"
    ))
    .unwrap();
    let destination = "be000000-0000-4000-8000-000000000002";
    let transition = "be000000-0000-4000-8000-000000000005";
    bundle
        .scenes
        .get_mut(destination)
        .unwrap()
        .entities
        .extend(fixture::scene_and_assets().0.entities);
    let mut world = WorldSession::new(bundle, 1).unwrap();
    world
        .prepare_transition(transition, world.status().epoch)
        .unwrap();
    let ticket = world.status().pending.unwrap();
    let prepared = world.take_prepared(ticket.epoch).unwrap();
    let plan = engine_features::chunk_page_plan(prepared.simulation().engine()).unwrap();
    let bytes = delivery(&mut loader, &plan).unwrap();
    let stale = prepared.chunk_page_candidate(&plan, &bytes).unwrap();
    world.cancel(ticket.epoch).unwrap();
    assert!(world.activate(stale).is_err());
    world
        .prepare_transition(transition, world.status().epoch)
        .unwrap();
    let prepared = world
        .take_prepared(world.status().pending.unwrap().epoch)
        .unwrap();
    let plan = engine_features::chunk_page_plan(prepared.simulation().engine()).unwrap();
    let bytes = delivery(&mut loader, &plan).unwrap();
    world
        .activate(prepared.chunk_page_candidate(&plan, &bytes).unwrap())
        .unwrap();
    let mut runtime = PlayerRuntime::World(Box::new(world));
    let mut restored = runtime.restored(runtime.save().unwrap()).unwrap();
    for _ in 0..3 {
        runtime.step(InputState::default()).unwrap();
        restored.step(InputState::default()).unwrap();
        assert_eq!(
            runtime.observation().unwrap(),
            restored.observation().unwrap()
        );
    }
}
