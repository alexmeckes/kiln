//! The `lab` feature changes what a mobile build writes, never what it simulates. The
//! same run (a `play` lab request, a held touch, background and resume) must end on the same
//! checkpoint hash with and without `--features lab`, and only the lab build leaves files in the
//! lab directory. The ABI symbols come from `mobile_device_loss` (one `#[no_mangle]` set per
//! binary); the harness below is this file's own copy. `ENGINE_UPDATE_GOLDEN=1` rewrites the hash
//! fixture; a later simulation change regenerates it and says so in its commit.
use super::mobile_device_loss::{
    application, engine_host_attach_surface, engine_host_destroy, engine_host_frame,
    engine_host_lifecycle, engine_host_poll, engine_host_prepare, engine_host_touch, fixture,
    serial,
};
use engine_desktop::native::mobile::ffi::{
    EhCallbacks, EhClockSample, EhConfig, EngineHost, debug_report,
};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    ffi::{CString, c_char, c_void},
    path::{Path, PathBuf},
    ptr,
};

const EH_OK: u32 = 0;
const EH_ACTIVE: u32 = 0;
const EH_BACKGROUND: u32 = 3;
const EH_SURFACE_HEADLESS: u32 = 3;
const EH_FLAG_DEV_DIAGNOSTICS: u32 = 1;
/// `lab_request.py build --mode play --duration-s 40 --run-id rel5-parity`.
const REQUEST: &str = "eyJmb3JtYXQiOiJlbmdpbmUubGFiLXJlcXVlc3RAMSIsInJ1bl9pZCI6InJlbDUtcGFyaXR5IiwibW9kZSI6InBsYXkiLCJkdXJhdGlvbl9zIjo0MH0";

unsafe extern "C" fn on_log(_: *mut c_void, _: u32, _: *const c_char) {}
unsafe extern "C" fn on_fault(_: *mut c_void, _: *const c_char, _: *const c_char, _: u32) {}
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
    lab_dir: PathBuf,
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
        let mut harness = Self {
            lab_dir: base.join("lab"),
            _dir: dir,
            strings: Vec::new(),
            // SAFETY: an all-zero `EhConfig` (null pointers, no callbacks) is valid.
            config: unsafe { std::mem::zeroed() },
        };
        harness.config.abi = 1;
        harness.config.size = std::mem::size_of::<EhConfig>() as u32;
        harness.config.platform = 3;
        harness.config.device_class = 1;
        harness.config.flags = EH_FLAG_DEV_DIAGNOSTICS;
        harness.config.build = 1;
        harness.config.environment.text_scale_percent = 100;
        harness.config.data_dir = harness.cstr(base.join("data").to_str().unwrap());
        harness.config.content_dir = harness.cstr(content.to_str().unwrap());
        harness.config.app_version = harness.cstr("0.1.0");
        harness.config.os_version = harness.cstr("macOS 27.0");
        harness.config.device_model = harness.cstr("embed-driver");
        harness.config.locale = harness.cstr("en-US");
        harness.config.modules_json = harness.cstr(r#"{"modules":[]}"#);
        harness.config.lab_request = harness.cstr(REQUEST);
        let lab_dir = harness.lab_dir.to_str().unwrap().to_owned();
        harness.config.lab_dir = harness.cstr(&lab_dir);
        harness.config.callbacks = EhCallbacks {
            user: ptr::null_mut(),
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
    fn running(&self) -> *mut EngineHost {
        let mut host = ptr::null_mut();
        let mut error = [0 as c_char; 256];
        let status =
            unsafe { engine_host_prepare(&self.config, &mut host, error.as_mut_ptr(), 256) };
        assert_eq!(status, EH_OK);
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
    /// Regular files anywhere under the lab directory.
    fn lab_files(&self) -> usize {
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
        count(&self.lab_dir)
    }
}

fn frames(host: *mut EngineHost, from: f64, count: usize) -> f64 {
    let mut t = from;
    for _ in 0..count {
        t += 1. / 60.;
        assert_eq!(unsafe { engine_host_frame(host, t) }, EH_OK);
    }
    t
}

#[test]
fn lab_feature_changes_files_not_simulation() {
    let _serial = serial();
    let harness = Harness::new();
    let host = harness.running();
    // The renderer opens over the first callbacks; the sequence starts once it is open.
    let mut t = 10.;
    while unsafe { debug_report(host) }.expect("a live host")["renderer"].is_null() {
        t = frames(host, t, 1);
    }
    let mut t = frames(host, t, 30);
    unsafe { assert_eq!(engine_host_touch(host, 1, 0, 300., 800.), EH_OK) };
    t = frames(host, t, 30);
    unsafe { assert_eq!(engine_host_touch(host, 1, 1, 320., 820.), EH_OK) };
    t = frames(host, t, 30);
    unsafe { assert_eq!(engine_host_lifecycle(host, EH_BACKGROUND), EH_OK) };
    unsafe { assert_eq!(engine_host_lifecycle(host, EH_ACTIVE), EH_OK) };
    t = frames(host, t, 30);
    unsafe { assert_eq!(engine_host_touch(host, 1, 2, 320., 820.), EH_OK) };
    frames(host, t, 30);
    let checkpoint = unsafe { debug_report(host) }.expect("a live host")["checkpoint_hash"]
        .as_str()
        .expect("a checkpoint hash")
        .to_owned();
    unsafe { engine_host_destroy(host) };

    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/lab_feature_parity.hash");
    if std::env::var_os("ENGINE_UPDATE_GOLDEN").is_some() {
        std::fs::write(&path, format!("{checkpoint}\n")).unwrap();
    }
    let expected = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path:?}: {e}"));
    assert_eq!(
        checkpoint,
        expected.trim(),
        "the checkpoint differs with the lab feature (ENGINE_UPDATE_GOLDEN=1 rewrites the hash)"
    );
    if cfg!(feature = "lab") {
        assert!(harness.lab_files() >= 1, "the lab wrote nothing");
    } else {
        assert_eq!(harness.lab_files(), 0, "a build without lab wrote files");
    }
}
