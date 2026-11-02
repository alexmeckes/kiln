use engine_core::{EngineBuilder, InputState, Plugin};
use engine_features::*;
use engine_model::Scene;
use serde_json::{Value, json};
use std::collections::BTreeMap;
pub const ARABIC: &[u8] = include_bytes!("../../assets/fonts/noto-arabic/NotoSansArabic.ttf");
pub const HEBREW: &[u8] = include_bytes!("../../assets/fonts/noto-hebrew/NotoSansHebrew.ttf");
pub const FONT: &str = "e6000000-0000-4000-8000-000000000001";
pub const LABEL: &str = "e6000000-0000-4000-8000-000000000002";
pub const LOCALE: &str = "e6000000-0000-4000-8000-000000000003";
pub fn scene() -> Scene {
    serde_json::from_value(json!({"schema_version":1,"id":"e6000000-0000-4000-8000-000000000000","label":"Shaped text fixture","entities":{
        FONT:{"label":"Authored Arabic font","parent":null,"components":{UI_FONT:prepare_ui_font(ARABIC,include_str!("../../assets/fonts/noto-arabic/OFL.txt")).unwrap()}},
        LABEL:{"label":"Localized shaped label","parent":null,"components":{
            UI:{"text":"مرحبا بالعالم 123","font_size":32,"rect":[8,8,300,110],"background":[0.1,0.1,0.15,1]},
            UI_TEXT:{"shaping":{"font":FONT,"direction":"auto"},"vertical_align":"end"},
            UI_LAYOUT:{"padding":[4,8,4,8],"height":{"kind":"px","value":110}},
            UI_LOCALIZED:{"catalog":LOCALE,"key":"items","arguments":{"n":"3"}}
        }},
        LOCALE:{"label":"Translation catalog","parent":null,"components":{UI_LOCALE:{"initial":"ar","fallbacks":["en"],"dictionaries":{
            "ar":{"items":{"count":"n","forms":{"zero":"لا عناصر ({n})","one":"عنصر واحد ({n})","two":"عنصران ({n})","few":"{n} عناصر","many":"{n} عنصرا","other":"{n} عنصر"}}},
            "en":{"items":{"count":"n","forms":{"one":"{n} item","other":"{n} items"}}}
        }}}}
    }})).unwrap()
}
pub fn builder() -> EngineBuilder {
    let mut b = EngineBuilder::new();
    FeaturesPlugin.build(&mut b).unwrap();
    b
}
pub fn conformance() -> Result<Value, String> {
    let mut reports = Vec::new();
    for (bytes, plain) in [
        (ARABIC, "مرحبا بالعالم 123"),
        (HEBREW, "שלום עולם 123"),
        (ui_font_bytes(false), "office e\u{301} AV ffi"),
    ] {
        let font = prepare_ui_font(bytes, "Fixture font; see source OFL notice")?;
        for width in [0., 60., 320.] {
            let text = UiText {
                shaping: Some(UiShaping {
                    font: FONT.into(),
                    direction: UiTextDirection::Auto,
                }),
                ..Default::default()
            };
            let report =
                measure_shaped_text(&text, plain, 24., [1.; 4], width, bytes, &font.sha256)?;
            if report.missing_glyphs != 0 {
                return Err(format!("Unexpected missing glyph in {plain}"));
            }
            reports.push(report);
        }
    }
    let source = scene();
    let mut run = builder().build(source.clone(), 7)?;
    let before = run.checkpoint()?;
    let mut layouts = Vec::new();
    for viewport in [[320., 568.], [740., 390.], [1280., 800.]] {
        let query = UiLayoutRequest {
            device: None,
            viewport,
            scroll: BTreeMap::new(),
        };
        let observed = resolve_world_ui_layout(run.world(), &query)?;
        if observed != resolve_ui_layout(&ui_scene(run.world())?, &query)? {
            return Err("Authored projection/live shaped reports differ".into());
        }
        layouts.push(observed);
    }
    if before != run.checkpoint()? {
        return Err("Layout changed checkpoint".into());
    }
    run.step(InputState {
        actions: BTreeMap::new(),
        messages: vec![ui_locale_message(
            LOCALE,
            UiLocaleEdit {
                expected_revision: 0,
                selected: "en".into(),
            },
        )?],
    })?;
    let checkpoint = run.checkpoint()?;
    let mut copy = builder().restore_checkpoint(
        source.clone(),
        serde_json::from_str(&serde_json::to_string(&checkpoint).unwrap()).unwrap(),
    )?;
    for _ in 0..3 {
        run.step(InputState::default())?;
        copy.step(InputState::default())?;
        if run.checkpoint()? != copy.checkpoint()? {
            return Err("Localized save continuation differs".into());
        }
    }
    Ok(
        json!({"measurements":reports,"layouts":layouts,"scene":source,"checkpoint":run.checkpoint()?,"restored":true}),
    )
}
