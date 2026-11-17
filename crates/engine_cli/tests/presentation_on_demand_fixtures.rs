//! CONT-5: dirty-row presentation publishes the bytes of the full per-tick build. Every
//! bundled scene under `examples/` gives identical snapshots (including `entities`) under
//! `PresentationMode::DirtyRows` and `PerTick` after every frame of three pacings, and
//! `engine profile` accepts the `presentation` field.
use engine_cli::{profile::ProfileRequest, project::Project};
use engine_core::{Engine, InputState, PresentationMode};
use engine_runtime::Simulation;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::Path;

const TICKS: usize = 600;

/// Seeded inputs over the scene's registered actions (as the PX-18b fixtures test).
fn inputs(catalog: &Value, seed: u64) -> Vec<InputState> {
    let actions: Vec<(String, f32)> = catalog["actions"]
        .as_object()
        .map(|actions| {
            actions
                .iter()
                .map(|(name, d)| (name.clone(), d["maximum"].as_f64().unwrap_or(1.) as f32))
                .collect()
        })
        .unwrap_or_default();
    let mut state = seed;
    (0..TICKS)
        .map(|_| {
            let mut pressed = BTreeMap::new();
            for (name, maximum) in &actions {
                state = state
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407);
                if (state >> 33).is_multiple_of(6) {
                    pressed.insert(name.clone(), *maximum);
                }
            }
            InputState {
                actions: pressed,
                messages: Vec::new(),
            }
        })
        .collect()
}

/// Ticks per drawn frame: one per frame, three per frame, and a seeded 0..=8 (including
/// frames that run no tick).
fn pacing(kind: usize) -> Vec<usize> {
    let mut state = 0x00c0_47e5_u64;
    let mut frames = Vec::new();
    let mut total = 0;
    while total < TICKS {
        let ticks = match kind {
            0 => 1,
            1 => 3,
            _ => {
                state = state
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407);
                ((state >> 33) % 9) as usize
            }
        };
        let ticks = ticks.min(TICKS - total);
        frames.push(ticks);
        total += ticks;
    }
    frames
}

fn engine(text: &str, mode: PresentationMode) -> Simulation {
    let mut simulation = Simulation::from_json(text, 17, false).unwrap();
    simulation.engine_mut().set_presentation_mode(mode);
    simulation
}

#[test]
fn bundled_scenes_hash_identical_under_pacing() {
    let examples = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples");
    let mut scenes: Vec<_> = std::fs::read_dir(&examples)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.to_string_lossy().ends_with(".scene.json"))
        .collect();
    scenes.sort();
    assert!(scenes.len() >= 10, "{scenes:?}");
    for path in scenes {
        let text = std::fs::read_to_string(&path).unwrap();
        for kind in 0..3 {
            let mut dirty = engine(&text, PresentationMode::DirtyRows);
            let mut per_tick = engine(&text, PresentationMode::PerTick);
            let tape = inputs(&dirty.engine().catalog(), 17);
            let (dirty, per_tick): (&mut Engine, &mut Engine) =
                (dirty.engine_mut(), per_tick.engine_mut());
            let mut next = tape.into_iter();
            let mut dirty_rows = 0;
            for ticks in pacing(kind) {
                for input in next.by_ref().take(ticks) {
                    let left = dirty.step(input.clone());
                    assert_eq!(left, per_tick.step(input), "{}", path.display());
                    assert!(left.is_ok(), "{} faults", path.display());
                    dirty_rows += dirty.presentation_receipt().dirty_rows_last_step;
                }
                // What a host draws this frame.
                assert_eq!(
                    dirty.snapshot().unwrap(),
                    per_tick.snapshot().unwrap(),
                    "{} pacing {kind} at tick {}",
                    path.display(),
                    dirty.tick()
                );
            }
            assert_eq!(dirty.tick(), TICKS as u64, "{}", path.display());
            if kind == 0 {
                let rows = dirty.presentation_ref().len().max(1);
                eprintln!(
                    "{}: {rows} rows, mean dirty rows per step {:.1}",
                    path.file_name().unwrap().to_string_lossy(),
                    dirty_rows as f64 / TICKS as f64
                );
            }
        }
    }
}

#[test]
fn profile_request_presentation_field() {
    let directory = tempfile::tempdir().unwrap();
    let project = Project::open(directory.path()).unwrap();
    project.create_scene("test.scene.json", "empty").unwrap();
    let request = |presentation: Option<Value>| {
        let mut request = json!({"scenario":{"path":"test.scene.json","ticks":30,"seed":17,"assertions":[{"path":"/tick","op":"eq","value":30}]},"runs":1,"warmup_runs":0,"max_samples":0});
        if let Some(presentation) = presentation {
            request["presentation"] = presentation;
        }
        serde_json::from_value::<ProfileRequest>(request)
    };
    let default = request(None).unwrap();
    assert_eq!(default.presentation, PresentationMode::DirtyRows);
    // An explicit default serializes exactly like today's request (same request digest).
    assert_eq!(
        serde_json::to_value(request(Some(json!("dirty_rows"))).unwrap()).unwrap(),
        serde_json::to_value(&default).unwrap()
    );
    assert!(request(Some(json!("per_frame"))).is_err());
    let per_tick = project
        .profile(request(Some(json!("per_tick"))).unwrap())
        .unwrap();
    assert_eq!(per_tick["passed"], true, "{per_tick}");
    assert_eq!(per_tick["validation"]["exact_snapshot_replay"], true);
    assert_eq!(per_tick["presentation"]["mode"], "per_tick");
    assert_eq!(per_tick["presentation"]["full_pass_steps"], 30);
    let dirty = project.profile(default).unwrap();
    assert_eq!(dirty["presentation"]["mode"], "dirty_rows");
    assert_eq!(dirty["reference"], per_tick["reference"]);
}
