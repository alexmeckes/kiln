//! The Engine Embedding ABI v1 (`hosts/abi/engine_host.h`) in Rust: the `#[repr(C)]` mirrors, the
//! safe `Callbacks` wrapper and the twenty entry-point bodies the `engine_host_exports!` macro
//! calls. Rules cited: T1-T7 threading, A1-A12 ABI, C1-C8 callbacks, F1-F2 handle states, W1.
//!
//! Every entry point runs inside `catch_unwind` (A11) and a re-entry guard (T5); every status other
//! than `EH_OK` means nothing changed, except `EH_FAULTED` on the call that raised the fault.
use super::{
    core::{self, CoreError, CoreResult, Host, Prepared, SurfaceSource},
    lifecycle::OsState,
};
use crate::native_ui::TouchPhase;
use engine_runtime::ApplicationFactory;
use std::{
    cell::Cell,
    ffi::{CStr, CString, c_char, c_void},
    panic::{AssertUnwindSafe, catch_unwind},
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread::ThreadId,
    time::{Duration, Instant},
};

pub const ENGINE_HOST_ABI: u32 = 1;

// EhStatus [A5]
pub const EH_OK: u32 = 0;
pub const EH_ERR: u32 = 1;
pub const EH_BUSY: u32 = 2;
pub const EH_FAULTED: u32 = 3;
pub const EH_ABI_MISMATCH: u32 = 4;
pub const EH_WRONG_THREAD: u32 = 5;
// EhSurfaceKind [A8]
pub const EH_SURFACE_CA_METAL_LAYER: u32 = 1;
pub const EH_SURFACE_ANDROID_WINDOW: u32 = 2;
pub const EH_SURFACE_HEADLESS: u32 = 3;
// EhPlatform, EhDeviceClass
pub const EH_PLATFORM_IOS: u32 = 1;
pub const EH_PLATFORM_ANDROID: u32 = 2;
pub const EH_PLATFORM_DESKTOP: u32 = 3;
// EhLogLevel
pub const EH_LOG_ERROR: u32 = 0;
pub const EH_LOG_WARN: u32 = 1;
pub const EH_LOG_INFO: u32 = 2;
pub const EH_LOG_DEBUG: u32 = 3;
// EhConfigFlags, EhEnvironmentFlags, EhHostStateFlags, EhRecovery
pub const EH_FLAG_DEV_DIAGNOSTICS: u32 = 1;
pub const EH_ENV_LOW_POWER: u32 = 1;
pub const EH_ENV_REDUCE_MOTION: u32 = 2;
pub const EH_STATE_WANTS_BACK: u32 = 1;
pub const EH_STATE_KEEP_SCREEN_ON: u32 = 2;
pub const EH_STATE_SAVE_IN_FLIGHT: u32 = 4;
pub const EH_STATE_PRESENTED: u32 = 8;
pub const EH_RECOVERY_RESTART: u32 = 1;
pub const EH_RECOVERY_EXPORT_SAVES: u32 = 2;
pub const EH_RECOVERY_START_NEW: u32 = 4;

/// Filled by the shell in `read_clock` [B6].
#[repr(C)]
#[derive(Clone, Copy)]
pub struct EhClockSample {
    pub utc_ms: i64,
    pub monotonic_ms: u64,
    pub utc_offset_min: i32,
    pub reserved: u32,
    pub boot_id: [c_char; 64],
}
/// Presentation-relevant device state [E1].
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EhEnvironment {
    pub thermal: u32,
    pub flags: u32,
    pub text_scale_percent: u32,
    pub reserved: u32,
}
/// Callbacks [C1-C8]. Every pointer is required.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct EhCallbacks {
    pub user: *mut c_void,
    pub log: Option<unsafe extern "C" fn(*mut c_void, u32, *const c_char)>,
    pub fault: Option<unsafe extern "C" fn(*mut c_void, *const c_char, *const c_char, u32)>,
    pub host_state: Option<unsafe extern "C" fn(*mut c_void, u32)>,
    pub set_frame_rate: Option<unsafe extern "C" fn(*mut c_void, f32, f32, f32)>,
    pub service_request: Option<unsafe extern "C" fn(*mut c_void, *const c_char, *const u8, usize)>,
    pub read_clock: Option<unsafe extern "C" fn(*mut c_void, *mut EhClockSample) -> bool>,
    pub wake: Option<unsafe extern "C" fn(*mut c_void)>,
}
/// Configuration copied by `engine_host_prepare` [A7].
#[repr(C)]
#[derive(Clone, Copy)]
pub struct EhConfig {
    pub abi: u32,
    pub size: u32,
    pub platform: u32,
    pub device_class: u32,
    pub flags: u32,
    pub reserved: u32,
    pub build: u64,
    pub data_dir: *const c_char,
    pub content_dir: *const c_char,
    pub android_assets: *mut c_void,
    pub app_version: *const c_char,
    pub os_version: *const c_char,
    pub device_model: *const c_char,
    pub locale: *const c_char,
    pub modules_json: *const c_char,
    pub lab_request: *const c_char,
    pub lab_dir: *const c_char,
    pub environment: EhEnvironment,
    pub callbacks: EhCallbacks,
}

/// C8: the only callback any thread may call. After one `wake`, the next comes only after the next
/// `engine_host_poll` or `engine_host_frame` started.
#[derive(Clone)]
pub(crate) struct WakeHandle {
    wake: unsafe extern "C" fn(*mut c_void),
    user: usize,
    pending: Arc<AtomicBool>,
}
impl WakeHandle {
    #[allow(dead_code)] // Rust workers call it from MH-07 (save I/O) and MH-09 (journal).
    pub fn wake(&self) {
        if !self.pending.swap(true, Ordering::AcqRel) {
            // SAFETY: C8 makes `wake` callable from any thread; `user` is the shell's own value.
            unsafe { (self.wake)(self.user as *mut c_void) };
        }
    }
    fn rearm(&self) {
        self.pending.store(false, Ordering::Release);
    }
}

fn c_string(text: &str) -> CString {
    CString::new(text.replace('\0', " ")).unwrap_or_default()
}

/// The callbacks a `Host` fires, with C1's rate and size bounds and C3/C4's on-change rule.
pub(crate) struct Callbacks {
    raw: EhCallbacks,
    wake: WakeHandle,
    flags: u32,
    rate: Option<[f32; 3]>,
    log_window: Instant,
    log_count: u32,
    log_dropped: u32,
}
// SAFETY: callbacks run only inside engine-thread ABI calls (T4); `wake` is cloned out as a
// `WakeHandle`, which is `Send`. The raw `user` pointer is never dereferenced by Rust.
unsafe impl Send for Callbacks {}

