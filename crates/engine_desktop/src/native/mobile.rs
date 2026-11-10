//! MobileCore (`docs/mobile-hosts.md`): the module root plus the winit adapter, which maps window
//! events onto `core::Host` and owns no loop, tick, save or render logic of its own.
#[cfg(target_os = "android")]
mod android;
pub(crate) mod core;
mod crash;
mod device_loss;
pub(crate) mod diagnostics;
pub mod ffi;
#[cfg(target_os = "ios")]
mod ios;
#[doc(hidden)]
pub mod jni;
pub(crate) mod lab;
mod lab_profile;
pub(crate) mod lifecycle;
mod pacing;
mod quality;
mod saves;
mod services;
mod share;
mod touch;
mod ui_scale;
mod world_ui;
#[cfg(target_os = "android")]
use android::Platform;
#[cfg(target_os = "ios")]
use ios::Platform;
#[cfg(target_os = "android")]
pub use winit::platform::android::activity::AndroidApp;
#[cfg(any(target_os = "android", target_os = "ios"))]
use {
    self::core::{Config, ContentSource, CoreError, FaultCode, Host, Prepared, SurfaceSource},
    self::lifecycle::OsState,
    crate::native_ui::TouchPhase,
    std::{
        fs,
        sync::Arc,
        time::{Duration, Instant},
    },
    winit::{
        application::ApplicationHandler,
        event::{TouchPhase as DeviceTouch, WindowEvent},
        event_loop::{ActiveEventLoop, ControlFlow},
        window::{Window, WindowId},
    },
};

/// Android Back arrives as `BrowserBack`; only a fresh press counts (releases and key repeats do
/// nothing).
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
fn is_back_press(
    key: &winit::keyboard::Key,
    state: winit::event::ElementState,
    repeat: bool,
) -> bool {
    matches!(
        key,
        winit::keyboard::Key::Named(winit::keyboard::NamedKey::BrowserBack)
    ) && state == winit::event::ElementState::Pressed
        && !repeat
}

