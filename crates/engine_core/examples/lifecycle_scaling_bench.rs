//! Bounded command-only lifecycle scaling, with complete saved-state evidence.
use engine_core::{Engine, EngineBuilder, EntityBatch, Transform};
use engine_model::{EntityDef, Scene};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
    time::Instant,
};

fn id(index: usize) -> String {
    format!("e7000000-0000-4000-8000-{index:012}")
}
fn definition(parent: Option<String>) -> EntityDef {
    EntityDef {
        label: "Lifecycle scaling entity".into(),
        parent,
        components: BTreeMap::from([("engine.transform3d@1".into(), json!(Transform::default()))]),
    }
}
fn scene(count: usize, topology: &str) -> Scene {
    Scene {
        schema_version: 1,
        id: "e7000000-0000-4000-9000-000000000000".into(),
        label: "Lifecycle command scaling".into(),
        entities: (0..count)
            .map(|index| {
                // The deep root has the highest UUID: the former repeated scan
                // discovers only one additional descendant per complete pass.
                let parent = match topology {
                    "chain" => (index + 1 < count).then(|| id(index + 1)),
                    "broad" => (index + 1 < count).then(|| id(count - 1)),
                    _ => None,
                };
                (id(index), definition(parent))
            })
            .collect(),
    }
}
fn builder() -> Result<EngineBuilder, String> {
    let mut builder = EngineBuilder::new();
    builder.set_application_identity(&engine_core::canonical_hash(&"lifecycle-scaling-v1")?)?;
    Ok(builder)
}
fn measure(engine: &Engine, operation: &str, count: usize) -> Result<(Value, Value), String> {
    let additions: BTreeMap<_, _> = (count..count + 32)
        .map(|index| (id(index), definition(None)))
        .collect();
    let mut times = Vec::new();
    let mut expected = None;
    for sample in 0..9 {
        let mut elapsed = 0.;
        let candidate = engine.edited_candidate(|world| {
            let started = Instant::now();
            match operation {
                "despawn" => {
                    world.despawn(&id(count - 1))?;
                }
                "batch_despawn" => {
                    world.apply_entity_batch(EntityBatch {
                        despawn: BTreeSet::from([id(count - 1)]),
                        ..Default::default()
                    })?;
                }
                "despawn_leaf" => {
                    world.despawn(&id(0))?;
                }
                "spawn_batch" => world.spawn_batch(additions.clone())?,
                "spawn_single" => {
                    for (id, definition) in additions.clone() {
                        world.spawn(&id, definition)?;
                    }
                }
                "empty_batch" => world.spawn_batch(BTreeMap::new())?,
                _ => unreachable!(),
            }
            elapsed = started.elapsed().as_secs_f64() * 1000.;
            Ok(())
        })?;
        let checkpoint = candidate.checkpoint()?;
        if let Some(original) = &expected {
            if original != &checkpoint {
                return Err(
                    "Repeated lifecycle commands produced different complete checkpoints".into(),
                );
            }
        } else {
            expected = Some(checkpoint);
        }
        if sample >= 2 {
            times.push(elapsed);
        }
    }
    let checkpoint = expected.unwrap();
    if engine
        .restored_candidate(checkpoint.clone())?
        .checkpoint()?
        != checkpoint
    {
        return Err("Lifecycle saved continuation differs".into());
    }
    if operation == "empty_batch" && checkpoint != engine.checkpoint()? {
        return Err("Empty batch changed authoritative state".into());
    }
    times.sort_by(f64::total_cmp);
    Ok((
        json!({"command":operation,"median_ms":times[times.len()/2],"p95_ms":times[times.len()-1],
        "samples_ms":times,"checkpoint":checkpoint.checksum,"restore_exact":true}),
        json!(checkpoint),
    ))
}
fn main() -> Result<(), String> {
    let args: Vec<_> = std::env::args().collect();
    if args.len() < 3 || args[1] != "--output" {
        return Err("Use --output NEW_DIRECTORY [--reverse]".into());
    }
    let output = Path::new(&args[2]);
    fs::create_dir(output).map_err(|e| e.to_string())?;
    let mut workloads = Vec::new();
    for count in [64, 512, 2048] {
        for topology in ["flat", "broad", "chain"] {
            workloads.push((count, topology, "despawn"));
            workloads.push((count, topology, "batch_despawn"));
            workloads.push((count, topology, "despawn_leaf"));
        }
        for command in ["empty_batch", "spawn_batch", "spawn_single"] {
            workloads.push((count, "flat", command));
        }
    }
    if args.iter().any(|arg| arg == "--atomic-only") {
        workloads.retain(|(_, _, operation)| *operation == "batch_despawn");
    }
    if args.iter().any(|arg| arg == "--comparison-only") {
        workloads.retain(|(_, _, operation)| *operation != "despawn_leaf");
    }
    if args.iter().any(|arg| arg == "--reverse") {
        workloads.reverse();
    }
    let mut cases = BTreeMap::new();
    for (count, topology, command) in workloads {
        let engine = builder()?.build(scene(count, topology), 17)?;
        let (report, checkpoint) = measure(&engine, command, count)?;
        let name = format!("{count}-{topology}-{command}");
        fs::write(
            output.join(format!("{name}.state.json")),
            serde_json::to_vec(&checkpoint).unwrap(),
        )
        .map_err(|e| e.to_string())?;
        cases.insert(name, report);
    }
    let report = json!({"scope":"Dev-profile CPU lifecycle commands only; candidate restore/admission, checkpoint serialization and GPU excluded from timing. Two warmups and seven samples per case. Every complete checkpoint repeats exactly and restores. Single/batch spawn intentionally have different generation histories.","cases":cases});
    fs::write(
        output.join("report.json"),
        serde_json::to_vec_pretty(&report).unwrap(),
    )
    .map_err(|e| e.to_string())?;
    println!("{report}");
    Ok(())
}
