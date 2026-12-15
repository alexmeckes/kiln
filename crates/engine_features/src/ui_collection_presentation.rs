//! Bounded collection cell presentation. Geometry, text and paint are shared;
//! devices only paint visible cells and never turn pool slots into item identity.
use crate::ui_source::UiSource;
use crate::*;
use serde::{Deserialize, Serialize};
use std::{borrow::Cow, collections::BTreeMap};

/// Shared trailing-edge button geometry. Presentation never changes hit rectangles.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct UiCollectionButton {
    pub id: String,
    pub width: f32,
    pub inset: [f32; 4],
    #[serde(default)]
    pub style: UiStyleRule,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct UiCollectionButtonPresentation {
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub selected: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub attention: bool,
    pub label: String,
    pub badge: String,
    pub image: Option<UiImage>,
    pub disabled: bool,
    pub style: UiStyleRule,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct UiCollectionButtonReport {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visual: Option<UiVisualReport>,
    pub id: String,
    /// Cell-local rectangle; input and both hosts use this exact geometry.
    pub rect: [f32; 4],
    pub disabled: bool,
    pub presentation: Option<UiCollectionCellPresentation>,
    pub pressed_paint: UiPaint,
    pub focused_paint: UiPaint,
}
pub(crate) fn button_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 32
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"_.-".contains(&b))
}
impl UiCollection {
    pub(crate) fn button_reports(
        &self,
        item: &UiOption,
        width: f32,
    ) -> Vec<UiCollectionButtonReport> {
        let Some(presentation) = &self.presentation else {
            return vec![];
        };
        let Some(row) = presentation.items.get(&item.id) else {
            return vec![];
        };
        let mut right = width;
        let mut result = Vec::new();
        for template in &presentation.buttons {
            let edge = right;
            right -= template.width + template.style.gap.unwrap_or(4.);
            let Some(button) = row.buttons.get(&template.id) else {
                continue;
            };
            let [top, inset_right, bottom, left] = template.inset;
            result.push(UiCollectionButtonReport {
                visual: None,
                id: template.id.clone(),
                rect: [
                    edge - template.width + left,
                    top,
                    template.width - left - inset_right,
                    self.row_height - top - bottom,
                ],
                disabled: item.disabled || button.disabled,
                presentation: None,
                pressed_paint: UiPaint::default(),
                focused_paint: UiPaint::default(),
            });
        }
        result
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct UiCollectionPresentation {
    pub items: BTreeMap<String, UiCollectionItemPresentation>,
    pub buttons: Vec<UiCollectionButton>,
    /// Same rules as UI themes. Pressed paint represents selection; focus and
    /// disabled are explicit cell observations, never geometry changes.
    pub style: UiStyleRule,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct UiCollectionItemPresentation {
    pub buttons: BTreeMap<String, UiCollectionButtonPresentation>,
    pub secondary: String,
    pub badge: String,
    pub image: Option<UiImage>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct UiCollectionTextPart {
    pub rect: [f32; 4],
    pub text: UiTextReport,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct UiCollectionCellPresentation {
    pub paint: UiPaint,
    pub opacity: f32,
    pub image: Option<UiImageReport>,
    pub texts: Vec<UiCollectionTextPart>,
}
impl UiCollectionPresentation {
    /// Every authored image, including buttons on dormant/offscreen rows.
    pub(crate) fn images(&self) -> impl Iterator<Item = &UiImage> {
        self.items
            .values()
            .flat_map(|item| {
                item.image
                    .iter()
                    .chain(item.buttons.values().filter_map(|b| b.image.as_ref()))
                    .chain(
                        item.buttons
                            .values()
                            .flat_map(|b| b.style.paints())
                            .filter_map(|p| p.face_image.as_ref()),
                    )
            })
            .chain(self.style.paints().filter_map(|p| p.face_image.as_ref()))
            .chain(
                self.buttons
                    .iter()
                    .flat_map(|b| b.style.paints())
                    .filter_map(|p| p.face_image.as_ref()),
            )
    }

    pub(crate) fn validate(
        &self,
        ids: &std::collections::HashMap<&str, usize>,
        row_height: f32,
    ) -> Result<usize, String> {
        crate::ui_visual::validate_rule(&self.style)?;
        if self.items.len() > 4096 {
            return Err("Collection presentation exceeds 4096 items".into());
        }
        if self.buttons.len() > 3 {
            return Err("Collection supports at most three buttons".into());
        }
        let mut templates: [&str; 3] = [""; 3];
        let mut template_count = 0usize;
        for button in &self.buttons {
            crate::ui_visual::validate_rule(&button.style)?;
            if !button_id(&button.id)
                || templates[..template_count].contains(&button.id.as_str())
                || !button.width.is_finite()
                || !(8. ..=512.).contains(&button.width)
                || button
                    .inset
                    .iter()
                    .any(|v| !v.is_finite() || !(0. ..=256.).contains(v))
                || button.width <= button.inset[1] + button.inset[3]
                || row_height <= button.inset[0] + button.inset[2]
            {
                return Err("Invalid collection button ID or geometry".into());
            }
            templates[template_count] = button.id.as_str();
            template_count += 1;
        }
        let templates = &templates[..template_count];
        let mut bytes = crate::json_byte_len(&self.buttons)?;
        for (id, item) in &self.items {
            if !ids.contains_key(id.as_str())
                || item.secondary.len() > 256
                || item.badge.len() > 32
                || item
                    .secondary
                    .chars()
                    .chain(item.badge.chars())
                    .any(char::is_control)
            {
                return Err("Collection presentation requires existing IDs, secondary <=256 bytes and badge <=32 bytes without controls".into());
            }
            for (button, value) in &item.buttons {
                if !templates.contains(&button.as_str())
                    || value.label.len() > 64
                    || value.badge.len() > 32
                    || value
                        .label
                        .chars()
                        .chain(value.badge.chars())
                        .any(char::is_control)
                {
                    return Err("Collection button requires a declared template, label <=64 and badge <=32 bytes".into());
                }
                crate::ui_visual::validate_rule(&value.style)?;
                if let Some(image) = &value.image {
                    validate_ui_image(image)?;
                }
                bytes += button.len() + crate::json_byte_len(value)?;
            }
            if let Some(image) = &item.image {
                validate_ui_image(image)?;
            }
            bytes += id.len()
                + item.secondary.len()
                + item.badge.len()
                + item.image.as_ref().map_or(0, |_| 256);
        }
        Ok(bytes)
    }
}
impl UiCollection {
    /// Includes dormant/offscreen cells. Admission and export must not depend on scroll.
    pub fn image_declarations(&self) -> Result<BTreeMap<String, [u32; 2]>, String> {
        let mut result = BTreeMap::new();
        if let Some(p) = &self.presentation {
            for image in p.images() {
                for (texture, img_size) in image.texture_declarations() {
                    if let Some(&existing) = result.get(texture) {
                        if existing != img_size {
                            return Err("Conflicting collection image dimensions".into());
                        }
                    } else {
                        result.insert(texture.to_owned(), img_size);
                    }
                }
            }
        }
        if result.len() > 128
            || result
                .values()
                .map(|s| u64::from(s[0]) * u64::from(s[1]) * 4)
                .sum::<u64>()
                > 32 * 1024 * 1024
        {
            return Err("Collection images exceed 128 textures or 32 MiB".into());
        }
        Ok(result)
    }
}
/// Project a device draft with the same style/font context as the live layout.
pub fn present_world_ui_collection(
    world: &engine_core::EngineWorld,
    id: &str,
    collection: &UiCollection,
    view: &mut UiCollectionView,
) -> Result<(), String> {
    present(UiSource::World(world), id, collection, view)
}
pub(crate) fn present(
    source: UiSource<'_>,
    id: &str,
    collection: &UiCollection,
    view: &mut UiCollectionView,
) -> Result<(), String> {
    if crate::ui_grid::read(source)?.is_some() {
        view.snap_grid();
    }
    let Some(presentation) = &collection.presentation else {
        return Ok(());
    };
    let mut ui = source
        .component::<UiElement>(id, UI)?
        .ok_or("Collection UI missing")?;
    let mut layout = Cow::Owned(UiLayout::default());
    let visual = crate::ui_visual::resolve_style(
        source,
        id,
        &mut ui,
        &mut layout,
        &mut crate::ui_visual::UiThemes::new(),
    )?;
    let mut options = source
        .component::<UiText>(id, UI_TEXT)?
        .map(Cow::into_owned)
        .unwrap_or_default();
    // Labels are literal per-item strings. Owner rich spans must not replace them.
    options.spans.clear();
    options.wrap = UiTextWrap::None;
    #[cfg(not(feature = "text-shaping"))]
    if options.shaping.is_some() {
        return Err(crate::ui_shaping::TEXT_SHAPING_DISABLED_ERROR.into());
    }
    #[cfg(feature = "text-shaping")]
    let font = if let Some(shaping) = &options.shaping {
        let packet: Cow<'_, UiFont> = match source {
            UiSource::World(w) => Cow::Borrowed(
                w.get::<UiFont>(&shaping.font)
                    .ok_or("Collection font missing")?,
            ),
            UiSource::Scene(s) => Cow::Owned(
                UiFont::deserialize(
                    s.entities
                        .get(&shaping.font)
                        .and_then(|e| e.components.get(UI_FONT))
                        .ok_or("Collection font missing")?,
                )
                .map_err(|e| e.to_string())?,
            ),
        };
        Some((packet.sha256.clone(), decode_font(&packet)?))
    } else {
        None
    };
    #[cfg(feature = "text-shaping")]
    let font_face = font
        .as_ref()
        .map(|(hash, bytes)| {
            let face = rustybuzz::Face::from_slice(bytes, 0).ok_or("Invalid shaping font")?;
            Ok::<_, String>((hash.as_str(), face))
        })
        .transpose()?;
    let bitmap_font = options
        .bitmap
        .as_ref()
        .map(|b| crate::ui_bitmap_font::PreparedBitmapFont::read(source, &b.font))
        .transpose()?;
    let mut glyphs = 0usize;
    let mut paint_surface = |rect: [f32; 4],
                             buttons: &[UiCollectionButtonReport],
                             disabled: bool,
                             selected: bool,
                             focused: bool,
                             label: &str,
                             secondary: &str,
                             badge: &str,
                             image_src: Option<&UiImage>,
                             style: &UiStyleRule|
     -> Result<UiCollectionCellPresentation, String> {
        let size = style.font_size.unwrap_or(ui.font_size);
        let padding = style.padding.unwrap_or([2., 4., 2., 4.]);
        let gap = style.gap.unwrap_or(4.);

        let mut paint = UiPaint {
            color: Some(ui.color),
            background: Some(if selected {
                [0.16, 0.36, 0.52, 1.]
            } else {
                [0.; 4]
            }),
            border_color: Some(if focused {
                [0.55, 0.84, 1., 1.]
            } else {
                [0.; 4]
            }),
            border_width: Some(if focused { 1. } else { 0. }),
            ..UiPaint::default()
        };
        if let Some(v) = &visual {
            paint.overlay(if disabled {
                &v.disabled_paint
            } else {
                v.paint(false, selected, focused)
            });
        }
        if !style.normal.is_empty() {
            paint.overlay(&style.normal);
        }
        if selected {
            let pick = if style.selected.is_empty() {
                &style.pressed
            } else {
                &style.selected
            };
            if !pick.is_empty() {
                paint.overlay(pick);
            }
        }
        if focused && !style.focused.is_empty() {
            paint.overlay(&style.focused);
        }
        if disabled && !style.disabled.is_empty() {
            paint.overlay(&style.disabled);
        }
        let [_, _, w, h] = rect;
        let mut left = padding[3].min(w);
        let top = padding[0].min(h);
        let right = buttons
            .iter()
            .map(|b| b.rect[0] - gap)
            .fold(w - padding[1], f32::min)
            .max(left);
        let height = (h - top - padding[2]).max(0.);
        let icon_size = height.min((right - left) * 0.35);
        let image = image_src.map(|image| {
            let mut resolved = image.resolve([icon_size, icon_size]);
            for q in &mut resolved.quads {
                q.rect[0] += left;
                q.rect[1] += top;
            }
            left = (left + icon_size + gap).min(right);
            resolved
        });
        let badge_width = if badge.is_empty() {
            0.
        } else {
            ((right - left) * 0.3).min(size * 4.)
        };
        let text_right = (right - badge_width - if badge_width > 0. { gap } else { 0. }).max(left);
        let half = if secondary.is_empty() {
            height
        } else {
            height * 0.5
        };
        let mut texts = Vec::new();
        for (text_label, text_rect, font_size) in [
            (label, [left, top, text_right - left, half], size),
            (
                secondary,
                [left, top + half, text_right - left, height - half],
                (size * 0.8).max(6.),
            ),
            (badge, [right - badge_width, top, badge_width, height], size),
        ] {
            if text_label.is_empty() || text_rect[2] <= 0. || text_rect[3] <= 0. {
                continue;
            }
            let report = if let Some(bitmap) = &bitmap_font {
                bitmap.measure(&options, text_label, paint.color.unwrap(), text_rect[2])?
            } else {
                #[cfg(feature = "text-shaping")]
                if let Some((hash, face)) = &font_face {
                    crate::ui_shaping::measure_shaped_with_face(
                        &options,
                        text_label,
                        font_size,
                        paint.color.unwrap(),
                        text_rect[2],
                        face,
                        hash,
                    )?
                } else {
                    measure_ui_text(
                        &options,
                        text_label,
                        font_size,
                        paint.color.unwrap(),
                        text_rect[2],
                    )?
                }
                #[cfg(not(feature = "text-shaping"))]
                {
                    measure_ui_text(
                        &options,
                        text_label,
                        font_size,
                        paint.color.unwrap(),
                        text_rect[2],
                    )?
                }
            };
            glyphs += report.shaped.as_ref().map_or_else(
                || {
                    report
                        .fragments
                        .iter()
                        .map(|f| f.text.chars().count())
                        .sum()
                },
                |s| s.glyphs.len(),
            );
            if glyphs > 32768 {
                return Err("Collection presentation exceeds 32768 visible glyphs".into());
            }
            texts.push(UiCollectionTextPart {
                rect: text_rect,
                text: report,
            });
        }
        Ok(UiCollectionCellPresentation {
            paint,
            opacity: if disabled { 0.45 } else { 1. },
            image,
            texts,
        })
    };
    let fallback = UiCollectionItemPresentation::default();
    for cell in &mut view.cells {
        let item = presentation.items.get(&cell.id).unwrap_or(&fallback);
        cell.presentation = Some(paint_surface(
            cell.rect,
            &cell.buttons,
            cell.disabled,
            cell.selected,
            cell.focused,
            cell.label.as_str(),
            item.secondary.as_str(),
            item.badge.as_str(),
            item.image.as_ref(),
            &presentation.style,
        )?);
        for button in &mut cell.buttons {
            let template = presentation
                .buttons
                .iter()
                .find(|t| t.id == button.id)
                .unwrap();
            let value = &item.buttons[&button.id];
            let style: Cow<'_, UiStyleRule> =
                if value.style.is_empty() && !value.attention && !value.selected {
                    Cow::Borrowed(&template.style)
                } else {
                    let mut merged = template.style.clone();
                    if !value.style.is_empty() {
                        merged.overlay(&value.style);
                    }
                    if value.attention && !merged.attention.is_empty() {
                        merged.normal.overlay(&merged.attention);
                    }
                    if value.selected && !merged.selected.is_empty() {
                        merged.normal.overlay(&merged.selected);
                    }
                    Cow::Owned(merged)
                };
            // Resolve the game-state base before the exclusive disabled pick.
            let mut projected = paint_surface(
                button.rect,
                &[],
                false,
                false,
                false,
                value.label.as_str(),
                "",
                value.badge.as_str(),
                value.image.as_ref(),
                &style,
            )?;
            let paint = projected.paint.clone();
            let state = |p: &UiPaint| {
                let mut result = paint.clone();
                if !p.is_empty() {
                    result.overlay(p);
                }
                result
            };
            button.pressed_paint = state(&style.pressed);
            button.focused_paint = state(&style.focused);
            if style.focused.border_width.is_none() {
                button.focused_paint.border_width = Some(1.);
                button.focused_paint.border_color = Some([0.55, 0.84, 1., 1.]);
            }
            let disabled_paint = state(&style.disabled);
            let styled = value.selected
                || value.attention
                || style.release_ms.is_some()
                || !style.selected.is_empty()
                || !style.attention.is_empty()
                || !style.released.is_empty()
                || style
                    .paints()
                    .any(|p| p.has_face_geometry() || p.has_text_effects());
            button.visual = styled.then(|| UiVisualReport {
                disabled: button.disabled,
                font_size: style.font_size.unwrap_or(ui.font_size),
                normal: paint.clone(),
                hover: state(&style.hover),
                pressed: button.pressed_paint.clone(),
                focused: button.focused_paint.clone(),
                disabled_paint: disabled_paint.clone(),
                released: (style.release_duration() > 0).then(|| state(&style.released)),
                release_ms: style.release_duration(),
            });
            if button.disabled {
                if !styled {
                    button.pressed_paint = disabled_paint.clone();
                    button.focused_paint = disabled_paint.clone();
                }
                projected.opacity = 0.45;
                projected.paint = disabled_paint.clone();
                let recolor = |color: &mut [f32; 4]| {
                    if Some(*color) == paint.color
                        && let Some(disabled) = disabled_paint.color
                    {
                        *color = disabled;
                    }
                };
                for part in &mut projected.texts {
                    for f in &mut part.text.fragments {
                        recolor(&mut f.color);
                    }
                    if let Some(s) = &mut part.text.shaped {
                        for g in &mut s.glyphs {
                            recolor(&mut g.color);
                        }
                        for d in &mut s.decorations {
                            recolor(&mut d.color);
                        }
                    }
                    if let Some(b) = &mut part.text.bitmap {
                        for g in &mut b.glyphs {
                            recolor(&mut g.color);
                        }
                    }
                }
            }
            button.presentation = Some(projected);
        }
    }
    Ok(())
}
