//! Destination observations augment the existing lab, without inventory game rules.
use super::drag_trial::{command, down, events};
use super::*;
fn release_at(
    sim: &Simulation,
    state: &mut UiDragState,
    point: [f32; 2],
) -> Result<InputState, String> {
    Ok(InputState {
        messages: command(
            sim,
            state,
            UiDragCommand::Up {
                pointer: "mouse".into(),
                point,
            },
        )?,
        ..Default::default()
    })
}
fn change_target(
    sim: &mut Simulation,
    scene: &engine_model::Scene,
    change: &str,
) -> Result<(), String> {
    *sim.engine_mut() = sim.engine().edited_candidate(|world| {
        if change == "recreate" {
            world.apply_entity_batch(engine_core::EntityBatch {
                despawn: [LIST.into()].into(),
                ..Default::default()
            })?;
            world.apply_entity_batch(engine_core::EntityBatch {
                spawn: [(LIST.into(), scene.entities[LIST].clone())].into(),
                ..Default::default()
            })?;
            return Ok(());
        }
        let mut items = declaration(1).items;
        if change == "remove" {
            items.remove(1);
        } else {
            items.reverse();
        }
        let (widget, state) = replace_ui_collection_items(
            world.get::<UiWidget>(LIST).unwrap(),
            world.get::<UiWidgetState>(LIST).unwrap(),
            items,
            world.tick(),
        )?;
        world.insert(LIST, widget)?;
        world.insert(LIST, state)
    })?;
    Ok(())
}
pub fn changed_target(scene: &engine_model::Scene) -> Result<engine_core::Checkpoint, String> {
    let mut sim = Simulation::new(scene.clone(), 17)?;
    change_target(&mut sim, scene, "reorder")?;
    sim.try_checkpoint()
}
fn replay(
    scene: &engine_model::Scene,
    sim: &mut Simulation,
    input: InputState,
) -> Result<Value, String> {
    let saved = sim.save_game("Pending item destination")?;
    sim.engine_mut().step(input.clone())?;
    let expected = sim.try_checkpoint()?;
    let mut restored = Simulation::new(scene.clone(), 17)?;
    restored.load_game(saved)?;
    restored.engine_mut().step(input)?;
    if restored.try_checkpoint()? != expected {
        return Err("Destination save/replay differs".into());
    }
    serde_json::to_value(expected).map_err(|e| e.to_string())
}
pub fn run(scene: &engine_model::Scene) -> Result<Vec<Value>, String> {
    let mut cases = vec![];
    for (name, target, item, points) in [
        (
            "cross_collection_placements",
            LIST,
            "item-0",
            [[100., 83.], [100., 96.], [100., 109.]],
        ),
        (
            "same_collection_placements",
            GRID,
            "item-1",
            [[392., 96.], [455., 96.], [518., 96.]],
        ),
    ] {
        let mut outputs = vec![];
        for (point, placement) in points.into_iter().zip([
            UiDropPlacement::Before,
            UiDropPlacement::Onto,
            UiDropPlacement::After,
        ]) {
            let mut sim = Simulation::new(scene.clone(), 17)?;
            let mut state = UiDragState::default();
            down(&sim, &mut state)?;
            let delivery = release_at(&sim, &mut state, point)?;
            let checkpoint = replay(scene, &mut sim, delivery)?;
            let event = events(&sim).events.last().ok_or("Missing item drop")?;
            let destination = event.destination.as_ref().ok_or("Missing destination")?;
            if event.kind != UiDragEventKind::Drop
                || event.target.as_deref() != Some(target)
                || destination.item.id != item
                || destination.placement != placement
            {
                return Err("Destination/placement differs".into());
            }
            outputs.push(json!({"event":event,"checkpoint":checkpoint}));
        }
        cases.push(json!({"name":name,"outputs":outputs}));
    }
    let mut sim = Simulation::new(scene.clone(), 17)?;
    let mut state = UiDragState::default();
    down(&sim, &mut state)?;
    let scroll = input(&sim, LIST, UiCollectionCommand::Scroll { delta: 64. })?;
    sim.engine_mut().step(scroll)?;
    let delivery = release_at(&sim, &mut state, [100., 96.])?;
    // Geometry may change again after release; admission retains the sampled ID.
    let scroll = input(&sim, LIST, UiCollectionCommand::Scroll { delta: 64. })?;
    sim.engine_mut().step(scroll)?;
    let checkpoint = replay(scene, &mut sim, delivery)?;
    if events(&sim)
        .events
        .last()
        .and_then(|e| e.destination.as_ref())
        .is_none_or(|d| d.item.id != "item-2")
    {
        return Err("Destination retargeted after scroll".into());
    }
    cases.push(
        json!({"name":"destination_scroll_recycling_and_saved_replay","checkpoint":checkpoint}),
    );
    for change in ["reorder", "remove", "recreate"] {
        let mut sim = Simulation::new(scene.clone(), 17)?;
        let mut state = UiDragState::default();
        down(&sim, &mut state)?;
        let delivery = release_at(&sim, &mut state, [100., 128.])?;
        change_target(&mut sim, scene, change)?;
        let checkpoint = replay(scene, &mut sim, delivery)?;
        if events(&sim)
            .events
            .iter()
            .any(|e| e.kind == UiDragEventKind::Drop)
        {
            return Err("Stale destination admitted".into());
        }
        cases.push(json!({"name":format!("destination_{change}_rejects_saved_queue"),"checkpoint":checkpoint}));
    }
    Ok(cases)
}

