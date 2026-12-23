//! A named camera output presented in UI, with explicit pointer mapping.
use crate::{UiLayoutReport, UiResolvedMask, ui_source::UiSource};
use engine_core::{Component, EngineBuilder};
use serde::{Deserialize, Serialize};
use serde_json::json;

pub const UI_VIEWPORT: &str = "engine.ui_viewport@1";
pub const MAX_UI_VIEWPORTS: usize = 4;
#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UiViewport {
    pub view: String,
}
fn validate(value: &UiViewport) -> Result<(), String> {
    engine_model::ViewTexture {
        view: value.view.clone(),
    }
    .validate()
}
impl crate::ui_source::UiComponent for UiViewport {
    fn numbers_are_finite(&self) -> bool {
        true
    }
}

/// Device-only presentation, ordered back to front. Rectangles/masks use the
/// same surface pixel coordinates as the host's UI overlay, never simulation units.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UiViewSurface {
    pub entity: String,
    pub view: String,
    pub rect: [f32; 4],
    pub clip: [f32; 4],
    #[serde(default)]
    pub masks: Vec<UiResolvedMask>,
}
impl UiViewSurface {
    pub fn validate(&self) -> Result<(), String> {
        validate(&UiViewport {
            view: self.view.clone(),
        })?;
        if self.entity.len() > 128
            || self
                .rect
                .iter()
                .chain(&self.clip)
                .any(|v| !v.is_finite() || v.abs() > 1_000_000.)
            || self.rect[2] <= 0.
            || self.rect[3] <= 0.
            || self.clip[2] < 0.
            || self.clip[3] < 0.
        {
            return Err("Invalid UI viewport surface rectangle".into());
        }
        crate::validate_ui_masks(&self.masks)
    }
    /// Top-left normalized texture coordinates. A clipped corner is not a hit.
    pub fn point(&self, point: [f32; 2]) -> Option<[f32; 2]> {
        let inside = |r: [f32; 4]| {
            point[0] >= r[0] && point[1] >= r[1] && point[0] < r[0] + r[2] && point[1] < r[1] + r[3]
        };
        (inside(self.rect) && inside(self.clip) && crate::ui_masks_contain(&self.masks, point))
            .then(|| {
                [
                    (point[0] - self.rect[0]) / self.rect[2],
                    (point[1] - self.rect[1]) / self.rect[3],
                ]
            })
    }
}
impl UiLayoutReport {
    /// Convert a resolved report to bounded GPU presentation. Without a pixel
    /// grid, `scale` converts host layout points to surface pixels (DPR on web).
    pub fn view_surfaces(&self, scale: f32) -> Result<Vec<UiViewSurface>, String> {
        if !scale.is_finite() || !(0.5..=8.).contains(&scale) {
            return Err("Invalid UI surface scale".into());
        }
        let (factor, origin) = self.grid.as_ref().map_or((scale, [0.; 2]), |g| {
            (g.divisor as f32, g.origin.map(|v| v as f32))
        });
        let rect = |r: [f32; 4]| {
            [
                r[0] * factor + origin[0],
                r[1] * factor + origin[1],
                r[2] * factor,
                r[3] * factor,
            ]
        };
        let mut ordered: Vec<_> = self
            .elements
            .iter()
            .filter(|(_, e)| e.viewport.is_some() && e.visible && e.rect[2] > 0. && e.rect[3] > 0.)
            .collect();
        ordered.sort_by_key(|(id, e)| (e.z_index, *id));
        if ordered.len() > MAX_UI_VIEWPORTS {
            return Err("UI supports at most four viewport surfaces".into());
        }
        ordered
            .into_iter()
            .map(|(id, e)| {
                let surface = UiViewSurface {
                    entity: id.clone(),
                    view: e.viewport.as_ref().unwrap().view.clone(),
                    rect: rect(e.rect),
                    clip: rect(e.clip),
                    masks: e
                        .clip_masks
                        .iter()
                        .map(|m| UiResolvedMask {
                            rect: rect(m.rect),
                            shape: match &m.shape {
                                crate::UiMask::RoundedRect { radius } => {
                                    crate::UiMask::RoundedRect {
                                        radius: radius * factor,
                                    }
                                }
                                shape => shape.clone(),
                            },
                        })
                        .collect(),
                };
                surface.validate()?;
                Ok(surface)
            })
            .collect()
    }
}
pub(crate) fn validate_source<'a>(source: UiSource<'a>, ui_ids: &[&'a str]) -> Result<(), String> {
    let mut bindings = Vec::new();
    for id in source.layout_ids(ui_ids) {
        if let Some(view) = source.component::<UiViewport>(id, UI_VIEWPORT)? {
            bindings.push((id.to_owned(), view.into_owned()));
        }
    }
    if bindings.is_empty() {
        return Ok(());
    }
    let pipelines: Vec<engine_model::RenderPipeline> = match source {
        UiSource::Scene(s) => s
            .entities
            .values()
            .filter_map(|e| e.components.get("engine.render_pipeline@1"))
            .map(|v| serde::Deserialize::deserialize(v).map_err(|e| e.to_string()))
            .collect::<Result<_, _>>()?,
        UiSource::World(w) => w
            .query::<engine_core::RenderPipeline>()
            .iter()
            .map(|id| w.get::<engine_core::RenderPipeline>(id).unwrap().0.clone())
            .collect(),
    };
    if bindings.len() > MAX_UI_VIEWPORTS {
        return Err("UI supports at most four viewport bindings".into());
    }
    for (id, view) in bindings {
        validate(&view)?;
        if !source.has_ui(&id) {
            return Err("UI viewport requires UI; at most four per scene".into());
        }
        if pipelines.len() != 1 || !pipelines[0].views.iter().any(|v| v.id == view.view) {
            return Err(format!(
                "UI viewport {id} references missing named view {}",
                view.view
            ));
        }
        // A view is an opaque stationary image; separate child controls may
        // add visual motion, texture faces, widgets and progress above it.
        if source
            .component::<crate::UiImage>(&id, crate::UI_IMAGE)?
            .is_some()
            || source
                .component::<crate::UiWidget>(&id, crate::UI_WIDGET)?
                .is_some()
            || source
                .component::<crate::UiStyle>(&id, crate::UI_STYLE)?
                .is_some()
            || source
                .component::<crate::UiProgress>(&id, crate::UI_PROGRESS)?
                .is_some()
        {
            return Err(
                "UI viewport requires a separate element from image, style, widget or progress"
                    .into(),
            );
        }
    }
    Ok(())
}
pub(crate) fn apply(source: UiSource<'_>, report: &mut UiLayoutReport) -> Result<(), String> {
    for (id, e) in &mut report.elements {
        e.viewport = source
            .component::<UiViewport>(id, UI_VIEWPORT)?
            .map(|v| v.into_owned());
    }
    Ok(())
}
pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_component::<UiViewport>(UI_VIEWPORT,json!({"requires":[crate::UI],"fields":{"view":{"type":"string","description":"Named secondary render-pipeline view"}},"description":"Opaque live camera output stretched to the UI rectangle. Shared geometric masks clip paint and pointer mapping. Four per scene; no GPU pixels in saves. Use separate children for styled controls."}),validate)?;
    builder.enable_runtime_component_validation::<UiViewport>(UI_VIEWPORT, |_| true)?;
    builder.enable_runtime_component_hash::<UiViewport>(UI_VIEWPORT)?;
    Ok(())
}
