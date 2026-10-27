//! Recoverable device loss. A lost device or surface is a status the host acts
//! on, by dropping the renderer and creating a new one from the same
//! presentation inputs; the renderer holds nothing that cannot be rebuilt and
//! the simulation is unaffected. GPU validation errors are different: they stay
//! faults (see `SceneRenderer::fault`) and leave the status `Ready`.
use super::SceneRenderer;
use crate::{RenderError, error};
use serde::Serialize;
use std::sync::{Arc, Mutex};

/// Whether the renderer can still draw. How many losses a host tolerates before
/// it falls back or shows a fatal screen is host policy, not decided here.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum RenderStatus {
    Ready,
    Lost { reason: String },
}

/// The first loss recorded: `reason` for hosts and logs, `message` is the error
/// text every draw returns afterwards (the text a lost device always produced).
pub(super) struct Lost {
    reason: String,
    message: String,
}
pub(super) type LostSlot = Arc<Mutex<Option<Lost>>>;

fn record(slot: &LostSlot, reason: String, message: String) {
    if let Ok(mut slot) = slot.lock()
        && slot.is_none()
    {
        *slot = Some(Lost { reason, message });
    }
}
/// The wgpu device-lost callback: records the loss for `SceneRenderer::status`.
pub(super) fn on_device_lost(
    slot: LostSlot,
) -> impl Fn(wgpu::DeviceLostReason, String) + Send + 'static {
    move |reason, message| {
        record(
            &slot,
            format!("{reason:?}: {message}"),
            format!("GPU device lost ({reason:?}): {message}. Save scene changes and reload."),
        );
    }
}

impl SceneRenderer {
    /// `Lost` once the device or the surface was lost; it never returns to
    /// `Ready`. While lost, drawing returns an error and draws nothing.
    pub fn status(&self) -> RenderStatus {
        self.lost
            .lock()
            .ok()
            .and_then(|slot| {
                slot.as_ref().map(|lost| RenderStatus::Lost {
                    reason: lost.reason.clone(),
                })
            })
            .unwrap_or(RenderStatus::Ready)
    }
    pub fn status_json(&self) -> String {
        serde_json::to_string(&self.status()).expect("render status serializes")
    }
    /// Destroy the device, exactly as a lost device would report. For tests and
    /// the lab's fault injection; the renderer must be dropped afterwards.
    #[doc(hidden)]
    pub fn simulate_device_loss(&mut self) {
        self.device.destroy();
        // wgpu reports a destroyed device lost once its queue drains, and only
        // while polling; browsers deliver it asynchronously instead.
        let _ = self.device.poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: Some(std::time::Duration::from_secs(10)),
        });
    }
    /// Record a lost surface and return the error the draw reports.
    pub(super) fn surface_lost(&self) -> RenderError {
        const MESSAGE: &str = "GPU surface lost; reload the renderer";
        record(&self.lost, "surface lost".into(), MESSAGE.into());
        error(MESSAGE)
    }
    /// The error every draw returns while lost.
    pub(super) fn lost_message(&self) -> Option<String> {
        self.lost
            .lock()
            .ok()
            .and_then(|slot| slot.as_ref().map(|lost| lost.message.clone()))
    }
    /// A recorded loss, else the sticky GPU validation fault.
    pub(super) fn gpu_failure(&self) -> Option<String> {
        self.lost_message().or_else(|| {
            self.fault
                .lock()
                .ok()
                .and_then(|slot| slot.as_ref().cloned())
        })
    }
}

#[cfg(all(test, feature = "native"))]
mod tests {
    use super::*;

    #[test]
    fn a_validation_error_is_a_fault_and_leaves_the_status_ready() {
        let mut renderer = pollster::block_on(SceneRenderer::create_native_offscreen([64, 48]))
            .expect("native offscreen renderer");
        assert_eq!(renderer.status(), RenderStatus::Ready);
        // Empty usage flags are a validation error reported to the uncaptured handler.
        let _ = renderer.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Deliberately invalid"),
            size: 16,
            usage: wgpu::BufferUsages::empty(),
            mapped_at_creation: false,
        });
        let _ = renderer.device.poll(wgpu::PollType::Poll);
        assert_eq!(renderer.status(), RenderStatus::Ready);
        let failure = renderer.draw_entities(&[], &[]).unwrap_err();
        assert!(failure.contains("GPU validation error"), "{failure}");
        assert_eq!(renderer.status(), RenderStatus::Ready);
    }
}
