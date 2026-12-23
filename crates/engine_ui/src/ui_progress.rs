//! Read-only progress painting. The component or its explicitly bound resource
//! owns the value; device adapters receive only the resolved fill rectangle.
use crate::ui_source::UiSource;
use engine_core::{Component, EngineBuilder};
use serde::{Deserialize, Serialize};
use serde_json::json;

pub const UI_PROGRESS: &str = "engine.ui_progress@1";
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct UiProgressBinding {
    pub resource: String,
    pub pointer: String,
}
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum UiProgressDirection {
    #[default]
    Right,
    Left,
    Up,
    Down,
}
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct UiProgress {
    pub value: f32,
    pub min: f32,
    pub max: f32,
    pub color: [f32; 4],
    pub direction: UiProgressDirection,
    pub binding: Option<UiProgressBinding>,
}
impl Default for UiProgress {
    fn default() -> Self {
        Self {
            value: 0.,
            min: 0.,
            max: 1.,
            color: [1.; 4],
            direction: UiProgressDirection::Right,
            binding: None,
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct UiProgressReport {
    pub fraction: f32,
    /// Local CSS-pixel fill rectangle. Hosts translate it by the element origin.
    pub rect: [f32; 4],
    pub color: [f32; 4],
}
pub fn validate_ui_progress(progress: &UiProgress) -> Result<(), String> {
    if [progress.value, progress.min, progress.max]
        .iter()
        .any(|v| !v.is_finite() || v.abs() > 1e12)
        || progress.max <= progress.min
        || progress
            .color
            .iter()
            .any(|v| !v.is_finite() || !(0. ..=1.).contains(v))
    {
        return Err(
            "UI progress requires finite bounded values, max > min and RGBA color 0..1".into(),
        );
    }
    if let Some(binding) = &progress.binding
        && (binding.resource.is_empty()
            || binding.resource.len() > 128
            || binding.resource.chars().any(char::is_control)
            || binding.pointer.len() > 512
            || (!binding.pointer.is_empty() && !binding.pointer.starts_with('/')))
    {
        return Err("UI progress binding requires bounded resource and JSON pointer".into());
    }
    Ok(())
}
impl crate::ui_source::UiComponent for UiProgress {
    fn numbers_are_finite(&self) -> bool {
        [self.value, self.min, self.max]
            .iter()
            .chain(&self.color)
            .all(|v| v.is_finite())
    }
}
pub(crate) fn resolve_with_bindings(
    source: UiSource<'_>,
    id: &str,
    typed_bindings: Option<&crate::ui_layout::UiTypedBindings>,
    json_cache: &mut Vec<(String, serde_json::Value)>,
) -> Result<Option<UiProgress>, String> {
    let Some(progress) = source.component::<UiProgress>(id, UI_PROGRESS)? else {
        return Ok(None);
    };
    let mut progress = progress.into_owned();
    validate_ui_progress(&progress)?;
    // Authored inspection displays the authored fallback; live inspection reads
    // exactly the current resource without ticking or retaining another value.
    if let (Some(binding), UiSource::World(world)) = (&progress.binding, source) {
        let typed = typed_bindings
            .and_then(|tb| {
                tb.resolve(world, &binding.resource, &binding.pointer)
                    .transpose()
            })
            .transpose()?;
        let value = if let Some(bound_val) = typed {
            bound_val
                .as_f64()
                .ok_or("UI progress binding must resolve to a numeric scalar")?
        } else {
            let resource = if let Some((_, cached)) = json_cache
                .iter()
                .find(|(name, _)| name == &binding.resource)
            {
                cached
            } else {
                let encoded = world.resource_json(&binding.resource)?;
                json_cache.push((binding.resource.clone(), encoded));
                &json_cache.last().unwrap().1
            };
            resource
                .pointer(&binding.pointer)
                .and_then(|v| v.as_f64())
                .ok_or("UI progress binding must resolve to a numeric scalar")?
        };
        progress.value = value as f32;
        validate_ui_progress(&progress)?;
    }
    Ok(Some(progress))
}
impl UiProgress {
    pub fn resolve(&self, size: [f32; 2]) -> UiProgressReport {
        let fraction = ((self.value - self.min) / (self.max - self.min)).clamp(0., 1.);
        let [w, h] = size;
        let rect = match self.direction {
            UiProgressDirection::Right => [0., 0., w * fraction, h],
            UiProgressDirection::Left => [w * (1. - fraction), 0., w * fraction, h],
            UiProgressDirection::Down => [0., 0., w, h * fraction],
            UiProgressDirection::Up => [0., h * (1. - fraction), w, h * fraction],
        };
        UiProgressReport {
            fraction,
            rect,
            color: self.color,
        }
    }
}
pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_component::<UiProgress>(UI_PROGRESS,json!({"requires":[crate::UI],"description":"Read-only bounded progress fill; explicit resource binding wins over authored fallback during live observation. Out-of-range values clamp for painting.","fields":{"value":{"type":"number","default":0},"min":{"type":"number","default":0},"max":{"type":"number","default":1},"color":{"type":"float_array","length":4,"range":[0,1],"default":[1,1,1,1]},"direction":{"type":"string","enum":["right","left","up","down"],"default":"right"},"binding":{"type":"object_or_null","default":null,"fields":{"resource":{"type":"string"},"pointer":{"type":"string"}}}}}),validate_ui_progress)?;
    builder.enable_runtime_component_validation::<UiProgress>(UI_PROGRESS, |p| {
        crate::wire_f32(p.value)
            && crate::wire_f32(p.min)
            && crate::wire_f32(p.max)
            && p.color.iter().all(|&c| crate::wire_f32(c))
    })?;
    builder.enable_runtime_component_hash::<UiProgress>(UI_PROGRESS)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fill_clamps_and_preserves_direction() {
        let mut progress = UiProgress {
            value: 25.,
            min: 0.,
            max: 100.,
            ..Default::default()
        };
        assert_eq!(progress.resolve([200., 40.]).rect, [0., 0., 50., 40.]);
        progress.direction = UiProgressDirection::Left;
        assert_eq!(progress.resolve([200., 40.]).rect, [150., 0., 50., 40.]);
        progress.direction = UiProgressDirection::Up;
        assert_eq!(progress.resolve([200., 40.]).rect, [0., 30., 200., 10.]);
        progress.direction = UiProgressDirection::Down;
        assert_eq!(progress.resolve([200., 40.]).rect, [0., 0., 200., 10.]);
        progress.value = -1.;
        assert_eq!(progress.resolve([200., 40.]).fraction, 0.);
        progress.value = 101.;
        assert_eq!(progress.resolve([200., 40.]).fraction, 1.);
    }
    #[test]
    fn invalid_ranges_and_nonfinite_values_rejected() {
        let mut progress = UiProgress {
            max: 0.,
            ..Default::default()
        };
        assert!(validate_ui_progress(&progress).is_err());
        progress.max = 1.;
        progress.value = f32::NAN;
        assert!(validate_ui_progress(&progress).is_err());
        progress.value = 0.;
        progress.color[3] = 2.;
        assert!(validate_ui_progress(&progress).is_err());
    }
}
