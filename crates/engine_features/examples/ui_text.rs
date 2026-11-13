//! Engine-only exact font/layout observation fixture; no game behavior.
use engine_core::EngineBuilder;
use engine_features::{
    FeaturesPlugin, UI, UI_IMAGE, UI_LAYOUT, UI_TEXT, UiLayoutRequest, UiText, UiTextSpan,
    UiTextWrap, measure_ui_text, resolve_world_ui_layout,
};
use engine_model::Scene;
use serde_json::json;
use std::collections::BTreeMap;

#[cfg(not(target_arch = "wasm32"))]
#[path = "../../engine_core/examples/support/allocation_counter.rs"]
mod allocation_counter;
#[cfg(not(target_arch = "wasm32"))]
#[global_allocator]
static ALLOCATOR: allocation_counter::CountingAllocator = allocation_counter::CountingAllocator;
#[cfg(not(target_arch = "wasm32"))]
#[path = "support/ui_text_bench.rs"]
mod bench;

fn fixture() -> Result<engine_core::Engine, String> {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin)?;
    let root = "81000000-0000-4000-9000-000000000001";
    let a = "81000000-0000-4000-9000-000000000002";
    let b = "81000000-0000-4000-9000-000000000003";
    let c = "81000000-0000-4000-9000-000000000004";
    let source = json!({"schema_version":1,"id":"81000000-0000-4000-9000-000000000999","label":"Measured UI engine fixture","entities":{
        root:{"label":"Grid","parent":null,"components":{
            UI:{"rect":[4,4,400,240]},UI_LAYOUT:{"direction":"grid","columns":[1,2],"gap":8,"padding":[4,4,4,4],"align":"stretch","overflow":"scroll","width":{"kind":"percent","value":95}}
        }},
        a:{"label":"Text","parent":null,"components":{
            UI:{"text":"Measured Unicode: café, WWW, iii, Москва.\nRepeated words wrap with stable metrics.","rect":[0,0,100,20]},UI_LAYOUT:{"parent":root,"height":{"kind":"auto","value":0}},UI_TEXT:{"line_height":1.25,"letter_spacing":0.375}
        }},
        c:{"label":"Tinted aligned panel","parent":null,"components":{
            UI:{"text":"Centered label","rect":[12,12,240,100]},
            UI_LAYOUT:{"padding":[10,8,20,8]},UI_TEXT:{"vertical_align":"center"},
            "engine.ui_progress@1":{"value":0.35,"direction":"up","color":[0.5,0.8,1,0.5]},
            UI_IMAGE:{"texture":"a".repeat(64),"size":[4,4],"source":[0,0,4,4],"tint":[0.25,1,0.5,0.5]}
        }},
        b:{"label":"Rich","parent":null,"components":{
            UI:{"rect":[0,0,100,20]},UI_LAYOUT:{"parent":root,"height":{"kind":"auto","value":0}},UI_TEXT:{"spans":[{"text":"Bold text ","bold":true},{"text":"italic underline wraps across lines","italic":true,"underline":true,"font_size":24,"color":[0.8,0.2,0.4,1]}]}
        }}
    }});
    let scene = Scene::from_json_with_registry(&source.to_string(), builder.model_registry())
        .map_err(|e| format!("{e:?}"))?;
    builder.build(scene, 17)
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_ui_text() -> String {
    let run = || -> Result<serde_json::Value, String> {
        let mut engine = fixture()?;
        let root = "81000000-0000-4000-9000-000000000001";
        let checkpoint = engine.checkpoint()?;
        let mut layouts = Vec::new();
        for viewport in [[320., 568.], [740., 390.], [375.5, 667.25], [1280., 800.]] {
            for scroll in [0., 83.5, 100000.] {
                layouts.push(resolve_world_ui_layout(
                    engine.world(),
                    &UiLayoutRequest {
                        device: None,
                        viewport,
                        scroll: BTreeMap::from([(root.into(), [0., scroll])]),
                    },
                )?);
            }
        }
        let mut measured = Vec::new();
        for width in [0., 43.25, 100., 400.] {
            for wrap in [UiTextWrap::None, UiTextWrap::Word, UiTextWrap::Character] {
                measured.push(measure_ui_text(
                    &UiText {
                        wrap,
                        line_height: 1.,
                        max_lines: 4,
                        spans: vec![UiTextSpan {
                            text: "AV fi\tΩ café e\u{301} \u{10ffff}\n\n".into(),
                            bold: true,
                            ..Default::default()
                        }],
                        ..Default::default()
                    },
                    "",
                    19.5,
                    [1.; 4],
                    width,
                )?);
            }
        }
        if engine.checkpoint()? != checkpoint {
            return Err("Read-only text/layout mutated engine state".into());
        }
        let mut restored = engine.restored_candidate(checkpoint.clone())?;
        let mut continuation = Vec::new();
        for _ in 0..6 {
            engine.step(engine_core::InputState::default())?;
            restored.step(engine_core::InputState::default())?;
            let current = engine.checkpoint()?;
            if restored.checkpoint()? != current {
                return Err("Text fixture save continuation differs".into());
            }
            continuation.push(current);
        }
        Ok(
            json!({"layouts":layouts,"measurements":measured,"checkpoint":checkpoint,"unchanged":true,"continuation":continuation,"font":engine_features::ui_font_family()}),
        )
    };
    match run() {
        Ok(value) => json!({"ok":true,"result":value}).to_string(),
        Err(error) => json!({"ok":false,"error":error}).to_string(),
    }
}
fn main() {
    #[cfg(not(target_arch = "wasm32"))]
    if std::env::args().any(|arg| arg == "--bench") {
        println!("{}", bench::run().expect("UI benchmark must pass"));
        return;
    }
    println!("{}", run_ui_text());
}
