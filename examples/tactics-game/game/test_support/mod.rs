//! Input-only acceptance driver. It never mutates game state or bypasses rules.
#![allow(dead_code)]
use engine_core::{Engine, InputState};
use engine_features::GridCell;
use game::{Phase, TacticsState, Team, Unit};

pub struct Harness {
    pub engine: Engine,
    pub tape: Vec<InputState>,
}
impl Harness {
    pub fn new() -> Self {
        let builder = game::build().unwrap();
        let scene = game::scene(&builder).unwrap();
        Self {
            engine: builder.build(scene, 17).unwrap(),
            tape: Vec::new(),
        }
    }
    pub fn state(&self) -> &TacticsState {
        self.engine.world().resource::<TacticsState>().unwrap()
    }
    pub fn step(&mut self, input: InputState) {
        self.engine.step(input.clone()).unwrap();
        self.tape.push(input);
    }
    pub fn idle(&mut self, ticks: usize) {
        for _ in 0..ticks {
            self.step(InputState::default());
        }
    }
    pub fn button(&mut self, name: &str) {
        self.step(InputState {
            actions: [(name.into(), 1.)].into(),
         messages: Vec::new(),});
        self.idle(1);
    }
    pub fn click(&mut self, cell: GridCell) {
        let point = game::world_point(cell);
        self.step(InputState {
            actions: [
                ("pointer_x".into(), point[0] / 16.),
                ("pointer_y".into(), point[1] / 16.),
                ("pointer_press".into(), 1.),
            ]
            .into(),
         messages: Vec::new(),});
        self.idle(1);
    }
    pub fn bot_action(&mut self) {
        match self.state().phase {
            Phase::Enemy => self.idle(1),
            Phase::Victory => self.button("next_mission"),
            Phase::Complete | Phase::Defeat => {}
            Phase::Player => {
                let Some(actor) = game::units(self.engine.world(), Team::Player)
                    .into_iter()
                    .find(|id| self.engine.world().get::<Unit>(id).unwrap().ap > 0)
                else {
                    self.button("end_turn");
                    return;
                };
                self.click(game::cell(self.engine.world(), &actor));
                let targets = game::units(self.engine.world(), Team::Enemy);
                let attack = targets
                    .iter()
                    .filter(|id| game::rules::can_attack(self.engine.world(), &actor, id).unwrap())
                    .min_by_key(|id| self.engine.world().get::<Unit>(id).unwrap().hp);
                if let Some(target) = attack {
                    self.click(game::cell(self.engine.world(), target));
                } else if let Some(cell) =
                    game::rules::best_move(self.engine.world(), &actor, &targets).unwrap()
                {
                    self.click(cell);
                } else {
                    self.button("end_turn");
                }
            }
        }
    }
    pub fn campaign(&mut self) {
        for _ in 0..2500 {
            if matches!(self.state().phase, Phase::Complete | Phase::Defeat) {
                break;
            }
            self.bot_action();
        }
        assert_eq!(
            self.state().phase,
            Phase::Complete,
            "tick {}: {:?}",
            self.engine.tick(),
            self.state()
        );
    }
    pub fn lose(&mut self) {
        for _ in 0..4000 {
            if self.state().phase == Phase::Defeat {
                return;
            }
            if self.state().phase == Phase::Player {
                self.button("end_turn");
            } else {
                self.idle(1);
            }
        }
        panic!("Passive squad did not lose: {:?}", self.state());
    }
}
