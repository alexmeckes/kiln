//! Saves across updates: the restore matrix (one test per branch), RECOVERY and
//! F4 (`START_NEW` keeps the newest 3 backups, `EXPORT_SAVES` is bounded), the 10 s ACTIVE-time
//! autosave, `SAVE_IN_FLIGHT` with one wake, and the commit barrier counted through the
//! report keys `commits` and `slot_reports`. Driven through the real `engine_host_*` functions on
//! the macOS embed configuration. The ABI symbols come from `mobile_device_loss` (one
//! `#[no_mangle]` set per binary, as are the lock, the fixture and the progress-contract switch);
//! the harness below is this file's own copy.
use super::mobile_device_loss::{PROGRESS_GAME, application, contract_on, fixture};

use super::mobile_device_loss::{
    engine_host_attach_surface, engine_host_destroy, engine_host_frame, engine_host_last_error,
    engine_host_lifecycle, engine_host_poll, engine_host_prepare, engine_host_recover,
};

use engine_core::progress::{ProgressProvenance, ProgressSave};
use engine_desktop::native::mobile::ffi::{
    EhCallbacks, EhClockSample, EhConfig, EngineHost, debug_report,
};
use engine_desktop::{SaveStore, SlotRevisionGuard, StorageRequest};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    ffi::{CString, c_char, c_void},
    path::{Path, PathBuf},
    ptr,
    sync::{
        Mutex,
        atomic::{AtomicU32, Ordering},
    },
};

const EH_OK: u32 = 0;
const EH_FAULTED: u32 = 3;
const EH_ACTIVE: u32 = 0;
const EH_SURFACE_HEADLESS: u32 = 3;
const EH_FLAG_DEV_DIAGNOSTICS: u32 = 1;
const EH_INACTIVE: u32 = 1;
const EH_BACKGROUND: u32 = 3;
const EH_ERR: u32 = 1;
const EH_RECOVERY_EXPORT_SAVES: u32 = 2;
const EH_RECOVERY_START_NEW: u32 = 4;
const EH_STATE_SAVE_IN_FLIGHT: u32 = 4;
const APP: &str = "com.engine.mobile-loss";

// A6 allows one live handle per process: the lock is shared with `mobile_device_loss`.
use super::mobile_device_loss::serial;

