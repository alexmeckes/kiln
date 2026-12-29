use super::*;
use engine_core::{Engine, EngineBuilder};
use engine_features::{FeaturesPlugin, UiCollection, UiOption, UiValue, UiWidgetState};
use serde_json::json;
const OWNER: &str = "d6000000-0000-4000-8000-000000000001";
fn fixture() -> Engine {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin).unwrap();
    let collection = UiCollection {
        presentation: None,
        items: (0..1000)
            .map(|i| UiOption {
                id: format!("item-{i}"),
                label: format!("Item {i}"),
                disabled: i == 12,
            })
            .collect(),
        columns: 4,
        row_height: 32.,
        max_selected: 4,
    };
    builder.build(serde_json::from_value(json!({"schema_version":1,"id":"d6000000-0000-4000-8000-000000000000","label":"Native collection fixture","entities":{
        OWNER:{"label":"Collection","parent":null,"components":{"engine.ui@1":{"rect":[8,8,304,160],"color":[1,1,1,1],"background":[0.1,0.1,0.1,1]},"engine.ui_widget@1":{"control":{"kind":"collection","collection":collection}}}}
    }})).unwrap(),1).unwrap()
}
fn render(ui: &mut NativeUi, engine: &Engine) -> NativeUiFrame {
    ui.render_frame(
        engine.world(),
        320,
        180,
        &Default::default(),
        &Default::default(),
        0,
    )
    .unwrap()
    .clone()
}
fn commit(ui: &mut NativeUi, engine: &mut Engine) {
    let input = ui.take_input(engine.world()).unwrap();
    engine.step(input).unwrap();
    render(ui, engine);
}
fn value(engine: &Engine) -> engine_features::UiCollectionValue {
    let UiValue::Collection(value) = &engine.world().get::<UiWidgetState>(OWNER).unwrap().value
    else {
        panic!()
    };
    value.clone()
}
#[test]
fn collection_native_paints_bounded_cells_and_routes_keyboard_scroll_save() {
    let mut engine = fixture();
    let mut ui = NativeUi::new();
    let first = render(&mut ui, &engine);
    assert_eq!(ui.nodes[OWNER].collection_cells.len(), 20);
    assert_eq!(
        ui.nodes[OWNER].collection_cells[12].1.fragments[0].color[3],
        0.45
    );
    assert_eq!(
        ui.nodes[OWNER].collection_cells[0].1.fragments[0].color[3],
        1.
    );
    ui.key("Tab", true, false, false);
    assert_eq!(ui.focused(), Some(OWNER));
    ui.key("End", true, false, false);
    ui.key("Space", true, false, false);
    commit(&mut ui, &mut engine);
    assert_eq!(value(&engine).selected, ["item-999"]);
    assert_ne!(first.rgba, ui.frame.rgba);
    assert!(ui.nodes[OWNER].collection_cells.len() <= 128);
    let save = engine.checkpoint().unwrap();
    ui.pointer_move([30., 40.]);
    ui.scroll([0., -320.]);
    commit(&mut ui, &mut engine);
    assert_ne!(engine.checkpoint().unwrap(), save);
    engine.restore(save.clone()).unwrap();
    ui.cancel_input();
    render(&mut ui, &engine);
    assert_eq!(engine.checkpoint().unwrap(), save);
    assert_eq!(value(&engine).selected, ["item-999"]);
}
#[test]
fn recycled_native_cell_cannot_receive_old_press() {
    let mut engine = fixture();
    let mut ui = NativeUi::new();
    render(&mut ui, &engine);
    ui.pointer_move([30., 25.]);
    ui.pointer_button(true);
    ui.scroll([0., 320.]);
    render(&mut ui, &engine);
    ui.pointer_button(false);
    commit(&mut ui, &mut engine);
    assert!(value(&engine).selected.is_empty());
    ui.pointer_button(true);
    ui.pointer_button(false);
    commit(&mut ui, &mut engine);
    assert_eq!(value(&engine).selected, ["item-40"]);
}
#[test]
fn collection_touch_selects_only_on_release_and_cancel_discards_press() {
    let mut engine = fixture();
    let mut ui = NativeUi::new();
    render(&mut ui, &engine);
    ui.touch(1, TouchPhase::Started, [30., 25.]);
    ui.touch(1, TouchPhase::Cancelled, [30., 25.]);
    commit(&mut ui, &mut engine);
    assert!(value(&engine).selected.is_empty());
    ui.touch(2, TouchPhase::Started, [30., 25.]);
    ui.touch(2, TouchPhase::Ended, [30., 25.]);
    commit(&mut ui, &mut engine);
    assert_eq!(value(&engine).selected, ["item-0"]);
}

