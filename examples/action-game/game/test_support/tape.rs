use engine_core::InputState;
use serde::Deserialize;
use std::path::Path;

#[derive(Deserialize)]
struct RecordedInputs {
    actions: Vec<InputState>,
}

pub fn mission() -> Vec<InputState> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../tests/mission.scenario.json");
    let source = std::fs::read(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()));
    serde_json::from_slice::<RecordedInputs>(&source)
        .unwrap_or_else(|error| panic!("{}: {error}", path.display()))
        .actions
}