/// The no-op callbacks of hosts that have no shell (the winit and UIScene adapters).
#[cfg_attr(not(any(target_os = "android", target_os = "ios")), allow(dead_code))]
mod inert {
    use super::{EhClockSample, c_char, c_void};
    pub(super) unsafe extern "C" fn log(_: *mut c_void, _: u32, _: *const c_char) {}
    pub(super) unsafe extern "C" fn fault(
        _: *mut c_void,
        _: *const c_char,
        _: *const c_char,
        _: u32,
    ) {
    }
    pub(super) unsafe extern "C" fn state(_: *mut c_void, _: u32) {}
    pub(super) unsafe extern "C" fn rate(_: *mut c_void, _: f32, _: f32, _: f32) {}
    pub(super) unsafe extern "C" fn request(
        _: *mut c_void,
        _: *const c_char,
        _: *const u8,
        _: usize,
    ) {
    }
    /// The dev adapters have no shell, so they act as one (M7) where the OS offers the clocks.
    pub(super) unsafe extern "C" fn clock(_: *mut c_void, out: *mut EhClockSample) -> bool {
        #[cfg(any(target_os = "android", target_os = "ios"))]
        {
            // SAFETY: `out` is the `EhClockSample` that `Callbacks::read_clock` passes.
            unsafe { fill_clock(&mut *out) }
        }
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        {
            let _ = out;
            false
        }
    }
    #[cfg(any(target_os = "android", target_os = "ios"))]
    unsafe extern "C" {
        /// Re-reads the zone, so a zone change shows at the next sample (the `libc` crate omits it).
        fn tzset();
    }
    #[cfg(any(target_os = "android", target_os = "ios"))]
    unsafe fn fill_clock(sample: &mut EhClockSample) -> bool {
        use std::time::{SystemTime, UNIX_EPOCH};
        let Ok(since_epoch) = SystemTime::now().duration_since(UNIX_EPOCH) else {
            return false;
        };
        sample.utc_ms = since_epoch.as_millis() as i64;
        // SAFETY: plain libc time calls on locals; an all-zero `tm` and `timespec` are valid.
        unsafe {
            tzset();
            let now: libc::time_t = libc::time(std::ptr::null_mut());
            let mut local: libc::tm = std::mem::zeroed();
            if libc::localtime_r(&now, &mut local).is_null() {
                return false;
            }
            sample.utc_offset_min = (local.tm_gmtoff / 60) as i32;
            // Android: `elapsedRealtime`, which counts sleep. Darwin's CLOCK_MONOTONIC does too.
            #[cfg(target_os = "android")]
            let clock = libc::CLOCK_BOOTTIME;
            #[cfg(target_os = "ios")]
            let clock = libc::CLOCK_MONOTONIC;
            let mut ts: libc::timespec = std::mem::zeroed();
            if libc::clock_gettime(clock, &mut ts) != 0 {
                return false;
            }
            sample.monotonic_ms = (ts.tv_sec as u64) * 1000 + (ts.tv_nsec as u64) / 1_000_000;
        }
        sample.reserved = 0;
        sample.boot_id = [0; 64];
        #[cfg(target_os = "android")]
        if let Ok(id) = std::fs::read_to_string("/proc/sys/kernel/random/boot_id") {
            for (slot, byte) in sample.boot_id.iter_mut().zip(id.trim().bytes().take(63)) {
                *slot = byte as c_char;
            }
        }
        true
    }
    pub(super) unsafe extern "C" fn wake(_: *mut c_void) {}
}

impl Callbacks {
    const MAX_LOG_BYTES: usize = 1024;
    const MAX_LOGS_PER_SECOND: u32 = 50;
    const MAX_MESSAGE_BYTES: usize = 64 * 1024;

    pub fn new(raw: EhCallbacks) -> Self {
        let wake = WakeHandle {
            wake: raw.wake.unwrap_or(inert::wake),
            user: raw.user as usize,
            pending: Arc::new(AtomicBool::new(false)),
        };
        Self {
            raw,
            wake,
            flags: 0,
            rate: None,
            log_window: Instant::now(),
            log_count: 0,
            log_dropped: 0,
        }
    }
    /// For hosts with no shell (the winit adapter): every callback is a no-op except the clock.
    #[cfg_attr(not(any(target_os = "android", target_os = "ios")), allow(dead_code))]
    pub fn inert() -> Self {
        Self::new(EhCallbacks {
            user: std::ptr::null_mut(),
            log: Some(inert::log),
            fault: Some(inert::fault),
            host_state: Some(inert::state),
            set_frame_rate: Some(inert::rate),
            service_request: Some(inert::request),
            read_clock: Some(inert::clock),
            wake: Some(inert::wake),
        })
    }
    #[allow(dead_code)] // Rust workers (MH-07, MH-09)
    pub fn wake_handle(&self) -> WakeHandle {
        self.wake.clone()
    }
    /// A frame or poll started: the next `wake` may fire (C8).
    pub fn rearm_wake(&self) {
        self.wake.rearm();
    }
    /// C1: at most 1,024 bytes (cut at a character boundary), 50 lines per second; the excess is
    /// dropped and counted in one summary line.
    pub fn log(&mut self, level: u32, message: &str) {
        self.flush_logs();
        if self.log_count >= Self::MAX_LOGS_PER_SECOND {
            self.log_dropped += 1;
            return;
        }
        self.log_count += 1;
        self.emit_log(level, message);
    }
    /// How many lines C1's current window still accepts.
    pub fn log_budget(&mut self) -> usize {
        self.flush_logs();
        (Self::MAX_LOGS_PER_SECOND.saturating_sub(self.log_count)) as usize
    }
    /// C1: once the 1 s window has ended, start the next one and report what the last one dropped.
    /// Runs on every log line and at every frame and poll, so a summary is not held back until
    /// another line arrives.
    pub fn flush_logs(&mut self) {
        if self.log_window.elapsed() < Duration::from_secs(1) {
            return;
        }
        self.log_window = Instant::now();
        self.log_count = 0;
        let dropped = std::mem::take(&mut self.log_dropped);
        if dropped > 0 {
            // The summary is itself a line, so it counts against the new window.
            self.log_count = 1;
            self.emit_log(
                EH_LOG_WARN,
                &format!("{dropped} log lines dropped by the rate limit"),
            );
        }
    }
    fn emit_log(&self, level: u32, message: &str) {
        let mut end = message.len().min(Self::MAX_LOG_BYTES);
        while !message.is_char_boundary(end) {
            end -= 1;
        }
        if let Some(log) = self.raw.log {
            let text = c_string(&message[..end]);
            // SAFETY: the shell's callback; the string lives for the call.
            unsafe { log(self.raw.user, level.min(EH_LOG_DEBUG), text.as_ptr()) };
        }
    }
    /// C2: once per fault.
    pub fn fault(&mut self, code: &str, message: &str, options: u32) {
        if let Some(fault) = self.raw.fault {
            let (code, message) = (c_string(code), c_string(message));
            // SAFETY: see `emit_log`.
            unsafe { fault(self.raw.user, code.as_ptr(), message.as_ptr(), options) };
        }
    }
    /// C3: the complete flag set, on change only.
    pub fn host_state(&mut self, flags: u32) {
        if flags != self.flags {
            self.flags = flags;
            if let Some(state) = self.raw.host_state {
                // SAFETY: see `emit_log`.
                unsafe { state(self.raw.user, flags) };
            }
        }
    }
    /// C4: on change only; all zero means no frames are needed.
    pub fn set_frame_rate(&mut self, min_hz: f32, max_hz: f32, preferred_hz: f32) {
        let rate = [min_hz, max_hz, preferred_hz];
        if self.rate != Some(rate) {
            self.rate = Some(rate);
            if let Some(set) = self.raw.set_frame_rate {
                // SAFETY: see `emit_log`.
                unsafe { set(self.raw.user, min_hz, max_hz, preferred_hz) };
            }
        }
    }
    /// C5: one outbound port message for one service, at most 64 KiB.
    #[allow(dead_code)] // MH-09 routes provider requests through it.
    pub fn service_request(&mut self, service: &str, json: &[u8]) -> Result<(), String> {
        if json.len() > Self::MAX_MESSAGE_BYTES {
            return Err("service request exceeds 64 KiB".into());
        }
        if let Some(request) = self.raw.service_request {
            let service = c_string(service);
            // SAFETY: see `emit_log`; the buffer lives for the call.
            unsafe { request(self.raw.user, service.as_ptr(), json.as_ptr(), json.len()) };
        }
        Ok(())
    }
    /// C6/B6: `None` when the shell has no clock or returns an out-of-range sample.
    pub fn read_clock(&mut self) -> Option<EhClockSample> {
        let read = self.raw.read_clock?;
        // SAFETY: an all-zero `EhClockSample` is valid.
        let mut sample: EhClockSample = unsafe { std::mem::zeroed() };
        // SAFETY: see `emit_log`; the shell fills `sample` and must not call the ABI (C6).
        if !unsafe { read(self.raw.user, &mut sample) } {
            return None;
        }
        let boot_terminated = sample.boot_id.contains(&0);
        ((-840..=840).contains(&sample.utc_offset_min) && sample.reserved == 0 && boot_terminated)
            .then_some(sample)
    }
}

