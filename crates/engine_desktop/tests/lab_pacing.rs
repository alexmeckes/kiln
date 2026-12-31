//! The lab's frame semantics under the frame pacer, through the three
//! `native/mobile/core.rs` lines that wire them, driven through the real exported `engine_host_*`
//! functions on the macOS embed configuration (`EH_PLATFORM_DESKTOP`, `EH_SURFACE_HEADLESS`):
//!
//! - H17: a `pacing: active` request holds the pacer Active without a touch;
//! - H15: a callback the pacer skips writes no `frames.bin` record;
//! - H7: the lab tests for an overload discard against the loop's own tick cap.
//!
//! The ABI symbols, the lock and the fixture come from `mobile_device_loss` (one `#[no_mangle]`
//! set per binary); the harness below is this file's own copy of `lab_feature_parity.rs`'s. The
//! frame loop runs on the fake vsync `t` passed in, while the lab times its run on the wall clock,
//! so a test that needs the run to end keeps calling frames until `frames.bin` appears.
use super::mobile_device_loss::{
    application, engine_host_attach_surface, engine_host_destroy, engine_host_detach_surface,
    engine_host_environment, engine_host_frame, engine_host_lifecycle, engine_host_memory_warning,
    engine_host_poll, engine_host_prepare, engine_host_touch, fixture, serial,
};
use engine_desktop::native::mobile::ffi::{
    EH_ENV_LOW_POWER, EhCallbacks, EhClockSample, EhConfig, EngineHost, debug_report,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    ffi::{CString, c_char, c_void},
    path::{Path, PathBuf},
    ptr,
    time::{Duration, Instant},
};

const EH_OK: u32 = 0;
const EH_ACTIVE: u32 = 0;
const EH_INACTIVE: u32 = 1;
const EH_BACKGROUND: u32 = 3;
const EH_SURFACE_HEADLESS: u32 = 3;
const EH_FLAG_DEV_DIAGNOSTICS: u32 = 1;
/// `lab_request.py build --mode play --duration-s 40 --run-id en34-pin --pacing active`.
const PIN: &str = "eyJmb3JtYXQiOiJlbmdpbmUubGFiLXJlcXVlc3RAMSIsInJ1bl9pZCI6ImVuMzQtcGluIiwibW9kZSI6InBsYXkiLCJkdXJhdGlvbl9zIjo0MCwicGFjaW5nIjoiYWN0aXZlIn0";
/// `lab_request.py build --mode play --duration-s 40 --run-id en34-auto`.
const AUTO: &str = "eyJmb3JtYXQiOiJlbmdpbmUubGFiLXJlcXVlc3RAMSIsInJ1bl9pZCI6ImVuMzQtYXV0byIsIm1vZGUiOiJwbGF5IiwiZHVyYXRpb25fcyI6NDB9";
/// `lab_request.py build --mode play --duration-s 12 --run-id en34-skip`: it outlasts the lab's
/// 10 s warm-up after `interactive`, so `frames.skipped` counts.
const SKIP: &str = "eyJmb3JtYXQiOiJlbmdpbmUubGFiLXJlcXVlc3RAMSIsInJ1bl9pZCI6ImVuMzQtc2tpcCIsIm1vZGUiOiJwbGF5IiwiZHVyYXRpb25fcyI6MTJ9";
/// `lab_request.py build --mode play --duration-s 5 --run-id en34-cap`.
const CAP: &str = "eyJmb3JtYXQiOiJlbmdpbmUubGFiLXJlcXVlc3RAMSIsInJ1bl9pZCI6ImVuMzQtY2FwIiwibW9kZSI6InBsYXkiLCJkdXJhdGlvbl9zIjo1fQ";
/// The vsync step: 17,477 / 2^20 s, just above the 1/60 s tick and exact in binary, so every `t` and every
/// elapsed time is exact and the loop's accumulator keeps a known, small remainder (it grows by
/// about 0.7 µs a callback) instead of one that rounding could leave just under a tick.
const STEP: f64 = 17_477. / 1_048_576.;
const RECORD_BYTES: usize = 64;
/// `lab_core::slot::RENDER`: `phase_us` starts at byte 16 of a record.
const RENDER_OFFSET: usize = 16 + 4 * 8;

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
    // The fixture rewrites its collection's price label every tick, and that UI motion holds the
    // pacer Active. Its button pauses the runtime here instead (`pause`), which freezes the
    // schedule, so a paused run with no touch idles down while its loop still ticks.
    scene
        .entities
        .get_mut(fixture::BUTTON)
        .unwrap()
        .components
        .get_mut("engine.ui@1")
        .unwrap()["action"] = json!("pause");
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
    fn new(request: &str) -> Self {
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
        harness.config.lab_request = harness.cstr(request);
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
    /// Call frames until the lab run ends (its `frames.bin` is written at the end of the callback
    /// that completes it). Returns the vsync time of that callback.
    fn run_to_completion(&self, host: *mut EngineHost, mut t: f64) -> f64 {
        let deadline = Instant::now() + Duration::from_secs(90);
        while !self.lab_dir.join("frames.bin").exists() {
            assert!(Instant::now() < deadline, "the lab run never completed");
            t = frames(host, t, 1);
            std::thread::sleep(Duration::from_millis(5));
        }
        t
    }
    /// The run's last `report.json`, which the callback after the completing one writes.
    fn final_report(&self, host: *mut EngineHost, t: f64) -> Value {
        frames(host, t, 1);
        let report: Value =
            serde_json::from_slice(&std::fs::read(self.lab_dir.join("report.json")).unwrap())
                .unwrap();
        assert_eq!(report["complete"], true, "{report}");
        assert!(report["error"].is_null(), "{report}");
        report
    }
    fn frame_records(&self) -> Vec<Vec<u8>> {
        let bytes = std::fs::read(self.lab_dir.join("frames.bin")).unwrap();
        assert_eq!(bytes.len() % RECORD_BYTES, 0);
        bytes.chunks(RECORD_BYTES).map(<[u8]>::to_vec).collect()
    }
}

