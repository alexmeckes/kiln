//! Release benchmark for multi-rig skeletal animation and blend graph evaluation
//! (`crates/engine_animation`).
//!
//! Measures steady-state tick latency, heap allocation counts/bytes per tick, and
//! deterministic `state_hash()` across:
//! 1. 32 blend-graph rigs x 24 joints (768 joints) with 1D blend + override + additive layers.
//! 2. 32 standalone rigs x 24 joints (768 joints) with active crossfade blending.

use engine_animation::{
    __animation_internal as anim, ANIMATION_BLEND_GRAPH, ANIMATION_PARAMETERS, AnimationBlendGraph,
    AnimationParameter, AnimationParameters, AnimationProperty, BlendLayerMode, BlendNode,
    BlendSample, BlendWeight, JOINT, Joint, JointTrack, Keyframe, RIG, Rig, RigClip, play_rig,
};
use engine_core::{EngineBuilder, InputState, SystemDescriptor, Transform};
use engine_model::{EntityDef, Scene};
use glam::Quat;
use serde_json::json;
use std::alloc::{GlobalAlloc, Layout, System};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Instant;

struct CountingAllocator;
static TRACK: AtomicBool = AtomicBool::new(false);
static ALLOC_CALLS: AtomicUsize = AtomicUsize::new(0);
static ALLOC_BYTES: AtomicUsize = AtomicUsize::new(0);

#[inline]
fn record_alloc(bytes: usize) {
    if TRACK.load(Ordering::Relaxed) {
        ALLOC_CALLS.fetch_add(1, Ordering::Relaxed);
        ALLOC_BYTES.fetch_add(bytes, Ordering::Relaxed);
    }
}

