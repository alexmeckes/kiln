//! Full-tick CPU costs at increasing body counts, with exact save continuation.
use engine_core::{EngineBuilder, InputState, Transform};
use engine_model::{EntityDef, Scene};
use engine_physics::{Collider, PhysicsPlugin, RigidBody};
use serde_json::json;
use std::{collections::BTreeMap, time::Instant};

fn scene(count: usize, kind: &str) -> Scene {
    Scene {
        schema_version: 1,
        id: "93000000-0000-4000-8000-000000000000".into(),
        label: "Body scaling fixture".into(),
        entities: (0..count)
            .map(|index| {
                let transform = Transform {
                    translation: [(index % 32) as f32 * 3., 0., (index / 32) as f32 * 3.],
                    ..Default::default()
                };
                let components = BTreeMap::from([
                    ("engine.transform3d@1".into(), json!(transform)),
                    (
                        "engine.rigid_body@1".into(),
                        json!(RigidBody {
                            kind: kind.into(),
                            gravity_scale: 0.,
                            ..Default::default()
                        }),
                    ),
                    (
                        "engine.collider@1".into(),
                        json!(Collider {
                            shape: "box".into(),
                            sensor: false
                        }),
                    ),
                ]);
                (
                    format!("94000000-0000-4000-8000-{index:012}"),
                    EntityDef {
                        label: format!("Body {index}"),
                        parent: None,
                        components,
                    },
                )
            })
            .collect(),
    }
}

fn main() -> Result<(), String> {
    let mut cases = Vec::new();
    for count in [64, 512, 2048] {
        for kind in ["fixed", "dynamic"] {
            let mut builder = EngineBuilder::new();
            builder.add_plugin(PhysicsPlugin)?;
            let mut engine = builder.build(scene(count, kind), 1)?;
            // Zero-gravity dynamic bodies settle into sleeping state.
            engine.advance(150, InputState::default())?;
            let before = engine.checkpoint()?;
            let mut times = Vec::new();
            for _ in 0..30 {
                let start = Instant::now();
                engine.step(InputState::default())?;
                times.push(start.elapsed().as_secs_f64() * 1000.);
            }
            let after = engine.checkpoint()?;
            engine.restore(before)?;
            engine.advance(30, InputState::default())?;
            if engine.checkpoint()? != after {
                return Err("Body scaling save continuation differs".into());
            }
            times.sort_by(f64::total_cmp);
            cases.push(json!({
                "bodies":count, "kind":kind, "samples":times.len(),
                "median_ms":times[times.len()/2], "p95_ms":times[times.len()*95/100],
                "checkpoint":after.checksum,
            }));
        }
    }
    println!(
        "{}",
        json!({"scope":"Complete fixed-tick CPU with validation, no GPU or startup", "cases":cases})
    );
    Ok(())
}
