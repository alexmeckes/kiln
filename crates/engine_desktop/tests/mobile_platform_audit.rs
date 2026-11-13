//! PS-10: the exactly-once audit's MobileCore rows (`docs/audits/ps-10-exactly-once.md`), driven
//! through the real `engine_host_*` functions on the macOS embed configuration. Grants reach the
//! world without a provider, through the journal: launch 1 runs on a journal holding one entry
//! for a fixed instance, so J9 creates the world's mark for it; reward entries are then appended
//! above that mark and the next launch injects them. "Granted" is a `Grant::AdReward` in the
//! inbox of the next saved slot's durable section. The ABI symbols, the fixture and its
//! switches come from `mobile_device_loss`; the harness below is this file's own copy.
use super::mobile_device_loss::{
    ADS_SHOW, FAIL_STEP, engine_host_service_event, engine_host_touch,
};
use super::mobile_device_loss::{
    PLACEMENT, PROGRESS_GAME, application, contract_on, fixture, placement_on, serial,
};
use super::mobile_device_loss::{
    engine_host_attach_surface, engine_host_destroy, engine_host_frame, engine_host_last_error,
    engine_host_lifecycle, engine_host_poll, engine_host_prepare, engine_host_recover,
};

use engine_core::progress::ProgressSave;
use engine_desktop::native::mobile::ffi::{
    EhCallbacks, EhClockSample, EhConfig, EngineHost, debug_inject_panic, debug_platform_mock,
    debug_report,
};
use engine_desktop::{SaveStore, SlotRevisionGuard, StorageRequest};
use engine_platform::durable::{SECTION_NAME, Section};
use engine_platform::state::{Grant, InboxItem};
use engine_platform_host::durable_view_of_progress;
use engine_platform_host::host::journal::{Body, Journal};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    ffi::{CString, c_char, c_void},
    path::{Path, PathBuf},
    ptr,
    sync::Mutex,
};
use uuid::Uuid;

const EH_OK: u32 = 0;
const EH_ACTIVE: u32 = 0;
const EH_INACTIVE: u32 = 1;
const EH_BACKGROUND: u32 = 3;
const EH_SURFACE_HEADLESS: u32 = 3;
const EH_FLAG_DEV_DIAGNOSTICS: u32 = 1;
const EH_RECOVERY_START_NEW: u32 = 4;
const APP: &str = "com.engine.mobile-loss";
const AUTO: u8 = 0;
const PREVIOUS: u8 = 1;
/// The fixed instance of every seeded journal.
const INSTANCE: Uuid = Uuid::from_u128(0x5010_0000_0000_4000_8000_0000_0000_0001);

#[derive(Default)]
struct Shell {
    faults: Mutex<Vec<(String, u32)>>,
    /// MH-09a: every `service_request` (service, message), as the modules receive them.
    requests: Mutex<Vec<(String, Value)>>,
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
unsafe extern "C" fn on_request(
    user: *mut c_void,
    service: *const c_char,
    json: *const u8,
    len: usize,
) {
    let bytes = unsafe { std::slice::from_raw_parts(json, len) };
    let message = serde_json::from_slice(bytes).unwrap_or(Value::Null);
    unsafe {
        shell(user)
            .requests
            .lock()
            .unwrap()
            .push((text(service), message))
    };
}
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
    let config = json!({"format":"engine-desktop","version":1,"app_id":APP,"app_name":"Mobile Loss","app_version":"1.0.0","backend":"native","width":390,"height":844,"payloads":payloads});
    std::fs::write(
        root.join("desktop.json"),
        serde_json::to_vec(&config).unwrap(),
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
        harness.config.flags = EH_FLAG_DEV_DIAGNOSTICS;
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
    fn saves(&self) -> PathBuf {
        self.data.join("saves")
    }
    fn slot(&self, id: &str) -> PathBuf {
        self.saves().join(format!("{}.json", hash(id.as_bytes())))
    }
    fn exact_slot(&self) -> PathBuf {
        let scene = fixture::scene(&"a".repeat(64));
        self.slot(&format!("desktop:{APP}:{}:quick", scene.id))
    }
    fn progress_slot(&self, slot: u8) -> PathBuf {
        let name = if slot == AUTO { "auto" } else { "previous" };
        self.slot(&format!("desktop:{APP}:progress:{PROGRESS_GAME}:{name}"))
    }
    fn journal_path(&self) -> PathBuf {
        self.saves().join("platform.journal")
    }
    fn journal(&self) -> Journal {
        Journal::load(&std::fs::read(self.journal_path()).unwrap()).expect("a readable journal")
    }
    fn set_generations(&self, exact: u64, progress: u64) {
        let path = self.saves().join("mobile-host.json");
        let mut state: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        state["generations"] = json!({"exact": exact, "progress": progress});
        std::fs::write(&path, serde_json::to_vec(&state).unwrap()).unwrap();
    }
    fn faults(&self) -> Vec<(String, u32)> {
        self.shell.faults.lock().unwrap().clone()
    }
    /// Every file under `saves/`, for putting a device back to one state.
    fn snapshot(&self) -> BTreeMap<PathBuf, Vec<u8>> {
        fn walk(dir: &Path, out: &mut BTreeMap<PathBuf, Vec<u8>>) {
            for entry in std::fs::read_dir(dir).unwrap().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    walk(&path, out);
                } else if path.file_name().is_some_and(|name| name != ".lock") {
                    out.insert(path.clone(), std::fs::read(&path).unwrap());
                }
            }
        }
        let mut out = BTreeMap::new();
        walk(&self.saves(), &mut out);
        out
    }
    fn put_back(&self, snapshot: &BTreeMap<PathBuf, Vec<u8>>) {
        std::fs::remove_dir_all(self.saves()).unwrap();
        for (path, bytes) in snapshot {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, bytes).unwrap();
        }
    }
}

