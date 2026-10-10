use engine_core::{Component, EngineWorld, TickContext};
use serde::{Deserialize, Serialize};
use serde_json::Value;
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum UiKind {
    #[default]
    Text,
    Panel,
    Button,
}
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum UiAnchor {
    #[default]
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
    Center,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct UiBinding {
    pub resource: String,
    pub pointer: String,
    pub format: String,
}
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct UiElement {
    pub kind: UiKind,
    pub text: String,
    pub rect: [f32; 4],
    pub anchor: UiAnchor,
    pub color: [f32; 4],
    pub background: [f32; 4],
    pub font_size: f32,
    pub visible: bool,
    pub z_index: i32,
    pub action: Option<String>,
    pub binding: Option<UiBinding>,
    /// Clamp the rectangle to the viewport after anchoring, preserving edge margins.
    pub fit_viewport: bool,
}
impl Default for UiElement {
    fn default() -> Self {
        Self {
            kind: UiKind::Text,
            text: String::new(),
            rect: [0., 0., 160., 32.],
            anchor: UiAnchor::TopLeft,
            color: [1.; 4],
            background: [0.; 4],
            font_size: 16.,
            visible: true,
            z_index: 0,
            action: None,
            binding: None,
            fit_viewport: false,
        }
    }
}
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct UiState {
    pub text: String,
    pub visible: bool,
}
pub fn validate_ui(element: &UiElement) -> Result<(), String> {
    if element.text.len() > 4096
        || !element.rect.iter().all(|v| v.is_finite())
        || element.rect[..2].iter().any(|v| v.abs() > 16384.)
        || element.rect[2..].iter().any(|v| *v < 1. || *v > 8192.)
        || !element.font_size.is_finite()
        || !(6.0..=256.0).contains(&element.font_size)
        || !(-10000..=10000).contains(&element.z_index)
        || element
            .color
            .iter()
            .chain(&element.background)
            .any(|v| !v.is_finite() || *v < 0. || *v > 1.)
    {
        return Err("UI element exceeds text, layout, color, font or z-index bounds".into());
    }
    if let Some(action) = &element.action
        && (element.kind != UiKind::Button
            || action.is_empty()
            || action.len() > 96
            || action.chars().any(char::is_control))
    {
        return Err("Only UI buttons may declare a bounded action name".into());
    }
    if let Some(binding) = &element.binding
        && (binding.resource.is_empty()
            || binding.resource.len() > 128
            || binding.pointer.len() > 512
            || (!binding.pointer.is_empty() && !binding.pointer.starts_with('/'))
            || binding.format.len() > 4096
            || !binding.format.contains("{value}"))
    {
        return Err(
            "UI binding needs bounded resource/JSON pointer and a format containing {value}".into(),
        );
    }
    Ok(())
}
pub fn validate_ui_state(state: &UiState) -> Result<(), String> {
    if state.text.len() > 8192 {
        Err("Resolved UI text exceeds8192 bytes".into())
    } else {
        Ok(())
    }
}
/// Resolve a bound scalar. Missing paths fail explicitly, without evaluating code.
pub fn resolve_ui_text(element: &UiElement, resource: Option<&Value>) -> Result<String, String> {
    let Some(binding) = &element.binding else {
        return Ok(element.text.clone());
    };
    let value = resource
        .ok_or("UI binding resource is missing")?
        .pointer(&binding.pointer)
        .ok_or("UI binding JSON pointer is missing")?;
    let text = match value {
        Value::String(value) => value.clone(),
        Value::Null => String::new(),
        Value::Number(_) | Value::Bool(_) => value.to_string(),
        _ => return Err("UI bindings must resolve to a scalar value".into()),
    };
    // Bound the expansion before allocation: a small format can repeat a
    // resource string hundreds of times.
    let occurrences = binding.format.matches("{value}").count();
    let expanded_len = text.len().checked_mul(occurrences).and_then(|length| {
        length.checked_add(binding.format.len() - occurrences * "{value}".len())
    });
    if expanded_len.is_none_or(|length| length > 8192) {
        return Err("Resolved UI text exceeds8192 bytes".into());
    }
    Ok(binding.format.replace("{value}", &text))
}
/// Browser hosts can use this exact layout rule for viewport-relative anchors.
pub fn layout_ui(element: &UiElement, viewport: [f32; 2]) -> Result<[f32; 4], String> {
    validate_ui(element)?;
    if viewport
        .iter()
        .any(|v| !v.is_finite() || *v < 1. || *v > 32768.)
    {
        return Err("Invalid UI viewport".into());
    }
    Ok(anchored_rect(
        element,
        viewport,
        [element.rect[2], element.rect[3]],
    ))
}
/// Apply legacy anchoring/fitting to an already resolved size. Responsive sizes
/// may include zero; ordinary layout_ui still validates its authored rectangle.
pub(crate) fn anchored_rect(element: &UiElement, viewport: [f32; 2], size: [f32; 2]) -> [f32; 4] {
    let [x, y, _, _] = element.rect;
    let [mut w, mut h] = size;
    if element.fit_viewport {
        let margins = if element.anchor == UiAnchor::Center {
            [0., 0.]
        } else {
            [2. * x.max(0.), 2. * y.max(0.)]
        };
        // Padded responsive containers can have zero inner space. Keep legacy
        // fitting exact for ordinary viewports while allowing a collapsed box.
        w = w.min((viewport[0] - margins[0]).max(1.).min(viewport[0]));
        h = h.min((viewport[1] - margins[1]).max(1.).min(viewport[1]));
    }
    let [x, y] = match element.anchor {
        UiAnchor::TopLeft => [x, y],
        UiAnchor::TopRight => [viewport[0] - w - x, y],
        UiAnchor::BottomLeft => [x, viewport[1] - h - y],
        UiAnchor::BottomRight => [viewport[0] - w - x, viewport[1] - h - y],
        UiAnchor::Center => [(viewport[0] - w) / 2. + x, (viewport[1] - h) / 2. + y],
    };
    if element.fit_viewport {
        return [
            x.clamp(0., viewport[0] - w),
            y.clamp(0., viewport[1] - h),
            w,
            h,
        ];
    }
    [x, y, w, h]
}
pub(crate) fn update(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    for id in world.query::<UiElement>() {
        let element = world.get::<UiElement>(&id).unwrap().clone();
        let resource = element
            .binding
            .as_ref()
            .map(|b| world.resource_json(&b.resource))
            .transpose()?;
        let text = crate::ui_locale::world_localization(world, &id)?.map_or_else(
            || resolve_ui_text(&element, resource.as_ref()),
            |report| Ok(report.text),
        )?;
        world.insert(
            &id,
            UiState {
                text,
                visible: element.visible,
            },
        )?;
    }
    Ok(())
}
pub(crate) fn validate_actions(world: &EngineWorld) -> Result<(), String> {
    for id in world.query::<UiElement>() {
        if let Some(action) = &world.get::<UiElement>(&id).unwrap().action
            && !world.has_action(action)
        {
            return Err(format!(
                "UI button {id} references unregistered action {action}"
            ));
        }
    }
    for id in world.query::<crate::InputMap>() {
        for binding in &world.get::<crate::InputMap>(&id).unwrap().bindings {
            if !world.has_action(binding.action()) {
                return Err(format!(
                    "Input map {id} references unregistered action {}",
                    binding.action()
                ));
            }
        }
    }
    Ok(())
}
