//! The shared UI focus call every browser harness that drives GameHostUi must provide.
//! Mirrors `WasmSimulation::ui_focus`: GameHostUi requires it whenever a layout report carries routing.
use serde::Deserialize;

#[derive(Deserialize)]
struct Request {
    report: engine_features::UiFocusObservation,
    state: engine_features::UiFocusState,
    command: engine_features::UiFocusCommand,
}

pub fn ui_focus(request_json: &str) -> Result<String, String> {
    let mut request: Request = serde_json::from_str(request_json).map_err(|e| e.to_string())?;
    let focused = engine_features::ui_focus_observation_transition(
        &request.report,
        &mut request.state,
        request.command,
    );
    serde_json::to_string(&serde_json::json!({"state": request.state, "focused": focused}))
        .map_err(|e| e.to_string())
}
