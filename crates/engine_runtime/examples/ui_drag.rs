//! Shared drag oracle over a small scene, with no game rules or separate cache.
use engine_core::{EntityBatch, InputState};
use engine_features::{
    UiDragCommand, UiDragEventKind, UiDragEvents, UiDragSourceState, UiDragState, UiElement,
    UiFocusScope, UiLayoutRequest, UiState, resolve_world_ui_layout, ui_drag_transition,
};
use engine_model::Scene;
use engine_runtime::Simulation;
use serde_json::{Value, json};
use std::collections::BTreeMap;

fn id(n: u32) -> String {
    format!("44000000-0000-4000-8000-{n:012}")
}
fn down() -> UiDragCommand {
    UiDragCommand::Down {
        entity: id(1),
        pointer: "mouse".into(),
        point: [60., 60.],
    }
}
fn movement(point: [f32; 2]) -> UiDragCommand {
    UiDragCommand::Move {
        pointer: "mouse".into(),
        point,
    }
}
fn up(point: [f32; 2]) -> UiDragCommand {
    UiDragCommand::Up {
        pointer: "mouse".into(),
        point,
    }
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
fn step(
    sim: &mut Simulation,
    state: &mut UiDragState,
    name: &str,
    command: UiDragCommand,
) -> Result<Value, String> {
    let before = sim.try_checkpoint()?;
    let report = layout(sim)?;
    let state_before = state.clone();
    let output = ui_drag_transition(&report, state, command.clone());
    if sim.try_checkpoint()? != before {
        return Err("Drag query mutated simulation".into());
    }
    if !output.messages.is_empty() {
        sim.engine_mut().step(InputState {
            messages: output.messages.clone(),
            ..Default::default()
        })?;
    }
    Ok(
        json!({"name":name,"before":before,"layout":report,"state_before":state_before,"command":command,"state_after":state,"output":output,"after":sim.try_checkpoint()?}),
    )
}
fn modal(sim: &mut Simulation) -> Result<(), String> {
    *sim.engine_mut() = sim.engine().edited_candidate(|w| {
        w.get_mut::<UiFocusScope>(&id(10))
            .ok_or("missing scope")?
            .active = true;
        w.get_mut::<UiElement>(&id(10))
            .ok_or("missing panel")?
            .visible = true;
        w.get_mut::<UiState>(&id(10))
            .ok_or("missing UI state")?
            .visible = true;
        Ok(())
    })?;
    Ok(())
}
fn replace_source(sim: &mut Simulation, scene: &Scene) -> Result<(), String> {
    *sim.engine_mut() = sim.engine().edited_candidate(|w| {
        w.apply_entity_batch(EntityBatch {
            despawn: [id(1)].into(),
            ..Default::default()
        })?;
        w.apply_entity_batch(EntityBatch {
            spawn: BTreeMap::from([(id(1), scene.entities[&id(1)].clone())]),
            ..Default::default()
        })?;
        Ok(())
    })?;
    Ok(())
}
fn run() -> Result<Value, String> {
    let scene: Scene = serde_json::from_str(include_str!("../../../examples/ui-drag.scene.json"))
        .map_err(|e| e.to_string())?;
    let mut sim = Simulation::new(scene.clone(), 17)?;
    let mut state = UiDragState::default();
    let mut phases = vec![json!({"name":"baseline","checkpoint":sim.try_checkpoint()?})];
    let mut steps = vec![step(&mut sim, &mut state, "press", down())?];
    steps.push(step(
        &mut sim,
        &mut state,
        "below_threshold",
        movement([64., 60.]),
    )?);
    if state.dragging {
        return Err("Drag started below threshold".into());
    }
    steps.push(step(
        &mut sim,
        &mut state,
        "start_move",
        movement([80., 60.]),
    )?);
    if !state.dragging {
        return Err("Drag did not start".into());
    }
    let saved = sim.try_checkpoint()?;
    let drop = step(&mut sim, &mut state, "accepted_drop", up([300., 80.]))?;
    let input: InputState =
        serde_json::from_value(json!({"actions":{},"messages":drop["output"]["messages"]}))
            .map_err(|e| e.to_string())?;
    let accepted = sim
        .engine()
        .world()
        .resource::<UiDragEvents>()
        .ok_or("missing events")?;
    if !accepted
        .events
        .iter()
        .any(|e| e.kind == UiDragEventKind::Drop && e.target.as_deref() == Some(id(2).as_str()))
    {
        return Err("Expected typed admitted drop".into());
    }
    let after = sim.try_checkpoint()?;
    let mut restored = sim.engine().restored_candidate(saved.clone())?;
    restored.step(input.clone())?;
    if restored.checkpoint()? != after {
        return Err("Saved continuation differs".into());
    }
    steps.push(drop);
    let revision = sim
        .engine()
        .world()
        .get::<UiDragSourceState>(&id(1))
        .unwrap()
        .revision;
    sim.engine_mut().step(input.clone())?;
    if sim
        .engine()
        .world()
        .get::<UiDragSourceState>(&id(1))
        .unwrap()
        .revision
        != revision
        || !sim
            .engine()
            .world()
            .resource::<UiDragEvents>()
            .unwrap()
            .events
            .is_empty()
    {
        return Err("Duplicate drop was admitted".into());
    }
    let duplicate = json!({"before":after,"input":input,"after":sim.try_checkpoint()?});
    let mut fresh = UiDragState::default();
    let reset = step(
        &mut sim,
        &mut fresh,
        "load_does_not_restore_capture",
        up([300., 80.]),
    )?;
    if !reset["output"]["messages"].as_array().unwrap().is_empty() {
        return Err("Fresh device state retained drag".into());
    }
    steps.push(reset);
    for (name, point) in [("wrong_kind", [480., 80.]), ("outside", [700., 500.])] {
        steps.push(step(
            &mut sim,
            &mut state,
            &format!("{name}_press"),
            down(),
        )?);
        steps.push(step(
            &mut sim,
            &mut state,
            &format!("{name}_start"),
            movement([80., 60.]),
        )?);
        steps.push(step(&mut sim, &mut state, name, up(point))?);
        if sim
            .engine()
            .world()
            .resource::<UiDragEvents>()
            .unwrap()
            .events
            .iter()
            .any(|e| e.kind == UiDragEventKind::Drop)
        {
            return Err("Invalid target accepted".into());
        }
    }
    steps.push(step(&mut sim, &mut state, "focus_loss_press", down())?);
    steps.push(step(
        &mut sim,
        &mut state,
        "focus_loss_start",
        movement([80., 60.]),
    )?);
    steps.push(step(
        &mut sim,
        &mut state,
        "focus_loss_cancel",
        UiDragCommand::Cancel,
    )?);
    steps.push(step(&mut sim, &mut state, "recreate_press", down())?);
    steps.push(step(
        &mut sim,
        &mut state,
        "recreate_start",
        movement([80., 60.]),
    )?);
    replace_source(&mut sim, &scene)?;
    phases.push(json!({"name":"recreated","checkpoint":sim.try_checkpoint()?}));
    steps.push(step(
        &mut sim,
        &mut state,
        "recreate_cancel",
        UiDragCommand::Reconcile,
    )?);
    if state.source.is_some() {
        return Err("Recreated source retained capture".into());
    }
    steps.push(step(&mut sim, &mut state, "new_incarnation_press", down())?);
    steps.push(step(
        &mut sim,
        &mut state,
        "new_incarnation_start",
        movement([80., 60.]),
    )?);
    steps.push(step(
        &mut sim,
        &mut state,
        "new_incarnation_drop",
        up([300., 80.]),
    )?);
    if !sim
        .engine()
        .world()
        .resource::<UiDragEvents>()
        .unwrap()
        .events
        .iter()
        .any(|e| e.kind == UiDragEventKind::Drop)
    {
        return Err("New incarnation drag failed".into());
    }
    steps.push(step(&mut sim, &mut state, "modal_press", down())?);
    steps.push(step(
        &mut sim,
        &mut state,
        "modal_start",
        movement([80., 60.]),
    )?);
    modal(&mut sim)?;
    phases.push(json!({"name":"modal","checkpoint":sim.try_checkpoint()?}));
    steps.push(step(
        &mut sim,
        &mut state,
        "modal_cancel",
        UiDragCommand::Reconcile,
    )?);
    if state.source.is_some() {
        return Err("Modal retained covered drag".into());
    }
    let mut removed = Simulation::new(scene.clone(), 17)?;
    *removed.engine_mut() = removed.engine().edited_candidate(|w| {
        w.apply_entity_batch(EntityBatch {
            despawn: [id(1)].into(),
            ..Default::default()
        })?;
        Ok(())
    })?;
    phases.push(json!({"name":"removed","checkpoint":removed.try_checkpoint()?}));
    Ok(
        json!({"passed":true,"scene":scene,"steps":steps,"phases":phases,"continuation":{"before":saved,"input":input,"after":after},"duplicate":duplicate}),
    )
}
fn main() {
    match run() {
        Ok(value) => println!("{}", serde_json::to_string_pretty(&value).unwrap()),
        Err(error) => {
            eprintln!("{error}");
            std::process::exit(1)
        }
    }
}
