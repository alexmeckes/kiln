//! Primary world resolution and surface placement. UI and secondary views keep
//! their own resolution; this policy never changes simulation coordinates.
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ResolutionFilter {
    #[default]
    Linear,
    Nearest,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ResolutionFit {
    #[default]
    Stretch,
    Contain,
    Integer,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct RenderResolution {
    /// Fixed world dimensions. Absent selects a fraction of the surface size.
    pub size: Option<[u32; 2]>,
    /// Must remain one when `size` is supplied.
    pub scale: f64,
    pub filter: ResolutionFilter,
    pub fit: ResolutionFit,
    /// Encoded sRGB clear color outside the primary viewport.
    pub backdrop: [f64; 3],
    /// Snap only the primary orthographic presentation camera to internal pixels.
    #[serde(skip_serializing_if = "is_false")]
    pub snap_camera: bool,
    /// Compensate the snapped camera's residual in primary composition.
    #[serde(skip_serializing_if = "is_false")]
    pub subpixel_compensation: bool,
    /// Extra internal texels on each side, outside the visible world image.
    #[serde(skip_serializing_if = "is_zero")]
    pub overscan: u32,
}

fn is_false(value: &bool) -> bool {
    !value
}

fn is_zero(value: &u32) -> bool {
    *value == 0
}

impl Default for RenderResolution {
    fn default() -> Self {
        Self {
            size: None,
            scale: 1.,
            filter: ResolutionFilter::Linear,
            fit: ResolutionFit::Stretch,
            backdrop: [0.; 3],
            snap_camera: false,
            subpixel_compensation: false,
            overscan: 0,
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq)]
pub struct ResolvedResolution {
    /// Visible world image dimensions, before surface fitting.
    pub internal: [u32; 2],
    /// Allocated primary dimensions, including guard texels on every side.
    pub target: [u32; 2],
    pub overscan: u32,
    /// Top-left surface-pixel rectangle [x, y, width, height].
    pub viewport: [u32; 4],
    pub filter: ResolutionFilter,
    pub backdrop: [f64; 3],
    /// The surface cannot contain even one whole copy of the fixed image.
    pub integer_fallback: bool,
}

impl RenderResolution {
    pub fn validate(&self) -> Result<(), String> {
        if self.overscan > 4 {
            return Err("Resolution overscan must be an integer within 0..4".into());
        }
        if self.subpixel_compensation && (!self.snap_camera || self.overscan == 0) {
            return Err(
                "Subpixel compensation requires snap_camera and overscan of at least 1".into(),
            );
        }
        if !self.scale.is_finite() || !(0.125..=1.).contains(&self.scale) {
            return Err("Resolution scale must be finite and within 0.125..1".into());
        }
        if let Some(size) = self.size {
            if size.iter().any(|side| !(16..=4096).contains(side)) || self.scale != 1. {
                return Err("Fixed resolution requires dimensions 16..4096 and scale 1".into());
            }
        } else if self.fit != ResolutionFit::Stretch {
            return Err("Contain and integer resolution fit require an explicit size".into());
        }
        if self
            .backdrop
            .iter()
            .any(|v| !v.is_finite() || !(0. ..=1.).contains(v))
        {
            return Err("Resolution backdrop requires finite sRGB values within 0..1".into());
        }
        Ok(())
    }

    /// Resolve a validated policy for a nonempty device surface. Zero surface
    /// dimensions normalize to one, matching minimized-host allocation policy.
    /// Integer arithmetic makes letterbox placement independent of host floats.
    pub fn resolve(&self, surface: [u32; 2]) -> ResolvedResolution {
        let [width, height] = surface.map(|side| side.max(1));
        let internal = self.size.unwrap_or_else(|| {
            [width, height].map(|side| ((f64::from(side) * self.scale).round() as u32).max(1))
        });
        let [iw, ih] = internal;
        let multiple = (width / iw).min(height / ih);
        let integer_fallback = self.fit == ResolutionFit::Integer && multiple == 0;
        let fitted = match self.fit {
            ResolutionFit::Stretch => [width, height],
            ResolutionFit::Integer if multiple > 0 => [iw * multiple, ih * multiple],
            ResolutionFit::Contain | ResolutionFit::Integer => {
                if u64::from(width) * u64::from(ih) <= u64::from(height) * u64::from(iw) {
                    [
                        width,
                        ((u64::from(width) * u64::from(ih) / u64::from(iw)) as u32).max(1),
                    ]
                } else {
                    [
                        ((u64::from(height) * u64::from(iw) / u64::from(ih)) as u32).max(1),
                        height,
                    ]
                }
            }
        };
        ResolvedResolution {
            internal,
            target: internal.map(|side| side.saturating_add(self.overscan.saturating_mul(2))),
            overscan: self.overscan,
            viewport: [
                (width - fitted[0]) / 2,
                (height - fitted[1]) / 2,
                fitted[0],
                fitted[1],
            ],
            filter: self.filter,
            backdrop: self.backdrop,
            integer_fallback,
        }
    }
}
