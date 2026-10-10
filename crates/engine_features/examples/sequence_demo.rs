#[path = "support/sequence.rs"]
mod fixture;
#[path = "support/sequence_trails.rs"]
mod sequence_trails;
use engine_features::sequence::*;
use serde_json::{Value, json};

fn run() -> Result<Value, String> {
    let scene = fixture::scene();
    let mut engine = fixture::builder()?.build(scene.clone(), 43)?;
    let mut frames = vec![engine.snapshot()?];
    for _ in 0..17 {
        engine.step(fixture::input())?;
        frames.push(engine.snapshot()?);
    }
    let checkpoint = engine.checkpoint()?;
    engine.advance(19, fixture::input())?;
    let continued = engine.snapshot()?;
    engine.restore(checkpoint.clone())?;
    engine.advance(19, fixture::input())?;
    if engine.snapshot()? != continued {
        return Err("Sequence checkpoint continuation diverged".into());
    }
    engine = engine.edited_candidate(|world| pause_sequence(world, fixture::OWNER))?;
    let paused_checkpoint = engine.checkpoint()?;
    engine.advance(3, fixture::input())?;
    let paused = engine.snapshot()?;
    engine.restore(paused_checkpoint.clone())?;
    engine.advance(3, fixture::input())?;
    if engine.snapshot()? != paused {
        return Err("Paused sequence continuation diverged".into());
    }
    engine = engine.edited_candidate(|world| {
        seek_sequence(world, fixture::OWNER, 2, SequenceSeekCues::Suppress)?;
        set_sequence_weight(world, fixture::OWNER, 0.375)
    })?;
    let scrubbed = engine.snapshot()?;
    engine = engine.edited_candidate(|world| {
        seek_sequence(world, fixture::OWNER, 6, SequenceSeekCues::DeliverForward)
    })?;
    let delivered = engine.snapshot()?;
    engine = engine
        .edited_candidate(|world| play_sequence_section(world, fixture::OWNER, Some("exit")))?;
    engine.advance(9, fixture::input())?;
    let section = engine.snapshot()?;
    engine = engine.edited_candidate(|world| {
        skip_sequence(world, fixture::OWNER, SequenceSeekCues::Suppress)
    })?;
    let skipped = engine.snapshot()?;
    let source_before = serde_json::to_value(&scene).map_err(|e| e.to_string())?;
    let preview = engine_features::sequence_preview::preview_sequence(
        fixture::builder()?,
        scene.clone(),
        fixture::OWNER,
        7,
        43,
    )?;
    if serde_json::to_value(&scene).map_err(|e| e.to_string())? != source_before {
        return Err("Preview mutated source".into());
    }
    Ok(json!({
        "catalog":engine.catalog(), "frames":frames, "checkpoint":checkpoint,
        "continued":continued, "paused_checkpoint":paused_checkpoint, "paused":paused,
        "scrubbed":scrubbed,"delivered":delivered,"section":section,"skipped":skipped,
        "preview":preview.snapshot()?, "checkpoint_roundtrip":true,
        "trails":sequence_trails::report()?
    }))
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_sequence_demo() -> String {
    match run() {
        Ok(result) => json!({"ok":true,"result":result}).to_string(),
        Err(error) => json!({"ok":false,"error":error}).to_string(),
    }
}

fn main() {
    println!("{}", run_sequence_demo());
}
