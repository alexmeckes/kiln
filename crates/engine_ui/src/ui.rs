use crate::ui_numeric;
use engine_core::{Component, EngineWorld, TickContext};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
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
    TopCenter,
    BottomCenter,
    CenterLeft,
    CenterRight,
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
    if let Some(binding) = &element.binding {
        validate_ui_binding(binding)?;
    }
    Ok(())
}
pub(crate) fn validate_ui_binding(binding: &UiBinding) -> Result<(), String> {
    if binding.resource.is_empty()
        || binding.resource.len() > 128
        || binding.pointer.len() > 512
        || (!binding.pointer.is_empty() && !binding.pointer.starts_with('/'))
        || binding.format.len() > 4096
        || binding_tokens(&binding.format).is_err()
    {
        return Err(
            "UI binding needs bounded resource/JSON pointer and a format containing {value}, {value:.0} through {value:.6}, {value:big}, or {value:big.N}, {value:sci.N}, {value:eng.N} or {value:letters.N} with N 1 through 6".into(),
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
/// What a `{value...}` token substitutes: the plain scalar spelling (with an
/// optional decimal precision) or a big-number notation (`ui_numeric`).
#[derive(Clone, Copy)]
enum TokenKind {
    Scalar(Option<usize>),
    Big(ui_numeric::BigFormat),
}

/// Find bounded substitution tokens without treating surrounding text as code.
/// Other braces remain literal, but misspelled value tokens are rejected.
fn binding_tokens(format: &str) -> Result<Vec<(usize, usize, TokenKind)>, String> {
    let mut tokens = Vec::new();
    let mut offset = 0;
    while let Some(start) = format[offset..].find("{value") {
        let start = offset + start;
        let end = start + format[start..].find('}').ok_or("Unclosed UI value token")? + 1;
        let token = &format[start..end];
        let kind = if token == "{value}" {
            TokenKind::Scalar(None)
        } else if token.len() == 10
            && token.starts_with("{value:.")
            && (b'0'..=b'6').contains(&token.as_bytes()[8])
        {
            TokenKind::Scalar(Some(usize::from(token.as_bytes()[8] - b'0')))
        } else if let Some(big) = token
            .strip_prefix("{value:")
            .and_then(|rest| rest.strip_suffix('}'))
            .and_then(ui_numeric::BigFormat::parse)
        {
            TokenKind::Big(big)
        } else {
            return Err("UI numeric format requires {value:.0} through {value:.6}, {value:big} or {value:big.N}, {value:sci.N}, {value:eng.N}, {value:letters.N} with N 1 through 6".into());
        };
        tokens.push((start, end, kind));
        offset = end;
    }
    if tokens.is_empty() {
        return Err("UI format requires a value token".into());
    }
    Ok(tokens)
}

/// Zero-DOM typed scalar value for direct UI resource bindings without intermediate
/// `serde_json::Value` tree allocation.
#[derive(Clone, Debug, PartialEq)]
pub enum UiBoundValue<'a> {
    Str(std::borrow::Cow<'a, str>),
    I64(i64),
    U64(u64),
    F32(f32),
    F64(f64),
    Bool(bool),
    Null,
}

impl UiBoundValue<'_> {
    pub fn as_f64(&self) -> Option<f64> {
        match *self {
            Self::I64(v) => Some(v as f64),
            Self::U64(v) => Some(v as f64),
            Self::F32(v) => v.is_finite().then_some(f64::from(v)),
            Self::F64(v) => v.is_finite().then_some(v),
            _ => None,
        }
    }

    pub fn hash_into_u64(&self, h0: &mut u64, h1: &mut u64) {
        let mix = |a: &mut u64, b: &mut u64, v: u64| {
            *a = (*a ^ v).wrapping_mul(0x1000_0000_01b3);
            *b = (*b ^ v.rotate_left(29)).wrapping_mul(0x9e37_79b9_7f4a_7c15);
        };
        match self {
            Self::Str(s) => {
                mix(h0, h1, 1);
                mix(h0, h1, s.len() as u64);
                for chunk in s.as_bytes().chunks(8) {
                    let mut buf = [0u8; 8];
                    buf[..chunk.len()].copy_from_slice(chunk);
                    mix(h0, h1, u64::from_le_bytes(buf));
                }
            }
            Self::I64(v) => {
                mix(h0, h1, 2);
                mix(h0, h1, *v as u64);
            }
            Self::U64(v) => {
                mix(h0, h1, 3);
                mix(h0, h1, *v);
            }
            Self::F32(v) => {
                mix(h0, h1, 4);
                mix(h0, h1, u64::from(v.to_bits()));
            }
            Self::F64(v) => {
                mix(h0, h1, 5);
                mix(h0, h1, v.to_bits());
            }
            Self::Bool(v) => {
                mix(h0, h1, 6);
                mix(h0, h1, u64::from(*v));
            }
            Self::Null => {
                mix(h0, h1, 7);
            }
        }
    }

    pub fn hash_into(&self, hasher: &mut sha2::Sha256) {
        use sha2::Digest as _;
        match self {
            Self::Str(s) => {
                hasher.update([1u8]);
                hasher.update((s.len() as u64).to_le_bytes());
                hasher.update(s.as_bytes());
            }
            Self::I64(v) => {
                hasher.update([2u8]);
                hasher.update(v.to_le_bytes());
            }
            Self::U64(v) => {
                hasher.update([3u8]);
                hasher.update(v.to_le_bytes());
            }
            Self::F32(v) => {
                hasher.update([4u8]);
                hasher.update(v.to_bits().to_le_bytes());
            }
            Self::F64(v) => {
                hasher.update([5u8]);
                hasher.update(v.to_bits().to_le_bytes());
            }
            Self::Bool(v) => {
                hasher.update([6u8, u8::from(*v)]);
            }
            Self::Null => {
                hasher.update([7u8]);
            }
        }
    }
}

fn scalar_text_typed(value: &UiBoundValue<'_>, kind: TokenKind) -> Result<String, String> {
    let precision = match kind {
        TokenKind::Big(big) => {
            let json_val = match value {
                UiBoundValue::Str(s) => Value::String(s.as_ref().to_owned()),
                UiBoundValue::I64(v) => Value::from(*v),
                UiBoundValue::U64(v) => Value::from(*v),
                UiBoundValue::F32(v) => serde_json::Number::from_f64(f64::from(*v))
                    .map(Value::Number)
                    .ok_or("UI bindings must resolve to a finite scalar value")?,
                UiBoundValue::F64(v) => serde_json::Number::from_f64(*v)
                    .map(Value::Number)
                    .ok_or("UI bindings must resolve to a finite scalar value")?,
                UiBoundValue::Bool(v) => Value::Bool(*v),
                UiBoundValue::Null => Value::Null,
            };
            return big.format(&json_val);
        }
        TokenKind::Scalar(precision) => precision,
    };
    if let Some(precision) = precision {
        let number = value
            .as_f64()
            .ok_or("UI precision requires a numeric scalar")?;
        return Ok(format!("{number:.precision$}"));
    }
    Ok(match value {
        UiBoundValue::Str(s) => s.as_ref().to_owned(),
        UiBoundValue::Null => String::new(),
        UiBoundValue::I64(v) => v.to_string(),
        UiBoundValue::U64(v) => v.to_string(),
        UiBoundValue::F32(v) => {
            if !v.is_finite() {
                return Err("UI bindings must resolve to a finite scalar value".into());
            }
            v.to_string()
        }
        UiBoundValue::F64(wide) => {
            if !wide.is_finite() {
                return Err("UI bindings must resolve to a finite scalar value".into());
            }
            let narrow = *wide as f32;
            if f64::from(narrow) == *wide {
                narrow.to_string()
            } else {
                wide.to_string()
            }
        }
        UiBoundValue::Bool(v) => v.to_string(),
    })
}

/// Resolve a bound scalar directly from a typed value without allocating a `serde_json::Value`.
pub fn resolve_ui_binding_typed(
    binding: &UiBinding,
    value: &UiBoundValue<'_>,
) -> Result<String, String> {
    let tokens = binding_tokens(&binding.format)?;
    let mut result = String::with_capacity(binding.format.len() + 16);
    let mut offset = 0;
    for (start, end, kind) in tokens {
        let text = scalar_text_typed(value, kind)?;
        let literal = &binding.format[offset..start];
        if result
            .len()
            .saturating_add(literal.len())
            .saturating_add(text.len())
            > 8192
        {
            return Err("Resolved UI text exceeds 8192 bytes".into());
        }
        result.push_str(literal);
        result.push_str(&text);
        offset = end;
    }
    if result.len().saturating_add(binding.format.len() - offset) > 8192 {
        return Err("Resolved UI text exceeds 8192 bytes".into());
    }
    result.push_str(&binding.format[offset..]);
    Ok(result)
}

fn scalar_text(value: &Value, kind: TokenKind) -> Result<String, String> {
    let precision = match kind {
        TokenKind::Big(big) => return big.format(value),
        TokenKind::Scalar(precision) => precision,
    };
    if let Some(precision) = precision {
        let number = value
            .as_f64()
            .ok_or("UI precision requires a numeric scalar")?;
        return Ok(format!("{number:.precision$}"));
    }
    Ok(match value {
        Value::String(value) => value.clone(),
        Value::Null => String::new(),
        Value::Number(number) if number.is_f64() => {
            let wide = number.as_f64().unwrap();
            let narrow = wide as f32;
            // serde_json widens f32 resource values to f64. Recover their shortest
            // round-trip spelling without rounding genuine f64 values or integers.
            if f64::from(narrow) == wide {
                narrow.to_string()
            } else {
                number.to_string()
            }
        }
        Value::Number(_) | Value::Bool(_) => value.to_string(),
        _ => return Err("UI bindings must resolve to a scalar value".into()),
    })
}

/// Resolve a bound scalar. Missing paths fail explicitly, without evaluating code.
pub fn resolve_ui_text(element: &UiElement, resource: Option<&Value>) -> Result<String, String> {
    let Some(binding) = &element.binding else {
        return Ok(element.text.clone());
    };
    resolve_ui_binding(binding, resource)
}
pub(crate) fn resolve_ui_binding(
    binding: &UiBinding,
    resource: Option<&Value>,
) -> Result<String, String> {
    let value = resource
        .ok_or("UI binding resource is missing")?
        .pointer(&binding.pointer);
    resolve_ui_binding_value(binding, value)
}

fn resolve_ui_binding_value(binding: &UiBinding, value: Option<&Value>) -> Result<String, String> {
    let value = value.ok_or("UI binding JSON pointer is missing")?;
    let tokens = binding_tokens(&binding.format)?;
    let mut result = String::new();
    let mut offset = 0;
    for (start, end, kind) in tokens {
        let text = scalar_text(value, kind)?;
        let literal = &binding.format[offset..start];
        if result
            .len()
            .saturating_add(literal.len())
            .saturating_add(text.len())
            > 8192
        {
            return Err("Resolved UI text exceeds 8192 bytes".into());
        }
        result.push_str(literal);
        result.push_str(&text);
        offset = end;
    }
    if result.len().saturating_add(binding.format.len() - offset) > 8192 {
        return Err("Resolved UI text exceeds 8192 bytes".into());
    }
    result.push_str(&binding.format[offset..]);
    Ok(result)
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
        let margins = [
            if matches!(
                element.anchor,
                UiAnchor::Center | UiAnchor::TopCenter | UiAnchor::BottomCenter
            ) {
                0.
            } else {
                2. * x.max(0.)
            },
            if matches!(
                element.anchor,
                UiAnchor::Center | UiAnchor::CenterLeft | UiAnchor::CenterRight
            ) {
                0.
            } else {
                2. * y.max(0.)
            },
        ];
        // Padded responsive containers can have zero inner space. Keep legacy
        // fitting exact for ordinary viewports while allowing a collapsed box.
        w = w.min((viewport[0] - margins[0]).max(1.).min(viewport[0]));
        h = h.min((viewport[1] - margins[1]).max(1.).min(viewport[1]));
    }
    let [x, y] = match element.anchor {
        UiAnchor::TopLeft => [x, y],
        UiAnchor::TopCenter => [(viewport[0] - w) / 2. + x, y],
        UiAnchor::BottomCenter => [(viewport[0] - w) / 2. + x, viewport[1] - h - y],
        UiAnchor::CenterLeft => [x, (viewport[1] - h) / 2. + y],
        UiAnchor::CenterRight => [viewport[0] - w - x, (viewport[1] - h) / 2. + y],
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
struct UiBoundResourceCacheEntry {
    world_instance_id: u64,
    world_swap_epoch: u64,
    ui_component_epoch: u64,
    resource_versions: Vec<(String, u64)>,
}

static UI_BOUND_RESOURCE_CACHE: std::sync::OnceLock<
    std::sync::Mutex<Vec<UiBoundResourceCacheEntry>>,
> = std::sync::OnceLock::new();

fn ui_bound_resource_is_clean(
    world_instance_id: u64,
    world_swap_epoch: u64,
    ui_component_epoch: u64,
    resource_name: &str,
    version: u64,
) -> bool {
    let cache = UI_BOUND_RESOURCE_CACHE.get_or_init(|| std::sync::Mutex::new(Vec::new()));
    let entries = cache.lock().unwrap_or_else(|e| e.into_inner());
    entries.iter().any(|entry| {
        entry.world_instance_id == world_instance_id
            && entry.world_swap_epoch == world_swap_epoch
            && entry.ui_component_epoch == ui_component_epoch
            && entry
                .resource_versions
                .iter()
                .any(|(name, ver)| name == resource_name && *ver == version)
    })
}

fn record_ui_bound_resources_clean(
    world_instance_id: u64,
    world_swap_epoch: u64,
    ui_component_epoch: u64,
    resource_versions: Vec<(String, u64)>,
) {
    if resource_versions.is_empty() {
        return;
    }
    let cache = UI_BOUND_RESOURCE_CACHE.get_or_init(|| std::sync::Mutex::new(Vec::new()));
    let mut entries = cache.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(entry) = entries
        .iter_mut()
        .find(|e| e.world_instance_id == world_instance_id)
    {
        entry.world_swap_epoch = world_swap_epoch;
        entry.ui_component_epoch = ui_component_epoch;
        entry.resource_versions = resource_versions;
        return;
    }
    if entries.len() >= 32 {
        entries.remove(0);
    }
    entries.push(UiBoundResourceCacheEntry {
        world_instance_id,
        world_swap_epoch,
        ui_component_epoch,
        resource_versions,
    });
}

pub(crate) fn update(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    if !world.has_component_type::<UiElement>() {
        return Ok(());
    }
    let has_locale = world.has_component_type::<crate::UiLocalized>();
    let mut unbound_updates: Vec<(String, bool, UiState)> = Vec::new();
    // Group bound UI elements by resource name, tracking whether every member already
    // has a `UiState` and whether any member uses `UiLocalized`.
    struct BoundGroup {
        ids: Vec<String>,
        all_have_state: bool,
        any_localized: bool,
    }
    let mut bound_groups = BTreeMap::<String, BoundGroup>::new();
    for (view, element) in world.iter_views_with::<UiElement>() {
        let id = view.id();
        if let Some(binding) = &element.binding {
            let has_state = view.get::<UiState>().is_some();
            let is_localized = has_locale && view.get::<crate::UiLocalized>().is_some();
            let group = bound_groups
                .entry(binding.resource.clone())
                .or_insert_with(|| BoundGroup {
                    ids: Vec::new(),
                    all_have_state: true,
                    any_localized: false,
                });
            group.ids.push(id.into());
            group.all_have_state &= has_state;
            group.any_localized |= is_localized;
            continue;
        }
        let visible = element.visible;
        let localized = if has_locale && view.get::<crate::UiLocalized>().is_some() {
            crate::ui_locale::world_localization(world, id)?
        } else {
            None
        };
        let text: std::borrow::Cow<'_, str> = if let Some(report) = localized {
            std::borrow::Cow::Owned(report.text)
        } else {
            std::borrow::Cow::Borrowed(element.text.as_str())
        };
        if text.len() > 8192 {
            return Err("Resolved UI text exceeds8192 bytes".into());
        }
        if let Some(existing) = view.get::<UiState>() {
            if existing.visible == visible && existing.text == text.as_ref() {
                continue;
            }
            unbound_updates.push((
                id.into(),
                true,
                UiState {
                    text: text.into_owned(),
                    visible,
                },
            ));
        } else {
            unbound_updates.push((
                id.into(),
                false,
                UiState {
                    text: text.into_owned(),
                    visible,
                },
            ));
        }
    }
    for (id, exists, state) in unbound_updates {
        if exists {
            validate_ui_state(&state)?;
            *world.get_mut::<UiState>(&id).unwrap() = state;
        } else {
            world.insert(&id, state)?;
        }
    }
    if bound_groups.is_empty() {
        return Ok(());
    }
    let world_instance_id = world.world_instance_id();
    let world_swap_epoch = world.world_swap_epoch();
    let pre_bound_ui_epoch = world.ui_component_epoch();
    let mut clean_versions: Vec<(String, u64)> = Vec::with_capacity(bound_groups.len());
    // Resolve each shared resource via `resource_version_by_name` dirty skip when unchanged,
    // and zero-DOM streaming `read_resource_pointers` when dirty (avoiding full-resource JSON DOM).
    for (resource_name, group) in bound_groups {
        let res_version = world.resource_version_by_name(&resource_name);
        if !group.any_localized
            && group.all_have_state
            && let Some(ver) = res_version
            && ui_bound_resource_is_clean(
                world_instance_id,
                world_swap_epoch,
                pre_bound_ui_epoch,
                &resource_name,
                ver,
            )
        {
            clean_versions.push((resource_name, ver));
            continue;
        }
        let values = {
            let mut pointers: Vec<&str> = Vec::with_capacity(group.ids.len());
            for id in &group.ids {
                let element = world.get::<UiElement>(id).unwrap();
                let ptr = element.binding.as_ref().map_or("", |b| b.pointer.as_str());
                pointers.push(ptr);
            }
            world.read_resource_pointers(&resource_name, &pointers)?
        };
        for (id, value) in group.ids.into_iter().zip(values) {
            let next = {
                let element = world.get::<UiElement>(&id).unwrap();
                let visible = element.visible;
                let localized = if group.any_localized {
                    crate::ui_locale::world_localization(world, &id)?
                } else {
                    None
                };
                let text: std::borrow::Cow<'_, str> = if let Some(report) = localized {
                    std::borrow::Cow::Owned(report.text)
                } else {
                    let binding = element.binding.as_ref().unwrap();
                    std::borrow::Cow::Owned(resolve_ui_binding_value(binding, value.as_ref())?)
                };
                if text.len() > 8192 {
                    return Err("Resolved UI text exceeds8192 bytes".into());
                }
                if let Some(existing) = world.get::<UiState>(&id) {
                    if existing.visible == visible && existing.text == text.as_ref() {
                        continue;
                    }
                    Some((
                        true,
                        UiState {
                            text: text.into_owned(),
                            visible,
                        },
                    ))
                } else {
                    Some((
                        false,
                        UiState {
                            text: text.into_owned(),
                            visible,
                        },
                    ))
                }
            };
            if let Some((exists, state)) = next {
                if exists {
                    validate_ui_state(&state)?;
                    *world.get_mut::<UiState>(&id).unwrap() = state;
                } else {
                    world.insert(&id, state)?;
                }
            }
        }
        if !group.any_localized
            && let Some(ver) = res_version
        {
            clean_versions.push((resource_name, ver));
        }
    }
    let post_bound_ui_epoch = world.ui_component_epoch();
    record_ui_bound_resources_clean(
        world_instance_id,
        world_swap_epoch,
        post_bound_ui_epoch,
        clean_versions,
    );
    Ok(())
}

pub(crate) fn is_active(world: &EngineWorld, _: &TickContext) -> bool {
    world.has_component_type::<UiElement>()
}

pub(crate) fn update_parallel(
    world: &engine_core::ReadWorld<'_>,
    _: &TickContext,
    out: &mut engine_core::ParallelWriteBuffer<'_>,
) -> Result<(), String> {
    if !world.has_component_type::<UiElement>() {
        return Ok(());
    }
    let has_locale = world.has_component_type::<crate::UiLocalized>();
    let mut any_ui_state_written = false;
    struct BoundGroupParallel {
        items: Vec<(engine_core::EntityHandle, String)>,
        all_have_state: bool,
        any_localized: bool,
    }
    let mut bound_groups = BTreeMap::<String, BoundGroupParallel>::new();
    for (handle, element) in world.iter_handles::<UiElement>()? {
        let id = world.entity_id(handle)?.unwrap();
        let existing_state = world.get_by_handle::<UiState>(handle)?;
        if let Some(binding) = &element.binding {
            let has_state = existing_state.is_some();
            let is_localized =
                has_locale && world.get_by_handle::<crate::UiLocalized>(handle)?.is_some();
            let group = bound_groups
                .entry(binding.resource.clone())
                .or_insert_with(|| BoundGroupParallel {
                    items: Vec::new(),
                    all_have_state: true,
                    any_localized: false,
                });
            group.items.push((handle, id.to_owned()));
            group.all_have_state &= has_state;
            group.any_localized |= is_localized;
            continue;
        }
        let visible = element.visible;
        let localized =
            if has_locale && world.get_by_handle::<crate::UiLocalized>(handle)?.is_some() {
                crate::ui_locale::world_localization_read(world, id)?
            } else {
                None
            };
        let text: std::borrow::Cow<'_, str> = if let Some(report) = localized {
            std::borrow::Cow::Owned(report.text)
        } else {
            std::borrow::Cow::Borrowed(element.text.as_str())
        };
        if text.len() > 8192 {
            return Err("Resolved UI text exceeds8192 bytes".into());
        }
        if let Some(existing) = existing_state
            && existing.visible == visible
            && existing.text == text.as_ref()
        {
            continue;
        }
        let next_state = UiState {
            text: text.into_owned(),
            visible,
        };
        validate_ui_state(&next_state)?;
        out.set_by_handle(handle, next_state)?;
        any_ui_state_written = true;
    }
    if bound_groups.is_empty() {
        return Ok(());
    }
    let world_instance_id = world.world_instance_id();
    let world_swap_epoch = world.world_swap_epoch();
    let pre_bound_ui_epoch = world.ui_component_epoch();
    let mut clean_versions: Vec<(String, u64)> = Vec::with_capacity(bound_groups.len());
    for (resource_name, group) in bound_groups {
        let res_version = world.resource_version_by_name(&resource_name);
        if !group.any_localized
            && group.all_have_state
            && let Some(ver) = res_version
            && ui_bound_resource_is_clean(
                world_instance_id,
                world_swap_epoch,
                pre_bound_ui_epoch,
                &resource_name,
                ver,
            )
        {
            clean_versions.push((resource_name, ver));
            continue;
        }
        let values = {
            let mut pointers: Vec<&str> = Vec::with_capacity(group.items.len());
            for &(handle, _) in &group.items {
                let element = world.get_by_handle::<UiElement>(handle)?.unwrap();
                let ptr = element.binding.as_ref().map_or("", |b| b.pointer.as_str());
                pointers.push(ptr);
            }
            world.read_ui_bound_resource_pointers(&resource_name, &pointers)?
        };
        for ((handle, id), value) in group.items.into_iter().zip(values) {
            let element = world.get_by_handle::<UiElement>(handle)?.unwrap();
            let visible = element.visible;
            let localized = if group.any_localized {
                crate::ui_locale::world_localization_read(world, &id)?
            } else {
                None
            };
            let text: std::borrow::Cow<'_, str> = if let Some(report) = localized {
                std::borrow::Cow::Owned(report.text)
            } else {
                let binding = element.binding.as_ref().unwrap();
                std::borrow::Cow::Owned(resolve_ui_binding_value(binding, value.as_ref())?)
            };
            if text.len() > 8192 {
                return Err("Resolved UI text exceeds8192 bytes".into());
            }
            if let Some(existing) = world.get_by_handle::<UiState>(handle)?
                && existing.visible == visible
                && existing.text == text.as_ref()
            {
                continue;
            }
            let next_state = UiState {
                text: text.into_owned(),
                visible,
            };
            validate_ui_state(&next_state)?;
            out.set_by_handle(handle, next_state)?;
            any_ui_state_written = true;
        }
        if !group.any_localized
            && let Some(ver) = res_version
        {
            clean_versions.push((resource_name, ver));
        }
    }
    if !any_ui_state_written {
        record_ui_bound_resources_clean(
            world_instance_id,
            world_swap_epoch,
            pre_bound_ui_epoch,
            clean_versions,
        );
    }
    Ok(())
}
pub(crate) fn validate_actions(world: &EngineWorld) -> Result<(), String> {
    for (id, element) in world.iter::<UiElement>() {
        if let Some(action) = &element.action
            && !world.has_action(action)
        {
            return Err(format!(
                "UI button {id} references unregistered action {action}"
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_core::{EngineBuilder, InputState, SystemDescriptor, Transform};
    use engine_model::{EntityDef, Scene};
    use serde_json::json;

    #[derive(Clone, Default, Serialize, Deserialize)]
    struct TestHudRes {
        score: u32,
        health: f32,
        unrelated_counter: u64,
    }

    #[test]
    fn bound_ui_update_resolves_via_zero_dom_pointers_and_skips_unchanged_resources() {
        let mut b = EngineBuilder::new();
        b.register_component::<UiElement>(crate::UI, json!({}), validate_ui)
            .unwrap();
        b.register_component::<UiState>(crate::UI_STATE, json!({}), validate_ui_state)
            .unwrap();
        b.register_resource("test.hud@1", TestHudRes::default(), |_| Ok(()))
            .unwrap();
        const ID1: &str = "ab100000-0000-4000-8000-000000000001";
        const ID2: &str = "ab100000-0000-4000-8000-000000000002";
        b.add_system(
            SystemDescriptor::new("test.hud.driver").before("ui.update"),
            |world, ctx| {
                match ctx.tick {
                    2 => {
                        let hud = world.resource_mut::<TestHudRes>().unwrap();
                        hud.score = 42;
                        hud.health = 87.5;
                    }
                    3 => {
                        world
                            .resource_mut::<TestHudRes>()
                            .unwrap()
                            .unrelated_counter = 999;
                    }
                    4 => {
                        world
                            .get_mut::<UiElement>(ID1)
                            .unwrap()
                            .binding
                            .as_mut()
                            .unwrap()
                            .pointer = "/does_not_exist".into();
                    }
                    _ => {}
                }
                Ok(())
            },
        )
        .unwrap();
        b.add_system(SystemDescriptor::new("ui.update"), update)
            .unwrap();

        let scene = Scene {
            schema_version: 1,
            id: "ab100000-0000-4000-8000-ffffffffffff".into(),
            label: "UiBoundTest".into(),
            entities: BTreeMap::from([
                (
                    ID1.into(),
                    EntityDef {
                        label: "Score".into(),
                        parent: None,
                        components: BTreeMap::from([
                            ("engine.transform3d@1".into(), json!(Transform::default())),
                            (
                                crate::UI.into(),
                                json!(UiElement {
                                    binding: Some(UiBinding {
                                        resource: "test.hud@1".into(),
                                        pointer: "/score".into(),
                                        format: "SCORE {value}".into(),
                                    }),
                                    ..Default::default()
                                }),
                            ),
                        ]),
                    },
                ),
                (
                    ID2.into(),
                    EntityDef {
                        label: "Health".into(),
                        parent: None,
                        components: BTreeMap::from([
                            ("engine.transform3d@1".into(), json!(Transform::default())),
                            (
                                crate::UI.into(),
                                json!(UiElement {
                                    binding: Some(UiBinding {
                                        resource: "test.hud@1".into(),
                                        pointer: "/health".into(),
                                        format: "HP {value:.1}".into(),
                                    }),
                                    ..Default::default()
                                }),
                            ),
                        ]),
                    },
                ),
            ]),
        };

        let mut engine = b.build(scene, 1).unwrap();
        // Tick 0: initial UiState population.
        engine.step(InputState::default()).unwrap();
        assert_eq!(engine.world().get::<UiState>(ID1).unwrap().text, "SCORE 0");
        assert_eq!(engine.world().get::<UiState>(ID2).unwrap().text, "HP 0.0");

        // Tick 1: unchanged resource hits resource_version dirty skip.
        let ui_epoch_before = engine.world().ui_component_epoch();
        engine.step(InputState::default()).unwrap();
        assert_eq!(engine.world().ui_component_epoch(), ui_epoch_before);

        // Tick 2: mutating bound fields updates UiState via zero-DOM read_resource_pointers.
        engine.step(InputState::default()).unwrap();
        assert_eq!(engine.world().get::<UiState>(ID1).unwrap().text, "SCORE 42");
        assert_eq!(engine.world().get::<UiState>(ID2).unwrap().text, "HP 87.5");

        // Tick 3: mutating only unrelated sibling field leaves UiState untouched (zero writes).
        let ui_epoch_mid = engine.world().ui_component_epoch();
        engine.step(InputState::default()).unwrap();
        assert_eq!(engine.world().ui_component_epoch(), ui_epoch_mid);

        // Tick 4: missing pointer still fails explicitly with exact error.
        let err = engine.step(InputState::default()).unwrap_err();
        assert!(
            err.contains("UI binding JSON pointer is missing"),
            "got {err}"
        );
    }
}
