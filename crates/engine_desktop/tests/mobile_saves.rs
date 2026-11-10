//! BETA-E2 (EI-004 lite): a slot that fails to restore enters RECOVERY, F4 `START_NEW` moves the
//! slots to `saves/backup-N/` (newest 3 kept) and runs fresh, and the exact slot is written every
//! 30 s of ACTIVE time. Driven through the real `engine_host_*` functions on the macOS embed
//! configuration. The ABI symbols come from `mobile_device_loss` (one `#[no_mangle]` set per
//! binary, as are the lock and the fixture); the harness below is this file's own copy.
use super::mobile_device_loss::fixture;

use super::mobile_device_loss::{
    engine_host_attach_surface, engine_host_destroy, engine_host_frame, engine_host_last_error,
    engine_host_lifecycle, engine_host_poll, engine_host_prepare, engine_host_recover,
};

use engine_desktop::native::mobile::ffi::{
    EhCallbacks, EhClockSample, EhConfig, EngineHost, debug_report,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    ffi::{CString, c_char, c_void},
    path::{Path, PathBuf},
    ptr,
    sync::Mutex,
};

const EH_OK: u32 = 0;
const EH_FAULTED: u32 = 3;
const EH_ACTIVE: u32 = 0;
const EH_SURFACE_HEADLESS: u32 = 3;
const EH_FLAG_DEV_DIAGNOSTICS: u32 = 1;
const EH_INACTIVE: u32 = 1;
const EH_BACKGROUND: u32 = 3;
const EH_RECOVERY_START_NEW: u32 = 4;

// A6 allows one live handle per process: the lock is shared with `mobile_device_loss`.
use super::mobile_device_loss::serial;

