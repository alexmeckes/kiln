//! Scene-lifecycle iOS host, the second thin adapter over `mobile::core::Host`. A Swift
//! `UIWindowSceneDelegate` shell owns UIKit, the view's `CAMetalLayer`, the display link and
//! touches and calls the `engine_scene_*` C functions of `engine_ios_scene`, which land here. It
//! exists because the winit host does not launch on the iOS 27 SDK (UIScene is required);
//! The native iOS shell template supersedes this with the Engine Embedding ABI.
//!
//! No loop, save, report or render logic lives here: UIScene notifications become OS states
//! (`will_resign_active` is INACTIVE, `did_enter_background` is BACKGROUND, `did_become_active` is
//! ACTIVE) and view events become the same `Host` calls the ABI makes. Sizes cross as points and
//! scale; the host takes pixels.
use super::mobile::{
    core::{Config, ContentSource, FaultCode, Host, Prepared, SurfaceSource},
    diagnostics::write_error_report,
    ffi::{Callbacks, EH_PLATFORM_IOS, EH_SURFACE_CA_METAL_LAYER},
    lab,
    lifecycle::OsState,
};
use crate::{Result, native_ui::TouchPhase};
use engine_runtime::ApplicationFactory;
use std::{ffi::c_void, fs, path::PathBuf, ptr::NonNull};

/// UIScene lifecycle notifications, numbered as `engine_scene_lifecycle` passes them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LifecycleEvent {
    WillResignActive,
    DidEnterBackground,
    WillEnterForeground,
    DidBecomeActive,
    DidDisconnect,
}
impl LifecycleEvent {
    pub fn from_code(code: u32) -> Option<Self> {
        Some(match code {
            0 => Self::WillResignActive,
            1 => Self::DidEnterBackground,
            2 => Self::WillEnterForeground,
            3 => Self::DidBecomeActive,
            4 => Self::DidDisconnect,
            _ => return None,
        })
    }
}
/// `engine_scene_touch` phases: 0 began, 1 moved, 2 ended, 3 cancelled.
pub fn touch_phase_from_code(code: u32) -> Option<TouchPhase> {
    Some(match code {
        0 => TouchPhase::Started,
        1 => TouchPhase::Moved,
        2 => TouchPhase::Ended,
        3 => TouchPhase::Cancelled,
        _ => return None,
    })
}

pub struct SceneHost {
    host: Host,
    layer: NonNull<c_void>,
    /// Drawable size in pixels and scale in pixels per point, kept while the surface is detached.
    pixels: [u32; 2],
    scale: f64,
    attached: bool,
}

// iOS sets HOME to this application's private data container. Never put mutable saves in the
// signed application bundle or the purgeable cache.
fn data_root() -> Result<PathBuf> {
    Ok(
        PathBuf::from(std::env::var_os("HOME").ok_or("Missing iOS data container")?)
            .join("Library/Application Support/engine"),
    )
}
fn content_dir() -> Result<PathBuf> {
    let executable = std::env::current_exe().map_err(|e| e.to_string())?;
    Ok(executable
        .parent()
        .ok_or("Missing app bundle")?
        .join("EngineContent"))
}

impl SceneHost {
    /// Prepare the host and attach `layer`. A failure is written to `mobile-report.json` like the
    /// winit host's entry.
    ///
    /// # Safety
    /// `layer` must be the host view's live `CAMetalLayer`. The shell keeps it alive until after
    /// the `DidDisconnect` notification, because the host re-creates its surface from it each time
    /// the scene becomes active.
    pub unsafe fn start(
        layer: NonNull<c_void>,
        size_px: [u32; 2],
        scale: f64,
        factory: Option<ApplicationFactory>,
    ) -> Result<Self> {
        let root = data_root()?;
        let result = Self::prepare(root.clone(), layer, size_px, scale, factory);
        if let Err(error) = &result {
            write_error_report(&root, error);
            eprintln!("engine-mobile: {error}");
        }
        result
    }
    fn prepare(
        root: PathBuf,
        layer: NonNull<c_void>,
        pixels: [u32; 2],
        scale: f64,
        factory: Option<ApplicationFactory>,
    ) -> Result<Self> {
        if pixels.contains(&0) || !scale.is_finite() || scale <= 0. {
            return Err("Scene surface needs a positive size and scale".into());
        }
        // `install_application` errors on a second install per thread, and a scene that
        // disconnects and reconnects starts a second host on the same main thread.
        if let Some(factory) = factory
            && !engine_runtime::has_application()
        {
            engine_runtime::install_application(factory)?;
        }
        fs::create_dir_all(&root).map_err(|e| e.to_string())?;
        let prepared = super::mobile::core::prepare(Config::adapter(
            // The host checks key on this runtime name (dup: `ios::Platform::RUNTIME`).
            "ios-native",
            EH_PLATFORM_IOS,
            root,
            ContentSource::Dir(content_dir()?),
            lab::intake_scene(),
        ))?;
        if matches!(prepared, Prepared::LabComplete) {
            return Err("lab headless run ended".into());
        }
        let host = Host::bind(prepared, Callbacks::inert())?;
        let mut scene = Self {
            host,
            layer,
            pixels,
            scale,
            attached: false,
        };
        scene.sync_surface().map_err(|e| format!("{e:?}"))?;
        Ok(scene)
    }

