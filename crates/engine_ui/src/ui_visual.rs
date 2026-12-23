//! Shared, read-only UI appearance. Device hover/focus/press observations select
//! a pre-resolved paint; they never enter saves or change layout/hit geometry.
use crate::{UiElement, UiLayout};
use engine_core::{Component, EngineBuilder, EngineWorld};
use engine_model::{AssetKind, AssetPathSegment, AssetReferenceDeclaration};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub const UI_IMAGE: &str = "engine.ui_image@1";
pub const UI_THEME: &str = "engine.ui_theme@1";
pub const UI_STYLE: &str = "engine.ui_style@1";
pub const MAX_UI_IMAGE_OVERLAYS: usize = 8;

fn is_false(value: &bool) -> bool {
    !value
}
fn is_zero(value: &u16) -> bool {
    *value == 0
}
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum UiOutlineShape {
    #[default]
    Square,
    Diamond,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct UiTextOutline {
    pub color: [f32; 4],
    #[serde(default = "outline_width")]
    pub width: u8,
    #[serde(default)]
    pub shape: UiOutlineShape,
}
fn outline_width() -> u8 {
    1
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct UiTextShadow {
    pub color: [f32; 4],
    #[serde(default = "shadow_offset")]
    pub offset: [i8; 2],
}
fn shadow_offset() -> [i8; 2] {
    [0, 1]
}
impl UiTextOutline {
    pub fn offsets(&self) -> Vec<[i32; 2]> {
        let w = i32::from(self.width);
        (-w..=w)
            .flat_map(|y| (-w..=w).map(move |x| [x, y]))
            .filter(|[x, y]| {
                (*x != 0 || *y != 0)
                    && (self.shape == UiOutlineShape::Square || x.abs() + y.abs() <= w)
            })
            .collect()
    }
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct UiPaint {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub face_image: Option<UiImage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub face_offset: Option<[f32; 2]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub face_inset: Option<[f32; 4]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text_outline: Option<UiTextOutline>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text_shadow: Option<UiTextShadow>,
    pub color: Option<[f32; 4]>,
    pub background: Option<[f32; 4]>,
    pub border_color: Option<[f32; 4]>,
    pub border_width: Option<f32>,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct UiStyleRule {
    #[serde(skip_serializing_if = "UiPaint::is_empty")]
    pub selected: UiPaint,
    #[serde(skip_serializing_if = "UiPaint::is_empty")]
    pub attention: UiPaint,
    #[serde(skip_serializing_if = "UiPaint::is_empty")]
    pub released: UiPaint,
    // Presence matters for local overrides: explicit zero disables theme release.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub release_ms: Option<u16>,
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
    #[serde(skip_serializing_if = "is_false")]
    pub selected: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub attention: bool,
    pub theme: Option<String>,
    pub name: String,
    pub overrides: UiStyleRule,
    pub disabled: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct UiImageOverlay {
    pub texture: String,
    /// Actual immutable image dimensions. Devices verify these at admission.
    pub size: [u32; 2],
    /// Atlas source x/y/width/height in pixels.
    pub source: [u32; 4],
    /// Local CSS pixel rectangle `[x, y, width, height]` inside the element's box.
    pub rect: [f32; 4],
    /// Top/right/bottom/left. Zero gives one stretched image; otherwise nine-slice.
    #[serde(default)]
    pub insets: [u32; 4],
    /// Multiplicative encoded-sRGB color and opacity, matching other UI paint.
    #[serde(default = "white_tint")]
    pub tint: [f32; 4],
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
    /// Optional additional icon/overlay layers (at most 8) painted in order after
    /// the base image and before progress fills, borders and text.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub overlays: Vec<UiImageOverlay>,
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
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub overlays: Vec<UiImageReport>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct UiVisualReport {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub released: Option<UiPaint>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub release_ms: u16,
    pub disabled: bool,
    pub font_size: f32,
    pub normal: UiPaint,
    pub hover: UiPaint,
    pub pressed: UiPaint,
    pub focused: UiPaint,
    pub disabled_paint: UiPaint,
}
impl UiVisualReport {
    pub fn paints(&self) -> impl Iterator<Item = &UiPaint> {
        [
            &self.normal,
            &self.hover,
            &self.pressed,
            &self.focused,
            &self.disabled_paint,
        ]
        .into_iter()
        .chain(self.released.iter())
    }
    pub fn paint_released(
        &self,
        hover: bool,
        pressed: bool,
        released: bool,
        focused: bool,
    ) -> &UiPaint {
        if !self.disabled
            && !pressed
            && released
            && let Some(p) = &self.released
        {
            return p;
        }
        self.paint(hover, pressed, focused)
    }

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
    pub fn is_empty(&self) -> bool {
        self.face_image.is_none()
            && self.face_offset.is_none()
            && self.face_inset.is_none()
            && self.text_outline.is_none()
            && self.text_shadow.is_none()
            && self.color.is_none()
            && self.background.is_none()
            && self.border_color.is_none()
            && self.border_width.is_none()
    }
    pub fn has_face_geometry(&self) -> bool {
        self.face_image.is_some()
            || self.face_offset.is_some_and(|v| v != [0.; 2])
            || self.face_inset.is_some_and(|v| v != [0.; 4])
    }
    pub fn has_text_effects(&self) -> bool {
        self.text_outline.is_some() || self.text_shadow.is_some()
    }

    pub(crate) fn overlay(&mut self, other: &Self) {
        if other.face_image.is_some() {
            self.face_image = other.face_image.clone();
        }
        if other.face_offset.is_some() {
            self.face_offset = other.face_offset;
        }
        if other.face_inset.is_some() {
            self.face_inset = other.face_inset;
        }
        if other.text_outline.is_some() {
            self.text_outline = other.text_outline.clone();
        }
        if other.text_shadow.is_some() {
            self.text_shadow = other.text_shadow.clone();
        }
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
    pub fn is_empty(&self) -> bool {
        self.release_ms.is_none()
            && self.font_size.is_none()
            && self.padding.is_none()
            && self.gap.is_none()
            && self.normal.is_empty()
            && self.hover.is_empty()
            && self.pressed.is_empty()
            && self.focused.is_empty()
            && self.disabled.is_empty()
            && self.selected.is_empty()
            && self.attention.is_empty()
            && self.released.is_empty()
    }
    pub fn release_duration(&self) -> u16 {
        self.release_ms.unwrap_or(0)
    }
    pub fn paints(&self) -> impl Iterator<Item = &UiPaint> {
        [
            &self.normal,
            &self.hover,
            &self.pressed,
            &self.focused,
            &self.disabled,
            &self.selected,
            &self.attention,
            &self.released,
        ]
        .into_iter()
    }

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
        self.selected.overlay(&other.selected);
        self.attention.overlay(&other.attention);
        self.released.overlay(&other.released);
        if other.release_ms.is_some() {
            self.release_ms = other.release_ms;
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
    if rule.release_ms.is_some_and(|v| v > 500) {
        return Err("UI released duration exceeds 500 ms".into());
    }
    for paint in [
        &rule.selected,
        &rule.attention,
        &rule.released,
        &rule.normal,
        &rule.hover,
        &rule.pressed,
        &rule.focused,
        &rule.disabled,
    ] {
        if let Some(image) = &paint.face_image {
            validate_ui_image(image)?;
        }
        if paint
            .face_offset
            .into_iter()
            .flatten()
            .chain(paint.face_inset.into_iter().flatten())
            .any(|v| !v.is_finite() || !(-64.0..=64.0).contains(&v))
        {
            return Err("UI face geometry exceeds -64..64".into());
        }
        if let Some(outline) = &paint.text_outline
            && (outline.width > 2 || outline.color.iter().any(|v| !bounded(*v, 1.)))
        {
            return Err("UI outline exceeds width 0..2 or RGBA bounds".into());
        }
        if let Some(shadow) = &paint.text_shadow
            && (shadow.offset.iter().any(|v| !(-4..=4).contains(v))
                || shadow.color.iter().any(|v| !bounded(*v, 1.)))
        {
            return Err("UI shadow exceeds offset -4..4 or RGBA bounds".into());
        }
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
fn validate_image_slice(
    texture: &str,
    size: [u32; 2],
    source: [u32; 4],
    insets: [u32; 4],
    tint: [f32; 4],
) -> Result<(), String> {
    if !tint
        .iter()
        .all(|v| v.is_finite() && (0.0..=1.0).contains(v))
    {
        return Err("UI image tint must be finite RGBA within [0,1]".into());
    }
    let [x, y, w, h] = source;
    let [t, r, b, l] = insets;
    if texture.len() != 64
        || !texture
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        || size.iter().any(|s| !(1..=4096).contains(s))
        || u64::from(size[0]) * u64::from(size[1]) > 4_194_304
        || w == 0
        || h == 0
        || u64::from(x) + u64::from(w) > u64::from(size[0])
        || u64::from(y) + u64::from(h) > u64::from(size[1])
        || u64::from(l) + u64::from(r) >= u64::from(w)
        || u64::from(t) + u64::from(b) >= u64::from(h)
    {
        return Err("UI image needs a texture hash, bounded actual size, contained source and nonempty nine-slice center".into());
    }
    Ok(())
}
pub fn validate_ui_image(image: &UiImage) -> Result<(), String> {
    validate_image_slice(
        &image.texture,
        image.size,
        image.source,
        image.insets,
        image.tint,
    )?;
    if image.overlays.len() > MAX_UI_IMAGE_OVERLAYS {
        return Err(format!(
            "UI image allows at most {MAX_UI_IMAGE_OVERLAYS} overlay layers"
        ));
    }
    for overlay in &image.overlays {
        validate_image_slice(
            &overlay.texture,
            overlay.size,
            overlay.source,
            overlay.insets,
            overlay.tint,
        )?;
        let [rx, ry, rw, rh] = overlay.rect;
        if !rx.is_finite()
            || !ry.is_finite()
            || rx.abs() > 16384.
            || ry.abs() > 16384.
            || !rw.is_finite()
            || !rh.is_finite()
            || rw <= 0.
            || rh <= 0.
            || rw > 8192.
            || rh > 8192.
        {
            return Err(
                "UI image overlay rect requires finite origin within +/-16384 and size in (0,8192]"
                    .into(),
            );
        }
    }
    Ok(())
}
fn slice_quads(
    source: [u32; 4],
    insets: [u32; 4],
    origin: [f32; 2],
    size: [f32; 2],
) -> Vec<UiImageQuad> {
    let [x, y, w, h] = source.map(|v| v as f32);
    let [t, r, b, l] = insets.map(|v| v as f32);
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
                origin[0] + dx[col],
                origin[1] + dy[row],
                dx[col + 1] - dx[col],
                dy[row + 1] - dy[row],
            ];
            if source[2] > 0. && source[3] > 0. && rect[2] > 0. && rect[3] > 0. {
                quads.push(UiImageQuad { source, rect });
            }
        }
    }
    quads
}
impl UiImage {
    pub fn texture_declarations(&self) -> impl Iterator<Item = (&str, [u32; 2])> {
        std::iter::once((self.texture.as_str(), self.size))
            .chain(self.overlays.iter().map(|o| (o.texture.as_str(), o.size)))
    }
    pub fn resolve(&self, size: [f32; 2]) -> UiImageReport {
        let quads = slice_quads(self.source, self.insets, [0., 0.], size);
        let overlays = self
            .overlays
            .iter()
            .map(|overlay| UiImageReport {
                texture: overlay.texture.clone(),
                size: overlay.size,
                quads: slice_quads(
                    overlay.source,
                    overlay.insets,
                    [overlay.rect[0], overlay.rect[1]],
                    [overlay.rect[2], overlay.rect[3]],
                ),
                tint: overlay.tint,
                overlays: Vec::new(),
            })
            .collect();
        UiImageReport {
            texture: self.texture.clone(),
            size: self.size,
            quads,
            tint: self.tint,
            overlays,
        }
    }
}
/// Themes decoded and validated once per UI read, keyed by theme entity.
pub(crate) type UiThemes<'a> = BTreeMap<String, crate::ui_source::UiRef<'a, UiTheme>>;
pub(crate) fn resolve_style<'a, 'scene: 'a>(
    source: impl Into<crate::ui_source::UiReadSource<'a, 'scene>>,
    id: &str,
    ui: &mut std::borrow::Cow<'_, UiElement>,
    layout: &mut std::borrow::Cow<'_, UiLayout>,
    themes: &mut UiThemes<'a>,
) -> Result<Option<UiVisualReport>, String> {
    let source = source.into();
    let Some(style) = source.cached_component::<UiStyle>(id, UI_STYLE)? else {
        return Ok(None);
    };
    validate_ui_style(&style)?;
    let ui = ui.to_mut();
    let has_overrides = !style.overrides.is_empty();
    let rule_cow: std::borrow::Cow<'_, UiStyleRule> = if let Some(theme_id) = &style.theme {
        // Live layout borrows the shared theme; only copy when overrides apply.
        if !themes.contains_key(theme_id) {
            let theme = source
                .cached_component::<UiTheme>(theme_id, UI_THEME)?
                .ok_or("UI theme entity missing")?;
            validate_ui_theme(&theme)?;
            themes.insert(theme_id.clone(), theme);
        }
        let base = themes[theme_id]
            .styles
            .get(&style.name)
            .ok_or("Named UI style missing from theme")?;
        if has_overrides {
            let mut merged = base.clone();
            merged.overlay(&style.overrides);
            std::borrow::Cow::Owned(merged)
        } else {
            std::borrow::Cow::Borrowed(base)
        }
    } else {
        std::borrow::Cow::Borrowed(&style.overrides)
    };
    let rule = rule_cow.as_ref();
    if let Some(v) = rule.font_size {
        ui.font_size = v;
    }
    if rule.padding.is_some() || rule.gap.is_some() {
        let layout = layout.to_mut();
        if let Some(v) = rule.padding {
            layout.padding = v;
        }
        if let Some(v) = rule.gap {
            layout.gap = v;
        }
    }
    let mut normal = UiPaint {
        color: Some(ui.color),
        background: Some(ui.background),
        border_color: Some([0.; 4]),
        border_width: Some(0.),
        ..UiPaint::default()
    };
    if !rule.normal.is_empty() {
        normal.overlay(&rule.normal);
    }
    if style.attention && !rule.attention.is_empty() {
        normal.overlay(&rule.attention);
    }
    if style.selected && !rule.selected.is_empty() {
        normal.overlay(&rule.selected);
    }
    ui.color = normal.color.unwrap();
    ui.background = normal.background.unwrap();
    let state = |p: &UiPaint| {
        let mut resolved = normal.clone();
        if !p.is_empty() {
            resolved.overlay(p);
        }
        resolved
    };
    Ok(Some(UiVisualReport {
        released: (rule.release_duration() > 0).then(|| state(&rule.released)),
        release_ms: rule.release_duration(),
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
    let mut ids: BTreeSet<&str> = BTreeSet::new();
    if world.has_component_type::<UiImage>() {
        for (_, image) in world.iter::<UiImage>() {
            for (texture, _) in image.texture_declarations() {
                ids.insert(texture);
            }
        }
    }
    if world.has_component_type::<crate::UiWidget>() {
        for (_, widget) in world.iter::<crate::UiWidget>() {
            if let crate::UiWidget {
                control: crate::UiWidgetKind::Collection { collection },
                ..
            } = widget
                && let Some(p) = &collection.presentation
            {
                for image in p.images() {
                    for (texture, _) in image.texture_declarations() {
                        ids.insert(texture);
                    }
                }
            }
        }
    }
    if world.has_component_type::<UiTheme>() {
        for (_, theme) in world.iter::<UiTheme>() {
            for rule in theme.styles.values() {
                for image in rule.paints().filter_map(|p| p.face_image.as_ref()) {
                    for (texture, _) in image.texture_declarations() {
                        ids.insert(texture);
                    }
                }
            }
        }
    }
    if world.has_component_type::<UiStyle>() {
        for (_, style) in world.iter::<UiStyle>() {
            for image in style
                .overrides
                .paints()
                .filter_map(|p| p.face_image.as_ref())
            {
                for (texture, _) in image.texture_declarations() {
                    ids.insert(texture);
                }
            }
        }
    }
    if world.has_component_type::<crate::UiBitmapFont>() {
        for (_, font) in world.iter::<crate::UiBitmapFont>() {
            ids.insert(font.texture.as_str());
        }
    }
    ids.into_iter().map(str::to_owned).collect()
}
fn image_wire_eligible(image: &UiImage) -> bool {
    image.overlays.len() <= MAX_UI_IMAGE_OVERLAYS
        && image.tint.iter().all(|&v| crate::wire_f32(v))
        && image.overlays.iter().all(|o| {
            o.rect.iter().all(|&v| crate::wire_f32(v)) && o.tint.iter().all(|&v| crate::wire_f32(v))
        })
}

fn paint_wire_eligible(paint: &UiPaint) -> bool {
    paint.face_image.as_ref().is_none_or(image_wire_eligible)
        && paint
            .face_offset
            .is_none_or(|v| v.iter().all(|&c| crate::wire_f32(c)))
        && paint
            .face_inset
            .is_none_or(|v| v.iter().all(|&c| crate::wire_f32(c)))
        && paint
            .text_outline
            .as_ref()
            .is_none_or(|o| o.color.iter().all(|&c| crate::wire_f32(c)))
        && paint
            .text_shadow
            .as_ref()
            .is_none_or(|s| s.color.iter().all(|&c| crate::wire_f32(c)))
        && paint
            .color
            .is_none_or(|v| v.iter().all(|&c| crate::wire_f32(c)))
        && paint
            .background
            .is_none_or(|v| v.iter().all(|&c| crate::wire_f32(c)))
        && paint
            .border_color
            .is_none_or(|v| v.iter().all(|&c| crate::wire_f32(c)))
        && paint.border_width.is_none_or(crate::wire_f32)
}

fn style_rule_wire_eligible(rule: &UiStyleRule) -> bool {
    rule.font_size.is_none_or(crate::wire_f32)
        && rule
            .padding
            .is_none_or(|v| v.iter().all(|&c| crate::wire_f32(c)))
        && rule.gap.is_none_or(crate::wire_f32)
        && rule.paints().all(paint_wire_eligible)
}

fn theme_wire_eligible(theme: &UiTheme) -> bool {
    theme.styles.len() <= 64
        && theme
            .styles
            .iter()
            .all(|(k, rule)| k.len() <= 256 && style_rule_wire_eligible(rule))
}

fn style_wire_eligible(style: &UiStyle) -> bool {
    style_rule_wire_eligible(&style.overrides)
}

fn bump_visits(visits: &mut usize, path: &str) -> Result<(), engine_model::Diagnostic> {
    *visits += 1;
    if *visits > engine_model::MAX_ASSET_REFERENCE_VISITS {
        return Err(engine_model::Diagnostic::new(
            "asset_reference_limit",
            path,
            "Asset resolution exceeds 65536 visited values per entity.",
        ));
    }
    Ok(())
}

fn check_asset_leaf(
    path: &str,
    asset_id: &str,
    visits: &mut usize,
    references: &mut usize,
) -> Result<(), engine_model::Diagnostic> {
    bump_visits(visits, path)?;
    if !engine_model::is_lowercase_sha256(asset_id) {
        return Err(engine_model::Diagnostic::new(
            "invalid_asset_id",
            path,
            "Declared asset reference must be a 64-character lowercase SHA256 content ID.",
        ));
    }
    *references += 1;
    if *references > engine_model::MAX_RESOLVED_ASSET_REFERENCES {
        return Err(engine_model::Diagnostic::new(
            "asset_reference_limit",
            path,
            "Asset resolution exceeds 4096 references per entity.",
        ));
    }
    Ok(())
}

fn validate_live_image_overlays(
    prefix: &str,
    overlays: &[UiImageOverlay],
    visits: &mut usize,
    references: &mut usize,
) -> Result<(), engine_model::Diagnostic> {
    if overlays.is_empty() {
        return Ok(());
    }
    bump_visits(visits, &format!("{prefix}/overlays"))?;
    for (index, overlay) in overlays.iter().enumerate() {
        let item_path = format!("{prefix}/overlays/{index}");
        bump_visits(visits, &item_path)?;
        check_asset_leaf(
            &format!("{item_path}/texture"),
            &overlay.texture,
            visits,
            references,
        )?;
    }
    Ok(())
}

fn validate_live_ui_image(image: &UiImage, path: &str) -> Option<Vec<engine_model::Diagnostic>> {
    Some(
        validate_ui_image(image)
            .err()
            .map(|error| {
                vec![engine_model::Diagnostic::new(
                    "invalid_component",
                    path,
                    error,
                )]
            })
            .unwrap_or_default(),
    )
}

fn validate_live_ui_image_assets(
    image: &UiImage,
    visits: &mut usize,
    references: &mut usize,
) -> Result<(), engine_model::Diagnostic> {
    engine_model::validate_required_field_asset_ref(
        "/texture",
        &image.texture,
        visits,
        references,
    )?;
    bump_visits(visits, "")?;
    validate_live_image_overlays("", &image.overlays, visits, references)
}

const STYLE_STATES: [&str; 8] = [
    "normal",
    "hover",
    "pressed",
    "focused",
    "disabled",
    "selected",
    "attention",
    "released",
];

fn rule_state_paint<'a>(rule: &'a UiStyleRule, state: &str) -> (&'a UiPaint, bool) {
    match state {
        "normal" => (&rule.normal, true),
        "hover" => (&rule.hover, true),
        "pressed" => (&rule.pressed, true),
        "focused" => (&rule.focused, true),
        "disabled" => (&rule.disabled, true),
        "selected" => (&rule.selected, !rule.selected.is_empty()),
        "attention" => (&rule.attention, !rule.attention.is_empty()),
        "released" => (&rule.released, !rule.released.is_empty()),
        _ => unreachable!(),
    }
}

fn validate_live_ui_style(style: &UiStyle, path: &str) -> Option<Vec<engine_model::Diagnostic>> {
    Some(
        validate_ui_style(style)
            .err()
            .map(|error| {
                vec![engine_model::Diagnostic::new(
                    "invalid_component",
                    path,
                    error,
                )]
            })
            .unwrap_or_default(),
    )
}

fn validate_live_ui_style_assets(
    style: &UiStyle,
    visits: &mut usize,
    references: &mut usize,
) -> Result<(), engine_model::Diagnostic> {
    for state in STYLE_STATES {
        let (paint, paint_present) = rule_state_paint(&style.overrides, state);
        // Declaration 1: main face_image texture
        bump_visits(visits, "")?;
        bump_visits(visits, "/overrides")?;
        if paint_present {
            let state_path = format!("/overrides/{state}");
            bump_visits(visits, &state_path)?;
            if let Some(face) = &paint.face_image {
                let face_path = format!("{state_path}/face_image");
                bump_visits(visits, &face_path)?;
                check_asset_leaf(
                    &format!("{face_path}/texture"),
                    &face.texture,
                    visits,
                    references,
                )?;
            }
        }
        // Declaration 2: face_image overlays
        bump_visits(visits, "")?;
        bump_visits(visits, "/overrides")?;
        if paint_present {
            let state_path = format!("/overrides/{state}");
            bump_visits(visits, &state_path)?;
            if let Some(face) = &paint.face_image {
                let face_path = format!("{state_path}/face_image");
                bump_visits(visits, &face_path)?;
                validate_live_image_overlays(&face_path, &face.overlays, visits, references)?;
            }
        }
    }
    Ok(())
}

fn validate_live_ui_theme(theme: &UiTheme, path: &str) -> Option<Vec<engine_model::Diagnostic>> {
    Some(
        validate_ui_theme(theme)
            .err()
            .map(|error| {
                vec![engine_model::Diagnostic::new(
                    "invalid_component",
                    path,
                    error,
                )]
            })
            .unwrap_or_default(),
    )
}

fn validate_live_ui_theme_assets(
    theme: &UiTheme,
    visits: &mut usize,
    references: &mut usize,
) -> Result<(), engine_model::Diagnostic> {
    for state in STYLE_STATES {
        // Declaration 1: styles -> * -> state -> face_image -> texture
        bump_visits(visits, "")?;
        bump_visits(visits, "/styles")?;
        for (name, rule) in &theme.styles {
            let rule_path = format!("/styles/{}", engine_model::pointer_segment_escaped(name));
            bump_visits(visits, &rule_path)?;
            let (paint, paint_present) = rule_state_paint(rule, state);
            if paint_present {
                let state_path = format!("{rule_path}/{state}");
                bump_visits(visits, &state_path)?;
                if let Some(face) = &paint.face_image {
                    let face_path = format!("{state_path}/face_image");
                    bump_visits(visits, &face_path)?;
                    check_asset_leaf(
                        &format!("{face_path}/texture"),
                        &face.texture,
                        visits,
                        references,
                    )?;
                }
            }
        }
        // Declaration 2: styles -> * -> state -> face_image -> overlays -> * -> texture
        bump_visits(visits, "")?;
        bump_visits(visits, "/styles")?;
        for (name, rule) in &theme.styles {
            let rule_path = format!("/styles/{}", engine_model::pointer_segment_escaped(name));
            bump_visits(visits, &rule_path)?;
            let (paint, paint_present) = rule_state_paint(rule, state);
            if paint_present {
                let state_path = format!("{rule_path}/{state}");
                bump_visits(visits, &state_path)?;
                if let Some(face) = &paint.face_image {
                    let face_path = format!("{state_path}/face_image");
                    bump_visits(visits, &face_path)?;
                    validate_live_image_overlays(&face_path, &face.overlays, visits, references)?;
                }
            }
        }
    }
    Ok(())
}

pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_component::<UiImage>(
        UI_IMAGE,
        engine_model::parse_static_json(
            r#"{"requires":["engine.ui@1"],"description":"Atlas image or nine-slice panel with optional overlay layers (0..8); texture dimensions checked by devices; nearest sampling; insets top/right/bottom/left. All sources remain asset dependencies while hidden.","fields":{"texture":{"type":"string","format":"sha256"},"size":{"type":"integer_array","length":2},"source":{"type":"integer_array","length":4},"insets":{"type":"integer_array","length":4,"default":[0,0,0,0]},"tint":{"type":"float_array","length":4,"range":[0,1],"default":[1,1,1,1]},"overlays":{"type":"array","max_items":8,"default":[],"items":{"type":"object","fields":{"texture":{"type":"string","format":"sha256"},"size":{"type":"integer_array","length":2},"source":{"type":"integer_array","length":4},"rect":{"type":"float_array","length":4},"insets":{"type":"integer_array","length":4,"default":[0,0,0,0]},"tint":{"type":"float_array","length":4,"range":[0,1],"default":[1,1,1,1]}}}}}}"#,
        ),
        validate_ui_image,
    )?;
    builder.register_component_asset_references(
        UI_IMAGE,
        vec![
            AssetReferenceDeclaration::new(
                AssetKind::Texture,
                vec![AssetPathSegment::field("texture")],
            ),
            AssetReferenceDeclaration::new(
                AssetKind::Texture,
                vec![
                    AssetPathSegment::optional_field("overlays"),
                    AssetPathSegment::array_items(MAX_UI_IMAGE_OVERLAYS as u32),
                    AssetPathSegment::field("texture"),
                ],
            ),
        ],
    )?;
    builder
        .model_registry_mut()
        .replace_live_component_validator::<UiImage>(
            UI_IMAGE,
            validate_live_ui_image,
            Some(validate_live_ui_image_assets),
        )?;
    builder.enable_runtime_component_validation::<UiImage>(UI_IMAGE, image_wire_eligible)?;
    builder.enable_runtime_component_hash::<UiImage>(UI_IMAGE)?;
    let paint = engine_model::parse_static_json(
        r#"{"type":"object","fields":{"color":{"type":"float_array_or_null","length":4,"range":[0,1]},"background":{"type":"float_array_or_null","length":4,"range":[0,1]},"border_color":{"type":"float_array_or_null","length":4,"range":[0,1]},"border_width":{"type":"number_or_null","range":[0,32]},"face_image":{"type":"object_or_null","description":"UiImage nine-slice face"},"face_offset":{"type":"float_array_or_null","length":2,"range":[-64,64]},"face_inset":{"type":"float_array_or_null","length":4,"range":[-64,64]},"text_outline":{"type":"object_or_null","fields":{"color":{"type":"float_array","length":4,"range":[0,1]},"width":{"type":"integer","range":[0,2],"default":1},"shape":{"type":"enum","values":["square","diamond"],"default":"square"}}},"text_shadow":{"type":"object_or_null","fields":{"color":{"type":"float_array","length":4,"range":[0,1]},"offset":{"type":"integer_array","length":2,"range":[-4,4],"default":[0,1]}}}}}"#,
    );
    let mut rule = engine_model::parse_static_json(
        r#"{"type":"object","fields":{"font_size":{"type":"number_or_null","range":[6,256]},"padding":{"type":"float_array_or_null","length":4,"order":"top,right,bottom,left","range":[0,32768]},"gap":{"type":"number_or_null","range":[0,32768]},"release_ms":{"type":"integer","range":[0,500],"default":0}}}"#,
    );
    let rule_fields = rule["fields"].as_object_mut().expect("rule fields object");
    for state in [
        "normal",
        "hover",
        "pressed",
        "focused",
        "disabled",
        "selected",
        "attention",
        "released",
    ] {
        rule_fields.insert(state.to_owned(), paint.clone());
    }
    let mut theme = engine_model::parse_static_json(
        r#"{"description":"Explicit shared named styles. State paints never resize hit geometry.","fields":{"styles":{"type":"object","min_properties":1,"max_properties":64,"values":null}}}"#,
    );
    theme["fields"]["styles"]["values"] = rule.clone();
    builder.register_component::<UiTheme>(UI_THEME, theme, validate_ui_theme)?;
    let mut style = engine_model::parse_static_json(
        r#"{"requires":["engine.ui@1"],"entity_references":["/theme"],"description":"Theme/name plus local overrides. Precedence disabled > pressed > focused > hover > normal.","fields":{"theme":{"type":"string_or_null","format":"uuid"},"name":{"type":"string","default":""},"overrides":null,"selected":{"type":"boolean","default":false},"attention":{"type":"boolean","default":false},"disabled":{"type":"boolean","default":false}}}"#,
    );
    style["fields"]["overrides"] = rule;
    builder.register_component::<UiStyle>(UI_STYLE, style, validate_ui_style)?;
    {
        let registry = builder.model_registry_mut();
        registry.cache_component_decode::<UiImage>(UI_IMAGE)?;
        registry.cache_component_decode::<UiTheme>(UI_THEME)?;
        registry.cache_component_decode::<UiStyle>(UI_STYLE)?;
    }
    for component in [UI_THEME, UI_STYLE] {
        let references = [
            "normal",
            "hover",
            "pressed",
            "focused",
            "disabled",
            "selected",
            "attention",
            "released",
        ]
        .into_iter()
        .flat_map(|state| {
            let mut base = if component == UI_THEME {
                vec![
                    AssetPathSegment::field("styles"),
                    AssetPathSegment::object_values(64),
                ]
            } else {
                vec![AssetPathSegment::optional_field("overrides")]
            };
            base.extend([
                AssetPathSegment::optional_field(state),
                AssetPathSegment::optional_field("face_image"),
            ]);
            let mut main = base.clone();
            main.push(AssetPathSegment::field("texture"));
            let mut overlays = base;
            overlays.extend([
                AssetPathSegment::optional_field("overlays"),
                AssetPathSegment::array_items(MAX_UI_IMAGE_OVERLAYS as u32),
                AssetPathSegment::field("texture"),
            ]);
            [
                AssetReferenceDeclaration::new(AssetKind::Texture, main),
                AssetReferenceDeclaration::new(AssetKind::Texture, overlays),
            ]
        })
        .collect();
        builder.register_component_asset_references(component, references)?;
    }
    builder
        .model_registry_mut()
        .replace_live_component_validator::<UiTheme>(
            UI_THEME,
            validate_live_ui_theme,
            Some(validate_live_ui_theme_assets),
        )?;
    builder.enable_runtime_component_validation::<UiTheme>(UI_THEME, theme_wire_eligible)?;
    builder.enable_runtime_component_hash::<UiTheme>(UI_THEME)?;
    builder
        .model_registry_mut()
        .replace_live_component_validator::<UiStyle>(
            UI_STYLE,
            validate_live_ui_style,
            Some(validate_live_ui_style_assets),
        )?;
    builder.enable_runtime_component_validation::<UiStyle>(UI_STYLE, style_wire_eligible)?;
    builder.enable_runtime_component_hash::<UiStyle>(UI_STYLE)?;
    Ok(())
}