const TARGET: &str = "d6000000-0000-4000-8000-000000000002";
fn draggable_fixture() -> Engine {
    let e = fixture();
    let mut scene = e.world().scene().unwrap();
    let owner = scene.entities.get_mut(OWNER).unwrap();
    owner.components.get_mut(engine_features::UI).unwrap()["rect"] = json!([8, 8, 304, 96]);
    owner.components.insert(
        engine_features::UI_DRAG_SOURCE.into(),
        json!({"payload":{"kind":"item","value":""}}),
    );
    scene.entities.insert(
        TARGET.into(),
        serde_json::from_value(json!({"label":"Target","parent":null,"components":{
            "engine.ui@1":{"rect":[8,120,304,48]},"engine.ui_drop_target@1":{"accepts":["item"]}
        }}))
        .unwrap(),
    );
    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin).unwrap();
    builder.build(scene, 1).unwrap()
}
#[test]
fn collection_drag_keeps_identity_across_recycling_and_clicks_still_select() {
    let mut engine = draggable_fixture();
    let mut ui = NativeUi::new();
    render(&mut ui, &engine);
    ui.pointer_move([30., 25.]);
    ui.pointer_button(true);
    ui.pointer_button(false);
    commit(&mut ui, &mut engine);
    assert_eq!(value(&engine).selected, ["item-0"]);
    ui.pointer_button(true);
    ui.scroll([0., 320.]);
    commit(&mut ui, &mut engine);
    ui.pointer_move([30., 140.]);
    ui.pointer_button(false);
    commit(&mut ui, &mut engine);
    let events = &engine
        .world()
        .resource::<engine_features::UiDragEvents>()
        .unwrap()
        .events;
    assert_eq!(events.last().unwrap().payload.value, "item-0");
    assert_eq!(events.last().unwrap().target.as_deref(), Some(TARGET));
    assert_eq!(value(&engine).selected, ["item-0"]);
}
#[test]
fn collection_touch_drag_and_load_discard_have_no_selection_side_effects() {
    let mut engine = draggable_fixture();
    let mut ui = NativeUi::new();
    render(&mut ui, &engine);
    ui.touch(1, TouchPhase::Started, [30., 25.]);
    ui.touch(1, TouchPhase::Ended, [30., 25.]);
    commit(&mut ui, &mut engine);
    assert_eq!(value(&engine).selected, ["item-0"]);
    ui.touch_at(2, TouchPhase::Started, [30., 25.], 0);
    ui.collection_touch_command(
        &ui.frame.layout.clone(),
        None,
        engine_features::UiCollectionTouchCommand::Frame { elapsed_ms: 350 },
    );
    ui.touch_at(2, TouchPhase::Moved, [30., 140.], 360);
    ui.touch_at(2, TouchPhase::Ended, [30., 140.], 370);
    commit(&mut ui, &mut engine);
    assert_eq!(
        engine
            .world()
            .resource::<engine_features::UiDragEvents>()
            .unwrap()
            .events
            .last()
            .unwrap()
            .target
            .as_deref(),
        Some(TARGET)
    );
    let saved = engine.checkpoint().unwrap();
    ui.pointer_move([30., 25.]);
    ui.pointer_button(true);
    ui.pointer_move([30., 140.]);
    engine.restore(saved).unwrap();
    ui.cancel_input();
    render(&mut ui, &engine);
    ui.pointer_button(false);
    commit(&mut ui, &mut engine);
    assert!(
        engine
            .world()
            .resource::<engine_features::UiDragEvents>()
            .unwrap()
            .events
            .is_empty()
    );
    assert_eq!(value(&engine).selected, ["item-0"]);
}

