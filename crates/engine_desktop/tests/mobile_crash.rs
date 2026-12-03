//! REL-9a: every fault leaves `<data_dir>/crash/last-fault.json` (`engine.last-fault@1`). Driven
//! through the real exported `engine_host_*` functions on the macOS embed configuration. The ABI
//! symbols, the lock and the fixture come from `mobile_device_loss` (one `#[no_mangle]` set per
//! binary); the harness below is this file's own. Each test holds `serial()` for its whole body:
//! the panic hook's target is process-global and every prepare changes it.
use super::mobile_device_loss::{
    application, engine_host_attach_surface, engine_host_destroy, engine_host_frame,
    engine_host_lifecycle, engine_host_poll, engine_host_prepare, fixture, serial,
};
use engine_desktop::native::mobile::ffi::{
    EhCallbacks, EhClockSample, EhConfig, EngineHost, debug_inject_panic, debug_lose_device,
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

#[derive(Default)]
struct Shell {
    faults: Mutex<Vec<String>>,
}
unsafe fn text(pointer: *const c_char) -> String {
    unsafe { std::ffi::CStr::from_ptr(pointer) }
        .to_string_lossy()
        .into_owned()
}
unsafe extern "C" fn on_log(_: *mut c_void, _: u32, _: *const c_char) {}
unsafe extern "C" fn on_fault(user: *mut c_void, code: *const c_char, _: *const c_char, _: u32) {
    let shell = unsafe { &*(user as *const Shell) };
    shell.faults.lock().unwrap().push(unsafe { text(code) });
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
        serde_json::to_vec(&json!({"format":"engine-desktop","version":1,"app_id":"com.engine.mobile-crash","app_name":"Mobile Crash","app_version":"1.0.0","backend":"native","width":390,"height":844,"payloads":payloads})).unwrap(),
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
    fn new() -> Self {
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
    fn faults(&self) -> Vec<String> {
        self.shell.faults.lock().unwrap().clone()
    }
    /// The record, its size, after checking that no temp file is left beside it.
    fn record(&self) -> (Value, usize) {
        let dir = self.data.join("crash");
        let names: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, ["last-fault.json"], "no *.tmp may remain");
        let bytes = std::fs::read(dir.join("last-fault.json")).unwrap();
        (serde_json::from_slice(&bytes).unwrap(), bytes.len())
    }
}
fn frames(host: *mut EngineHost, from: f64, count: usize, dt: f64) -> f64 {
    let mut t = from;
    for _ in 0..count {
        t += dt;
        assert_eq!(unsafe { engine_host_frame(host, t) }, EH_OK);
    }
    t
}

#[test]
fn panic_writes_last_fault_with_frames_and_tick() {
    let _serial = serial();
    let harness = Harness::new();
    let host = harness.running();
    let t = frames(host, 10., 10, 0.05);
    unsafe { debug_inject_panic(host) };
    assert_eq!(unsafe { engine_host_frame(host, t + 1.) }, EH_FAULTED);
    assert_eq!(harness.faults(), ["panic"]);
    let (record, bytes) = harness.record();
    assert!(bytes <= 16 * 1024, "{bytes}");
    assert_eq!(record["format"], "engine.last-fault@1");
    assert_eq!(record["kind"], "panic");
    assert!(
        record["message"]
            .as_str()
            .unwrap()
            .contains("injected panic")
    );
    assert!(
        record["location"]["file"]
            .as_str()
            .unwrap()
            .ends_with("ffi.rs"),
        "{record}"
    );
    let frames = record["frames"].as_array().unwrap();
    assert!(
        frames
            .iter()
            .any(|frame| !frame["image"].as_str().unwrap_or_default().is_empty()),
        "{record}"
    );
    assert!(record["tick"].is_u64(), "{record}");
    assert!(
        record["breadcrumbs"]
            .as_str()
            .unwrap()
            .contains("injected panic")
    );
    unsafe { engine_host_destroy(host) };
}

#[test]
fn device_lost_writes_a_record_without_frames() {
    let _serial = serial();
    let harness = Harness::new();
    let host = harness.running();
    let mut t = frames(host, 10., 20, 0.05);
    // Three losses recover; the fourth within 60 s is the `device_lost` fault.
    for _ in 0..3 {
        t += 1.;
        unsafe { debug_lose_device(host) };
        assert_eq!(unsafe { engine_host_frame(host, t) }, EH_OK);
        t = frames(host, t, 2, 0.05);
    }
    t = frames(host, t, 20, 0.05);
    assert!(harness.faults().is_empty());
    unsafe { debug_lose_device(host) };
    assert_eq!(unsafe { engine_host_frame(host, t + 1.) }, EH_FAULTED);
    assert_eq!(harness.faults(), ["device_lost"]);
    let (record, _) = harness.record();
    assert_eq!(record["kind"], "device_lost");
    assert_eq!(record["frames"], json!([]));
    assert!(record["location"].is_null(), "{record}");
    assert!(record["tick"].is_u64(), "{record}");
    unsafe { engine_host_destroy(host) };
}
