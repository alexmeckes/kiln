//! Logical-input playthrough; no teleportation, direct world edits or assertion bypasses.
#![allow(dead_code)]
mod scene;

use engine_core::{Engine, InputState};
use game::{PLAYER, Phase, SignalState};
use glam::Vec3;

pub struct Harness {
    pub engine: Engine,
    pub tape: Vec<InputState>,
}

impl Default for Harness {
    fn default() -> Self {
        Self::new()
    }
}

impl Harness {
    pub fn new() -> Self {
        let builder = game::build().unwrap();
        let scene = scene::load(&builder, "main");
        Self {
            engine: builder.build(scene, 17).unwrap(),
            tape: Vec::new(),
        }
    }
    pub fn state(&self) -> &SignalState {
        self.engine.world().resource::<SignalState>().unwrap()
    }
    pub fn position(&self) -> Vec3 {
        game::rules::position(self.engine.world(), PLAYER).unwrap()
    }
    pub fn step(&mut self, actions: &[(&str, f32)]) {
        let input = InputState {
            actions: actions
                .iter()
                .map(|(key, value)| (key.to_string(), *value))
                .collect(),
            messages: Vec::new(),
        };
        self.engine.step(input.clone()).unwrap();
        self.tape.push(input);
    }
    pub fn idle(&mut self, ticks: usize) {
        for _ in 0..ticks {
            self.step(&[]);
        }
    }
    pub fn button(&mut self, name: &str) {
        self.step(&[(name, 1.)]);
        self.idle(1);
    }
    pub fn move_to(&mut self, target: [f32; 2]) {
        for _ in 0..700 {
            let p = self.position();
            let difference = Vec3::new(target[0] - p.x, 0., target[1] - p.z);
            if difference.length() < 0.16 {
                return;
            }
            if self.state().phase == Phase::Complete {
                return;
            }
            assert_eq!(
                self.state().phase,
                Phase::Playing,
                "Mission ended at {p:?}: {:?}",
                self.state()
            );
            let direction = difference.normalize();
            let attack = self.state().pulse_cooldown == 0 && !self.state().attack_held;
            self.step(&[
                ("move_x", direction.x),
                ("move_z", direction.z),
                ("attack", f32::from(attack)),
                ("interact", 1.),
            ]);
        }
        panic!(
            "Failed to reach {target:?}; at {:?}, {:?}, drones {:?}",
            self.position(),
            self.state(),
            self.engine
                .world()
                .query::<game::Drone>()
                .iter()
                .map(|id| (
                    id.clone(),
                    game::rules::position(self.engine.world(), id).unwrap()
                ))
                .collect::<Vec<_>>()
        );
    }
    pub fn mission(&mut self) {
        self.idle(5);
        self.move_to([-9.5, 11.]);
        self.move_to([-9.5, -1.]);
        self.move_to([-7., -1.]);
        self.button("interact");
        assert_eq!(self.state().relays, 1);
        // Reach the lower mouth of the mesh ramp, then climb to the upper relay.
        self.move_to([-8., 5.]);
        self.move_to([0., 5.]);
        self.move_to([7., 6.5]);
        self.move_to([7., -1.5]);
        self.button("interact");
        assert_eq!(self.state().relays, 2);
        self.move_to([7., 6.5]);
        self.move_to([0., 6.5]);
        // The stairs rise along +X. Cross to the gap west of their tall side wall.
        self.move_to([-2., 2.]);
        self.move_to([-2., -3.2]);
        self.step(&[("move_z", -1.), ("jump", 1.), ("sprint", 1.)]);
        for _ in 0..35 {
            self.step(&[("move_z", -1.), ("sprint", 1.)]);
        }
        self.move_to([0., -11.]);
        self.button("interact");
        assert_eq!(self.state().relays, 3);
        self.move_to([0., -15.]);
        self.button("interact");
        assert_eq!(self.state().phase, Phase::Complete);
    }
    pub fn lose(&mut self) {
        self.idle(5);
        for _ in 0..60 {
            self.step(&[("move_x", -1.)]);
        }
        for _ in 0..120 {
            self.step(&[("move_z", -1.)]);
        }
        for _ in 0..2000 {
            if self.state().phase == Phase::Defeat {
                return;
            }
            self.step(&[]);
        }
        panic!(
            "Passive courier did not lose: {:?}, at {:?}, drones {:?}",
            self.state(),
            self.position(),
            self.engine
                .world()
                .query::<game::Drone>()
                .iter()
                .map(|id| (
                    id.clone(),
                    game::rules::position(self.engine.world(), id).unwrap()
                ))
                .collect::<Vec<_>>()
        );
    }
}
