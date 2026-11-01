//! The existing UI-controls fixture under full and focused application assembly.
//! Counts actual idle callbacks; does not interpret busy-machine wall-clock time.
use engine_core::{Engine, EngineBuilder, InputState, input_contexts::*};
use engine_features::*;
use engine_model::{EntityDef, Scene};
use serde_json::{Value, json};
use std::collections::BTreeMap;

#[path = "support/tween_bundles.rs"]
mod tween_bundles;

fn id(index: u32) -> String {
    format!("b9000000-0000-4000-8000-{index:012}")
}
fn input_map() -> InputMap {
    InputMap {
        pointer_lock: false,
        bindings: vec![
            InputBinding::Keyboard {
                code: "Enter".into(),
                action: "confirm".into(),
                value: 1.,
            },
            InputBinding::Keyboard {
                code: "Escape".into(),
                action: "pause".into(),
                value: 1.,
            },
        ],
    }
}
fn scene() -> Result<Scene, String> {
    let mut source: Scene = serde_json::from_str(include_str!(
        "../../../scripts/fixtures/ui-controls.scene.json"
    ))
    .map_err(|e| e.to_string())?;
    source.entities.insert(
        id(90),
        EntityDef {
            label: "Explicit input map".into(),
            parent: None,
            components: BTreeMap::from([(
                INPUT_MAP.into(),
                serde_json::to_value(input_map()).map_err(|e| e.to_string())?,
            )]),
        },
    );
    Ok(source)
}
fn builder(focused: bool) -> Result<EngineBuilder, String> {
    let mut builder = EngineBuilder::new();
    if focused {
        builder.add_plugin(UiPlugin)?.add_plugin(InputPlugin)?;
    } else {
        builder.add_plugin(FeaturesPlugin)?;
    }
    builder.register_action("confirm", "Fixture confirm", 0., 1.)?;
    builder.enable_player_controls("pause")?;
    builder.add_plugin(InputContextsPlugin {
        default_context: "controls".into(),
        contexts: vec![InputContext {
            name: "controls".into(),
            actions: ["confirm".into()].into(),
            modal: false,
            buffer_samples: 8,
        }],
    })?;
    Ok(builder)
}
fn edit(entity: u32, revision: u64, value: UiValue) -> Result<engine_core::InputMessage, String> {
    ui_edit_message(
        &id(entity),
        UiEdit {
            expected_revision: revision,
            value,
        },
    )
}
fn inputs() -> Result<Vec<InputState>, String> {
    let edits = vec![
        vec![
            edit(1, 0, UiValue::Text("Zoë 🎮".into()))?,
            edit(2, 0, UiValue::Toggle(true))?,
            edit(3, 0, UiValue::Number(0.7))?,
            edit(4, 0, UiValue::Selection("high".into()))?,
            edit(
                5,
                0,
                UiValue::Selections(vec!["map".into(), "torch".into()]),
            )?,
            ui_locale_message(
                &id(11),
                UiLocaleEdit {
                    expected_revision: 0,
                    selected: "fr".into(),
                },
            )?,
        ],
        vec![
            edit(1, 0, UiValue::Text("stale".into()))?,
            edit(3, 1, UiValue::Number(0.75))?,
            edit(6, 0, UiValue::Text("forged".into()))?,
            edit(7, 0, UiValue::Toggle(true))?,
        ],
        vec![ui_locale_message(
            &id(11),
            UiLocaleEdit {
                expected_revision: 1,
                selected: "de".into(),
            },
        )?],
        vec![edit(1, 1, UiValue::Text("discarded while paused".into()))?],
        vec![],
        vec![edit(1, 1, UiValue::Text("Resumed".into()))?],
        vec![edit(1, 2, UiValue::Text("Final".into()))?],
        vec![],
    ];
    let keys = [
        Some("Enter"),
        Some("Enter"),
        None,
        Some("Escape"),
        None,
        Some("Escape"),
        Some("Enter"),
        None,
    ];
    edits
        .into_iter()
        .zip(keys)
        .map(|(messages, key)| {
            let sample = InputSample {
                keys: key.into_iter().map(str::to_owned).collect(),
                ..Default::default()
            };
            let mut input = map_input(&input_map(), &sample)?;
            input.messages = messages;
            Ok(input)
        })
        .collect()
}
fn observe(engine: &Engine) -> Result<Value, String> {
    let checkpoint = engine.checkpoint()?;
    let layout = resolve_world_ui_layout(
        engine.world(),
        &UiLayoutRequest {
            device: None,
            viewport: [640., 540.],
            scroll: Default::default(),
        },
    )?;
    if engine.checkpoint()? != checkpoint {
        return Err("Read-only layout changed state".into());
    }
    Ok(json!({"checkpoint":checkpoint,"snapshot":engine.snapshot()?,"layout":layout}))
}
fn variant(focused: bool) -> Result<Value, String> {
    let builder = builder(focused)?;
    let catalog = builder.catalog();
    let mut engine = builder.build(scene()?, 17)?;
    let checkpoint_bytes = serde_json::to_vec(&engine.checkpoint()?)
        .map_err(|e| e.to_string())?
        .len();
    let mut samples = vec![observe(&engine)?];
    let mut idle_callbacks = Vec::new();
    for _ in 0..8 {
        let mut untraced = engine.restored_candidate(engine.checkpoint()?)?;
        let (result, trace) = engine.step_traced(InputState::default());
        result?;
        untraced.step(InputState::default())?;
        if engine.checkpoint()? != untraced.checkpoint()? {
            return Err("Work observation changed state".into());
        }
        idle_callbacks.push(trace.into_iter().map(|row| row.system).collect::<Vec<_>>());
        samples.push(observe(&engine)?);
    }
    for (index, input) in inputs()?.into_iter().enumerate() {
        let mut restored = engine.restored_candidate(engine.checkpoint()?)?;
        engine.advance(2, input.clone())?;
        restored.advance(2, input)?;
        if engine.checkpoint()? != restored.checkpoint()? {
            return Err("Saved UI/input continuation differs".into());
        }
        if (index == 3 || index == 4)
            && engine
                .world()
                .get::<UiWidgetState>(&id(1))
                .unwrap()
                .revision
                != 1
        {
            return Err("Paused UI consumed an edit".into());
        }
        samples.push(observe(&engine)?);
    }
    let final_widget = engine.world().get::<UiWidgetState>(&id(1)).unwrap();
    if final_widget.value != UiValue::Text("Final".into()) || final_widget.revision != 3 {
        return Err("Edits, stale guards or first-tick message delivery changed".into());
    }
    if !world_localization(engine.world(), &id(10))?
        .unwrap()
        .used_fallback
    {
        return Err("Expected explicit locale fallback".into());
    }
    Ok(json!({"catalog":catalog,"samples":samples,"metrics":{
        "components":catalog["components"].as_object().unwrap().len(),
        "resources":catalog["resources"].as_object().unwrap().len(),
        "systems":catalog["systems"].as_array().unwrap().len(),
        "initial_checkpoint_bytes":checkpoint_bytes,
        "idle_callbacks":idle_callbacks,
        "save_continuation_boundaries":8,
    }}))
}
fn run() -> Result<Value, String> {
    let full = variant(false)?;
    let focused = variant(true)?;
    for (a, b) in full["samples"]
        .as_array()
        .unwrap()
        .iter()
        .zip(focused["samples"].as_array().unwrap())
    {
        for key in ["scene", "events", "tick", "seed", "fault"] {
            if a["snapshot"][key] != b["snapshot"][key] {
                return Err(format!("Selected UI/input {key} differs between bundles"));
            }
        }
        if a["layout"] != b["layout"] {
            return Err("UI layout differs between bundles".into());
        }
        for (name, value) in b["snapshot"]["resources"].as_object().unwrap() {
            if &a["snapshot"]["resources"][name] != value {
                return Err(format!("Selected resource {name} differs between bundles"));
            }
        }
    }
    Ok(
        json!({"passed":true,"scope":"Complete CPU native/Wasm traces; cross-bundle UI/input behavior and deterministic work counts, not GPU or frame-time evidence","full":full,"focused":focused}),
    )
}
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_ui_input_bundles() -> String {
    match run() {
        Ok(result) => json!({"ok":true,"result":result}).to_string(),
        Err(error) => json!({"ok":false,"error":error}).to_string(),
    }
}
#[cfg(not(target_arch = "wasm32"))]
fn main() {
    if std::env::args().any(|arg| arg == "--tweens") {
        println!("{}", run_ui_tween_bundles());
    } else {
        println!("{}", run_ui_input_bundles());
    }
}
#[cfg(target_arch = "wasm32")]
fn main() {}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_ui_tween_bundles() -> String {
    match tween_bundles::run() {
        Ok(result) => json!({"ok":true,"result":result}).to_string(),
        Err(error) => json!({"ok":false,"error":error}).to_string(),
    }
}
