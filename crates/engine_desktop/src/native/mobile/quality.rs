//! Quality profile and thermal governor (H12). Stub: no profile changes.
use engine_render::SceneRenderer;

/// What the governor changed: a frame cap for `pacing.set_frame_cap`, a UI raster divisor for
/// `ui_scale.set_quality_divisor`.
#[derive(Default)]
pub(crate) struct QualityChange {
    pub frame_cap: Option<u32>,
    pub ui_divisor: Option<u32>,
}

pub(crate) struct Quality;
impl Quality {
    pub fn new() -> Self {
        Self
    }
    pub fn apply(&mut self, _renderer: &mut SceneRenderer) -> QualityChange {
        QualityChange::default()
    }
    /// `EhThermal` from `engine_host_environment`.
    pub fn thermal(&mut self, _thermal: u32) {}
}
