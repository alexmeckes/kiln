#![allow(dead_code)]
#[path = "chunked_tiles_source.rs"]
mod source;
use engine_core::{Engine, InputState};
use engine_features::*;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
pub use source::{OWNER, builder, scene};
use std::collections::BTreeMap;
pub fn fixture() -> (ChunkedLevelMap, BTreeMap<String, String>) {
    let mut source = source::source();
    source.chunks.clear();
    let mut pages = BTreeMap::new();
    for x in -2..=5 {
        // Whitespace is part of immutable content identity, retained in saves.
        let text = format!(
            "{}{}",
            json!({"format":"engine-tile-chunk","version":1,"size":[2,2],"cells":["ground","ground","ground","ground"]}),
            " ".repeat((x + 3) as usize)
        );
        let hash = format!("{:x}", Sha256::digest(text.as_bytes()));
        source.chunk_assets.insert(format!("{x},0"), hash.clone());
        pages.insert(hash, text);
    }
    (source, pages)
}
pub fn admit(engine: &Engine, pages: &BTreeMap<String, String>) -> Result<Engine, String> {
    let plan = chunk_page_plan(engine)?;
    // A plan guards the entire observed world, including unrelated components.
    assert_eq!(plan.world_state_hash, engine.snapshot()?.state_hash);
    let selected = plan
        .owners
        .iter()
        .flat_map(|p| p.assets.iter())
        .map(|id| (id.clone(), pages[id].clone()))
        .collect();
    prepare_chunk_pages(engine, &plan, &selected)
}
pub fn run() -> Result<Value, String> {
    let (source, pages) = fixture();
    let mut engine = builder().build(scene(source), 41)?;
    let initial = engine.checkpoint()?;
    assert!(needs_chunk_pages(engine.world())?);
    engine = admit(&engine, &pages)?;
    let loaded = engine.checkpoint()?;
    assert_eq!(
        engine
            .world()
            .get::<ChunkStreamState>(OWNER)
            .unwrap()
            .pages
            .len(),
        3
    );
    assert_eq!(engine.world().query::<LevelChunk>().len(), 1);
    let mut restored = engine.restored_candidate(serde_json::from_value(json!(loaded)).unwrap())?;
    let mut frames = vec![];
    for center in [[1, 0], [3, 0], [5, 0], [-2, 0], [0, 0]] {
        for current in [&mut engine, &mut restored] {
            *current = current.edited_candidate(|w| request_chunk_center(w, OWNER, center))?;
            if needs_chunk_pages(current.world())? {
                *current = admit(current, &pages)?;
            }
            current.step(InputState::default())?;
        }
        assert_eq!(engine.checkpoint()?, restored.checkpoint()?);
        frames.push(engine.checkpoint()?);
    }
    Ok(json!({"initial":initial,"loaded":loaded,"frames":frames,"final":engine.checkpoint()?}))
}
