#[path = "../../engine_core/examples/support/core_primitives.rs"]
#[allow(dead_code)]
mod fixture;
use engine_core::{EngineBuilder, InputState, Transform};
use serde_json::{Value, json};
fn physics() -> Value {
    let mut b = EngineBuilder::new();
    b.add_plugin(engine_core::activation::ActivationPlugin)
        .unwrap();
    b.add_plugin(engine_features::FeaturesPlugin).unwrap();
    b.add_plugin(engine_physics2d::Physics2dPlugin).unwrap();
    b.add_plugin(engine_physics::PhysicsPlugin).unwrap();
    let mut scene = fixture::scene();
    scene
        .entities
        .get_mut(fixture::CHILD)
        .unwrap()
        .components
        .extend([
            (
                engine_physics2d::RIGID_BODY2D.into(),
                json!(engine_physics2d::RigidBody2d::default()),
            ),
            (
                engine_physics2d::COLLIDER2D.into(),
                json!(engine_physics2d::Collider2d::default()),
            ),
            (
                engine_features::PARTICLE_EMITTER.into(),
                json!(engine_features::ParticleEmitter {
                    autoplay: true,
                    burst: 2,
                    ..Default::default()
                }),
            ),
        ]);
    scene.entities.get_mut(fixture::OTHER).unwrap().parent = Some(fixture::ROOT.into());
    scene
        .entities
        .get_mut(fixture::OTHER)
        .unwrap()
        .components
        .extend([
            (
                engine_physics::RIGID_BODY.into(),
                json!(engine_physics::RigidBody::default()),
            ),
            (
                engine_physics::COLLIDER.into(),
                json!({"shape":"box","sensor":false}),
            ),
        ]);
    let mut e = b.clone().build(scene.clone(), 9).unwrap();
    let mut tape = vec![];
    for active in [true, false, false, true] {
        e = e
            .edited_candidate(|w| w.set_entity_active(fixture::ROOT, active))
            .unwrap();
        // Disabled bodies remain in solver checkpoints but leave public queries.
        let position2 = e.world().world_matrix(fixture::CHILD).unwrap().w_axis;
        let hits2 = engine_physics2d::overlap(
            e.world(),
            &engine_physics2d::OverlapQuery2d {
                query: engine_physics2d::ShapeQuery2d {
                    position: [position2.x, position2.y],
                    ..Default::default()
                },
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(
            hits2.entity_ids.contains(&fixture::CHILD.to_owned()),
            active
        );
        let position3 = e.world().world_matrix(fixture::OTHER).unwrap().w_axis;
        let hits3 = engine_physics::overlap(
            e.world(),
            &engine_physics::OverlapQuery3d {
                query: engine_physics::ShapeQuery3d {
                    position: [position3.x, position3.y, position3.z],
                    ..Default::default()
                },
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(
            hits3.entity_ids.contains(&fixture::OTHER.to_owned()),
            active
        );
        let two = e.world().get::<Transform>(fixture::CHILD).unwrap().clone();
        let three = e.world().get::<Transform>(fixture::OTHER).unwrap().clone();
        let particles = e
            .world()
            .get::<engine_features::ParticleState>(fixture::CHILD)
            .unwrap()
            .elapsed_ticks;
        let cp = e.checkpoint().unwrap();
        let mut restored = b
            .clone()
            .restore_checkpoint(scene.clone(), serde_json::from_value(json!(cp)).unwrap())
            .unwrap();
        for _ in 0..3 {
            e.step(InputState::default())
                .unwrap_or_else(|error| panic!("active={active}: {error}"));
            restored.step(InputState::default()).unwrap();
            assert_eq!(e.checkpoint().unwrap(), restored.checkpoint().unwrap());
        }
        if !active {
            assert_eq!(&two, e.world().get::<Transform>(fixture::CHILD).unwrap());
            assert_eq!(&three, e.world().get::<Transform>(fixture::OTHER).unwrap());
            assert_eq!(
                particles,
                e.world()
                    .get::<engine_features::ParticleState>(fixture::CHILD)
                    .unwrap()
                    .elapsed_ticks
            );
        } else {
            assert_ne!(&two, e.world().get::<Transform>(fixture::CHILD).unwrap());
            assert_ne!(&three, e.world().get::<Transform>(fixture::OTHER).unwrap());
        }
        tape.push(json!({"active":active,"checkpoint":e.checkpoint().unwrap(),"snapshot":e.snapshot().unwrap()}));
    }
    // Reparent a physical body through the same guarded zero-time operation.
    let pose = e.world().world_matrix(fixture::CHILD).unwrap();
    e = e
        .edited_candidate(|w| {
            w.reparent(
                fixture::CHILD,
                None,
                engine_core::reparent::ReparentMode::KeepWorld,
            )
        })
        .unwrap();
    assert_eq!(pose, e.world().world_matrix(fixture::CHILD).unwrap());
    e.step(InputState::default()).unwrap();
    tape.push(json!({"reparent":e.checkpoint().unwrap()}));
    json!(tape)
}
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_core_primitives() -> String {
    let mut result = fixture::run();
    result["physics"] = physics();
    let mut probe = PrimitiveProbe::new();
    probe.action_step(2, r#"{"actions":{}}"#);
    probe.set_player_paused(true);
    probe.action_step(3, r#"{"actions":{}}"#);
    let saved = probe.save_json();
    probe.action_step(2, r#"{"actions":{}}"#);
    let continued = probe.state_json();
    probe.load_json(&saved);
    probe.action_step(2, r#"{"actions":{}}"#);
    assert_eq!(continued, probe.state_json());
    probe.set_player_paused(false);
    probe.action_step(1, r#"{"actions":{}}"#);
    result["browser_expected"] = serde_json::from_str(&probe.state_json()).unwrap();
    serde_json::to_string(&result).unwrap()
}
fn main() {
    println!("{}", run_core_primitives());
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub struct PrimitiveProbe {
    engine: engine_core::Engine,
}
impl Default for PrimitiveProbe {
    fn default() -> Self {
        Self::new()
    }
}
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
impl PrimitiveProbe {
    #[cfg_attr(
        target_arch = "wasm32",
        wasm_bindgen::prelude::wasm_bindgen(constructor)
    )]
    pub fn new() -> Self {
        Self {
            engine: fixture::engine(),
        }
    }
    pub fn current_tick(&self) -> f64 {
        self.engine.tick() as f64
    }
    pub fn needs_paused_steps(&self) -> bool {
        self.engine.needs_paused_steps()
    }
    pub fn set_player_paused(&mut self, paused: bool) {
        self.engine.set_player_paused(paused).unwrap();
    }
    pub fn action_step(&mut self, ticks: u32, input: &str) {
        self.engine
            .advance(ticks, serde_json::from_str(input).unwrap())
            .unwrap();
    }
    pub fn state_json(&self) -> String {
        serde_json::to_string(&self.engine.snapshot().unwrap()).unwrap()
    }
    pub fn save_json(&self) -> String {
        serde_json::to_string(&self.engine.checkpoint().unwrap()).unwrap()
    }
    pub fn load_json(&mut self, save: &str) {
        self.engine
            .restore(serde_json::from_str(save).unwrap())
            .unwrap();
    }
}
