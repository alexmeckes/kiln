//! Default feature assembly, above the reusable domain mechanisms.
//! Keep registration, callback and schedule order stable. Public plugin marker
//! types remain at the crate root to preserve their existing Rust identities.
mod runtime;
mod schema;
mod types;

mod animation_bundle;
mod audio_bundle;
mod input_bundle;
mod prefab_bundle;
mod tween_bundle;
mod ui_bundle;

fn reject_focused_composition(builder: &engine_core::EngineBuilder) -> Result<(), String> {
    if builder
        .extension::<animation_bundle::AnimationSelection>()
        .is_some()
        || builder
            .extension::<prefab_bundle::PrefabSelection>()
            .is_some()
        || builder.extension::<ui_bundle::UiSelection>().is_some()
        || builder
            .extension::<audio_bundle::AudioSelection>()
            .is_some()
        || builder
            .extension::<input_bundle::InputSelection>()
            .is_some()
        || builder
            .extension::<tween_bundle::TweenSelection>()
            .is_some()
    {
        return Err("FeaturesTypesPlugin/FeaturesPlugin already includes UI, input, tweens, audio, animation and prefab types; choose the full bundle or focused plugins, not both".into());
    }
    Ok(())
}
