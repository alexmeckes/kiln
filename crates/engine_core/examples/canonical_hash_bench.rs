//! Alternating allocation samples against a frozen oracle, or --scene-digest
//! for a mixed 256-actor replay digest checked against a complete snapshot.
#[path = "support/allocation_counter.rs"]
mod allocation_counter;
#[path = "support/canonical_hash_oracle.rs"]
mod oracle;
use engine_core::{Engine, EngineBuilder, Sprite, Transform};
use engine_model::{BODY, EntityDef, SHAPE, Scene, TRANSFORM};
use serde_json::{Value, json};
use std::{collections::BTreeMap, hint::black_box, time::Instant};
#[global_allocator]
static ALLOCATOR: allocation_counter::CountingAllocator = allocation_counter::CountingAllocator;

fn scene_sample(engine: &Engine, phase: &str) -> Value {
    let snapshot = engine.snapshot().unwrap();
    let expected = snapshot.state_hash;
    let actors = snapshot.scene.entities.len();
    assert_eq!(engine.state_hash().unwrap(), expected);
    let (hash, calls, bytes) = allocation_counter::measure(|| engine.state_hash());
    let hash = hash.unwrap();
    assert_eq!(hash, expected, "Snapshot mismatch during {phase}");
    // Disallow per-actor allocation or buffering an entire scene. Keep
    // generous room for variation in fixed scratch storage across hosts.
    assert!(calls < actors, "{phase}: {calls} calls for {actors} actors");
    assert!(
        bytes < actors * 128,
        "{phase}: {bytes} bytes for {actors} actors"
    );
    json!({"phase":phase,"tick":engine.tick(),"hash":hash,"calls":calls,"bytes":bytes})
}

fn scene_digest() -> Value {
    const ACTORS: usize = 256;
    let id = |index: usize| format!("c0110000-0000-4000-8000-{index:012x}");
    let mut scene = Scene {
        schema_version: 1,
        id: id(ACTORS),
        label: "Core digest fixture".into(),
        entities: BTreeMap::new(),
    };
    for index in 0..ACTORS {
        let transform = Transform {
            translation: [(index % 16) as f32, (index / 16) as f32, 0.1],
            ..Default::default()
        };
        let mut components = BTreeMap::from([(TRANSFORM.into(), json!(transform))]);
        // Bodies require shapes. Sprites cannot share a shape's entity.
        if index.is_multiple_of(2) {
            components.insert(SHAPE.into(), json!({"kind":"box","color":[0.1,0.5,0.8]}));
            components.insert(BODY.into(), json!({"kind":"dynamic","solid":true}));
        } else {
            // Only the content ID participates in the digest. No asset is loaded.
            components.insert(
                "engine.sprite@1".into(),
                json!({"texture":"a".repeat(64),"layer":index as i32 - 128}),
            );
        }
        scene.entities.insert(
            id(index),
            EntityDef {
                label: format!("Actor {index}"),
                parent: None,
                components,
            },
        );
    }
    let original = EngineBuilder::new().build(scene, 17).unwrap();
    let initial = scene_sample(&original, "initial");
    let mut edited = original
        .edited_candidate(|world| {
            world.get_mut::<Transform>(&id(0)).unwrap().translation[0] = 0.25;
            world.get_mut::<Sprite>(&id(1)).unwrap().flip_x = true;
            Ok(())
        })
        .unwrap();
    let changed = scene_sample(&edited, "edited");
    assert_eq!(original.tick(), edited.tick());
    assert_ne!(initial["hash"], changed["hash"]);
    edited.step(Default::default()).unwrap();
    let stepped = scene_sample(&edited, "stepped");
    json!({
        "passed":true, "entity_count":ACTORS, "shape_bodies":ACTORS / 2, "sprites":ACTORS / 2,
        "rows":[initial,changed,stepped],
        "scope":"Warmed core state_hash only. Calls and requested bytes include reallocations."
    })
}

fn main() {
    match std::env::args().skip(1).collect::<Vec<_>>().as_slice() {
        [] => (),
        [flag] if flag == "--scene-digest" => {
            println!("{}", scene_digest());
            return;
        }
        _ => panic!("Usage: canonical_hash_bench [--scene-digest]"),
    }
    let mut cases = Vec::new();
    for (name, value) in [
        ("empty", json!({})),
        ("scalar", json!(42)),
        ("small", oracle::nested_objects(1, false)),
        ("nested", oracle::nested_objects(64, false)),
        ("reverse", oracle::nested_objects(64, true)),
    ] {
        let expected = oracle::reference(&value).unwrap();
        assert_eq!(engine_core::canonical_hash(&value).unwrap(), expected);
        let mut samples = Vec::new();
        for pair in 0..8 {
            let mut baseline_allocations = None;
            let mut candidate_allocations = None;
            for candidate in if pair % 2 == 0 {
                [false, true]
            } else {
                [true, false]
            } {
                let hash = || {
                    if candidate {
                        engine_core::canonical_hash(black_box(&value))
                    } else {
                        oracle::reference(black_box(&value))
                    }
                };
                for _ in 0..5 {
                    assert_eq!(hash().unwrap(), expected);
                }
                let mut times = Vec::new();
                for _ in 0..20 {
                    let started = Instant::now();
                    let result = hash().unwrap();
                    times.push(started.elapsed().as_secs_f64() * 1000.);
                    assert_eq!(result, expected);
                }
                let (result, calls, bytes) = allocation_counter::measure(hash);
                assert_eq!(result.unwrap(), expected);
                if candidate {
                    candidate_allocations = Some((calls, bytes));
                } else {
                    baseline_allocations = Some((calls, bytes));
                }
                samples.push(json!({"pair":pair,"candidate":candidate,"calls":calls,"bytes":bytes,"elapsed_ms":times}));
            }
            let (before_calls, before_bytes) = baseline_allocations.unwrap();
            let (after_calls, after_bytes) = candidate_allocations.unwrap();
            assert!(
                after_calls <= before_calls && after_bytes <= before_bytes,
                "Allocation regression in {name}"
            );
            if matches!(name, "small" | "nested" | "reverse") {
                assert!(
                    after_bytes < before_bytes,
                    "No allocation reduction in {name}"
                );
            }
        }
        cases.push(json!({"name":name,"digest":expected,"samples":samples}));
    }
    println!(
        "{}",
        json!({"passed":true,"cases":cases,"scope":"Semantic hash only; separate timing/allocation samples. Requested allocations are not live memory; no FPS claim."})
    );
}