fn item_destination_fixture() -> Engine {
    let engine = draggable_fixture();
    engine
        .edited_candidate(|world| {
            let widget = world
                .get::<engine_features::UiWidget>(OWNER)
                .unwrap()
                .clone();
            world.insert(TARGET, widget)?;
            world
                .get_mut::<engine_features::UiDropTarget>(TARGET)
                .unwrap()
                .item_axis = Some(engine_features::UiDropAxis::Vertical);
            world.insert(
                OWNER,
                engine_features::UiDropTarget {
                    accepts: vec!["item".into()],
                    disabled: false,
                    item_axis: Some(engine_features::UiDropAxis::Horizontal),
                },
            )
        })
        .unwrap()
}
#[test]
fn native_item_destinations_sample_same_collection_and_scrolled_target() {
    let mut engine = item_destination_fixture();
    let mut ui = NativeUi::new();
    render(&mut ui, &engine);
    ui.pointer_move([30., 25.]);
    ui.pointer_button(true);
    ui.pointer_move([120., 25.]);
    ui.pointer_button(false);
    commit(&mut ui, &mut engine);
    let drop = engine
        .world()
        .resource::<engine_features::UiDragEvents>()
        .unwrap()
        .events
        .last()
        .unwrap();
    assert_eq!(drop.target.as_deref(), Some(OWNER));
    assert_eq!(drop.destination.as_ref().unwrap().item.id, "item-1");
    assert_eq!(
        drop.destination.as_ref().unwrap().placement,
        engine_features::UiDropPlacement::Onto
    );
    assert!(value(&engine).selected.is_empty());
    ui.pointer_move([30., 25.]);
    ui.pointer_button(true);
    ui.pointer_move([30., 137.]);
    ui.scroll([0., 64.]);
    commit(&mut ui, &mut engine);
    ui.pointer_button(false);
    commit(&mut ui, &mut engine);
    let drop = engine
        .world()
        .resource::<engine_features::UiDragEvents>()
        .unwrap()
        .events
        .last()
        .unwrap();
    assert_eq!(drop.target.as_deref(), Some(TARGET));
    assert_eq!(drop.destination.as_ref().unwrap().item.id, "item-8");
}
#[test]
fn native_touch_item_destination_rejects_queued_source_replacement() {
    let mut engine = item_destination_fixture();
    let mut ui = NativeUi::new();
    render(&mut ui, &engine);
    ui.touch_at(1, TouchPhase::Started, [30., 25.], 0);
    ui.collection_touch_command(
        &ui.frame.layout.clone(),
        None,
        engine_features::UiCollectionTouchCommand::Frame { elapsed_ms: 350 },
    );
    ui.touch_at(1, TouchPhase::Moved, [30., 137.], 360);
    ui.touch_at(1, TouchPhase::Ended, [30., 137.], 370);
    engine = engine
        .edited_candidate(|world| {
            let widget = world.get::<engine_features::UiWidget>(TARGET).unwrap();
            let engine_features::UiWidgetKind::Collection { collection } = &widget.control else {
                panic!()
            };
            let mut items = collection.items.clone();
            items.reverse();
            let (widget, state) = engine_features::replace_ui_collection_items(
                widget,
                world.get::<UiWidgetState>(TARGET).unwrap(),
                items,
                world.tick(),
            )?;
            world.insert(TARGET, widget)?;
            world.insert(TARGET, state)
        })
        .unwrap();
    commit(&mut ui, &mut engine);
    assert!(
        engine
            .world()
            .resource::<engine_features::UiDragEvents>()
            .unwrap()
            .events
            .iter()
            .all(|e| e.kind != engine_features::UiDragEventKind::Drop)
    );
}

