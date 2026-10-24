use super::*;
use engine_core::{Engine, EngineBuilder, EntityBatch};
use engine_features::{FeaturesPlugin, UiFocusScope, UiState};
use serde_json::json;

const ANCHOR: &str = "d5000000-0000-4000-8000-000000000001";
const POPUP: &str = "d5000000-0000-4000-8000-000000000002";
const MODAL: &str = "d5000000-0000-4000-8000-000000000003";
fn fixture() -> (Engine, engine_model::Scene) {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin).unwrap();
    builder
        .register_action("inspect", "Fixture inspection", 0., 1.)
        .unwrap();
    let scene: engine_model::Scene = serde_json::from_value(json!({"schema_version":1,
        "id":"d5000000-0000-4000-8000-000000000000","label":"Native popup adapter", "entities":{
        ANCHOR:{"label":"Item","parent":null,"components":{
            "engine.ui@1":{"kind":"button","action":"inspect","text":"Item","rect":[260,130,52,32],"background":[0.2,0.3,0.4,1]}}},
        POPUP:{"label":"Description","parent":null,"components":{
            "engine.ui@1":{"text":"Details","rect":[0,0,100,40],"z_index":10,"background":[0.8,0.1,0.1,1]},
            "engine.ui_layout@1":{"parent":ANCHOR},
            "engine.ui_popup@1":{"anchor":ANCHOR,"delay_ms":500,"placement":"bottom"}}},
        MODAL:{"label":"Modal","parent":null,"components":{
            "engine.ui@1":{"text":"Modal","rect":[10,10,80,40],"visible":false},
            "engine.ui_focus_scope@1":{"active":false,"modal":true}}}
    }})).unwrap();
    (builder.build(scene.clone(), 1).unwrap(), scene)
}
fn render(ui: &mut NativeUi, engine: &Engine, time: u64) -> NativeUiFrame {
    ui.render_frame(
        engine.world(),
        320,
        180,
        &Default::default(),
        &Default::default(),
        time,
    )
    .unwrap()
    .clone()
}
fn visible(frame: &NativeUiFrame) -> bool {
    frame.layout.elements.get(POPUP).is_some_and(|e| e.visible)
}
#[test]
fn native_tooltips_follow_hover_focus_delay_and_paint_without_ticking() {
    let (engine, _) = fixture();
    let checkpoint = serde_json::to_value(engine.checkpoint().unwrap()).unwrap();
    let mut ui = NativeUi::new();
    assert!(!visible(&render(&mut ui, &engine, 0)));
    ui.pointer_move([280., 145.]);
    assert!(!visible(&render(&mut ui, &engine, 10)));
    assert!(!visible(&render(&mut ui, &engine, 509)));
    let frame = render(&mut ui, &engine, 510);
    assert!(visible(&frame));
    let r = frame.layout.elements[POPUP].rect;
    assert!(r[1] < frame.layout.elements[ANCHOR].rect[1]);
    assert!(r[0] >= 4. && r[0] + r[2] <= 316.);
    let pixel = (((r[1] + r[3] - 2.) as usize * 320) + (r[0] + r[2] - 2.) as usize) * 4;
    assert_eq!(&frame.rgba[pixel..pixel + 4], &[204, 26, 26, 255]);
    ui.pointer_leave();
    assert!(!visible(&render(&mut ui, &engine, 511)));
    ui.key("Tab", true, false, false);
    assert_eq!(ui.focused(), Some(ANCHOR));
    assert!(!visible(&render(&mut ui, &engine, 600)));
    assert!(visible(&render(&mut ui, &engine, 1100)));
    assert!(ui.take_input(engine.world()).unwrap().messages.is_empty());
    assert_eq!(
        serde_json::to_value(engine.checkpoint().unwrap()).unwrap(),
        checkpoint
    );
}
#[test]
fn native_tooltips_drop_modal_lifetime_and_load_observations() {
    let (mut engine, scene) = fixture();
    let checkpoint = engine.checkpoint().unwrap();
    let mut ui = NativeUi::new();
    render(&mut ui, &engine, 0);
    ui.pointer_move([280., 145.]);
    render(&mut ui, &engine, 10);
    assert!(visible(&render(&mut ui, &engine, 510)));
    engine = engine
        .edited_candidate(|world| {
            world.get_mut::<UiFocusScope>(MODAL).unwrap().active = true;
            world.get_mut::<UiElement>(MODAL).unwrap().visible = true;
            world.get_mut::<UiState>(MODAL).unwrap().visible = true;
            Ok(())
        })
        .unwrap();
    assert!(!visible(&render(&mut ui, &engine, 511)));
    engine = engine.restored_candidate(checkpoint.clone()).unwrap();
    ui.clear_input();
    assert!(!visible(&render(&mut ui, &engine, 0)));
    ui.pointer_move([280., 145.]);
    render(&mut ui, &engine, 1);
    assert!(!visible(&render(&mut ui, &engine, 500)));
    assert!(visible(&render(&mut ui, &engine, 501)));
    engine = engine
        .edited_candidate(|world| {
            world.apply_entity_batch(EntityBatch {
                despawn: [ANCHOR.into(), POPUP.into()].into(),
                ..Default::default()
            })?;
            world.apply_entity_batch(EntityBatch {
                spawn: [ANCHOR, POPUP]
                    .into_iter()
                    .map(|id| (id.into(), scene.entities[id].clone()))
                    .collect(),
                ..Default::default()
            })?;
            Ok(())
        })
        .unwrap();
    assert!(!visible(&render(&mut ui, &engine, 502)));
    assert!(visible(&render(&mut ui, &engine, 1002)));
    ui.cancel_input();
    assert!(!visible(&render(&mut ui, &engine, 0)));
    ui.pointer_move([280., 145.]);
    render(&mut ui, &engine, 1);
    assert!(!visible(&render(&mut ui, &engine, 500)));
    assert!(visible(&render(&mut ui, &engine, 501)));
}

#[test]
fn native_touch_clears_mouse_hover_and_only_focus_can_reveal_a_tooltip() {
    let (engine, _) = fixture();
    let mut ui = NativeUi::new();
    render(&mut ui, &engine, 0);
    ui.pointer_move([280., 145.]);
    render(&mut ui, &engine, 1);
    assert!(visible(&render(&mut ui, &engine, 501)));
    assert!(!ui.touch(1, TouchPhase::Started, [1., 1.]));
    assert!(!visible(&render(&mut ui, &engine, 502)));
    ui.touch(1, TouchPhase::Ended, [1., 1.]);
    assert!(!visible(&render(&mut ui, &engine, 1002)));
    assert_eq!(ui.focused(), None);
    // An eligible tap can still establish keyboard/controller-style focus.
    assert!(ui.touch(2, TouchPhase::Started, [280., 145.]));
    ui.touch(2, TouchPhase::Ended, [280., 145.]);
    assert_eq!(ui.focused(), Some(ANCHOR));
    assert!(!visible(&render(&mut ui, &engine, 1003)));
    assert!(visible(&render(&mut ui, &engine, 1503)));
}