// ---- the handle ----------------------------------------------------------------------------

enum State {
    /// Returned by prepare; becomes `Live` at the binding call (T2).
    Prepared(Box<Prepared>),
    Live(Box<Host>),
    /// A headless lab run finished inside prepare (F1).
    LabComplete,
    /// The binding call or a panic left no host to use.
    Dead,
}

/// The opaque `EngineHost*` of the header.
pub struct EngineHost {
    callbacks: EhCallbacks,
    factory: Option<ApplicationFactory>,
    thread: Option<ThreadId>,
    state: State,
    /// A panic quarantined the runtime: `engine_host_service_event` returns `EH_FAULTED` (F3).
    panicked: bool,
    last_error: Mutex<String>,
    #[cfg(any(test, debug_assertions))]
    inject_panic: bool,
}

/// A6: at most one live handle per process. T3: at most one prepare in flight.
static LIVE: AtomicBool = AtomicBool::new(false);
static PREPARING: AtomicBool = AtomicBool::new(false);

thread_local! {
    /// T5: set while an ABI call runs on this thread; a call made from a callback finds it set.
    static IN_CALL: Cell<bool> = const { Cell::new(false) };
}
struct CallGuard;
impl CallGuard {
    fn enter() -> Option<Self> {
        IN_CALL.with(|flag| (!flag.replace(true)).then_some(Self))
    }
}
impl Drop for CallGuard {
    fn drop(&mut self) {
        IN_CALL.with(|flag| flag.set(false));
    }
}

pub(super) fn panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    payload
        .downcast_ref::<&str>()
        .map(|s| (*s).to_owned())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "panic".into())
}

fn install_factory(factory: Option<ApplicationFactory>) -> Result<(), String> {
    match factory {
        // T3 and W7: at most once per thread, skipped when this thread already has one.
        Some(factory) if !engine_runtime::has_application() => {
            engine_runtime::install_application(factory)
        }
        _ => Ok(()),
    }
}

impl EngineHost {
    fn set_error(&self, message: impl Into<String>) {
        if let Ok(mut slot) = self.last_error.lock() {
            *slot = message.into();
        }
    }
    /// T2: the first call binds the handle to its thread, installs the factory there, attaches the
    /// platform session and delivers what prepare left pending. A later call from another thread
    /// is `EH_WRONG_THREAD`.
    fn bind(&mut self) -> Result<(), u32> {
        let here = std::thread::current().id();
        match self.thread {
            Some(bound) if bound != here => {
                self.set_error("wrong_thread");
                return Err(EH_WRONG_THREAD);
            }
            Some(_) => return Ok(()),
            None => self.thread = Some(here),
        }
        if let State::Prepared(_) = self.state {
            let State::Prepared(prepared) = std::mem::replace(&mut self.state, State::Dead) else {
                unreachable!()
            };
            if let Err(error) = install_factory(self.factory) {
                self.set_error(error);
                return Err(EH_ERR);
            }
            #[cfg(any(test, debug_assertions))]
            if std::mem::take(&mut self.inject_panic) {
                panic!("injected panic");
            }
            match Host::bind(*prepared, Callbacks::new(self.callbacks)) {
                Ok(host) => self.state = State::Live(Box::new(host)),
                Err(error) => {
                    self.set_error(error);
                    return Err(EH_ERR);
                }
            }
        }
        Ok(())
    }
    fn host(&mut self) -> Option<&mut Host> {
        match &mut self.state {
            State::Live(host) => Some(host),
            _ => None,
        }
    }
    /// A fault raised by a panic: the runtime is quarantined and never saved (F2).
    fn panic_fault(&mut self, message: &str) {
        self.panicked = true;
        self.set_error(format!("panic: {message}"));
        if let Some(host) = self.host() {
            host.fail(
                core::FaultCode::Panic,
                message,
                EH_RECOVERY_RESTART | EH_RECOVERY_EXPORT_SAVES,
            );
        }
    }
    /// Map a core result to a status: an argument error changes nothing, a runtime error faults.
    fn finish<T>(&mut self, result: CoreResult<T>) -> Result<T, u32> {
        match result {
            Ok(value) => Ok(value),
            Err(CoreError::Arg(message)) => {
                self.set_error(message);
                Err(EH_ERR)
            }
            Err(CoreError::Fatal(message)) => {
                self.set_error(message.clone());
                if let Some(host) = self.host() {
                    host.fail(
                        core::FaultCode::RuntimeError,
                        &message,
                        EH_RECOVERY_RESTART | EH_RECOVERY_EXPORT_SAVES,
                    );
                }
                Err(EH_FAULTED)
            }
        }
    }
}

