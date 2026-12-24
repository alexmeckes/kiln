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
fn is_zero_inset(inset: &[f32; 4]) -> bool {
    inset.iter().all(|&v| v == 0.)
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
    /// Optional `[top, right, bottom, left]` logical-pixel inset applied to the fill rectangle
    /// before scaling by the progress fraction (keeps an underlying `engine.ui_image@1` frame visible).
    #[serde(default, skip_serializing_if = "is_zero_inset")]
    pub fill_inset: [f32; 4],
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
            fill_inset: [0.; 4],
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
    if progress
        .fill_inset
        .iter()
        .any(|v| !v.is_finite() || !(0. ..=32768.).contains(v))
    {
        return Err(
            "UI progress fill_inset requires finite non-negative values within [0,32768]".into(),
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
            .chain(&self.fill_inset)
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
        let w = size[0].max(0.);
        let h = size[1].max(0.);
        let [top, right, bottom, left] = self.fill_inset;
        let inner_x = left.min(w);
        let inner_y = top.min(h);
        let inner_w = (w - left - right).max(0.);
        let inner_h = (h - top - bottom).max(0.);
        let rect = match self.direction {
            UiProgressDirection::Right => [inner_x, inner_y, inner_w * fraction, inner_h],
            UiProgressDirection::Left => [
                inner_x + inner_w * (1. - fraction),
                inner_y,
                inner_w * fraction,
                inner_h,
            ],
            UiProgressDirection::Down => [inner_x, inner_y, inner_w, inner_h * fraction],
            UiProgressDirection::Up => [
                inner_x,
                inner_y + inner_h * (1. - fraction),
                inner_w,
                inner_h * fraction,
            ],
        };
        UiProgressReport {
            fraction,
            rect,
            color: self.color,
        }
    }
}
pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_component::<UiProgress>(UI_PROGRESS,json!({"requires":[crate::UI],"description":"Read-only bounded progress fill; explicit resource binding wins over authored fallback during live observation. Out-of-range values clamp for painting.","fields":{"value":{"type":"number","default":0},"min":{"type":"number","default":0},"max":{"type":"number","default":1},"color":{"type":"float_array","length":4,"range":[0,1],"default":[1,1,1,1]},"direction":{"type":"string","enum":["right","left","up","down"],"default":"right"},"binding":{"type":"object_or_null","default":null,"fields":{"resource":{"type":"string"},"pointer":{"type":"string"}}},"fill_inset":{"type":"float_array","length":4,"order":"top,right,bottom,left","range":[0,32768],"default":[0,0,0,0]}}}),validate_ui_progress)?;
    builder.enable_runtime_component_validation::<UiProgress>(UI_PROGRESS, |p| {
        crate::wire_f32(p.value)
            && crate::wire_f32(p.min)
            && crate::wire_f32(p.max)
            && p.color.iter().all(|&c| crate::wire_f32(c))
            && p.fill_inset.iter().all(|&v| crate::wire_f32(v))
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

    #[test]
    fn fill_inset_defaults_omits_serialization_validates_and_clamps() {
        let default = UiProgress::default();
        assert_eq!(default.fill_inset, [0.; 4]);
        let encoded = serde_json::to_value(&default).unwrap();
        assert!(
            encoded.get("fill_inset").is_none(),
            "zero fill_inset must be omitted from serialized output"
        );
        let decoded: UiProgress = serde_json::from_value(encoded).unwrap();
        assert_eq!(decoded, default);

        // Validation rejects negative, NaN, infinite, and excessive insets.
        for bad in [
            [-1., 0., 0., 0.],
            [0., f32::NAN, 0., 0.],
            [0., 0., f32::INFINITY, 0.],
            [0., 0., 0., 32769.],
        ] {
            let p = UiProgress {
                fill_inset: bad,
                ..Default::default()
            };
            assert!(
                validate_ui_progress(&p).is_err(),
                "expected invalid fill_inset {bad:?} to be rejected"
            );
        }

        // Insets apply before progress fraction across all 4 directions.
        let mut inset = UiProgress {
            value: 50.,
            min: 0.,
            max: 100.,
            fill_inset: [4., 6., 4., 8.],
            ..Default::default()
        };
        validate_ui_progress(&inset).unwrap();
        let encoded_inset = serde_json::to_value(&inset).unwrap();
        assert_eq!(encoded_inset["fill_inset"], json!([4.0, 6.0, 4.0, 8.0]));
        assert_eq!(inset.resolve([200., 40.]).rect, [8., 4., 93., 32.]);
        inset.direction = UiProgressDirection::Left;
        assert_eq!(inset.resolve([200., 40.]).rect, [101., 4., 93., 32.]);
        inset.direction = UiProgressDirection::Down;
        assert_eq!(inset.resolve([200., 40.]).rect, [8., 4., 186., 16.]);
        inset.direction = UiProgressDirection::Up;
        assert_eq!(inset.resolve([200., 40.]).rect, [8., 20., 186., 16.]);

        // When the element rect is smaller than the inset sum, width/height clamp cleanly to 0.
        inset.direction = UiProgressDirection::Right;
        assert_eq!(inset.resolve([10., 6.]).rect, [8., 4., 0., 0.]);
        assert_eq!(inset.resolve([4., 2.]).rect, [4., 2., 0., 0.]);
    }
}