pub fn feedback_trial(scene: &engine_model::Scene) -> Result<Value, String> {
    let mut sim = Simulation::new(scene.clone(), 17)?;
    let mut state = UiDragState::default();
    down(&sim, &mut state)?;
    let moved = ui_drag_transition(
        &super::drag_trial::layout(&sim)?,
        &mut state,
        UiDragCommand::Move {
            pointer: "mouse".into(),
            point: [100., 83.],
        },
    );
    let before = moved.feedback.ok_or("Missing drag feedback")?;
    if before.caption != "item-0"
        || before
            .target
            .as_ref()
            .and_then(|t| t.destination.as_ref())
            .map(|d| d.placement)
            != Some(UiDropPlacement::Before)
    {
        return Err("Incorrect feedback identity/placement".into());
    }
    sim.engine_mut().step(InputState {
        messages: moved.messages,
        ..Default::default()
    })?;
    let scroll = input(&sim, LIST, UiCollectionCommand::Scroll { delta: 64. })?;
    sim.engine_mut().step(scroll)?;
    let checkpoint = sim.try_checkpoint()?;
    let reconciled = ui_drag_transition(
        &super::drag_trial::layout(&sim)?,
        &mut state,
        UiDragCommand::Reconcile,
    );
    let after = reconciled.feedback.ok_or("Missing recycled feedback")?;
    if !reconciled.messages.is_empty()
        || sim.try_checkpoint()? != checkpoint
        || after
            .target
            .as_ref()
            .unwrap()
            .destination
            .as_ref()
            .unwrap()
            .item
            .id
            != "item-2"
    {
        return Err("Feedback sampling changed simulation or retained recycled destination".into());
    }
    let saved = sim.save_game("Feedback is transient")?;
    sim.load_game(saved)?;
    let reset = ui_drag_transition(
        &super::drag_trial::layout(&sim)?,
        &mut UiDragState::default(),
        UiDragCommand::Reconcile,
    );
    if reset.feedback.is_some() || !reset.messages.is_empty() {
        return Err("Load retained feedback".into());
    }
    Ok(
        json!({"name":"feedback_scroll_and_load_reset","before":before,"after":after,"reset":reset,"checkpoint":sim.try_checkpoint()?}),
    )
}
