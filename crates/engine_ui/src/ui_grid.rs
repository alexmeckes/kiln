//! Device facts select an integer UI raster; authoritative layout remains shared.
use engine_core::{Component, EngineBuilder};
use serde::{Deserialize, Serialize};
use serde_json::json;
pub const UI_GRID: &str = "engine.ui_grid@1";
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum UiGridUnit {
    World,
    WorldHalf,
    Divisor,
}
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct UiGrid {
    pub unit: UiGridUnit,
    #[serde(default = "one")]
    pub divisor: u8,
    #[serde(default = "fallback")]
    pub fallback_points: f32,
}
fn one() -> u8 {
    1
}
fn fallback() -> f32 {
    1.5
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct UiLayoutDevice {
    pub surface: [u32; 2],
    pub scale: f32,
    #[serde(default)]
    pub pixel_k: Option<u32>,
    #[serde(default)]
    pub align: [i32; 2],
}
impl UiLayoutDevice {
    pub fn validate(&self) -> Result<(), String> {
        if self.surface.iter().any(|s| !(1..=262144).contains(s))
            || !self.scale.is_finite()
            || !(0.5..=8.).contains(&self.scale)
            || self.pixel_k.is_some_and(|k| k == 0 || k > 262144)
            || self.align.iter().any(|v| v.unsigned_abs() > 262144)
        {
            Err("UI device facts exceed surface, scale, pixel-fit or alignment bounds".into())
        } else {
            Ok(())
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct UiGridReport {
    pub divisor: u32,
    pub viewport: [f32; 2],
    pub origin: [u32; 2],
    pub points_per_unit: f32,
}
impl UiGridReport {
    pub fn point(&self, point: [f32; 2], scale: f32) -> [f32; 2] {
        std::array::from_fn(|i| (point[i] * scale - self.origin[i] as f32) / self.divisor as f32)
    }
}
pub fn validate_ui_grid(grid: &UiGrid) -> Result<(), String> {
    if !(1..=8).contains(&grid.divisor)
        || !grid.fallback_points.is_finite()
        || !(0.5..=8.).contains(&grid.fallback_points)
    {
        Err("UI grid requires divisor 1..8 and fallback points 0.5..8".into())
    } else {
        Ok(())
    }
}
impl UiGrid {
    pub fn resolve(
        &self,
        viewport: [f32; 2],
        device: Option<&UiLayoutDevice>,
    ) -> Result<UiGridReport, String> {
        validate_ui_grid(self)?;
        let Some(device) = device else {
            return Ok(UiGridReport {
                divisor: 1,
                viewport,
                origin: [0; 2],
                points_per_unit: 1.,
            });
        };
        device.validate()?;
        let d = if let Some(k) = device.pixel_k {
            match self.unit {
                UiGridUnit::World => k,
                UiGridUnit::WorldHalf => (k / 2).max(1),
                UiGridUnit::Divisor => u32::from(self.divisor).min(k),
            }
        } else {
            (device.scale * self.fallback_points + 0.5).floor().max(1.) as u32
        };
        let origin = if device.pixel_k.is_some() && self.unit != UiGridUnit::Divisor {
            device.align.map(|v| v.rem_euclid(d as i32) as u32)
        } else {
            [0; 2]
        };
        let viewport =
            std::array::from_fn(|i| (device.surface[i].saturating_sub(origin[i]) / d) as f32);
        if viewport.iter().any(|v| !(1.0..=32768.).contains(v)) {
            return Err("UI grid viewport outside 1..32768".into());
        }
        Ok(UiGridReport {
            divisor: d,
            viewport,
            origin,
            points_per_unit: d as f32 / device.scale,
        })
    }
}
pub(crate) fn read(source: crate::ui_source::UiSource<'_>) -> Result<Option<UiGrid>, String> {
    let grids = match source {
        crate::ui_source::UiSource::Scene(s) => s
            .entities
            .values()
            .filter_map(|e| e.components.get(UI_GRID))
            .map(|v| serde::Deserialize::deserialize(v).map_err(|e| e.to_string()))
            .collect::<Result<Vec<UiGrid>, _>>()?,
        crate::ui_source::UiSource::World(w) => w
            .query::<UiGrid>()
            .iter()
            .filter_map(|id| w.get::<UiGrid>(id).cloned())
            .collect(),
    };
    if grids.len() > 1 {
        return Err("A scene supports at most one UI grid".into());
    }
    grids
        .into_iter()
        .next()
        .map(|g| {
            validate_ui_grid(&g)?;
            Ok(g)
        })
        .transpose()
}
pub(crate) fn snap(rect: [f32; 4]) -> [f32; 4] {
    let x = (rect[0] + 0.5).floor();
    let y = (rect[1] + 0.5).floor();
    [
        x,
        y,
        (rect[0] + rect[2] + 0.5).floor() - x,
        (rect[1] + rect[3] + 0.5).floor() - y,
    ]
}
pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_component::<UiGrid>(UI_GRID,json!({"description":"Scene-wide integer UI pixel grid; at most one per scene","fields":{"unit":{"type":"enum","values":["world","world_half","divisor"]},"divisor":{"type":"integer","range":[1,8],"default":1},"fallback_points":{"type":"number","range":[0.5,8],"default":1.5}}}),validate_ui_grid)?;
    builder.enable_runtime_component_validation::<UiGrid>(UI_GRID, |g| {
        crate::wire_f32(g.fallback_points)
    })?;
    builder.enable_runtime_component_hash::<UiGrid>(UI_GRID)?;
    Ok(())
}