/// The common wrapper: re-entry guard, thread binding, `catch_unwind`. `f` runs with a bound live
/// host or not at all; the closure maps its own validity rules to statuses.
unsafe fn with_handle(host: *mut EngineHost, f: impl FnOnce(&mut EngineHost) -> u32) -> u32 {
    if host.is_null() {
        return EH_ERR;
    }
    let Some(_guard) = CallGuard::enter() else {
        return EH_BUSY;
    };
    // SAFETY: the caller owns a handle from `prepare`; T1 serializes calls on the engine thread.
    let handle = unsafe { &mut *host };
    if let State::LabComplete = handle.state {
        return EH_OK;
    }
    // The binding call runs engine code too (the factory, the platform session): a panic there
    // must not unwind across the C boundary either (A11).
    match catch_unwind(AssertUnwindSafe(|| handle.bind())) {
        Ok(Ok(())) => {}
        Ok(Err(status)) => return status,
        Err(payload) => {
            // A11, F2: the prepared state is gone; the shell hears `fault("panic")` in this call.
            let message = panic_message(payload.as_ref());
            handle.panicked = true;
            handle.set_error(format!("panic: {message}"));
            let mut callbacks = Callbacks::new(handle.callbacks);
            let _ = catch_unwind(AssertUnwindSafe(|| {
                callbacks.fault(
                    core::FaultCode::Panic.name(),
                    &message,
                    EH_RECOVERY_RESTART | EH_RECOVERY_EXPORT_SAVES,
                )
            }));
            return EH_FAULTED;
        }
    }
    // F1: a handle whose binding call panicked has no host left; every later call is FAULTED.
    if handle.panicked && matches!(handle.state, State::Dead) {
        return EH_FAULTED;
    }
    let outcome = catch_unwind(AssertUnwindSafe(|| {
        #[cfg(any(test, debug_assertions))]
        if std::mem::take(&mut handle.inject_panic) {
            panic!("injected panic");
        }
        f(handle)
    }));
    match outcome {
        Ok(status) => status,
        Err(payload) => {
            let message = panic_message(payload.as_ref());
            let _ = catch_unwind(AssertUnwindSafe(|| handle.panic_fault(&message)));
            EH_FAULTED
        }
    }
}

/// F1: calls outside their valid states return `EH_FAULTED` in FAULTED and RECOVERY, else `EH_ERR`.
fn running(handle: &mut EngineHost) -> Result<&mut Host, u32> {
    match handle.host() {
        Some(host) if host.is_running() => Ok(host),
        Some(_) => Err(EH_FAULTED),
        None => Err(EH_ERR),
    }
}
/// A8, resize: valid in RUNNING and RECOVERY, not in FAULTED.
fn live(handle: &mut EngineHost) -> Result<&mut Host, u32> {
    match handle.host() {
        Some(host) if host.is_faulted() => Err(EH_FAULTED),
        Some(host) => Ok(host),
        None => Err(EH_ERR),
    }
}
macro_rules! need {
    ($handle:expr, $check:expr) => {
        match $check($handle) {
            Ok(host) => host,
            Err(status) => return status,
        }
    };
}

// ---- entry points --------------------------------------------------------------------------

pub fn abi_version() -> u32 {
    ENGINE_HOST_ABI
}

unsafe fn read_str(pointer: *const c_char, name: &str, max: usize) -> Result<String, String> {
    if pointer.is_null() {
        return Err(format!("{name} is required"));
    }
    // SAFETY: the caller promises NUL-terminated strings.
    let text = unsafe { CStr::from_ptr(pointer) }
        .to_str()
        .map_err(|_| format!("{name} is not UTF-8"))?;
    if text.len() > max {
        return Err(format!("{name} exceeds {max} bytes"));
    }
    Ok(text.to_owned())
}
unsafe fn read_opt(
    pointer: *const c_char,
    name: &str,
    max: usize,
) -> Result<Option<String>, String> {
    if pointer.is_null() {
        return Ok(None);
    }
    // SAFETY: forwarded.
    unsafe { read_str(pointer, name, max) }.map(Some)
}

/// A4: validate every field of `EhConfig` and copy it.
unsafe fn read_config(config: &EhConfig) -> Result<core::Config, String> {
    let callbacks = &config.callbacks;
    if callbacks.log.is_none()
        || callbacks.fault.is_none()
        || callbacks.host_state.is_none()
        || callbacks.set_frame_rate.is_none()
        || callbacks.service_request.is_none()
        || callbacks.read_clock.is_none()
        || callbacks.wake.is_none()
    {
        return Err("every callback is required".into());
    }
    if !(EH_PLATFORM_IOS..=EH_PLATFORM_DESKTOP).contains(&config.platform) {
        return Err("unknown platform".into());
    }
    if config.device_class > 3 {
        return Err("unknown device_class".into());
    }
    if config.flags & !EH_FLAG_DEV_DIAGNOSTICS != 0 || config.reserved != 0 {
        return Err("unknown flag bits or a non-zero reserved field".into());
    }
    if !(1..1 << 53).contains(&config.build) {
        return Err("build must be 1..=2^53-1".into());
    }
    let environment = config.environment;
    validate_environment(&environment)?;
    // SAFETY: the strings are the caller's, valid for this call (A7).
    let (data_dir, content_dir) = unsafe {
        (
            read_str(config.data_dir, "data_dir", 4096)?,
            read_opt(config.content_dir, "content_dir", 4096)?,
        )
    };
    let content = if config.platform == EH_PLATFORM_ANDROID {
        if config.android_assets.is_null() {
            return Err("android_assets is required on Android".into());
        }
        core::ContentSource::AndroidAssets(config.android_assets as usize)
    } else {
        core::ContentSource::Dir(PathBuf::from(
            content_dir.ok_or("content_dir is required on this platform")?,
        ))
    };
    // SAFETY: as above.
    let (app_version, os_version, device_model, locale, modules_json, lab_request, lab_dir) = unsafe {
        (
            read_str(config.app_version, "app_version", 32)?,
            read_str(config.os_version, "os_version", 32)?,
            read_str(config.device_model, "device_model", 64)?,
            read_str(config.locale, "locale", 35)?,
            read_str(config.modules_json, "modules_json", 16 * 1024)?,
            read_opt(config.lab_request, "lab_request", 16 * 1024)?,
            read_opt(config.lab_dir, "lab_dir", 4096)?,
        )
    };
    validate_modules(&modules_json)?;
    Ok(core::Config {
        runtime: match config.platform {
            EH_PLATFORM_ANDROID => "android-native",
            EH_PLATFORM_IOS => "ios-native",
            _ => "desktop-embed",
        },
        platform: config.platform,
        device_class: config.device_class,
        flags: config.flags,
        build: config.build,
        data_dir: PathBuf::from(data_dir),
        content,
        app_version,
        os_version,
        device_model,
        locale,
        modules_json,
        lab_request,
        lab_dir: lab_dir.map(PathBuf::from),
        environment,
    })
}

/// E1: thermal 0..=3, known flag bits, text scale 50..=400, reserved zero.
pub(crate) fn validate_environment(env: &EhEnvironment) -> Result<(), String> {
    if env.thermal > 3
        || env.flags & !(EH_ENV_LOW_POWER | EH_ENV_REDUCE_MOTION) != 0
        || !(50..=400).contains(&env.text_scale_percent)
        || env.reserved != 0
    {
        return Err("invalid environment".into());
    }
    Ok(())
}

