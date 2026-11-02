#[path = "support/trails_browser.rs"]
mod browser_live;
#[path = "support/trails.rs"]
mod demo;
#[path = "support/sequence_trails.rs"]
mod sequence_trails;
use engine_core::InputState;
use engine_features::*;
use serde_json::{Value, json};

fn run() -> Result<Value, String> {
    let mut cases = Vec::new();
    for space in [TrailSpace::World, TrailSpace::Local] {
        let scene = demo::scene(TrailEmitter {
            space,
            soft_distance: 0.8,
            autoplay: true,
            capacity: 8,
            lifetime_ticks: 20,
            sample_interval_ticks: 2,
            ..Default::default()
        });
        let mut run = demo::builder()?.build(scene, 17)?;
        let mut frames = Vec::new();
        for actions in [
            vec!["move"],
            vec!["move"],
            vec!["move", "owner"],
            vec!["pause", "move"],
            vec!["move"],
            vec!["play", "move"],
            vec!["break", "move"],
            vec!["teleport"],
            vec!["stop", "move"],
            vec!["play", "move"],
        ] {
            run.step(demo::input(&actions))?;
            frames.push(json!({"snapshot":run.snapshot()?,"strips":extract_trails(run.world())?,"inspection":inspect_trails(run.world())?}));
        }
        let checkpoint = run.checkpoint()?;
        let before = run.snapshot()?;
        for _ in 0..3 {
            extract_trails(run.world())?;
            inspect_trails(run.world())?;
            trail_texture_ids(run.world());
        }
        if run.snapshot()? != before {
            return Err("Trail observation changed simulation".into());
        }
        run.advance(25, demo::input(&["move"]))?;
        let after = run.checkpoint()?;
        let strips = extract_trails(run.world())?;
        run.restore(checkpoint.clone())?;
        run.advance(25, demo::input(&["move"]))?;
        if run.checkpoint()? != after || extract_trails(run.world())? != strips {
            return Err("Trail saved continuation changed".into());
        }
        cases.push(json!({"space":space,"frames":frames,"checkpoint":checkpoint,"after":after,"strips":strips}));
    }
    let scene = demo::scene(TrailEmitter {
        dimension: TrailDimension::Xy,
        lifetime_ticks: 120,
        min_distance: 0.,
        width: vec![
            TrailWidthKey {
                time: 0.,
                value: 0.6,
            },
            TrailWidthKey {
                time: 1.,
                value: 0.05,
            },
        ],
        color: vec![
            TrailColorKey {
                time: 0.,
                value: [0.1, 0.6, 1., 1.],
            },
            TrailColorKey {
                time: 1.,
                value: [1., 0.1, 0.3, 0.3],
            },
        ],
        ..Default::default()
    });
    let request = TrailPreviewRequest {
        ticks: 60,
        motion: Some(TrailPreviewMotion {
            keys: vec![
                TrailPreviewKey {
                    tick: 0,
                    local_translation: [-4., -1., 0.],
                },
                TrailPreviewKey {
                    tick: 15,
                    local_translation: [-2., 1., 0.],
                },
                TrailPreviewKey {
                    tick: 30,
                    local_translation: [0., 0., 0.],
                },
                TrailPreviewKey {
                    tick: 45,
                    local_translation: [2., -1., 0.],
                },
                TrailPreviewKey {
                    tick: 60,
                    local_translation: [4., 1., 0.],
                },
            ],
        }),
        break_ticks: vec![35],
    };
    let preview = preview_trails(&scene, demo::EMITTER, &request)?;
    let mut runtime = build_trail_preview(&scene, demo::EMITTER, &request)?;
    runtime.engine.advance(27, InputState::default())?;
    let preview_checkpoint = runtime.engine.checkpoint()?;
    runtime.engine.advance(33, InputState::default())?;
    let preview_after = runtime.engine.checkpoint()?;
    runtime.engine.restore(preview_checkpoint.clone())?;
    runtime.engine.advance(33, InputState::default())?;
    if runtime.engine.checkpoint()? != preview_after
        || extract_trails(runtime.engine.world())? != preview.strips
    {
        return Err("Trail preview saved continuation changed".into());
    }
    Ok(
        json!({"cases":cases,"checkpoint_roundtrip":true,"observation_read_only":true,
        "preview_checkpoint":preview_checkpoint,"preview_after":preview_after,
        "browser_fixture":{"scene":scene,"emitter":demo::EMITTER,"request":request,"preview":preview,"live":browser_live::fixture()?,
        "sequence":sequence_trails::report()?}}),
    )
}
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_trails_demo() -> String {
    match run() {
        Ok(result) => json!({"ok":true,"result":result}).to_string(),
        Err(error) => json!({"ok":false,"error":error}).to_string(),
    }
}
fn main() {
    println!("{}", run_trails_demo());
}