/// Android supplies the activity; UIKit enters from the executable's main thread.
#[cfg(target_os = "android")]
pub fn android_entry(app: AndroidApp, factory: Option<engine_runtime::ApplicationFactory>) {
    entry(Platform { app }, factory);
}
#[cfg(target_os = "ios")]
pub fn ios_entry(factory: Option<engine_runtime::ApplicationFactory>) {
    entry(Platform, factory);
}
#[cfg(any(target_os = "android", target_os = "ios"))]
fn entry(platform: Platform, factory: Option<engine_runtime::ApplicationFactory>) {
    let diagnostic_root = platform.root().ok();
    let result = (|| -> Result<Option<bool>, String> {
        if let Some(factory) = factory {
            engine_runtime::install_application(factory)?;
        }
        let root = platform.root()?;
        fs::create_dir_all(&root).map_err(|e| e.to_string())?;
        let root = fs::canonicalize(root).map_err(|e| e.to_string())?;
        let package = platform.package(&root)?;
        let prepared = core::prepare(Config::adapter(
            Platform::RUNTIME,
            if cfg!(target_os = "android") {
                ffi::EH_PLATFORM_ANDROID
            } else {
                ffi::EH_PLATFORM_IOS
            },
            root,
            ContentSource::Package(Box::new(package)),
            lab::intake(&platform),
        ))?;
        if matches!(prepared, Prepared::LabComplete) {
            return Ok(None);
        }
        let mut host = Host::bind(prepared, ffi::Callbacks::inert())?;
        // BETA-E2: the dev route takes F4 START_NEW itself (a deviation from F4's "explicit
        // player decision" and F1's recovery screen, approved by the developer on the PR).
        if let Some(reason) = host.recovery_reason().map(str::to_owned) {
            let backup = host.start_new().map_err(|e| match e {
                CoreError::Arg(m) | CoreError::Fatal(m) => format!("START_NEW failed: {m}"),
            })?;
            eprintln!(
                "engine-mobile: restore_failed ({reason}); dev route took START_NEW, slots moved to saves/{backup}"
            );
        }
        let event_loop = platform.event_loop()?;
        let mut player = MobilePlayer {
            platform,
            host,
            window: None,
            retained_window: None,
            attached: false,
            start: Instant::now(),
        };
        // A fault has already written the full report; the loop just ends. A panic out of the
        // loop is faulted here, and `fail` writes the full report, so it never goes via `result`.
        let ran = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            event_loop.run_app(&mut player)
        }));
        match ran {
            Ok(ended) => {
                ended.map_err(|e| e.to_string())?;
                Ok(Some(player.host.failure().is_some()))
            }
            Err(payload) => {
                let message = ffi::panic_message(payload.as_ref());
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    player.host.fail(FaultCode::Panic, &message, 0)
                }));
                Ok(Some(true))
            }
        }
    })();
    let failed = match &result {
        Err(error) => {
            if let Some(root) = diagnostic_root {
                diagnostics::write_error_report(&root, error);
            }
            eprintln!("engine-mobile: {error}");
            true
        }
        Ok(failed) => failed.unwrap_or(false),
    };
    // Android keeps the process after `android_main` returns, and a later launch would hit
    // `RecreationAttempt`: every path out except a completed lab run exits, 1 on an error, a
    // fault or a panic.
    #[cfg(target_os = "android")]
    if !matches!(result, Ok(None)) {
        std::process::exit(i32::from(failed));
    }
    #[cfg(not(target_os = "android"))]
    let _ = failed;
}
#[cfg(any(target_os = "android", target_os = "ios"))]
struct MobilePlayer {
    platform: Platform,
    host: Host,
    window: Option<Arc<Window>>,
    /// UIKit keeps its key window across resign-active; Android re-creates it.
    retained_window: Option<Arc<Window>>,
    attached: bool,
    start: Instant,
}
#[cfg(any(target_os = "android", target_os = "ios"))]
impl MobilePlayer {
    /// A core error here is unrecoverable: fault the host and stop the loop.
    fn check<T>(&mut self, event_loop: &ActiveEventLoop, result: core::CoreResult<T>) {
        if let Err(CoreError::Arg(message) | CoreError::Fatal(message)) = result {
            self.host.fail(FaultCode::RuntimeError, &message, 0);
        }
        if self.host.failure().is_some() {
            event_loop.exit();
        }
    }
    /// Attach, resize or detach the surface to follow the window (A8, L5). An empty window is a
    /// detach: the host re-attaches when pixels come back.
    fn sync_surface(&mut self) -> core::CoreResult<()> {
        let Some(window) = self.window.clone() else {
            return Ok(());
        };
        let pixels = Platform::pixels(&window);
        if pixels.width == 0 || pixels.height == 0 {
            self.attached = false;
            return self.host.detach_surface();
        }
        let size = [pixels.width, pixels.height];
        let scale = window.scale_factor();
        if self.attached {
            return self.host.resize(size, scale);
        }
        let target = window.clone();
        let source = SurfaceSource::Target(Arc::new(move || target.clone().into()));
        self.host.attach_surface(source, size, scale)?;
        self.attached = true;
        Ok(())
    }
    /// The platform's safe-area rectangle, as the host's insets.
    fn sync_insets(&mut self) -> core::CoreResult<()> {
        match self.window.clone() {
            Some(window) => self
                .host
                .set_content_rect(self.platform.content_rect(&window)),
            None => Ok(()),
        }
    }
    fn suspend(&mut self) -> core::CoreResult<()> {
        // Release the devices before returning Android's suspension callback; UIKit's window is
        // retained and reused when becoming active again. Nothing catches up on background time.
        self.host.lifecycle(OsState::Background)?;
        self.host.detach_surface()?;
        self.attached = false;
        let window = self.window.take();
        if Platform::RETAIN_WINDOW {
            self.retained_window = window;
        }
        Ok(())
    }
}
#[cfg(any(target_os = "android", target_os = "ios"))]
impl ApplicationHandler for MobilePlayer {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        let result = (|| {
            if self.window.is_none() {
                self.window = Some(match self.retained_window.take() {
                    Some(window) => window,
                    None => Arc::new(
                        event_loop
                            .create_window(
                                Window::default_attributes()
                                    .with_title(&self.host.package().config.app_name),
                            )
                            .map_err(|e| core::CoreError::Fatal(e.to_string()))?,
                    ),
                });
            }
            self.sync_surface()?;
            self.sync_insets()?;
            // UIKit has no separate focus event: becoming active is focus.
            if cfg!(target_os = "ios") && self.attached {
                self.host.lifecycle(OsState::Active)?;
            }
            Ok(())
        })();
        self.check(event_loop, result);
    }
    fn suspended(&mut self, event_loop: &ActiveEventLoop) {
        let result = self.suspend();
        self.check(event_loop, result);
    }
    fn window_event(&mut self, event_loop: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        let result = (|| -> core::CoreResult<()> {
            match event {
                WindowEvent::CloseRequested => {
                    self.suspend()?;
                    event_loop.exit();
                }
                WindowEvent::Focused(focus) => self.host.lifecycle(if focus {
                    OsState::Active
                } else {
                    OsState::Inactive
                })?,
                WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } => {
                    self.sync_surface()?;
                    self.sync_insets()?;
                }
                WindowEvent::Touch(touch) => {
                    let phase = match touch.phase {
                        DeviceTouch::Started => TouchPhase::Started,
                        DeviceTouch::Moved => TouchPhase::Moved,
                        DeviceTouch::Ended => TouchPhase::Ended,
                        DeviceTouch::Cancelled => TouchPhase::Cancelled,
                    };
                    self.host.touch(
                        touch.id,
                        phase,
                        [touch.location.x as f32, touch.location.y as f32],
                    )?;
                }
                #[cfg(target_os = "android")]
                WindowEvent::KeyboardInput { event, .. } => {
                    // U4: Escape to NativeUi first; unconsumed, the task goes home, never finish.
                    if is_back_press(&event.logical_key, event.state, event.repeat)
                        && !self.host.back()?
                    {
                        self.platform.move_task_to_back();
                    }
                }
                WindowEvent::RedrawRequested => {
                    self.sync_insets()?;
                    self.host.frame(self.start.elapsed().as_secs_f64())?;
                }
                _ => {}
            }
            Ok(())
        })();
        self.check(event_loop, result);
    }
    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        match &self.window {
            Some(window) if self.host.has_devices() => {
                window.request_redraw();
                event_loop.set_control_flow(ControlFlow::WaitUntil(
                    Instant::now() + Duration::from_millis(16),
                ));
            }
            _ => event_loop.set_control_flow(ControlFlow::Wait),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::is_back_press;
    use winit::{
        event::ElementState::{Pressed, Released},
        keyboard::{Key, NamedKey},
    };

    #[test]
    fn back_press_maps_to_back() {
        assert!(is_back_press(
            &Key::Named(NamedKey::BrowserBack),
            Pressed,
            false
        ));
    }

    #[test]
    fn back_release_repeat_and_other_keys_ignored() {
        assert!(!is_back_press(
            &Key::Named(NamedKey::BrowserBack),
            Released,
            false
        ));
        assert!(!is_back_press(
            &Key::Named(NamedKey::BrowserBack),
            Pressed,
            true
        ));
        assert!(!is_back_press(
            &Key::Named(NamedKey::Escape),
            Pressed,
            false
        ));
        assert!(!is_back_press(
            &Key::Named(NamedKey::GoBack),
            Pressed,
            false
        ));
        assert!(!is_back_press(&Key::Character("b".into()), Pressed, false));
    }
}
