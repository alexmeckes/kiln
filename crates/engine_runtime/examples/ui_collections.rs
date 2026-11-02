//! Collection stress fixture built from the existing UI lab, using the default factory.
use engine_core::InputState;
use engine_features::*;
use engine_runtime::Simulation;
use serde_json::{Value, json};
#[path = "support/ui_collection_buttons.rs"]
mod button_trial;
#[path = "support/ui_collection_destinations.rs"]
mod destination_trial;
#[path = "support/ui_collection_drag.rs"]
mod drag_trial;
#[path = "support/ui_collection_presentation.rs"]
mod presentation_trial;
#[path = "support/ui_collection_touch.rs"]
mod touch_trial;
const DROP: &str = "41000000-0000-4000-8000-000000000203";
const LIST: &str = "41000000-0000-4000-8000-000000000201";
const GRID: &str = "41000000-0000-4000-8000-000000000202";
fn declaration(columns: usize) -> UiCollection {
    UiCollection {
        presentation: None,
        items: (0..1000)
            .map(|i| UiOption {
                id: format!("item-{i}"),
                label: format!("Item {i:04}"),
                disabled: i == 12,
            })
            .collect(),
        columns,
        row_height: 32.,
        max_selected: 4,
    }
}
fn scene() -> Result<engine_model::Scene, String> {
    let mut scene: engine_model::Scene =
        serde_json::from_str(include_str!("../../../examples/ui.scene.json"))
            .map_err(|e| e.to_string())?;
    scene
        .entities
        .retain(|id, _| id == "41000000-0000-4000-8000-000000000001");
    for (id, columns, x, width) in [(LIST, 1, 20, 220), (GRID, 4, 260, 520)] {
        scene.entities.insert(id.into(),serde_json::from_value(json!({"label":"Virtual collection","parent":null,"components":{
            UI:{"text":"1000 items","rect":[x,80,width,224],"background":[0.05,0.1,0.15,1],"color":[0.9,0.95,1,1],"font_size":16},
            UI_WIDGET:{"control":{"kind":"collection","collection":declaration(columns)}}, UI_TEXT:{"wrap":"none"}
        }})).map_err(|e|e.to_string())?);
    }
    scene.entities.get_mut(GRID).unwrap().components.insert(
        UI_DRAG_SOURCE.into(),
        json!({"payload":{"kind":"item","value":""}}),
    );
    for (id, axis) in [(LIST, "vertical"), (GRID, "horizontal")] {
        scene.entities.get_mut(id).unwrap().components.insert(
            UI_DROP_TARGET.into(),
            json!({"accepts":["item"],"item_axis":axis}),
        );
    }
    scene.entities.insert(
        DROP.into(),
        serde_json::from_value(json!({"label":"Drop item","parent":null,"components":{
            UI:{"text":"Drop item here","rect":[260,340,300,80],"background":[0.1,0.3,0.2,1]},
            UI_DROP_TARGET:{"accepts":["item"]}
        }}))
        .map_err(|e| e.to_string())?,
    );
    Ok(scene)
}
fn value(sim: &Simulation, id: &str) -> UiCollectionValue {
    let UiValue::Collection(value) = &sim.engine().world().get::<UiWidgetState>(id).unwrap().value
    else {
        panic!()
    };
    value.clone()
}
fn input(sim: &Simulation, id: &str, command: UiCollectionCommand) -> Result<InputState, String> {
    let widget = sim.engine().world().get::<UiWidget>(id).unwrap();
    let UiWidgetKind::Collection { collection } = &widget.control else {
        panic!()
    };
    let state = sim.engine().world().get::<UiWidgetState>(id).unwrap();
    let next = collection.command(
        &value(sim, id),
        [if id == LIST { 220. } else { 520. }, 224.],
        command,
    )?;
    Ok(InputState {
        messages: vec![ui_edit_message(
            id,
            UiEdit {
                expected_revision: state.revision,
                value: UiValue::Collection(next),
            },
        )?],
        ..Default::default()
    })
}
fn run() -> Result<Value, String> {
    let scene = scene()?;
    let mut sim = Simulation::new(scene.clone(), 17)?;
    let mut cases = drag_trial::run(&scene)?;
    cases.extend(destination_trial::run(&scene)?);
    cases.push(destination_trial::feedback_trial(&scene)?);
    for columns in [1, 4, 8] {
        let c = declaration(columns);
        let initial = c.initial_value();
        let view = c.view(&initial, [520., 224.])?;
        if view.cells.len() != 7 * columns {
            return Err("Visible cell count differs".into());
        }
        cases.push(json!({"name":format!("bounded_{columns}_columns"),"view":view}));
    }
    let before = sim.try_checkpoint()?;
    let ui = resolve_world_ui_layout(
        sim.engine().world(),
        &UiLayoutRequest {
            device: None,
            viewport: [800., 600.],
            scroll: Default::default(),
        },
    )?;
    if ui.elements.len() != 4 || sim.try_checkpoint()? != before {
        return Err("Projection changed world or expanded UI entities".into());
    }
    for (id, command) in [
        (LIST, UiCollectionCommand::Scroll { delta: 16001. }),
        (GRID, UiCollectionCommand::Key { code: "End".into() }),
        (
            GRID,
            UiCollectionCommand::Key {
                code: "Space".into(),
            },
        ),
    ] {
        let input = input(&sim, id, command)?;
        sim.engine_mut().step(input)?;
    }
    if value(&sim, GRID).selected != ["item-999"] {
        return Err("End/Space failed".into());
    }
    let saved = sim.save_game("Collection position")?;
    let command = input(
        &sim,
        GRID,
        UiCollectionCommand::Key {
            code: "ArrowUp".into(),
        },
    )?;
    sim.engine_mut().step(command.clone())?;
    let expected = sim.try_checkpoint()?;
    let mut restored = Simulation::new(scene.clone(), 17)?;
    restored.load_game(saved)?;
    restored.engine_mut().step(command)?;
    if restored.try_checkpoint()? != expected {
        return Err("Save continuation differs".into());
    }
    cases.push(json!({"name":"save_continuation","checkpoint":expected}));
    let old = input(
        &sim,
        GRID,
        UiCollectionCommand::Select {
            id: "item-500".into(),
        },
    )?;
    *sim.engine_mut() = sim.engine().edited_candidate(|world| {
        let mut items = declaration(4).items;
        items.reverse();
        let (widget, state) = replace_ui_collection_items(
            world.get::<UiWidget>(GRID).unwrap(),
            world.get::<UiWidgetState>(GRID).unwrap(),
            items,
            world.tick(),
        )?;
        world.insert(GRID, widget)?;
        world.insert(GRID, state)
    })?;
    sim.engine_mut().step(old)?;
    let state = sim.engine().world().get::<UiWidgetState>(GRID).unwrap();
    if state.last_edit.as_ref().unwrap().accepted || value(&sim, GRID).selected != ["item-999"] {
        return Err("Old source edit was admitted".into());
    }
    cases.push(json!({"name":"reorder_preserves_identity_rejects_stale_edit","checkpoint":sim.try_checkpoint()?}));
    touch_trial::run(&scene, &mut cases)?;
    let reordered = sim.try_checkpoint()?;
    *sim.engine_mut() = sim.engine().edited_candidate(|world| {
        let UiWidgetKind::Collection { collection } = &world.get::<UiWidget>(GRID).unwrap().control
        else {
            panic!()
        };
        let items = collection
            .items
            .iter()
            .filter(|i| i.id != "item-999")
            .cloned()
            .collect();
        let (widget, state) = replace_ui_collection_items(
            world.get::<UiWidget>(GRID).unwrap(),
            world.get::<UiWidgetState>(GRID).unwrap(),
            items,
            world.tick(),
        )?;
        world.insert(GRID, widget)?;
        world.insert(GRID, state)
    })?;
    if !value(&sim, GRID).selected.is_empty() {
        return Err("Removed selected ID retained".into());
    }
    cases.push(json!({"name":"removal_cleans_selection","checkpoint":sim.try_checkpoint()?}));
    let presented = presentation_trial::run(&scene, &mut cases)?;
    let mut result = button_trial::run(&scene, &mut cases)?;
    let base = json!({"passed":true,"presented":presented,"scene":scene,"initial":before,"reordered":reordered,"changed_destination":destination_trial::changed_target(&scene)?,"cases":cases,"scope":"1000-item fixed-height lists/grids; exact checkpoints and shared projection. Device checks are separate."});
    result
        .as_object_mut()
        .unwrap()
        .extend(base.as_object().unwrap().clone());
    Ok(result)
}
#[wasm_bindgen::prelude::wasm_bindgen]
pub fn collection_trial() -> Result<String, String> {
    serde_json::to_string(&run()?).map_err(|e| e.to_string())
}
#[cfg(not(target_arch = "wasm32"))]
fn main() {
    match collection_trial() {
        Ok(json) => println!("{json}"),
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1)
        }
    }
}
#[cfg(target_arch = "wasm32")]
fn main() {}