#[test]
fn native_drag_feedback_paints_without_ticking_and_resets_on_load() {
    let engine = item_destination_fixture();
    let mut ui = NativeUi::new();
    render(&mut ui, &engine);
    ui.pointer_move([30., 25.]);
    ui.pointer_button(true);
    let checkpoint = engine.checkpoint().unwrap();
    ui.pointer_move([120., 25.]);
    let frame = render(&mut ui, &engine);
    let feedback = ui.drag.feedback.as_ref().unwrap();
    assert_eq!(feedback.caption, "item-0");
    assert_eq!(
        feedback
            .target
            .as_ref()
            .unwrap()
            .destination
            .as_ref()
            .unwrap()
            .item
            .id,
        "item-1"
    );
    let pixel = ((61 * frame.width + 140) * 4) as usize;
    assert!(frame.rgba[pixel + 3] > 0);
    assert_eq!(engine.checkpoint().unwrap(), checkpoint);
    ui.cancel_input();
    let cleared = render(&mut ui, &engine);
    assert!(ui.drag.feedback.is_none());
    assert_ne!(
        &frame.rgba[pixel..pixel + 4],
        &cleared.rgba[pixel..pixel + 4]
    );
}

#[test]
fn native_feedback_tracks_uncommitted_target_scroll() {
    let engine = item_destination_fixture();
    let mut ui = NativeUi::new();
    render(&mut ui, &engine);
    let checkpoint = engine.checkpoint().unwrap();
    ui.pointer_move([30., 25.]);
    ui.pointer_button(true);
    ui.pointer_move([30., 137.]);
    render(&mut ui, &engine);
    assert_eq!(
        ui.drag
            .feedback
            .as_ref()
            .unwrap()
            .target
            .as_ref()
            .unwrap()
            .destination
            .as_ref()
            .unwrap()
            .item
            .id,
        "item-0"
    );
    ui.scroll([0., 64.]);
    render(&mut ui, &engine);
    assert_eq!(
        ui.drag
            .feedback
            .as_ref()
            .unwrap()
            .target
            .as_ref()
            .unwrap()
            .destination
            .as_ref()
            .unwrap()
            .item
            .id,
        "item-8"
    );
    assert_eq!(checkpoint, engine.checkpoint().unwrap());
    ui.pointer_button(false);
    assert!(ui.drag.feedback.is_none());
}

#[test]
fn native_swipe_coasts_without_dragging_and_load_clears_inertia() {
    let mut engine = draggable_fixture();
    let mut ui = NativeUi::new();
    render(&mut ui, &engine);
    ui.touch_at(1, TouchPhase::Started, [30., 80.], 0);
    ui.touch_at(1, TouchPhase::Moved, [30., 20.], 30);
    ui.touch_at(1, TouchPhase::Ended, [30., 20.], 40);
    ui.render_frame(
        engine.world(),
        320,
        180,
        &Default::default(),
        &Default::default(),
        56,
    )
    .unwrap();
    assert_eq!(
        ui.collection_touch.phase,
        engine_features::UiCollectionTouchPhase::Coast
    );
    let input = ui.take_input(engine.world()).unwrap();
    engine.step(input).unwrap();
    assert!(value(&engine).selected.is_empty());
    assert_ne!(value(&engine).anchor.as_deref(), Some("item-0"));
    assert!(
        engine
            .world()
            .resource::<engine_features::UiDragEvents>()
            .unwrap()
            .events
            .is_empty()
    );
    let save = engine.checkpoint().unwrap();
    ui.clear_input();
    engine.restore(save.clone()).unwrap();
    ui.render_frame(
        engine.world(),
        320,
        180,
        &Default::default(),
        &Default::default(),
        1000,
    )
    .unwrap();
    assert_eq!(
        ui.collection_touch.phase,
        engine_features::UiCollectionTouchPhase::Idle
    );
    assert_eq!(save, engine.checkpoint().unwrap());
    assert!(ui.take_input(engine.world()).unwrap().messages.is_empty());
}