#[derive(Default)]
struct Shell {
    faults: Mutex<Vec<(String, u32)>>,
    host_states: Mutex<Vec<u32>>,
    wakes: AtomicU32,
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
unsafe extern "C" fn on_host_state(user: *mut c_void, flags: u32) {
    unsafe { shell(user) }
        .host_states
        .lock()
        .unwrap()
        .push(flags);
}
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
unsafe extern "C" fn on_wake(user: *mut c_void) {
    unsafe { shell(user) }.wakes.fetch_add(1, Ordering::SeqCst);
}

fn hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
/// A native content package for the engine-only fixture application (no authored audio asset),
/// built with the test factory (the progress contract when `ContractOn` is held). `restore` is
/// the `desktop.json` restore policy (`None` keeps the default bytes).
fn write_content(root: &Path, restore: Option<&str>) {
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
    let mut config = json!({"format":"engine-desktop","version":1,"app_id":APP,"app_name":"Mobile Loss","app_version":"1.0.0","backend":"native","width":390,"height":844,"payloads":payloads});
    if let Some(restore) = restore {
        config["restore"] = json!(restore);
    }
    std::fs::write(
        root.join("desktop.json"),
        serde_json::to_vec(&config).unwrap(),
    )
    .unwrap();
}

struct Harness {
    _dir: tempfile::TempDir,
    content: PathBuf,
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
        write_content(&content, None);
        let data = base.join("data");
        let mut harness = Self {
            _dir: dir,
            content: content.clone(),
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
    fn saves(&self) -> PathBuf {
        self.data.join("saves")
    }
    /// The record file of a store id (`saves/<sha256(id)>.json`).
    fn slot(&self, id: &str) -> PathBuf {
        self.saves().join(format!("{}.json", hash(id.as_bytes())))
    }
    fn exact_slot(&self) -> PathBuf {
        let scene = fixture::scene(&"a".repeat(64));
        self.slot(&format!("desktop:{APP}:{}:quick", scene.id))
    }
    fn progress_slot(&self, slot: &str) -> PathBuf {
        self.slot(&progress_id(slot))
    }
    fn host_state(&self) -> Value {
        serde_json::from_slice(&std::fs::read(self.saves().join("mobile-host.json")).unwrap())
            .unwrap()
    }
    fn set_generations(&self, exact: u64, progress: u64) {
        let mut state = self.host_state();
        state["generations"] = json!({"exact": exact, "progress": progress});
        std::fs::write(
            self.saves().join("mobile-host.json"),
            serde_json::to_vec(&state).unwrap(),
        )
        .unwrap();
    }
    fn wakes(&self) -> u32 {
        self.shell.wakes.load(Ordering::SeqCst)
    }
    fn last_host_state(&self) -> u32 {
        *self.shell.host_states.lock().unwrap().last().unwrap()
    }
}
fn progress_id(slot: &str) -> String {
    format!("desktop:{APP}:progress:{PROGRESS_GAME}:{slot}")
}
/// A hand-made progress envelope of `game` (version 1, no engine sections).
fn envelope(game: &str, schema_version: u32, data: Value) -> ProgressSave {
    let mut save = ProgressSave {
        format: "engine-progress-save".into(),
        version: 1,
        game_id: game.into(),
        schema_version,
        label: "Older build".into(),
        data,
        engine: BTreeMap::new(),
        summary: None,
        provenance: ProgressProvenance {
            application_identity: None,
            catalog_hash: "e".repeat(64),
        },
        seed: 3,
        checksum: String::new(),
    };
    save.checksum = save.digest().unwrap();
    save
}
/// Replace (or create) a progress slot through the store's own guarded put.
fn put_progress(harness: &Harness, game: &str, slot: &str, save: &ProgressSave) {
    let store = SaveStore::open(&harness.saves(), APP).unwrap();
    let id = format!("desktop:{APP}:progress:{game}:{slot}");
    let current = store
        .execute(StorageRequest::Get { id: id.clone() })
        .unwrap();
    let json = serde_json::to_string(save).unwrap();
    let item = json!({"id":id,"slot":slot,"label":save.label,"format":save.format,"game_id":game,
        "schema_version":save.schema_version,"revision":hash(json.as_bytes()),"updated_at":"older-build","json":json});
    store
        .execute(StorageRequest::Put {
            item,
            expected_revision: SlotRevisionGuard::Expected(
                current["revision"].as_str().map(str::to_owned),
            ),
        })
        .unwrap();
}
/// Make the exact slot a record of another build (its checkpoint no longer restores).
fn retarget_exact(harness: &Harness, build: &str) {
    let path = harness.exact_slot();
    let mut item: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let mut save: Value = serde_json::from_str(item["json"].as_str().unwrap()).unwrap();
    save["checkpoint"]["catalog_hash"] = json!(build);
    item["build"] = json!(build);
    item["json"] = json!(save.to_string());
    std::fs::write(&path, serde_json::to_vec(&item).unwrap()).unwrap();
}
/// Sets `ENGINE_MOBILE_FAIL_WRITES` (debug builds) until dropped; tests hold `serial()`.
struct FailWrites;
impl FailWrites {
    fn new(writes: &str) -> Self {
        // SAFETY: the tests of this binary are serialized, and nothing else reads the variable
        // concurrently except the save worker of the one live handle.
        unsafe { std::env::set_var("ENGINE_MOBILE_FAIL_WRITES", writes) };
        Self
    }
}
impl Drop for FailWrites {
    fn drop(&mut self) {
        // SAFETY: as in `new`.
        unsafe { std::env::remove_var("ENGINE_MOBILE_FAIL_WRITES") };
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
/// The top-level slot records: every `*.json` but the host's own `mobile-host.json`.
fn slot_records(harness: &Harness) -> Vec<PathBuf> {
    top_level_json(harness)
        .into_iter()
        .filter(|path| !path.ends_with("mobile-host.json"))
        .collect()
}
fn poll(host: *mut EngineHost) {
    assert_eq!(
        unsafe { engine_host_poll(host) },
        EH_OK,
        "{}",
        last_error(host)
    );
}
/// Prepare, then the binding poll (the launch set is reported there).
fn relaunch(harness: &Harness) -> *mut EngineHost {
    let host = prepare_only(harness);
    poll(host);
    host
}
/// Run, leave ACTIVE for BACKGROUND (one save job) and destroy (which drains it).
fn run_and_close(harness: &Harness) {
    let host = harness.running();
    frames(host, 10., 20, 0.05);
    assert_eq!(unsafe { engine_host_lifecycle(host, EH_BACKGROUND) }, EH_OK);
    unsafe { engine_host_destroy(host) };
}
fn saves_report(host: *mut EngineHost) -> Value {
    report(host)["saves"].clone()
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
    // MH-07: the host state moves with the slots; the platform journal stays.
    assert!(backup.join("mobile-host.json").is_file());
    assert!(harness.saves().join("platform.journal").is_file());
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
fn autosave_every_10s_of_active_time() {
    let _serial = serial();
    let harness = Harness::new(EH_FLAG_DEV_DIAGNOSTICS);
    let host = harness.running();
    // Admit the devices with frames that tick almost nothing, then count ACTIVE time at 0.5 s.
    let mut t = frames(host, 10., 20, 0.001);
    // 9.5 s of ACTIVE time at 0.5 s frames.
    t = frames(host, t, 19, 0.5);
    // Settle first: an autosave queued too early would otherwise still be on the worker.
    let early = settled_report(host);
    assert_eq!(early["saves"]["autosave_pending"], false, "{early}");
    assert_eq!(early["saves"]["autosaves"], 0, "{early}");
    assert_eq!(early["saves"]["autosave_failures"], 0, "{early}");
    assert!(top_level_json(&harness).is_empty());
    // The frame that reaches 10 s autosaves.
    t = frames(host, t, 1, 0.5);
    let now = settled_report(host);
    assert_eq!(now["saves"]["autosaves"], 1, "{now}");
    let files = slot_records(&harness);
    assert_eq!(files.len(), 1);
    assert!(harness.saves().join("mobile-host.json").is_file());
    let record: Value = serde_json::from_slice(&std::fs::read(&files[0]).unwrap()).unwrap();
    assert_eq!(record["tick"], now["tick"], "{record}");
    // The JSON and the disk write ran on the save worker: both timings are reported separately.
    assert!(now["saves"]["autosave_ms"].is_number(), "{now}");
    assert!(now["saves"]["autosave_write_ms"].is_number(), "{now}");
    // 60 s INACTIVE adds nothing (leaving ACTIVE writes an exit job, which is not an autosave).
    assert_eq!(unsafe { engine_host_lifecycle(host, EH_INACTIVE) }, EH_OK);
    t = frames(host, t, 120, 0.5);
    assert_eq!(settled_report(host)["saves"]["autosaves"], 1);
    assert_eq!(unsafe { engine_host_lifecycle(host, EH_ACTIVE) }, EH_OK);
    // The first frame back in ACTIVE restarts the clock and adds no time.
    frames(host, t, 22, 0.5);
    assert_eq!(settled_report(host)["saves"]["autosaves"], 2);
    unsafe { engine_host_destroy(host) };
}

/// C3 and L4: an exact restore sets `EH_STATE_PRESENTED` on its first draw. A progress restore has
/// not ticked: leaving ACTIVE writes nothing, so the exact slot and `previous` keep their bytes.
#[test]
fn presented_and_exit_saves_wait_for_a_tick() {
    const EH_STATE_PRESENTED: u32 = 8;
    let _serial = serial();
    let _contract = contract_on();
    let harness = Harness::new(EH_FLAG_DEV_DIAGNOSTICS);
    // Two jobs, so `previous` exists.
    let host = harness.running();
    let t = frames(host, 10., 20, 0.05);
    assert_eq!(unsafe { engine_host_lifecycle(host, EH_INACTIVE) }, EH_OK);
    assert_eq!(unsafe { engine_host_lifecycle(host, EH_ACTIVE) }, EH_OK);
    frames(host, t, 20, 0.05);
    assert_eq!(unsafe { engine_host_lifecycle(host, EH_BACKGROUND) }, EH_OK);
    unsafe { engine_host_destroy(host) };

    let host = relaunch(&harness);
    assert_eq!(saves_report(host)["path"], "exact");
    let restored = report(host)["tick"].clone();
    attach_active(host);
    let mut t = 10.;
    while report(host)["presented_frames"].as_u64().unwrap_or(0) == 0 {
        t = frames(host, t, 1, 0.001);
    }
    assert_eq!(report(host)["tick"], restored, "drawn before a step");
    assert_ne!(harness.last_host_state() & EH_STATE_PRESENTED, 0);
    unsafe { engine_host_destroy(host) };

    harness.set_generations(1, 2);
    let slots = [
        harness.exact_slot(),
        harness.progress_slot("auto"),
        harness.progress_slot("previous"),
    ];
    let bytes = || slots.each_ref().map(|slot| std::fs::read(slot).unwrap());
    let before = bytes();
    let host = relaunch(&harness);
    assert_eq!(saves_report(host)["path"], "progress");
    attach_active(host);
    assert_eq!(unsafe { engine_host_lifecycle(host, EH_INACTIVE) }, EH_OK);
    assert_eq!(unsafe { engine_host_lifecycle(host, EH_BACKGROUND) }, EH_OK);
    // Destroy drains the save worker.
    unsafe { engine_host_destroy(host) };
    assert_eq!(bytes(), before);
}

// ---- MH-07: the restore matrix (one test per branch) ----------------------------------------

#[test]
fn exact_when_compatible_and_current() {
    let _serial = serial();
    let _contract = contract_on();
    let harness = Harness::new(EH_FLAG_DEV_DIAGNOSTICS);
    run_and_close(&harness);
    assert!(harness.progress_slot("auto").is_file() && harness.exact_slot().is_file());
    let state = harness.host_state();
    assert_eq!(state["last_exit"], "background_saved", "{state}");
    assert_eq!(
        state["generations"]["exact"],
        state["generations"]["progress"]
    );
    let host = relaunch(&harness);
    let saves = saves_report(host);
    assert_eq!(saves["path"], "exact", "{saves}");
    assert_eq!(saves["exact_incompatible"], Value::Null);
    assert_eq!(saves["previous_exit"], "background_saved");
    assert_eq!(report(host)["loaded_save"], true);
    assert!(harness.faults().is_empty());
    unsafe { engine_host_destroy(host) };
}

#[test]
fn progress_when_exact_generation_older() {
    let _serial = serial();
    let _contract = contract_on();
    let harness = Harness::new(EH_FLAG_DEV_DIAGNOSTICS);
    run_and_close(&harness);
    harness.set_generations(1, 2);
    let host = relaunch(&harness);
    let saves = saves_report(host);
    assert_eq!(saves["path"], "progress", "{saves}");
    assert!(
        saves["exact_incompatible"]
            .as_str()
            .unwrap()
            .contains("older"),
        "{saves}"
    );
    assert_eq!(
        (saves["schema_from"].clone(), saves["schema_to"].clone()),
        (json!(2), json!(2))
    );
    assert!(saves["preparation_hash"].is_string());
    // A fresh entry seeded from progress starts at tick 0.
    assert_eq!(report(host)["tick"], 0);
    assert!(harness.faults().is_empty());
    unsafe { engine_host_destroy(host) };
}

#[test]
fn progress_only_policy_skips_exact() {
    let _serial = serial();
    let _contract = contract_on();
    let harness = Harness::new(EH_FLAG_DEV_DIAGNOSTICS);
    run_and_close(&harness);
    write_content(&harness.content, Some("progress_only"));
    let host = relaunch(&harness);
    let saves = saves_report(host);
    assert_eq!(saves["path"], "progress", "{saves}");
    assert_eq!(
        saves["exact_incompatible"],
        "restore policy is progress_only"
    );
    unsafe { engine_host_destroy(host) };
}

#[test]
fn progress_migrates_after_update() {
    let _serial = serial();
    let _contract = contract_on();
    let harness = Harness::new(EH_FLAG_DEV_DIAGNOSTICS);
    run_and_close(&harness);
    // An update: the progress slot holds schema 1 and the exact slot another build's checkpoint.
    put_progress(
        &harness,
        PROGRESS_GAME,
        "auto",
        &envelope(PROGRESS_GAME, 1, json!({"stage": 7})),
    );
    let build = "f".repeat(64);
    retarget_exact(&harness, &build);
    let old_exact = std::fs::read(harness.exact_slot()).unwrap();
    let host = relaunch(&harness);
    let saves = saves_report(host);
    assert_eq!(saves["path"], "progress", "{saves}");
    assert_eq!(
        (saves["schema_from"].clone(), saves["schema_to"].clone()),
        (json!(1), json!(2))
    );
    assert!(saves["exact_incompatible"].is_string(), "{saves}");
    // The old exact slot stays in place until the new run's first progress write.
    let superseded = harness.saves().join("superseded").join(&build);
    assert!(!superseded.exists());
    assert_eq!(std::fs::read(harness.exact_slot()).unwrap(), old_exact);
    attach_active(host);
    let t = frames(host, 10., 20, 0.05);
    assert!(!superseded.exists());
    assert_eq!(unsafe { engine_host_lifecycle(host, EH_INACTIVE) }, EH_OK);
    settled_report(host);
    frames(host, t, 1, 0.05);
    let saves = saves_report(host);
    assert_eq!(
        saves["superseded"],
        format!("superseded/{build}"),
        "{saves}"
    );
    let file = harness.exact_slot();
    assert_eq!(
        std::fs::read(superseded.join(file.file_name().unwrap())).unwrap(),
        old_exact
    );
    // The new run's exact slot replaced it, and the next launch continues it.
    assert_ne!(std::fs::read(&file).unwrap(), old_exact);
    assert_eq!(unsafe { engine_host_lifecycle(host, EH_BACKGROUND) }, EH_OK);
    unsafe { engine_host_destroy(host) };
    let host = relaunch(&harness);
    assert_eq!(saves_report(host)["path"], "exact");
    unsafe { engine_host_destroy(host) };
}

#[test]
fn previous_when_current_corrupt() {
    let _serial = serial();
    let _contract = contract_on();
    let harness = Harness::new(EH_FLAG_DEV_DIAGNOSTICS);
    // Two jobs: the second copies the first job's `auto` into `previous`.
    let host = harness.running();
    let t = frames(host, 10., 20, 0.05);
    assert_eq!(unsafe { engine_host_lifecycle(host, EH_INACTIVE) }, EH_OK);
    assert_eq!(unsafe { engine_host_lifecycle(host, EH_ACTIVE) }, EH_OK);
    frames(host, t, 20, 0.05);
    assert_eq!(unsafe { engine_host_lifecycle(host, EH_BACKGROUND) }, EH_OK);
    unsafe { engine_host_destroy(host) };
    assert!(harness.progress_slot("previous").is_file());
    // `auto` no longer validates, and the exact slot is older than progress.
    put_progress(
        &harness,
        PROGRESS_GAME,
        "auto",
        &envelope(PROGRESS_GAME, 2, json!({"level": 5000})),
    );
    harness.set_generations(1, 2);
    let host = relaunch(&harness);
    let saves = saves_report(host);
    assert_eq!(saves["path"], "previous", "{saves}");
    assert!(harness.faults().is_empty());
    unsafe { engine_host_destroy(host) };
}

#[test]
fn foreign_game_moves_and_starts_fresh() {
    let _serial = serial();
    let _contract = contract_on();
    let harness = Harness::new(EH_FLAG_DEV_DIAGNOSTICS);
    std::fs::create_dir_all(harness.saves()).unwrap();
    // A throwaway build under the same app id, with another game's progress.
    put_progress(
        &harness,
        "spike.other-game",
        "auto",
        &envelope("spike.other-game", 1, json!({"stage": 1})),
    );
    let host = relaunch(&harness);
    let saves = saves_report(host);
    assert_eq!(saves["path"], "foreign", "{saves}");
    assert!(harness.faults().is_empty(), "no recovery screen");
    let moved: Vec<_> = std::fs::read_dir(harness.saves().join("foreign/spike.other-game"))
        .unwrap()
        .flatten()
        .collect();
    assert_eq!(moved.len(), 1);
    assert!(slot_records(&harness).is_empty());
    attach_active(host);
    frames(host, 10., 20, 0.05);
    assert!(report(host)["tick"].as_u64().unwrap() > 0);
    unsafe { engine_host_destroy(host) };
}

#[test]
fn fresh_when_empty() {
    let _serial = serial();
    let _contract = contract_on();
    let harness = Harness::new(EH_FLAG_DEV_DIAGNOSTICS);
    let host = relaunch(&harness);
    let saves = saves_report(host);
    assert_eq!(saves["path"], "fresh", "{saves}");
    assert_eq!(saves["previous_exit"], Value::Null);
    assert_eq!(report(host)["loaded_save"], false);
    assert!(harness.faults().is_empty());
    unsafe { engine_host_destroy(host) };
}

#[test]
fn exact_only_game_recovers_instead_of_exit() {
    let _serial = serial();
    let harness = Harness::new(EH_FLAG_DEV_DIAGNOSTICS);
    run_and_close(&harness);
    corrupt(&harness);
    let host = relaunch(&harness);
    // RECOVERY with Retry, Export save and Start new; the handle lives and the disk is untouched.
    assert_eq!(
        harness.faults(),
        [("restore_failed".to_owned(), 7)],
        "{}",
        last_error(host)
    );
    assert_eq!(saves_report(host)["path"], "recovery");
    assert_eq!(frame(host, 1.), EH_FAULTED);
    for file in top_level_json(&harness) {
        assert_eq!(std::fs::read(file).unwrap(), b"broken");
    }
    unsafe { engine_host_destroy(host) };
}

#[test]
fn progress_only_without_a_contract_restores_exact() {
    // EI-737: the policy only applies to a game with a progress contract.
    let _serial = serial();
    let harness = Harness::new(EH_FLAG_DEV_DIAGNOSTICS);
    run_and_close(&harness);
    write_content(&harness.content, Some("progress_only"));
    let host = relaunch(&harness);
    let saves = saves_report(host);
    assert_eq!(saves["path"], "exact", "{saves}");
    assert_eq!(saves["exact_incompatible"], Value::Null);
    assert_eq!(report(host)["loaded_save"], true);
    assert!(harness.faults().is_empty());
    unsafe { engine_host_destroy(host) };
}

// ---- MH-07: F4 EXPORT_SAVES, SAVE_IN_FLIGHT, and the EI-438 commit barrier -------------------

fn export(host: *mut EngineHost, dir: &Path) -> u32 {
    let dir = CString::new(dir.to_str().unwrap()).unwrap();
    unsafe { engine_host_recover(host, EH_RECOVERY_EXPORT_SAVES, dir.as_ptr()) }
}
fn count_files(dir: &Path) -> usize {
    std::fs::read_dir(dir).map_or(0, |entries| {
        entries
            .flatten()
            .map(|entry| {
                if entry.path().is_dir() {
                    count_files(&entry.path())
                } else {
                    1
                }
            })
            .sum()
    })
}

#[test]
fn export_saves_bounded() {
    let _serial = serial();
    let harness = Harness::new(EH_FLAG_DEV_DIAGNOSTICS);
    run_and_close(&harness);
    corrupt(&harness);
    let host = relaunch(&harness);
    assert_eq!(saves_report(host)["path"], "recovery");
    let out = tempfile::tempdir().unwrap();
    let base = out.path().canonicalize().unwrap();
    // Every regular file under saves/, with relative paths: slot, host state, journal.
    let first = base.join("first");
    std::fs::create_dir(&first).unwrap();
    assert_eq!(export(host, &first), EH_OK, "{}", last_error(host));
    assert_eq!(count_files(&first), count_files(&harness.saves()));
    assert!(first.join("mobile-host.json").is_file() && first.join("platform.journal").is_file());
    // A non-empty directory is refused.
    assert_eq!(export(host, &first), EH_ERR);
    // 65 files are refused with nothing copied.
    let extra = harness.saves().join("extra");
    std::fs::create_dir(&extra).unwrap();
    let existing = count_files(&harness.saves());
    for n in 0..(65 - existing) {
        std::fs::write(extra.join(format!("{n}.bin")), b"x").unwrap();
    }
    assert_eq!(count_files(&harness.saves()), 65);
    let second = base.join("second");
    std::fs::create_dir(&second).unwrap();
    assert_eq!(export(host, &second), EH_ERR);
    assert_eq!(count_files(&second), 0);
    // 64 MiB + 1 byte is refused with nothing copied.
    std::fs::remove_dir_all(&extra).unwrap();
    std::fs::create_dir(&extra).unwrap();
    let saved: u64 = std::fs::read_dir(harness.saves())
        .unwrap()
        .flatten()
        .filter_map(|entry| {
            entry
                .metadata()
                .ok()
                .filter(|m| m.is_file())
                .map(|m| m.len())
        })
        .sum();
    let big = std::fs::File::create(extra.join("big.bin")).unwrap();
    big.set_len(64 * 1024 * 1024 + 1 - saved).unwrap();
    assert_eq!(export(host, &second), EH_ERR);
    assert_eq!(count_files(&second), 0);
    // The handle stays in RECOVERY.
    assert_eq!(frame(host, 1.), EH_FAULTED);
    unsafe { engine_host_destroy(host) };
}

#[test]
fn save_in_flight_flag_and_one_wake() {
    let _serial = serial();
    let harness = Harness::new(EH_FLAG_DEV_DIAGNOSTICS);
    let host = harness.running();
    let t = frames(host, 10., 20, 0.05);
    assert_eq!(harness.wakes(), 0);
    assert_eq!(harness.last_host_state() & EH_STATE_SAVE_IN_FLIGHT, 0);
    // Leaving ACTIVE enqueues the exit job: the flag is set from the queueing.
    assert_eq!(unsafe { engine_host_lifecycle(host, EH_INACTIVE) }, EH_OK);
    assert_ne!(harness.last_host_state() & EH_STATE_SAVE_IN_FLIGHT, 0);
    assert_eq!(settled_report(host)["saves"]["autosave_pending"], false);
    assert_eq!(harness.wakes(), 1, "one wake for the finished job");
    // Until a poll processes the completion, the job is still in flight.
    assert_eq!(saves_report(host)["in_flight"], true);
    // A second job finished before the next poll or frame does not wake again (C8).
    assert_eq!(unsafe { engine_host_lifecycle(host, EH_ACTIVE) }, EH_OK);
    assert_eq!(unsafe { engine_host_lifecycle(host, EH_INACTIVE) }, EH_OK);
    assert_eq!(settled_report(host)["saves"]["autosave_pending"], false);
    assert_eq!(harness.wakes(), 1);
    poll(host);
    let saves = saves_report(host);
    assert_eq!(saves["in_flight"], false, "{saves}");
    assert_eq!(saves["jobs"], 2, "{saves}");
    assert_eq!(harness.last_host_state() & EH_STATE_SAVE_IN_FLIGHT, 0);
    frames(host, t, 2, 0.05);
    assert_eq!(harness.wakes(), 1);
    unsafe { engine_host_destroy(host) };
}

#[test]
fn restore_reports_every_slot_on_every_path() {
    let _serial = serial();
    let _contract = contract_on();
    let harness = Harness::new(EH_FLAG_DEV_DIAGNOSTICS);
    // Fresh: one report, of an empty set, at the binding poll.
    let host = relaunch(&harness);
    let saves = saves_report(host);
    assert_eq!(
        (saves["slot_reports"].clone(), saves["restorable"].clone()),
        (json!(1), json!([])),
        "{saves}"
    );
    attach_active(host);
    let t = frames(host, 10., 20, 0.05);
    assert_eq!(unsafe { engine_host_lifecycle(host, EH_INACTIVE) }, EH_OK);
    assert_eq!(unsafe { engine_host_lifecycle(host, EH_ACTIVE) }, EH_OK);
    frames(host, t, 20, 0.05);
    assert_eq!(unsafe { engine_host_lifecycle(host, EH_BACKGROUND) }, EH_OK);
    unsafe { engine_host_destroy(host) };
    // The exact path still lists `auto` and `previous`.
    let host = relaunch(&harness);
    let saves = saves_report(host);
    assert_eq!(saves["path"], "exact");
    assert_eq!(
        (saves["slot_reports"].clone(), saves["restorable"].clone()),
        (json!(1), json!([0, 1])),
        "{saves}"
    );
    unsafe { engine_host_destroy(host) };
    // So does the progress path.
    harness.set_generations(1, 2);
    let host = relaunch(&harness);
    let saves = saves_report(host);
    assert_eq!(saves["path"], "progress");
    assert_eq!(saves["restorable"], json!([0, 1]), "{saves}");
    unsafe { engine_host_destroy(host) };
    // RECOVERY lists what parses (nothing here); START_NEW reports an empty set, no job.
    corrupt(&harness);
    let host = relaunch(&harness);
    let saves = saves_report(host);
    assert_eq!(saves["path"], "recovery");
    assert_eq!(
        (saves["slot_reports"].clone(), saves["restorable"].clone()),
        (json!(1), json!([])),
        "{saves}"
    );
    assert_eq!(
        unsafe { engine_host_recover(host, EH_RECOVERY_START_NEW, ptr::null()) },
        EH_OK,
        "{}",
        last_error(host)
    );
    poll(host);
    let saves = saves_report(host);
    assert_eq!(
        (saves["slot_reports"].clone(), saves["restorable"].clone()),
        (json!(2), json!([])),
        "{saves}"
    );
    assert_eq!(
        (saves["jobs"].clone(), saves["commits"].clone()),
        (json!(0), json!(0)),
        "{saves}"
    );
    unsafe { engine_host_destroy(host) };
}

#[test]
fn one_job_one_commit_call() {
    let _serial = serial();
    let _contract = contract_on();
    let harness = Harness::new(EH_FLAG_DEV_DIAGNOSTICS);
    let host = harness.running();
    let t = frames(host, 10., 20, 0.05);
    assert_eq!(saves_report(host)["commits"], 0);
    // First job: `auto` only. Nothing is reported before a poll after the whole job.
    assert_eq!(unsafe { engine_host_lifecycle(host, EH_INACTIVE) }, EH_OK);
    assert_eq!(settled_report(host)["saves"]["commits"], 0);
    let state = harness.host_state();
    assert_eq!(state["generations"]["exact"], 1, "{state}");
    poll(host);
    assert_eq!(saves_report(host)["commits"], 1);
    // Second job: `previous` and `auto` in one call.
    assert_eq!(unsafe { engine_host_lifecycle(host, EH_ACTIVE) }, EH_OK);
    let t = frames(host, t, 20, 0.05);
    assert_eq!(unsafe { engine_host_lifecycle(host, EH_INACTIVE) }, EH_OK);
    settled_report(host);
    assert!(harness.progress_slot("previous").is_file());
    poll(host);
    let saves = saves_report(host);
    assert_eq!(
        (saves["jobs"].clone(), saves["commits"].clone()),
        (json!(2), json!(2)),
        "{saves}"
    );
    assert_eq!(saves["last_error"], Value::Null, "{saves}");
    frames(host, t, 2, 0.05);
    assert_eq!(saves_report(host)["commits"], 2);
    unsafe { engine_host_destroy(host) };
}

#[test]
fn failed_exact_write_prefers_progress() {
    let _serial = serial();
    let _contract = contract_on();
    let harness = Harness::new(EH_FLAG_DEV_DIAGNOSTICS);
    run_and_close(&harness);
    let host = relaunch(&harness);
    attach_active(host);
    frames(host, 10., 20, 0.05);
    {
        let _fail = FailWrites::new("exact");
        assert_eq!(unsafe { engine_host_lifecycle(host, EH_INACTIVE) }, EH_OK);
        settled_report(host);
    }
    poll(host);
    let saves = saves_report(host);
    // The job is reported: `mobile-host.json` records the exact slot as older.
    assert_eq!(saves["commits"], 1, "{saves}");
    assert!(
        saves["last_error"].as_str().unwrap().contains("exact"),
        "{saves}"
    );
    let state = harness.host_state();
    assert!(
        state["generations"]["exact"].as_u64() < state["generations"]["progress"].as_u64(),
        "{state}"
    );
    unsafe { engine_host_destroy(host) };
    let host = relaunch(&harness);
    assert_eq!(saves_report(host)["path"], "progress");
    // Both the exact write and the host state fail: the job is not reported.
    attach_active(host);
    frames(host, 10., 20, 0.05);
    let before = harness.host_state();
    {
        let _fail = FailWrites::new("exact,host");
        assert_eq!(unsafe { engine_host_lifecycle(host, EH_INACTIVE) }, EH_OK);
        settled_report(host);
    }
    poll(host);
    let saves = saves_report(host);
    assert_eq!(
        (saves["jobs"].clone(), saves["commits"].clone()),
        (json!(1), json!(0)),
        "{saves}"
    );
    assert_eq!(harness.host_state(), before);
    unsafe { engine_host_destroy(host) };
}

// ---- MH-07 gate fixes: unreadable records never stop saving; ineligible exact never restores --

/// Every file under `saves/` with its bytes (the disk, for "untouched" checks).
fn disk_snapshot(harness: &Harness) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
    fn walk(dir: &Path, out: &mut std::collections::BTreeMap<PathBuf, Vec<u8>>) {
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, out);
            } else if path.file_name().is_some_and(|name| name != ".lock") {
                out.insert(path.clone(), std::fs::read(&path).unwrap());
            }
        }
    }
    let mut out = std::collections::BTreeMap::new();
    walk(&harness.saves(), &mut out);
    out
}

#[test]
fn garbage_auto_beside_a_good_exact_slot_still_saves() {
    let _serial = serial();
    let _contract = contract_on();
    let harness = Harness::new(EH_FLAG_DEV_DIAGNOSTICS);
    run_and_close(&harness);
    std::fs::write(harness.progress_slot("auto"), b"broken").unwrap();
    let host = relaunch(&harness);
    assert_eq!(saves_report(host)["path"], "exact");
    let first_tick = report(host)["tick"].as_u64().unwrap();
    attach_active(host);
    let t = frames(host, 10., 40, 0.05);
    assert_eq!(unsafe { engine_host_lifecycle(host, EH_BACKGROUND) }, EH_OK);
    let _ = t;
    unsafe { engine_host_destroy(host) };
    // The garbage moved aside (never deleted); auto and exact were rewritten.
    let moved = harness
        .saves()
        .join("superseded/unknown")
        .join(harness.progress_slot("auto").file_name().unwrap());
    assert_eq!(std::fs::read(moved).unwrap(), b"broken");
    assert_ne!(
        std::fs::read(harness.progress_slot("auto")).unwrap(),
        b"broken"
    );
    assert!(harness.exact_slot().is_file());
    let host = relaunch(&harness);
    assert_eq!(saves_report(host)["path"], "exact");
    assert!(report(host)["tick"].as_u64().unwrap() > first_tick);
    assert!(harness.faults().is_empty());
    unsafe { engine_host_destroy(host) };
}

#[test]
fn garbage_exact_beside_a_good_auto_goes_to_superseded_unknown() {
    let _serial = serial();
    let _contract = contract_on();
    let harness = Harness::new(EH_FLAG_DEV_DIAGNOSTICS);
    run_and_close(&harness);
    std::fs::write(harness.exact_slot(), b"broken").unwrap();
    let host = relaunch(&harness);
    assert_eq!(saves_report(host)["path"], "progress");
    attach_active(host);
    frames(host, 10., 40, 0.05);
    assert_eq!(unsafe { engine_host_lifecycle(host, EH_BACKGROUND) }, EH_OK);
    unsafe { engine_host_destroy(host) };
    let moved = harness
        .saves()
        .join("superseded/unknown")
        .join(harness.exact_slot().file_name().unwrap());
    assert_eq!(std::fs::read(moved).unwrap(), b"broken");
    let written = std::fs::read(harness.exact_slot()).unwrap();
    assert_ne!(written, b"broken");
    assert!(serde_json::from_slice::<Value>(&written).is_ok());
    assert!(harness.faults().is_empty());
}

#[test]
fn ineligible_exact_slot_never_restores() {
    let _serial = serial();
    let _contract = contract_on();
    let harness = Harness::new(EH_FLAG_DEV_DIAGNOSTICS);
    run_and_close(&harness);
    // An `auto` the contract rejects, and no `previous`.
    put_progress(
        &harness,
        PROGRESS_GAME,
        "auto",
        &envelope(PROGRESS_GAME, 2, json!({"level": 5000})),
    );
    assert!(!harness.progress_slot("previous").exists());
    for trigger in ["policy", "generations"] {
        if trigger == "policy" {
            write_content(&harness.content, Some("progress_only"));
        } else {
            write_content(&harness.content, None);
            harness.set_generations(1, 2);
        }
        let before = disk_snapshot(&harness);
        let host = relaunch(&harness);
        let saves = saves_report(host);
        assert_eq!(saves["path"], "recovery", "{trigger}: {saves}");
        assert_eq!(
            harness.faults().last(),
            Some(&("restore_failed".to_owned(), 7)),
            "{trigger}"
        );
        unsafe { engine_host_destroy(host) };
        assert_eq!(disk_snapshot(&harness), before, "{trigger}: disk changed");
    }
}