fn frames(host: *mut EngineHost, from: f64, count: usize) -> f64 {
    let mut t = from;
    for _ in 0..count {
        t += STEP;
        assert_eq!(unsafe { engine_host_frame(host, t) }, EH_OK);
    }
    t
}

fn report(host: *mut EngineHost) -> Value {
    unsafe { debug_report(host) }.expect("a live host")
}

/// Frames until the loop ticks (devices admitted, resources ready), at most 100 (inside the 2 s
/// touch hold, where the pacer presents every 60 Hz callback).
fn until_ticking(host: *mut EngineHost, mut t: f64) -> f64 {
    for _ in 0..100 {
        t = frames(host, t, 1);
        if report(host)["tick"].as_u64().unwrap_or(0) > 0 {
            return t;
        }
    }
    panic!("the host never ticked");
}

/// Tap the fixture button, which pauses the runtime here (`write_content`). The tap is a touch, so
/// the pacer's 2 s touch hold restarts.
fn pause(host: *mut EngineHost, t: f64) -> f64 {
    let [x, y] = [110. * 2., 91. * 2.];
    assert_eq!(unsafe { engine_host_touch(host, 1, 0, x, y) }, EH_OK);
    let t = frames(host, t, 3);
    assert_eq!(unsafe { engine_host_touch(host, 1, 2, x, y) }, EH_OK);
    let t = frames(host, t, 3);
    assert_eq!(report(host)["paused"], true, "the button did not pause");
    t
}

/// H17: `pacing: active` hints `ActivityMode::Active` while the run records, so 3 s without a
/// touch stay Active at 60; the same run with `auto` has idled down to 30.
#[test]
fn ei836_lab_pin_holds_active() {
    let _serial = serial();
    for (request, state, rate) in [(PIN, "active", 60), (AUTO, "idle", 30)] {
        let harness = Harness::new(request);
        let host = harness.running();
        let t = pause(host, until_ticking(host, 10.));
        frames(host, t, 180);
        let pacing = report(host)["pacing"].clone();
        unsafe { engine_host_destroy(host) };
        assert_eq!(
            (pacing["state"].as_str(), pacing["rate"].as_u64()),
            (Some(state), Some(rate)),
            "{request}: {pacing}"
        );
    }
}

/// H15: at Idle 30 on 60 Hz callbacks every second callback is a pacer skip. Only presented
/// frames write a record: the record count is the pacer's renders while the run recorded, it is
/// below the number of callbacks that reached H15, and `frames.skipped` counts the rest.
#[test]
fn ei836_skipped_callbacks_write_no_record() {
    let _serial = serial();
    let harness = Harness::new(SKIP);
    let host = harness.running();
    // Inside the touch hold every callback that reaches H15 presents, so the records so far are
    // the callbacks so far.
    let mut t = pause(host, until_ticking(host, 10.));
    let at_start = report(host);
    let (records_before, renders_before) = (
        at_start["frames"].as_u64().unwrap(),
        at_start["pacing"]["renders"].as_u64().unwrap(),
    );
    t = harness.run_to_completion(host, t);
    let at_end = report(host);
    let (callbacks, renders) = (
        at_end["frames"].as_u64().unwrap(),
        at_end["pacing"]["renders"].as_u64().unwrap(),
    );
    let final_report = harness.final_report(host, t);
    unsafe { engine_host_destroy(host) };
    let records = harness.frame_records();
    assert_eq!(
        records.len() as u64,
        records_before + renders - renders_before,
        "one record per presented frame"
    );
    assert!(
        (records.len() as u64) < callbacks,
        "{} records for {callbacks} callbacks: skipped callbacks wrote records",
        records.len()
    );
    assert!(
        records
            .iter()
            .all(|r| r[RENDER_OFFSET..RENDER_OFFSET + 4] != [0; 4]),
        "a record without render time"
    );
    assert_eq!(final_report["host"]["pacing"], "auto");
    assert!(
        final_report["frames"]["skipped"].as_u64().unwrap() > 0,
        "{}",
        final_report["frames"]
    );
}

