//! C ABI between the Swift UIScene shell (`hosts/ios-scene-seed`, header
//! `engine_scene.h`) and `engine_desktop::native::mobile_scene::SceneHost`.
//!
//! Every call comes from the shell's main thread and returns quickly. A panic never
//! crosses the boundary: it fails the host, which reports it in `mobile-report.json`
//! and ignores later calls. Invalid enum codes are ignored. A game binds its
//! `game::application` factory by invoking [`export_scene_entry!`] in a wrapper crate
//! that depends on this one with the `bind-factory` feature.

#[cfg(target_os = "ios")]
mod ios {
    use engine_desktop::native::mobile_scene::{LifecycleEvent, SceneHost, touch_phase_from_code};
    use engine_runtime::ApplicationFactory;
    use std::{
        ffi::c_void,
        panic::{AssertUnwindSafe, catch_unwind},
        ptr::{self, NonNull},
    };

    /// Start the host on `layer` with `factory` (`None` selects the built-in builder).
    /// Returns null after writing the failure to `mobile-report.json`.
    ///
    /// # Safety
    /// `layer` must be null or the view's live `CAMetalLayer`; see [`SceneHost::start`].
    pub unsafe fn start_with(
        factory: Option<ApplicationFactory>,
        layer: *mut c_void,
        width_px: u32,
        height_px: u32,
        scale: f64,
    ) -> *mut c_void {
        catch_unwind(AssertUnwindSafe(|| {
            let Some(layer) = NonNull::new(layer) else {
                return ptr::null_mut();
            };
            // SAFETY: forwarded from this function's contract.
            match unsafe { SceneHost::start(layer, [width_px, height_px], scale, factory) } {
                Ok(host) => Box::into_raw(Box::new(host)).cast(),
                // `start` has already reported and logged the error.
                Err(_) => ptr::null_mut(),
            }
        }))
        .unwrap_or(ptr::null_mut())
    }

    /// Run `call` on the host behind `host`, if any; a panic fails the host.
    ///
    /// # Safety
    /// `host` is null or a pointer from `start_with` that has not been disconnected.
    unsafe fn with_host(host: *mut c_void, call: impl FnOnce(&mut SceneHost)) {
        // SAFETY: forwarded from this function's contract; calls arrive on one thread.
        let Some(host) = (unsafe { host.cast::<SceneHost>().as_mut() }) else {
            return;
        };
        if catch_unwind(AssertUnwindSafe(|| call(&mut *host))).is_err() {
            let _ = catch_unwind(AssertUnwindSafe(|| {
                host.fail("engine_scene call panicked".into())
            }));
        }
    }

    /// Start the host with the built-in application builder.
    ///
    /// # Safety
    /// `ca_metal_layer` must be the view's live `CAMetalLayer`, kept alive until after
    /// `engine_scene_lifecycle(host, 4)`.
    #[cfg(not(feature = "bind-factory"))]
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn engine_scene_start(
        ca_metal_layer: *mut c_void,
        width_px: u32,
        height_px: u32,
        scale: f64,
    ) -> *mut c_void {
        // SAFETY: forwarded from this function's contract.
        unsafe { start_with(None, ca_metal_layer, width_px, height_px, scale) }
    }

    /// One display-link callback; `timestamp_s` is the link's monotonic time in seconds.
    ///
    /// # Safety
    /// `host` is null or a live pointer from `engine_scene_start`.
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn engine_scene_frame(host: *mut c_void, timestamp_s: f64) {
        // SAFETY: forwarded from this function's contract.
        unsafe { with_host(host, |host| host.frame(timestamp_s)) }
    }

    /// New drawable size in pixels and scale in pixels per point.
    ///
    /// # Safety
    /// `host` is null or a live pointer from `engine_scene_start`.
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn engine_scene_resize(
        host: *mut c_void,
        width_px: u32,
        height_px: u32,
        scale: f64,
    ) {
        // SAFETY: forwarded from this function's contract.
        unsafe { with_host(host, |host| host.resize([width_px, height_px], scale)) }
    }

    /// One touch change at view point (`x_pt`, `y_pt`). `phase`: 0 began, 1 moved,
    /// 2 ended, 3 cancelled.
    ///
    /// # Safety
    /// `host` is null or a live pointer from `engine_scene_start`.
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn engine_scene_touch(
        host: *mut c_void,
        id: u64,
        phase: u32,
        x_pt: f64,
        y_pt: f64,
    ) {
        let Some(phase) = touch_phase_from_code(phase) else {
            return;
        };
        // SAFETY: forwarded from this function's contract.
        unsafe { with_host(host, |host| host.touch(id, phase, [x_pt, y_pt])) }
    }

    /// The view's safe-area insets in points.
    ///
    /// # Safety
    /// `host` is null or a live pointer from `engine_scene_start`.
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn engine_scene_safe_area(
        host: *mut c_void,
        top: f64,
        left: f64,
        bottom: f64,
        right: f64,
    ) {
        // SAFETY: forwarded from this function's contract.
        unsafe { with_host(host, |host| host.safe_area([top, left, bottom, right])) }
    }

    /// UIKit's memory warning. In the background the host releases its devices.
    ///
    /// # Safety
    /// `host` is null or a live pointer from `engine_scene_start`.
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn engine_scene_memory_warning(host: *mut c_void) {
        // SAFETY: forwarded from this function's contract.
        unsafe { with_host(host, SceneHost::memory_warning) }
    }

    /// A UIScene lifecycle event: 0 will_resign_active, 1 did_enter_background,
    /// 2 will_enter_foreground, 3 did_become_active, 4 did_disconnect. Event 4 saves
    /// and frees the host; the pointer is invalid after the call.
    ///
    /// # Safety
    /// `host` is null or a live pointer from `engine_scene_start`.
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn engine_scene_lifecycle(host: *mut c_void, event: u32) {
        let Some(event) = LifecycleEvent::from_code(event) else {
            return;
        };
        // SAFETY: forwarded from this function's contract.
        unsafe { with_host(host, |host| host.lifecycle(event)) };
        if event == LifecycleEvent::DidDisconnect && !host.is_null() {
            // SAFETY: the shell drops its pointer after the disconnect notification.
            let host = unsafe { Box::from_raw(host.cast::<SceneHost>()) };
            let _ = catch_unwind(AssertUnwindSafe(|| drop(host)));
        }
    }
}
#[cfg(target_os = "ios")]
pub use ios::*;

/// Export `engine_scene_start` bound to a game's application factory, for a wrapper
/// crate that depends on `engine_ios_scene` with the `bind-factory` feature:
/// `engine_ios_scene::export_scene_entry!(game::application);`
#[macro_export]
macro_rules! export_scene_entry {
    ($factory:expr) => {
        /// Start the host with this game's application factory.
        ///
        /// # Safety
        /// `ca_metal_layer` must be the view's live `CAMetalLayer`, kept alive until
        /// after `engine_scene_lifecycle(host, 4)`.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn engine_scene_start(
            ca_metal_layer: *mut ::core::ffi::c_void,
            width_px: u32,
            height_px: u32,
            scale: f64,
        ) -> *mut ::core::ffi::c_void {
            // SAFETY: forwarded from this function's contract.
            unsafe {
                $crate::start_with(Some($factory), ca_metal_layer, width_px, height_px, scale)
            }
        }
    };
}
