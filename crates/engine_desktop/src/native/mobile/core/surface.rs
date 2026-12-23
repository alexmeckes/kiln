//! Surface attachment, resizing, safe-area insets, and platform wgpu surface creation (A8, L5).
use super::*;

impl Host {
    pub(super) fn content_rect(&self) -> [i32; 4] {
        mobile_viewport::rect_minus_insets(
            self.surface.size_px[0] as i32,
            self.surface.size_px[1] as i32,
            self.safe_px.map(|v| v.round() as i32),
        )
    }

    /// A8: `size_px` is 1..=16,384 per side and `scale` in (0, 8].
    pub fn attach_surface(
        &mut self,
        source: SurfaceSource,
        size_px: [u32; 2],
        scale: f64,
    ) -> CoreResult<()> {
        if self.surface.source.is_some() {
            return arg("surface is already attached");
        }
        check_platform_surface(self.platform, &source)?;
        check_surface(&source, size_px, scale)?;
        let previous = std::mem::replace(
            &mut self.surface,
            Surface {
                source: Some(source),
                size_px,
                scale,
            },
        );
        let was_presented = std::mem::replace(&mut self.presented, false);
        self.diag.lab.lifecycle(LabEvent::SurfaceRestored);
        // L5: devices kept through an OBSCURED detach get the new surface size.
        if self.devices.is_some()
            && let Err(error) = self.resize_devices()
        {
            self.surface = previous;
            self.presented = was_presented;
            return Err(error);
        }
        let transition = self
            .lifecycle
            .transition(self.lifecycle.os(), self.overlay_open(), true);
        match self.run_transition(transition) {
            Ok(()) => {}
            // A5: an argument error leaves the handle as it was.
            Err(error @ CoreError::Arg(_)) => {
                self.surface = previous;
                self.presented = was_presented;
                return Err(error);
            }
            Err(error) => return Err(error),
        }
        self.update_callbacks();
        Ok(())
    }

    /// New drawable size or scale; resets touches and the UI capture.
    pub fn resize(&mut self, size_px: [u32; 2], scale: f64) -> CoreResult<()> {
        let Some(source) = self.surface.source.clone() else {
            return arg("no surface is attached");
        };
        check_surface(&source, size_px, scale)?;
        self.surface.size_px = size_px;
        self.surface.scale = scale;
        self.resize_devices()?;
        self.diag.lab.lifecycle(LabEvent::SurfaceRestored);
        Ok(())
    }

    /// Apply `self.surface` to the live renderer; resets touches and the UI capture.
    fn resize_devices(&mut self) -> CoreResult<()> {
        self.reset_clock();
        self.touch_ids.clear();
        if let Some(devices) = self.devices.as_mut() {
            touch::cancel_all(devices);
            let [width, height] = self.diag.lab.surface_size(self.surface.size_px);
            devices.renderer.resize(width, height)?;
            let logical = logical_size(self.surface.size_px, self.surface.scale);
            devices
                .renderer
                .set_logical_size([logical[0] as f32, logical[1] as f32])?;
        }
        Ok(())
    }

    /// `[left, top, right, bottom]` in surface pixels: finite, at least 0 and at most the surface
    /// dimension (16,384 before a surface exists).
    pub fn insets(&mut self, safe: [f32; 4], gesture: [f32; 4]) -> CoreResult<()> {
        let bound = if self.surface.source.is_some() {
            [self.surface.size_px[0], self.surface.size_px[1]]
        } else {
            [16_384; 2]
        };
        for set in [&safe, &gesture] {
            for (value, limit) in set.iter().zip([bound[0], bound[1], bound[0], bound[1]]) {
                if !value.is_finite() || *value < 0. || *value > limit as f32 {
                    return arg("insets must be finite, at least 0 and within the surface");
                }
            }
        }
        self.safe_px = safe;
        self.gesture_px = gesture;
        Ok(())
    }

    /// The safe area as a window-relative pixel rectangle `[left, top, right, bottom]` (the winit
    /// adapters' shape), clamped to the surface and passed on as insets.
    #[cfg_attr(not(any(target_os = "android", target_os = "ios")), allow(dead_code))]
    pub fn set_content_rect(&mut self, rect: [i32; 4]) -> CoreResult<()> {
        if self.surface.source.is_none() {
            return Ok(());
        }
        let [w, h] = self.surface.size_px;
        let clamp = |value: i32, max: u32| value.clamp(0, max as i32) as f32;
        let safe = [
            clamp(rect[0], w),
            clamp(rect[1], h),
            clamp(w as i32 - rect[2], w),
            clamp(h as i32 - rect[3], h),
        ];
        if safe == self.safe_px {
            return Ok(());
        }
        self.insets(safe, self.gesture_px)
    }

    /// L5: returns after the GPU released the surface. In OBSCURED only the wgpu surface goes and
    /// the device stays. A headless renderer has no wgpu surface, so it stays whole; a raw
    /// surface cannot be released alone (`SceneRenderer` has no such API, EI filed for the PX
    /// lane), so it takes the devices with it.
    pub fn detach_surface(&mut self) -> CoreResult<()> {
        if self.surface.source.is_none() {
            return Ok(());
        }
        let keep = self.lifecycle.effective() == Effective::Obscured
            && matches!(self.surface.source, Some(SurfaceSource::Headless));
        if !keep {
            self.release_devices();
        }
        self.surface.source = None;
        self.presented = false;
        self.touch_ids.clear();
        self.diag.lab.lifecycle(LabEvent::SurfaceLost);
        let transition = self
            .lifecycle
            .transition(self.lifecycle.os(), self.overlay_open(), false);
        self.run_transition(transition)?;
        self.update_callbacks();
        Ok(())
    }
}

