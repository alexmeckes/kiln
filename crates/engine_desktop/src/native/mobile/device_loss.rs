//! Device loss accounting (H5, H13; MH-02b). Stub: a loss is terminal, as it is today.

pub(crate) enum LossVerdict {
    /// Re-admit the devices on the next frame.
    #[allow(dead_code)]
    Recover,
    /// Write exact and progress, release the devices, raise `fault`.
    Terminal,
}
pub(crate) struct DeviceLoss;
impl DeviceLoss {
    pub fn new() -> Self {
        Self
    }
    pub fn lost(&mut self, _now_ms: u64, _reason: &str) -> LossVerdict {
        LossVerdict::Terminal
    }
    /// H5: re-admit after a recoverable loss. Returns whether the devices were rebuilt.
    pub fn readmit(&mut self) -> Result<bool, String> {
        Ok(false)
    }
}
