//! Shared authored settings for dimensional rigid-body adapters.
use crate::EngineBuilder;
use bevy_ecs::component::Component;
use serde::{Deserialize, Serialize};
use serde_json::json;

#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BodyMotionSettings<const D: u8> {
    #[serde(default)]
    pub linear_damping: f32,
    #[serde(default)]
    pub angular_damping: f32,
    /// World XYZ axes. XY adapters require the unused Z entry to be false.
    #[serde(default)]
    pub lock_translation: [bool; 3],
    /// World XYZ axes. XY adapters allow only the Z entry.
    #[serde(default)]
    pub lock_rotation: [bool; 3],
    #[serde(default = "enabled")]
    pub can_sleep: bool,
    #[serde(default = "enabled")]
    pub ccd_enabled: bool,
}
fn enabled() -> bool {
    true
}
impl<const D: u8> Default for BodyMotionSettings<D> {
    fn default() -> Self {
        Self {
            linear_damping: 0.,
            angular_damping: 0.,
            lock_translation: [false; 3],
            lock_rotation: [false; 3],
            can_sleep: true,
            ccd_enabled: true,
        }
    }
}
impl<const D: u8> BodyMotionSettings<D> {
    pub fn validate(&self) -> Result<(), String> {
        if ![2, 3].contains(&D)
            || ![self.linear_damping, self.angular_damping]
                .iter()
                .all(|v| v.is_finite() && (0.0..=1000.).contains(v))
            || (D == 2
                && (self.lock_translation[2] || self.lock_rotation[0] || self.lock_rotation[1]))
        {
            return Err(
                "Body motion settings require damping in 0..1000/s and valid dimensional lock axes"
                    .into(),
            );
        }
        Ok(())
    }
}
fn runtime_eligible<const D: u8>(v: &BodyMotionSettings<D>) -> bool {
    const SAFE: f64 = 9_007_199_254_740_991.0;
    [v.linear_damping, v.angular_damping]
        .into_iter()
        .all(|x| x.is_finite() && f64::from(x).abs() <= SAFE)
}
#[doc(hidden)]
pub fn register<const D: u8>(
    b: &mut EngineBuilder,
    name: &'static str,
    body: &'static str,
    excluded: &'static [&'static str],
) -> Result<(), String> {
    b.register_component::<BodyMotionSettings<D>>(name, json!({
        "requires":[body],"description":"Optional ordinary dynamic-body damping, world-axis locks, sleep policy and CCD. Omission preserves defaults. Settings reconcile in place before physics; exact saves preserve solver history.",
        "fields":{"linear_damping":{"type":"number","minimum":0,"maximum":1000,"default":0},"angular_damping":{"type":"number","minimum":0,"maximum":1000,"default":0},
        "lock_translation":"[bool;3], world XYZ; XY requires Z=false","lock_rotation":"[bool;3], world XYZ; XY permits only Z; unions legacy lock_rotation",
        "can_sleep":{"type":"boolean","default":true},"ccd_enabled":{"type":"boolean","default":true}},"dimension":D
    }),BodyMotionSettings::<D>::validate)?;
    b.enable_runtime_component_validation::<BodyMotionSettings<D>>(name, runtime_eligible::<D>)?;
    b.enable_runtime_component_hash::<BodyMotionSettings<D>>(name)?;
    b.model_registry_mut()
        .register_scene_validator(name, move |scene| {
            scene
                .entities
                .iter()
                .filter_map(|(id, e)| {
                    if !e.components.contains_key(name) {
                        return None;
                    }
                    // Both adapters' authored default kind is dynamic.
                    let dynamic = e
                        .components
                        .get(body)
                        .is_some_and(|v| v.get("kind").is_none_or(|k| k == "dynamic"));
                    (!dynamic || excluded.iter().any(|x| e.components.contains_key(*x))).then(
                        || {
                            engine_model::Diagnostic::new(
                                "body_motion_authority",
                                format!("/entities/{id}/components/{name}"),
                                "Motion settings require an ordinary dynamic body",
                            )
                        },
                    )
                })
                .collect()
        })?;
    b.model_registry_mut()
        .declare_builtin_scene_validator_reads(name, &[], &[(&[name], &[body])], Some(&[name]))?;
    b.model_registry_mut()
        .declare_builtin_scene_validator_watch(name, &[body], &[], false, false)
}

/// Validate that every live `BodyMotionSettings<D>` belongs to an ordinary dynamic body.
#[doc(hidden)]
pub fn validate_world<const D: u8>(
    world: &crate::EngineWorld,
    is_ordinary_dynamic: impl Fn(crate::EntityView<'_>) -> bool,
) -> Result<(), String> {
    for (view, settings) in world.iter_views_with::<BodyMotionSettings<D>>() {
        settings.validate()?;
        if !is_ordinary_dynamic(view) {
            return Err("Motion settings require an ordinary dynamic body".into());
        }
    }
    Ok(())
}
