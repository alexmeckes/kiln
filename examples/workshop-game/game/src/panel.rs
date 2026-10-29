//! Workshop-owned panel policy; shared focus routing and tweens remain in Features.
use engine_core::{EngineBuilder, EngineWorld, SystemDescriptor, TickContext};
use engine_features::{
    SequenceEasing, SequenceTarget, SequenceValue, TweenClock, TweenConflict, TweenId,
    TweenRequest, UiElement, UiStyle, start_tween, tween_observation,
};
use serde::{Deserialize, Serialize};

pub const PANEL_STATE: &str = "workshop.panel@1";
pub const FOCUS_BUTTON: &str = "10000000-0000-4000-8000-000000000107";
pub const PANEL: &str = "10000000-0000-4000-8000-000000000110";

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PanelState {
    open: bool,
    closing: bool,
    open_held: bool,
    close_held: bool,
    motion: Option<TweenId>,
}

pub fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_resource(PANEL_STATE, PanelState::default(), |state| {
        if state.closing && !state.open {
            Err("A closing Workshop panel must retain its modal boundary".into())
        } else {
            Ok(())
        }
    })?;
    builder.register_action("guide_open", "Open the Workshop Focus guide", 0., 1.)?;
    builder.register_action("guide_close", "Close the Workshop Focus guide", 0., 1.)?;
    builder.add_system(
        SystemDescriptor::new("workshop.panel_controls")
            .before("features.tweens")
            .before("features.ui_widgets")
            .before("workshop.controls")
            .writes(PANEL_STATE)
            .writes(engine_features::UI)
            .writes(engine_features::RUNTIME_TWEENS),
        controls,
    )?;
    builder.add_system(
        SystemDescriptor::new("workshop.panel_presentation")
            .after("workshop.deliveries")
            .before("features.ui")
            .reads(super::STATE)
            .writes(engine_features::UI_STYLE)
            .writes(engine_features::UI),
        presentation,
    )?;
    Ok(())
}

pub fn is_open(world: &EngineWorld) -> bool {
    world
        .resource::<PanelState>()
        .is_some_and(|state| state.open)
}

fn controls(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    let mut state = world
        .resource::<PanelState>()
        .ok_or("Missing panel state")?
        .clone();
    if state
        .motion
        .as_ref()
        .is_some_and(|id| tween_observation(world, id).is_none())
    {
        state.motion = None;
        if state.closing {
            state.open = false;
            state.closing = false;
        }
    }
    let open = context.input.action("guide_open") > 0.5;
    let close = context.input.action("guide_close") > 0.5;
    let destination = if close && !state.close_held && state.open && !state.closing {
        state.closing = true;
        Some([0., -32.])
    } else if open && !state.open_held && (!state.open || state.closing) {
        state.open = true;
        state.closing = false;
        Some([0., 0.])
    } else {
        None
    };
    if let Some(offset) = destination {
        // Replace captures the sampled position, allowing a close during entry
        // without snapping or writing over the tween's property ownership.
        state.motion = Some(start_tween(
            world,
            TweenRequest {
                target: SequenceTarget {
                    entity_id: PANEL.into(),
                    property: "ui.offset".into(),
                    parameter: None,
                },
                end: SequenceValue::Vec2(offset),
                duration_ticks: 18,
                easing: SequenceEasing::SmoothStep,
                conflict: TweenConflict::Replace,
                clock: TweenClock::Gameplay,
                scope: None,
            },
        )?);
    }
    state.open_held = open;
    state.close_held = close;
    world
        .get_mut::<UiElement>(PANEL)
        .ok_or("Missing Workshop guide panel")?
        .visible = state.open;
    *world.resource_mut::<PanelState>().unwrap() = state;
    Ok(())
}

fn presentation(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    let state = world
        .resource::<super::WorkshopState>()
        .ok_or("Missing workshop state")?;
    let disabled = state.focus_timer.is_some() || state.completed;
    let text = if state.completed {
        "COMPLETE"
    } else if state.focus_active_ticks > 0 {
        "FOCUS ACTIVE"
    } else if state.focus_cooldown_ticks > 0 {
        "RECHARGING"
    } else {
        "FOCUS / F"
    };
    let text = text.to_string();
    let style = world
        .get_mut::<UiStyle>(FOCUS_BUTTON)
        .ok_or("Missing Focus style")?;
    style.disabled = disabled;
    style.attention = !disabled;
    world
        .get_mut::<UiElement>(FOCUS_BUTTON)
        .ok_or("Missing Focus button")?
        .text = text;
    Ok(())
}
