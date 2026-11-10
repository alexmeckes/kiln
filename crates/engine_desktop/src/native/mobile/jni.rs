//! The Android JNI layer (MH-04a, `docs/mobile-hosts.md` J1-J6).
//!
//! `engine_host_exports!` ends with `__engine_host_jni!`, which emits `JNI_OnLoad` in the wrapper
//! crate. `JNI_OnLoad` registers the natives of `engine.host.EngineNative` with `RegisterNatives`
//! (J1: no `Java_...` symbol names). Each native forwards to the `ffi` function of the same name
//! with the wrapper's factory, so the C ABI and the Kotlin binding share one implementation.
//!
//! * J3: the `EngineCallbacks` object is held as a global reference and its method ids are cached;
//!   `wake` attaches the calling Rust worker to the VM.
//! * J4: the first `prepare` hands the `JavaVM` and a global reference to the application
//!   `Context` to `ndk_context` (the cpal/AAudio backend needs it).
//! * J5: the Java `AssetManager` stays referenced for the host's lifetime, so the
//!   `AAssetManager*` in `EhConfig.android_assets` stays valid.
//! * J6: `attachSurface` takes one `ANativeWindow` reference; `detachSurface` releases it after
//!   `engine_host_detach_surface` returned.

/// `JNI_OnLoad` of the wrapper library. The pointers are the raw `JavaVM*` and the reserved
/// argument; the return value is the JNI version, or -1 on failure.
#[doc(hidden)]
#[macro_export]
macro_rules! __engine_host_jni {
    ($factory:expr) => {
        #[cfg(target_os = "android")]
        #[unsafe(no_mangle)]
        pub extern "system" fn JNI_OnLoad(
            vm: *mut ::core::ffi::c_void,
            _reserved: *mut ::core::ffi::c_void,
        ) -> i32 {
            $crate::native::mobile::jni::on_load(vm, $factory)
        }
    };
}

#[cfg(target_os = "android")]
pub use android::on_load;

#[cfg(target_os = "android")]
mod android {
    use super::super::ffi::{
        self, EH_ERR, EH_OK, EH_PLATFORM_ANDROID, EH_SURFACE_ANDROID_WINDOW, EhCallbacks,
        EhClockSample, EhConfig, EhEnvironment, EngineHost,
    };
    use ::jni::{
        Env, EnvUnowned, JavaVM, NativeMethod,
        errors::ThrowRuntimeExAndDefault,
        jni_sig, jni_str,
        objects::{
            JBooleanArray, JByteArray, JClass, JFloatArray, JLongArray, JMethodID, JObject,
            JObjectArray, JString, JValue,
        },
        refs::Global,
        signature::{Primitive, ReturnType},
        sys::{jint, jlong},
    };
    use engine_runtime::ApplicationFactory;
    use std::{
        ffi::{CStr, CString, c_char, c_void},
        panic::{AssertUnwindSafe, catch_unwind},
        ptr,
        sync::{
            Mutex, Once, OnceLock,
            atomic::{AtomicPtr, Ordering},
        },
    };

    /// `JNI_VERSION_1_6`.
    const JNI_VERSION: i32 = 0x0001_0006;
    const JNI_ERR: i32 = -1;

    type JniResult<T> = ::jni::errors::Result<T>;

    static FACTORY: OnceLock<Option<ApplicationFactory>> = OnceLock::new();
    static CONTEXT_INIT: Once = Once::new();
    /// J6: the one `ANativeWindow` reference between attach and detach.
    static WINDOW: AtomicPtr<c_void> = AtomicPtr::new(ptr::null_mut());
    /// The bridge of the live host (its address is `EhCallbacks.user`).
    static LIVE_BRIDGE: Mutex<usize> = Mutex::new(0);

    /// J3 and J5: the Java objects a host needs while it lives.
    struct Bridge {
        callbacks: Global<JObject<'static>>,
        /// J5: keeps the `AAssetManager*` valid.
        _assets: Global<JObject<'static>>,
        log: JMethodID,
        fault: JMethodID,
        host_state: JMethodID,
        set_frame_rate: JMethodID,
        service_request: JMethodID,
        read_clock: JMethodID,
        wake: JMethodID,
    }

