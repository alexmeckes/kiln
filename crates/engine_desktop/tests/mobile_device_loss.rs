//! Device loss, surface release, audio and memory events, and the development-report gate of
//! `docs/mobile-hosts.md` (M6, L5, L8, F2 `device_lost`, D1), driven through the real exported
//! `engine_host_*` functions on the macOS embed configuration (`EH_PLATFORM_DESKTOP`,
//! `EH_SURFACE_HEADLESS`). Rendering needs a Metal device and an audio output, like every
//! native-player check.
#![allow(clippy::missing_safety_doc)]
#[path = "../../engine_runtime/examples/support/native_player.rs"]
pub mod fixture;

engine_desktop::engine_host_exports!(Some(application));

/// Set under `serial` before writing content and preparing, the factory also registers
/// a two-version `ProgressContract` and the platform plugin (as `services_tests.rs` does), so the
/// save jobs write progress slots and the commit barrier sees durable views. Off, it is the shared
/// fixture unchanged.
pub static PROGRESS_CONTRACT: AtomicBool = AtomicBool::new(false);
pub const PROGRESS_GAME: &str = "fixture.mobile-progress";
const PROGRESS_RESOURCE: &str = "fixture.progress@1";

#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Progress {
    pub level: u32,
}
fn validate_progress(value: &Progress) -> Result<(), String> {
    if value.level <= 1000 {
        Ok(())
    } else {
        Err("level exceeds its bound".into())
    }
}
fn capture_progress(world: &engine_core::EngineWorld) -> Result<Progress, String> {
    world
        .resource::<Progress>()
        .cloned()
        .ok_or_else(|| "missing progress".into())
}
fn resume_progress(value: &Progress) -> Result<ProgressResources, String> {
    let mut resources = ProgressResources::new();
    resources.insert(PROGRESS_RESOURCE, value.clone())?;
    Ok(resources)
}
fn validate_v1(value: &Value) -> Result<(), String> {
    if value.as_object().is_some_and(|v| v.len() == 1) && value["stage"].as_u64().is_some() {
        Ok(())
    } else {
        Err("v1 requires a stage".into())
    }
}
/// The test factory: the shared fixture, plus the contract and the platform plugin when
/// `PROGRESS_CONTRACT` is set.
pub fn application() -> Result<engine_core::EngineBuilder, String> {
    let mut builder = fixture::application()?;
    if PROGRESS_CONTRACT.load(Ordering::SeqCst) {
        builder.register_resource(PROGRESS_RESOURCE, Progress::default(), validate_progress)?;
        let mut contract = ProgressContract::new::<Progress>(
            PROGRESS_GAME,
            2,
            json!({"type":"object","version":2}),
            validate_progress,
            capture_progress,
            resume_progress,
        )?;
        contract.add_migration(1, json!({"type":"object","version":1}), validate_v1, |v| {
            Ok(json!({"level": v["stage"]}))
        })?;
        builder.register_progress(contract)?;
        let mut manifest = engine_platform::manifest::PlatformManifest::default();
        if REWARD_PLACEMENT.load(Ordering::SeqCst) {
            manifest
                .placements
                .push(engine_platform::manifest::Placement {
                    key: PLACEMENT.into(),
                    format: engine_platform::wire::AdFormat::Rewarded,
                });
        }
        engine_platform::install(&mut builder, manifest)?;
    }
    if ADS_SHOW.load(Ordering::SeqCst) {
        builder.add_system(
            engine_core::SystemDescriptor::new("fixture.ads_show"),
            |world, tick| {
                if tick.input.action("confirm") > 0.5 {
                    // A show already pending (or no platform plugin) is not this fixture's error.
                    let _ = engine_platform::api::request(
                        world,
                        engine_platform::wire::PlatformRequest::AdsShow {
                            format: engine_platform::wire::AdFormat::Rewarded,
                            placement: PLACEMENT.into(),
                        },
                        None,
                    );
                }
                Ok(())
            },
        )?;
    }
    if FAIL_STEP.load(Ordering::SeqCst) {
        builder.add_system(
            engine_core::SystemDescriptor::new("fixture.fail_step"),
            |_, tick| {
                if tick.input.action("modal_open") > 0.5 {
                    Err("fixture: the step fails".into())
                } else {
                    Ok(())
                }
            },
        )?;
    }
    Ok(builder)
}
/// While set (under `serial`), the factory adds a system that requests
/// `ads.show {rewarded, PLACEMENT}` while `confirm` (the Native button) is pressed.
pub static ADS_SHOW: AtomicBool = AtomicBool::new(false);
/// While set (under `serial`), the factory adds a system whose step fails while
/// `modal_open` (the Open modal button) is pressed.
pub static FAIL_STEP: AtomicBool = AtomicBool::new(false);
/// With `PROGRESS_CONTRACT`, the manifest also declares one rewarded placement, so a
/// journaled `ads.reward` for it is a real grant. Off, the manifest is unchanged.
pub static REWARD_PLACEMENT: AtomicBool = AtomicBool::new(false);
pub const PLACEMENT: &str = "audit_reward";
/// Sets `REWARD_PLACEMENT` until dropped.
pub struct PlacementOn;
pub fn placement_on() -> PlacementOn {
    REWARD_PLACEMENT.store(true, Ordering::SeqCst);
    PlacementOn
}
impl Drop for PlacementOn {
    fn drop(&mut self) {
        REWARD_PLACEMENT.store(false, Ordering::SeqCst);
    }
}
/// Sets `PROGRESS_CONTRACT` until dropped.
pub struct ContractOn;
pub fn contract_on() -> ContractOn {
    PROGRESS_CONTRACT.store(true, Ordering::SeqCst);
    ContractOn
}
impl Drop for ContractOn {
    fn drop(&mut self) {
        PROGRESS_CONTRACT.store(false, Ordering::SeqCst);
    }
}

