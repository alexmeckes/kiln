//! Exact native/Wasm typed device input, locale resolution and checkpoint fixture.
use engine_core::{EngineBuilder, InputState};
use engine_features::*;
use engine_model::Scene;
use serde_json::json;
fn id(index: u32) -> String {
    format!("b9000000-0000-4000-8000-{index:012}")
}
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_ui_widgets() -> String {
    let run = || -> Result<serde_json::Value, String> {
        let mut builder = EngineBuilder::new();
        builder.add_plugin(FeaturesPlugin)?;
        let scene: Scene = serde_json::from_str(include_str!(
            "../../../scripts/fixtures/ui-controls.scene.json"
        ))
        .map_err(|e| e.to_string())?;
        let mut engine = ui_preview_builder(builder)?.build(scene.clone(), 17)?;
        let mut reports = Vec::new();
        let samples = vec![
            InputState {
                messages: vec![
                    ui_edit_message(
                        &id(1),
                        UiEdit {
                            expected_revision: 0,
                            value: UiValue::Text("Zoë 🎮".into()),
                        },
                    )?,
                    ui_edit_message(
                        &id(2),
                        UiEdit {
                            expected_revision: 0,
                            value: UiValue::Toggle(true),
                        },
                    )?,
                    ui_edit_message(
                        &id(3),
                        UiEdit {
                            expected_revision: 0,
                            value: UiValue::Number(0.7),
                        },
                    )?,
                    ui_edit_message(
                        &id(4),
                        UiEdit {
                            expected_revision: 0,
                            value: UiValue::Selection("high".into()),
                        },
                    )?,
                    ui_edit_message(
                        &id(5),
                        UiEdit {
                            expected_revision: 0,
                            value: UiValue::Selections(vec!["map".into(), "torch".into()]),
                        },
                    )?,
                    ui_locale_message(
                        &id(11),
                        UiLocaleEdit {
                            expected_revision: 0,
                            selected: "fr".into(),
                        },
                    )?,
                ],
                ..Default::default()
            },
            InputState {
                messages: vec![
                    ui_edit_message(
                        &id(1),
                        UiEdit {
                            expected_revision: 0,
                            value: UiValue::Text("stale".into()),
                        },
                    )?,
                    ui_edit_message(
                        &id(3),
                        UiEdit {
                            expected_revision: 1,
                            value: UiValue::Number(0.75),
                        },
                    )?,
                    ui_edit_message(
                        &id(6),
                        UiEdit {
                            expected_revision: 0,
                            value: UiValue::Text("forged".into()),
                        },
                    )?,
                    ui_edit_message(
                        &id(7),
                        UiEdit {
                            expected_revision: 0,
                            value: UiValue::Toggle(true),
                        },
                    )?,
                ],
                ..Default::default()
            },
            InputState {
                messages: vec![ui_locale_message(
                    &id(11),
                    UiLocaleEdit {
                        expected_revision: 1,
                        selected: "de".into(),
                    },
                )?],
                ..Default::default()
            },
        ];
        for input in &samples {
            let checkpoint = engine.checkpoint()?;
            let mut restored = engine.restored_candidate(checkpoint)?;
            engine.advance(2, input.clone())?;
            restored.advance(2, input.clone())?;
            if engine.checkpoint()? != restored.checkpoint()? {
                return Err("UI continuation differs after restore".into());
            }
            let before = engine.checkpoint()?;
            let layout = resolve_world_ui_layout(
                engine.world(),
                &UiLayoutRequest {
                    device: None,
                    viewport: [640., 540.],
                    scroll: Default::default(),
                },
            )?;
            if engine.checkpoint()? != before {
                return Err("UI layout mutated checkpoint".into());
            }
            reports.push(json!({"checkpoint":before,"layout":layout}));
        }
        if engine
            .world()
            .get::<UiWidgetState>(&id(1))
            .unwrap()
            .revision
            != 1
        {
            return Err("Stale edit was not rejected".into());
        }
        if !world_localization(engine.world(), &id(10))?
            .unwrap()
            .used_fallback
        {
            return Err("Expected explicit fallback".into());
        }
        Ok(json!({"reports":reports,"inputs":samples,"scene":scene,"passed":true}))
    };
    match run() {
        Ok(result) => json!({"ok":true,"result":result}).to_string(),
        Err(error) => json!({"ok":false,"error":error}).to_string(),
    }
}
fn main() {
    println!("{}", run_ui_widgets());
}