#[test]
fn rich_cells_paint_images_text_and_clear_recycled_slots() {
    let engine = fixture();
    let engine=engine.edited_candidate(|world| {
        let widget=world.get::<engine_features::UiWidget>(OWNER).unwrap();
        let engine_features::UiWidgetKind::Collection{collection}=&widget.control else {panic!()};
        let mut collection=collection.clone();
        collection.presentation=Some(serde_json::from_value(json!({"items":{"item-0":{"secondary":"Rare","badge":"×2","image":{"texture":"a".repeat(64),"size":[2,2],"source":[0,0,2,2]}}},"style":{"font_size":12}})).unwrap());
        let (widget,state)=engine_features::replace_ui_collection(widget,world.get::<UiWidgetState>(OWNER).unwrap(),collection,world.tick())?;
        world.insert(OWNER,widget)?;world.insert(OWNER,state)
    }).unwrap();
    let mut ui = NativeUi::new();
    assert!(
        ui.render(engine.world(), 320, 180)
            .unwrap_err()
            .contains("not admitted")
    );
    let images = [(
        "a".repeat(64),
        std::sync::Arc::new(NativeUiImage {
            width: 2,
            height: 2,
            rgba: [0, 255, 0, 255].repeat(4),
        }),
    )]
    .into();
    let saved = engine.checkpoint().unwrap();
    let frame = ui
        .render_with_images(engine.world(), 320, 180, &images)
        .unwrap()
        .clone();
    let pixel = ((16 * 320 + 16) * 4) as usize;
    assert_eq!(&frame.rgba[pixel..pixel + 4], &[0, 255, 0, 255]);
    assert_eq!(
        ui.nodes[OWNER].collection_cells[0]
            .0
            .presentation
            .as_ref()
            .unwrap()
            .texts
            .len(),
        3
    );
    ui.pointer_move([30., 25.]);
    ui.scroll([0., 32.]);
    let frame = ui
        .render_with_images(engine.world(), 320, 180, &images)
        .unwrap();
    assert_ne!(&frame.rgba[pixel..pixel + 4], &[0, 255, 0, 255]);
    assert!(
        frame.layout.elements[OWNER]
            .collection
            .as_ref()
            .unwrap()
            .cells[0]
            .presentation
            .is_some()
    );
    let first = &ui.nodes[OWNER].collection_cells[0].0;
    assert_eq!(first.id, "item-4");
    assert!(first.presentation.as_ref().unwrap().image.is_none());
    assert_eq!(engine.checkpoint().unwrap(), saved);
}