    impl Bridge {
        /// Calls one callback method on the attached thread; a Java exception is cleared.
        fn invoke(
            &self,
            method: JMethodID,
            ret: ReturnType,
            build: impl for<'l> FnOnce(&mut Env<'l>) -> JniResult<Vec<::jni::sys::jvalue>>,
            keep: impl for<'l> FnOnce(&mut Env<'l>, ::jni::JValueOwned<'l>) -> JniResult<()>,
        ) {
            let Ok(vm) = JavaVM::singleton() else { return };
            let outcome = vm.attach_current_thread(|env| -> JniResult<()> {
                let args = build(env)?;
                // SAFETY: the method id was looked up on this object's class with the signature
                // the arguments and return type below follow.
                let value =
                    unsafe { env.call_method_unchecked(&self.callbacks, method, ret, &args)? };
                keep(env, value)
            });
            if outcome.is_err() {
                // attach_current_thread already cleared the pending exception.
            }
        }
    }

    // ---- callbacks (C1-C8) ------------------------------------------------------------------

    unsafe fn bridge<'a>(user: *mut c_void) -> &'a Bridge {
        // SAFETY: `user` is the address `prepare` published; it lives until `destroy` returned
        // (workers that call `wake` are joined inside `engine_host_destroy`).
        unsafe { &*user.cast::<Bridge>() }
    }

    unsafe fn text(pointer: *const c_char) -> String {
        if pointer.is_null() {
            return String::new();
        }
        // SAFETY: callbacks pass NUL-terminated strings.
        unsafe { CStr::from_ptr(pointer) }
            .to_string_lossy()
            .into_owned()
    }

    unsafe extern "C" fn cb_log(user: *mut c_void, level: u32, message: *const c_char) {
        let _ = catch_unwind(AssertUnwindSafe(|| {
            // SAFETY: see `bridge` and `text`.
            let (bridge, message) = unsafe { (bridge(user), text(message)) };
            bridge.invoke(
                bridge.log,
                ReturnType::Primitive(Primitive::Void),
                |env| {
                    let message = env.new_string(&message)?;
                    Ok(vec![
                        JValue::Int(level as jint).as_jni(),
                        JValue::Object(&message).as_jni(),
                    ])
                },
                |_, _| Ok(()),
            );
        }));
    }

    unsafe extern "C" fn cb_fault(
        user: *mut c_void,
        code: *const c_char,
        message: *const c_char,
        options: u32,
    ) {
        let _ = catch_unwind(AssertUnwindSafe(|| {
            // SAFETY: see `bridge` and `text`.
            let (bridge, code, message) = unsafe { (bridge(user), text(code), text(message)) };
            bridge.invoke(
                bridge.fault,
                ReturnType::Primitive(Primitive::Void),
                |env| {
                    let code = env.new_string(&code)?;
                    let message = env.new_string(&message)?;
                    Ok(vec![
                        JValue::Object(&code).as_jni(),
                        JValue::Object(&message).as_jni(),
                        JValue::Int(options as jint).as_jni(),
                    ])
                },
                |_, _| Ok(()),
            );
        }));
    }

    unsafe extern "C" fn cb_host_state(user: *mut c_void, flags: u32) {
        let _ = catch_unwind(AssertUnwindSafe(|| {
            // SAFETY: see `bridge`.
            let bridge = unsafe { bridge(user) };
            bridge.invoke(
                bridge.host_state,
                ReturnType::Primitive(Primitive::Void),
                |_| Ok(vec![JValue::Int(flags as jint).as_jni()]),
                |_, _| Ok(()),
            );
        }));
    }

    unsafe extern "C" fn cb_set_frame_rate(user: *mut c_void, min: f32, max: f32, preferred: f32) {
        let _ = catch_unwind(AssertUnwindSafe(|| {
            // SAFETY: see `bridge`.
            let bridge = unsafe { bridge(user) };
            bridge.invoke(
                bridge.set_frame_rate,
                ReturnType::Primitive(Primitive::Void),
                |_| {
                    Ok(vec![
                        JValue::Float(min).as_jni(),
                        JValue::Float(max).as_jni(),
                        JValue::Float(preferred).as_jni(),
                    ])
                },
                |_, _| Ok(()),
            );
        }));
    }

    unsafe extern "C" fn cb_service_request(
        user: *mut c_void,
        service: *const c_char,
        json: *const u8,
        len: usize,
    ) {
        let _ = catch_unwind(AssertUnwindSafe(|| {
            // SAFETY: see `bridge` and `text`; the buffer is valid for the call (C5).
            let (bridge, service, bytes) = unsafe {
                (
                    bridge(user),
                    text(service),
                    if json.is_null() {
                        &[][..]
                    } else {
                        std::slice::from_raw_parts(json, len)
                    },
                )
            };
            bridge.invoke(
                bridge.service_request,
                ReturnType::Primitive(Primitive::Void),
                |env| {
                    let service = env.new_string(&service)?;
                    let json = env.byte_array_from_slice(bytes)?;
                    Ok(vec![
                        JValue::Object(&service).as_jni(),
                        JValue::Object(&json).as_jni(),
                    ])
                },
                |_, _| Ok(()),
            );
        }));
    }

    /// C6, B6: `[utcMs, monotonicMs, utcOffsetMin]` and the boot id from Kotlin.
    unsafe extern "C" fn cb_read_clock(user: *mut c_void, out: *mut EhClockSample) -> bool {
        catch_unwind(AssertUnwindSafe(|| {
            // SAFETY: see `bridge`; `out` is writable (C6).
            let (bridge, out) = unsafe { (bridge(user), &mut *out) };
            let Ok(vm) = JavaVM::singleton() else {
                return false;
            };
            vm.attach_current_thread(|env| -> JniResult<bool> {
                let values = JLongArray::new(env, 3)?;
                let boot = {
                    // SAFETY: `readClock([J)Ljava/lang/String;` with one array argument.
                    let value = unsafe {
                        env.call_method_unchecked(
                            &bridge.callbacks,
                            bridge.read_clock,
                            ReturnType::Object,
                            &[JValue::Object(&values).as_jni()],
                        )?
                    };
                    value.l()?
                };
                if boot.as_raw().is_null() {
                    return Ok(false);
                }
                let boot = env.cast_local::<JString>(boot)?.try_to_string(env)?;
                let mut sample = [0_i64; 3];
                values.get_region(env, 0, &mut sample)?;
                out.utc_ms = sample[0];
                out.monotonic_ms = sample[1].max(0) as u64;
                out.utc_offset_min = sample[2] as i32;
                out.reserved = 0;
                out.boot_id = [0; 64];
                let mut end = boot.len().min(63);
                while !boot.is_char_boundary(end) {
                    end -= 1;
                }
                for (slot, byte) in out.boot_id.iter_mut().zip(boot.as_bytes()[..end].iter()) {
                    *slot = *byte as c_char;
                }
                Ok(true)
            })
            .unwrap_or(false)
        }))
        .unwrap_or(false)
    }

    /// C8: any thread; the VM attaches a Rust worker for the call.
    unsafe extern "C" fn cb_wake(user: *mut c_void) {
        let _ = catch_unwind(AssertUnwindSafe(|| {
            // SAFETY: see `bridge`.
            let bridge = unsafe { bridge(user) };
            bridge.invoke(
                bridge.wake,
                ReturnType::Primitive(Primitive::Void),
                |_| Ok(Vec::new()),
                |_, _| Ok(()),
            );
        }));
    }

    // ---- natives (J2) ----------------------------------------------------------------------

    /// Runs one native: a JNI error becomes `EH_ERR` with the pending exception cleared, and a
    /// panic becomes a `RuntimeException` (the ABI functions already turn their own panics into
    /// `EH_FAULTED`).
    fn status<'l>(
        mut env: EnvUnowned<'l>,
        body: impl FnOnce(&mut Env<'l>) -> JniResult<jint>,
    ) -> jint {
        env.with_env(|env| -> JniResult<jint> {
            Ok(match body(env) {
                Ok(code) => code,
                Err(_) => {
                    env.exception_clear();
                    EH_ERR as jint
                }
            })
        })
        .resolve::<ThrowRuntimeExAndDefault>()
    }

    fn handle(h: jlong) -> *mut EngineHost {
        h as usize as *mut EngineHost
    }

    extern "system" fn abi_version(_env: *mut c_void, _class: *mut c_void) -> jint {
        ffi::abi_version() as jint
    }

    fn string_field<'l>(
        env: &mut Env<'l>,
        config: &JObject<'l>,
        getter: &'static ::jni::strings::JNIStr,
    ) -> JniResult<Option<String>> {
        let value = env
            .call_method(config, getter, jni_sig!("()Ljava/lang/String;"), &[])?
            .l()?;
        if value.as_raw().is_null() {
            return Ok(None);
        }
        Ok(Some(env.cast_local::<JString>(value)?.try_to_string(env)?))
    }

    fn c_string(value: String) -> CString {
        CString::new(value.replace('\0', " ")).unwrap_or_default()
    }

    /// `prepare(config, assets, context, callbacks, outHandle, error): Int`
    #[allow(clippy::too_many_arguments)]
    extern "system" fn prepare<'l>(
        env: EnvUnowned<'l>,
        _class: JClass<'l>,
        config: JObject<'l>,
        assets: JObject<'l>,
        context: JObject<'l>,
        callbacks: JObject<'l>,
        out_handle: JLongArray<'l>,
        error: JObjectArray<'l, JString<'l>>,
    ) -> jint {
        status(env, |env| {
            let int = |env: &mut Env<'l>, getter: &'static ::jni::strings::JNIStr| {
                env.call_method(&config, getter, jni_sig!("()I"), &[])?.i()
            };
            let platform = int(env, jni_str!("getPlatform"))?;
            let device_class = int(env, jni_str!("getDeviceClass"))?;
            let flags = int(env, jni_str!("getFlags"))?;
            let build = env
                .call_method(&config, jni_str!("getBuild"), jni_sig!("()J"), &[])?
                .j()?;
            let thermal = int(env, jni_str!("getThermal"))?;
            let environment_flags = int(env, jni_str!("getEnvironmentFlags"))?;
            let text_scale = int(env, jni_str!("getTextScalePercent"))?;
            let required = |value: Option<String>| value.unwrap_or_default();
            let data_dir = c_string(required(string_field(
                env,
                &config,
                jni_str!("getDataDir"),
            )?));
            let app_version = c_string(required(string_field(
                env,
                &config,
                jni_str!("getAppVersion"),
            )?));
            let os_version = c_string(required(string_field(
                env,
                &config,
                jni_str!("getOsVersion"),
            )?));
            let device_model = c_string(required(string_field(
                env,
                &config,
                jni_str!("getDeviceModel"),
            )?));
            let locale = c_string(required(string_field(env, &config, jni_str!("getLocale"))?));
            let modules = c_string(required(string_field(
                env,
                &config,
                jni_str!("getModulesJson"),
            )?));
            let lab_request = string_field(env, &config, jni_str!("getLabRequest"))?.map(c_string);
            let lab_dir = string_field(env, &config, jni_str!("getLabDir"))?.map(c_string);

            // J5: the asset manager stays referenced for the host's lifetime.
            // SAFETY: `assets` is a live local reference to an `AssetManager`.
            let asset_manager = unsafe {
                ndk_sys::AAssetManager_fromJava(env.get_raw().cast(), assets.as_raw().cast())
            };
            if asset_manager.is_null() {
                return Ok(EH_ERR as jint);
            }
            let bridge = {
                let class = env.get_object_class(&callbacks)?;
                macro_rules! method {
                    ($name:literal, $sig:literal) => {
                        env.get_method_id(&class, jni_str!($name), jni_sig!($sig))?
                    };
                }
                Box::new(Bridge {
                    callbacks: env.new_global_ref(&callbacks)?,
                    _assets: env.new_global_ref(&assets)?,
                    log: method!("log", "(ILjava/lang/String;)V"),
                    fault: method!("fault", "(Ljava/lang/String;Ljava/lang/String;I)V"),
                    host_state: method!("hostState", "(I)V"),
                    set_frame_rate: method!("setFrameRate", "(FFF)V"),
                    service_request: method!("serviceRequest", "(Ljava/lang/String;[B)V"),
                    read_clock: method!("readClock", "([J)Ljava/lang/String;"),
                    wake: method!("wake", "()V"),
                })
            };
            // J4: once per process.
            CONTEXT_INIT.call_once(|| {
                if let (Ok(vm), Ok(global)) = (JavaVM::singleton(), env.new_global_ref(&context)) {
                    // SAFETY: the VM pointer and the leaked global reference to the application
                    // context stay valid for the life of the process.
                    unsafe {
                        ndk_context::initialize_android_context(
                            vm.get_raw().cast(),
                            global.as_raw().cast(),
                        );
                    }
                    std::mem::forget(global);
                }
            });
            let user = Box::into_raw(bridge);
            let raw = EhConfig {
                abi: ffi::ENGINE_HOST_ABI,
                size: std::mem::size_of::<EhConfig>() as u32,
                platform: platform as u32,
                device_class: device_class as u32,
                flags: flags as u32,
                reserved: 0,
                build: build as u64,
                data_dir: data_dir.as_ptr(),
                content_dir: ptr::null(),
                android_assets: asset_manager.cast(),
                app_version: app_version.as_ptr(),
                os_version: os_version.as_ptr(),
                device_model: device_model.as_ptr(),
                locale: locale.as_ptr(),
                modules_json: modules.as_ptr(),
                lab_request: lab_request.as_ref().map_or(ptr::null(), |s| s.as_ptr()),
                lab_dir: lab_dir.as_ref().map_or(ptr::null(), |s| s.as_ptr()),
                environment: EhEnvironment {
                    thermal: thermal as u32,
                    flags: environment_flags as u32,
                    text_scale_percent: text_scale as u32,
                    reserved: 0,
                },
                callbacks: EhCallbacks {
                    user: user.cast(),
                    log: Some(cb_log),
                    fault: Some(cb_fault),
                    host_state: Some(cb_host_state),
                    set_frame_rate: Some(cb_set_frame_rate),
                    service_request: Some(cb_service_request),
                    read_clock: Some(cb_read_clock),
                    wake: Some(cb_wake),
                },
            };
            debug_assert_eq!(raw.platform, EH_PLATFORM_ANDROID);
            let mut host: *mut EngineHost = ptr::null_mut();
            let mut message = [0 as c_char; 512];
            let factory = FACTORY.get().copied().flatten();
            // SAFETY: every pointer in `raw` outlives the call (A7 copies the configuration).
            let code = unsafe {
                ffi::prepare(
                    &raw,
                    &mut host,
                    message.as_mut_ptr(),
                    message.len(),
                    factory,
                )
            };
            if code == EH_OK && !host.is_null() {
                if let Ok(mut live) = LIVE_BRIDGE.lock() {
                    *live = user as usize;
                }
                out_handle.set_region(env, 0, &[host as usize as jlong])?;
            } else {
                // SAFETY: `user` came from `Box::into_raw` above and no host holds it.
                drop(unsafe { Box::from_raw(user) });
            }
            // SAFETY: `prepare` wrote a NUL-terminated reason.
            let reason = unsafe { CStr::from_ptr(message.as_ptr()) }.to_string_lossy();
            if !reason.is_empty() {
                let reason = JString::from_str(env, &*reason)?;
                error.set_element(env, 0, &reason)?;
            }
            Ok(code as jint)
        })
    }

    /// J6: one `ANativeWindow` reference for the attached surface.
    extern "system" fn attach_surface<'l>(
        env: EnvUnowned<'l>,
        _class: JClass<'l>,
        h: jlong,
        surface: JObject<'l>,
        width: jint,
        height: jint,
        scale: f32,
    ) -> jint {
        status(env, |env| {
            // SAFETY: `surface` is a live `android.view.Surface`.
            let window = unsafe {
                ndk_sys::ANativeWindow_fromSurface(env.get_raw().cast(), surface.as_raw().cast())
            };
            if window.is_null() {
                return Ok(EH_ERR as jint);
            }
            // SAFETY: the window reference is held until `detach_surface` releases it.
            let code = unsafe {
                ffi::attach_surface(
                    handle(h),
                    EH_SURFACE_ANDROID_WINDOW,
                    window.cast(),
                    width.max(0) as u32,
                    height.max(0) as u32,
                    scale,
                )
            };
            if code == EH_OK {
                let previous = WINDOW.swap(window.cast(), Ordering::AcqRel);
                if !previous.is_null() {
                    // SAFETY: an earlier reference this layer took.
                    unsafe { ndk_sys::ANativeWindow_release(previous.cast()) };
                }
            } else {
                // SAFETY: the reference taken above; the host did not keep it.
                unsafe { ndk_sys::ANativeWindow_release(window) };
            }
            Ok(code as jint)
        })
    }

    extern "system" fn resize(
        _env: *mut c_void,
        _class: *mut c_void,
        h: jlong,
        width: jint,
        height: jint,
        scale: f32,
    ) -> jint {
        // SAFETY: the handle comes from `prepare`.
        unsafe { ffi::resize(handle(h), width.max(0) as u32, height.max(0) as u32, scale) as jint }
    }

    extern "system" fn insets<'l>(
        env: EnvUnowned<'l>,
        _class: JClass<'l>,
        h: jlong,
        safe: JFloatArray<'l>,
        gesture: JFloatArray<'l>,
    ) -> jint {
        status(env, |env| {
            let (mut safe_px, mut gesture_px) = ([0_f32; 4], [0_f32; 4]);
            safe.get_region(env, 0, &mut safe_px)?;
            gesture.get_region(env, 0, &mut gesture_px)?;
            // SAFETY: both arrays have four elements.
            Ok(unsafe { ffi::insets(handle(h), safe_px.as_ptr(), gesture_px.as_ptr()) } as jint)
        })
    }

    /// J6: release the window after the host dropped its surface.
    extern "system" fn detach_surface(_env: *mut c_void, _class: *mut c_void, h: jlong) -> jint {
        // SAFETY: the handle comes from `prepare`.
        let code = unsafe { ffi::detach_surface(handle(h)) };
        let window = WINDOW.swap(ptr::null_mut(), Ordering::AcqRel);
        if !window.is_null() {
            // SAFETY: the reference `attach_surface` took.
            unsafe { ndk_sys::ANativeWindow_release(window.cast()) };
        }
        code as jint
    }

    extern "system" fn lifecycle(
        _env: *mut c_void,
        _class: *mut c_void,
        h: jlong,
        state: jint,
    ) -> jint {
        // SAFETY: the handle comes from `prepare`.
        unsafe { ffi::lifecycle(handle(h), state as u32) as jint }
    }

    extern "system" fn touch(
        _env: *mut c_void,
        _class: *mut c_void,
        h: jlong,
        id: jlong,
        phase: jint,
        x: f32,
        y: f32,
    ) -> jint {
        // SAFETY: the handle comes from `prepare`.
        unsafe { ffi::touch(handle(h), id as u64, phase as u32, x, y) as jint }
    }

    /// The glue divides the Choreographer time by 1e9 (A9).
    extern "system" fn frame(
        _env: *mut c_void,
        _class: *mut c_void,
        h: jlong,
        frame_time_nanos: jlong,
    ) -> jint {
        // SAFETY: the handle comes from `prepare`.
        unsafe { ffi::frame(handle(h), frame_time_nanos as f64 / 1e9) as jint }
    }

    extern "system" fn poll(_env: *mut c_void, _class: *mut c_void, h: jlong) -> jint {
        // SAFETY: the handle comes from `prepare`.
        unsafe { ffi::poll(handle(h)) as jint }
    }

    extern "system" fn service_event<'l>(
        env: EnvUnowned<'l>,
        _class: JClass<'l>,
        h: jlong,
        json: JByteArray<'l>,
    ) -> jint {
        status(env, |env| {
            let bytes = env.convert_byte_array(&json)?;
            // SAFETY: the buffer lives for the call.
            Ok(unsafe { ffi::service_event(handle(h), bytes.as_ptr(), bytes.len()) } as jint)
        })
    }

    extern "system" fn back<'l>(
        env: EnvUnowned<'l>,
        _class: JClass<'l>,
        h: jlong,
        consumed: JBooleanArray<'l>,
    ) -> jint {
        status(env, |env| {
            let mut handled = false;
            // SAFETY: the handle comes from `prepare`; `handled` is writable.
            let code = unsafe { ffi::back(handle(h), &mut handled) };
            if code == EH_OK {
                consumed.set_region(env, 0, &[handled])?;
            }
            Ok(code as jint)
        })
    }

    extern "system" fn memory_warning(
        _env: *mut c_void,
        _class: *mut c_void,
        h: jlong,
        level: jint,
    ) -> jint {
        // SAFETY: the handle comes from `prepare`.
        unsafe { ffi::memory_warning(handle(h), level as u32) as jint }
    }

    extern "system" fn environment(
        _env: *mut c_void,
        _class: *mut c_void,
        h: jlong,
        thermal: jint,
        flags: jint,
        text_scale_percent: jint,
    ) -> jint {
        let environment = EhEnvironment {
            thermal: thermal as u32,
            flags: flags as u32,
            text_scale_percent: text_scale_percent as u32,
            reserved: 0,
        };
        // SAFETY: the handle comes from `prepare`; the struct lives for the call.
        unsafe { ffi::environment(handle(h), &environment) as jint }
    }

    extern "system" fn audio(
        _env: *mut c_void,
        _class: *mut c_void,
        h: jlong,
        event: jint,
    ) -> jint {
        // SAFETY: the handle comes from `prepare`.
        unsafe { ffi::audio(handle(h), event as u32) as jint }
    }

    extern "system" fn clock_changed(_env: *mut c_void, _class: *mut c_void, h: jlong) -> jint {
        // SAFETY: the handle comes from `prepare`.
        unsafe { ffi::clock_changed(handle(h)) as jint }
    }

    extern "system" fn recover<'l>(
        env: EnvUnowned<'l>,
        _class: JClass<'l>,
        h: jlong,
        action: jint,
        export_dir: JString<'l>,
    ) -> jint {
        status(env, |env| {
            let dir = if export_dir.as_raw().is_null() {
                None
            } else {
                Some(c_string(export_dir.try_to_string(env)?))
            };
            // SAFETY: the handle comes from `prepare`; the string lives for the call.
            Ok(unsafe {
                ffi::recover(
                    handle(h),
                    action as u32,
                    dir.as_ref().map_or(ptr::null(), |s| s.as_ptr()),
                )
            } as jint)
        })
    }

    extern "system" fn lab_event<'l>(
        env: EnvUnowned<'l>,
        _class: JClass<'l>,
        h: jlong,
        json: JByteArray<'l>,
    ) -> jint {
        status(env, |env| {
            let bytes = env.convert_byte_array(&json)?;
            // SAFETY: the buffer lives for the call.
            Ok(unsafe { ffi::lab_event(handle(h), bytes.as_ptr(), bytes.len()) } as jint)
        })
    }

    extern "system" fn last_error<'l>(
        mut env: EnvUnowned<'l>,
        _class: JClass<'l>,
        h: jlong,
    ) -> JObject<'l> {
        env.with_env(|env| -> JniResult<JObject<'l>> {
            let mut buffer = [0 as c_char; 1024];
            // SAFETY: the handle comes from `prepare` (or is null); the buffer is writable.
            unsafe { ffi::last_error(handle(h).cast_const(), buffer.as_mut_ptr(), buffer.len()) };
            // SAFETY: the library NUL-terminates what it copies.
            let message = unsafe { CStr::from_ptr(buffer.as_ptr()) }.to_string_lossy();
            Ok(JString::from_str(env, &*message)?.into())
        })
        .resolve::<ThrowRuntimeExAndDefault>()
    }

    /// A10, then drops the bridge and the window reference (nothing calls back afterwards).
    extern "system" fn destroy(_env: *mut c_void, _class: *mut c_void, h: jlong) {
        // SAFETY: the handle comes from `prepare`.
        unsafe { ffi::destroy(handle(h)) };
        let window = WINDOW.swap(ptr::null_mut(), Ordering::AcqRel);
        if !window.is_null() {
            // SAFETY: the reference `attach_surface` took.
            unsafe { ndk_sys::ANativeWindow_release(window.cast()) };
        }
        if let Ok(mut live) = LIVE_BRIDGE.lock() {
            let user = std::mem::take(&mut *live);
            if user != 0 {
                // SAFETY: the address `prepare` published; the host is gone and its workers joined.
                drop(unsafe { Box::from_raw(user as *mut Bridge) });
            }
        }
    }

    /// `JNI_OnLoad`: remember the factory and register the natives (J1, J2 order and types).
    pub fn on_load(vm: *mut c_void, factory: Option<ApplicationFactory>) -> i32 {
        catch_unwind(AssertUnwindSafe(|| {
            let _ = FACTORY.set(factory);
            // SAFETY: the VM passes its own `JavaVM*`.
            let vm = unsafe { JavaVM::from_raw(vm.cast()) };
            let registered = vm.attach_current_thread(|env| -> JniResult<()> {
                let class = env.find_class(jni_str!("engine/host/EngineNative"))?;
                macro_rules! native {
                    ($name:literal, $sig:literal, $function:expr) => {
                        // SAFETY: each function below has the C signature of its descriptor.
                        unsafe {
                            NativeMethod::from_raw_parts(
                                jni_str!($name),
                                jni_str!($sig),
                                $function as *const () as *mut c_void,
                            )
                        }
                    };
                }
                let methods = [
                    native!("abiVersion", "()I", abi_version as *const ()),
                    native!("prepare", "(Lengine/host/EngineConfig;Landroid/content/res/AssetManager;Landroid/content/Context;Lengine/host/EngineCallbacks;[J[Ljava/lang/String;)I", prepare as *const ()),
                    native!("attachSurface", "(JLandroid/view/Surface;IIF)I", attach_surface as *const ()),
                    native!("resize", "(JIIF)I", resize as *const ()),
                    native!("insets", "(J[F[F)I", insets as *const ()),
                    native!("detachSurface", "(J)I", detach_surface as *const ()),
                    native!("lifecycle", "(JI)I", lifecycle as *const ()),
                    native!("touch", "(JJIFF)I", touch as *const ()),
                    native!("frame", "(JJ)I", frame as *const ()),
                    native!("poll", "(J)I", poll as *const ()),
                    native!("serviceEvent", "(J[B)I", service_event as *const ()),
                    native!("back", "(J[Z)I", back as *const ()),
                    native!("memoryWarning", "(JI)I", memory_warning as *const ()),
                    native!("environment", "(JIII)I", environment as *const ()),
                    native!("audio", "(JI)I", audio as *const ()),
                    native!("clockChanged", "(J)I", clock_changed as *const ()),
                    native!("recover", "(JILjava/lang/String;)I", recover as *const ()),
                    native!("labEvent", "(J[B)I", lab_event as *const ()),
                    native!("lastError", "(J)Ljava/lang/String;", last_error as *const ()),
                    native!("destroy", "(J)V", destroy as *const ()),
                ];
                // SAFETY: the table matches `EngineNative`'s static natives.
                unsafe { env.register_native_methods(&class, &methods) }
            });
            if registered.is_ok() { JNI_VERSION } else { JNI_ERR }
        }))
        .unwrap_or(JNI_ERR)
    }
}
