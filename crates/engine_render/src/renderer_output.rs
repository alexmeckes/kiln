//! Releasing and replacing what the renderer draws to while its device and resources stay.
use super::{SceneRenderer, capture, post, scene_init};
use crate::{RenderError, error};
use std::time::Duration;

impl SceneRenderer {
    /// The instance a replacement surface must come from.
    pub fn instance(&self) -> &wgpu::Instance {
        &self.instance
    }

    /// Whether there is something to draw to.
    pub fn has_output(&self) -> bool {
        self.surface.is_some() || self.offscreen_output.is_some()
    }

    /// Drop the surface (or the headless target); keep device, pipelines and resources.
    /// Returns after submitted work finished and the surface is destroyed.
    pub fn release_output(&mut self) {
        if !self.has_output() {
            return;
        }
        // A lost device returns an error here, and has no work left to wait for.
        let _ = self.device.poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: Some(Duration::from_secs(1)),
        });
        self.surface = None;
        self.offscreen_output = None;
        self.offscreen_ready = false;
    }

    /// Give a renderer without an output a new one on the same device: `Some(surface)`, or `None`
    /// for the headless target. `Ok(false)`: it needs other pipelines, so create a new renderer.
    pub fn replace_output(
        &mut self,
        surface: Option<wgpu::Surface<'static>>,
        size: [u32; 2],
    ) -> Result<bool, RenderError> {
        if let Some(message) = self.lost_message() {
            return Err(error(message));
        }
        let Some(surface) = surface else {
            capture::dimensions(size)?;
            if self.config.format != post::DISPLAY_FORMAT {
                return Ok(false);
            }
            self.resize(size[0], size[1])?;
            self.offscreen_output = Some(capture::target(&self.device, size));
            return Ok(true);
        };
        if !self.adapter.is_surface_supported(&surface) {
            return Ok(false);
        }
        let [width, height] = size.map(|side| side.clamp(1, self.max_dimension));
        let (mut config, present_modes) =
            scene_init::surface_config(&surface, &self.adapter, [width, height])?;
        if config.format != self.config.format {
            return Ok(false);
        }
        if present_modes.contains(&self.config.present_mode) {
            config.present_mode = self.config.present_mode;
        }
        config.desired_maximum_frame_latency =
            Self::desired_frame_latency_for_present_mode(config.present_mode);
        // There is no surface yet, so this only rebuilds the targets of a changed size.
        self.resize(width, height)?;
        surface.configure(&self.device, &config);
        // `configure` returns nothing, and acquiring from a surface that never configured panics.
        if let Some(failure) = self.gpu_failure() {
            return Err(error(failure));
        }
        self.config = config;
        self.supported_present_modes = present_modes;
        self.surface = Some(surface);
        Ok(true)
    }
}