fn button_fixture(disabled: bool) -> Engine {
    fixture()
        .edited_candidate(|world| {
            let widget = world.get::<engine_features::UiWidget>(OWNER).unwrap();
            let engine_features::UiWidgetKind::Collection { collection } = &widget.control else {
                panic!()
            };
            let mut collection = collection.clone();
            collection.presentation = Some(
                serde_json::from_value(json!({
                    "buttons":[{"id":"buy","width":40,"inset":[2,2,2,2],"style":{"normal":{"background":[0.6,0.1,0.1,1]},"pressed":{"background":[0.1,0.6,0.1,1]},"focused":{"background":[0.1,0.1,0.6,1]}}}],
                    "items":{"item-0":{"buttons":{"buy":{"label":"10","disabled":disabled}}}}
                }))
                .unwrap(),
            );
            let (widget, state) = engine_features::replace_ui_collection(
                widget,
                world.get::<UiWidgetState>(OWNER).unwrap(),
                collection,
                world.tick(),
            )?;
            world.insert(OWNER, widget)?;
            world.insert(OWNER, state)
        })
        .unwrap()
}
fn button_point(ui: &NativeUi) -> [f32; 2] {
    let e = &ui.frame.layout.elements[OWNER];
    let cell = &e.collection.as_ref().unwrap().cells[0];
    let b = &cell.buttons[0];
    [
        e.rect[0] + cell.rect[0] + b.rect[0] + b.rect[2] / 2.,
        e.rect[1] + cell.rect[1] + b.rect[1] + b.rect[3] / 2.,
    ]
}
fn activations(ui: &mut NativeUi, engine: &Engine) -> Vec<engine_core::InputMessage> {
    ui.take_input(engine.world())
        .unwrap()
        .messages
        .into_iter()
        .filter(|m| m.channel == engine_features::UI_COLLECTION_ACTIVATE_CHANNEL)
        .collect()
}
#[test]
fn collection_button_mouse_and_keyboard_activate_without_selecting() {
    let engine = button_fixture(false);
    let mut ui = NativeUi::new();
    render(&mut ui, &engine);
    ui.pointer_move(button_point(&ui));
    assert!(ui.pointer_button(true));
    assert!(ui.pointer_button(false));
    let messages = activations(&mut ui, &engine);
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].payload["item"], "item-0");
    assert_eq!(messages[0].payload["button"], "buy");
    assert!(value(&engine).selected.is_empty());
    ui.key("Home", true, false, false);
    ui.key("ArrowRight", true, false, false);
    ui.key("Enter", true, false, false);
    assert_eq!(activations(&mut ui, &engine).len(), 1);
}
#[test]
fn collection_button_disabled_leave_and_touch_are_bounded() {
    for disabled in [false, true] {
        let engine = button_fixture(disabled);
        let mut ui = NativeUi::new();
        render(&mut ui, &engine);
        let point = button_point(&ui);
        ui.pointer_move(point);
        ui.pointer_button(true);
        ui.pointer_move([319., 179.]);
        ui.pointer_move(point);
        ui.pointer_button(false);
        assert!(activations(&mut ui, &engine).is_empty());
        ui.touch(1, TouchPhase::Started, point);
        ui.touch(1, TouchPhase::Ended, point);
        assert_eq!(activations(&mut ui, &engine).len(), usize::from(!disabled));
        assert!(value(&engine).selected.is_empty());
    }
}
#[test]
fn collection_button_capture_survives_price_update_but_not_structure_change() {
    let mut engine = button_fixture(false);
    let mut ui = NativeUi::new();
    render(&mut ui, &engine);
    ui.pointer_move(button_point(&ui));
    ui.pointer_button(true);
    engine = engine
        .edited_candidate(|world| {
            let mut widget = world
                .get::<engine_features::UiWidget>(OWNER)
                .unwrap()
                .clone();
            let engine_features::UiWidgetKind::Collection { collection } = &mut widget.control
            else {
                panic!()
            };
            let mut raw = serde_json::to_value(&collection.presentation).unwrap();
            raw["items"]["item-0"]["buttons"]["buy"]["label"] = json!("11");
            collection.presentation = serde_json::from_value(raw).unwrap();
            world.insert(OWNER, widget)
        })
        .unwrap();
    render(&mut ui, &engine);
    ui.pointer_button(false);
    assert_eq!(activations(&mut ui, &engine).len(), 1);
    ui.pointer_button(true);
    engine = engine
        .edited_candidate(|world| {
            let widget = world.get::<engine_features::UiWidget>(OWNER).unwrap();
            let engine_features::UiWidgetKind::Collection { collection } = &widget.control else {
                panic!()
            };
            let mut collection = collection.clone();
            collection.columns = 2;
            let (widget, state) = engine_features::replace_ui_collection(
                widget,
                world.get::<UiWidgetState>(OWNER).unwrap(),
                collection,
                world.tick(),
            )?;
            world.insert(OWNER, widget)?;
            world.insert(OWNER, state)
        })
        .unwrap();
    render(&mut ui, &engine);
    ui.pointer_button(false);
    assert!(activations(&mut ui, &engine).is_empty());
}

#[test]
fn collection_button_paints_mouse_press_and_transient_keyboard_focus() {
    let engine = button_fixture(false);
    let mut ui = NativeUi::new();
    render(&mut ui, &engine);
    let background = |ui: &NativeUi| {
        ui.nodes[OWNER].collection_cells[1]
            .0
            .presentation
            .as_ref()
            .unwrap()
            .paint
            .background
            .unwrap()
    };
    assert_eq!(background(&ui), [0.6, 0.1, 0.1, 1.]);
    ui.pointer_move(button_point(&ui));
    ui.pointer_button(true);
    render(&mut ui, &engine);
    assert_eq!(background(&ui), [0.1, 0.6, 0.1, 1.]);
    ui.pointer_button(false);
    ui.key("Home", true, false, false);
    ui.key("ArrowRight", true, false, false);
    render(&mut ui, &engine);
    assert_eq!(background(&ui), [0.1, 0.1, 0.6, 1.]);
    ui.key("ArrowDown", true, false, false);
    render(&mut ui, &engine);
    assert_eq!(background(&ui), [0.6, 0.1, 0.1, 1.]);
}