/// H7: at Deep idle (low power, after the touch hold) the loop's cap is 5 ticks, so a callback
/// that brings the accumulator to about 4.5 ticks discards nothing, in the loop or in the lab.
#[test]
fn ei836_lab_discards_follow_the_tick_cap() {
    let _serial = serial();
    let harness = Harness::new(CAP);
    let host = harness.running();
    let mut environment = harness.config.environment;
    environment.flags = EH_ENV_LOW_POWER;
    assert_eq!(
        unsafe { engine_host_environment(host, &environment) },
        EH_OK
    );
    let mut t = pause(host, until_ticking(host, 10.));
    t = frames(host, t, 150);
    let pacing = report(host)["pacing"].clone();
    assert_eq!(pacing["state"], "deep_idle", "{pacing}");
    assert!(
        !harness.lab_dir.join("frames.bin").exists(),
        "the run ended before the long callback"
    );
    // The remainder is a few hundred µs, so the accumulator reaches about 4.5 ticks: over the
    // 4-tick cap the lab used before EN-34, under the loop's 5-tick cap at Deep idle.
    t += 4.5 * STEP;
    assert_eq!(unsafe { engine_host_frame(host, t) }, EH_OK);
    t = harness.run_to_completion(host, t);
    let overloads = report(host)["pacing"]["overloads"].as_u64();
    let final_report = harness.final_report(host, t);
    unsafe { engine_host_destroy(host) };
    assert_eq!(overloads, Some(0));
    assert_eq!(
        final_report["ticks"]["overload_discards"], 0,
        "{}",
        final_report["ticks"]
    );
}

/// The lab events of an Android Home trip (the surface goes before BACKGROUND) and of a plain
/// surface swap: one `suspended`/`resumed` pair on the same tick, none for the swap.
#[test]
fn suspend_and_resume_events_pair() {
    let _serial = serial();
    let harness = Harness::new(CAP);
    let host = harness.running();
    let t = until_ticking(host, 10.);
    let lifecycle = |state| assert_eq!(unsafe { engine_host_lifecycle(host, state) }, EH_OK);
    let detach = || assert_eq!(unsafe { engine_host_detach_surface(host) }, EH_OK);
    let attach = || {
        assert_eq!(
            unsafe {
                engine_host_attach_surface(
                    host,
                    EH_SURFACE_HEADLESS,
                    ptr::null_mut(),
                    780,
                    1688,
                    2.,
                )
            },
            EH_OK
        );
    };
    lifecycle(EH_INACTIVE);
    detach();
    lifecycle(EH_BACKGROUND);
    lifecycle(EH_INACTIVE);
    attach();
    lifecycle(EH_ACTIVE);
    let t = frames(host, t, 20);
    detach();
    attach();
    let t = frames(host, t, 20);
    let resumes = report(host)["resumes"].clone();
    let t = harness.run_to_completion(host, t);
    let final_report = harness.final_report(host, t);
    unsafe { engine_host_destroy(host) };
    let events: Vec<&Value> = final_report["lifecycle"]
        .as_array()
        .unwrap()
        .iter()
        .skip_while(|event| event["event"] != "unfocused")
        .filter(|event| event["event"] != "run_complete")
        .collect();
    let names: Vec<&str> = events
        .iter()
        .map(|event| event["event"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "unfocused",
            "surface_lost",
            "suspended",
            "surface_restored",
            "resumed",
            "focused",
            "surface_lost",
            "unfocused",
            "surface_restored",
            "focused",
        ]
    );
    assert_eq!(events[2]["tick"], events[4]["tick"], "{events:?}");
    // The launch and the one return.
    assert_eq!(resumes, 2);
}

/// A full-state report costs tens of MB: during a lab run, leaving and returning and a memory
/// warning write none, and the run's end writes the one the lab armed.
#[test]
fn lab_run_writes_only_the_armed_full_report() {
    let _serial = serial();
    let harness = Harness::new(CAP);
    let mobile = harness.lab_dir.with_file_name("data/mobile-report.json");
    let full = harness.lab_dir.join("full-report.json");
    let host = harness.running();
    let t = until_ticking(host, 10.);
    unsafe {
        assert_eq!(engine_host_lifecycle(host, EH_INACTIVE), EH_OK);
        assert_eq!(engine_host_detach_surface(host), EH_OK);
        assert_eq!(engine_host_lifecycle(host, EH_BACKGROUND), EH_OK);
        assert_eq!(engine_host_memory_warning(host, 1), EH_OK);
        assert_eq!(engine_host_lifecycle(host, EH_INACTIVE), EH_OK);
        assert_eq!(
            engine_host_attach_surface(host, EH_SURFACE_HEADLESS, ptr::null_mut(), 780, 1688, 2.,),
            EH_OK
        );
        assert_eq!(engine_host_lifecycle(host, EH_ACTIVE), EH_OK);
    }
    assert!(!mobile.exists(), "a lifecycle change wrote the report");
    assert!(!full.exists(), "the armed report was written early");
    let t = harness.run_to_completion(host, t);
    harness.final_report(host, t);
    unsafe { engine_host_destroy(host) };
    assert!(full.exists(), "no armed report at the end of the run");
    assert!(!mobile.exists());
}
