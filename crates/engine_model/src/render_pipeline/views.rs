use super::{bounded, parameter_name};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub enum ViewProjection {
    #[default]
    #[serde(rename = "perspective")]
    Perspective,
    #[serde(rename = "orthographic")]
    Orthographic,
    #[serde(rename = "2d")]
    Flat2d,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct RenderViewCamera {
    pub target: [f32; 3],
    pub yaw: f32,
    pub pitch: f32,
    pub distance: f32,
    pub ortho_height: f32,
    pub projection: ViewProjection,
    pub fov_y: f32,
    pub near: f32,
    pub far: f32,
}
impl Default for RenderViewCamera {
    fn default() -> Self {
        Self {
            target: [0.; 3],
            yaw: 0.62,
            pitch: 0.65,
            distance: 28.,
            ortho_height: 22.,
            projection: ViewProjection::Perspective,
            fov_y: std::f32::consts::FRAC_PI_4,
            near: 0.05,
            far: 4000.,
        }
    }
}
impl RenderViewCamera {
    pub fn validate(&self) -> Result<(), String> {
        if self.target.iter().any(|v| !bounded(*v, -100000., 100000.))
            || !bounded(self.yaw, -100000., 100000.)
            || !bounded(self.pitch, -1.54, 1.54)
            || !bounded(self.distance, 0.1, 1800.)
            || !bounded(self.ortho_height, 0.1, 4000.)
            || !bounded(self.fov_y, 0.1, 2.5)
            || !bounded(self.near, 0.001, 10.)
            || !bounded(self.far, 0.001, 100000.)
            || self.far <= self.near
        {
            return Err("Secondary camera values exceed portable camera bounds".into());
        }
        Ok(())
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct RenderView {
    pub id: String,
    pub size: [u32; 2],
    #[serde(default)]
    pub camera: RenderViewCamera,
    /// Top-left normalized composition rectangle [x,y,width,height], drawn over the
    /// composed surface. Exactly one of `rect` and `pixel_rect` is present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rect: Option<[f32; 4]>,
    /// Integer rectangle [x,y,width,height] in internal pixels from the top left of the
    /// visible internal image (pixel mode only): composited before upscaling.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pixel_rect: Option<[u32; 4]>,
    #[serde(default)]
    pub order: i32,
    #[serde(default = "one")]
    pub opacity: f32,
}
fn one() -> f32 {
    1.
}
impl RenderView {
    pub fn validate(&self) -> Result<(), String> {
        let rect_ok = self.rect.is_none_or(|rect| {
            rect.iter().all(|v| bounded(*v, 0., 1.))
                && rect[2] > 0.
                && rect[3] > 0.
                && rect[0] + rect[2] <= 1.
                && rect[1] + rect[3] <= 1.
        });
        if !parameter_name(&self.id)
            || self.id == "primary"
            || self.size.iter().any(|n| !(16..=2048).contains(n))
            || !rect_ok
            || !(-1024..=1024).contains(&self.order)
            || !bounded(self.opacity, 0., 1.)
        {
            return Err("View needs a unique ASCII name other than primary, dimensions 16..2048, an in-bounds normalized xywh rectangle, order +/-1024 and opacity 0..1".into());
        }
        if self.rect.is_some() == self.pixel_rect.is_some() {
            return Err(format!(
                "View {} needs exactly one of rect and pixel_rect",
                self.id
            ));
        }
        self.camera.validate()
    }
}
