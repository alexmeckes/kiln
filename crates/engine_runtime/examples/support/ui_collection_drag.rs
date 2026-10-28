//! Collection-item gesture checks share the existing 1,000-item lab and factory.
use super::*;
pub(super) fn layout(sim: &Simulation) -> Result<UiLayoutReport, String> {
    resolve_world_ui_layout(
        sim.engine().world(),
        &UiLayoutRequest {
            device: None,
            viewport: [800., 600.],
            scroll: Default::default(),
        },
    )
}
pub(super) fn command(
    sim: &Simulation,
    state: &mut UiDragState,
    command: UiDragCommand,
) -> Result<Vec<engine_core::InputMessage>, String> {
    Ok(ui_drag_transition(&layout(sim)?, state, command).messages)
}
pub(super) fn down(sim: &Simulation, state: &mut UiDragState) -> Result<(), String> {
    command(
        sim,
        state,
        UiDragCommand::Down {
            entity: GRID.into(),
            pointer: "mouse".into(),
            point: [280., 95.],
        },
    )?;
    if state.source.as_deref() != Some(GRID) {
        return Err("Collection item failed capture".into());
    }
    Ok(())
}
fn release(sim: &Simulation, state: &mut UiDragState) -> Result<InputState, String> {
    Ok(InputState {
        messages: command(
            sim,
            state,
            UiDragCommand::Up {
                pointer: "mouse".into(),
                point: [300., 370.],
            },
        )?,
        ..Default::default()
    })
}
pub(super) fn events(sim: &Simulation) -> &UiDragEvents {
    sim.engine().world().resource::<UiDragEvents>().unwrap()
}
fn replace(sim: &mut Simulation, remove: bool) -> Result<(), String> {
    *sim.engine_mut() = sim.engine().edited_candidate(|world| {
        let mut items = declaration(4).items;
        if remove {
            items.remove(0);
        } else {
            items.reverse();
        }
        let (widget, state) = replace_ui_collection_items(
            world.get::<UiWidget>(GRID).unwrap(),
            world.get::<UiWidgetState>(GRID).unwrap(),
            items,
            world.tick(),
        )?;
        world.insert(GRID, widget)?;
        world.insert(GRID, state)
    })?;
    Ok(())
}
pub fn run(scene: &engine_model::Scene) -> Result<Vec<Value>, String> {
    let mut cases = vec![];
    let mut sim = Simulation::new(scene.clone(), 17)?;
    let mut capture = UiDragState::default();
    down(&sim, &mut capture)?;
    // Scrolling commits a different widget revision and completely recycles cells.
    let scroll = input(&sim, GRID, UiCollectionCommand::Scroll { delta: 320. })?;
    sim.engine_mut().step(scroll)?;
    command(&sim, &mut capture, UiDragCommand::Reconcile)?;
    let delivery = release(&sim, &mut capture)?;
    let save = sim.save_game("Before collection drop")?;
    sim.engine_mut().step(delivery.clone())?;
    if events(&sim).events.len() != 2
        || events(&sim).events.last().unwrap().payload.value != "item-0"
        || events(&sim).events.last().unwrap().target.as_deref() != Some(DROP)
    {
        return Err("Recycled collection lost captured identity".into());
    }
    let expected = sim.try_checkpoint()?;
    let mut restored = Simulation::new(scene.clone(), 17)?;
    restored.load_game(save)?;
    restored.engine_mut().step(delivery.clone())?;
    if restored.try_checkpoint()? != expected {
        return Err("Collection drag save/replay differs".into());
    }
    cases.push(json!({"name":"collection_drag_scroll_and_saved_replay","checkpoint":expected}));
    restored.engine_mut().step(delivery)?;
    if !events(&restored).events.is_empty() {
        return Err("Repeated drop admitted".into());
    }
    cases.push(json!({"name":"collection_drag_duplicate_rejected","checkpoint":restored.try_checkpoint()?}));
    for remove in [false, true] {
        let mut sim = Simulation::new(scene.clone(), 17)?;
        let mut capture = UiDragState::default();
        down(&sim, &mut capture)?;
        let delivery = release(&sim, &mut capture)?;
        replace(&mut sim, remove)?;
        sim.engine_mut().step(delivery)?;
        if !events(&sim).events.is_empty() {
            return Err("Changed source admitted queued drop".into());
        }
        cases.push(json!({"name":if remove {"removed_item_rejects_queued_drop"} else {"reordered_source_rejects_queued_drop"},"checkpoint":sim.try_checkpoint()?}));
    }
    let mut sim = Simulation::new(scene.clone(), 17)?;
    let mut capture = UiDragState::default();
    down(&sim, &mut capture)?;
    let started = command(
        &sim,
        &mut capture,
        UiDragCommand::Move {
            pointer: "mouse".into(),
            point: [300., 130.],
        },
    )?;
    sim.engine_mut().step(InputState {
        messages: started,
        ..Default::default()
    })?;
    replace(&mut sim, true)?;
    command(&sim, &mut capture, UiDragCommand::Reconcile)?;
    if capture.source.is_some() {
        return Err("Changed source retained capture".into());
    }
    if !release(&sim, &mut capture)?.messages.is_empty() {
        return Err("Cancelled capture produced drop".into());
    }
    cases.push(json!({"name":"changed_source_cancels_capture","checkpoint":sim.try_checkpoint()?}));
    Ok(cases)
}
