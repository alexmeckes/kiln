//! Bounded collection cell presentation. Geometry, text and paint are shared;
//! devices only paint visible cells and never turn pool slots into item identity.
use crate::ui_source::UiSource;
use crate::*;
use serde::{Deserialize, Serialize};
use std::{borrow::Cow, collections::BTreeMap};

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct UiCollectionPresentation {
    pub items: BTreeMap<String, UiCollectionItemPresentation>,
    /// Same rules as UI themes. Pressed paint represents selection; focus and
    /// disabled are explicit cell observations, never geometry changes.
    pub style: UiStyleRule,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct UiCollectionItemPresentation {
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
    pub(crate) fn validate(
        &self,
        ids: &std::collections::BTreeSet<&String>,
    ) -> Result<usize, String> {
        crate::ui_visual::validate_rule(&self.style)?;
        if self.items.len() > 4096 {
            return Err("Collection presentation exceeds 4096 items".into());
        }
        let mut bytes = 0;
        for (id, item) in &self.items {
            if !ids.contains(id)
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
            for image in p.items.values().filter_map(|v| v.image.as_ref()) {
                if result
                    .insert(image.texture.clone(), image.size)
                    .is_some_and(|size| size != image.size)
                {
                    return Err("Conflicting collection image dimensions".into());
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
    let Some(presentation) = &collection.presentation else {
        return Ok(());
    };
    let mut ui = source
        .component::<UiElement>(id, UI)?
        .ok_or("Collection UI missing")?;
    let mut layout = Cow::Owned(UiLayout::default());
    let visual = crate::ui_visual::resolve_style(source, id, &mut ui, &mut layout)?;
    let mut options = source
        .component::<UiText>(id, UI_TEXT)?
        .map(Cow::into_owned)
        .unwrap_or_default();
    // Labels are literal per-item strings. Owner rich spans must not replace them.
    options.spans.clear();
    options.wrap = UiTextWrap::None;
    let font = if let Some(shaping) = &options.shaping {
        let packet: UiFont = match source {
            UiSource::World(w) => w
                .get::<UiFont>(&shaping.font)
                .ok_or("Collection font missing")?
                .clone(),
            UiSource::Scene(s) => serde_json::from_value(
                s.entities
                    .get(&shaping.font)
                    .and_then(|e| e.components.get(UI_FONT))
                    .ok_or("Collection font missing")?
                    .clone(),
            )
            .map_err(|e| e.to_string())?,
        };
        Some((packet.sha256.clone(), decode_font(&packet)?))
    } else {
        None
    };
    let style = &presentation.style;
    let size = style.font_size.unwrap_or(ui.font_size);
    let padding = style.padding.unwrap_or([2., 4., 2., 4.]);
    let gap = style.gap.unwrap_or(4.);
    let mut glyphs = 0usize;
    for cell in &mut view.cells {
        let fallback = UiCollectionItemPresentation::default();
        let item = presentation.items.get(&cell.id).unwrap_or(&fallback);
        let mut paint = UiPaint {
            color: Some(ui.color),
            background: Some(if cell.selected {
                [0.16, 0.36, 0.52, 1.]
            } else {
                [0.; 4]
            }),
            border_color: Some(if cell.focused {
                [0.55, 0.84, 1., 1.]
            } else {
                [0.; 4]
            }),
            border_width: Some(if cell.focused { 1. } else { 0. }),
        };
        if let Some(v) = &visual {
            paint.overlay(if cell.disabled {
                &v.disabled_paint
            } else {
                v.paint(false, cell.selected, cell.focused)
            });
        }
        paint.overlay(&style.normal);
        if cell.selected {
            paint.overlay(&style.pressed);
        }
        if cell.focused {
            paint.overlay(&style.focused);
        }
        if cell.disabled {
            paint.overlay(&style.disabled);
        }
        let [_, _, w, h] = cell.rect;
        let mut left = padding[3].min(w);
        let top = padding[0].min(h);
        let right = (w - padding[1]).max(left);
        let height = (h - top - padding[2]).max(0.);
        let icon_size = height.min((right - left) * 0.35);
        let image = item.image.as_ref().map(|image| {
            let mut resolved = image.resolve([icon_size, icon_size]);
            for q in &mut resolved.quads {
                q.rect[0] += left;
                q.rect[1] += top;
            }
            left = (left + icon_size + gap).min(right);
            resolved
        });
        let badge_width = if item.badge.is_empty() {
            0.
        } else {
            ((right - left) * 0.3).min(size * 4.)
        };
        let text_right = (right - badge_width - if badge_width > 0. { gap } else { 0. }).max(left);
        let half = if item.secondary.is_empty() {
            height
        } else {
            height * 0.5
        };
        let mut texts = Vec::new();
        for (label, rect, font_size) in [
            (
                cell.label.as_str(),
                [left, top, text_right - left, half],
                size,
            ),
            (
                item.secondary.as_str(),
                [left, top + half, text_right - left, height - half],
                (size * 0.8).max(6.),
            ),
            (
                item.badge.as_str(),
                [right - badge_width, top, badge_width, height],
                size,
            ),
        ] {
            if label.is_empty() || rect[2] <= 0. || rect[3] <= 0. {
                continue;
            }
            let report = if let Some((hash, bytes)) = &font {
                measure_shaped_text(
                    &options,
                    label,
                    font_size,
                    paint.color.unwrap(),
                    rect[2],
                    bytes,
                    hash,
                )?
            } else {
                measure_ui_text(&options, label, font_size, paint.color.unwrap(), rect[2])?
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
            texts.push(UiCollectionTextPart { rect, text: report });
        }
        cell.presentation = Some(UiCollectionCellPresentation {
            paint,
            opacity: if cell.disabled { 0.45 } else { 1. },
            image,
            texts,
        });
    }
    Ok(())
}
