//! Simulation-owned UI translation, applied after intrinsic/layout measurement.
use engine_core::{Component, EngineBuilder};
use serde::{Deserialize, Serialize};
use serde_json::json;
pub const UI_MOTION: &str = "engine.ui_motion@1";
#[derive(Component, Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct UiMotion {
    pub offset: [f32; 2],
}
pub fn validate_ui_motion(value: &UiMotion) -> Result<(), String> {
    if value
        .offset
        .iter()
        .all(|v| v.is_finite() && (-4096.0..=4096.0).contains(v))
    {
        Ok(())
    } else {
        Err("UI motion offset must be finite within -4096..4096".into())
    }
}
impl crate::ui_source::UiComponent for UiMotion {
    fn numbers_are_finite(&self) -> bool {
        self.offset.iter().all(|v| v.is_finite())
    }
}
pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_component::<UiMotion>(UI_MOTION, json!({"requires":[crate::UI],"fields":{"offset":{"type":"float_array","length":2,"range":[-4096,4096],"default":[0,0]}}}), validate_ui_motion)?;
    builder.enable_runtime_component_validation::<UiMotion>(UI_MOTION, |m| {
        m.offset.iter().all(|&v| crate::wire_f32(v))
    })?;
    builder.enable_runtime_component_hash::<UiMotion>(UI_MOTION)?;
    Ok(())
}
