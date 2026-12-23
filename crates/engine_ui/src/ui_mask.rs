//! Shared geometric masks. Painting and pointer observations consume the same
//! resolved shapes; masks never rewrite layout allocation or simulation input.
use crate::ui_source::UiSource;
use crate::{UI, UI_LAYOUT, UiLayout, UiLayoutReport, UiResolvedElement};
use engine_core::{Component, EngineBuilder};
use serde::{Deserialize, Serialize};
use serde_json::json;

pub const UI_MASK: &str = "engine.ui_mask@1";
pub const MAX_UI_MASKS: usize = 8;

#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum UiMask {
    Ellipse,
    RoundedRect {
        radius: f32,
    },
    /// Strictly convex normalized vertices, in either winding order.
    Polygon {
        points: Vec<[f32; 2]>,
    },
}

fn cross(a: [f32; 2], b: [f32; 2], c: [f32; 2]) -> f32 {
    (b[0] - a[0]) * (c[1] - b[1]) - (b[1] - a[1]) * (c[0] - b[0])
}
pub fn validate_ui_mask(mask: &UiMask) -> Result<(), String> {
    match mask {
        UiMask::Ellipse => Ok(()),
        UiMask::RoundedRect { radius } if radius.is_finite() && (0.0..=4096.0).contains(radius) => {
            Ok(())
        }
        UiMask::Polygon { points }
            if (3..=32).contains(&points.len())
                && points
                    .iter()
                    .flatten()
                    .all(|v| v.is_finite() && (0.0..=1.0).contains(v)) =>
        {
            let sign = cross(points[0], points[1], points[2]).signum();
            // Every other vertex must be strictly on the interior side of each
            // edge. Local turns alone would accidentally admit star polygons.
            for (index, a) in points.iter().enumerate() {
                let next = (index + 1) % points.len();
                for (other, c) in points.iter().enumerate() {
                    if other != index && other != next && cross(*a, points[next], *c) * sign <= 1e-6
                    {
                        return Err(
                            "UI mask polygon must be strictly convex with distinct vertices".into(),
                        );
                    }
                }
            }
            Ok(())
        }
        _ => Err(
            "UI mask requires an ellipse, radius in 0..4096 or 3..32 convex normalized points"
                .into(),
        ),
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UiResolvedMask {
    pub rect: [f32; 4],
    pub shape: UiMask,
}

pub fn validate_ui_masks(masks: &[UiResolvedMask]) -> Result<(), String> {
    if masks.len() > MAX_UI_MASKS {
        return Err("UI mask chain exceeds eight shapes".into());
    }
    for mask in masks {
        if mask
            .rect
            .iter()
            .any(|v| !v.is_finite() || v.abs() > 1_000_000.)
            || mask.rect[2] < 0.
            || mask.rect[3] < 0.
        {
            return Err("Invalid resolved UI mask rectangle".into());
        }
        match &mask.shape {
            UiMask::RoundedRect { radius }
                if radius.is_finite() && (0.0..=1_000_000.).contains(radius) => {}
            shape => validate_ui_mask(shape)?,
        }
    }
    Ok(())
}

impl UiResolvedMask {
    pub fn contains(&self, point: [f32; 2]) -> bool {
        let [x, y, w, h] = self.rect;
        if self.rect.iter().any(|v| !v.is_finite()) {
            return false;
        }
        if !point.iter().all(|v| v.is_finite())
            || w <= 0.
            || h <= 0.
            || point[0] < x
            || point[1] < y
            || point[0] >= x + w
            || point[1] >= y + h
        {
            return false;
        }
        match &self.shape {
            UiMask::Ellipse => {
                let dx = (point[0] - x) / (w * 0.5) - 1.;
                let dy = (point[1] - y) / (h * 0.5) - 1.;
                dx * dx + dy * dy <= 1.
            }
            UiMask::RoundedRect { radius } => {
                if !radius.is_finite() || *radius < 0. {
                    return false;
                }
                let r = radius.min(w * 0.5).min(h * 0.5);
                let dx = point[0] - point[0].clamp(x + r, x + w - r);
                let dy = point[1] - point[1].clamp(y + r, y + h - r);
                dx * dx + dy * dy <= r * r
            }
            UiMask::Polygon { points } => {
                if !(3..=32).contains(&points.len()) {
                    return false;
                }
                let p = [(point[0] - x) / w, (point[1] - y) / h];
                let sign = cross(points[0], points[1], points[2]).signum();
                points
                    .iter()
                    .enumerate()
                    .all(|(i, a)| cross(*a, points[(i + 1) % points.len()], p) * sign >= 0.)
            }
        }
    }
}
pub fn ui_masks_contain(masks: &[UiResolvedMask], point: [f32; 2]) -> bool {
    masks.iter().all(|mask| mask.contains(point))
}
impl UiResolvedElement {
    pub fn contains_point(&self, point: [f32; 2]) -> bool {
        let [x, y, w, h] = self.clip;
        point.iter().all(|v| v.is_finite())
            && point[0] >= x
            && point[1] >= y
            && point[0] < x + w
            && point[1] < y + h
            && ui_masks_contain(&self.clip_masks, point)
    }
}
impl crate::ui_source::UiComponent for UiMask {
    fn numbers_are_finite(&self) -> bool {
        validate_ui_mask(self).is_ok()
    }
}

pub(crate) fn apply(source: UiSource<'_>, report: &mut UiLayoutReport) -> Result<(), String> {
    let mut definitions = std::collections::BTreeMap::new();
    for id in report.elements.keys() {
        if let Some(shape) = source.component::<UiMask>(id, UI_MASK)? {
            definitions.insert(id.clone(), shape.into_owned());
        }
    }
    if definitions.is_empty() {
        return Ok(());
    }
    let mut chains = Vec::new();
    for id in report.elements.keys() {
        let mut current = Some(id.clone());
        let mut chain = Vec::new();
        while let Some(owner) = current {
            if let Some(shape) = definitions.get(&owner) {
                validate_ui_mask(shape)?;
                chain.push(UiResolvedMask {
                    rect: report.elements[&owner].rect,
                    shape: shape.clone(),
                });
            }
            if source
                .component::<crate::UiPopup>(&owner, crate::UI_POPUP)?
                .is_some()
            {
                break;
            }
            current = source
                .component::<UiLayout>(&owner, UI_LAYOUT)?
                .and_then(|v| v.parent.clone());
        }
        chain.reverse();
        validate_ui_masks(&chain)?;
        chains.push((id.clone(), chain));
    }
    for (id, chain) in chains {
        report.elements.get_mut(&id).unwrap().clip_masks = chain;
    }
    Ok(())
}
pub(crate) fn validate_source<'a>(source: UiSource<'a>, ui_ids: &[&'a str]) -> Result<(), String> {
    let mut has_masks = false;
    for id in source.layout_ids(ui_ids) {
        if let Some(mask) = source.component::<UiMask>(id, UI_MASK)? {
            validate_ui_mask(&mask)?;
            if !source.has_ui(id) {
                return Err("UI mask requires a UI element".into());
            }
            has_masks = true;
        }
    }
    if !has_masks {
        return Ok(());
    }
    for id in source.layout_ids(ui_ids) {
        let mut current = Some(id.to_owned());
        let mut visited = std::collections::BTreeSet::new();
        let mut masks = 0;
        while let Some(owner) = current {
            if !visited.insert(owner.clone()) || visited.len() > crate::MAX_UI_DEPTH {
                return Err("Cyclic or over-deep UI mask ancestry".into());
            }
            if let Some(mask) = source.component::<UiMask>(&owner, UI_MASK)? {
                if !source.has_ui(&owner) {
                    return Err("UI mask requires a UI element".into());
                }
                validate_ui_mask(&mask)?;
                masks += 1;
                if masks > MAX_UI_MASKS {
                    return Err("UI mask chain exceeds eight shapes".into());
                }
            }
            if source
                .component::<crate::UiPopup>(&owner, crate::UI_POPUP)?
                .is_some()
            {
                break;
            }
            current = source
                .component::<UiLayout>(&owner, UI_LAYOUT)?
                .and_then(|v| v.parent.clone());
        }
    }
    Ok(())
}
pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_component::<UiMask>(UI_MASK, json!({
        "requires":[UI], "description":"Clip own paint/pointer hits and layout descendants with intersected geometric masks. Detached popups start a fresh chain; layout allocation and keyboard navigation keep rectangular bounds.",
        "variants":{"ellipse":{},"rounded_rect":{"radius":"finite layout units 0..4096, clamped to half size"},"polygon":{"points":"3..32 strictly convex normalized [x,y] vertices"}},
        "bounds":{"inherited_shapes":MAX_UI_MASKS}
    }), validate_ui_mask)?;
    builder.enable_runtime_component_validation::<UiMask>(UI_MASK, |m| match m {
        UiMask::Ellipse => true,
        UiMask::RoundedRect { radius } => crate::wire_f32(*radius),
        UiMask::Polygon { points } => points.iter().flatten().all(|&v| crate::wire_f32(v)),
    })?;
    builder.enable_runtime_component_hash::<UiMask>(UI_MASK)?;
    Ok(())
}