/// R4: `{"modules":[{"id","version","services"}]}`, at most 64 modules, unknown fields rejected.
fn validate_modules(text: &str) -> Result<(), String> {
    let value = engine_model::parse_unique_json(text, 16 * 1024)?;
    let object = value.as_object().ok_or("modules_json must be an object")?;
    if object.len() != 1 {
        return Err("modules_json allows only `modules`".into());
    }
    let modules = object
        .get("modules")
        .and_then(|m| m.as_array())
        .ok_or("modules_json requires a `modules` array")?;
    if modules.len() > 64 {
        return Err("modules_json allows at most 64 modules".into());
    }
    for module in modules {
        let fields = module.as_object().ok_or("a module must be an object")?;
        if fields
            .keys()
            .any(|k| !matches!(k.as_str(), "id" | "version" | "services"))
        {
            return Err("unknown module field".into());
        }
    }
    Ok(())
}

/// A7. Any thread, at most one call in flight, no callback except `wake`.
///
/// # Safety
/// `config`, `out_host` and `error` follow the header's contract.
pub unsafe fn prepare(
    config: *const EhConfig,
    out_host: *mut *mut EngineHost,
    error: *mut c_char,
    error_capacity: usize,
    factory: Option<ApplicationFactory>,
) -> u32 {
    let write_error = |message: &str| {
        if !error.is_null() && error_capacity > 0 {
            let bytes = message.as_bytes();
            let mut n = bytes.len().min(error_capacity - 1);
            while !message.is_char_boundary(n) {
                n -= 1;
            }
            // SAFETY: the caller provides `error_capacity` writable bytes.
            unsafe {
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), error.cast::<u8>(), n);
                *error.add(n) = 0;
            }
        }
    };
    write_error("");
    if config.is_null() || out_host.is_null() {
        write_error("config and out_host are required");
        return EH_ERR;
    }
    // SAFETY: non-null; the caller owns the config for the call.
    let config = unsafe { *config };
    // SAFETY: the out pointer is writable.
    unsafe { *out_host = std::ptr::null_mut() };
    if config.abi != ENGINE_HOST_ABI || config.size as usize != std::mem::size_of::<EhConfig>() {
        write_error("abi_mismatch");
        return EH_ABI_MISMATCH;
    }
    let Some(_guard) = CallGuard::enter() else {
        return EH_BUSY;
    };
    if PREPARING.swap(true, Ordering::AcqRel) {
        write_error("prepare is already running");
        return EH_BUSY;
    }
    let outcome = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: strings follow the header's contract.
        let copied = match unsafe { read_config(&config) } {
            Ok(copied) => copied,
            Err(message) => {
                write_error(&message);
                return EH_ERR;
            }
        };
        if LIVE.swap(true, Ordering::AcqRel) {
            write_error("host_exists");
            return EH_ERR;
        }
        // A7, T3: the factory is installed on the prepare thread, and again at the binding call.
        let prepared = install_factory(factory).and_then(|()| core::prepare(copied));
        match prepared {
            Ok(prepared) => {
                let state = match prepared {
                    Prepared::LabComplete => State::LabComplete,
                    ready => State::Prepared(Box::new(ready)),
                };
                let handle = Box::new(EngineHost {
                    callbacks: config.callbacks,
                    factory,
                    thread: None,
                    state,
                    panicked: false,
                    last_error: Mutex::new(String::new()),
                    #[cfg(any(test, debug_assertions))]
                    inject_panic: false,
                });
                // SAFETY: the out pointer is writable.
                unsafe { *out_host = Box::into_raw(handle) };
                EH_OK
            }
            Err(message) => {
                LIVE.store(false, Ordering::Release);
                write_error(&message);
                EH_ERR
            }
        }
    }));
    PREPARING.store(false, Ordering::Release);
    outcome.unwrap_or_else(|payload| {
        LIVE.store(false, Ordering::Release);
        write_error(&format!("panic: {}", panic_message(payload.as_ref())));
        EH_ERR
    })
}

/// A8.
///
/// # Safety
/// `handle` stays valid until `detach_surface` returns.
pub unsafe fn attach_surface(
    host: *mut EngineHost,
    kind: u32,
    handle: *mut c_void,
    width_px: u32,
    height_px: u32,
    scale: f32,
) -> u32 {
    // SAFETY: forwarded.
    unsafe {
        with_handle(host, |h| {
            let host = need!(h, live);
            let source = match kind {
                EH_SURFACE_CA_METAL_LAYER | EH_SURFACE_ANDROID_WINDOW => {
                    if handle.is_null() {
                        h.set_error("surface handle is required");
                        return EH_ERR;
                    }
                    SurfaceSource::Raw {
                        kind,
                        handle: handle as usize,
                    }
                }
                EH_SURFACE_HEADLESS => {
                    if !handle.is_null() {
                        h.set_error("EH_SURFACE_HEADLESS takes a NULL handle");
                        return EH_ERR;
                    }
                    SurfaceSource::Headless
                }
                _ => {
                    h.set_error("unknown surface kind");
                    return EH_ERR;
                }
            };
            let result = host.attach_surface(source, [width_px, height_px], f64::from(scale));
            match h.finish(result) {
                Ok(()) => EH_OK,
                Err(status) => status,
            }
        })
    }
}