/// A8: IOS takes `EH_SURFACE_CA_METAL_LAYER`, ANDROID takes `EH_SURFACE_ANDROID_WINDOW`, and
/// `EH_SURFACE_HEADLESS` is the DESKTOP embed driver only. A window the adapter owns fits any
/// platform.
fn check_platform_surface(platform: u32, source: &SurfaceSource) -> CoreResult<()> {
    match (source, platform) {
        (SurfaceSource::Target(_), _) => Ok(()),
        (SurfaceSource::Raw { kind, .. }, EH_PLATFORM_IOS)
            if *kind == EH_SURFACE_CA_METAL_LAYER =>
        {
            Ok(())
        }
        (SurfaceSource::Raw { kind, .. }, EH_PLATFORM_ANDROID)
            if *kind == EH_SURFACE_ANDROID_WINDOW =>
        {
            Ok(())
        }
        (SurfaceSource::Headless, EH_PLATFORM_DESKTOP) => Ok(()),
        (SurfaceSource::Headless, _) => arg("EH_SURFACE_HEADLESS is the desktop embed driver only"),
        (SurfaceSource::Raw { .. }, EH_PLATFORM_IOS) => {
            arg("this platform takes EH_SURFACE_CA_METAL_LAYER")
        }
        (SurfaceSource::Raw { .. }, EH_PLATFORM_ANDROID) => {
            arg("this platform takes EH_SURFACE_ANDROID_WINDOW")
        }
        (SurfaceSource::Raw { .. }, _) => arg("this platform has only EH_SURFACE_HEADLESS"),
    }
}

/// Enforces A8 surface bounds, plus the 2,048 px offscreen surface cap.
fn check_surface(source: &SurfaceSource, size_px: [u32; 2], scale: f64) -> CoreResult<()> {
    if size_px.iter().any(|v| !(1..=16_384).contains(v)) {
        return arg("surface size must be 1..=16384 pixels per side");
    }
    if !scale.is_finite() || scale <= 0. || scale > 8. {
        return arg("scale must satisfy 0 < scale <= 8");
    }
    if matches!(source, SurfaceSource::Headless)
        && (size_px.iter().any(|v| *v > 2048)
            || u64::from(size_px[0]) * u64::from(size_px[1]) > 4_194_304)
    {
        return arg("a headless surface allows at most 2048 pixels per side");
    }
    Ok(())
}

pub(super) fn create_surface(
    instance: &wgpu::Instance,
    source: &SurfaceSource,
) -> CoreResult<wgpu::Surface<'static>> {
    match source {
        SurfaceSource::Target(make) => instance
            .create_surface(make())
            .map_err(|e| CoreError::Fatal(e.to_string())),
        SurfaceSource::Raw { kind, handle } => raw_surface(instance, *kind, *handle as *mut c_void),
        SurfaceSource::Headless => arg("a headless surface has no wgpu surface"),
    }
}

#[cfg(target_vendor = "apple")]
fn raw_surface(
    instance: &wgpu::Instance,
    kind: u32,
    handle: *mut c_void,
) -> CoreResult<wgpu::Surface<'static>> {
    if kind != super::super::ffi::EH_SURFACE_CA_METAL_LAYER {
        return arg("this platform takes EH_SURFACE_CA_METAL_LAYER");
    }
    // SAFETY: A8: the shell keeps the CAMetalLayer alive until `engine_host_detach_surface`.
    unsafe { instance.create_surface_unsafe(wgpu::SurfaceTargetUnsafe::CoreAnimationLayer(handle)) }
        .map_err(|e| CoreError::Fatal(e.to_string()))
}
#[cfg(target_os = "android")]
fn raw_surface(
    instance: &wgpu::Instance,
    kind: u32,
    handle: *mut c_void,
) -> CoreResult<wgpu::Surface<'static>> {
    use wgpu::rwh::{
        AndroidDisplayHandle, AndroidNdkWindowHandle, RawDisplayHandle, RawWindowHandle,
    };
    if kind != super::super::ffi::EH_SURFACE_ANDROID_WINDOW {
        return arg("this platform takes EH_SURFACE_ANDROID_WINDOW");
    }
    let window = std::ptr::NonNull::new(handle).ok_or("surface handle is required")?;
    // SAFETY: A8: the caller holds a reference on the ANativeWindow until detach returns.
    unsafe {
        instance.create_surface_unsafe(wgpu::SurfaceTargetUnsafe::RawHandle {
            raw_display_handle: Some(RawDisplayHandle::Android(AndroidDisplayHandle::new())),
            raw_window_handle: RawWindowHandle::AndroidNdk(AndroidNdkWindowHandle::new(window)),
        })
    }
    .map_err(|e| CoreError::Fatal(e.to_string()))
}
#[cfg(not(any(target_vendor = "apple", target_os = "android")))]
fn raw_surface(_: &wgpu::Instance, _: u32, _: *mut c_void) -> CoreResult<wgpu::Surface<'static>> {
    arg("this platform has only EH_SURFACE_HEADLESS")
}