    /// Record a failure: report it and release the devices. The host then ignores every call, as
    /// the winit host's event loop stops after `fail`.
    pub fn fail(&mut self, error: String) {
        self.host.fail(FaultCode::RuntimeError, &error, 0);
    }
    fn check(&mut self, result: super::mobile::core::CoreResult<()>) {
        if let Err(
            super::mobile::core::CoreError::Arg(error)
            | super::mobile::core::CoreError::Fatal(error),
        ) = result
        {
            self.fail(error);
        }
    }
    fn sync_surface(&mut self) -> super::mobile::core::CoreResult<()> {
        if self.pixels.contains(&0) {
            self.attached = false;
            return self.host.detach_surface();
        }
        if self.attached {
            return self.host.resize(self.pixels, self.scale);
        }
        let source = SurfaceSource::Raw {
            kind: EH_SURFACE_CA_METAL_LAYER,
            handle: self.layer.as_ptr() as usize,
        };
        self.host.attach_surface(source, self.pixels, self.scale)?;
        self.attached = true;
        Ok(())
    }

    /// One display-link callback. `timestamp_s` is on the display link's monotonic clock; ticks
    /// use its deltas, so a pause or a backwards step adds no time.
    pub fn frame(&mut self, timestamp_s: f64) {
        if self.host.failure().is_some() || !timestamp_s.is_finite() {
            return;
        }
        let result = self.host.frame(timestamp_s);
        self.check(result);
    }

    /// New drawable size or scale, in pixels and pixels per point.
    pub fn resize(&mut self, size_px: [u32; 2], scale: f64) {
        if self.host.failure().is_some() || !scale.is_finite() || scale <= 0. {
            return;
        }
        self.pixels = size_px;
        self.scale = scale;
        let result = self.sync_surface();
        self.check(result);
    }

    /// One touch change, in view points from the view's top-left corner.
    pub fn touch(&mut self, id: u64, phase: TouchPhase, point: [f64; 2]) {
        if self.host.failure().is_some() {
            return;
        }
        let px = point.map(|v| (v * self.scale) as f32);
        let result = self.host.touch(id, phase, px);
        self.check(result);
    }

    /// The view's safe-area insets in points, in UIKit's order: top, left, bottom, right. UI
    /// painting and touch coordinates follow it from the next frame.
    pub fn safe_area(&mut self, insets: [f64; 4]) {
        if !insets.iter().all(|inset| inset.is_finite()) {
            return;
        }
        let [top, left, bottom, right] = insets.map(|inset| (inset.max(0.) * self.scale).round());
        let clamp = |value: f64, max: u32| value.min(f64::from(max)) as f32;
        // Out-of-range insets keep the previous ones, like the other non-finite input.
        let _ = self.host.insets(
            [
                clamp(left, self.pixels[0]),
                clamp(top, self.pixels[1]),
                clamp(right, self.pixels[0]),
                clamp(bottom, self.pixels[1]),
            ],
            [0.; 4],
        );
    }

    /// UIKit's memory warning. In the background this releases the kept devices.
    pub fn memory_warning(&mut self) {
        if self.host.failure().is_some() {
            return;
        }
        let result = self.host.memory_warning(0);
        self.check(result);
    }

    /// OS state changes. Leaving active freezes time and saves; BACKGROUND releases the surface and
    /// silences the audio, and the devices stay; returning admits the devices before the first tick.
    pub fn lifecycle(&mut self, event: LifecycleEvent) {
        if self.host.failure().is_some() {
            return;
        }
        let result = match event {
            LifecycleEvent::WillResignActive => self.host.lifecycle(OsState::Inactive),
            LifecycleEvent::DidEnterBackground => self.host.lifecycle(OsState::Background),
            LifecycleEvent::WillEnterForeground => self.host.lifecycle(OsState::Inactive),
            LifecycleEvent::DidBecomeActive => self.host.lifecycle(OsState::Active),
            LifecycleEvent::DidDisconnect => self
                .host
                .lifecycle(OsState::Background)
                .and_then(|()| self.host.detach_surface()),
        };
        self.check(result);
    }
}