macro_rules! simple {
    ($(#[$meta:meta])* $name:ident($($arg:ident: $ty:ty),*) => |$h:ident, $host:ident| $body:expr) => {
        $(#[$meta])*
        ///
        /// # Safety
        /// `host` is a handle from `prepare`; pointer arguments follow the header's contract.
        pub unsafe fn $name(host: *mut EngineHost $(, $arg: $ty)*) -> u32 {
            // SAFETY: forwarded.
            unsafe {
                with_handle(host, |$h| {
                    let $host = need!($h, running);
                    let result = $body;
                    match $h.finish(result) {
                        Ok(()) => EH_OK,
                        Err(status) => status,
                    }
                })
            }
        }
    };
}

/// Resets touches and the UI capture like today's resize arm.
///
/// # Safety
/// `host` is a handle from `prepare`.
pub unsafe fn resize(host: *mut EngineHost, width_px: u32, height_px: u32, scale: f32) -> u32 {
    // SAFETY: forwarded.
    unsafe {
        with_handle(host, |h| {
            let host = need!(h, live);
            let result = host.resize([width_px, height_px], f64::from(scale));
            h.finish(result).map_or_else(|status| status, |()| EH_OK)
        })
    }
}
simple!(frame(frame_seconds: f64) => |h, host| host.frame(frame_seconds));
simple!(memory_warning(level: u32) => |h, host| host.memory_warning(level));
simple!(audio(event: u32) => |h, host| host.audio(event));
simple!(clock_changed() => |h, host| host.clock_changed());

/// U1.
///
/// # Safety
/// `host` is a handle from `prepare`.
pub unsafe fn touch(host: *mut EngineHost, id: u64, phase: u32, x_px: f32, y_px: f32) -> u32 {
    // SAFETY: forwarded.
    unsafe {
        with_handle(host, |h| {
            let host = need!(h, running);
            let phase = match phase {
                0 => TouchPhase::Started,
                1 => TouchPhase::Moved,
                2 => TouchPhase::Ended,
                3 => TouchPhase::Cancelled,
                _ => {
                    h.set_error("unknown touch phase");
                    return EH_ERR;
                }
            };
            let result = host.touch(id, phase, [x_px, y_px]);
            h.finish(result).map_or_else(|status| status, |()| EH_OK)
        })
    }
}

/// Safe-area and system-gesture insets, `[left, top, right, bottom]` in surface pixels.
///
/// # Safety
/// Both arrays hold four floats.
pub unsafe fn insets(host: *mut EngineHost, safe_px: *const f32, gesture_px: *const f32) -> u32 {
    // SAFETY: forwarded.
    unsafe {
        with_handle(host, |h| {
            if safe_px.is_null() || gesture_px.is_null() {
                h.set_error("insets require two arrays");
                return EH_ERR;
            }
            let host = need!(h, live);
            // SAFETY: four floats each, per the header (the closure runs inside `unsafe`).
            let (safe, gesture) = (*safe_px.cast::<[f32; 4]>(), *gesture_px.cast::<[f32; 4]>());
            let result = host.insets(safe, gesture);
            h.finish(result).map_or_else(|status| status, |()| EH_OK)
        })
    }
}

/// Valid in every state, including FAULTED [F1].
///
/// # Safety
/// `host` is a handle from `prepare`.
pub unsafe fn detach_surface(host: *mut EngineHost) -> u32 {
    // SAFETY: forwarded.
    unsafe {
        with_handle(host, |h| {
            let Some(host) = h.host() else {
                return EH_ERR;
            };
            let result = host.detach_surface();
            h.finish(result).map_or_else(|status| status, |()| EH_OK)
        })
    }
}

/// L1: `EH_OBSCURED` and unknown values are `EH_ERR`.
///
/// # Safety
/// `host` is a handle from `prepare`.
pub unsafe fn lifecycle(host: *mut EngineHost, state: u32) -> u32 {
    // SAFETY: forwarded.
    unsafe {
        with_handle(host, |h| {
            let Some(os) = OsState::from_u32(state) else {
                h.set_error("lifecycle accepts EH_ACTIVE, EH_INACTIVE or EH_BACKGROUND");
                return EH_ERR;
            };
            let Some(host) = h.host() else {
                return EH_ERR;
            };
            let result = host.lifecycle(os);
            h.finish(result).map_or_else(|status| status, |()| EH_OK)
        })
    }
}

/// Non-frame work in every state [A9].
///
/// # Safety
/// `host` is a handle from `prepare`.
pub unsafe fn poll(host: *mut EngineHost) -> u32 {
    // SAFETY: forwarded.
    unsafe {
        with_handle(host, |h| {
            let Some(host) = h.host() else {
                return EH_ERR;
            };
            let result = host.poll();
            h.finish(result).map_or_else(|status| status, |()| EH_OK)
        })
    }
}

/// B4: one inbound port message, at most 64 KiB.
///
/// # Safety
/// `json` points to `len` bytes.
pub unsafe fn service_event(host: *mut EngineHost, json: *const u8, len: usize) -> u32 {
    // SAFETY: forwarded.
    unsafe {
        with_handle(host, |h| {
            if h.panicked {
                return EH_FAULTED;
            }
            if json.is_null() || len == 0 || len > 64 * 1024 {
                h.set_error("service event must be 1..=65536 bytes");
                return EH_ERR;
            }
            let Some(host) = h.host() else {
                return EH_ERR;
            };
            // SAFETY: `len` readable bytes.
            let bytes = std::slice::from_raw_parts(json, len);
            let result = host.service_event(bytes);
            h.finish(result).unwrap_or_else(|status| status)
        })
    }
}

/// U4.
///
/// # Safety
/// `consumed` is writable.
pub unsafe fn back(host: *mut EngineHost, consumed: *mut bool) -> u32 {
    // SAFETY: forwarded.
    unsafe {
        with_handle(host, |h| {
            if consumed.is_null() {
                h.set_error("consumed is required");
                return EH_ERR;
            }
            let host = need!(h, running);
            let result = host.back();
            match h.finish(result) {
                Ok(value) => {
                    // SAFETY: writable.
                    *consumed = value;
                    EH_OK
                }
                Err(status) => status,
            }
        })
    }
}

/// E1.
///
/// # Safety
/// `environment` is readable.
pub unsafe fn environment(host: *mut EngineHost, environment: *const EhEnvironment) -> u32 {
    // SAFETY: forwarded.
    unsafe {
        with_handle(host, |h| {
            if environment.is_null() {
                h.set_error("environment is required");
                return EH_ERR;
            }
            // SAFETY: readable, per the header.
            let env = *environment;
            if let Err(message) = validate_environment(&env) {
                h.set_error(message);
                return EH_ERR;
            }
            let host = need!(h, live);
            host.environment(&env);
            EH_OK
        })
    }
}

/// F4.
///
/// # Safety
/// `export_dir` is NULL or NUL-terminated.
pub unsafe fn recover(host: *mut EngineHost, action: u32, export_dir: *const c_char) -> u32 {
    // SAFETY: forwarded.
    unsafe {
        with_handle(host, |h| {
            if !matches!(action, EH_RECOVERY_EXPORT_SAVES | EH_RECOVERY_START_NEW) {
                h.set_error("unknown recovery action");
                return EH_ERR;
            }
            // SAFETY: NUL-terminated per the header.
            let dir = match read_opt(export_dir, "export_dir", 4096) {
                Ok(dir) => dir.map(PathBuf::from),
                Err(message) => {
                    h.set_error(message);
                    return EH_ERR;
                }
            };
            if (action == EH_RECOVERY_EXPORT_SAVES) != dir.is_some() {
                h.set_error("export_dir is required for EXPORT_SAVES and forbidden otherwise");
                return EH_ERR;
            }
            let Some(host) = h.host() else {
                return EH_ERR;
            };
            if host.is_running() {
                h.set_error("recover is valid only in FAULTED or RECOVERY");
                return EH_ERR;
            }
            let result = host.recover(action, dir.as_deref());
            h.finish(result).map_or_else(|status| status, |()| EH_OK)
        })
    }
}

/// D4: one lab event of at most 4 KiB.
///
/// # Safety
/// `json` points to `len` bytes.
pub unsafe fn lab_event(host: *mut EngineHost, json: *const u8, len: usize) -> u32 {
    // SAFETY: forwarded.
    unsafe {
        with_handle(host, |h| {
            if json.is_null() || len == 0 || len > 4096 {
                h.set_error("lab event must be 1..=4096 bytes");
                return EH_ERR;
            }
            let host = need!(h, running);
            // SAFETY: `len` readable bytes.
            let bytes = std::slice::from_raw_parts(json, len);
            let result = host.lab_event(bytes);
            h.finish(result).map_or_else(|status| status, |()| EH_OK)
        })
    }
}

/// Copies the last error, truncated and NUL-terminated; returns its full length.
///
/// # Safety
/// `buffer` has `capacity` writable bytes.
pub unsafe fn last_error(host: *const EngineHost, buffer: *mut c_char, capacity: usize) -> usize {
    if host.is_null() || IN_CALL.with(Cell::get) {
        return 0;
    }
    // SAFETY: only the `last_error` field is borrowed, so a concurrent engine-thread call cannot
    // alias it; the field is a `Mutex`.
    let slot = unsafe { &*std::ptr::addr_of!((*host).last_error) };
    let message = slot.lock().map(|m| m.clone()).unwrap_or_default();
    if !buffer.is_null() && capacity > 0 {
        let bytes = message.as_bytes();
        let n = bytes.len().min(capacity - 1);
        // SAFETY: `capacity` writable bytes.
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), buffer.cast::<u8>(), n);
            *buffer.add(n) = 0;
        }
    }
    message.len()
}

