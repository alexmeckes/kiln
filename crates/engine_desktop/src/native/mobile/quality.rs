//! Quality profile and thermal governor (H12, PX-17). Stub: no profile changes.
use engine_render::SceneRenderer;

/// What H12 measured for the frame that just ended.
#[allow(dead_code)] // read by PX-17
pub(crate) struct QualityFrame {
    /// Milliseconds since the previous rendered frame.
    pub interval_ms: f64,
    /// The previous frame's draw time (H13).
    pub render_ms: f64,
    /// `1000 / pacing.preferred_rate()`.
    pub target_ms: f64,
}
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
    pub fn apply(&mut self, _renderer: &mut SceneRenderer, _frame: &QualityFrame) -> QualityChange {
        QualityChange::default()
    }
    /// `EhThermal` from `engine_host_environment`.
    pub fn thermal(&mut self, _thermal: u32) {}
}
