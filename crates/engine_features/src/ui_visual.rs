//! Shared, read-only UI appearance. Device hover/focus/press observations select
//! a pre-resolved paint; they never enter saves or change layout/hit geometry.
use crate::{UiElement, UiLayout, ui_source::UiSource};
use engine_core::{Component, EngineBuilder, EngineWorld};
use engine_model::{AssetKind, AssetPathSegment, AssetReferenceDeclaration};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

pub const UI_IMAGE: &str = "engine.ui_image@1";
pub const UI_THEME: &str = "engine.ui_theme@1";
pub const UI_STYLE: &str = "engine.ui_style@1";

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct UiPaint {
    pub color: Option<[f32; 4]>,
    pub background: Option<[f32; 4]>,
    pub border_color: Option<[f32; 4]>,
    pub border_width: Option<f32>,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct UiStyleRule {
    pub font_size: Option<f32>,
    pub padding: Option<[f32; 4]>,
    pub gap: Option<f32>,
    pub normal: UiPaint,
    pub hover: UiPaint,
    pub pressed: UiPaint,
    pub focused: UiPaint,
    pub disabled: UiPaint,
}
#[derive(Component, Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct UiTheme {
    pub styles: BTreeMap<String, UiStyleRule>,
}
#[derive(Component, Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct UiStyle {
    pub theme: Option<String>,
    pub name: String,
    pub overrides: UiStyleRule,
    pub disabled: bool,
}
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct UiImage {
    pub texture: String,
    /// Actual immutable image dimensions. Devices verify these at admission.
    pub size: [u32; 2],
    /// Atlas source x/y/width/height in pixels.
    pub source: [u32; 4],
    /// Top/right/bottom/left. Zero gives one stretched image; otherwise nine-slice.
    #[serde(default)]
    pub insets: [u32; 4],
    /// Multiplicative encoded-sRGB color and opacity, matching other UI paint.
    #[serde(default = "white_tint")]
    pub tint: [f32; 4],
}
fn white_tint() -> [f32; 4] {
    [1.; 4]
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct UiImageQuad {
    pub source: [f32; 4],
    /// Local CSS pixel rectangle, before ancestor clipping.
    pub rect: [f32; 4],
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct UiImageReport {
    pub texture: String,
    pub size: [u32; 2],
    pub quads: Vec<UiImageQuad>,
    pub tint: [f32; 4],
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct UiVisualReport {
    pub disabled: bool,
    pub font_size: f32,
    pub normal: UiPaint,
    pub hover: UiPaint,
    pub pressed: UiPaint,
    pub focused: UiPaint,
    pub disabled_paint: UiPaint,
}
impl UiVisualReport {
    /// Exclusive precedence keeps adapters from implementing different cascades.
    pub fn paint(&self, hover: bool, pressed: bool, focused: bool) -> &UiPaint {
        if self.disabled {
            &self.disabled_paint
        } else if pressed {
            &self.pressed
        } else if focused {
            &self.focused
        } else if hover {
            &self.hover
        } else {
            &self.normal
        }
    }
}
impl UiPaint {
    pub(crate) fn overlay(&mut self, other: &Self) {
        if other.color.is_some() {
            self.color = other.color;
        }
        if other.background.is_some() {
            self.background = other.background;
        }
        if other.border_color.is_some() {
            self.border_color = other.border_color;
        }
        if other.border_width.is_some() {
            self.border_width = other.border_width;
        }
    }
}
impl UiStyleRule {
    pub(crate) fn overlay(&mut self, other: &Self) {
        if other.font_size.is_some() {
            self.font_size = other.font_size;
        }
        if other.padding.is_some() {
            self.padding = other.padding;
        }
        if other.gap.is_some() {
            self.gap = other.gap;
        }
        self.normal.overlay(&other.normal);
        self.hover.overlay(&other.hover);
        self.pressed.overlay(&other.pressed);
        self.focused.overlay(&other.focused);
        self.disabled.overlay(&other.disabled);
    }
}
fn bounded(v: f32, max: f32) -> bool {
    v.is_finite() && (0.0..=max).contains(&v)
}
pub(crate) fn validate_rule(rule: &UiStyleRule) -> Result<(), String> {
    if rule
        .font_size
        .is_some_and(|v| !v.is_finite() || !(6.0..=256.0).contains(&v))
        || rule
            .padding
            .is_some_and(|v| v.iter().any(|v| !bounded(*v, 32768.)))
        || rule.gap.is_some_and(|v| !bounded(v, 32768.))
    {
        return Err("UI style exceeds font/spacing bounds".into());
    }
    for paint in [
        &rule.normal,
        &rule.hover,
        &rule.pressed,
        &rule.focused,
        &rule.disabled,
    ] {
        if [paint.color, paint.background, paint.border_color]
            .into_iter()
            .flatten()
            .flatten()
            .any(|v| !bounded(v, 1.))
            || paint.border_width.is_some_and(|v| !bounded(v, 32.))
        {
            return Err("UI paint requires finite RGBA in 0..1 and border width in 0..32".into());
        }
    }
    Ok(())
}
fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 96
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
}
pub fn validate_ui_theme(theme: &UiTheme) -> Result<(), String> {
    if theme.styles.is_empty()
        || theme.styles.len() > 64
        || theme.styles.keys().any(|k| !valid_name(k))
    {
        return Err("UI theme requires 1..64 bounded named styles".into());
    }
    for rule in theme.styles.values() {
        validate_rule(rule)?;
    }
    Ok(())
}
pub fn validate_ui_style(style: &UiStyle) -> Result<(), String> {
    if style.theme.as_ref().is_some_and(|id| {
        !uuid::Uuid::parse_str(id).is_ok_and(|uuid| uuid.to_string() == *id)
            || !valid_name(&style.name)
    }) || (style.theme.is_none() && !style.name.is_empty())
    {
        return Err(
            "UI style requires an explicit theme UUID and style name, or only local overrides"
                .into(),
        );
    }
    validate_rule(&style.overrides)
}
pub fn validate_ui_image(image: &UiImage) -> Result<(), String> {
    if !image
        .tint
        .iter()
        .all(|v| v.is_finite() && (0.0..=1.0).contains(v))
    {
        return Err("UI image tint must be finite RGBA within [0,1]".into());
    }
    let [x, y, w, h] = image.source;
    let [t, r, b, l] = image.insets;
    if image.texture.len() != 64
        || !image
            .texture
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        || image.size.iter().any(|s| !(1..=4096).contains(s))
        || u64::from(image.size[0]) * u64::from(image.size[1]) > 4_194_304
        || w == 0
        || h == 0
        || u64::from(x) + u64::from(w) > u64::from(image.size[0])
        || u64::from(y) + u64::from(h) > u64::from(image.size[1])
        || u64::from(l) + u64::from(r) >= u64::from(w)
        || u64::from(t) + u64::from(b) >= u64::from(h)
    {
        return Err("UI image needs a texture hash, bounded actual size, contained source and nonempty nine-slice center".into());
    }
    Ok(())
}
impl UiImage {
    pub fn resolve(&self, size: [f32; 2]) -> UiImageReport {
        let [x, y, w, h] = self.source.map(|v| v as f32);
        let [t, r, b, l] = self.insets.map(|v| v as f32);
        let horizontal = (size[0] / (l + r).max(1.)).min(1.);
        let vertical = (size[1] / (t + b).max(1.)).min(1.);
        let sx = [x, x + l, x + w - r, x + w];
        let sy = [y, y + t, y + h - b, y + h];
        let dx = [0., l * horizontal, size[0] - r * horizontal, size[0]];
        let dy = [0., t * vertical, size[1] - b * vertical, size[1]];
        let mut quads = Vec::new();
        for row in 0..3 {
            for col in 0..3 {
                let source = [
                    sx[col],
                    sy[row],
                    sx[col + 1] - sx[col],
                    sy[row + 1] - sy[row],
                ];
                let rect = [
                    dx[col],
                    dy[row],
                    dx[col + 1] - dx[col],
                    dy[row + 1] - dy[row],
                ];
                if source[2] > 0. && source[3] > 0. && rect[2] > 0. && rect[3] > 0. {
                    quads.push(UiImageQuad { source, rect });
                }
            }
        }
        UiImageReport {
            texture: self.texture.clone(),
            size: self.size,
            quads,
            tint: self.tint,
        }
    }
}
pub(crate) fn resolve_style(
    source: UiSource<'_>,
    id: &str,
    ui: &mut std::borrow::Cow<'_, UiElement>,
    layout: &mut std::borrow::Cow<'_, UiLayout>,
) -> Result<Option<UiVisualReport>, String> {
    let Some(style) = source.component::<UiStyle>(id, UI_STYLE)? else {
        return Ok(None);
    };
    validate_ui_style(&style)?;
    let ui = ui.to_mut();
    let layout = layout.to_mut();
    let mut rule = if let Some(theme_id) = &style.theme {
        // Live layout borrows the shared theme; only the selected rule is copied.
        let theme: std::borrow::Cow<'_, UiTheme> = match source {
            UiSource::Scene(scene) => std::borrow::Cow::Owned(
                serde_json::from_value(
                    scene
                        .entities
                        .get(theme_id)
                        .and_then(|e| e.components.get(UI_THEME))
                        .ok_or("UI theme entity missing")?
                        .clone(),
                )
                .map_err(|e| e.to_string())?,
            ),
            UiSource::World(world) => std::borrow::Cow::Borrowed(
                world
                    .get::<UiTheme>(theme_id)
                    .ok_or("UI theme entity missing")?,
            ),
        };
        validate_ui_theme(&theme)?;
        theme
            .styles
            .get(&style.name)
            .ok_or("Named UI style missing from theme")?
            .clone()
    } else {
        UiStyleRule::default()
    };
    rule.overlay(&style.overrides);
    if let Some(v) = rule.font_size {
        ui.font_size = v;
    }
    if let Some(v) = rule.padding {
        layout.padding = v;
    }
    if let Some(v) = rule.gap {
        layout.gap = v;
    }
    let mut normal = UiPaint {
        color: Some(ui.color),
        background: Some(ui.background),
        border_color: Some([0.; 4]),
        border_width: Some(0.),
    };
    normal.overlay(&rule.normal);
    ui.color = normal.color.unwrap();
    ui.background = normal.background.unwrap();
    let state = |p: &UiPaint| {
        let mut resolved = normal.clone();
        resolved.overlay(p);
        resolved
    };
    Ok(Some(UiVisualReport {
        disabled: style.disabled,
        font_size: ui.font_size,
        hover: state(&rule.hover),
        pressed: state(&rule.pressed),
        focused: state(&rule.focused),
        disabled_paint: state(&rule.disabled),
        normal,
    }))
}
pub fn ui_texture_ids(world: &EngineWorld) -> Vec<String> {
    let mut ids = world
        .query::<UiImage>()
        .iter()
        .filter_map(|id| world.get::<UiImage>(id).map(|i| i.texture.clone()))
        .collect::<BTreeSet<_>>();
    for id in world.query::<crate::UiWidget>() {
        if let Some(crate::UiWidget {
            control: crate::UiWidgetKind::Collection { collection },
            ..
        }) = world.get::<crate::UiWidget>(&id)
            && let Some(p) = &collection.presentation
        {
            ids.extend(
                p.items
                    .values()
                    .filter_map(|i| i.image.as_ref())
                    .map(|i| i.texture.clone()),
            );
        }
    }
    ids.into_iter().collect()
}
pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_component::<UiImage>(UI_IMAGE,json!({"requires":[crate::UI],"description":"Atlas image or nine-slice panel; texture dimensions checked by devices; nearest sampling; insets top/right/bottom/left. All sources remain asset dependencies while hidden.","fields":{"texture":{"type":"string","format":"sha256"},"size":{"type":"integer_array","length":2},"source":{"type":"integer_array","length":4},"insets":{"type":"integer_array","length":4,"default":[0,0,0,0]},"tint":{"type":"float_array","length":4,"range":[0,1],"default":[1,1,1,1]}}}),validate_ui_image)?;
    builder.register_component_asset_references(
        UI_IMAGE,
        vec![AssetReferenceDeclaration::new(
            AssetKind::Texture,
            vec![AssetPathSegment::field("texture")],
        )],
    )?;
    let paint = json!({"type":"object","fields":{
        "color":{"type":"float_array_or_null","length":4,"range":[0,1]},
        "background":{"type":"float_array_or_null","length":4,"range":[0,1]},
        "border_color":{"type":"float_array_or_null","length":4,"range":[0,1]},
        "border_width":{"type":"number_or_null","range":[0,32]}
    }});
    let rule = json!({"type":"object","fields":{
        "font_size":{"type":"number_or_null","range":[6,256]},
        "padding":{"type":"float_array_or_null","length":4,"order":"top,right,bottom,left","range":[0,32768]},
        "gap":{"type":"number_or_null","range":[0,32768]},
        "normal":paint,"hover":paint,"pressed":paint,"focused":paint,"disabled":paint
    }});
    builder.register_component::<UiTheme>(UI_THEME, json!({
        "description":"Explicit shared named styles. State paints never resize hit geometry.",
        "fields":{"styles":{"type":"object","min_properties":1,"max_properties":64,"values":rule}}
    }),validate_ui_theme)?;
    builder.register_component::<UiStyle>(UI_STYLE, json!({
        "requires":[crate::UI],"entity_references":["/theme"],
        "description":"Theme/name plus local overrides. Precedence disabled > pressed > focused > hover > normal.",
        "fields":{"theme":{"type":"string_or_null","format":"uuid"},"name":{"type":"string","default":""},
            "overrides":rule,"disabled":{"type":"boolean","default":false}}
    }),validate_ui_style)?;
    Ok(())
}