/// A journal of `INSTANCE` holding `entries` reward entries for the placement (seq 1..).
fn seed_journal(harness: &Harness, entries: usize) {
    let mut journal = Journal::fresh(INSTANCE);
    for _ in 0..entries {
        journal.add_grant(Body::AdReward {
            placement: PLACEMENT.into(),
        });
    }
    journal.mark_dirty();
    let image = journal.take_write().unwrap();
    std::fs::create_dir_all(harness.saves()).unwrap();
    std::fs::write(harness.journal_path(), image.bytes).unwrap();
}
/// Append `count` persisted reward entries to the journal on disk; returns the new head seq.
fn append_rewards(harness: &Harness, count: usize) -> u64 {
    let mut journal = harness.journal();
    for _ in 0..count {
        journal.add_grant(Body::AdReward {
            placement: PLACEMENT.into(),
        });
    }
    let head = journal.next_seq - 1;
    let image = journal.take_write().unwrap();
    std::fs::write(harness.journal_path(), image.bytes).unwrap();
    head
}
fn record_save(path: &Path) -> ProgressSave {
    let item: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    serde_json::from_str(item["json"].as_str().unwrap()).unwrap()
}
fn section(path: &Path) -> Section {
    let save = record_save(path);
    serde_json::from_value(save.engine[SECTION_NAME].data.clone()).unwrap()
}
fn mark_of(section: &Section) -> u64 {
    section
        .ledger
        .hwm
        .get(&INSTANCE.to_string())
        .map_or(0, |m| m.seq)
}
fn reward_grants(section: &Section) -> usize {
    section
        .inbox
        .items
        .iter()
        .filter(|entry| matches!(&entry.item, InboxItem::Grant(Grant::AdReward { placement, .. }) if placement == PLACEMENT))
        .count()
}
/// The seqs of every `floor_raised` receipt for `INSTANCE` the exact slot's world still holds.
fn floor_receipts(harness: &Harness) -> Vec<u64> {
    let raw = String::from_utf8(std::fs::read(harness.exact_slot()).unwrap()).unwrap();
    let needle = format!("{INSTANCE} seq ");
    let mut out = Vec::new();
    for (at, _) in raw.match_indices("floor_raised") {
        let rest = &raw[at..];
        if let Some(found) = rest.find(&needle) {
            let digits: String = rest[found + needle.len()..]
                .chars()
                .take_while(char::is_ascii_digit)
                .collect();
            out.push(digits.parse().unwrap());
        }
    }
    // The record carries the world more than once (checkpoint and snapshot).
    out.sort_unstable();
    out.dedup();
    out
}
fn put_progress(harness: &Harness, slot: &str, save: &ProgressSave) {
    let store = SaveStore::open(&harness.saves(), APP).unwrap();
    let id = format!("desktop:{APP}:progress:{PROGRESS_GAME}:{slot}");
    let current = store
        .execute(StorageRequest::Get { id: id.clone() })
        .unwrap();
    let json = serde_json::to_string(save).unwrap();
    let item = json!({"id":id,"slot":slot,"label":save.label,"format":save.format,"game_id":PROGRESS_GAME,
        "schema_version":save.schema_version,"revision":hash(json.as_bytes()),"updated_at":"audit","json":json});
    store
        .execute(StorageRequest::Put {
            item,
            expected_revision: SlotRevisionGuard::Expected(
                current["revision"].as_str().map(str::to_owned),
            ),
        })
        .unwrap();
}
/// Sets `ENGINE_MOBILE_FAIL_WRITES` (debug builds) until dropped; tests hold `serial()`.
struct FailWrites;
impl FailWrites {
    fn new(writes: &str) -> Self {
        // SAFETY: the tests of this binary are serialized; only the one live handle reads it.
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
fn frames(host: *mut EngineHost, from: f64, count: usize, dt: f64) -> f64 {
    let mut t = from;
    for _ in 0..count {
        t += dt;
        assert_eq!(
            unsafe { engine_host_frame(host, t) },
            EH_OK,
            "{}",
            last_error(host)
        );
    }
    t
}
fn report(host: *mut EngineHost) -> Value {
    unsafe { debug_report(host) }.expect("a live host")
}
fn settled(host: *mut EngineHost) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while report(host)["saves"]["autosave_pending"] != false && std::time::Instant::now() < deadline
    {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}
fn poll(host: *mut EngineHost) {
    assert_eq!(
        unsafe { engine_host_poll(host) },
        EH_OK,
        "{}",
        last_error(host)
    );
}
fn saves_report(host: *mut EngineHost) -> Value {
    report(host)["saves"].clone()
}
/// Prepare, then the binding poll (the launch set is reported there).
fn relaunch(harness: &Harness) -> *mut EngineHost {
    let mut host = ptr::null_mut();
    let mut error = [0 as c_char; 256];
    let status =
        unsafe { engine_host_prepare(&harness.config, &mut host, error.as_mut_ptr(), 256) };
    assert_eq!(status, EH_OK, "{}", unsafe { text(error.as_ptr()) });
    poll(host);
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
/// Run a launched host for a second, leave ACTIVE (one save job), poll its report and close.
fn run_save_close(host: *mut EngineHost) {
    attach_active(host);
    frames(host, 10., 20, 0.05);
    assert_eq!(unsafe { engine_host_lifecycle(host, EH_BACKGROUND) }, EH_OK);
    settled(host);
    poll(host);
    unsafe { engine_host_destroy(host) };
}
/// Launch 1 on a journal holding one entry: the J9 floor creates the world's mark (1) for
/// `INSTANCE`, and the closing job saves it.
fn first_launch(harness: &Harness) {
    seed_journal(harness, 1);
    run_save_close(relaunch(harness));
    let auto = section(&harness.progress_slot(AUTO));
    assert_eq!(mark_of(&auto), 1);
    assert_eq!(reward_grants(&auto), 0);
    assert_eq!(floor_receipts(harness), [1]);
}
/// A relaunch run to its closing save: (the newly saved `auto` section, floors after launch 1).
fn relaunch_and_save(harness: &Harness) -> (Section, Vec<u64>) {
    run_save_close(relaunch(harness));
    let floors = floor_receipts(harness)
        .into_iter()
        .filter(|seq| *seq != 1)
        .collect();
    (section(&harness.progress_slot(AUTO)), floors)
}
/// The journal's slot marks never exceed what each slot's own envelope holds.
fn assert_slot_marks_bounded(harness: &Harness) {
    for (slot, mark) in harness.journal().slots {
        let path = harness.progress_slot(slot);
        let held = std::fs::read(&path)
            .ok()
            .and_then(|_| durable_view_of_progress(&record_save(&path)))
            .and_then(|view| view.instance_marks.get(&INSTANCE).copied())
            .unwrap_or(0);
        assert!(
            mark <= held,
            "slot {slot}: journal {mark} > envelope {held}"
        );
    }
}

// ---- M1: a save job's failed writes (MH-07's design) ----------------------------------------

#[test]
fn m1_failed_writes_report_as_designed_and_marks_stay_bounded() {
    let _serial = serial();
    let _contract = contract_on();
    let _placement = placement_on();
    let harness = Harness::new();
    first_launch(&harness);
    for (fail, commits) in [("exact", 1), ("host", 1), ("exact,host", 0)] {
        append_rewards(&harness, 1);
        let host = relaunch(&harness);
        attach_active(host);
        frames(host, 10., 20, 0.05);
        {
            let _fail = FailWrites::new(fail);
            assert_eq!(unsafe { engine_host_lifecycle(host, EH_INACTIVE) }, EH_OK);
            settled(host);
        }
        poll(host);
        let saves = saves_report(host);
        assert_eq!(saves["jobs"], 1, "{fail}: {saves}");
        assert_eq!(saves["commits"], commits, "{fail}: {saves}");
        unsafe { engine_host_destroy(host) };
        assert_slot_marks_bounded(&harness);
        // The next launch lists every slot on disk, whatever the job reported.
        let host = relaunch(&harness);
        let saves = saves_report(host);
        assert_eq!(saves["slot_reports"], 1, "{fail}: {saves}");
        assert_eq!(saves["restorable"], json!([0, 1]), "{fail}: {saves}");
        if fail == "exact" {
            assert_eq!(saves["path"], "progress", "{saves}");
        }
        unsafe { engine_host_destroy(host) };
        assert_slot_marks_bounded(&harness);
    }
    assert!(harness.faults().is_empty(), "{:?}", harness.faults());
}

// ---- M2: rotation keeps the earlier capture's mark (I8, J3) -----------------------------------

#[test]
fn m2_rotated_previous_keeps_the_earlier_mark_and_grants_once_from_each_slot() {
    let _serial = serial();
    let _contract = contract_on();
    let _placement = placement_on();
    let harness = Harness::new();
    first_launch(&harness);
    let head = append_rewards(&harness, 2);
    assert_eq!(head, 3);
    // Two jobs back to back: `auto` (mark 1) rotates into `previous`, then again.
    let host = relaunch(&harness);
    attach_active(host);
    let t = frames(host, 10., 20, 0.05);
    assert_eq!(unsafe { engine_host_lifecycle(host, EH_INACTIVE) }, EH_OK);
    settled(host);
    poll(host);
    let first = (
        section(&harness.progress_slot(PREVIOUS)),
        section(&harness.progress_slot(AUTO)),
    );
    assert_eq!((mark_of(&first.0), mark_of(&first.1)), (1, 3));
    assert_eq!(
        harness.journal().slots,
        BTreeMap::from([(AUTO, 3), (PREVIOUS, 1)])
    );
    assert_eq!(unsafe { engine_host_lifecycle(host, EH_ACTIVE) }, EH_OK);
    frames(host, t, 20, 0.05);
    assert_eq!(unsafe { engine_host_lifecycle(host, EH_BACKGROUND) }, EH_OK);
    settled(host);
    poll(host);
    assert_eq!(saves_report(host)["commits"], 2);
    unsafe { engine_host_destroy(host) };
    // The rotated `previous` is the first job's capture, with its mark.
    assert_eq!(mark_of(&section(&harness.progress_slot(PREVIOUS))), 3);
    assert_eq!(
        harness.journal().slots,
        BTreeMap::from([(AUTO, 3), (PREVIOUS, 3)])
    );
    assert_slot_marks_bounded(&harness);
    let rest = harness.snapshot();
    // Append two more; relaunch from the exact slot, then `auto`, then `previous`.
    let rest = {
        harness.put_back(&rest);
        append_rewards(&harness, 2);
        harness.snapshot()
    };
    for (name, remove) in [
        ("exact", vec![]),
        ("progress", vec![harness.exact_slot()]),
        (
            "previous",
            vec![harness.exact_slot(), harness.progress_slot(AUTO)],
        ),
    ] {
        harness.put_back(&rest);
        for path in &remove {
            std::fs::remove_file(path).unwrap();
        }
        let host = relaunch(&harness);
        assert_eq!(saves_report(host)["path"], name);
        unsafe { engine_host_destroy(host) };
        let (auto, floors) = relaunch_and_save(&harness);
        assert!(
            floors.is_empty(),
            "{name}: no floor on the relaunch: {floors:?}"
        );
        assert_eq!(
            mark_of(&auto),
            5,
            "{name}: moved by exactly the appended count"
        );
        assert_eq!(reward_grants(&auto), 4, "{name}: 2 held + 2 granted once");
    }
}

// ---- M3: every restore path reports its slots once; grants once or the head floor -----------

#[test]
fn m3_progress_after_an_update_grants_once() {
    let _serial = serial();
    let _contract = contract_on();
    let _placement = placement_on();
    let harness = Harness::new();
    first_launch(&harness);
    append_rewards(&harness, 3);
    harness.set_generations(1, 2);
    let host = relaunch(&harness);
    let saves = saves_report(host);
    assert_eq!(saves["path"], "progress", "{saves}");
    assert_eq!(
        (saves["slot_reports"].clone(), saves["restorable"].clone()),
        (json!(1), json!([0])),
        "{saves}"
    );
    unsafe { engine_host_destroy(host) };
    harness.set_generations(1, 2);
    let (auto, floors) = relaunch_and_save(&harness);
    assert!(floors.is_empty(), "{floors:?}");
    assert_eq!((mark_of(&auto), reward_grants(&auto)), (4, 3));
}

#[test]
fn m3_fresh_foreign_and_start_new_floor_at_the_head() {
    let _serial = serial();
    let _contract = contract_on();
    let _placement = placement_on();
    // Fresh: no slot, a journal with three entries: the head floor, nothing granted.
    let harness = Harness::new();
    seed_journal(&harness, 3);
    let host = relaunch(&harness);
    let saves = saves_report(host);
    assert_eq!(saves["path"], "fresh", "{saves}");
    assert_eq!(saves["restorable"], json!([]), "{saves}");
    run_save_close(host);
    let auto = section(&harness.progress_slot(AUTO));
    assert_eq!((mark_of(&auto), reward_grants(&auto)), (3, 0));
    assert_eq!(floor_receipts(&harness), [3]);

    // Foreign: another game's slot is moved aside and the world starts at the head.
    let harness = Harness::new();
    seed_journal(&harness, 2);
    let mut other = record_save(&{
        // A valid envelope of another game: the fixture's own save, renamed.
        let donor = Harness::new();
        seed_journal(&donor, 1);
        run_save_close(relaunch(&donor));
        let path = std::env::temp_dir().join(format!("ps10-donor-{}.json", std::process::id()));
        std::fs::copy(donor.progress_slot(AUTO), &path).unwrap();
        path
    });
    other.game_id = "audit.other-game".into();
    other.checksum = other.digest().unwrap();
    {
        let store = SaveStore::open(&harness.saves(), APP).unwrap();
        let id = format!("desktop:{APP}:progress:audit.other-game:auto");
        let json = serde_json::to_string(&other).unwrap();
        let item = json!({"id":id,"slot":"auto","label":other.label,"format":other.format,"game_id":"audit.other-game",
            "schema_version":other.schema_version,"revision":hash(json.as_bytes()),"updated_at":"audit","json":json});
        store
            .execute(StorageRequest::Put {
                item,
                expected_revision: SlotRevisionGuard::Expected(None),
            })
            .unwrap();
    }
    let host = relaunch(&harness);
    let saves = saves_report(host);
    assert_eq!(saves["path"], "foreign", "{saves}");
    assert_eq!(saves["restorable"], json!([]), "{saves}");
    run_save_close(host);
    let auto = section(&harness.progress_slot(AUTO));
    assert_eq!((mark_of(&auto), reward_grants(&auto)), (2, 0));
    assert_eq!(floor_receipts(&harness), [2]);

    // START_NEW from RECOVERY: `restorable_slots(&[])`, the head floor, nothing granted again.
    let harness = Harness::new();
    first_launch(&harness);
    let head = append_rewards(&harness, 2);
    for file in std::fs::read_dir(harness.saves()).unwrap().flatten() {
        let path = file.path();
        if path.extension().is_some_and(|ext| ext == "json") {
            std::fs::write(path, b"broken").unwrap();
        }
    }
    let host = relaunch(&harness);
    let saves = saves_report(host);
    assert_eq!(saves["path"], "recovery", "{saves}");
    assert_eq!(saves["restorable"], json!([]), "{saves}");
    assert_eq!(
        unsafe { engine_host_recover(host, EH_RECOVERY_START_NEW, ptr::null()) },
        EH_OK,
        "{}",
        last_error(host)
    );
    poll(host);
    assert_eq!(saves_report(host)["slot_reports"], 2);
    run_save_close(host);
    let auto = section(&harness.progress_slot(AUTO));
    assert_eq!((mark_of(&auto), reward_grants(&auto)), (head, 0));
    assert_eq!(
        floor_receipts(&harness),
        [head],
        "the head floor is expected here"
    );
}

// ---- M4: RECOVERY's listing boundary (accepted limits) ----------------------------------------

#[test]
fn m4_recovery_lists_a_slot_whose_section_validates_only() {
    let _serial = serial();
    let _contract = contract_on();
    let _placement = placement_on();
    let harness = Harness::new();
    first_launch(&harness);
    let good = record_save(&harness.progress_slot(AUTO));
    std::fs::remove_file(harness.exact_slot()).unwrap();
    // Game data this build cannot prepare (the level bound), section intact: still listed.
    let mut bad_data = good.clone();
    bad_data.data = json!({"level": 5000});
    bad_data.checksum = bad_data.digest().unwrap();
    put_progress(&harness, "auto", &bad_data);
    let host = relaunch(&harness);
    let saves = saves_report(host);
    assert_eq!(saves["path"], "recovery", "{saves}");
    assert_eq!(saves["restorable"], json!([0]), "{saves}");
    unsafe { engine_host_destroy(host) };
    // A section this build cannot decode: not listed.
    let mut bad_section = good.clone();
    bad_section.engine.get_mut(SECTION_NAME).unwrap().data = json!({"ledger": "garbage"});
    bad_section.checksum = bad_section.digest().unwrap();
    put_progress(&harness, "auto", &bad_section);
    let host = relaunch(&harness);
    let saves = saves_report(host);
    assert_eq!(saves["path"], "recovery", "{saves}");
    assert_eq!(saves["restorable"], json!([]), "{saves}");
    unsafe { engine_host_destroy(host) };
}

// ---- M5: determinism under PX-18 and the autosave -----------------------------------------

/// One run: a fresh device (journal of `INSTANCE`), `frames` frames of `dt` seconds under
/// `policy`. Returns the checkpoint hash after each frame keyed by tick, the save jobs and the
/// validation receipt's reason after the first two ticking frames (the session and its facts).
fn m5_run(policy: &str, frames_n: usize, dt: f64) -> (BTreeMap<u64, String>, u64, Vec<Value>) {
    let harness = Harness::new();
    seed_journal(&harness, 1);
    // SAFETY: serialized tests; the variable is read at prepare.
    unsafe { std::env::set_var("ENGINE_VALIDATION_POLICY", policy) };
    let host = relaunch(&harness);
    unsafe { std::env::remove_var("ENGINE_VALIDATION_POLICY") };
    attach_active(host);
    let mut hashes = BTreeMap::new();
    let mut reasons = Vec::new();
    let mut t = 10.;
    for _ in 0..frames_n {
        t += dt;
        assert_eq!(
            unsafe { engine_host_frame(host, t) },
            EH_OK,
            "{}",
            last_error(host)
        );
        let now = report(host);
        let tick = now["tick"].as_u64().unwrap();
        if tick > 0 && reasons.len() < 2 {
            reasons.push(now["validation_receipt"]["last_reason"].clone());
        }
        hashes.insert(tick, now["checkpoint_hash"].as_str().unwrap().to_owned());
    }
    settled(host);
    poll(host);
    let jobs = saves_report(host)["jobs"].as_u64().unwrap();
    unsafe { engine_host_destroy(host) };
    (hashes, jobs, reasons)
}

/// Through the ABI: the 10 s autosave follows ACTIVE time, not ticks (0.25 s frames are capped
/// at 4 ticks, so it lands near tick 160 instead of 600; under 10 s of ACTIVE time there is
/// none), and the steps carrying the session and its facts force a complete validation under
/// both policies. Cross-run checkpoint hashes cannot be compared here: MobileCore draws its
/// session entropy from `Uuid::new_v4()`, so the session id in the world differs per process
/// (EI-791); `m5_saves_and_policy_never_change_tick_hashes` compares them with a fixed session.
#[test]
fn m5_autosave_follows_active_time_and_fact_steps_force_full() {
    let _serial = serial();
    let _contract = contract_on();
    let _placement = placement_on();
    for policy in ["full", "periodic:300"] {
        for (name, frames_n, dt, jobs_expected) in [
            ("late save", 660, 1. / 60., 1),
            ("early save", 60, 0.25, 1),
            ("no save", 500, 1. / 60., 0),
        ] {
            let (hashes, jobs, reasons) = m5_run(policy, frames_n, dt);
            assert_eq!(jobs, jobs_expected, "{policy} {name}");
            let last_tick = *hashes.keys().last().unwrap();
            if name == "early save" {
                assert!(last_tick < 600, "{policy} {name}: {last_tick}");
            }
            // F3 (host message) or F4 (the `engine.platform@1` watermark moved in the same
            // step), or F1 under Full.
            let forced = |r: &Value| {
                *r == json!("host_message")
                    || r.get("watermark") == Some(&json!("engine.platform@1"))
                    || (policy == "full" && *r == json!("policy"))
            };
            assert!(
                !reasons.is_empty() && reasons.iter().all(forced),
                "{policy} {name}: {reasons:?}"
            );
        }
    }
}

/// The same tape outside the ABI, with a fixed session: the platform facts on ticks 1 and 2,
/// then empty steps. A save is MobileCore's `Saves::enqueue` sequence (`validate_full`,
/// `capture_progress`, the exact checkpoint) at tick 160, at tick 600, or never; each under
/// `Full` and `Periodic { every: 300 }`. Every run has the same checkpoint hash at every tick.
#[test]
fn m5_saves_and_policy_never_change_tick_hashes() {
    use engine_core::{InputState, ValidationPolicy, canonical_hash};
    use engine_platform::wire::{
        ClockSample, DeviceClass, HostMessage, Launch, Platform, PreviousExit, SessionInfo, Trust,
    };
    let _serial = serial();
    let _contract = contract_on();
    let _placement = placement_on();
    let session = Uuid::from_u128(0x5e55_1010);
    let facts = |tick: u64| -> Vec<engine_core::InputMessage> {
        let message = match tick {
            1 => HostMessage::Session(SessionInfo {
                instance: INSTANCE,
                platform: Platform::Desktop,
                app_version: "0.1.0".into(),
                build: 1,
                os: "macOS 27.0".into(),
                device_class: DeviceClass::Phone,
                locale: "en-US".into(),
                test_mode: false,
                capabilities: BTreeMap::new(),
                launch: Launch {
                    cold: true,
                    from_notification: None,
                    previous_exit: PreviousExit::Clean,
                    adopted_cloud: None,
                },
            }),
            2 => HostMessage::ClockSample(ClockSample {
                utc_ms: 1_793_000_000_000,
                utc_offset_min: -420,
                monotonic_ms: 5_000,
                boot: Some(Uuid::from_u128(0xc0ffee)),
                trust: Trust::Device,
            }),
            _ => return Vec::new(),
        };
        vec![message.to_input_message(session, None)]
    };
    let run = |policy: ValidationPolicy, save_at: Option<u64>| -> Vec<String> {
        let mut scene = fixture::scene(&"a".repeat(64));
        scene.entities.remove(fixture::AUDIO);
        let mut engine = application().unwrap().build(scene, 1).unwrap();
        engine.set_validation_policy(policy).unwrap();
        let mut hashes = Vec::new();
        for tick in 1..=700u64 {
            let input = InputState {
                actions: BTreeMap::new(),
                messages: facts(tick),
            };
            engine.step(input).unwrap();
            if save_at == Some(tick) {
                engine.validate_full().unwrap();
                engine.capture_progress("auto").unwrap();
                engine.checkpoint().unwrap();
            }
            hashes.push(canonical_hash(&engine.checkpoint().unwrap()).unwrap());
        }
        hashes
    };
    let base = run(ValidationPolicy::Full, None);
    for policy in [
        ValidationPolicy::Full,
        ValidationPolicy::Periodic { every: 300 },
    ] {
        for save_at in [Some(160), Some(600), None] {
            let hashes = run(policy, save_at);
            let first = hashes.iter().zip(&base).position(|(a, b)| a != b);
            assert_eq!(
                first, None,
                "{policy:?} save at {save_at:?}: first differing tick"
            );
        }
    }
}

// ---- I11: MobileCore's half of the lane -----------------------------------------------------

/// Bursts of host facts (lifecycle changes, each with its clock sample and `lifecycle.resumed`)
/// queued faster than the 8-message budget drains them: every frame's steps validate and run.
/// The action map and UI frame cannot be widened through the ABI; the driver half
/// (`engine_platform_host` `audit::lane_…`) covers them with the same `Lane`.
#[test]
fn lane_fact_bursts_through_mobilecore_before_step() {
    let _serial = serial();
    let _contract = contract_on();
    let harness = Harness::new();
    let host = relaunch(&harness);
    attach_active(host);
    let mut t = frames(host, 10., 4, 1. / 60.);
    for _ in 0..6 {
        for _ in 0..8 {
            assert_eq!(unsafe { engine_host_lifecycle(host, EH_INACTIVE) }, EH_OK);
            assert_eq!(unsafe { engine_host_lifecycle(host, EH_ACTIVE) }, EH_OK);
        }
        t = frames(host, t, 12, 1. / 60.);
    }
    let now = report(host);
    assert!(now["tick"].as_u64().unwrap() > 60, "{now}");
    assert!(harness.faults().is_empty(), "{:?}", harness.faults());
    unsafe { engine_host_destroy(host) };
}

// ---- MH-09a: the service bridge through the real ABI (MH-07b's hand-off, EI-801) -------------

const EH_FAULTED: u32 = 3;
const AD_UNIT: &str = "ca-app-pub-3940256099942544/5224354917";

/// Sets an MH-09a factory switch of `mobile_device_loss` until dropped; tests hold `serial()`.
struct Switch(&'static std::sync::atomic::AtomicBool);
impl Switch {
    fn on(flag: &'static std::sync::atomic::AtomicBool) -> Self {
        flag.store(true, std::sync::atomic::Ordering::SeqCst);
        Self(flag)
    }
}
impl Drop for Switch {
    fn drop(&mut self) {
        self.0.store(false, std::sync::atomic::Ordering::SeqCst);
    }
}

impl Harness {
    /// The content gains a `player/platform.json` mapping the placement on Android for `lab`,
    /// and a module serves `ads`.
    fn with_ads() -> Self {
        let mut harness = Self::new();
        let content = harness.data.parent().unwrap().join("content");
        let platform = json!({"profile": "release", "channel": "lab",
            "placements": {PLACEMENT: {"android": {"dev": AD_UNIT, "lab": AD_UNIT}}}});
        let bytes = serde_json::to_vec(&platform).unwrap();
        std::fs::write(content.join("player").join("platform.json"), &bytes).unwrap();
        let path = content.join("desktop.json");
        let mut config: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        config["payloads"]
            .as_array_mut()
            .unwrap()
            .push(json!({"path": "platform.json", "bytes": bytes.len(), "sha256": hash(&bytes)}));
        std::fs::write(&path, serde_json::to_vec(&config).unwrap()).unwrap();
        harness.config.modules_json =
            harness.cstr(r#"{"modules":[{"id":"ads.fixture","version":"1","services":["ads"]}]}"#);
        harness
    }
    fn requests(&self) -> Vec<(String, Value)> {
        self.shell.requests.lock().unwrap().clone()
    }
}

/// Prepare, rebuild the services for the Android `lab` bindings (`debug_platform_mock(host,
/// "{}")`), then the binding poll.
fn relaunch_bridged(harness: &Harness) -> *mut EngineHost {
    let mut host = ptr::null_mut();
    let mut error = [0 as c_char; 256];
    let status =
        unsafe { engine_host_prepare(&harness.config, &mut host, error.as_mut_ptr(), 256) };
    assert_eq!(status, EH_OK, "{}", unsafe { text(error.as_ptr()) });
    assert!(
        unsafe { debug_platform_mock(host, "{}") },
        "{}",
        last_error(host)
    );
    poll(host);
    host
}
/// Press and release a fixture button (logical point), with frames in between.
fn tap(host: *mut EngineHost, t: f64, logical: [f32; 2]) -> f64 {
    let [x, y] = [logical[0] * 2., logical[1] * 2.];
    assert_eq!(unsafe { engine_host_touch(host, 1, 0, x, y) }, EH_OK);
    let t = frames(host, t, 3, 0.05);
    assert_eq!(unsafe { engine_host_touch(host, 1, 2, x, y) }, EH_OK);
    t
}
/// The game asks for a show (the Native button) and the `ads` module receives it.
fn show(harness: &Harness, host: *mut EngineHost, t: f64) -> (u64, f64) {
    let t = tap(host, t, [110., 91.]);
    let t = frames(host, t, 6, 0.05);
    let (_, request) = harness
        .requests()
        .into_iter()
        .rev()
        .find(|(service, m)| service == "ads" && m["kind"] == "ads.show")
        .unwrap_or_else(|| panic!("ads.show reached the module: {:?}", harness.requests()));
    assert_eq!(request["params"]["unit_id"], AD_UNIT);
    (request["id"].as_u64().unwrap(), t)
}
fn post(host: *mut EngineHost, kind: &str, data: Value) -> u32 {
    let bytes =
        serde_json::to_vec(&json!({"port":1,"type":"event","kind":kind,"data":data})).unwrap();
    unsafe { engine_host_service_event(host, bytes.as_ptr(), bytes.len()) }
}
/// The journal's reward entries above `seq`.
fn rewards_above(harness: &Harness, seq: u64) -> usize {
    harness
        .journal()
        .entries
        .iter()
        .filter(|e| e.is_reward() && e.seq.is_some_and(|s| s > seq))
        .count()
}

#[test]
fn mh09a_obscured_reward_on_disk_when_poll_returns() {
    let _serial = serial();
    let _contract = contract_on();
    let _placement = placement_on();
    let _ads = Switch::on(&ADS_SHOW);
    let harness = Harness::with_ads();
    first_launch(&harness);
    let head = harness.journal().next_seq - 1;
    let host = relaunch_bridged(&harness);
    attach_active(host);
    let t = frames(host, 10., 20, 0.05);
    let (id, _) = show(&harness, host, t);
    assert_eq!(post(host, "ads.presented", json!({"id": id})), EH_OK);
    assert_eq!(unsafe { engine_host_lifecycle(host, EH_INACTIVE) }, EH_OK);
    poll(host);
    let platform = report(host)["platform"].clone();
    assert_eq!(platform["overlay_open"], true, "{platform}");
    assert_eq!(report(host)["effective_state"], "obscured");
    assert_eq!(
        post(host, "ads.reward", json!({"id": id, "unit_id": AD_UNIT})),
        EH_OK
    );
    assert_eq!(post(host, "ads.dismissed", json!({"id": id})), EH_OK);
    poll(host);
    // On disk when the poll returned; the process then dies with no further call.
    assert_eq!(
        rewards_above(&harness, head),
        1,
        "{:?}",
        harness.journal().entries
    );
    unsafe { engine_host_destroy(host) };
    let (auto, _) = relaunch_and_save(&harness);
    assert_eq!(reward_grants(&auto), 1, "granted exactly once");
    assert_eq!(mark_of(&auto), head + 1);
    let (auto, _) = relaunch_and_save(&harness);
    assert_eq!(reward_grants(&auto), 1, "never granted again");
    assert!(harness.faults().is_empty(), "{:?}", harness.faults());
}

#[test]
fn mh09a_runtime_error_still_journals_rewards() {
    let _serial = serial();
    let _contract = contract_on();
    let _placement = placement_on();
    let _ads = Switch::on(&ADS_SHOW);
    let _fail = Switch::on(&FAIL_STEP);
    let harness = Harness::with_ads();
    first_launch(&harness);
    let head = harness.journal().next_seq - 1;
    let host = relaunch_bridged(&harness);
    attach_active(host);
    let t = frames(host, 10., 20, 0.05);
    let (id, t) = show(&harness, host, t);
    // The Open modal button fails the step: `runtime_error`.
    let [x, y] = [300. * 2., 91. * 2.];
    assert_eq!(unsafe { engine_host_touch(host, 2, 0, x, y) }, EH_OK);
    let mut t = frames(host, t, 2, 0.05);
    assert_eq!(unsafe { engine_host_touch(host, 2, 2, x, y) }, EH_OK);
    let mut faulted = false;
    for _ in 0..6 {
        t += 0.05;
        if unsafe { engine_host_frame(host, t) } == EH_FAULTED {
            faulted = true;
            break;
        }
    }
    assert!(faulted, "the step fault quarantines the runtime");
    assert_eq!(
        harness.faults().first().map(|f| f.0.as_str()),
        Some("runtime_error")
    );
    // F3, EI-801: the reward still queues, and the poll journals it.
    assert_eq!(post(host, "ads.presented", json!({"id": id})), EH_OK);
    assert_eq!(
        post(host, "ads.reward", json!({"id": id, "unit_id": AD_UNIT})),
        EH_OK
    );
    assert_eq!(post(host, "ads.dismissed", json!({"id": id})), EH_OK);
    poll(host);
    assert_eq!(
        rewards_above(&harness, head),
        1,
        "{:?}",
        harness.journal().entries
    );
    // After a panic nothing is queued any more.
    unsafe { debug_inject_panic(host) };
    assert_eq!(unsafe { engine_host_poll(host) }, EH_FAULTED);
    assert_eq!(
        post(host, "ads.reward", json!({"id": id, "unit_id": AD_UNIT})),
        EH_FAULTED
    );
    unsafe { engine_host_destroy(host) };
    let (auto, _) = relaunch_and_save(&harness);
    assert_eq!(reward_grants(&auto), 1, "granted exactly once");
    let (auto, _) = relaunch_and_save(&harness);
    assert_eq!(reward_grants(&auto), 1, "never granted again");
}
