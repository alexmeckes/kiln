//! Deterministic `engine.script@1` scripting language lexer, parser, AST, evaluator,
//! and fixed-tick host plugin (`ScriptPlugin`, `ScriptTypesPlugin`).
#![forbid(unsafe_code)]
pub mod script_vm;
pub use script_vm::*;

/// Pure deterministic callback invoked when a script calls `trigger_camera_shake(intensity)`.
pub type CameraShakeTrigger = fn(&mut engine_core::EngineWorld, f32) -> usize;

#[derive(Clone, Default)]
struct CameraShakeHooks {
    triggers: Vec<CameraShakeTrigger>,
}

/// Register a deterministic camera-shake handler invoked by `trigger_camera_shake()`.
/// Deduplicates identical function pointers and never alters catalog identity.
#[doc(hidden)]
pub fn register_camera_shake_trigger(
    builder: &mut engine_core::EngineBuilder,
    trigger: CameraShakeTrigger,
) {
    builder.update_internal_hook::<CameraShakeHooks>(|hooks| {
        if !hooks
            .triggers
            .iter()
            .any(|&existing| std::ptr::fn_addr_eq(existing, trigger))
        {
            hooks.triggers.push(trigger);
        }
    });
}

pub(crate) fn trigger_camera_shakes(world: &mut engine_core::EngineWorld, amount: f32) -> usize {
    let Some(triggers) = world
        .internal_hook::<CameraShakeHooks>()
        .map(|hooks| hooks.triggers.clone())
    else {
        return 0;
    };
    let mut total = 0usize;
    for trigger in triggers {
        total += trigger(world, amount);
    }
    total
}
