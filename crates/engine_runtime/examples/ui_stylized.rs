//! Shared presentation primitive oracle; no game rules or independent Cargo cache.
use engine_features::*;
use engine_runtime::Simulation;
use serde_json::{Value, json};
use std::collections::BTreeMap;
const BUTTON: &str = "81000000-0000-4000-8000-000000000001";
const FONT: &str = "81000000-0000-4000-8000-000000000003";
const LIST: &str = "81000000-0000-4000-8000-000000000005";
const ATLAS: &str = "acc334cff17808fd40f11032eeb504c588acb22340101e2ebb46f655ae307c8e";
fn scene() -> Result<engine_model::Scene, String> {
    let face = json!({"texture":ATLAS,"size":[16,8],"source":[8,0,8,8],"insets":[2,2,2,2]});
    let style = json!({"release_ms":120,"normal":{"color":[1,1,1,1],"face_image":face,"face_inset":[0,0,3,0],"text_outline":{"color":[0.05,0.05,0.1,1],"width":1},"text_shadow":{"color":[0.25,0.2,0.3,1],"offset":[0,1]}},"attention":{"face_offset":[0,-1]},"selected":{"color":[1,1,0.5,1]},"pressed":{"face_offset":[0,2],"face_inset":[1,-1,3,-1]},"released":{"face_offset":[0,-2]},"disabled":{"color":[0.4,0.4,0.4,1],"face_offset":[0,3]}});
    let mut s:engine_model::Scene=serde_json::from_value(json!({"schema_version":1,"id":"81000000-0000-4000-8000-000000000000","label":"Stylized UI acceptance","entities":{
 BUTTON:{"label":"Attention button","components":{UI:{"kind":"button","text":"AV 12?","action":"dash","rect":[16,16,120,34],"font_size":8},UI_TEXT:{"bitmap":{"font":FONT,"scale":2},"wrap":"none","line_height":1,"vertical_align":"center","align":"center"},UI_LAYOUT:{"padding":[2,2,5,2]},UI_STYLE:{"attention":true,"overrides":style},UI_IMAGE:{"texture":ATLAS,"size":[16,8],"source":[0,6,8,2]},UI_MOTION:{"offset":[0,0]}}},
 FONT:{"label":"Test bitmap font","components":{UI_BITMAP_FONT:{"name":"Authored acceptance glyphs","texture":ATLAS,"size":[16,8],"line_height":6,"baseline":5,"glyphs":[{"char":" ","source":[0,0,0,0],"offset":[0,0],"advance":2},{"char":"1","source":[0,0,3,5],"offset":[0,-5],"advance":4},{"char":"2","source":[0,0,3,5],"offset":[0,-5],"advance":4},{"char":"?","source":[4,0,3,5],"offset":[0,-5],"advance":4},{"char":"A","source":[0,0,3,5],"offset":[0,-5],"advance":4},{"char":"V","source":[0,0,3,5],"offset":[0,-5],"advance":4}],"kerning":[{"left":"A","right":"V","adjust":-1}],"fallback":"?","license":"Original authored geometric fixture glyphs and atlas. CC0."}}},
 "81000000-0000-4000-8000-000000000004":{"label":"UI grid","components":{UI_GRID:{"unit":"world","fallback_points":1.5}}},
 LIST:{"label":"Stable live-price collection","components":{UI:{"text":"Prices","rect":[16,110,280,96],"font_size":8},UI_TEXT:{"bitmap":{"font":FONT,"scale":2},"line_height":1,"wrap":"none"},UI_WIDGET:{"control":{"kind":"collection","collection":{"items":[{"id":"first","label":"AV"},{"id":"second","label":"AV"},{"id":"third","label":"AV"}],"columns":1,"row_height":32,"max_selected":0,"presentation":{"buttons":[{"id":"buy","width":80,"inset":[1,2,2,0],"style":style}],"items":{"first":{"buttons":{"buy":{"label":"12","attention":true}}},"second":{"buttons":{"buy":{"label":"12","selected":true}}},"third":{"buttons":{"buy":{"label":"12","disabled":true}}}}}}}}}}
 }})).map_err(|e|e.to_string())?;
    for (id, x, disabled, selected) in [
        ("81000000-0000-4000-8000-000000000006", 160, false, true),
        ("81000000-0000-4000-8000-000000000007", 16, true, false),
    ] {
        let mut e = s.entities[BUTTON].clone();
        e.label = if disabled { "Disabled" } else { "Selected" }.into();
        e.components.get_mut(UI).unwrap()["rect"] =
            json!([x, if disabled { 64 } else { 16 }, 120, 34]);
        let style = e.components.get_mut(UI_STYLE).unwrap();
        style["disabled"] = json!(disabled);
        style["selected"] = json!(selected);
        style["attention"] = json!(false);
        s.entities.insert(id.into(), e);
    }
    Ok(s)
}
fn run() -> Result<Value, String> {
    let scene = scene()?;
    let mut sim = Simulation::new(scene.clone(), 17)?;
    let initial = sim.try_checkpoint()?;
    let mut layouts = Vec::new();
    for device in [
        None,
        Some(UiLayoutDevice {
            surface: [1170, 2532],
            scale: 3.,
            pixel_k: Some(4),
            align: [-1, 0],
        }),
        Some(UiLayoutDevice {
            surface: [1280, 960],
            scale: 2.,
            pixel_k: None,
            align: [0; 2],
        }),
    ] {
        let request = UiLayoutRequest {
            viewport: [640., 480.],
            scroll: BTreeMap::new(),
            device,
        };
        let layout = resolve_world_ui_layout(sim.engine().world(), &request)?;
        layouts.push(json!({"request":request,"layout":layout}));
    }
    *sim.engine_mut() = sim.engine().edited_candidate(|world| {
        let widget = world.get::<UiWidget>(LIST).unwrap();
        let UiWidgetKind::Collection { collection } = &widget.control else {
            unreachable!()
        };
        let mut p = collection.presentation.clone().unwrap();
        p.items
            .get_mut("first")
            .unwrap()
            .buttons
            .get_mut("buy")
            .unwrap()
            .label = "21".into();
        let updated = update_ui_collection_presentation(widget, &BTreeMap::new(), Some(p))?;
        world.insert(LIST, updated)
    })?;
    let updated = sim.try_checkpoint()?;
    let mut moving = Simulation::new(scene.clone(), 17)?;
    *moving.engine_mut() = moving.engine().edited_candidate(|world| {
        start_tween(
            world,
            TweenRequest {
                target: SequenceTarget {
                    entity_id: BUTTON.into(),
                    property: "ui.offset".into(),
                    parameter: None,
                },
                end: SequenceValue::Vec2([0., -6.]),
                duration_ticks: 8,
                easing: SequenceEasing::BackOut { overshoot: 1.70158 },
                conflict: TweenConflict::Reject,
                clock: TweenClock::Gameplay,
                scope: None,
            },
        )?;
        Ok(())
    })?;
    moving
        .engine_mut()
        .advance(3, engine_core::InputState::default())?;
    let midpoint = moving.try_checkpoint()?;
    let mut restored = Simulation::new(scene.clone(), 17)?;
    restored.restore(midpoint.clone())?;
    let query = UiLayoutRequest {
        device: None,
        viewport: [640., 480.],
        scroll: BTreeMap::new(),
    };
    let mut motion = vec![
        json!({"checkpoint":midpoint,"layout":resolve_world_ui_layout(moving.engine().world(),&query)?}),
    ];
    for _ in 0..6 {
        moving
            .engine_mut()
            .step(engine_core::InputState::default())?;
        restored
            .engine_mut()
            .step(engine_core::InputState::default())?;
        if moving.try_checkpoint()? != restored.try_checkpoint()? {
            return Err("Grid motion mid-overshoot continuation diverged".into());
        }
        motion.push(json!({"checkpoint":moving.try_checkpoint()?,"layout":resolve_world_ui_layout(moving.engine().world(),&query)?}));
    }

    Ok(
        json!({"passed":true,"scene":scene,"initial":initial,"updated":updated,"layouts":layouts,"motion":motion,"scope":"Shared faces, bitmap metrics, grid device facts and stable price-update checkpoints. GPU and device evidence are separate."}),
    )
}
#[wasm_bindgen::prelude::wasm_bindgen]
pub fn stylized_trial() -> Result<String, String> {
    serde_json::to_string(&run()?).map_err(|e| e.to_string())
}
#[cfg(not(target_arch = "wasm32"))]
fn main() {
    match stylized_trial() {
        Ok(value) => println!("{value}"),
        Err(error) => {
            eprintln!("{error}");
            std::process::exit(1)
        }
    }
}
#[cfg(target_arch = "wasm32")]
fn main() {}