#[test]
fn collection_focus_paint_waits_for_a_key_without_changing_the_report() {
    let engine = button_fixture(false);
    let mut ui = NativeUi::new();
    render(&mut ui, &engine);
    let cell_border = |ui: &NativeUi| {
        let cell = &ui.nodes[OWNER].collection_cells[0].0;
        (
            cell.focused,
            cell.presentation.as_ref().unwrap().paint.border_width,
        )
    };
    let button_background = |ui: &NativeUi| {
        let button = &ui.nodes[OWNER].collection_cells[1].0;
        button.presentation.as_ref().unwrap().paint.background
    };
    ui.key("Tab", true, false, false);
    ui.key("Home", true, false, false);
    ui.key("ArrowRight", true, false, false);
    render(&mut ui, &engine);
    assert_eq!(cell_border(&ui), (true, Some(1.)));
    assert_eq!(button_background(&ui), Some([0.1, 0.1, 0.6, 1.]));
    // Press the row beside its button: focus stays on the same cell and button.
    let point = button_point(&ui);
    ui.pointer_move([point[0] - 60., point[1]]);
    ui.pointer_button(true);
    let frame = render(&mut ui, &engine);
    assert_eq!(cell_border(&ui), (false, Some(0.)));
    assert_eq!(button_background(&ui), Some([0.6, 0.1, 0.1, 1.]));
    let report = frame.layout.elements[OWNER].collection.as_ref().unwrap();
    assert!(report.cells[0].focused, "the report keeps real focus");
}

#[test]
fn collection_button_touch_press_paints_and_scroll_cancels() {
    let engine = button_fixture(false);
    let mut ui = NativeUi::new();
    render(&mut ui, &engine);
    let point = button_point(&ui);
    ui.touch_at(7, TouchPhase::Started, point, 0);
    render(&mut ui, &engine);
    let background = |ui: &NativeUi| {
        ui.nodes[OWNER].collection_cells[1]
            .0
            .presentation
            .as_ref()
            .unwrap()
            .paint
            .background
            .unwrap()
    };
    assert_eq!(background(&ui), [0.1, 0.6, 0.1, 1.]);
    ui.touch_at(7, TouchPhase::Moved, [point[0], point[1] + 12.], 0);
    render(&mut ui, &engine);
    assert_ne!(background(&ui), [0.1, 0.6, 0.1, 1.]);
    ui.touch_at(7, TouchPhase::Ended, [point[0], point[1] + 12.], 0);
    assert!(activations(&mut ui, &engine).is_empty());
}

