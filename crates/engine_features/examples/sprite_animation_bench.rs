//! Complete native tick measurement for a named 100-actor sprite workload.
//! Optional output retains full snapshots/checkpoints, including presentation, for
//! exact before/after comparison. Timing itself never enters simulation state.
use engine_core::{EngineBuilder, EngineWorld, InputState, SystemDescriptor, TickContext};
use engine_features::{
    FeaturesPlugin, SPRITE_ANIMATION, SpriteAnimation, SpriteAnimationClip, SpriteAnimationFrame,
    SpriteAnimationStep, sprite_set_clip, sprite_set_flips,
};
use engine_model::{EntityDef, Scene};
use serde_json::{Value, json};
use std::{collections::BTreeMap, fs, path::Path, time::Instant};

const ACTORS: usize = 100;
const WARMUP_TICKS: u32 = 30;
const MEASURED_TICKS: usize = 240;

fn source() -> SpriteAnimation {
    let frames = (0..8)
        .map(|index| {
            (
                format!("frame_{index}"),
                SpriteAnimationFrame {
                    uv_rect: [index as f32 / 8., 0., (index + 1) as f32 / 8., 1.],
                    pivot: [0.5, 0.5],
                    size: None,
                    flip_x: false,
                    flip_y: false,
                },
            )
        })
        .collect();
    let clip = SpriteAnimationClip {
        frames: (0..8)
            .map(|index| SpriteAnimationStep {
                frame: format!("frame_{index}"),
                duration_ticks: 6,
                marker: None,
            })
            .collect(),
        looped: true,
    };
    SpriteAnimation {
        frames,
        clips: BTreeMap::from([("idle".into(), clip.clone()), ("run".into(), clip)]),
        initial_clip: "idle".into(),
        autoplay: true,
    }
}
fn scene(animated: bool) -> Scene {
    let source = serde_json::to_value(source()).unwrap();
    let entities = (0..ACTORS)
        .map(|index| {
            let mut components = BTreeMap::from([
                (
                    "engine.transform3d@1".into(),
                    json!({"translation":[index%10,index/10,0],"rotation":[0,0,0,1],"scale":[1,1,1]}),
                ),
                (
                    "engine.sprite@1".into(),
                    json!({"texture":"a".repeat(64),"size":[1,1]}),
                ),
            ]);
            if animated {
                components.insert(SPRITE_ANIMATION.into(), source.clone());
            }
            (
                format!("b1000000-0000-4000-8000-{index:012}"),
                EntityDef {
                    label: format!("Actor {index}"),
                    parent: None,
                    components,
                },
            )
        })
        .collect();
    Scene {
        schema_version: 1,
        id: "b1000000-0000-4000-8000-999999999999".into(),
        label: "100 sprite actors performance".into(),
        entities,
    }
}
fn controls(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    // Typical game decisions are evaluated every tick, even while the selected
    // clip/flips remain unchanged. This arm measures those public helper costs.
    for id in world.query::<SpriteAnimation>() {
        sprite_set_clip(
            world,
            &id,
            if world.tick() % 60 < 30 {
                "idle"
            } else {
                "run"
            },
            false,
        )?;
        sprite_set_flips(world, &id, world.tick() % 120 < 60, false)?;
    }
    Ok(())
}
fn run(animated: bool, controlled: bool, output: Option<&Path>) -> Value {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin).unwrap();
    if controlled {
        builder
            .add_system(
                SystemDescriptor::new("probe.controls").before("features.sprite_animation"),
                controls,
            )
            .unwrap();
    }
    let mut engine = builder.build(scene(animated), 1).unwrap();
    engine.advance(WARMUP_TICKS, InputState::default()).unwrap();
    let mut samples = Vec::with_capacity(MEASURED_TICKS);
    let mut phases: BTreeMap<String, Vec<f64>> = BTreeMap::new();
    for _ in 0..MEASURED_TICKS {
        let start = Instant::now();
        let mut clock = || start.elapsed().as_secs_f64() * 1000.;
        let (result, profile) = engine.step_profiled(InputState::default(), &mut clock);
        result.unwrap();
        assert!(profile.clock_valid);
        samples.push(profile.total_ms);
        for phase in profile.phases.into_iter().chain(profile.systems) {
            phases
                .entry(phase.name)
                .or_default()
                .push(phase.duration_ms);
        }
    }
    let phases: BTreeMap<_, _> = phases
        .into_iter()
        .map(|(name, mut values)| {
            values.sort_by(f64::total_cmp);
            (
                name,
                json!({"median_ms":values[MEASURED_TICKS/2],"p95_ms":values[MEASURED_TICKS*95/100]}),
            )
        })
        .collect();
    let snapshot = engine.snapshot().unwrap();
    if let Some(directory) = output {
        let label = if controlled {
            "controlled"
        } else if animated {
            "animated"
        } else {
            "static"
        };
        for (kind, bytes) in [
            ("snapshot", serde_json::to_vec_pretty(&snapshot).unwrap()),
            (
                "checkpoint",
                serde_json::to_vec_pretty(&engine.checkpoint().unwrap()).unwrap(),
            ),
        ] {
            fs::write(directory.join(format!("{label}-{kind}.json")), bytes).unwrap();
        }
    }
    samples.sort_by(f64::total_cmp);
    json!({
        "animated":animated,"controls_each_tick":controlled,"actors":ACTORS,
        "frames_per_actor":if animated {8} else {0},"clips_per_actor":if animated {2} else {0},
        "warmup_ticks":WARMUP_TICKS,"measured_ticks":MEASURED_TICKS,
        "median_ms":samples[MEASURED_TICKS/2],"p95_ms":samples[MEASURED_TICKS*95/100],"max_ms":samples[MEASURED_TICKS-1],
        "phases":phases,"snapshot_hash":snapshot.state_hash
    })
}
fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let output = match args.as_slice() {
        [] => None,
        [flag, directory] if flag == "--output" => Some(Path::new(directory)),
        _ => panic!("Usage: sprite_animation_bench [--output NEW_DIRECTORY]"),
    };
    if let Some(directory) = output {
        if let Some(parent) = directory.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::create_dir(directory).expect("Benchmark output must be a fresh directory");
    }
    let report = json!({
        "format":"sprite-animation-native-benchmark-v1",
        "method":"native release opt-level=s; complete Engine::step including validation/presentation; controls identified per arm; no GPU, texture upload, host or browser work",
        "static":run(false,false,output),
        "animated":run(true,false,output),
        "controlled":run(true,true,output)
    });
    if let Some(directory) = output {
        fs::write(
            directory.join("report.json"),
            serde_json::to_vec_pretty(&report).unwrap(),
        )
        .unwrap();
    }
    println!("{}", serde_json::to_string_pretty(&report).unwrap());
}
