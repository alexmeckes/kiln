//! Repeatable full-tick CPU measurement using the existing navigation fixture.
#[path = "support/navigation_demo.rs"]
#[allow(dead_code)]
mod fixture;
use engine_core::{InputState, Transform};
use engine_features::{NAVIGATION_MESH, NavigationClearance, NavigationRegion};
use std::time::Instant;

fn main() -> Result<(), String> {
    let mut results = Vec::new();
    for count in [1, 16] {
        let mut scene = fixture::scene(false, false, fixture::GOAL);
        let actor = scene.entities.remove(fixture::ACTOR).unwrap();
        for i in 0..count {
            let mut entity = actor.clone();
            let mut pose: Transform =
                serde_json::from_value(entity.components["engine.transform3d@1"].clone())
                    .map_err(|e| e.to_string())?;
            pose.translation = [-4.5 + (i % 4) as f32 * 0.9, 1., -1.8 + (i / 4) as f32 * 0.9];
            entity
                .components
                .insert("engine.transform3d@1".into(), serde_json::json!(pose));
            let id = if i == 0 {
                fixture::ACTOR.into()
            } else {
                format!("95000000-0000-4000-8000-{i:012}")
            };
            scene.entities.insert(id, entity);
        }
        let mut mesh = fixture::mesh();
        // Unconnected islands increase admitted geometry without changing the
        // actors' route. This isolates shared-mesh overhead from route length.
        for i in 0..124 {
            let x = 20. + i as f32 * 3.;
            mesh.regions.insert(
                format!("96000000-0000-4000-8000-{i:012}"),
                NavigationRegion {
                    vertices: vec![[x, 0., 0.], [x, 0., 2.], [x + 2., 0., 2.], [x + 2., 0., 0.]],
                    clearance: NavigationClearance {
                        radius: 0.5,
                        height: 2.,
                    },
                },
            );
        }
        scene
            .entities
            .get_mut(fixture::MESH)
            .unwrap()
            .components
            .insert(NAVIGATION_MESH.into(), serde_json::json!(mesh));
        let mut engine = fixture::builder()?.build(scene, 53)?;
        engine.advance(5, InputState::default())?;
        let saved = engine.checkpoint()?;
        let mut times = Vec::new();
        for _ in 0..60 {
            let start = Instant::now();
            engine.step(InputState::default())?;
            times.push(start.elapsed().as_secs_f64() * 1000.);
        }
        let final_state = engine.checkpoint()?;
        engine.restore(saved)?;
        engine.advance(60, InputState::default())?;
        if engine.checkpoint()? != final_state {
            return Err("Navigation benchmark save continuation differs".into());
        }
        times.sort_by(f64::total_cmp);
        results.push(serde_json::json!({
            "agents":count, "regions":128, "samples":times.len(),
            "median_ms":times[times.len()/2], "p95_ms":times[times.len()*95/100],
            "checkpoint":final_state.checksum
        }));
    }
    println!(
        "{}",
        serde_json::json!({
            "scope":"Full fixed-tick CPU, including validation and physics; no GPU or startup timing",
            "cases": results
        })
    );
    Ok(())
}
