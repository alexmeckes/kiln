//! Touch routing (U1-U2, MH-05). Stub: touches reach `NativeUi` only; no world pointer yet.
use super::core::Devices;
use crate::native_ui::TouchPhase;

/// H7.1: runs before `ui.take_input` on every tick.
pub(crate) fn refresh(_devices: &mut Devices) {}

/// U2: `NativeUi` gets the touch first. Returns whether it consumed it. `point_pt` is in layout
/// points from the safe-area origin.
pub(crate) fn route(devices: &mut Devices, id: u64, phase: TouchPhase, point_pt: [f32; 2]) -> bool {
    devices.ui.touch(id, phase, point_pt)
}
