//! Headless host traversal and save-continuation evidence using the real page pool.
#[path = "support/native_pages.rs"]
mod fixture;
use engine_core::{InputState, Terrain};
use engine_desktop::{
    native::{PageLoader, PlayerRuntime},
    verify_native_package,
};
use serde_json::{Value, json};
use std::{
    path::Path,
    time::{Duration, Instant},
};
fn admit(loader: &mut PageLoader, runtime: &mut PlayerRuntime) -> Result<(), String> {
    if !engine_features::needs_chunk_pages(runtime.engine().world())? {
        return Ok(());
    }
    let plan = engine_features::chunk_page_plan(runtime.engine())?;
    loader.select(&plan)?;
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        loader.poll()?;
        if let Some(pages) = loader.delivery(&plan)? {
            *runtime = runtime.chunk_page_candidate(&plan, &pages)?;
            loader.cancel();
            return Ok(());
        }
        if Instant::now() > deadline {
            return Err("Page delivery timed out".into());
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}
fn record(label: &str, runtime: &PlayerRuntime, records: &mut Vec<Value>) -> Result<(), String> {
    let save = runtime.save()?;
    let mut continuation = runtime.restored(save.clone())?;
    for _ in 0..8 {
        continuation.step(InputState::default())?;
    }
    records.push(json!({"label":label,"save":save,"state":runtime.observation()?,"after":continuation.observation()?,"steps":8}));
    Ok(())
}
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let output = std::env::args()
        .nth(1)
        .ok_or("Expected fresh fixture output")?;
    let root = Path::new(&output);
    std::fs::create_dir_all(root)?;
    let resources = root.join("resources");
    fixture::write_package(&resources)?;
    let package =
        verify_native_package(&resources.join("desktop.json"), &resources.join("player"))?;
    let mut runtime = PlayerRuntime::from_package(&package)?;
    let mut loader = PageLoader::new(package)?;
    admit(&mut loader, &mut runtime)?;
    let mut records = vec![];
    record("initial", &runtime, &mut records)?;
    let first = engine_features::terrain::stream::terrain_chunk_id(fixture::TERRAIN, [0, 0])?;
    let PlayerRuntime::Scene(s) = &mut runtime else {
        unreachable!()
    };
    *s.engine_mut() = s.engine().edited_candidate(|w| {
        let hash = w.get::<Terrain>(&first).unwrap().0.source_hash()?;
        engine_features::terrain::deform(
            w,
            &first,
            &hash,
            &[engine_model::TerrainBrush::Raise {
                center: [0., 0.],
                radius: 1.,
                delta: 2.,
            }],
        )?;
        Ok(())
    })?;
    let edited = runtime
        .engine()
        .world()
        .get::<Terrain>(&first)
        .unwrap()
        .clone();
    record("edited", &runtime, &mut records)?;
    for x in [2, 0, 2, 0] {
        let PlayerRuntime::Scene(s) = &mut runtime else {
            unreachable!()
        };
        *s.engine_mut() = s.engine().edited_candidate(|w| {
            engine_features::request_chunk_center(w, fixture::TILES, [x, 0])?;
            engine_features::terrain::stream::request_center(w, fixture::TERRAIN, [x, 0])
        })?;
        // Restore while the requested center is pending, before its bytes arrive.
        runtime = runtime.restored(runtime.save()?)?;
        admit(&mut loader, &mut runtime)?;
        runtime.step(InputState::default())?;
        if x == 0 {
            assert_eq!(
                runtime.engine().world().get::<Terrain>(&first),
                Some(&edited)
            );
        } else {
            assert!(!runtime.engine().world().contains(&first));
        }
        record(&format!("center-{x}"), &runtime, &mut records)?;
    }
    let report = json!({"passed":true,"scope":"Headless native page-worker delivery, physics reconciliation, repeated eviction, saved edits and eight-step continuation; no native device claim","records":records,"loading":loader.status()});
    std::fs::write(
        root.join("native.json"),
        serde_json::to_vec_pretty(&report)?,
    )?;
    println!("{}", json!({"passed":true,"records":records.len()}));
    Ok(())
}
