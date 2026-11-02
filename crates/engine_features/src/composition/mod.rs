//! Default feature assembly, above the reusable domain mechanisms.
//! Keep registration, callback and schedule order stable. Public plugin marker
//! types remain at the crate root to preserve their existing Rust identities.
mod runtime;
mod schema;
mod types;

mod input_bundle;
mod ui_bundle;

fn reject_focused_composition(builder: &engine_core::EngineBuilder) -> Result<(), String> {
    if builder.extension::<ui_bundle::UiSelection>().is_some()
        || builder
            .extension::<input_bundle::InputSelection>()
            .is_some()
    {
        return Err("FeaturesTypesPlugin/FeaturesPlugin already includes UI and input; choose the full bundle or focused plugins, not both".into());
    }
    Ok(())
}
