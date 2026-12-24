//! Deterministic headless `.moldpack` visual capture and pixel-level delta comparison.

use super::super::{CapturedFrame, SceneRenderer};
use crate::{RenderError, error};
use engine_core::RenderEntity;

/// Camera and lighting configuration for deterministic headless `.moldpack` visual captures.
#[derive(Clone, Debug, PartialEq)]
pub struct MoldPackCaptureConfig {
    pub target: [f32; 3],
    pub yaw: f32,
    pub pitch: f32,
    pub distance: f32,
    pub fov_y: f32,
    pub shadows: bool,
}

impl Default for MoldPackCaptureConfig {
    fn default() -> Self {
        Self {
            target: [0.0, 1.0, 0.0],
            yaw: 0.25,
            pitch: 0.15,
            distance: 4.5,
            fov_y: 0.8,
            shadows: false,
        }
    }
}

/// Deterministic headless RGBA8 + PNG render capture of a `.moldpack` scene.
#[derive(Clone, Debug)]
pub struct MoldPackVisualCapture {
    pub frame: CapturedFrame,
    pub png_bytes: Vec<u8>,
    pub pixel_sha256: String,
    pub non_background_pixels: usize,
    /// `[min_x, min_y, max_x, max_y]` inclusive silhouette bounding box over foreground pixels.
    pub silhouette_bounds: Option<[u32; 4]>,
}

/// Quantitative pixel difference between two headless `.moldpack` visual captures.
#[derive(Clone, Debug, PartialEq)]
pub struct MoldPackFrameDelta {
    pub changed_pixels: usize,
    pub mean_abs_rgb_diff: f32,
    pub max_channel_diff: u8,
    pub sha256_a: String,
    pub sha256_b: String,
}

/// Compare two same-sized headless `.moldpack` captures and report pixel-level frame delta.
pub fn compare_moldpack_captures(
    a: &MoldPackVisualCapture,
    b: &MoldPackVisualCapture,
) -> Result<MoldPackFrameDelta, RenderError> {
    if a.frame.width != b.frame.width || a.frame.height != b.frame.height {
        return Err(error(
            "MoldPackVisualCapture comparison requires identical frame dimensions",
        ));
    }
    let pixel_count = (a.frame.width as usize) * (a.frame.height as usize);
    let mut changed_pixels = 0usize;
    let mut sum_abs_rgb = 0u64;
    let mut max_channel_diff = 0u8;
    for (pa, pb) in a
        .frame
        .rgba
        .as_chunks::<4>()
        .0
        .iter()
        .zip(b.frame.rgba.as_chunks::<4>().0.iter())
    {
        let dr = pa[0].abs_diff(pb[0]);
        let dg = pa[1].abs_diff(pb[1]);
        let db = pa[2].abs_diff(pb[2]);
        let m = dr.max(dg).max(db);
        if m > 0 {
            changed_pixels += 1;
        }
        if m > max_channel_diff {
            max_channel_diff = m;
        }
        sum_abs_rgb += u64::from(dr) + u64::from(dg) + u64::from(db);
    }
    let mean_abs_rgb_diff = if pixel_count > 0 {
        sum_abs_rgb as f32 / (pixel_count as f32 * 3.0)
    } else {
        0.0
    };
    Ok(MoldPackFrameDelta {
        changed_pixels,
        mean_abs_rgb_diff,
        max_channel_diff,
        sha256_a: a.pixel_sha256.clone(),
        sha256_b: b.pixel_sha256.clone(),
    })
}

impl SceneRenderer {
    /// Configure camera and environment for deterministic headless `.moldpack` visual captures.
    pub fn configure_moldpack_capture(
        &mut self,
        config: &MoldPackCaptureConfig,
    ) -> Result<(), RenderError> {
        self.set_grid(false);
        self.set_gizmos(false);
        self.set_camera(
            &serde_json::json!({
                "projection": "perspective",
                "target": config.target,
                "yaw": config.yaw,
                "pitch": config.pitch,
                "distance": config.distance,
                "ortho_height": config.distance,
                "fov_y": config.fov_y,
                "near": 0.1,
                "far": 100.0
            })
            .to_string(),
        )?;
        self.set_environment(
            &serde_json::json!({
                "shadows": config.shadows,
                "fog_density": 0.0
            })
            .to_string(),
        )?;
        Ok(())
    }

    /// Render `entities` headlessly, read back RGBA8 + PNG bytes, and compute deterministic
    /// foreground silhouette bounds relative to the clear background color.
    pub fn capture_moldpack_frame(
        &mut self,
        entities: &[RenderEntity],
    ) -> Result<MoldPackVisualCapture, RenderError> {
        self.draw_entities(entities, &[])?;
        let frame = self.capture_rgba()?;
        let png_bytes = frame.png_bytes()?;
        let pixel_sha256 = frame.pixel_sha256();
        let bg = [frame.rgba[0], frame.rgba[1], frame.rgba[2]];
        let mut non_background_pixels = 0usize;
        let mut min_x = u32::MAX;
        let mut min_y = u32::MAX;
        let mut max_x = 0u32;
        let mut max_y = 0u32;

        for y in 0..frame.height {
            for x in 0..frame.width {
                let idx = ((y * frame.width + x) * 4) as usize;
                let dr = frame.rgba[idx].abs_diff(bg[0]);
                let dg = frame.rgba[idx + 1].abs_diff(bg[1]);
                let db = frame.rgba[idx + 2].abs_diff(bg[2]);
                if dr.max(dg).max(db) > 4 {
                    non_background_pixels += 1;
                    min_x = min_x.min(x);
                    min_y = min_y.min(y);
                    max_x = max_x.max(x);
                    max_y = max_y.max(y);
                }
            }
        }
        let silhouette_bounds = (non_background_pixels > 0).then_some([min_x, min_y, max_x, max_y]);

        Ok(MoldPackVisualCapture {
            frame,
            png_bytes,
            pixel_sha256,
            non_background_pixels,
            silhouette_bounds,
        })
    }
}