/// A10. From another thread than the bound one it logs and leaks rather than race.
///
/// # Safety
/// `host` is a handle from `prepare` (or NULL) and is invalid after the call.
pub unsafe fn destroy(host: *mut EngineHost) {
    if host.is_null() {
        return;
    }
    let Some(_guard) = CallGuard::enter() else {
        return;
    };
    // SAFETY: a handle from `prepare`.
    let bound = unsafe { (*host).thread };
    if bound.is_some_and(|thread| thread != std::thread::current().id()) {
        eprintln!("engine_host_destroy: called from a thread other than the engine thread; leaked");
        return;
    }
    // SAFETY: the handle is Box-allocated by `prepare` and ownership returns here.
    let mut handle = unsafe { Box::from_raw(host) };
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if let State::Live(host) = &mut handle.state {
            host.destroy();
        }
    }));
    drop(handle);
    LIVE.store(false, Ordering::Release);
}

/// Test hook (not part of the ABI): the next ABI call on `host` panics, in the binding call when it
/// is the first call and inside its closure otherwise, so the A11 path (`EH_FAULTED` plus
/// `fault("panic")`) can be exercised.
#[doc(hidden)]
#[cfg(any(test, debug_assertions))]
pub unsafe fn debug_inject_panic(host: *mut EngineHost) {
    // SAFETY: a live handle.
    unsafe { (*host).inject_panic = true };
}

/// Test hook (not part of the ABI): one engine log line through the C1 bounds.
#[doc(hidden)]
#[cfg(any(test, debug_assertions))]
pub unsafe fn debug_log(host: *mut EngineHost, level: u32, message: &str) {
    // SAFETY: a live handle on its engine thread.
    if let State::Live(host) = unsafe { &mut (*host).state } {
        host.debug_log(level, message);
    }
}

/// Test hook (not part of the ABI): the development report, as `mobile-report.json` would hold it.
#[doc(hidden)]
pub unsafe fn debug_report(host: *mut EngineHost) -> Option<serde_json::Value> {
    // SAFETY: a live handle on its engine thread.
    match unsafe { &mut (*host).state } {
        State::Live(host) => Some(host.debug_report()),
        _ => None,
    }
}

/// Test hook (not part of the ABI): whether the latest frame returned at a resource readiness
/// wait (EN-35), which the dev route follows at once.
#[doc(hidden)]
pub unsafe fn debug_frame_loading(host: *mut EngineHost) -> Option<bool> {
    // SAFETY: a live handle on its engine thread.
    match unsafe { &(*host).state } {
        State::Live(host) => Some(host.frame_loading()),
        _ => None,
    }
}

/// Test hook (not part of the ABI, Rust-only, absent from the header): destroy the live renderer's
/// GPU device, which `RenderStatus` reports as `Lost` from then on.
#[doc(hidden)]
pub unsafe fn debug_lose_device(host: *mut EngineHost) {
    // SAFETY: a live handle on its engine thread.
    if let State::Live(host) = unsafe { &mut (*host).state } {
        host.debug_lose_device();
    }
}

/// Test hook (not part of the ABI): make the next `count` re-admissions after a loss fail, as if
/// the new GPU device could not be created.
#[doc(hidden)]
pub unsafe fn debug_fail_readmissions(host: *mut EngineHost, count: u32) {
    // SAFETY: a live handle on its engine thread.
    if let State::Live(host) = unsafe { &mut (*host).state } {
        host.debug_fail_readmissions(count);
    }
}

/// Test hook (not part of the ABI): whether a window adapter keeps requesting frames, which it
/// must do while devices are present or a failed re-admission waits for its retry.
#[doc(hidden)]
pub unsafe fn debug_has_devices(host: *mut EngineHost) -> bool {
    // SAFETY: a live handle on its engine thread.
    match unsafe { &(*host).state } {
        State::Live(host) => host.has_devices(),
        _ => false,
    }
}

/// Test hook (not part of the ABI): treat a provider overlay as open (`true`) or closed, which
/// derives or leaves OBSCURED (L3). Returns whether the transition ran.
#[doc(hidden)]
pub unsafe fn debug_force_overlay(host: *mut EngineHost, open: bool) -> bool {
    // SAFETY: a live handle on its engine thread.
    match unsafe { &mut (*host).state } {
        State::Live(host) => host.debug_force_overlay(open).is_ok(),
        _ => false,
    }
}

/// Test hook (not part of the ABI, B10): rebuild a PREPARED handle's platform services before
/// the binding call. `json` is `{"policy"?: <MockPolicy>, "platform"?: <platform.json>,
/// "utc_ms"?: u64}`: with `policy` the shared `MockProvider` runs on `Platform::Mock` with the
/// `platform` bindings (required); without it the `PortProvider` stays and the services resolve
/// bindings for Android (`platform`, else the packaged `player/platform.json`). Returns false if
/// the handle is not PREPARED or any part is invalid.
#[doc(hidden)]
pub unsafe fn debug_platform_mock(host: *mut EngineHost, json: &str) -> bool {
    // SAFETY: a handle from `prepare`, before its binding call, on the calling thread.
    let handle = unsafe { &mut *host };
    match &mut handle.state {
        State::Prepared(prepared) => match prepared.debug_platform_mock(json) {
            Ok(()) => true,
            Err(error) => {
                handle.set_error(error);
                false
            }
        },
        _ => false,
    }
}

/// Test hook (not part of the ABI): record frame-stage calls (H1-H17) and drain them.
#[doc(hidden)]
pub unsafe fn debug_stages(host: *mut EngineHost, enable: bool) -> Vec<&'static str> {
    // SAFETY: a live handle on its engine thread.
    match unsafe { &mut (*host).state } {
        State::Live(host) => host.debug_stages(enable),
        _ => Vec::new(),
    }
}

