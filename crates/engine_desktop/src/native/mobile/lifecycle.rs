//! The lifecycle state machine of `docs/mobile-hosts.md` (L1-L7): OS state, effective state and the
//! ordered steps a transition runs. Pure: no devices, no clock, no I/O. `core.rs` executes the steps.
#![allow(dead_code)] // `Obscured` and the overlay input are reachable only after MH-09 (L2).

/// L1: what the shell reports. OBSCURED is never reported; it is derived from provider overlays.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OsState {
    Active,
    Inactive,
    Background,
}
impl OsState {
    /// `EH_ACTIVE`, `EH_INACTIVE` or `EH_BACKGROUND`; `EH_OBSCURED` (2) and unknown values are invalid.
    pub fn from_u32(value: u32) -> Option<Self> {
        match value {
            0 => Some(Self::Active),
            1 => Some(Self::Inactive),
            3 => Some(Self::Background),
            _ => None,
        }
    }
}

/// L3: the state the frame loop acts on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Effective {
    Active,
    Inactive,
    Obscured,
    Background,
}
impl Effective {
    pub fn name(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Inactive => "inactive",
            Self::Obscured => "obscured",
            Self::Background => "background",
        }
    }
}

/// L3: OBSCURED if an overlay is open; otherwise BACKGROUND if the OS state is BACKGROUND;
/// otherwise INACTIVE if the OS state is INACTIVE or no surface is attached; otherwise ACTIVE.
pub(crate) fn effective(os: OsState, overlay_open: bool, surface_attached: bool) -> Effective {
    if overlay_open {
        Effective::Obscured
    } else if os == OsState::Background {
        Effective::Background
    } else if os == OsState::Inactive || !surface_attached {
        Effective::Inactive
    } else {
        Effective::Active
    }
}

/// One side effect of a transition. `core.rs` runs them in the order `Transition::steps` lists.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Step {
    /// L4: cancel touches and arm the release barrier.
    CancelTouches,
    /// L4: reset the tick accumulator.
    ResetAccumulator,
    /// L4: one exact + progress write.
    SaveExactAndProgress,
    /// L4: `PlatformHost::suspend` (force reconcile).
    SuspendServices,
    /// L4: the mixer as the L3 table says.
    SetMixer,
    /// L5: drop renderer, GPU device, audio stream and workers.
    ReleaseDevices,
    /// L6: re-create what was released, re-own resources, wait until ready.
    AdmitDevices,
    /// L6: queue `clock.sample`.
    ClockSample,
    /// L6: queue `lifecycle.resumed`.
    ResumedFact,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Transition {
    pub from: Effective,
    pub to: Effective,
    /// Leaving ACTIVE for any other state (L4).
    pub leave_active: bool,
    /// BACKGROUND wants no devices (L5).
    pub release_devices: bool,
    /// The devices are wanted: a surface is attached and the state is not BACKGROUND.
    pub admit: bool,
}
impl Transition {
    pub fn enter_active(&self) -> bool {
        self.from != Effective::Active && self.to == Effective::Active
    }
    pub fn changed(&self) -> bool {
        self.from != self.to
    }
    /// L4 and L6 as an ordered list. Moves among non-ACTIVE states write nothing: no tick ran.
    /// Entering ACTIVE admits the devices before the first tick, then queues the facts.
    pub fn steps(&self) -> Vec<Step> {
        let mut steps = Vec::new();
        if self.leave_active {
            steps.extend([
                Step::CancelTouches,
                Step::ResetAccumulator,
                Step::SaveExactAndProgress,
                Step::SuspendServices,
                Step::SetMixer,
            ]);
        }
        if self.release_devices {
            steps.push(Step::ReleaseDevices);
        }
        if self.admit {
            steps.push(Step::AdmitDevices);
        }
        if self.enter_active() {
            steps.extend([Step::ClockSample, Step::ResumedFact]);
        }
        steps
    }
}

/// A newly prepared handle starts with OS state INACTIVE and no surface (L1).
pub(crate) struct Lifecycle {
    os: OsState,
    effective: Effective,
}
impl Lifecycle {
    pub fn new() -> Self {
        Self {
            os: OsState::Inactive,
            effective: Effective::Inactive,
        }
    }
    pub fn os(&self) -> OsState {
        self.os
    }
    pub fn effective(&self) -> Effective {
        self.effective
    }
    /// Record the OS state and the surface/overlay facts; return what changed.
    pub fn transition(&mut self, os: OsState, overlay_open: bool, surface: bool) -> Transition {
        let from = self.effective;
        let to = effective(os, overlay_open, surface);
        self.os = os;
        self.effective = to;
        Transition {
            from,
            to,
            leave_active: from == Effective::Active && to != Effective::Active,
            release_devices: to == Effective::Background,
            admit: surface && to != Effective::Background,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn effective_state_table() {
        for os in [OsState::Active, OsState::Inactive, OsState::Background] {
            for overlay in [false, true] {
                for surface in [false, true] {
                    let expected = if overlay {
                        Effective::Obscured
                    } else if os == OsState::Background {
                        Effective::Background
                    } else if os == OsState::Inactive || !surface {
                        Effective::Inactive
                    } else {
                        Effective::Active
                    };
                    assert_eq!(
                        effective(os, overlay, surface),
                        expected,
                        "{os:?} overlay={overlay} surface={surface}"
                    );
                }
            }
        }
        assert_eq!(OsState::from_u32(0), Some(OsState::Active));
        assert_eq!(OsState::from_u32(1), Some(OsState::Inactive));
        assert_eq!(OsState::from_u32(3), Some(OsState::Background));
        assert_eq!(OsState::from_u32(2), None);
        assert_eq!(OsState::from_u32(4), None);
    }

    #[test]
    fn resume_admits_before_tick_then_facts() {
        let mut life = Lifecycle::new();
        assert_eq!(life.effective(), Effective::Inactive);
        // Surface attaches while INACTIVE: devices are wanted, nothing resumes.
        let attach = life.transition(OsState::Inactive, false, true);
        assert_eq!(attach.steps(), [Step::AdmitDevices]);
        // ACTIVE: devices first, then the clock sample and the resumed fact.
        let active = life.transition(OsState::Active, false, true);
        assert!(active.enter_active());
        assert_eq!(
            active.steps(),
            [Step::AdmitDevices, Step::ClockSample, Step::ResumedFact]
        );
        // Leaving ACTIVE saves once; BACKGROUND then only releases (no tick ran, nothing to save).
        let inactive = life.transition(OsState::Inactive, false, true);
        assert_eq!(
            inactive.steps(),
            [
                Step::CancelTouches,
                Step::ResetAccumulator,
                Step::SaveExactAndProgress,
                Step::SuspendServices,
                Step::SetMixer,
                Step::AdmitDevices
            ]
        );
        let background = life.transition(OsState::Background, false, true);
        assert!(!background.leave_active);
        assert_eq!(background.steps(), [Step::ReleaseDevices]);
        // Back to the foreground: admit before anything else.
        let back = life.transition(OsState::Inactive, false, true);
        assert_eq!(back.steps(), [Step::AdmitDevices]);
        // An overlay obscures without releasing the device.
        life.transition(OsState::Active, false, true);
        let obscured = life.transition(OsState::Active, true, true);
        assert_eq!(obscured.to, Effective::Obscured);
        assert!(obscured.leave_active && !obscured.release_devices);
    }
}
