//! Fresh-author composition over the existing UI drag fixture; no separate game/cache.
#[path = "support/inventory_trial.rs"]
mod fixture;
use engine_core::{EntityBatch, InputState};
use engine_features::{
    UiDragCommand, UiDragState, UiLayoutRequest, resolve_world_ui_layout, ui_drag_transition,
};
use engine_runtime::Simulation;
use fixture::{Inventory, id};
use serde_json::{Value, json};
use std::collections::BTreeMap;

fn require(ok: bool, message: &str) -> Result<(), String> {
    if ok { Ok(()) } else { Err(message.into()) }
}
fn inventory(sim: &Simulation) -> Inventory {
    sim.engine()
        .world()
        .resource::<Inventory>()
        .unwrap()
        .clone()
}
fn layout(sim: &Simulation) -> Result<engine_features::UiLayoutReport, String> {
    resolve_world_ui_layout(
        sim.engine().world(),
        &UiLayoutRequest {
            viewport: [800., 600.],
            scroll: BTreeMap::new(),
        },
    )
}
fn action(sim: &mut Simulation, name: &str) -> Result<(), String> {
    sim.engine_mut().step(InputState {
        actions: BTreeMap::from([(name.into(), 1.)]),
        ..Default::default()
    })
}
fn command(
    sim: &mut Simulation,
    state: &mut UiDragState,
    cmd: UiDragCommand,
) -> Result<InputState, String> {
    let before = sim.try_checkpoint()?;
    let output = ui_drag_transition(&layout(sim)?, state, cmd);
    require(
        before == sim.try_checkpoint()?,
        "Drag recognition mutated state",
    )?;
    let input = InputState {
        messages: output.messages,
        ..Default::default()
    };
    if !input.messages.is_empty() {
        sim.engine_mut().step(input.clone())?;
    }
    Ok(input)
}
fn start(sim: &mut Simulation, state: &mut UiDragState, n: u32) -> Result<(), String> {
    let r = layout(sim)?.elements[&id(n)].rect;
    command(
        sim,
        state,
        UiDragCommand::Down {
            entity: id(n),
            pointer: "mouse".into(),
            point: [r[0] + 10., r[1] + 10.],
        },
    )?;
    command(
        sim,
        state,
        UiDragCommand::Move {
            pointer: "mouse".into(),
            point: [r[0] + 30., r[1] + 10.],
        },
    )?;
    require(state.dragging, "Source did not start dragging")
}
fn release(sim: &mut Simulation, state: &mut UiDragState, n: u32) -> Result<InputState, String> {
    let r = layout(sim)?.elements[&id(n)].rect;
    command(
        sim,
        state,
        UiDragCommand::Up {
            pointer: "mouse".into(),
            point: [r[0] + 30., r[1] + 20.],
        },
    )
}
fn run() -> Result<Value, String> {
    let scene = fixture::scene()?;
    let mut sim = Simulation::from_builder(fixture::application()?, scene.clone(), 1)?;
    let mut device = UiDragState::default();
    let mut cases = Vec::new();
    let initial = sim.try_checkpoint()?;
    let report = layout(&sim)?;
    require(
        report.focus_order.contains(&id(101)),
        "Draggable inventory item missing from keyboard focus order",
    )?;
    cases.push(json!({"name":"drag_source_focusable","focus_order":report.focus_order}));
    action(&mut sim, "inspect_potion")?;
    require(
        inventory(&sim).inspected == "potion",
        "Inspect fallback did not update",
    )?;
    cases.push(json!({"name":"explicit_inspect_fallback","state":inventory(&sim)}));
    start(&mut sim, &mut device, 102)?;
    release(&mut sim, &mut device, 103)?;
    require(
        !inventory(&sim).equipped && !inventory(&sim).pending && inventory(&sim).transfers == 0,
        "Potion changed equipment",
    )?;
    cases.push(json!({"name":"game_rejects_incompatible_item","state":inventory(&sim)}));
    start(&mut sim, &mut device, 101)?;
    release(&mut sim, &mut device, 3)?;
    require(
        !inventory(&sim).pending && inventory(&sim).transfers == 0,
        "Wrong-kind target changed inventory",
    )?;
    cases.push(json!({"name":"typed_target_rejection","state":inventory(&sim)}));
    start(&mut sim, &mut device, 101)?;
    let old = release(&mut sim, &mut device, 103)?;
    require(
        inventory(&sim).pending && !inventory(&sim).equipped,
        "Sword drop did not open confirmation",
    )?;
    let modal = layout(&sim)?;
    require(
        modal.routing.active_modal.as_deref() == Some(id(110).as_str()),
        "Confirmation did not own modal routing",
    )?;
    require(
        modal.focus_order == vec![id(111), id(112)],
        "Modal allowed covered focus",
    )?;
    let pending_save = sim.save_game("pending sword")?;
    action(&mut sim, "equip_cancel")?;
    require(
        !inventory(&sim).pending && inventory(&sim).transfers == 0,
        "Cancelled transfer applied",
    )?;
    cases.push(json!({"name":"cancel_modal_transaction","state":inventory(&sim)}));
    sim.load_game(pending_save.clone())?;
    action(&mut sim, "equip_confirm")?;
    let equipped = sim.try_checkpoint()?;
    require(
        inventory(&sim).equipped && inventory(&sim).transfers == 1,
        "Confirmed transfer did not apply once",
    )?;
    let mut restored = Simulation::from_builder(fixture::application()?, scene.clone(), 1)?;
    restored.load_game(pending_save)?;
    action(&mut restored, "equip_confirm")?;
    require(
        restored.try_checkpoint()? == equipped,
        "Pending save continuation differs",
    )?;
    sim.engine_mut().step(old)?;
    action(&mut sim, "equip_confirm")?;
    require(
        inventory(&sim).transfers == 1,
        "Repeated drop/confirm transferred twice",
    )?;
    cases.push(json!({"name":"equip_exactly_once_and_pending_save_continuation","state":inventory(&sim),"checkpoint":sim.try_checkpoint()?}));
    let equipped_save = sim.save_game("equipped sword")?;
    action(&mut sim, "unequip")?;
    require(
        !inventory(&sim).equipped && inventory(&sim).transfers == 2,
        "Unequip did not return item",
    )?;
    sim.load_game(equipped_save)?;
    require(
        inventory(&sim).equipped && inventory(&sim).transfers == 1,
        "Equipped save lost inventory",
    )?;
    device = UiDragState::default();
    let input = release(&mut sim, &mut device, 103)?;
    require(
        input.messages.is_empty(),
        "Save load retained device capture",
    )?;
    cases.push(
        json!({"name":"equipped_save_and_transient_capture","checkpoint":sim.try_checkpoint()?}),
    );
    sim.restore(initial.clone())?;
    start(&mut sim, &mut device, 101)?;
    // Another game-owned intent opens a modal while this pointer is held.
    *sim.engine_mut() = sim.engine().edited_candidate(|w| {
        w.resource_mut::<Inventory>().unwrap().pending = true;
        w.get_mut::<engine_features::UiFocusScope>(&id(110))
            .unwrap()
            .active = true;
        w.get_mut::<engine_features::UiElement>(&id(110))
            .unwrap()
            .visible = true;
        Ok(())
    })?;
    command(&mut sim, &mut device, UiDragCommand::Reconcile)?;
    require(device.source.is_none(), "Modal retained covered gesture")?;
    action(&mut sim, "equip_cancel")?;
    release(&mut sim, &mut device, 103)?;
    require(
        inventory(&sim).transfers == 0 && !inventory(&sim).pending,
        "Interrupted gesture later transferred",
    )?;
    cases.push(json!({"name":"modal_interrupts_gesture","checkpoint":sim.try_checkpoint()?}));
    sim.restore(initial)?;
    device = UiDragState::default();
    start(&mut sim, &mut device, 101)?;
    let target = layout(&sim)?.elements[&id(103)].rect;
    let queued = ui_drag_transition(
        &layout(&sim)?,
        &mut device,
        UiDragCommand::Up {
            pointer: "mouse".into(),
            point: [target[0] + 30., target[1] + 20.],
        },
    );
    *sim.engine_mut() = sim.engine().edited_candidate(|w| {
        w.apply_entity_batch(EntityBatch {
            despawn: [id(101)].into(),
            ..Default::default()
        })?;
        w.apply_entity_batch(EntityBatch {
            spawn: BTreeMap::from([(id(101), scene.entities[&id(101)].clone())]),
            ..Default::default()
        })?;
        Ok(())
    })?;
    sim.engine_mut().step(InputState {
        messages: queued.messages,
        ..Default::default()
    })?;
    require(
        !inventory(&sim).pending && inventory(&sim).transfers == 0,
        "Old incarnation drop transferred",
    )?;
    cases.push(
        json!({"name":"recreated_source_rejects_old_drop","checkpoint":sim.try_checkpoint()?}),
    );
    Ok(
        json!({"passed":true,"seed":1,"scene":scene,"cases":cases,"scope":"Fixture-only inventory rules; complete native/Wasm semantic comparison, real tooltip behavior unavailable. Physical adapters use existing drag/focus acceptance."}),
    )
}
#[wasm_bindgen::prelude::wasm_bindgen]
pub fn inventory_trial() -> Result<String, String> {
    serde_json::to_string(&run()?).map_err(|e| e.to_string())
}
#[cfg(not(target_arch = "wasm32"))]
fn main() {
    match inventory_trial() {
        Ok(report) => println!("{report}"),
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1)
        }
    }
}
#[cfg(target_arch = "wasm32")]
fn main() {}
