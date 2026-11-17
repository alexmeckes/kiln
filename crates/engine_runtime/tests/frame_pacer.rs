//! PX-16: frame pacing never changes the tick rate. Both host models (every-callback,
//! as MH-08 plans for Android, and rendered-only, as an iOS display link or the browser)
//! keep 60 ticks per second, and a tick-indexed tape gives the reference checkpoint and
//! presentation with pacing on or off, under `Full` and `Periodic` validation.
use engine_core::{
    Engine, EngineBuilder, EngineWorld, InputState, SystemDescriptor, TICK_HZ, TickContext,
    Transform, ValidationPolicy, ValidationReceipt, canonical_hash,
};
use engine_features::presentation_activity::{
    self, ActivityMode, PRESENTATION_ACTIVITY, PresentationActivity,
};
use engine_model::{EntityDef, Scene};
use engine_runtime::frame_pacer::FramePacer;
use std::collections::BTreeMap;

const ROOT: &str = "a1600000-0000-4000-8000-000000000001";
const LATE: &str = "a1600000-0000-4000-8000-000000000002";
const TICKS: u64 = 1200;

fn entity() -> EntityDef {
    EntityDef {
        label: "Paced".into(),
        parent: None,
        components: BTreeMap::from([
            (
                "engine.transform3d@1".into(),
                serde_json::to_value(Transform::default()).unwrap(),
            ),
            (
                "engine.mesh@1".into(),
                serde_json::json!({"asset": "0".repeat(64), "node_index": 0}),
            ),
        ]),
    }
}
fn scene() -> Scene {
    Scene {
        schema_version: 1,
        id: "a1600000-0000-4000-8000-000000000000".into(),
        label: "Frame pacer tape".into(),
        entities: BTreeMap::from([(ROOT.into(), entity())]),
    }
}
fn tape(world: &mut EngineWorld, ctx: &TickContext) -> Result<(), String> {
    world.get_mut::<Transform>(ROOT).ok_or("root")?.translation[0] += ctx.input.action("push");
    let hint = match ctx.tick {
        300 => Some(ActivityMode::Active),
        900 => Some(ActivityMode::Idle),
        _ => None,
    };
    if let Some(mode) = hint {
        world
            .resource_mut::<PresentationActivity>()
            .ok_or("activity")?
            .mode = mode;
    }
    if ctx.tick == 600 {
        world.spawn(LATE, entity())?;
    }
    Ok(())
}
fn engine(policy: ValidationPolicy) -> Engine {
    let mut builder = EngineBuilder::new();
    presentation_activity::register(&mut builder).unwrap();
    builder
        .register_action("push", "PX-16 tape", 0., 1.)
        .unwrap();
    builder
        .add_system(
            SystemDescriptor::new("px16.tape").writes(PRESENTATION_ACTIVITY),
            tape,
        )
        .unwrap();
    let mut engine = builder.build(scene(), 16).unwrap();
    engine.set_validation_policy(policy).unwrap();
    engine
}
/// Tick-indexed: the same action value at the same tick number, whatever the frame.
fn step(engine: &mut Engine) {
    let tick = engine.tick();
    let mut input = InputState::default();
    if tick.is_multiple_of(3) {
        input.actions.insert("push".into(), (tick % 7) as f32 / 6.0);
    }
    engine.step(input).unwrap();
}

