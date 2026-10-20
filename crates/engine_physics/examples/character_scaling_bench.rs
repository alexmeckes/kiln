//! Full CPU ticks at two character/body scales; no game rules or GPU.
use engine_core::{EngineBuilder, InputState, Transform};
use engine_model::{EntityDef, Scene};
use engine_physics::{CharacterController, CharacterMotor, Collider, PhysicsPlugin, RigidBody};
use serde_json::json;
use std::{collections::BTreeMap, time::Instant};

fn scene(characters: usize, bodies: usize) -> Scene {
    let entities = (0..bodies)
        .map(|i| {
            let character = i > 0 && i <= characters;
            let (position, scale) = if i == 0 {
                ([0., -0.5, 0.], [100., 1., 100.])
            } else if character {
                (
                    [
                        ((i - 1) % 8) as f32 * 2. - 7.,
                        1.,
                        ((i - 1) / 8) as f32 * 2. - 7.,
                    ],
                    [0.8, 1.8, 0.8],
                )
            } else {
                (
                    [100. + (i % 32) as f32 * 3., 0., (i / 32) as f32 * 3.],
                    [1.; 3],
                )
            };
            let mut components = BTreeMap::from([
                (
                    "engine.transform3d@1".into(),
                    json!(Transform {
                        translation: position,
                        scale,
                        ..Default::default()
                    }),
                ),
                (
                    "engine.rigid_body@1".into(),
                    json!(RigidBody {
                        kind: if character { "kinematic" } else { "fixed" }.into(),
                        ..Default::default()
                    }),
                ),
                (
                    "engine.collider@1".into(),
                    json!(Collider {
                        shape: if character { "capsule" } else { "box" }.into(),
                        sensor: false
                    }),
                ),
            ]);
            if character {
                components.insert(
                    "engine.character_controller@1".into(),
                    json!(CharacterController::default()),
                );
                components.insert(
                    "engine.character_motor@1".into(),
                    json!(CharacterMotor {
                        desired_velocity: [1., 0.],
                        ..Default::default()
                    }),
                );
            }
            (
                format!("97000000-0000-4000-8000-{i:012}"),
                EntityDef {
                    label: format!("Body {i}"),
                    parent: None,
                    components,
                },
            )
        })
        .collect();
    Scene {
        schema_version: 1,
        id: "97000000-0000-4000-9000-000000000000".into(),
        label: "Character scaling fixture".into(),
        entities,
    }
}
fn main() -> Result<(), String> {
    let mut cases = Vec::new();
    for (characters, bodies) in [(1, 128), (1, 2048), (64, 128), (64, 2048)] {
        let mut builder = EngineBuilder::new();
        builder.add_plugin(PhysicsPlugin)?;
        let mut run = builder.build(scene(characters, bodies), 1)?;
        run.advance(30, InputState::default())?;
        let saved = run.checkpoint()?;
        let mut times = Vec::new();
        for _ in 0..30 {
            let start = Instant::now();
            run.step(InputState::default())?;
            times.push(start.elapsed().as_secs_f64() * 1000.);
        }
        let final_state = run.checkpoint()?;
        run.restore(saved)?;
        run.advance(30, InputState::default())?;
        if run.checkpoint()? != final_state {
            return Err("Character save continuation differs".into());
        }
        times.sort_by(f64::total_cmp);
        cases.push(json!({"characters":characters,"bodies":bodies,"samples":30,"median_ms":times[15],"p95_ms":times[28],"checkpoint":final_state.checksum}));
    }
    println!(
        "{}",
        json!({"scope":"Complete fixed-tick CPU including validation and swept character movement; no GPU or startup","cases":cases})
    );
    Ok(())
}
