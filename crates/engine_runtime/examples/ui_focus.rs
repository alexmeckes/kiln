//! Small shared-runtime oracle: no game startup logic or separate project cache.
use engine_core::InputState;
use engine_features::{
    UiEdit, UiElement, UiFocusCommand, UiFocusScope, UiFocusState, UiLayoutRequest, UiState,
    UiValue, UiWidgetState, resolve_world_ui_layout, ui_edit_message, ui_focus_transition,
};
use engine_runtime::Simulation;
use serde_json::{Value, json};
fn id(n: u32) -> String {
    format!("43000000-0000-4000-8000-{n:012}")
}
fn set_scope(sim: &mut Simulation, n: u32, active: bool) -> Result<(), String> {
    *sim.engine_mut() = sim.engine().edited_candidate(|world| {
        world
            .get_mut::<UiFocusScope>(&id(n))
            .ok_or("missing scope")?
            .active = active;
        world
            .get_mut::<UiElement>(&id(n))
            .ok_or("missing UI")?
            .visible = active;
        // Fixture setup changes both authored intent and its sampled presentation.
        world
            .get_mut::<UiState>(&id(n))
            .ok_or("missing UI state")?
            .visible = active;
        Ok(())
    })?;
    Ok(())
}
fn observe(
    sim: &Simulation,
    state: &mut UiFocusState,
    name: &str,
    command: UiFocusCommand,
) -> Result<Value, String> {
    let checkpoint = sim.try_checkpoint()?;
    let query = UiLayoutRequest {
        device: None,
        viewport: [800., 600.],
        scroll: Default::default(),
    };
    let layout = resolve_world_ui_layout(sim.engine().world(), &query)?;
    let before = state.clone();
    let focused = ui_focus_transition(&layout, state, command.clone());
    if sim.try_checkpoint()? != checkpoint {
        return Err("read-only focus query mutated state".into());
    }
    Ok(
        json!({"name":name,"checkpoint":checkpoint,"layout":layout,"before":before,"command":command,"focus_state":state,"focused":focused}),
    )
}
fn run() -> Result<Value, String> {
    let source = include_str!("../../../examples/ui-focus.scene.json");
    let scene = serde_json::from_str(source).map_err(|e| format!("{e}"))?;
    let mut sim = Simulation::new(scene, 17)?;
    let mut state = UiFocusState::default();
    let mut phases = vec![observe(
        &sim,
        &mut state,
        "initial",
        UiFocusCommand::Set(id(1)),
    )?];
    set_scope(&mut sim, 10, true)?;
    phases.push(observe(
        &sim,
        &mut state,
        "outer",
        UiFocusCommand::Reconcile,
    )?);
    set_scope(&mut sim, 20, true)?;
    phases.push(observe(
        &sim,
        &mut state,
        "inner",
        UiFocusCommand::Reconcile,
    )?);
    phases.push(observe(
        &sim,
        &mut state,
        "inner_next",
        UiFocusCommand::Next,
    )?);
    phases.push(observe(
        &sim,
        &mut state,
        "inner_clear",
        UiFocusCommand::Clear,
    )?);
    let checkpoint = sim.try_checkpoint()?;
    let input = InputState {
        messages: vec![
            ui_edit_message(
                &id(2),
                UiEdit {
                    expected_revision: 0,
                    value: UiValue::Toggle(true),
                },
            )?,
            ui_edit_message(
                &id(22),
                UiEdit {
                    expected_revision: 0,
                    value: UiValue::Toggle(true),
                },
            )?,
        ],
        ..Default::default()
    };
    let mut restored = sim.engine().restored_candidate(checkpoint.clone())?;
    sim.engine_mut().step(input.clone())?;
    restored.step(input.clone())?;
    if sim.try_checkpoint()? != restored.checkpoint()? {
        return Err("saved continuation mismatch".into());
    }
    if sim
        .engine()
        .world()
        .get::<UiWidgetState>(&id(2))
        .unwrap()
        .revision
        != 0
        || sim
            .engine()
            .world()
            .get::<UiWidgetState>(&id(22))
            .unwrap()
            .revision
            != 1
    {
        return Err(format!(
            "modal widget routing failed: background={:?} inner={:?}",
            sim.engine().world().get::<UiWidgetState>(&id(2)),
            sim.engine().world().get::<UiWidgetState>(&id(22))
        ));
    }
    let continuation = json!({"before":checkpoint,"input":input,"after":sim.try_checkpoint()?});
    set_scope(&mut sim, 20, false)?;
    phases.push(observe(
        &sim,
        &mut state,
        "close_inner",
        UiFocusCommand::Reconcile,
    )?);
    set_scope(&mut sim, 10, false)?;
    phases.push(observe(
        &sim,
        &mut state,
        "close_outer",
        UiFocusCommand::Reconcile,
    )?);
    if state.focused != Some(id(1)) {
        return Err("opener focus not restored".into());
    }
    Ok(
        json!({"passed":true,"scene":serde_json::from_str::<Value>(source).unwrap(),"phases":phases,"continuation":continuation}),
    )
}
fn main() {
    match run() {
        Ok(v) => println!("{v}"),
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1)
        }
    }
}
