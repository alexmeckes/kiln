//! Deterministic device-policy trace against the existing collection lab.
use super::*;
fn apply(
    sim: &mut Simulation,
    touch: &mut UiCollectionTouchState,
    drag: &mut UiDragState,
    id: &str,
    command: UiCollectionTouchCommand,
) -> Result<Value, String> {
    let report = drag_trial::layout(sim)?;
    let observation = UiCollectionTouchObservation::from_layout(&report, id);
    let out = ui_collection_touch_transition(observation.as_ref(), touch, command);
    let mut input = InputState::default();
    if out.scroll_delta != 0. {
        input = super::input(
            sim,
            id,
            UiCollectionCommand::Scroll {
                delta: out.scroll_delta,
            },
        )?;
    }
    if let Some(item) = &out.select {
        input = super::input(sim, id, UiCollectionCommand::Select { id: item.clone() })?;
    }
    for command in &out.drag {
        input
            .messages
            .extend(ui_drag_transition(&report, drag, command.clone()).messages);
    }
    sim.engine_mut().step(input)?;
    Ok(
        json!({"output":out,"touch":touch,"drag":drag,"value":value(sim,id),"events":drag_trial::events(sim)}),
    )
}
pub fn run(scene: &engine_model::Scene, cases: &mut Vec<Value>) -> Result<(), String> {
    let mut sim = Simulation::new(scene.clone(), 17)?;
    let mut touch = UiCollectionTouchState::default();
    let mut drag = UiDragState::default();
    let down = |point, elapsed_ms| UiCollectionTouchCommand::Down {
        pointer: "finger".into(),
        point,
        elapsed_ms,
    };
    let up = |point, elapsed_ms| UiCollectionTouchCommand::Up {
        pointer: "finger".into(),
        point,
        elapsed_ms,
    };
    apply(&mut sim, &mut touch, &mut drag, GRID, down([280., 95.], 0))?;
    let tap = apply(&mut sim, &mut touch, &mut drag, GRID, up([280., 95.], 80))?;
    assert_eq!(value(&sim, GRID).selected, ["item-0"]);
    cases.push(json!({"name":"touch_tap_selects_on_release","trace":tap}));
    apply(
        &mut sim,
        &mut touch,
        &mut drag,
        GRID,
        down([280., 280.], 100),
    )?;
    let swipe = apply(
        &mut sim,
        &mut touch,
        &mut drag,
        GRID,
        UiCollectionTouchCommand::Move {
            pointer: "finger".into(),
            point: [280., 180.],
            elapsed_ms: 150,
        },
    )?;
    apply(&mut sim, &mut touch, &mut drag, GRID, up([280., 180.], 160))?;
    let coast = apply(
        &mut sim,
        &mut touch,
        &mut drag,
        GRID,
        UiCollectionTouchCommand::Frame { elapsed_ms: 176 },
    )?;
    assert!(drag.source.is_none());
    assert_eq!(touch.phase, UiCollectionTouchPhase::Coast);
    let save = sim.save_game("Touch scroll")?;
    let saved = sim.try_checkpoint()?;
    // Loading restores committed anchors, never fingers, clocks or inertia.
    sim.load_game(save)?;
    touch = UiCollectionTouchState::default();
    drag = UiDragState::default();
    assert_eq!(saved, sim.try_checkpoint()?);
    let reset = apply(
        &mut sim,
        &mut touch,
        &mut drag,
        GRID,
        UiCollectionTouchCommand::Frame { elapsed_ms: 999 },
    )?;
    assert_eq!(reset["output"]["scroll_delta"], json!(0.));
    cases.push(json!({"name":"touch_swipe_inertia_and_save_reset","swipe":swipe,"coast":coast,"reset":reset,"saved":saved}));
    sim = Simulation::new(scene.clone(), 17)?;
    apply(
        &mut sim,
        &mut touch,
        &mut drag,
        GRID,
        down([280., 95.], 1000),
    )?;
    let hold = apply(
        &mut sim,
        &mut touch,
        &mut drag,
        GRID,
        UiCollectionTouchCommand::Frame { elapsed_ms: 1350 },
    )?;
    assert!(drag.dragging);
    let drop = apply(
        &mut sim,
        &mut touch,
        &mut drag,
        GRID,
        up([300., 370.], 1400),
    )?;
    assert_eq!(
        drag_trial::events(&sim)
            .events
            .last()
            .unwrap()
            .target
            .as_deref(),
        Some(DROP)
    );
    assert!(value(&sim, GRID).selected.is_empty());
    cases.push(json!({"name":"touch_hold_drags_without_selection","hold":hold,"drop":drop}));
    apply(
        &mut sim,
        &mut touch,
        &mut drag,
        GRID,
        down([280., 95.], 1500),
    )?;
    apply(
        &mut sim,
        &mut touch,
        &mut drag,
        GRID,
        UiCollectionTouchCommand::Frame { elapsed_ms: 1850 },
    )?;
    let cancel = apply(
        &mut sim,
        &mut touch,
        &mut drag,
        GRID,
        UiCollectionTouchCommand::Cancel,
    )?;
    assert_eq!(
        drag_trial::events(&sim).events.last().unwrap().kind,
        UiDragEventKind::Cancel
    );
    cases.push(json!({"name":"touch_cancel_terminates_promoted_drag","trace":cancel}));
    Ok(())
}