// SAFETY: Delegates all allocations directly to `System`; atomic counters perform no allocation.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        record_alloc(layout.size());
        unsafe { System.alloc(layout) }
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        record_alloc(layout.size());
        unsafe { System.alloc_zeroed(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        record_alloc(size);
        unsafe { System.realloc(ptr, layout, size) }
    }
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

fn measure_allocs<T>(f: impl FnOnce() -> T) -> (T, usize, usize) {
    ALLOC_CALLS.store(0, Ordering::Relaxed);
    ALLOC_BYTES.store(0, Ordering::Relaxed);
    TRACK.store(true, Ordering::Relaxed);
    let out = f();
    TRACK.store(false, Ordering::Relaxed);
    (
        out,
        ALLOC_CALLS.load(Ordering::Relaxed),
        ALLOC_BYTES.load(Ordering::Relaxed),
    )
}

const RIG_COUNT: usize = 32;
const JOINTS_PER_RIG: usize = 24;
const WARMUP_TICKS: usize = 12;
const MEASURED_TICKS: usize = 120;

fn joint_name(j: usize) -> String {
    format!("bone_{j:02}")
}

fn make_clips() -> BTreeMap<String, RigClip> {
    let make_clip = |duration: u32, phase: f32, amp: f32| -> RigClip {
        let mut tracks = Vec::with_capacity(JOINTS_PER_RIG * 2);
        for j in 0..JOINTS_PER_RIG {
            let name = joint_name(j);
            let jf = j as f32 * 0.13 + phase;
            tracks.push(JointTrack {
                joint: name.clone(),
                property: AnimationProperty::Translation,
                keys: vec![
                    Keyframe {
                        tick: 0,
                        value: vec![0.0, 0.2, 0.0],
                    },
                    Keyframe {
                        tick: duration / 2,
                        value: vec![amp * libm::sinf(jf), 0.2 + amp * 0.25, amp * libm::cosf(jf)],
                    },
                    Keyframe {
                        tick: duration,
                        value: vec![0.0, 0.2, 0.0],
                    },
                ],
            });
            let q1 = Quat::from_rotation_y(amp * 0.7 * libm::sinf(jf))
                .normalize()
                .to_array();
            let q2 = Quat::from_rotation_x(amp * 0.5 * libm::cosf(jf))
                .normalize()
                .to_array();
            tracks.push(JointTrack {
                joint: name,
                property: AnimationProperty::Rotation,
                keys: vec![
                    Keyframe {
                        tick: 0,
                        value: vec![0.0, 0.0, 0.0, 1.0],
                    },
                    Keyframe {
                        tick: duration / 3,
                        value: q1.to_vec(),
                    },
                    Keyframe {
                        tick: (duration * 2) / 3,
                        value: q2.to_vec(),
                    },
                    Keyframe {
                        tick: duration,
                        value: vec![0.0, 0.0, 0.0, 1.0],
                    },
                ],
            });
        }
        RigClip {
            duration_ticks: duration,
            looped: true,
            tracks,
            markers: Vec::new(),
        }
    };

    BTreeMap::from([
        ("idle".into(), make_clip(30, 0.0, 0.08)),
        ("walk".into(), make_clip(24, 1.1, 0.35)),
        ("run".into(), make_clip(18, 2.3, 0.65)),
        ("aim".into(), make_clip(20, 3.7, 0.45)),
    ])
}

fn make_blend_graph() -> AnimationBlendGraph {
    let upper_mask: Vec<String> = (10..JOINTS_PER_RIG).map(joint_name).collect();
    let add_mask: Vec<String> = (16..JOINTS_PER_RIG).map(joint_name).collect();
    AnimationBlendGraph {
        root: "additive_out".into(),
        autoplay: true,
        nodes: BTreeMap::from([
            (
                "c_idle".into(),
                BlendNode::Clip {
                    clip: "idle".into(),
                },
            ),
            (
                "c_walk".into(),
                BlendNode::Clip {
                    clip: "walk".into(),
                },
            ),
            ("c_run".into(), BlendNode::Clip { clip: "run".into() }),
            ("c_aim".into(), BlendNode::Clip { clip: "aim".into() }),
            (
                "loco".into(),
                BlendNode::Blend1d {
                    parameter: "speed".into(),
                    samples: vec![
                        BlendSample {
                            position: 0.0,
                            node: "c_idle".into(),
                        },
                        BlendSample {
                            position: 0.5,
                            node: "c_walk".into(),
                        },
                        BlendSample {
                            position: 1.0,
                            node: "c_run".into(),
                        },
                    ],
                },
            ),
            (
                "upper_override".into(),
                BlendNode::Layer {
                    base: "loco".into(),
                    overlay: "c_aim".into(),
                    mask: upper_mask,
                    weight: BlendWeight::Parameter {
                        parameter: "aim_weight".into(),
                    },
                    mode: BlendLayerMode::Override,
                },
            ),
            (
                "additive_out".into(),
                BlendNode::Layer {
                    base: "upper_override".into(),
                    overlay: "c_aim".into(),
                    mask: add_mask,
                    weight: BlendWeight::Constant { value: 0.35 },
                    mode: BlendLayerMode::Additive,
                },
            ),
        ]),
    }
}

fn build_scene(use_blend_graphs: bool) -> (Scene, Vec<String>) {
    let clips = make_clips();
    let graph = make_blend_graph();
    let mut entities = BTreeMap::new();
    let mut rig_ids = Vec::with_capacity(RIG_COUNT);

    for r in 0..RIG_COUNT {
        let rig_id = format!("a5000000-0000-4000-8000-{:012x}", r + 1);
        let rig = Rig {
            autoplay: if use_blend_graphs {
                None
            } else {
                Some("walk".into())
            },
            clips_asset: None,
            clips: clips.clone().into(),
        };
        let mut rig_components = BTreeMap::from([
            (
                engine_model::TRANSFORM.into(),
                serde_json::to_value(Transform {
                    translation: [(r % 8) as f32 * 2.0, 0.0, (r / 8) as f32 * 2.0],
                    ..Default::default()
                })
                .unwrap(),
            ),
            (RIG.into(), serde_json::to_value(rig).unwrap()),
        ]);
        if use_blend_graphs {
            let params = AnimationParameters {
                values: BTreeMap::from([
                    (
                        "speed".into(),
                        AnimationParameter::Number((r as f64 + 0.5) / RIG_COUNT as f64),
                    ),
                    (
                        "aim_weight".into(),
                        AnimationParameter::Number(((r * 7) % 10) as f64 / 10.0),
                    ),
                ]),
            };
            rig_components.insert(
                ANIMATION_BLEND_GRAPH.into(),
                serde_json::to_value(&graph).unwrap(),
            );
            rig_components.insert(
                ANIMATION_PARAMETERS.into(),
                serde_json::to_value(params).unwrap(),
            );
        }
        entities.insert(
            rig_id.clone(),
            EntityDef {
                label: format!("Rig_{r:02}"),
                parent: None,
                components: rig_components,
            },
        );

        let mut prev_joint_id = rig_id.clone();
        for j in 0..JOINTS_PER_RIG {
            let joint_id = format!("a5000000-0000-4000-8000-{:06x}{:06x}", r + 1, j + 1);
            let parent_id = if j == 0 || j == 10 || j == 16 {
                rig_id.clone()
            } else {
                prev_joint_id.clone()
            };
            let joint = Joint {
                rig: rig_id.clone(),
                name: joint_name(j),
                rest: Transform {
                    translation: [0.0, 0.2, 0.0],
                    ..Default::default()
                },
            };
            entities.insert(
                joint_id.clone(),
                EntityDef {
                    label: format!("Rig_{r:02}_Bone_{j:02}"),
                    parent: Some(parent_id),
                    components: BTreeMap::from([
                        (
                            engine_model::TRANSFORM.into(),
                            serde_json::to_value(Transform::default()).unwrap(),
                        ),
                        (JOINT.into(), serde_json::to_value(joint).unwrap()),
                    ]),
                },
            );
            prev_joint_id = joint_id;
        }
        rig_ids.push(rig_id);
    }

    (
        Scene {
            schema_version: 1,
            id: if use_blend_graphs {
                "a5000000-0000-4000-8000-000000000000".into()
            } else {
                "a5000000-0000-4000-8000-ffffffffffff".into()
            },
            label: "Animation Rig Hotpath Bench".into(),
            entities,
        },
        rig_ids,
    )
}

fn build_engine(scene: Scene) -> engine_core::Engine {
    let mut builder = EngineBuilder::new();
    anim::observations_register(&mut builder).unwrap();
    anim::rig_register(&mut builder).unwrap();
    anim::ik_register(&mut builder).unwrap();
    anim::full_body_ik_register(&mut builder).unwrap();
    anim::animation_machine_register(&mut builder).unwrap();
    anim::animation_blend_register(&mut builder).unwrap();
    anim::animation_controller_register(&mut builder).unwrap();
    anim::root_motion_register(&mut builder).unwrap();
    builder
        .add_startup_system(SystemDescriptor::new("anim.init"), |world, ctx| {
            anim::rig_initialize(world, ctx)?;
            anim::animation_blend_initialize(world)?;
            anim::animation_controller_initialize(world)
        })
        .unwrap();
    builder
        .add_system(SystemDescriptor::new("features.rig"), anim::rig_update)
        .unwrap();
    builder
        .add_system(
            SystemDescriptor::new("features.animation_blend"),
            anim::animation_blend_update,
        )
        .unwrap();
    builder.build(scene, 50).unwrap()
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    let idx = ((sorted.len() - 1) as f64 * p).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

fn bench_blend_graphs() -> serde_json::Value {
    let (scene, _) = build_scene(true);
    let mut engine = build_engine(scene);

    for _ in 0..WARMUP_TICKS {
        engine.step(InputState::default()).unwrap();
    }

    let mut sys_ms = Vec::with_capacity(MEASURED_TICKS);
    let mut total_ms = Vec::with_capacity(MEASURED_TICKS);
    let origin = Instant::now();
    for _ in 0..MEASURED_TICKS {
        let mut now_ms = || origin.elapsed().as_secs_f64() * 1_000.0;
        let (res, profile) = engine.step_profiled(InputState::default(), &mut now_ms);
        res.unwrap();
        let blend_sample = profile
            .systems
            .iter()
            .find(|s| s.name == "features.animation_blend")
            .unwrap()
            .duration_ms;
        sys_ms.push(blend_sample);
        total_ms.push(profile.total_ms);
    }

    let (_, alloc_calls, alloc_bytes) = measure_allocs(|| {
        for _ in 0..10 {
            engine.step(InputState::default()).unwrap();
        }
    });

    sys_ms.sort_by(f64::total_cmp);
    total_ms.sort_by(f64::total_cmp);
    let state_hash = engine.checkpoint().unwrap().checksum;

    json!({
        "rigs": RIG_COUNT,
        "joints_per_rig": JOINTS_PER_RIG,
        "total_joints": RIG_COUNT * JOINTS_PER_RIG,
        "system_median_ms": percentile(&sys_ms, 0.50),
        "system_p95_ms": percentile(&sys_ms, 0.95),
        "total_tick_median_ms": percentile(&total_ms, 0.50),
        "alloc_calls_per_tick": alloc_calls / 10,
        "alloc_bytes_per_tick": alloc_bytes / 10,
        "state_hash": state_hash,
    })
}

fn bench_standalone_rigs_crossfade() -> serde_json::Value {
    let (scene, rig_ids) = build_scene(false);
    let mut engine = build_engine(scene);
    // Start active long crossfades on half the rigs so crossfade hotpath is measured too.
    engine = engine
        .edited_candidate(|world| {
            for (idx, rig_id) in rig_ids.iter().enumerate() {
                if idx % 2 == 0 {
                    play_rig(world, rig_id, "run", 200)?;
                }
            }
            Ok(())
        })
        .unwrap();

    for _ in 0..WARMUP_TICKS {
        engine.step(InputState::default()).unwrap();
    }

    let mut sys_ms = Vec::with_capacity(MEASURED_TICKS);
    let mut total_ms = Vec::with_capacity(MEASURED_TICKS);
    let origin = Instant::now();
    for _ in 0..MEASURED_TICKS {
        let mut now_ms = || origin.elapsed().as_secs_f64() * 1_000.0;
        let (res, profile) = engine.step_profiled(InputState::default(), &mut now_ms);
        res.unwrap();
        let rig_sample = profile
            .systems
            .iter()
            .find(|s| s.name == "features.rig")
            .unwrap()
            .duration_ms;
        sys_ms.push(rig_sample);
        total_ms.push(profile.total_ms);
    }

    let (_, alloc_calls, alloc_bytes) = measure_allocs(|| {
        for _ in 0..10 {
            engine.step(InputState::default()).unwrap();
        }
    });

    sys_ms.sort_by(f64::total_cmp);
    total_ms.sort_by(f64::total_cmp);
    let state_hash = engine.checkpoint().unwrap().checksum;

    json!({
        "rigs": RIG_COUNT,
        "joints_per_rig": JOINTS_PER_RIG,
        "total_joints": RIG_COUNT * JOINTS_PER_RIG,
        "system_median_ms": percentile(&sys_ms, 0.50),
        "system_p95_ms": percentile(&sys_ms, 0.95),
        "total_tick_median_ms": percentile(&total_ms, 0.50),
        "alloc_calls_per_tick": alloc_calls / 10,
        "alloc_bytes_per_tick": alloc_bytes / 10,
        "state_hash": state_hash,
    })
}

fn main() {
    let blend = bench_blend_graphs();
    let standalone = bench_standalone_rigs_crossfade();
    println!(
        "{}",
        serde_json::to_string_pretty(&json!({
            "blend_graphs_32x24": blend,
            "standalone_rigs_32x24_crossfade": standalone,
        }))
        .unwrap()
    );
}