/// The fixed ±0.8 ms jitter of the unit tests (hand-written xorshift).
struct Jitter(u64);
impl Jitter {
    fn next(&mut self) -> f64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        ((self.0 >> 11) as f64 / (1u64 << 53) as f64 * 2.0 - 1.0) * 0.0008
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Model {
    Off,
    EveryCallback,
    RenderedOnly,
}
struct Host {
    name: &'static str,
    model: Model,
    hz: u64,
    cap: Option<u32>,
    touch_every_second: bool,
    policy: ValidationPolicy,
}
struct Outcome {
    renders: [u32; 4],
    checkpoint: String,
    presentation: String,
    receipt: ValidationReceipt,
}

fn drive(host: &Host) -> Outcome {
    let mut engine = engine(host.policy);
    let mut pacer = FramePacer::new(TICK_HZ);
    if let Some(cap) = host.cap {
        pacer.set_frame_cap(cap);
    }
    let mut jitter = Jitter(0x2545_F491_4F6C_DD1D);
    let dt = 1.0 / f64::from(TICK_HZ);
    let (mut accumulator, mut previous, mut first) = (0.0, None::<f64>, None::<f64>);
    // [all, 2.5-4.5 s, 5.5-14.5 s, 15.5-19.5 s]
    let mut renders = [0u32; 4];
    for k in 0..20 * host.hz {
        let t = k as f64 / host.hz as f64 + jitter.next();
        if host.touch_every_second && k.is_multiple_of(host.hz) {
            pacer.touch(t);
        }
        pacer.set_activity(presentation_activity::mode(engine.world()));
        let render = host.model == Model::Off || pacer.vsync(t);
        if render {
            renders[0] += 1;
            for (slot, (from, to)) in [(1, (2.5, 4.5)), (2, (5.5, 14.5)), (3, (15.5, 19.5))] {
                if (from..to).contains(&t) {
                    renders[slot] += 1;
                }
            }
        }
        if host.model == Model::RenderedOnly && !render {
            continue;
        }
        let cap = match host.model {
            Model::Off => 4,
            _ => pacer.tick_cap(t),
        };
        let max = f64::from(cap) / f64::from(TICK_HZ);
        let elapsed = previous.map_or(0.0, |previous| t - previous);
        if elapsed > max {
            pacer.overloaded();
        }
        accumulator += elapsed.min(max);
        previous = Some(t);
        first.get_or_insert(t);
        while accumulator >= dt - 1e-9 {
            step(&mut engine);
            accumulator -= dt;
        }
    }
    let ticks = engine.tick();
    let elapsed = previous.unwrap() - first.unwrap();
    assert!(
        (ticks as f64 - 60.0 * elapsed).abs() <= 2.0,
        "{}: {ticks} ticks over {elapsed} s",
        host.name
    );
    assert!(ticks <= TICKS, "{}: ran past tick {TICKS}", host.name);
    while engine.tick() < TICKS {
        step(&mut engine);
    }
    assert_eq!(engine.tick(), TICKS);
    let receipt = engine.validation_receipt();
    assert!(!engine.presentation_ref().is_empty());
    let outcome = Outcome {
        renders,
        checkpoint: canonical_hash(&engine.checkpoint().unwrap()).unwrap(),
        presentation: canonical_hash(&engine.presentation_ref()).unwrap(),
        receipt,
    };
    println!(
        "px16 model={} hz={} ticks={ticks} renders={} checkpoint={} presentation={}",
        host.name, host.hz, renders[0], outcome.checkpoint, outcome.presentation
    );
    outcome
}

#[test]
fn paced_hosts_keep_ticks_checkpoints_and_presentation() {
    let periodic = ValidationPolicy::Periodic { every: 300 };
    let host = |name, model, hz, cap, touch_every_second, policy| Host {
        name,
        model,
        hz,
        cap,
        touch_every_second,
        policy,
    };
    use Model::*;
    let reference = drive(&host("off", Off, 60, None, false, ValidationPolicy::Full));
    let hosts = [
        host(
            "every",
            EveryCallback,
            60,
            None,
            false,
            ValidationPolicy::Full,
        ),
        host(
            "every-touch",
            EveryCallback,
            90,
            None,
            true,
            ValidationPolicy::Full,
        ),
        host(
            "rendered",
            RenderedOnly,
            60,
            None,
            false,
            ValidationPolicy::Full,
        ),
        host(
            "rendered-cap15",
            RenderedOnly,
            60,
            Some(15),
            false,
            ValidationPolicy::Full,
        ),
        host(
            "rendered-touch",
            RenderedOnly,
            120,
            None,
            true,
            ValidationPolicy::Full,
        ),
        host("rendered-periodic", RenderedOnly, 60, None, false, periodic),
        host("off-periodic", Off, 60, None, false, periodic),
    ];
    let outcomes: Vec<Outcome> = hosts.iter().map(drive).collect();
    for (host, outcome) in hosts.iter().zip(&outcomes) {
        assert_eq!(outcome.checkpoint, reference.checkpoint, "{}", host.name);
        assert_eq!(
            outcome.presentation, reference.presentation,
            "{}",
            host.name
        );
        if host.cap.is_none() && !host.touch_every_second && host.model != Off {
            // Idle 30, then the `active` hint (ticks 300..900), then Idle again.
            for (slot, expected) in [(1, 60), (2, 540), (3, 120)] {
                let renders = outcome.renders[slot];
                assert!(
                    renders.abs_diff(expected) <= 2,
                    "{} window {slot}: {renders} renders, expected {expected}",
                    host.name
                );
            }
        }
    }
    let [.., paced, control] = &outcomes[..] else {
        unreachable!()
    };
    assert_eq!(control.receipt.policy, periodic);
    assert_eq!(
        paced.receipt, control.receipt,
        "pacing moved a forced Full point"
    );
}
