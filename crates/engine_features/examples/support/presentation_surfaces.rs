//! One shared small scene for native, Wasm and GPU/browser surface proofs.
#![allow(dead_code)]
use engine_core::{EngineBuilder, InputState};
use engine_features::*;
use engine_model::Scene;
use serde_json::{Value, json};
pub const SOURCE: &str = "e5100000-0000-4000-8000-000000000001";
pub const PANEL: &str = "e5100000-0000-4000-8000-000000000002";
pub const VIEW: &str = "e5100000-0000-4000-8000-000000000003";
pub const MASK_PARENT: &str = "e5100000-0000-4000-8000-000000000005";
pub const BUTTON: &str = "e5100000-0000-4000-8000-000000000004";
pub fn scene(color: [f32; 3]) -> Scene {
    serde_json::from_value(json!({"schema_version":1,"id":"e5100000-0000-4000-8000-000000000000","label":"Presentation surfaces fixture","entities":{
        SOURCE:{"label":"Secondary camera subject","parent":null,"components":{
            "engine.transform3d@1":{"translation":[10,0,0],"rotation":[0,0,0,1],"scale":[1,1,1]},"engine.shape@1":{"kind":"box","color":color},
            "engine.render_pipeline@1":{"environment":{"light_direction":[0,0,1],"light_color":[1,1,1],"ambient":[0.5,0.5,0.5],"fog_density":0,"shadows":false},"views":[{"id":"portrait","size":[128,128],"camera":{"projection":"orthographic","target":[10,0,0],"yaw":0,"pitch":0,"distance":8,"ortho_height":2},"rect":[0,0,1,1],"opacity":0}]}
        }},
        PANEL:{"label":"Panel behind viewport","parent":null,"components":{UI:{"kind":"panel","rect":[0,0,320,240],"background":[0.1,0.1,0.1,1]}}},
        VIEW:{"label":"Circular portrait","parent":null,"components":{UI:{"kind":"panel","rect":[0,0,128,128]},UI_LAYOUT:{"parent":MASK_PARENT},UI_VIEWPORT:{"view":"portrait"},UI_MASK:{"kind":"ellipse"}}},
        MASK_PARENT:{"label":"Rounded viewport crop","parent":null,"components":{UI:{"kind":"panel","rect":[20,20,100,128]},UI_MASK:{"kind":"rounded_rect","radius":12}}},
        BUTTON:{"label":"Masked toggle","parent":null,"components":{UI:{"kind":"panel","text":"","rect":[180,20,120,100],"background":[0.1,0.8,0.1,1]},UI_MASK:{"kind":"rounded_rect","radius":40},UI_WIDGET:{"control":{"kind":"toggle","initial":false}}}}
    }})).unwrap()
}
pub fn conformance() -> Result<Value, String> {
    let source = scene([1., 0., 0.]);
    let mut b = EngineBuilder::new();
    b.add_plugin(FeaturesPlugin)?;
    let mut e = b.build(source.clone(), 17)?;
    let mut frames = Vec::new();
    let mut reports = Vec::new();
    for viewport in [[320., 240.], [640., 480.], [200., 150.]] {
        e.step(InputState::default())?;
        let checkpoint = e.checkpoint()?;
        let restored = e.restored_candidate(
            serde_json::from_str(&serde_json::to_string(&checkpoint).unwrap()).unwrap(),
        )?;
        let request = UiLayoutRequest {
            device: None,
            viewport,
            scroll: Default::default(),
        };
        let layout = resolve_world_ui_layout(e.world(), &request)?;
        if layout != resolve_world_ui_layout(restored.world(), &request)? {
            return Err("Restored layout differs".into());
        }
        let surfaces = layout.view_surfaces(1.)?;
        reports.push(json!({"layout":layout,"surfaces":surfaces,"center":surfaces[0].point([84.,84.]),"corner":surfaces[0].point([21.,21.])}));
        frames.push(json!({"snapshot":e.snapshot()?,"checkpoint":checkpoint}));
    }
    Ok(json!({"scene":source,"frames":frames,"reports":reports,"exact_restore":true}))
}