#[derive(Default)]
struct Shell {
    faults: Mutex<Vec<(String, u32)>>,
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
unsafe extern "C" fn on_rate(_: *mut c_void, _: f32, _: f32, _: f32) {}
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
        engine_runtime::Simulation::from_builder(fixture::application().unwrap(), scene.clone(), 1)
            .unwrap();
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
/// The report once the save worker has finished every queued autosave (the report itself never
/// waits for the worker).
fn settled_report(host: *mut EngineHost) -> Value {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let now = report(host);
        if now["saves"]["autosave_pending"] == false || std::time::Instant::now() > deadline {
            return now;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

fn prepare_only(harness: &Harness) -> *mut EngineHost {
    let mut host = ptr::null_mut();
    let mut error = [0 as c_char; 256];
    let status =
        unsafe { engine_host_prepare(&harness.config, &mut host, error.as_mut_ptr(), 256) };
    assert_eq!(status, EH_OK, "{}", unsafe { text(error.as_ptr()) });
    host
}
fn attach_active(host: *mut EngineHost) {
    unsafe {
        assert_eq!(
            engine_host_attach_surface(host, EH_SURFACE_HEADLESS, ptr::null_mut(), 780, 1688, 2.),
            EH_OK
        );
        assert_eq!(engine_host_lifecycle(host, EH_ACTIVE), EH_OK);
    }
}
fn top_level_json(harness: &Harness) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(harness.data.join("saves"))
        .unwrap()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_file() && path.extension().is_some_and(|ext| ext == "json"))
        .collect();
    files.sort();
    files
}
fn corrupt(harness: &Harness) {
    let files = top_level_json(harness);
    assert!(!files.is_empty(), "no slot to corrupt");
    for file in files {
        std::fs::write(file, b"broken").unwrap();
    }
}
fn backups(harness: &Harness) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(harness.data.join("saves"))
        .unwrap()
        .flatten()
        .filter(|entry| entry.path().is_dir())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

#[test]
fn start_new_keeps_backup() {
    let _serial = serial();
    let harness = Harness::new(EH_FLAG_DEV_DIAGNOSTICS);
    // Run, BACKGROUND (the slot is written), destroy, then break every record.
    let host = harness.running();
    frames(host, 10., 20, 0.05);
    assert_eq!(unsafe { engine_host_lifecycle(host, EH_BACKGROUND) }, EH_OK);
    unsafe { engine_host_destroy(host) };
    corrupt(&harness);
    for round in 1..=4u32 {
        let mut host = prepare_only(&harness);
        assert_eq!(unsafe { engine_host_poll(host) }, EH_OK);
        assert_eq!(
            harness.faults().last().unwrap(),
            &("restore_failed".to_owned(), 7)
        );
        assert_eq!(frame(host, 1.), EH_FAULTED);
        if round == 1 {
            // Destroy in RECOVERY leaves the bytes unchanged.
            unsafe { engine_host_destroy(host) };
            for file in top_level_json(&harness) {
                assert_eq!(std::fs::read(file).unwrap(), b"broken");
            }
            host = prepare_only(&harness);
            assert_eq!(unsafe { engine_host_poll(host) }, EH_OK);
        }
        start_new_and_run(&harness, host, round);
        // Leave ACTIVE (the slot is written), destroy, break it again.
        assert_eq!(unsafe { engine_host_lifecycle(host, EH_BACKGROUND) }, EH_OK);
        unsafe { engine_host_destroy(host) };
        corrupt(&harness);
    }
    assert_eq!(backups(&harness), ["backup-2", "backup-3", "backup-4"]);
}
/// `START_NEW`, then ACTIVE frames: the backup holds the broken bytes and a fresh game runs.
fn start_new_and_run(harness: &Harness, host: *mut EngineHost, round: u32) {
    assert_eq!(
        unsafe { engine_host_recover(host, EH_RECOVERY_START_NEW, ptr::null()) },
        EH_OK,
        "{}",
        last_error(host)
    );
    let backup = harness.data.join("saves").join(format!("backup-{round}"));
    let held: Vec<_> = std::fs::read_dir(&backup).unwrap().flatten().collect();
    assert!(!held.is_empty());
    for entry in held {
        assert_eq!(std::fs::read(entry.path()).unwrap(), b"broken");
    }
    assert!(top_level_json(harness).is_empty());
    attach_active(host);
    let after = report(host);
    assert_eq!(after["tick"], 0, "{after}");
    frames(host, 20., 20, 0.05);
    let now = report(host);
    assert!(now["tick"].as_u64().unwrap() > 0);
    assert_eq!(now["saves"]["path"], "start_new");
    assert_eq!(
        now["saves"]["start_new"]["backup"],
        format!("backup-{round}")
    );
    assert_eq!(now["error"], Value::Null);
}
#[test]
fn autosave_every_30s_of_active_time() {
    let _serial = serial();
    let harness = Harness::new(EH_FLAG_DEV_DIAGNOSTICS);
    let host = harness.running();
    // Admit the devices with frames that tick almost nothing, then count ACTIVE time at 0.5 s.
    let mut t = frames(host, 10., 10, 0.001);
    // 29 s of ACTIVE time at 0.5 s frames.
    t = frames(host, t, 58, 0.5);
    // Settle first: an autosave queued too early would otherwise still be on the worker.
    let early = settled_report(host);
    assert_eq!(early["saves"]["autosave_pending"], false, "{early}");
    assert_eq!(early["saves"]["autosaves"], 0, "{early}");
    assert_eq!(early["saves"]["autosave_failures"], 0, "{early}");
    assert!(top_level_json(&harness).is_empty());
    t = frames(host, t, 2, 0.5);
    let now = settled_report(host);
    assert_eq!(now["saves"]["autosaves"], 1, "{now}");
    let files = top_level_json(&harness);
    assert_eq!(files.len(), 1);
    let record: Value = serde_json::from_slice(&std::fs::read(&files[0]).unwrap()).unwrap();
    assert_eq!(record["tick"], now["tick"], "{record}");
    // The JSON and the disk write ran on the save worker: both timings are reported separately.
    assert!(now["saves"]["autosave_ms"].is_number(), "{now}");
    assert!(now["saves"]["autosave_write_ms"].is_number(), "{now}");
    // 60 s INACTIVE adds nothing.
    assert_eq!(unsafe { engine_host_lifecycle(host, EH_INACTIVE) }, EH_OK);
    t = frames(host, t, 120, 0.5);
    assert_eq!(settled_report(host)["saves"]["autosaves"], 1);
    assert_eq!(unsafe { engine_host_lifecycle(host, EH_ACTIVE) }, EH_OK);
    // The first frame back in ACTIVE restarts the clock and adds no time.
    frames(host, t, 62, 0.5);
    assert_eq!(settled_report(host)["saves"]["autosaves"], 2);
    unsafe { engine_host_destroy(host) };
}