use engine_core::progress::{ProgressContract, ProgressResources};
use engine_desktop::native::mobile::ffi::{
    EhCallbacks, EhClockSample, EhConfig, EngineHost, debug_fail_readmissions, debug_force_overlay,
    debug_has_devices, debug_lose_device, debug_report,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    ffi::{CString, c_char, c_void},
    path::{Path, PathBuf},
    ptr,
    sync::{
        Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering},
    },
};

const EH_OK: u32 = 0;
const EH_ERR: u32 = 1;
const EH_FAULTED: u32 = 3;
const EH_ACTIVE: u32 = 0;
const EH_INACTIVE: u32 = 1;
const EH_BACKGROUND: u32 = 3;
const EH_SURFACE_HEADLESS: u32 = 3;
const EH_FLAG_DEV_DIAGNOSTICS: u32 = 1;
const EH_RECOVERY_RESTART: u32 = 1;
const EH_AUDIO_INTERRUPTED: u32 = 0;
const EH_AUDIO_RESUMED: u32 = 1;
const EH_AUDIO_ROUTE_CHANGED: u32 = 2;

/// A6 allows one live handle per process, and tests share a process.
static SERIAL: Mutex<()> = Mutex::new(());
pub fn serial() -> MutexGuard<'static, ()> {
    SERIAL
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[derive(Default)]
struct Shell {
    faults: Mutex<Vec<(String, u32)>>,
    /// The preferred rate of every `set_frame_rate` call.
    rates: Mutex<Vec<f32>>,
}
unsafe fn shell<'a>(user: *mut c_void) -> &'a Shell {
    unsafe { &*(user as *const Shell) }
}
unsafe fn text(pointer: *const c_char) -> String {
    unsafe { std::ffi::CStr::from_ptr(pointer) }
        .to_string_lossy()
        .into_owned()
}
unsafe extern "C" fn on_log(_: *mut c_void, _: u32, _: *const c_char) {}
unsafe extern "C" fn on_fault(
    user: *mut c_void,
    code: *const c_char,
    _: *const c_char,
    options: u32,
) {
    unsafe {
        shell(user)
            .faults
            .lock()
            .unwrap()
            .push((text(code), options))
    };
}
unsafe extern "C" fn on_host_state(_: *mut c_void, _: u32) {}
unsafe extern "C" fn on_rate(user: *mut c_void, _: f32, _: f32, preferred: f32) {
    unsafe { shell(user).rates.lock().unwrap().push(preferred) };
}
unsafe extern "C" fn on_request(_: *mut c_void, _: *const c_char, _: *const u8, _: usize) {}
unsafe extern "C" fn on_clock(_: *mut c_void, out: *mut EhClockSample) -> bool {
    let out = unsafe { &mut *out };
    out.utc_ms = 1_793_000_000_000;
    out.monotonic_ms = 5000;
    out.utc_offset_min = -420;
    for (slot, byte) in out
        .boot_id
        .iter_mut()
        .zip(b"c0ffee00-0000-4000-8000-000000000000\0")
    {
        *slot = *byte as c_char;
    }
    true
}
unsafe extern "C" fn on_wake(_: *mut c_void) {}

fn hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
/// A native content package for the engine-only fixture application (no authored audio asset).
fn write_content(root: &Path) {
    let player = root.join("player");
    std::fs::create_dir_all(&player).unwrap();
    let mut scene = fixture::scene(&"a".repeat(64));
    scene.entities.remove(fixture::AUDIO);
    let simulation =
        engine_runtime::Simulation::from_builder(application().unwrap(), scene.clone(), 1).unwrap();
    let files = [
        ("scene.json", serde_json::to_vec(&scene).unwrap()),
        ("assets.index.json", b"[]".to_vec()),
        (
            "export-manifest.json",
            serde_json::to_vec(&json!({"format_version":1,"package_kind":"native_content","entry_kind":"scene","game_module_bindings":{"catalog":simulation.engine().catalog()}})).unwrap(),
        ),
    ];
    let mut payloads = Vec::new();
    for (path, bytes) in &files {
        std::fs::write(player.join(path), bytes).unwrap();
        payloads.push(json!({"path":path,"bytes":bytes.len(),"sha256":hash(bytes)}));
    }
    std::fs::write(
        root.join("desktop.json"),
        serde_json::to_vec(&json!({"format":"engine-desktop","version":1,"app_id":"com.engine.mobile-loss","app_name":"Mobile Loss","app_version":"1.0.0","backend":"native","width":390,"height":844,"payloads":payloads})).unwrap(),
    )
    .unwrap();
}

