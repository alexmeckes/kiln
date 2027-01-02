//! Small scripted worlds, built and restored with the same public plugins.
#[path = "determinism_animation.rs"]
mod animation;
#[path = "determinism_gameplay.rs"]
mod gameplay;
#[path = "determinism_navigation.rs"]
mod navigation;
#[path = "determinism_physics.rs"]
mod physics;

use engine_core::{
    Checkpoint, Engine, EngineBuilder, InputState, SystemDescriptor, Transform, canonical_hash,
};
use engine_features::{FeaturesPlugin, ScriptPlugin};
use engine_model::{EntityDef, Scene, TRANSFORM};
use serde_json::{Value, json};
use std::collections::BTreeMap;

const SEED: u64 = 42;
const CHECKPOINT: usize = 12;
// Signed quarter steps. A press spans the checkpoint to exercise edge history.
const INPUTS: [i8; 24] = [
    4, 1, -2, 0, 3, 2, -1, 1, -4, 0, 1, 4, 3, -2, 0, 4, -3, 1, -1, 0, 2, 4, -2, 1,
];

#[derive(Clone, Copy, PartialEq)]
enum Replay {
    Script,
    Physics3d,
    Physics2d,
    Animation,
    Navigation2d,
    Navigation3d,
    Particles,
    Mixed,
}
use Replay::*;
const REPLAYS: [(&str, Replay); 8] = [
    ("script", Script),
    ("physics3d", Physics3d),
    ("physics2d", Physics2d),
    ("animation", Animation),
    ("navigation2d", Navigation2d),
    ("navigation3d", Navigation3d),
    ("particles", Particles),
    ("mixed", Mixed),
];