/// W1: the twenty `engine_host_*` symbols. The wrapper crate (or the embed driver) expands this
/// once; `engine_desktop` itself defines no `#[no_mangle]` ABI symbol. `$factory` is an
/// `Option<engine_runtime::ApplicationFactory>`.
#[macro_export]
macro_rules! engine_host_exports {
    ($factory:expr) => {
        #[unsafe(no_mangle)]
        pub extern "C" fn engine_host_abi_version() -> u32 {
            $crate::native::mobile::ffi::abi_version()
        }
        /// # Safety
        /// See `hosts/abi/engine_host.h`.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn engine_host_prepare(
            config: *const $crate::native::mobile::ffi::EhConfig,
            out_host: *mut *mut $crate::native::mobile::ffi::EngineHost,
            error: *mut ::core::ffi::c_char,
            error_capacity: usize,
        ) -> u32 {
            unsafe {
                $crate::native::mobile::ffi::prepare(
                    config,
                    out_host,
                    error,
                    error_capacity,
                    $factory,
                )
            }
        }
        /// # Safety
        /// See `hosts/abi/engine_host.h`.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn engine_host_attach_surface(
            host: *mut $crate::native::mobile::ffi::EngineHost,
            kind: u32,
            handle: *mut ::core::ffi::c_void,
            width_px: u32,
            height_px: u32,
            scale: f32,
        ) -> u32 {
            unsafe {
                $crate::native::mobile::ffi::attach_surface(
                    host, kind, handle, width_px, height_px, scale,
                )
            }
        }
        /// # Safety
        /// See `hosts/abi/engine_host.h`.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn engine_host_resize(
            host: *mut $crate::native::mobile::ffi::EngineHost,
            width_px: u32,
            height_px: u32,
            scale: f32,
        ) -> u32 {
            unsafe { $crate::native::mobile::ffi::resize(host, width_px, height_px, scale) }
        }
        /// # Safety
        /// See `hosts/abi/engine_host.h`.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn engine_host_insets(
            host: *mut $crate::native::mobile::ffi::EngineHost,
            safe_px: *const f32,
            gesture_px: *const f32,
        ) -> u32 {
            unsafe { $crate::native::mobile::ffi::insets(host, safe_px, gesture_px) }
        }
        /// # Safety
        /// See `hosts/abi/engine_host.h`.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn engine_host_detach_surface(
            host: *mut $crate::native::mobile::ffi::EngineHost,
        ) -> u32 {
            unsafe { $crate::native::mobile::ffi::detach_surface(host) }
        }
        /// # Safety
        /// See `hosts/abi/engine_host.h`.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn engine_host_lifecycle(
            host: *mut $crate::native::mobile::ffi::EngineHost,
            state: u32,
        ) -> u32 {
            unsafe { $crate::native::mobile::ffi::lifecycle(host, state) }
        }
        /// # Safety
        /// See `hosts/abi/engine_host.h`.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn engine_host_touch(
            host: *mut $crate::native::mobile::ffi::EngineHost,
            id: u64,
            phase: u32,
            x_px: f32,
            y_px: f32,
        ) -> u32 {
            unsafe { $crate::native::mobile::ffi::touch(host, id, phase, x_px, y_px) }
        }
        /// # Safety
        /// See `hosts/abi/engine_host.h`.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn engine_host_frame(
            host: *mut $crate::native::mobile::ffi::EngineHost,
            frame_seconds: f64,
        ) -> u32 {
            unsafe { $crate::native::mobile::ffi::frame(host, frame_seconds) }
        }
        /// # Safety
        /// See `hosts/abi/engine_host.h`.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn engine_host_poll(
            host: *mut $crate::native::mobile::ffi::EngineHost,
        ) -> u32 {
            unsafe { $crate::native::mobile::ffi::poll(host) }
        }
        /// # Safety
        /// See `hosts/abi/engine_host.h`.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn engine_host_service_event(
            host: *mut $crate::native::mobile::ffi::EngineHost,
            json: *const u8,
            len: usize,
        ) -> u32 {
            unsafe { $crate::native::mobile::ffi::service_event(host, json, len) }
        }
        /// # Safety
        /// See `hosts/abi/engine_host.h`.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn engine_host_back(
            host: *mut $crate::native::mobile::ffi::EngineHost,
            consumed: *mut bool,
        ) -> u32 {
            unsafe { $crate::native::mobile::ffi::back(host, consumed) }
        }
        /// # Safety
        /// See `hosts/abi/engine_host.h`.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn engine_host_memory_warning(
            host: *mut $crate::native::mobile::ffi::EngineHost,
            level: u32,
        ) -> u32 {
            unsafe { $crate::native::mobile::ffi::memory_warning(host, level) }
        }
        /// # Safety
        /// See `hosts/abi/engine_host.h`.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn engine_host_environment(
            host: *mut $crate::native::mobile::ffi::EngineHost,
            environment: *const $crate::native::mobile::ffi::EhEnvironment,
        ) -> u32 {
            unsafe { $crate::native::mobile::ffi::environment(host, environment) }
        }
        /// # Safety
        /// See `hosts/abi/engine_host.h`.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn engine_host_audio(
            host: *mut $crate::native::mobile::ffi::EngineHost,
            event: u32,
        ) -> u32 {
            unsafe { $crate::native::mobile::ffi::audio(host, event) }
        }
        /// # Safety
        /// See `hosts/abi/engine_host.h`.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn engine_host_clock_changed(
            host: *mut $crate::native::mobile::ffi::EngineHost,
        ) -> u32 {
            unsafe { $crate::native::mobile::ffi::clock_changed(host) }
        }
        /// # Safety
        /// See `hosts/abi/engine_host.h`.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn engine_host_recover(
            host: *mut $crate::native::mobile::ffi::EngineHost,
            action: u32,
            export_dir: *const ::core::ffi::c_char,
        ) -> u32 {
            unsafe { $crate::native::mobile::ffi::recover(host, action, export_dir) }
        }
        /// # Safety
        /// See `hosts/abi/engine_host.h`.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn engine_host_lab_event(
            host: *mut $crate::native::mobile::ffi::EngineHost,
            json: *const u8,
            len: usize,
        ) -> u32 {
            unsafe { $crate::native::mobile::ffi::lab_event(host, json, len) }
        }
        /// # Safety
        /// See `hosts/abi/engine_host.h`.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn engine_host_last_error(
            host: *const $crate::native::mobile::ffi::EngineHost,
            buffer: *mut ::core::ffi::c_char,
            capacity: usize,
        ) -> usize {
            unsafe { $crate::native::mobile::ffi::last_error(host, buffer, capacity) }
        }
        /// # Safety
        /// See `hosts/abi/engine_host.h`.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn engine_host_destroy(
            host: *mut $crate::native::mobile::ffi::EngineHost,
        ) {
            unsafe { $crate::native::mobile::ffi::destroy(host) }
        }
        $crate::__engine_host_jni!($factory);
        // android-activity needs `android_main` to link while the winit host exists (W1).
        #[cfg(target_os = "android")]
        #[unsafe(no_mangle)]
        fn android_main(app: $crate::native::mobile::AndroidApp) {
            $crate::native::mobile::android_entry(app, $factory);
        }
    };
}
