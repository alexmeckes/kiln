//! Fresh-author composition over the existing UI drag fixture; no separate game/cache.
#[path = "support/inventory_collection_trial.rs"]
mod collection_fixture;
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
            device: None,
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
fn popup_observe(
    sim: &Simulation,
    state: &mut engine_features::UiPopupState,
    name: &str,
    elapsed_ms: u64,
    hovered: Option<u32>,
    focused: Option<u32>,
    visible: bool,
) -> Result<Value, String> {
    let checkpoint = sim.try_checkpoint()?;
    let mut report = layout(sim)?;
    let before = state.clone();
    let sample = engine_features::UiPopupSample {
        elapsed_ms,
        pointer: None,
        hovered: hovered.map(id),
        focused: focused.map(id),
    };
    let update = engine_features::ui_popup_transition(&mut report, state, sample.clone());
    require(
        report.elements.get(&id(120)).is_some_and(|e| e.visible) == visible,
        &format!("Unexpected tooltip visibility in {name}"),
    )?;
    require(
        checkpoint == sim.try_checkpoint()?,
        "Popup observation mutated simulation",
    )?;
    Ok(
        json!({"name":name,"sample":sample,"before":before,"state":state,
        "update":update,"layout":report,"checkpoint":checkpoint}),
    )
}
fn popup_trials(scene: &engine_model::Scene) -> Result<Value, String> {
    let mut sim = Simulation::from_builder(fixture::application()?, scene.clone(), 1)?;
    let baseline = sim.try_checkpoint()?;
    let mut state = engine_features::UiPopupState::default();
    let mut cases = vec![popup_observe(
        &sim,
        &mut state,
        "initially_hidden",
        0,
        None,
        None,
        false,
    )?];
    let mut pointer_state = engine_features::UiPopupState::default();
    for (time, visible) in [(0, false), (499, false), (500, true)] {
        let mut report = layout(&sim)?;
        require(
            report.popup_hover_surfaces.contains_key(&id(122))
                && !report.popup_hover_surfaces.contains_key(&id(123)),
            "Popup hover surfaces did not distinguish decorative ancestry",
        )?;
        let sample = engine_features::UiPopupSample {
            elapsed_ms: time,
            pointer: Some([90., 265.]),
            hovered: None,
            focused: None,
        };
        let update =
            engine_features::ui_popup_transition(&mut report, &mut pointer_state, sample.clone());
        require(
            report.elements[&id(120)].visible == visible,
            "Decorative layers interrupted shared popup pointer recognition",
        )?;
        require(
            sim.try_checkpoint()? == baseline,
            "Popup point recognition mutated simulation",
        )?;
        cases.push(json!({"name":format!("decorative_pointer_{time}ms"),
            "sample":sample,"state":pointer_state,"update":update,"layout":report,
            "checkpoint":sim.try_checkpoint()?}));
    }
    for (name, time, hover, focus, visible) in [
        ("hover_starts_delay", 10, Some(101), None, false),
        ("hover_before_delay", 509, Some(101), None, false),
        ("hover_after_delay", 510, Some(101), None, true),
        ("pointer_leave_hides", 511, None, None, false),
        ("focus_starts_delay", 600, None, Some(101), false),
        ("focus_after_delay", 1100, None, Some(101), true),
    ] {
        cases.push(popup_observe(
            &sim, &mut state, name, time, hover, focus, visible,
        )?);
    }
    set_popup_modal(&mut sim, true)?;
    cases.push(popup_observe(
        &sim,
        &mut state,
        "modal_interrupts_tooltip",
        1101,
        Some(101),
        Some(101),
        false,
    )?);
    set_popup_modal(&mut sim, false)?;
    cases.push(popup_observe(
        &sim,
        &mut state,
        "modal_close_requires_fresh_delay",
        1200,
        Some(101),
        None,
        false,
    )?);
    cases.push(popup_observe(
        &sim,
        &mut state,
        "modal_close_reveals_after_delay",
        1700,
        Some(101),
        None,
        true,
    )?);
    // Destroy inbound popup references with their owner; recreation deliberately
    // keeps UUIDs while advancing both entity incarnations.
    remove_popup_owner(&mut sim)?;
    cases.push(popup_observe(
        &sim,
        &mut state,
        "destroyed_owner_cleans_transient",
        1701,
        Some(101),
        None,
        false,
    )?);
    recreate_popup_owner(&mut sim, scene)?;
    cases.push(popup_observe(
        &sim,
        &mut state,
        "recreated_owner_restarts_delay",
        1800,
        Some(101),
        None,
        false,
    )?);
    cases.push(popup_observe(
        &sim,
        &mut state,
        "recreated_owner_reveals",
        2300,
        Some(101),
        None,
        true,
    )?);
    let mut short = resolve_world_ui_layout(
        sim.engine().world(),
        &UiLayoutRequest {
            device: None,
            viewport: [800., 340.],
            scroll: Default::default(),
        },
    )?;
    engine_features::ui_popup_transition(
        &mut short,
        &mut state,
        engine_features::UiPopupSample {
            elapsed_ms: 2301,
            pointer: None,
            hovered: Some(id(101)),
            focused: None,
        },
    );
    let popup = &short.elements[&id(120)];
    let r = popup.rect;
    require(
        popup.visible && r[1] < short.elements[&id(101)].rect[1],
        "Tooltip did not flip above bottom edge",
    )?;
    require(
        r[0] >= 4. && r[1] >= 4. && r[0] + r[2] <= 796. && r[1] + r[3] <= 336.,
        "Tooltip escaped viewport margin",
    )?;
    cases.push(
        json!({"name":"viewport_flip_and_clamp","layout":short,"checkpoint":sim.try_checkpoint()?}),
    );
    sim.restore(baseline)?;
    state = Default::default(); // Host load contract discards presentation state.
    cases.push(popup_observe(
        &sim,
        &mut state,
        "load_discards_transient_timer",
        0,
        Some(101),
        None,
        false,
    )?);
    cases.push(popup_observe(
        &sim,
        &mut state,
        "loaded_hover_needs_full_delay",
        499,
        Some(101),
        None,
        false,
    )?);
    cases.push(popup_observe(
        &sim,
        &mut state,
        "loaded_hover_reveals",
        500,
        Some(101),
        None,
        true,
    )?);
    Ok(json!(cases))
}
fn set_popup_modal(sim: &mut Simulation, active: bool) -> Result<(), String> {
    *sim.engine_mut() = sim.engine().edited_candidate(|world| {
        world
            .get_mut::<engine_features::UiFocusScope>(&id(110))
            .ok_or("missing modal")?
            .active = active;
        world
            .get_mut::<engine_features::UiElement>(&id(110))
            .ok_or("missing modal")?
            .visible = active;
        world
            .get_mut::<engine_features::UiState>(&id(110))
            .ok_or("missing sampled modal")?
            .visible = active;
        Ok(())
    })?;
    Ok(())
}
fn remove_popup_owner(sim: &mut Simulation) -> Result<(), String> {
    *sim.engine_mut() = sim.engine().edited_candidate(|world| {
        world
            .apply_entity_batch(EntityBatch {
                despawn: [id(101), id(120), id(122)].into(),
                ..Default::default()
            })
            .map(|_| ())
    })?;
    Ok(())
}
fn recreate_popup_owner(sim: &mut Simulation, scene: &engine_model::Scene) -> Result<(), String> {
    *sim.engine_mut() = sim.engine().edited_candidate(|world| {
        world
            .apply_entity_batch(EntityBatch {
                spawn: [101, 120, 122]
                    .into_iter()
                    .map(|n| (id(n), scene.entities[&id(n)].clone()))
                    .collect(),
                ..Default::default()
            })
            .map(|_| ())
    })?;
    Ok(())
}
fn browser_popup_phases(scene: &engine_model::Scene) -> Result<Value, String> {
    let mut scene = scene.clone();
    for entity in scene.entities.values_mut() {
        if let Some(ui) = entity.components.get_mut(engine_features::UI)
            && let Some(object) = ui.as_object_mut()
            && object.contains_key("action")
        {
            // Keep focus geometry with a known default-factory action.
            // Device popup proofs never commit this placeholder action.
            object.insert("action".into(), json!("dash"));
        }
    }
    let mut sim = Simulation::new(scene.clone(), 17)?;
    let phase = |sim: &Simulation, name: &str| -> Result<Value, String> {
        Ok(json!({"name":name,"checkpoint":sim.try_checkpoint()?,"layout":layout(sim)?}))
    };
    let mut phases = vec![phase(&sim, "baseline")?];
    set_popup_modal(&mut sim, true)?;
    phases.push(phase(&sim, "modal")?);
    set_popup_modal(&mut sim, false)?;
    remove_popup_owner(&mut sim)?;
    phases.push(phase(&sim, "anchor_destroyed")?);
    recreate_popup_owner(&mut sim, &scene)?;
    phases.push(phase(&sim, "recreated")?);
    Ok(json!({"scene":scene,"phases":phases}))
}

fn run() -> Result<Value, String> {
    let scene = fixture::scene()?;
    let popup_cases = popup_trials(&scene)?;
    let browser_popups = browser_popup_phases(&scene)?;
    let mut sim = Simulation::from_builder(fixture::application()?, scene.clone(), 1)?;
    let mut device = UiDragState::default();
    let mut cases = collection_fixture::run()?;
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
            despawn: [id(101), id(120), id(122)].into(),
            ..Default::default()
        })?;
        w.apply_entity_batch(EntityBatch {
            spawn: [101, 120, 122]
                .into_iter()
                .map(|n| (id(n), scene.entities[&id(n)].clone()))
                .collect(),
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
        json!({"passed":true,"seed":1,"scene":scene,"cases":cases,"popup_cases":popup_cases,"browser_popups":browser_popups,"scope":"Fixture-only inventory rules; complete native/Wasm popup layout, transient recognition and checkpoint comparison. Load reset is simulated here; real browser/native adapter evidence is separate."}),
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
