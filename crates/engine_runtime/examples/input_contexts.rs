#[path = "../../engine_core/examples/support/input_contexts.rs"]
mod fixture;
use engine_core::InputState;
use engine_features::{InputBinding, InputMap};
use serde_json::{Value, json};
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub struct InputProbe {
    engine: engine_core::Engine,
}
impl Default for InputProbe {
    fn default() -> Self {
        Self::new()
    }
}
fn map() -> InputMap {
    InputMap {
        pointer_lock: false,
        bindings: vec![
            InputBinding::Keyboard {
                code: "KeyW".into(),
                action: "move".into(),
                value: 1.,
            },
            InputBinding::Keyboard {
                code: "KeyM".into(),
                action: "menu".into(),
                value: 1.,
            },
            InputBinding::Keyboard {
                code: "Enter".into(),
                action: "confirm".into(),
                value: 1.,
            },
            InputBinding::GamepadButton {
                gamepad: 0,
                button: 0,
                action: "confirm".into(),
            },
        ],
    }
}
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
impl InputProbe {
    #[cfg_attr(
        target_arch = "wasm32",
        wasm_bindgen::prelude::wasm_bindgen(constructor)
    )]
    pub fn new() -> Self {
        Self {
            engine: fixture::engine(),
        }
    }
    pub fn has_input_contexts(&self) -> bool {
        self.engine.world().has_input_contexts()
    }
    pub fn map_input(&self, sample: &str) -> String {
        serde_json::to_string(
            &engine_features::map_input(&map(), &serde_json::from_str(sample).unwrap()).unwrap(),
        )
        .unwrap()
    }
    pub fn scene_json(&self) -> String {
        json!({"entities":{fixture::OWNER:{"components":{"engine.input_map@1":map()}}}}).to_string()
    }
    pub fn step(&mut self, input: &str) {
        self.engine
            .step(serde_json::from_str(input).unwrap())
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
    pub fn consume(&mut self) -> bool {
        let mut consumed = false;
        self.engine = self
            .engine
            .edited_candidate(|w| {
                consumed = w.take_buffered_press("game", "confirm")?.is_some();
                Ok(())
            })
            .unwrap();
        consumed
    }
}
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_input_contexts() -> String {
    fixture::run().to_string()
}
// Replay browser-captured logical frames, including explicit capture-reset events.
fn main() {
    let args: Vec<_> = std::env::args().collect();
    if args.len() == 2 {
        let events: Vec<Value> =
            serde_json::from_str(&std::fs::read_to_string(&args[1]).unwrap()).unwrap();
        let mut probe = InputProbe::new();
        let mut saved = None;
        let mut states = Vec::<Value>::new();
        for event in events {
            match event["op"].as_str().unwrap() {
                "step" => {
                    let input: InputState = serde_json::from_value(event["input"].clone()).unwrap();
                    probe.step(&serde_json::to_string(&input).unwrap());
                }
                "save" => saved = Some(probe.save_json()),
                "load" => probe.load_json(saved.as_ref().unwrap()),
                "consume" => {
                    assert_eq!(probe.consume(), event["result"].as_bool().unwrap());
                }
                _ => panic!("Unknown replay operation"),
            }
            states.push(serde_json::from_str::<Value>(&probe.state_json()).unwrap());
        }
        println!(
            "{}",
            json!({"passed":true,"browser_replay":true,"states":states})
        );
    } else {
        println!("{}", run_input_contexts());
    }
}
