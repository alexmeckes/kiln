//! Campaign acceptance drives only registered logical inputs through WorldSession.
#![allow(dead_code)]
use engine_core::InputState;
use engine_runtime::session::{WorldBundle, WorldSession};
use game::{PLAYER, Phase, SignalState};
use glam::Vec3;
use std::collections::BTreeMap;
use std::path::PathBuf;

pub fn project() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..")
}
pub fn bundle() -> WorldBundle {
    let builder = game::build().unwrap();
    let load = |name| {
        let text =
            std::fs::read_to_string(project().join(format!("scenes/{name}.scene.json"))).unwrap();
        engine_model::Scene::from_json_with_registry(&text, builder.model_registry()).unwrap()
    };
    let hub = load("hub");
    let district = load("main");
    let yard = load("relay-yard");
    WorldBundle {
        format: "engine-world".into(),
        version: 1,
        root_scene: hub.id.clone(),
        scenes: BTreeMap::from([
            (hub.id.clone(), hub),
            (district.id.clone(), district),
            (yard.id.clone(), yard),
        ]),
    }
}
pub fn input(actions: &[(&str, f32)]) -> InputState {
    InputState {
        actions: actions
            .iter()
            .map(|(name, value)| ((*name).into(), *value))
            .collect(),
     messages: Vec::new(),}
}
pub struct CampaignHarness {
    pub session: WorldSession,
    pub tape: Vec<InputState>,
}
impl CampaignHarness {
    pub fn new() -> Self {
        Self {
            session: WorldSession::from_builder(bundle(), 17, game::build().unwrap()).unwrap(),
            tape: Vec::new(),
        }
    }
    pub fn state(&self) -> &SignalState {
        self.session
            .active()
            .engine()
            .world()
            .resource::<SignalState>()
            .unwrap()
    }
    pub fn position(&self) -> Vec3 {
        game::rules::position(self.session.active().engine().world(), PLAYER).unwrap()
    }
    pub fn step(&mut self, actions: &[(&str, f32)]) {
        self.frame(input(actions));
    }
    pub fn frame(&mut self, frame: InputState) {
        self.session.step(frame.clone()).unwrap();
        self.session.activate_pending().unwrap();
        self.tape.push(frame);
    }
    pub fn button(&mut self, action: &str) {
        self.step(&[(action, 1.)]);
        self.step(&[]);
    }
    pub fn district(&mut self) {
        self.button("mission_district");
        let scenario: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(project().join("tests/mission.scenario.json")).unwrap(),
        )
        .unwrap();
        for frame in scenario["actions"].as_array().unwrap() {
            self.frame(serde_json::from_value(frame.clone()).unwrap());
        }
        assert_eq!(self.state().phase, Phase::Complete);
        assert_eq!(self.state().relays, 3);
        assert!(self.state().jumps > 0);
    }
    pub fn move_to(&mut self, target: [f32; 2]) {
        for _ in 0..750 {
            let current = self.position();
            let distance = Vec3::new(target[0] - current.x, 0., target[1] - current.z);
            if distance.length() < 0.2 || self.state().phase == Phase::Complete {
                return;
            }
            assert_eq!(
                self.state().phase,
                Phase::Playing,
                "Yard route failed at {current:?}"
            );
            let direction = distance.normalize();
            let attack = self.state().pulse_cooldown == 0 && !self.state().attack_held;
            self.step(&[
                ("move_x", direction.x),
                ("move_z", direction.z),
                ("attack", f32::from(attack)),
                ("interact", 1.),
            ]);
        }
        panic!(
            "Could not walk to {target:?}; position {:?}, mission {:?}",
            self.position(),
            self.state()
        );
    }
    pub fn yard(&mut self) {
        self.button("mission_yard");
        for _ in 0..5 {
            self.step(&[]);
        }
        for target in [[-6., 4.], [6., 4.], [6., -6.], [0., -6.]] {
            self.move_to(target);
            self.button("interact");
        }
        assert_eq!(self.state().relays, 3);
        for _ in 0..1000 {
            let world = self.session.active().engine().world();
            let remaining = world.query::<game::Drone>();
            if remaining.is_empty() {
                break;
            }
            let target = game::rules::position(world, &remaining[0]).unwrap();
            let delta = target - self.position();
            let direction = if delta.length() > 1.8 {
                Vec3::new(delta.x, 0., delta.z).normalize_or_zero()
            } else {
                Vec3::ZERO
            };
            let attack = self.state().pulse_cooldown == 0 && !self.state().attack_held;
            self.step(&[
                ("move_x", direction.x),
                ("move_z", direction.z),
                ("attack", f32::from(attack)),
            ]);
            assert_eq!(self.state().phase, Phase::Playing);
        }
        assert_eq!(
            self.state().kills,
            4,
            "Every sentinel must be cleared, not bypassed"
        );
        for target in [[6., -6.], [6., 8.], [0., 8.]] {
            self.move_to(target);
        }
        self.button("interact");
        assert_eq!(self.state().phase, Phase::Complete);
        assert_eq!(self.state().relays, 3);
    }
    pub fn complete_campaign(&mut self) {
        self.district();
        self.button("return_hub");
        self.yard();
        self.button("return_hub");
    }
}
