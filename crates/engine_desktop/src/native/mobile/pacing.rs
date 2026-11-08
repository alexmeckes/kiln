//! Frame pacing (H2, H17). Stub until PX-16 / MH-08: every vsync renders at a fixed 60 Hz.
use super::{ffi::EhEnvironment, lifecycle::Effective};

pub(crate) enum FrameDecision {
    Render,
    #[allow(dead_code)] // PX-16 decides to skip.
    Skip,
}

pub(crate) struct Pacing;
impl Pacing {
    pub fn new() -> Self {
        Self
    }
    /// H2: which vsyncs render.
    pub fn vsync(&mut self, _t: f64) -> FrameDecision {
        FrameDecision::Render
    }
    /// H7: the tick accumulator cap, in ticks (`max(4, ceil(TICK_HZ / preferred) + 2)` from PX-16).
    pub fn tick_cap(&self) -> u32 {
        4
    }
    /// H17: `[min, max, preferred]` Hz for `set_frame_rate`; zeros mean no frames are needed.
    pub fn policy(&self, effective: Effective) -> [f32; 3] {
        if effective == Effective::Active {
            [60., 60., 60.]
        } else {
            [0.; 3]
        }
    }
    pub fn preferred_rate(&self) -> f32 {
        60.
    }
    /// The first touch requests the Active rate at once (PX-16).
    pub fn touch(&mut self, _t: f64) {}
    pub fn environment(&mut self, _env: &EhEnvironment) {}
    /// From `quality.apply` (H12); feeds H17 once PX-17 lands.
    pub fn set_frame_cap(&mut self, _fps: u32) {}
}