fn entity(label: &str, components: impl IntoIterator<Item = (&'static str, Value)>) -> EntityDef {
    EntityDef {
        label: label.into(),
        parent: None,
        components: components.into_iter().map(|(k, v)| (k.into(), v)).collect(),
    }
}

fn pose(translation: [f32; 3], scale: [f32; 3]) -> Value {
    json!(Transform {
        translation,
        scale,
        ..Default::default()
    })
}

impl Replay {
    fn scripted(self) -> bool {
        matches!(self, Script | Animation | Particles | Mixed)
    }

    fn builder(self) -> Result<EngineBuilder, String> {
        let mut b = EngineBuilder::new();
        match self {
            Physics3d | Navigation3d => {
                b.add_plugin(engine_physics::PhysicsPlugin)?;
                if self == Physics3d {
                    b.add_plugin(engine_physics::PhysicsContactsPlugin {
                        notifications: false,
                    })?;
                }
            }
            Physics2d | Navigation2d | Mixed => {
                b.add_plugin(engine_physics2d::Physics2dPlugin)?;
                if self != Navigation2d {
                    b.add_plugin(engine_physics2d::Physics2dContactsPlugin {
                        notifications: false,
                    })?;
                }
            }
            _ => {}
        }
        if matches!(
            self,
            Animation | Navigation2d | Navigation3d | Particles | Mixed
        ) {
            b.add_plugin(FeaturesPlugin)?;
        }
        if self == Navigation2d {
            b.add_plugin(engine_physics2d::PhysicsNavigation2dPlugin)?;
        }
        if self == Navigation3d {
            b.add_plugin(engine_physics::PhysicsNavigationPlugin)?;
        }
        if self.scripted() {
            b.add_plugin(ScriptPlugin)?;
        }
        match self {
            Physics2d | Physics3d | Mixed => physics::controls(&mut b, self)?,
            Navigation2d | Navigation3d => navigation::controls(&mut b, self)?,
            _ => {}
        }
        b.register_action("drive", "Signed steering and boost", -1., 1.)?;
        Ok(b)
    }

    fn scene(self, name: &str) -> Scene {
        let mut scene = Scene {
            schema_version: 1,
            id: "dc020000-0000-4000-8000-000000000000".into(),
            label: name.into(),
            entities: BTreeMap::new(),
        };
        if self.scripted() {
            gameplay::add_driver(&mut scene, self);
        }
        match self {
            Physics3d => physics::add_3d(&mut scene),
            Physics2d | Mixed => physics::add_2d(&mut scene),
            Animation => animation::add(&mut scene),
            Navigation2d => navigation::add_2d(&mut scene),
            Navigation3d => navigation::add_3d(&mut scene),
            Script | Particles => {}
        }
        scene
    }

    fn verify(self, engine: &Engine, inputs: &[i8]) -> Result<(), String> {
        if self.scripted() {
            gameplay::verify_input(engine, inputs)?;
        }
        match self {
            Physics3d => physics::verify_3d(engine),
            Physics2d => physics::verify_2d(engine),
            Animation => animation::verify(engine),
            Navigation2d | Navigation3d => navigation::verify(engine, self),
            Particles | Mixed => {
                if self == Mixed {
                    physics::verify_2d(engine)?;
                }
                gameplay::verify_particles(engine, self)
            }
            Script => Ok(()),
        }
    }
}

// These hashes only localize differences. Engine::state_hash is authoritative.
// Pointer roots match the digest map, including the reserved resource namespace.
fn sample(cp: &Checkpoint, state_hash: String) -> Result<Value, String> {
    let mut digests = json!({
        "$world": {
            "events": canonical_hash(&cp.events)?,
            "scene": canonical_hash(&(cp.scene.schema_version, &cp.scene.id, &cp.scene.label))?,
        },
        "$resources": {},
    });
    let mut values = BTreeMap::new();
    for (name, resource) in &cp.resources {
        digests["$resources"][name] = json!(canonical_hash(resource)?);
        if name == engine_features::SCRIPT_STATE {
            let path = format!("/entity_vars/{}/boosts", gameplay::DRIVER);
            if let Some(count) = resource.pointer(&path).and_then(Value::as_i64) {
                values.insert(format!("/$resources/{name}{path}"), count.to_string());
            }
        }
    }
    for (id, e) in &cp.scene.entities {
        digests[id] = json!({"$meta": canonical_hash(&(&e.label, &e.parent))?});
        for (kind, component) in &e.components {
            digests[id][kind] = json!(canonical_hash(component)?);
            let fields: &[&str] = match kind.as_str() {
                TRANSFORM if e.components.contains_key(engine_features::JOINT) => {
                    &["/rotation/0", "/translation/2"]
                }
                TRANSFORM if id == gameplay::DRIVER => &["/translation/0"],
                TRANSFORM if e.components.contains_key(engine_physics::CHARACTER_MOTOR) => {
                    &["/translation/0", "/translation/2"]
                }
                TRANSFORM => &["/translation/0", "/translation/1"],
                engine_physics::RIGID_BODY | engine_physics2d::RIGID_BODY2D
                    if component["kind"] == "dynamic" =>
                {
                    &["/velocity/0", "/velocity/1"]
                }
                engine_physics::JOINT_STATE => &["/position", "/linear_impulse"],
                engine_physics::CHARACTER_MOTOR => &["/grounded", "/applied_velocity/0"],
                engine_features::TWO_BONE_IK_STATE => &["/tip_in_rig/0", "/error"],
                engine_features::ANIMATION_BLEND_STATE => &["/weights/move/run"],
                engine_physics2d::NAVIGATION_AGENT_STATE2D => &["/sample/velocity/1"],
                engine_physics::NAVIGATION_AGENT_STATE => &["/sample/requested/2"],
                engine_features::PARTICLE_STATE => {
                    &["/emitted", "/expired", "/particles/0/age_ticks"]
                }
                _ => &[],
            };
            for field in fields {
                let Some(leaf) = component.pointer(field) else {
                    continue;
                };
                let exact = match leaf {
                    Value::Number(n) if n.is_f64() => {
                        let value = n.as_f64().ok_or("invalid floating checkpoint value")?;
                        let single = value as f32;
                        if f64::from(single).to_bits() == value.to_bits() {
                            format!("f32:0x{:08x}", single.to_bits())
                        } else {
                            format!("f64:0x{:016x}", value.to_bits())
                        }
                    }
                    Value::Number(_) | Value::Bool(_) => leaf.to_string(),
                    _ => continue,
                };
                values.insert(format!("/{id}/{kind}{field}"), exact);
            }
        }
    }
    Ok(json!({"tick":cp.tick, "state_hash":state_hash, "digests":digests, "values":values}))
}

// A restore failure stops the example before the external report comparator runs.
fn difference(expected: &Value, actual: &Value) -> String {
    for sample in [expected, actual] {
        for path in sample["values"].as_object().unwrap().keys() {
            let (a, b) = (&expected["values"][path], &actual["values"][path]);
            if a != b {
                return format!("{path} expected {a}, actual {b}");
            }
        }
    }
    for sample in [expected, actual] {
        for (id, components) in sample["digests"].as_object().unwrap() {
            for kind in components.as_object().unwrap().keys() {
                let (a, b) = (&expected["digests"][id][kind], &actual["digests"][id][kind]);
                if a != b {
                    return format!("/{id}/{kind} expected {a}, actual {b}");
                }
            }
        }
    }
    format!(
        "state_hash expected {}, actual {}",
        expected["state_hash"], actual["state_hash"]
    )
}

fn replay(name: &str, case: Replay, inputs: &[i8; 24]) -> Result<Value, String> {
    let scene = case.scene(name);
    let mut engine = case.builder()?.build(scene.clone(), SEED)?;
    let mut restored: Option<Engine> = None;
    let mut ticks = Vec::new();
    for tick in 0..=inputs.len() {
        if tick > 0 {
            let mut input = InputState::default();
            input
                .actions
                .insert("drive".into(), f32::from(inputs[tick - 1]) / 4.);
            engine
                .step(input.clone())
                .map_err(|e| format!("tick {tick}: {e}"))?;
            if let Some(other) = &mut restored {
                other
                    .step(input)
                    .map_err(|e| format!("restored tick {tick}: {e}"))?;
            }
        }
        let cp = engine.checkpoint()?;
        let hash = engine.state_hash()?;
        if tick == CHECKPOINT {
            let bytes = serde_json::to_vec(&cp).map_err(|e| e.to_string())?;
            let decoded = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
            restored = Some(
                case.builder()?
                    .restore_checkpoint(scene.clone(), decoded)
                    .map_err(|e| format!("restore at tick {tick}: {e}"))?,
            );
        }
        if let Some(other) = &restored {
            let actual = other.state_hash()?;
            if actual != hash {
                let detail =
                    difference(&sample(&cp, hash)?, &sample(&other.checkpoint()?, actual)?);
                return Err(format!("checkpoint divergence at tick {tick}: {detail}"));
            }
        }
        if tick == CHECKPOINT || tick == inputs.len() {
            case.verify(&engine, &inputs[..tick])
                .map_err(|e| format!("tick {tick}: {e}"))?;
        }
        ticks.push(sample(&cp, hash)?);
    }
    Ok(json!({"name":name,"seed":SEED,"checkpoint_tick":CHECKPOINT,"ticks":ticks}))
}

pub fn run() -> Result<Value, String> {
    let mut replays = Vec::new();
    for (name, case) in REPLAYS {
        replays.push(replay(name, case, &INPUTS).map_err(|e| format!("{name}: {e}"))?);
    }
    Ok(json!({"passed":true,"replays":replays}))
}

#[cfg(test)]
#[test]
fn changed_input_first_diverges_at_tick_five() {
    let mut changed = INPUTS;
    // Same press edge, different steering. Isolate the transform change.
    changed[4] = 4;
    let a = replay("script", Script, &INPUTS).unwrap();
    let b = replay("script", Script, &changed).unwrap();
    let (a, b) = a["ticks"]
        .as_array()
        .unwrap()
        .iter()
        .zip(b["ticks"].as_array().unwrap())
        .find(|(x, y)| x["state_hash"] != y["state_hash"])
        .unwrap();
    assert_eq!(a["tick"], 5);
    let id = gameplay::DRIVER;
    assert_ne!(a["digests"][id][TRANSFORM], b["digests"][id][TRANSFORM]);
    let path = format!("/{id}/{TRANSFORM}/translation/0");
    assert_ne!(a["values"][&path], b["values"][&path]);
    assert!(difference(a, b).starts_with(&path));
}

// A changed action also alters the previous-actions resource. Require a
// downstream effect in the subsystem itself, even if it consumes input later.
#[cfg(test)]
#[test]
fn steering_reaches_each_subsystem() {
    let mut changed = INPUTS;
    changed[4] = 4;
    for (name, case) in REPLAYS {
        let kind = match case {
            Script => TRANSFORM,
            Physics3d => engine_physics::CHARACTER_MOTOR,
            Physics2d => engine_physics2d::RIGID_BODY2D,
            Animation => engine_features::TWO_BONE_IK_STATE,
            Navigation2d => engine_physics2d::NAVIGATION_AGENT_STATE2D,
            Navigation3d => engine_physics::NAVIGATION_AGENT_STATE,
            Particles | Mixed => engine_features::PARTICLE_STATE,
        };
        let a = replay(name, case, &INPUTS).unwrap();
        let b = replay(name, case, &changed).unwrap();
        assert!(
            (5..=INPUTS.len()).any(|tick| {
                let digests = &a["ticks"][tick]["digests"];
                digests.as_object().unwrap().iter().any(|(id, components)| {
                    components
                        .get(kind)
                        .is_some_and(|digest| digest != &b["ticks"][tick]["digests"][id][kind])
                })
            }),
            "{name}: steering never affected {kind}"
        );
    }
}