struct Harness {
    _dir: tempfile::TempDir,
    data: PathBuf,
    shell: Box<Shell>,
    strings: Vec<CString>,
    config: EhConfig,
}
impl Harness {
    /// `flags` is `EhConfig.flags`: 0 is a release build, `EH_FLAG_DEV_DIAGNOSTICS` a development one.
    fn new(flags: u32) -> Self {
        let dir = tempfile::tempdir().unwrap();
        // The package verifier forbids symlinks (/var is one on macOS).
        let base = dir.path().canonicalize().unwrap();
        let content = base.join("content");
        write_content(&content);
        let data = base.join("data");
        let mut harness = Self {
            _dir: dir,
            data: data.clone(),
            shell: Box::default(),
            strings: Vec::new(),
            // SAFETY: an all-zero `EhConfig` (null pointers, no callbacks) is valid.
            config: unsafe { std::mem::zeroed() },
        };
        harness.config.abi = 1;
        harness.config.size = std::mem::size_of::<EhConfig>() as u32;
        harness.config.platform = 3;
        harness.config.device_class = 1;
        harness.config.flags = flags;
        harness.config.build = 1;
        harness.config.environment.text_scale_percent = 100;
        harness.config.data_dir = harness.cstr(data.to_str().unwrap());
        harness.config.content_dir = harness.cstr(content.to_str().unwrap());
        harness.config.app_version = harness.cstr("0.1.0");
        harness.config.os_version = harness.cstr("macOS 27.0");
        harness.config.device_model = harness.cstr("embed-driver");
        harness.config.locale = harness.cstr("en-US");
        harness.config.modules_json = harness.cstr(r#"{"modules":[]}"#);
        harness.config.callbacks = EhCallbacks {
            user: &*harness.shell as *const Shell as *mut c_void,
            log: Some(on_log),
            fault: Some(on_fault),
            host_state: Some(on_host_state),
            set_frame_rate: Some(on_rate),
            service_request: Some(on_request),
            read_clock: Some(on_clock),
            wake: Some(on_wake),
        };
        harness
    }
    fn cstr(&mut self, text: &str) -> *const c_char {
        self.strings.push(CString::new(text).unwrap());
        self.strings.last().unwrap().as_ptr()
    }
    /// Prepare, bind with a poll, attach a headless portrait surface and go ACTIVE.
    fn running(&self) -> *mut EngineHost {
        let mut host = ptr::null_mut();
        let mut error = [0 as c_char; 256];
        let status =
            unsafe { engine_host_prepare(&self.config, &mut host, error.as_mut_ptr(), 256) };
        assert_eq!(status, EH_OK, "{}", unsafe { text(error.as_ptr()) });
        unsafe {
            assert_eq!(engine_host_poll(host), EH_OK);
            assert_eq!(
                engine_host_attach_surface(
                    host,
                    EH_SURFACE_HEADLESS,
                    ptr::null_mut(),
                    780,
                    1688,
                    2.
                ),
                EH_OK
            );
            assert_eq!(engine_host_lifecycle(host, EH_ACTIVE), EH_OK);
        }
        host
    }
    fn faults(&self) -> Vec<(String, u32)> {
        self.shell.faults.lock().unwrap().clone()
    }
    fn report_file(&self) -> PathBuf {
        self.data.join("mobile-report.json")
    }
    /// Files the save store wrote.
    fn saved_files(&self) -> usize {
        fn count(path: &Path) -> usize {
            std::fs::read_dir(path).map_or(0, |entries| {
                entries
                    .flatten()
                    .map(|entry| {
                        if entry.path().is_dir() {
                            count(&entry.path())
                        } else {
                            1
                        }
                    })
                    .sum()
            })
        }
        count(&self.data.join("saves"))
    }
}
fn last_error(host: *mut EngineHost) -> String {
    let mut buffer = [0 as c_char; 256];
    unsafe { engine_host_last_error(host, buffer.as_mut_ptr(), 256) };
    unsafe { text(buffer.as_ptr()) }
}
/// One frame at host time `t` seconds; returns its status.
fn frame(host: *mut EngineHost, t: f64) -> u32 {
    unsafe { engine_host_frame(host, t) }
}
fn frames(host: *mut EngineHost, from: f64, count: usize, dt: f64) -> f64 {
    let mut t = from;
    for _ in 0..count {
        t += dt;
        assert_eq!(frame(host, t), EH_OK, "{}", last_error(host));
    }
    t
}
fn report(host: *mut EngineHost) -> Value {
    unsafe { debug_report(host) }.expect("a live host")
}
/// Frames until the renderer that an admission started is open (it takes one slice per callback).
fn open_renderer(host: *mut EngineHost, mut t: f64) -> f64 {
    for _ in 0..100 {
        if !report(host)["renderer"].is_null() {
            return t;
        }
        t = frames(host, t, 1, 0.05);
    }
    panic!("the renderer never opened");
}
/// Lose the GPU device, then run the two frames a recovery takes (re-admit, then draw) starting
/// at host time `at` seconds. Returns the time of the last frame.
fn lose_and_recover(host: *mut EngineHost, at: f64) -> f64 {
    unsafe { debug_lose_device(host) };
    assert_eq!(frame(host, at), EH_OK, "{}", last_error(host));
    frames(host, at, 2, 0.05)
}
/// Advance at 60 Hz until the simulation reaches `tick`, calling `hook` once per tick value
/// before the frame that leaves it (a frozen recovery frame does not repeat the hook).
fn run_to_tick(
    host: *mut EngineHost,
    t: &mut f64,
    tick: u64,
    mut hook: impl FnMut(*mut EngineHost, u64),
) {
    let mut hooked = None;
    for _ in 0..1000 {
        let now = report(host)["tick"].as_u64().unwrap();
        if now == tick {
            return;
        }
        assert!(now < tick, "overshot tick {tick}: at {now}");
        if hooked != Some(now) {
            hooked = Some(now);
            hook(host, now);
        }
        *t = frames(host, *t, 1, 1. / 60.);
    }
    panic!("never reached tick {tick}");
}

#[test]
fn three_losses_in_60s_recover() {
    let _serial = serial();
    let harness = Harness::new(EH_FLAG_DEV_DIAGNOSTICS);
    let host = harness.running();
    let mut t = frames(host, 10., 20, 0.05);
    let tick = report(host)["tick"].as_u64().unwrap();
    assert!(tick > 0);
    for loss in 1..=3u64 {
        t = lose_and_recover(host, t + 1.);
        let now = report(host);
        assert_eq!(now["device_loss"]["total"], loss);
        assert_eq!(now["device_loss"]["recoveries_in_window"], loss);
        // A new renderer drew the frame after the loss (its own frame count restarted).
        assert!(now["renderer"].is_object(), "{now}");
        assert!(now["presented_frames"].as_u64().unwrap() <= 2, "{now}");
        assert_eq!(now["error"], Value::Null);
        // Re-admission drops the UI raster cache so the new renderer gets a full upload.
        assert_eq!(now["ui"]["invalidations"], loss, "{now}");
        assert!(harness.faults().is_empty());
    }
    t = frames(host, t, 20, 0.05);
    assert!(report(host)["tick"].as_u64().unwrap() > tick, "{t}");
    unsafe { engine_host_destroy(host) };
}

#[test]
fn fourth_loss_in_60s_faults_after_saving() {
    let _serial = serial();
    let _contract = contract_on();
    let harness = Harness::new(EH_FLAG_DEV_DIAGNOSTICS);
    let host = harness.running();
    let mut t = frames(host, 10., 20, 0.05);
    for _ in 0..3 {
        t = lose_and_recover(host, t + 1.);
    }
    t = frames(host, t, 20, 0.05);
    assert!(harness.faults().is_empty());
    // Nothing has left ACTIVE yet, so no slot was written yet.
    let before = harness.saved_files();
    unsafe { debug_lose_device(host) };
    assert_eq!(frame(host, t + 1.), EH_FAULTED);
    // The slot was written before the fault, and the fault carries RESTART (F2).
    assert!(harness.saved_files() > before);
    // MH-07: the drained job wrote the progress `auto` slot too.
    let auto = format!("desktop:com.engine.mobile-loss:progress:{PROGRESS_GAME}:auto");
    let auto = harness
        .data
        .join("saves")
        .join(format!("{}.json", hash(auto.as_bytes())));
    assert!(auto.is_file(), "no progress auto slot");
    assert_eq!(
        harness.faults(),
        [("device_lost".to_owned(), EH_RECOVERY_RESTART)]
    );
    let faulted = report(host);
    assert_eq!(faulted["device_loss"]["total"], 4);
    assert!(faulted["renderer"].is_null(), "devices were released");
    assert_eq!(unsafe { engine_host_poll(host) }, EH_OK);
    assert_eq!(frame(host, t + 2.), EH_FAULTED);
    unsafe { engine_host_destroy(host) };
    // The shell restarts: the saved exact state is what the fault left.
    let host = harness.running();
    let relaunched = report(host);
    assert_eq!(relaunched["loaded_save"], true);
    assert_eq!(
        relaunched["restored_checkpoint_hash"],
        faulted["checkpoint_hash"]
    );
    unsafe { engine_host_destroy(host) };
}

#[test]
fn failed_readmission_is_retried_until_terminal() {
    let _serial = serial();
    let harness = Harness::new(EH_FLAG_DEV_DIAGNOSTICS);
    let host = harness.running();
    let t = frames(host, 10., 20, 0.05);
    // The loss is counted, then the failed re-admission is counted as a second loss (L8).
    unsafe { debug_fail_readmissions(host, 1) };
    unsafe { debug_lose_device(host) };
    assert_eq!(frame(host, t + 1.), EH_OK, "{}", last_error(host));
    let parked = report(host);
    assert_eq!(parked["device_loss"]["total"], 2, "{parked}");
    assert!(parked["renderer"].is_null(), "{parked}");
    // The window adapter only requests frames while this holds, and H5 retries only in a frame.
    assert!(unsafe { debug_has_devices(host) });
    // The retry is not a new loss.
    let t = frames(host, t + 1., 2, 0.05);
    let back = report(host);
    assert_eq!(back["device_loss"]["total"], 2, "{back}");
    assert!(back["renderer"].is_object(), "{back}");
    assert!(harness.faults().is_empty());
    // Loss three recovers, its failed re-admission is the fourth loss in the window: terminal.
    unsafe { debug_fail_readmissions(host, u32::MAX) };
    unsafe { debug_lose_device(host) };
    assert_eq!(frame(host, t + 1.), EH_FAULTED);
    assert_eq!(
        harness.faults(),
        [("device_lost".to_owned(), EH_RECOVERY_RESTART)]
    );
    assert_eq!(report(host)["device_loss"]["total"], 4);
    assert!(!unsafe { debug_has_devices(host) });
    unsafe { engine_host_destroy(host) };
}

#[test]
fn window_slides() {
    let _serial = serial();
    let harness = Harness::new(EH_FLAG_DEV_DIAGNOSTICS);
    let host = harness.running();
    frames(host, 90., 10, 0.05);
    // Losses seen at 100 s, 120 s and 140 s; the next at 161 s finds the first one expired.
    for at in [100., 120., 140.] {
        lose_and_recover(host, at);
    }
    assert_eq!(report(host)["device_loss"]["recoveries_in_window"], 3);
    lose_and_recover(host, 161.);
    let now = report(host);
    assert_eq!(now["device_loss"]["total"], 4);
    assert_eq!(now["device_loss"]["recoveries_in_window"], 3);
    assert!(harness.faults().is_empty(), "{:?}", harness.faults());
    assert_eq!(report(host)["error"], Value::Null);
    unsafe { engine_host_destroy(host) };
}

#[test]
fn obscured_detach_keeps_device() {
    let _serial = serial();
    let harness = Harness::new(EH_FLAG_DEV_DIAGNOSTICS);
    let host = harness.running();
    let t = frames(host, 10., 20, 0.05);
    let before = report(host);
    assert!(before["renderer"].is_object());
    // An overlay obscures the game; the surface goes away; the renderer is the same object.
    assert!(unsafe { debug_force_overlay(host, true) });
    assert_eq!(report(host)["effective_state"], "obscured");
    assert_eq!(unsafe { engine_host_detach_surface(host) }, EH_OK);
    let detached = report(host);
    assert!(
        detached["renderer"].is_object(),
        "OBSCURED keeps the device"
    );
    assert_eq!(detached["resumes"], before["resumes"]);
    assert_eq!(
        unsafe {
            engine_host_attach_surface(host, EH_SURFACE_HEADLESS, ptr::null_mut(), 780, 1688, 2.)
        },
        EH_OK
    );
    assert!(unsafe { debug_force_overlay(host, false) });
    frames(host, t, 10, 0.05);
    let after = report(host);
    assert_eq!(after["effective_state"], "active");
    assert_eq!(after["resumes"], before["resumes"], "the renderer was kept");
    assert!(
        after["presented_frames"].as_u64() > before["presented_frames"].as_u64(),
        "{before} {after}"
    );
    // Outside OBSCURED a detach keeps the device too.
    assert_eq!(unsafe { engine_host_detach_surface(host) }, EH_OK);
    let detached = report(host);
    assert!(detached["renderer"].is_object(), "{detached}");
    assert_eq!(detached["renderer_creations"], 1);
    unsafe { engine_host_destroy(host) };
}

fn lifecycle(host: *mut EngineHost, state: u32) {
    assert_eq!(
        unsafe { engine_host_lifecycle(host, state) },
        EH_OK,
        "{}",
        last_error(host)
    );
}
fn detach(host: *mut EngineHost) {
    assert_eq!(unsafe { engine_host_detach_surface(host) }, EH_OK);
}
fn attach(host: *mut EngineHost, width: u32, height: u32) {
    let status = unsafe {
        engine_host_attach_surface(
            host,
            EH_SURFACE_HEADLESS,
            ptr::null_mut(),
            width,
            height,
            2.,
        )
    };
    assert_eq!(status, EH_OK, "{}", last_error(host));
}

#[test]
fn home_round_trip_keeps_the_renderer() {
    let _serial = serial();
    let harness = Harness::new(EH_FLAG_DEV_DIAGNOSTICS);
    let host = harness.running();
    let mut t = frames(host, 10., 20, 0.05);
    let resumes = report(host)["resumes"].as_u64().unwrap();
    assert_eq!(report(host)["renderer_creations"], 1);
    // The Android order: the surface goes before BACKGROUND and returns after INACTIVE.
    lifecycle(host, EH_INACTIVE);
    detach(host);
    lifecycle(host, EH_BACKGROUND);
    let background = report(host);
    lifecycle(host, EH_INACTIVE);
    attach(host, 720, 1600);
    let attached = report(host);
    assert_eq!(attached["renderer_creations"], 1, "{attached}");
    assert_eq!(attached["checkpoint_hash"], background["checkpoint_hash"]);
    lifecycle(host, EH_ACTIVE);
    t = frames(host, t, 1, 0.05);
    let first = report(host);
    assert_eq!(first["renderer_creations"], 1, "{first}");
    assert_eq!(first["resumes"], resumes + 1, "{first}");
    assert_eq!(first["error"], Value::Null);
    assert!(
        first["presented_frames"].as_u64() > attached["presented_frames"].as_u64(),
        "{attached} {first}"
    );
    t = frames(host, t, 10, 0.05);
    assert!(report(host)["tick"].as_u64() > background["tick"].as_u64());
    // The other order: BACKGROUND first, then the surface goes.
    lifecycle(host, EH_BACKGROUND);
    detach(host);
    attach(host, 780, 1688);
    lifecycle(host, EH_ACTIVE);
    frames(host, t, 2, 0.05);
    let second = report(host);
    assert_eq!(second["renderer_creations"], 1, "{second}");
    assert_eq!(second["resumes"], resumes + 2, "{second}");
    assert!(harness.faults().is_empty());
    unsafe { engine_host_destroy(host) };
}

/// L6: the renderer opens one slice per callback. A detach or BACKGROUND drops the unfinished one
/// with its surface, and the next admission opens another.
#[test]
fn detach_while_the_renderer_opens() {
    let _serial = serial();
    let harness = Harness::new(EH_FLAG_DEV_DIAGNOSTICS);
    let host = harness.running();
    // Past device creation and into the pipeline groups.
    let t = frames(host, 10., 3, 0.05);
    let opening = report(host);
    assert!(opening["renderer"].is_null(), "{opening}");
    assert!(unsafe { debug_has_devices(host) });
    detach(host);
    assert!(!unsafe { debug_has_devices(host) });
    attach(host, 780, 1688);
    let t = frames(host, t, 3, 0.05);
    lifecycle(host, EH_BACKGROUND);
    assert!(!unsafe { debug_has_devices(host) });
    lifecycle(host, EH_ACTIVE);
    frames(host, t, 20, 0.05);
    let drawn = report(host);
    assert!(drawn["presented_frames"].as_u64().unwrap() >= 1, "{drawn}");
    assert_eq!(drawn["renderer_creations"], 1, "{drawn}");
    assert!(harness.faults().is_empty(), "{:?}", harness.faults());
    unsafe { engine_host_destroy(host) };
}

/// An audio interruption that arrives while the renderer opens silences the stream that opens with
/// it, unless it ended before.
#[test]
fn interruption_while_the_renderer_opens() {
    let _serial = serial();
    let plays_after = |events: &dyn Fn(*mut EngineHost)| {
        let harness = Harness::new(EH_FLAG_DEV_DIAGNOSTICS);
        let host = harness.running();
        let t = frames(host, 10., 3, 0.05);
        assert!(report(host)["renderer"].is_null());
        events(host);
        let t = open_renderer(host, t);
        // Past the first audio sync (H13).
        frames(host, t, 5, 0.05);
        let callbacks = || report(host)["audio"]["callbacks"].as_u64().unwrap();
        let before = callbacks();
        std::thread::sleep(std::time::Duration::from_millis(300));
        let plays = callbacks() > before;
        assert!(harness.faults().is_empty(), "{:?}", harness.faults());
        unsafe { engine_host_destroy(host) };
        plays
    };
    let audio = |host, event| assert_eq!(unsafe { engine_host_audio(host, event) }, EH_OK);
    assert!(!plays_after(&|host| audio(host, EH_AUDIO_INTERRUPTED)));
    assert!(plays_after(&|host| {
        audio(host, EH_AUDIO_INTERRUPTED);
        audio(host, EH_AUDIO_RESUMED);
    }));
    assert!(plays_after(&|host| {
        audio(host, EH_AUDIO_INTERRUPTED);
        lifecycle(host, EH_BACKGROUND);
        lifecycle(host, EH_ACTIVE);
    }));
}

#[test]
fn leaving_obscured_while_detached_draws_nothing() {
    let _serial = serial();
    let harness = Harness::new(EH_FLAG_DEV_DIAGNOSTICS);
    let host = harness.running();
    let t = frames(host, 10., 20, 0.05);
    assert!(unsafe { debug_force_overlay(host, true) });
    detach(host);
    assert!(unsafe { debug_force_overlay(host, false) });
    let detached = report(host);
    assert_eq!(detached["effective_state"], "inactive");
    assert_eq!(harness.shell.rates.lock().unwrap().last(), Some(&0.));
    let t = frames(host, t, 1, 0.05);
    let after = report(host);
    assert_eq!(after["presented_frames"], detached["presented_frames"]);
    assert_eq!(after["error"], Value::Null);
    assert!(harness.faults().is_empty(), "{:?}", harness.faults());
    attach(host, 780, 1688);
    lifecycle(host, EH_ACTIVE);
    frames(host, t, 1, 0.05);
    let back = report(host);
    assert!(
        back["presented_frames"].as_u64() > after["presented_frames"].as_u64(),
        "{after} {back}"
    );
    assert_eq!(back["renderer_creations"], 1);
    unsafe { engine_host_destroy(host) };
}

#[test]
fn loss_in_background_recovers_on_return() {
    let _serial = serial();
    let harness = Harness::new(EH_FLAG_DEV_DIAGNOSTICS);
    let host = harness.running();
    let t = frames(host, 10., 20, 0.05);
    let tick = report(host)["tick"].as_u64().unwrap();
    lifecycle(host, EH_BACKGROUND);
    detach(host);
    unsafe { debug_lose_device(host) };
    lifecycle(host, EH_INACTIVE);
    attach(host, 780, 1688);
    lifecycle(host, EH_ACTIVE);
    let t = frames(host, t, 3, 0.05);
    let back = report(host);
    assert_eq!(back["device_loss"]["total"], 1, "{back}");
    assert_eq!(back["renderer_creations"], 2, "{back}");
    assert!(harness.faults().is_empty(), "{:?}", harness.faults());
    assert!(back["presented_frames"].as_u64().unwrap() >= 1, "{back}");
    frames(host, t, 10, 0.05);
    assert!(report(host)["tick"].as_u64().unwrap() > tick);
    unsafe { engine_host_destroy(host) };
}

#[test]
fn memory_warning_without_a_surface_releases_devices() {
    let _serial = serial();
    for level in [0, 1] {
        let harness = Harness::new(EH_FLAG_DEV_DIAGNOSTICS);
        let host = harness.running();
        let warn = |host| unsafe {
            assert_eq!(engine_host_memory_warning(host, level), EH_OK);
        };
        let invalidations = |host| report(host)["ui"]["invalidations"].as_u64().unwrap();
        let mut t = frames(host, 10., 20, 0.05);
        // With an output a warning keeps the devices.
        let before = invalidations(host);
        warn(host);
        let live = report(host);
        assert!(live["renderer"].is_object(), "{live}");
        assert_eq!(live["renderer_creations"], 1);
        assert_eq!(invalidations(host), before + 1);
        t = frames(host, t, 2, 0.05);
        lifecycle(host, EH_BACKGROUND);
        assert!(report(host)["renderer"].is_object(), "{}", report(host));
        let before = invalidations(host);
        warn(host);
        let released = report(host);
        assert!(released["renderer"].is_null(), "{released}");
        assert!(released["audio"].is_null(), "{released}");
        assert!(!unsafe { debug_has_devices(host) });
        assert_eq!(invalidations(host), before + 1);
        lifecycle(host, EH_ACTIVE);
        t = open_renderer(host, t);
        frames(host, t, 2, 0.05);
        let back = report(host);
        assert_eq!(back["renderer_creations"], 2, "{back}");
        assert!(back["presented_frames"].as_u64().unwrap() >= 1, "{back}");
        assert_eq!(back["ui"]["last_dirty"], json!([0, 0, 780, 1688]), "{back}");
        assert_eq!(invalidations(host), before + 1);
        unsafe { engine_host_destroy(host) };
    }
}

/// A loss nobody has handled yet is H5's to recover: a warning with a surface bound leaves it.
#[test]
fn memory_warning_after_a_loss_in_background_still_recovers() {
    let _serial = serial();
    let harness = Harness::new(EH_FLAG_DEV_DIAGNOSTICS);
    let host = harness.running();
    let t = frames(host, 10., 20, 0.05);
    let tick = report(host)["tick"].as_u64().unwrap();
    lifecycle(host, EH_BACKGROUND);
    detach(host);
    unsafe { debug_lose_device(host) };
    lifecycle(host, EH_INACTIVE);
    attach(host, 780, 1688);
    lifecycle(host, EH_ACTIVE);
    assert_eq!(unsafe { engine_host_memory_warning(host, 0) }, EH_OK);
    let t = frames(host, t, 3, 0.05);
    let back = report(host);
    assert!(back["renderer"].is_object(), "{back}");
    assert_eq!(back["device_loss"]["total"], 1, "{back}");
    assert_eq!(back["renderer_creations"], 2, "{back}");
    assert!(harness.faults().is_empty(), "{:?}", harness.faults());
    frames(host, t, 10, 0.05);
    assert!(report(host)["tick"].as_u64().unwrap() > tick);
    unsafe { engine_host_destroy(host) };
}

#[test]
fn recovered_loss_keeps_checkpoint_hash() {
    let _serial = serial();
    let at_tick = |lose: bool| {
        let harness = Harness::new(EH_FLAG_DEV_DIAGNOSTICS);
        let host = harness.running();
        let mut t = 10.;
        run_to_tick(host, &mut t, 120, |host, tick| {
            if lose && tick == 50 {
                unsafe { debug_lose_device(host) };
            }
        });
        let done = report(host);
        unsafe { engine_host_destroy(host) };
        if lose {
            assert_eq!(done["device_loss"]["total"], 1);
        }
        done["checkpoint_hash"].clone()
    };
    let plain = at_tick(false);
    assert!(plain.is_string());
    assert_eq!(at_tick(true), plain);
}

#[test]
fn release_build_writes_no_report() {
    let _serial = serial();
    // A release build: no report on transitions, periodically, on a fault or on a failed launch,
    // and no input trace in memory.
    let release = Harness::new(0);
    let host = release.running();
    let mut t = frames(host, 10., 400, 0.02);
    assert_eq!(unsafe { engine_host_lifecycle(host, 1) }, EH_OK);
    assert_eq!(unsafe { engine_host_lifecycle(host, 3) }, EH_OK);
    assert_eq!(unsafe { engine_host_lifecycle(host, EH_ACTIVE) }, EH_OK);
    t = frames(host, t, 20, 0.02);
    let live = report(host);
    assert!(live["tick"].as_u64().unwrap() > 0);
    assert_eq!(
        live["input_frames"],
        json!([]),
        "no trace in a release build"
    );
    for loss in 0..4 {
        unsafe { debug_lose_device(host) };
        t += 1.;
        let status = frame(host, t);
        if loss < 3 {
            assert_eq!(status, EH_OK);
            t = frames(host, t, 2, 0.05);
        } else {
            assert_eq!(status, EH_FAULTED);
        }
    }
    assert_eq!(release.faults().len(), 1);
    unsafe { engine_host_destroy(host) };
    assert!(
        !release.report_file().exists(),
        "a release build wrote a report"
    );
    let mut bad = Harness::new(0);
    bad.config.content_dir = bad.cstr("/nonexistent-content");
    let mut out = ptr::null_mut();
    let mut error = [0 as c_char; 256];
    assert_eq!(
        unsafe { engine_host_prepare(&bad.config, &mut out, error.as_mut_ptr(), 256) },
        EH_ERR
    );
    assert!(
        !bad.report_file().exists(),
        "a failed launch wrote a report"
    );

    // The control: the same run with the flag writes it, tape included.
    let dev = Harness::new(EH_FLAG_DEV_DIAGNOSTICS);
    let host = dev.running();
    frames(host, 10., 40, 0.02);
    assert_eq!(unsafe { engine_host_lifecycle(host, 1) }, EH_OK);
    // REL-5: the D1 report and the tape follow the `lab` feature, so a store build (`mobile`
    // alone) writes neither even with the flag.
    assert_eq!(dev.report_file().exists(), cfg!(feature = "lab"));
    assert_eq!(
        !report(host)["input_frames"].as_array().unwrap().is_empty(),
        cfg!(feature = "lab")
    );
    unsafe { engine_host_destroy(host) };
}

#[test]
fn memory_warning_keeps_simulation() {
    let _serial = serial();
    let at_tick = |warn: bool| {
        let harness = Harness::new(EH_FLAG_DEV_DIAGNOSTICS);
        let host = harness.running();
        let mut t = 10.;
        let mut uploads = None;
        run_to_tick(host, &mut t, 120, |host, tick| {
            if warn && tick == 40 {
                uploads = report(host)["ui"]["uploads"].as_u64();
                assert_eq!(unsafe { engine_host_memory_warning(host, 0) }, EH_OK);
                assert_eq!(unsafe { engine_host_memory_warning(host, 1) }, EH_OK);
                assert_eq!(unsafe { engine_host_memory_warning(host, 2) }, EH_ERR);
            }
        });
        let done = report(host);
        unsafe { engine_host_destroy(host) };
        if warn {
            // The raster cache is rebuilt and uploaded again after the warning.
            assert!(done["ui"]["uploads"].as_u64() > uploads, "{done}");
            assert_eq!(done["ui"]["invalidations"], 2, "{done}");
            assert!(done["renderer"].is_object());
        }
        done["checkpoint_hash"].clone()
    };
    let plain = at_tick(false);
    assert_eq!(at_tick(true), plain);
}

#[test]
fn audio_events_keep_simulation() {
    let _serial = serial();
    let at_tick = |events: bool| {
        let harness = Harness::new(EH_FLAG_DEV_DIAGNOSTICS);
        let host = harness.running();
        let mut t = 10.;
        run_to_tick(host, &mut t, 120, |host, tick| {
            if events && tick == 20 {
                assert_eq!(
                    unsafe { engine_host_audio(host, EH_AUDIO_INTERRUPTED) },
                    EH_OK
                );
            }
            if events && tick == 60 {
                assert_eq!(unsafe { engine_host_audio(host, EH_AUDIO_RESUMED) }, EH_OK);
            }
            if events && tick == 80 {
                assert_eq!(
                    unsafe { engine_host_audio(host, EH_AUDIO_ROUTE_CHANGED) },
                    EH_OK
                );
                assert_eq!(unsafe { engine_host_audio(host, 3) }, EH_ERR);
            }
        });
        let done = report(host);
        unsafe { engine_host_destroy(host) };
        if events {
            assert!(done["audio"]["device"].is_string(), "{done}");
        }
        done["checkpoint_hash"].clone()
    };
    let plain = at_tick(false);
    assert_eq!(at_tick(true), plain);
}