#[test]
fn collection_button_keyboard_focus_does_not_retarget_after_external_item_focus() {
    let mut engine = button_fixture(false)
        .edited_candidate(|world| {
            let engine_features::UiWidgetKind::Collection { collection } = &mut world
                .get_mut::<engine_features::UiWidget>(OWNER)
                .unwrap()
                .control
            else {
                unreachable!()
            };
            let presentation = collection.presentation.as_mut().unwrap();
            let row = presentation.items["item-0"].clone();
            presentation.items.insert("item-1".into(), row);
            Ok(())
        })
        .unwrap();
    let mut ui = NativeUi::new();
    render(&mut ui, &engine);
    ui.key("Tab", true, false, false);
    ui.key("ArrowRight", true, false, false);
    for item in ["item-1", "item-0"] {
        engine = engine
            .edited_candidate(|world| {
                let state = world.get_mut::<UiWidgetState>(OWNER).unwrap();
                let UiValue::Collection(value) = &mut state.value else {
                    unreachable!()
                };
                value.focused = Some(item.into());
                state.revision += 1;
                Ok(())
            })
            .unwrap();
        render(&mut ui, &engine);
        ui.key("Enter", true, false, false);
        assert!(activations(&mut ui, &engine).is_empty(), "{item}");
    }
    ui.key("ArrowRight", true, false, false);
    ui.key("Enter", true, false, false);
    let messages = activations(&mut ui, &engine);
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].payload["item"], "item-0");
}
#[test]
#[ignore = "measurement: run with --release --nocapture"]
fn bitmap_collection_frame_cost() {
    const FONT: &str = "d6000000-0000-4000-8000-0000000000f0";
    let atlas = "a".repeat(64);
    let glyphs = (' '..='~')
        .chain(['\u{a1}'])
        .enumerate()
        .map(|(i, c)| {
            json!({"char":c.to_string(),"source":[(i % 16) * 8,(i / 16) * 8,6,8],"offset":[0,-7],"advance":7})
        })
        .collect::<Vec<_>>();
    assert_eq!(glyphs.len(), 96);
    let text = json!({"bitmap":{"font":FONT,"scale":1},"line_height":1.0});
    let items = (0..200)
        .map(|i| json!({"id":format!("item-{i}"),"label":format!("Item {i}")}))
        .collect::<Vec<_>>();
    let presented = (0..200)
        .map(|i| {
            (
                format!("item-{i}"),
                json!({"secondary":"Rare","buttons":{"buy":{"label":"10"}}}),
            )
        })
        .collect::<serde_json::Map<_, _>>();
    let mut entities = json!({
        FONT:{"label":"Font","parent":null,"components":{"engine.ui_bitmap_font@1":{
            "name":"Cost fixture","texture":atlas,"size":[128,64],"line_height":10,"baseline":8,
            "glyphs":glyphs,"fallback":"?","license":"x".repeat(4096)
        }}},
        OWNER:{"label":"Collection","parent":null,"components":{
            "engine.ui@1":{"rect":[8,8,400,320],"color":[1,1,1,1],"background":[0.1,0.1,0.1,1]},
            "engine.ui_text@1":text,
            "engine.ui_widget@1":{"control":{"kind":"collection","collection":{
                "items":items,"columns":4,"row_height":32,"max_selected":4,
                "presentation":{
                    "buttons":[{"id":"buy","width":40,"inset":[2,2,2,2]}],
                    "items":presented,"style":{"font_size":12}
                }
            }}}
        }}
    });
    for i in 0..60 {
        entities[format!("d6000000-0000-4000-8000-0000000001{i:02}")] = json!({
            "label":format!("Label {i}"),"parent":null,"components":{
                "engine.ui@1":{"kind":"text","text":format!("Label {i}: 1234"),"rect":[420 + (i % 2) * 100,8 + (i / 2) * 20,96,16]},
                "engine.ui_text@1":text
            }
        });
    }
    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin).unwrap();
    let mut engine = builder
        .build(
            serde_json::from_value(json!({"schema_version":1,"id":"d6000000-0000-4000-8000-000000000000","label":"Bitmap cost fixture","entities":entities}))
                .unwrap(),
            1,
        )
        .unwrap();
    let images = [(
        atlas,
        std::sync::Arc::new(NativeUiImage {
            width: 128,
            height: 64,
            rgba: vec![255; 128 * 64 * 4],
        }),
    )]
    .into();
    let mut ui = NativeUi::new();
    let draw = |ui: &mut NativeUi, engine: &Engine| {
        ui.render_frame(engine.world(), 640, 720, &images, &Default::default(), 0)
            .unwrap();
    };
    draw(&mut ui, &engine);
    // 40 visible cells, each followed by its button.
    assert_eq!(ui.nodes[OWNER].collection_cells.len(), 80);
    let started = std::time::Instant::now();
    for _ in 0..200 {
        let input = ui.take_input(engine.world()).unwrap();
        engine.step(input).unwrap();
        draw(&mut ui, &engine);
    }
    println!(
        "bitmap_collection_frame_cost: {:.3} ms/round",
        started.elapsed().as_secs_f64() * 1000. / 200.
    );
}
