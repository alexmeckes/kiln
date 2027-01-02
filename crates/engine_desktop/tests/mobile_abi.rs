//! The Engine Embedding ABI rules of `docs/mobile-hosts.md` (T2, T3, T5, A2, A4-A8, A11, F1, Bounds,
//! H1-H17), driven through the real exported `engine_host_*` functions on the macOS embed
//! configuration (`EH_PLATFORM_DESKTOP`, `EH_SURFACE_HEADLESS`). Rendering needs a Metal device and
//! an audio output, like every native-player check.
#![allow(clippy::missing_safety_doc)]
#[path = "../../engine_runtime/examples/support/native_player.rs"]
mod fixture;

engine_desktop::engine_host_exports!(Some(application));

/// Set only in the child process of `factory_sets_the_worker_limit_before_the_pool_starts`: the
/// content that the child runs.
const LIMIT_CONTENT: &str = "ENGINE_TEST_WORKER_LIMIT_CONTENT";
const LIMIT: std::num::NonZeroUsize = std::num::NonZeroUsize::new(2).unwrap();
/// The fixture's factory, with a game's worker limit in that child.
fn application() -> Result<engine_core::EngineBuilder, String> {
    if std::env::var_os(LIMIT_CONTENT).is_some() {
        engine_model::parallel::set_worker_limit(LIMIT)?;
    }
    fixture::application()
}

use engine_desktop::native::mobile::ffi::{
    EhCallbacks, EhClockSample, EhConfig, EhEnvironment, EngineHost, debug_force_overlay,
    debug_inject_panic, debug_log, debug_lose_device, debug_report, debug_stages,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    ffi::{CString, c_char, c_void},
    path::Path,
    ptr,
    sync::{
        Mutex, MutexGuard,
        atomic::{AtomicPtr, AtomicU32, Ordering},
    },
};

const EH_OK: u32 = 0;
const EH_ERR: u32 = 1;
const EH_BUSY: u32 = 2;
const EH_FAULTED: u32 = 3;
const EH_ABI_MISMATCH: u32 = 4;
const EH_WRONG_THREAD: u32 = 5;
const EH_ACTIVE: u32 = 0;
const EH_INACTIVE: u32 = 1;
const EH_OBSCURED: u32 = 2;
const EH_BACKGROUND: u32 = 3;
const EH_SURFACE_CA_METAL_LAYER: u32 = 1;
const EH_SURFACE_ANDROID_WINDOW: u32 = 2;
const EH_SURFACE_HEADLESS: u32 = 3;

/// A6 allows one live handle per process, and tests share a process.
static SERIAL: Mutex<()> = Mutex::new(());
fn serial() -> MutexGuard<'static, ()> {
    SERIAL
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[derive(Default)]
struct Shell {
    logs: Mutex<Vec<String>>,
    faults: Mutex<Vec<(String, u32)>>,
    states: Mutex<Vec<u32>>,
    rates: Mutex<Vec<[f32; 3]>>,
    clocks: AtomicU32,
    wakes: AtomicU32,
    /// T5: a callback that calls the ABI records the status it got.
    reenter: AtomicPtr<EngineHost>,
    reentered: Mutex<Vec<u32>>,
}
unsafe fn shell<'a>(user: *mut c_void) -> &'a Shell {
    unsafe { &*(user as *const Shell) }
}
unsafe fn text(pointer: *const c_char) -> String {
    unsafe { std::ffi::CStr::from_ptr(pointer) }
        .to_string_lossy()
        .into_owned()
}
unsafe extern "C" fn on_log(user: *mut c_void, _: u32, message: *const c_char) {
    unsafe { shell(user).logs.lock().unwrap().push(text(message)) };
}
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
    unsafe { shell(user).states.lock().unwrap().push(flags) };
}
unsafe extern "C" fn on_rate(user: *mut c_void, min: f32, max: f32, preferred: f32) {
    let shell = unsafe { shell(user) };
    shell.rates.lock().unwrap().push([min, max, preferred]);
    let host = shell.reenter.load(Ordering::Relaxed);
    if !host.is_null() {
        let status = unsafe { engine_host_poll(host) };
        shell.reentered.lock().unwrap().push(status);
    }
}
unsafe extern "C" fn on_request(_: *mut c_void, _: *const c_char, _: *const u8, _: usize) {}
unsafe extern "C" fn on_clock(user: *mut c_void, out: *mut EhClockSample) -> bool {
    unsafe { shell(user) }
        .clocks
        .fetch_add(1, Ordering::Relaxed);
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
    unsafe { shell(user) }.wakes.fetch_add(1, Ordering::Relaxed);
}

fn hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
/// A native content package for the engine-only fixture application (no authored audio asset).
fn write_content(root: &Path) {
    let mut scene = fixture::scene(&"a".repeat(64));
    scene.entities.remove(fixture::AUDIO);
    write_scene(root, scene);
}
/// `write_content` with an `engine.ui_grid@1` entity and a button across all 270 columns.
fn write_grid_content(root: &Path) {
    let mut scene = fixture::scene(&"a".repeat(64));
    scene.entities.remove(fixture::AUDIO);
    for (id, entity) in [
        (
            "cb000000-0000-4000-8000-000000000060",
            json!({"label":"Grid","parent":null,"components":{"engine.ui_grid@1":{"unit":"world"}}}),
        ),
        (
            "cb000000-0000-4000-8000-000000000061",
            json!({"label":"Full width","parent":null,"components":{"engine.ui@1":{
                "kind":"button","text":"","rect":[0,350,270,16],
                "background":[0.9,0.1,0.1,1.0],"action":"confirm"}}}),
        ),
    ] {
        scene
            .entities
            .insert(id.into(), serde_json::from_value(entity).unwrap());
    }
    write_scene(root, scene);
}
fn write_scene(root: &Path, scene: engine_model::Scene) {
    let player = root.join("player");
    std::fs::create_dir_all(&player).unwrap();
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
        serde_json::to_vec(&json!({"format":"engine-desktop","version":1,"app_id":"com.engine.mobile-abi","app_name":"Mobile ABI","app_version":"1.0.0","backend":"native","width":390,"height":844,"payloads":payloads})).unwrap(),
    )
    .unwrap();
}

/// Like `write_content`, but the scene carries a mixer whose only cue is idle at start, and its
/// clip is a packaged audio asset (the host must own and load it before the first frame).
fn write_idle_cue_content(root: &Path) {
    write_audio_content(root, true);
}
/// Like `write_content`, but the fixture's looping, autoplaying audio source keeps its packaged
/// clip, so a voice sounds from the first admitted frame.
fn write_looping_audio_content(root: &Path) {
    write_audio_content(root, false);
}
fn write_audio_content(root: &Path, idle_cue: bool) {
    let player = root.join("player");
    std::fs::create_dir_all(player.join("assets")).unwrap();
    let samples = vec![0_i16; 8000];
    let mut clip = Vec::new();
    clip.extend(b"RIFF");
    clip.extend((36 + samples.len() as u32 * 2).to_le_bytes());
    clip.extend(b"WAVEfmt ");
    clip.extend(16_u32.to_le_bytes());
    clip.extend(1_u16.to_le_bytes());
    clip.extend(1_u16.to_le_bytes());
    clip.extend(8000_u32.to_le_bytes());
    clip.extend(16000_u32.to_le_bytes());
    clip.extend(2_u16.to_le_bytes());
    clip.extend(16_u16.to_le_bytes());
    clip.extend(b"data");
    clip.extend((samples.len() as u32 * 2).to_le_bytes());
    clip.extend(samples.iter().flat_map(|s| s.to_le_bytes()));
    let id = hash(&clip);
    let mut scene = fixture::scene(&id);
    if idle_cue {
        scene.entities.remove(fixture::AUDIO);
        scene.entities.insert(
            "cb000000-0000-4000-8000-000000000050".into(),
            serde_json::from_value(
                json!({"label":"Mixer","parent":null,"components":{"engine.audio_mixer@1":{
                    "buses":{"master":{"gain":1.0}},
                    "cues":{"ping":{"bus":"master","variants":[{"asset":id,"duration_ticks":60}]}}
                }}}),
            )
            .unwrap(),
        );
    }
    let simulation =
        engine_runtime::Simulation::from_builder(fixture::application().unwrap(), scene.clone(), 1)
            .unwrap();
    let asset = format!("assets/{id}.wav");
    let index = json!([{"asset_id":id,"kind":"audio","path":asset,"bytes":clip.len()}]);
    let files = [
        ("scene.json", serde_json::to_vec(&scene).unwrap()),
        ("assets.index.json", serde_json::to_vec(&index).unwrap()),
        (
            "export-manifest.json",
            serde_json::to_vec(&json!({"format_version":1,"package_kind":"native_content","entry_kind":"scene","game_module_bindings":{"catalog":simulation.engine().catalog()}})).unwrap(),
        ),
        (asset.as_str(), clip.clone()),
    ];
    let mut payloads = Vec::new();
    for (path, bytes) in &files {
        std::fs::write(player.join(path), bytes).unwrap();
        payloads.push(json!({"path":path,"bytes":bytes.len(),"sha256":hash(bytes)}));
    }
    std::fs::write(
        root.join("desktop.json"),
        serde_json::to_vec(&json!({"format":"engine-desktop","version":1,"app_id":"com.engine.mobile-abi","app_name":"Mobile ABI","app_version":"1.0.0","backend":"native","width":390,"height":844,"payloads":payloads})).unwrap(),
    )
    .unwrap();
}

struct Harness {
    _dir: tempfile::TempDir,
    shell: Box<Shell>,
    strings: Vec<CString>,
    config: EhConfig,
}
impl Harness {
    fn new() -> Self {
        Self::with_content(write_content)
    }
    fn with_content(write_content: fn(&Path)) -> Self {
        let dir = tempfile::tempdir().unwrap();
        // The package verifier forbids symlinks (/var is one on macOS).
        let base = dir.path().canonicalize().unwrap();
        let content = base.join("content");
        write_content(&content);
        let data = base.join("data");
        let mut harness = Self {
            _dir: dir,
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
    fn prepare(&self) -> (u32, *mut EngineHost, String) {
        self.prepare_with(&self.config)
    }
    fn prepare_with(&self, config: &EhConfig) -> (u32, *mut EngineHost, String) {
        let mut host = ptr::null_mut();
        let mut error = [0 as c_char; 256];
        let status = unsafe { engine_host_prepare(config, &mut host, error.as_mut_ptr(), 256) };
        (status, host, unsafe { text(error.as_ptr()) })
    }
    /// Prepare, bind with a poll, attach a headless portrait surface, go ACTIVE and run the
    /// callbacks that open the renderer.
    fn running(&self) -> *mut EngineHost {
        let (status, host, error) = self.prepare();
        assert_eq!(status, EH_OK, "{error}");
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
            assert_eq!(
                engine_host_lifecycle(host, EH_ACTIVE),
                EH_OK,
                "{}",
                last_error(host)
            );
        }
        open_renderer(host, 0.);
        host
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
/// Frames until the renderer that an admission started is open (it takes one slice per callback).
fn open_renderer(host: *mut EngineHost, mut t: f64) -> f64 {
    for _ in 0..100 {
        if !report(host)["renderer"].is_null() {
            return t;
        }
        t = frames(host, t, 1, 0.02);
    }
    panic!("the renderer never opened");
}
/// Frames until a voice plays: clips decode on worker threads, in wall time, not in frames.
fn frames_until_voices(host: *mut EngineHost, from: f64) -> f64 {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    let mut t = from;
    loop {
        t = frames(host, t, 1, 0.05);
        let report = report(host);
        if report["audio"]["voices"].as_u64() > Some(0) {
            return t;
        }
        assert!(std::time::Instant::now() < deadline, "no voice: {report}");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

#[test]
fn layout_matches_header() {
    let layout: Value = serde_json::from_str(
        &std::fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../hosts/abi/layout.json"),
        )
        .unwrap(),
    )
    .unwrap();
    macro_rules! check {
        ($name:literal, $type:ty, $($field:ident),+) => {{
            let entry = &layout["types"][$name];
            assert_eq!(entry["size"], std::mem::size_of::<$type>(), "{} size", $name);
            assert_eq!(entry["align"], std::mem::align_of::<$type>(), "{} align", $name);
            let fields = entry["fields"].as_object().unwrap();
            let mut count = 0;
            $(
                assert_eq!(fields[stringify!($field)], std::mem::offset_of!($type, $field), "{}.{}", $name, stringify!($field));
                count += 1;
            )+
            assert_eq!(fields.len(), count, "{} field count", $name);
        }};
    }
    check!(
        "EhClockSample",
        EhClockSample,
        utc_ms,
        monotonic_ms,
        utc_offset_min,
        reserved,
        boot_id
    );
    check!(
        "EhEnvironment",
        EhEnvironment,
        thermal,
        flags,
        text_scale_percent,
        reserved
    );
    check!(
        "EhCallbacks",
        EhCallbacks,
        user,
        log,
        fault,
        host_state,
        set_frame_rate,
        service_request,
        read_clock,
        wake
    );
    check!(
        "EhConfig",
        EhConfig,
        abi,
        size,
        platform,
        device_class,
        flags,
        reserved,
        build,
        data_dir,
        content_dir,
        android_assets,
        app_version,
        os_version,
        device_model,
        locale,
        modules_json,
        lab_request,
        lab_dir,
        environment,
        callbacks
    );
    assert_eq!(engine_host_abi_version(), layout["abi"]);
}

#[test]
fn abi_mismatch_rejected() {
    let _serial = serial();
    let harness = Harness::new();
    let mut config = harness.config;
    config.abi = 2;
    let (status, host, error) = harness.prepare_with(&config);
    assert_eq!((status, host.is_null()), (EH_ABI_MISMATCH, true));
    assert!(!error.is_empty());
    config = harness.config;
    config.size -= 8;
    assert_eq!(harness.prepare_with(&config).0, EH_ABI_MISMATCH);
    // A4: reserved fields, unknown flag bits and unknown enum values are EH_ERR.
    for edit in [
        (|c: &mut EhConfig| c.reserved = 1) as fn(&mut EhConfig),
        |c| c.flags = 2,
        |c| c.platform = 9,
        |c| c.device_class = 9,
        |c| c.callbacks.wake = None,
        |c| c.data_dir = ptr::null(),
        |c| c.environment.reserved = 1,
    ] {
        let mut config = harness.config;
        edit(&mut config);
        assert_eq!(harness.prepare_with(&config).0, EH_ERR);
    }
}

#[test]
fn wrong_thread_rejected() {
    let _serial = serial();
    let harness = Harness::new();
    let (status, host, error) = harness.prepare();
    assert_eq!(status, EH_OK, "{error}");
    assert_eq!(unsafe { engine_host_poll(host) }, EH_OK); // binds this thread (T2)
    let address = host as usize;
    let other = std::thread::spawn(move || unsafe {
        let host = address as *mut EngineHost;
        let mut consumed = false;
        (
            engine_host_poll(host),
            engine_host_back(host, &mut consumed),
            engine_host_lifecycle(host, EH_ACTIVE),
        )
    })
    .join()
    .unwrap();
    assert_eq!(other, (EH_WRONG_THREAD, EH_WRONG_THREAD, EH_WRONG_THREAD));
    // It changed nothing, and the bound thread still works.
    assert_eq!(unsafe { engine_host_lifecycle(host, EH_ACTIVE) }, EH_OK);
    assert_eq!(report(host)["effective_state"], "inactive"); // no surface yet (L3)
    unsafe { engine_host_destroy(host) };
}

#[test]
fn reentrant_call_is_busy() {
    let _serial = serial();
    let harness = Harness::new();
    let host = harness.running();
    // Leaving ACTIVE stops the frame rate; a callback that calls the ABI gets EH_BUSY (T5).
    harness.shell.reenter.store(host, Ordering::Relaxed);
    assert_eq!(unsafe { engine_host_lifecycle(host, EH_BACKGROUND) }, EH_OK);
    harness
        .shell
        .reenter
        .store(ptr::null_mut(), Ordering::Relaxed);
    let statuses = harness.shell.reentered.lock().unwrap().clone();
    assert!(
        !statuses.is_empty() && statuses.iter().all(|s| *s == EH_BUSY),
        "{statuses:?}"
    );
    unsafe { engine_host_destroy(host) };
}

#[test]
fn panic_becomes_fault() {
    let _serial = serial();
    let harness = Harness::new();
    let host = harness.running();
    unsafe { debug_inject_panic(host) };
    assert_eq!(unsafe { engine_host_frame(host, 1.0) }, EH_FAULTED);
    let faults = harness.shell.faults.lock().unwrap().clone();
    assert_eq!(faults, [("panic".to_owned(), 1 | 2)]); // RESTART | EXPORT_SAVES (F2)
    assert!(last_error(host).starts_with("panic:"));
    // F1/F3: FAULTED rejects frames, and a panic also refuses service events.
    assert_eq!(unsafe { engine_host_frame(host, 2.0) }, EH_FAULTED);
    assert_eq!(
        unsafe { engine_host_service_event(host, b"{}".as_ptr(), 2) },
        EH_FAULTED
    );
    // poll, insets and detach stay valid; the frame rate was set to zero.
    assert_eq!(unsafe { engine_host_poll(host) }, EH_OK);
    assert_eq!(unsafe { engine_host_detach_surface(host) }, EH_OK);
    assert_eq!(harness.shell.rates.lock().unwrap().last(), Some(&[0.; 3]));
    assert_eq!(faults.len(), 1);
    unsafe { engine_host_destroy(host) };

    // A11 covers the binding call too: the first call panics there, the shell hears
    // fault("panic") in that call, and the handle stays FAULTED.
    let harness = Harness::new();
    let (status, host, error) = harness.prepare();
    assert_eq!(status, EH_OK, "{error}");
    unsafe { debug_inject_panic(host) };
    assert_eq!(unsafe { engine_host_poll(host) }, EH_FAULTED);
    assert_eq!(
        *harness.shell.faults.lock().unwrap(),
        [("panic".to_owned(), 1 | 2)]
    );
    assert!(last_error(host).starts_with("panic:"));
    assert_eq!(unsafe { engine_host_poll(host) }, EH_FAULTED);
    assert_eq!(
        unsafe { engine_host_lifecycle(host, EH_ACTIVE) },
        EH_FAULTED
    );
    assert_eq!(harness.shell.faults.lock().unwrap().len(), 1);
    unsafe { engine_host_destroy(host) };
}

/// BACKGROUND keeps the renderer and its overlay texture, so the frames after a resume draw
/// without a fault and without an invalidation.
#[test]
fn resume_keeps_the_ui_overlay() {
    let _serial = serial();
    let harness = Harness::new();
    let host = harness.running();
    let t = frames(host, 10., 4, 0.02);
    let before = report(host)["ui"]["uploads"].as_u64().unwrap();
    assert!(before >= 1, "{}", report(host));
    unsafe {
        assert_eq!(engine_host_lifecycle(host, EH_BACKGROUND), EH_OK);
        assert_eq!(engine_host_lifecycle(host, EH_ACTIVE), EH_OK);
    }
    frames(host, t, 4, 0.02);
    let ui = report(host)["ui"].clone();
    // The attach and the resume are not device losses or memory warnings.
    assert_eq!(ui["invalidations"], 0, "{ui}");
    unsafe { engine_host_destroy(host) };
}

/// A `CAMetalLayer` with no window, released on drop.
#[cfg(target_os = "macos")]
struct MetalLayer(*mut c_void);
#[cfg(target_os = "macos")]
#[link(name = "QuartzCore", kind = "framework")]
unsafe extern "C" {}
#[cfg(target_os = "macos")]
#[link(name = "objc")]
unsafe extern "C" {
    fn objc_getClass(name: *const c_char) -> *mut c_void;
    fn sel_registerName(name: *const c_char) -> *mut c_void;
    fn objc_msgSend(receiver: *mut c_void, selector: *mut c_void) -> *mut c_void;
}
#[cfg(target_os = "macos")]
impl MetalLayer {
    fn new() -> Self {
        // SAFETY: `+[CAMetalLayer new]` takes no arguments and returns an owned object.
        let layer = unsafe {
            objc_msgSend(
                objc_getClass(c"CAMetalLayer".as_ptr()),
                sel_registerName(c"new".as_ptr()),
            )
        };
        assert!(!layer.is_null());
        Self(layer)
    }
}
#[cfg(target_os = "macos")]
impl Drop for MetalLayer {
    fn drop(&mut self) {
        // SAFETY: this owns the one reference `new` returned.
        unsafe { objc_msgSend(self.0, sel_registerName(c"release".as_ptr())) };
    }
}

/// A real surface swap: the kept renderer takes a second layer of another size.
#[cfg(target_os = "macos")]
#[test]
fn a_metal_layer_swap_keeps_the_renderer() {
    let _serial = serial();
    let mut harness = Harness::new();
    harness.config.platform = 1; // EH_PLATFORM_IOS
    let (first, second) = (MetalLayer::new(), MetalLayer::new());
    let (status, host, error) = harness.prepare();
    assert_eq!(status, EH_OK, "{error}");
    let attach = |layer: &MetalLayer, width, height| {
        let status = unsafe {
            engine_host_attach_surface(host, EH_SURFACE_CA_METAL_LAYER, layer.0, width, height, 2.)
        };
        assert_eq!(status, EH_OK, "{}", last_error(host));
    };
    unsafe { assert_eq!(engine_host_poll(host), EH_OK) };
    attach(&first, 780, 1688);
    unsafe { assert_eq!(engine_host_lifecycle(host, EH_ACTIVE), EH_OK) };
    let t = frames(host, 10., 10, 0.02);
    let before = report(host)["presented_frames"].as_u64().unwrap();
    assert!(before >= 1, "{}", report(host));
    unsafe {
        assert_eq!(engine_host_detach_surface(host), EH_OK);
        assert_eq!(engine_host_lifecycle(host, EH_BACKGROUND), EH_OK);
    }
    attach(&second, 720, 1600);
    unsafe { assert_eq!(engine_host_lifecycle(host, EH_ACTIVE), EH_OK) };
    frames(host, t, 10, 0.02);
    let after = report(host);
    assert_eq!(after["renderer_creations"], 1, "{after}");
    assert!(
        after["presented_frames"].as_u64().unwrap() > before,
        "{after}"
    );
    assert!(harness.shell.faults.lock().unwrap().is_empty());
    unsafe {
        assert_eq!(engine_host_detach_surface(host), EH_OK);
        engine_host_destroy(host);
    }
}

/// A 1080 px wide safe area at 2.625 is 411.43 points: a grid scene still gets all 270 columns at
/// `d` = 4, and a tap on the last one hits its panel. Other scenes keep whole points.
#[test]
fn a_grid_ui_reaches_the_last_column_and_takes_its_taps() {
    let _serial = serial();
    let attach = |harness: &Harness| {
        let (status, host, error) = harness.prepare();
        assert_eq!(status, EH_OK, "{error}");
        let safe = [0f32, 132., 0., 63.];
        let gesture = [0f32; 4];
        unsafe {
            assert_eq!(engine_host_poll(host), EH_OK);
            assert_eq!(
                engine_host_attach_surface(
                    host,
                    EH_SURFACE_HEADLESS,
                    ptr::null_mut(),
                    1080,
                    1920,
                    2.625
                ),
                EH_OK
            );
            assert_eq!(
                engine_host_insets(host, safe.as_ptr(), gesture.as_ptr()),
                EH_OK
            );
            assert_eq!(
                engine_host_lifecycle(host, EH_ACTIVE),
                EH_OK,
                "{}",
                last_error(host)
            );
        }
        host
    };
    let harness = Harness::with_content(write_grid_content);
    let host = attach(&harness);
    let t = open_renderer(host, 10.);
    let t = frames(host, t, 4, 0.02);
    let live = report(host);
    assert_eq!(live["ui"]["divisor"], 4, "{live}");
    assert_eq!(live["ui"]["last_dirty"], json!([0, 0, 270, 431]), "{live}");
    // The UI owns a touch on the last physical column, so the world pointer samples nothing.
    unsafe { assert_eq!(engine_host_touch(host, 1, 0, 1079., 1564.), EH_OK) };
    let t = frames(host, t, 3, 0.02);
    assert_eq!(report(host)["action_samples"], 0, "{}", report(host));
    unsafe { assert_eq!(engine_host_touch(host, 1, 2, 1079., 1564.), EH_OK) };
    frames(host, t, 3, 0.02);
    assert_eq!(report(host)["action_samples"], 1, "{}", report(host));
    unsafe { engine_host_destroy(host) };
    drop(harness);

    let harness = Harness::new();
    let host = attach(&harness);
    let t = open_renderer(host, 10.);
    frames(host, t, 4, 0.02);
    let live = report(host);
    assert_eq!(
        live["ui"]["last_dirty"],
        json!([0, 0, 1079, 1722]),
        "{live}"
    );
    unsafe { engine_host_destroy(host) };
}

#[test]
fn shell_call_sequence() {
    let _serial = serial();
    let harness = Harness::new();
    let (status, host, error) = harness.prepare();
    assert_eq!(status, EH_OK, "{error}");
    let (second, other, _) = harness.prepare();
    assert_eq!((second, other.is_null()), (EH_ERR, true)); // A6
    unsafe {
        assert_eq!(engine_host_poll(host), EH_OK);
        assert_eq!(
            engine_host_attach_surface(host, EH_SURFACE_HEADLESS, ptr::null_mut(), 780, 1688, 2.),
            EH_OK
        );
        assert_eq!(
            engine_host_attach_surface(host, EH_SURFACE_HEADLESS, ptr::null_mut(), 780, 1688, 2.),
            EH_ERR
        ); // attached
        assert_eq!(engine_host_detach_surface(host), EH_OK);
        assert_eq!(
            engine_host_attach_surface(host, 9, ptr::null_mut(), 780, 1688, 2.),
            EH_ERR
        );
        assert_eq!(
            engine_host_attach_surface(host, EH_SURFACE_HEADLESS, ptr::null_mut(), 780, 1688, 2.),
            EH_OK
        );
        let safe = [0f32, 141., 0., 102.];
        let gesture = [0f32, 0., 0., 102.];
        assert_eq!(
            engine_host_insets(host, safe.as_ptr(), gesture.as_ptr()),
            EH_OK
        );
        assert_eq!(engine_host_lifecycle(host, EH_OBSCURED), EH_ERR); // L1: derived only
        assert_eq!(engine_host_lifecycle(host, EH_ACTIVE), EH_OK);
    }
    let t = open_renderer(host, 10.);
    let t = frames(host, t, 4, 0.02);
    unsafe {
        assert_eq!(engine_host_touch(host, 7, 0, 100., 600.), EH_OK);
        assert_eq!(engine_host_touch(host, 7, 9, 100., 600.), EH_ERR);
        let event = br#"{"port":1,"type":"event","kind":"capabilities","data":{}}"#;
        assert_eq!(
            engine_host_service_event(host, event.as_ptr(), event.len()),
            EH_OK
        );
        let mut consumed = true;
        assert_eq!(engine_host_back(host, &mut consumed), EH_OK);
        let mut environment = harness.config.environment;
        environment.thermal = 2;
        assert_eq!(engine_host_environment(host, &environment), EH_OK);
        assert_eq!(engine_host_memory_warning(host, 0), EH_OK);
        assert_eq!(engine_host_audio(host, 0), EH_OK);
        assert_eq!(engine_host_clock_changed(host), EH_OK);
        assert_eq!(
            engine_host_lab_event(host, event.as_ptr(), event.len()),
            EH_ERR
        ); // lab_disabled
        assert!(!last_error(host).is_empty());
        assert_eq!(engine_host_recover(host, 4, ptr::null()), EH_ERR); // not in recovery
    }
    frames(host, t, 2, 0.02);
    let live = report(host);
    assert_eq!(live["runtime"], "desktop-embed");
    assert_eq!(live["effective_state"], "active");
    assert!(live["presented_frames"].as_u64().unwrap() >= 1, "{live}");
    assert_eq!(live["touch_events"], 1);
    unsafe {
        assert_eq!(engine_host_lifecycle(host, EH_BACKGROUND), EH_OK);
        // L5: the output is released, the devices stay.
        assert_eq!(report(host)["effective_state"], "background");
        assert!(report(host)["renderer"].is_object());
        assert_eq!(engine_host_detach_surface(host), EH_OK);
        engine_host_destroy(host);
        assert_eq!(engine_host_last_error(ptr::null(), ptr::null_mut(), 0), 0);
    }
    assert!(harness.shell.clocks.load(Ordering::Relaxed) >= 1);
    // C8: the save worker woke the shell once, for the one save job (the BACKGROUND exit job);
    // `destroy` drained it.
    assert_eq!(harness.shell.wakes.load(Ordering::Relaxed), 1);
    // The handle was destroyed, so a new prepare is allowed (A6, the F2 restart path).
    let (status, host, error) = harness.prepare();
    assert_eq!(status, EH_OK, "{error}");
    unsafe { engine_host_destroy(host) };
}

#[test]
fn frame_stage_order() {
    let _serial = serial();
    let harness = Harness::new();
    let host = harness.running();
    unsafe { debug_stages(host, true) };
    let mut t = 10.;
    let mut ticking = None;
    for _ in 0..8 {
        t = frames(host, t, 1, 0.02);
        let stages = unsafe { debug_stages(host, true) };
        if stages.contains(&"H7.5") {
            ticking = Some(stages);
            break;
        }
    }
    let stages = ticking.expect("a frame ran a tick");
    let expected = [
        "H1", "H2", "H3", "H4", "H6", "H7", "H7.1", "H7.2", "H7.3", "H7.4", "H7.5", "H7.6", "H7.7",
        "H8", "H9", "H10", "H11", "H12", "H13", "H14", "H15", "H16", "H17",
    ];
    assert_eq!(stages, expected);
    // INACTIVE renders one frame (H8-H15), runs no tick and no autosave.
    unsafe { engine_host_lifecycle(host, EH_INACTIVE) };
    unsafe { debug_stages(host, true) };
    t = frames(host, t, 1, 0.02);
    let inactive = unsafe { debug_stages(host, true) };
    assert!(
        inactive.contains(&"H13") && !inactive.contains(&"H7") && !inactive.contains(&"H16"),
        "{inactive:?}"
    );
    frames(host, t, 1, 0.02);
    let after = unsafe { debug_stages(host, true) };
    assert_eq!(after, ["H1", "H2", "H3", "H4", "H17"]); // then it stops
    unsafe { engine_host_destroy(host) };
}

#[test]
fn factory_installed_on_engine_thread() {
    let _serial = serial();
    // EI-053: the factory is thread-local. Prepare on a worker installs it there; the binding call
    // installs it on the engine thread, which then owns every later world rebuild.
    struct Handoff(EhConfig);
    // SAFETY: the config's pointers target `harness` strings that outlive the worker.
    unsafe impl Send for Handoff {}
    let harness = Harness::new();
    let handoff = Handoff(harness.config);
    let address = std::thread::spawn(move || {
        let handoff = handoff;
        let mut host = ptr::null_mut();
        let mut error = [0 as c_char; 256];
        let status = unsafe { engine_host_prepare(&handoff.0, &mut host, error.as_mut_ptr(), 256) };
        assert_eq!(status, EH_OK, "{}", unsafe { text(error.as_ptr()) });
        assert!(engine_runtime::has_application());
        host as usize
    })
    .join()
    .unwrap();
    assert!(!engine_runtime::has_application()); // this thread has none yet
    let host = address as *mut EngineHost;
    assert_eq!(unsafe { engine_host_poll(host) }, EH_OK); // the binding call
    assert!(engine_runtime::has_application());
    // A world rebuild on this thread works with the installed factory.
    unsafe {
        assert_eq!(
            engine_host_attach_surface(host, EH_SURFACE_HEADLESS, ptr::null_mut(), 780, 1688, 2.),
            EH_OK
        );
        assert_eq!(engine_host_lifecycle(host, EH_ACTIVE), EH_OK);
        engine_host_lifecycle(host, EH_BACKGROUND);
    }
    assert!(report(host)["initial_checkpoint"].is_object());
    unsafe { engine_host_destroy(host) };
}

/// A game limits the worker pool in its factory, so no host step before the factory may start the
/// pool, and later factory calls must accept the limit. The pool is process-wide and the other
/// tests start it, so a child process that has done nothing else prepares the host.
#[test]
fn factory_sets_the_worker_limit_before_the_pool_starts() {
    let _serial = serial();
    if std::env::var_os(LIMIT_CONTENT).is_some() {
        let harness = Harness::with_content(|content| {
            std::fs::rename(std::env::var_os(LIMIT_CONTENT).unwrap(), content).unwrap();
        });
        let (status, host, error) = harness.prepare();
        assert_eq!(status, EH_OK, "{error}");
        assert_eq!(unsafe { engine_host_poll(host) }, EH_OK);
        let cores = std::thread::available_parallelism().map_or(1, |cores| cores.get());
        assert_eq!(
            engine_model::parallel::worker_count(),
            LIMIT.get().min(cores)
        );
        application().unwrap();
        unsafe { engine_host_destroy(host) };
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let content = dir.path().canonicalize().unwrap().join("content");
    write_content(&content);
    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "factory_sets_the_worker_limit_before_the_pool_starts",
            "--nocapture",
        ])
        .env(LIMIT_CONTENT, &content)
        .output()
        .unwrap();
    assert!(
        child.status.success(),
        "{}",
        String::from_utf8_lossy(&child.stderr)
    );
    // The child took the content, so it did run this test.
    assert!(!content.exists());
}

#[test]
fn bounds_are_enforced() {
    let _serial = serial();
    let mut harness = Harness::new();
    // Config strings, build and modules (A7, R4).
    let long = |n: usize| "x".repeat(n);
    let modules: Vec<Value> = (0..65)
        .map(|i| json!({"id":format!("m{i}"),"version":1,"services":[]}))
        .collect();
    let too_many = json!({"modules": modules}).to_string();
    let too_big = format!(r#"{{"modules":[{{"id":"{}"}}]}}"#, long(17 * 1024));
    let strings = [
        ("app_version", long(33)),
        ("os_version", long(33)),
        ("device_model", long(65)),
        ("locale", long(36)),
        ("modules_json", too_many),
        ("modules_json", too_big),
        ("modules_json", r#"{"modules":[],"extra":1}"#.to_owned()),
    ];
    for (field, value) in strings {
        let mut config = harness.config;
        let pointer = harness.cstr(&value);
        match field {
            "app_version" => config.app_version = pointer,
            "os_version" => config.os_version = pointer,
            "device_model" => config.device_model = pointer,
            "locale" => config.locale = pointer,
            _ => config.modules_json = pointer,
        }
        assert_eq!(harness.prepare_with(&config).0, EH_ERR, "{field}");
    }
    for build in [0, 1 << 53] {
        let mut config = harness.config;
        config.build = build;
        assert_eq!(harness.prepare_with(&config).0, EH_ERR, "build {build}");
    }
    for text_scale in [49, 401] {
        let mut config = harness.config;
        config.environment.text_scale_percent = text_scale;
        assert_eq!(
            harness.prepare_with(&config).0,
            EH_ERR,
            "text scale {text_scale}"
        );
    }
    let host = harness.running();
    unsafe {
        engine_host_detach_surface(host);
        // A8: the surface kind must match the platform, and HEADLESS takes a NULL handle. A
        // refused attach changes nothing (A5), so lifecycle still works and a right attach follows.
        let mut dummy = 0u8;
        let handle = ptr::from_mut(&mut dummy).cast();
        for (kind, handle) in [
            (EH_SURFACE_ANDROID_WINDOW, handle),
            (EH_SURFACE_CA_METAL_LAYER, handle),
            (EH_SURFACE_HEADLESS, handle),
        ] {
            assert_eq!(
                engine_host_attach_surface(host, kind, handle, 780, 1688, 2.),
                EH_ERR,
                "kind {kind}"
            );
            assert_eq!(report(host)["effective_state"], "inactive");
        }
        assert_eq!(engine_host_lifecycle(host, EH_INACTIVE), EH_OK);
        assert_eq!(engine_host_lifecycle(host, EH_ACTIVE), EH_OK);
        assert_eq!(report(host)["effective_state"], "inactive");
        // Surface: 1..=16384 per side, 0 < scale <= 8, headless at most 2048 (EI-056).
        for (w, h, s) in [
            (0, 10, 1.),
            (10, 0, 1.),
            (16_385, 10, 1.),
            (10, 16_385, 1.),
            (10, 10, 0.),
            (10, 10, 9.),
            (10, 10, f32::NAN),
            (2049, 100, 1.),
        ] {
            assert_eq!(
                engine_host_attach_surface(host, EH_SURFACE_HEADLESS, ptr::null_mut(), w, h, s),
                EH_ERR,
                "{w}x{h}@{s}"
            );
        }
        assert_eq!(
            engine_host_attach_surface(host, EH_SURFACE_HEADLESS, ptr::null_mut(), 780, 1688, 2.),
            EH_OK
        );
        assert_eq!(report(host)["effective_state"], "active");
        frames(host, 0.5, 2, 0.02);
        // Insets: finite, at least 0, at most the surface dimension.
        for bad in [
            [-1f32, 0., 0., 0.],
            [0., 0., 781., 0.],
            [0., 1689., 0., 0.],
            [f32::NAN, 0., 0., 0.],
        ] {
            assert_eq!(
                engine_host_insets(host, bad.as_ptr(), [0f32; 4].as_ptr()),
                EH_ERR
            );
        }
        // Port message: 64 KiB each way (B1); the queue's own limit is EH_BUSY.
        let big = vec![b' '; 64 * 1024 + 1];
        assert_eq!(
            engine_host_service_event(host, big.as_ptr(), big.len()),
            EH_ERR
        );
        assert_eq!(engine_host_service_event(host, b"".as_ptr(), 0), EH_ERR);
        assert_eq!(
            engine_host_service_event(host, b"not json".as_ptr(), 8),
            EH_ERR
        );
        let event = br#"{"kind":"capabilities"}"#;
        for _ in 0..256 {
            assert_eq!(
                engine_host_service_event(host, event.as_ptr(), event.len()),
                EH_OK
            );
        }
        assert_eq!(
            engine_host_service_event(host, event.as_ptr(), event.len()),
            EH_BUSY
        );
        // Lab event: 4 KiB (D4), strict JSON without duplicate keys (A12), checked before the
        // lab state.
        let lab = vec![b' '; 4097];
        assert_eq!(engine_host_lab_event(host, lab.as_ptr(), lab.len()), EH_ERR);
        let duplicate = br#"{"overlay":"shown","overlay":"reward"}"#;
        assert_eq!(
            engine_host_lab_event(host, duplicate.as_ptr(), duplicate.len()),
            EH_ERR
        );
        assert!(
            last_error(host).contains("duplicate"),
            "{}",
            last_error(host)
        );
        // Environment (E1) and the enum parameters (A4).
        let mut env = harness.config.environment;
        env.text_scale_percent = 401;
        assert_eq!(engine_host_environment(host, &env), EH_ERR);
        assert_eq!(engine_host_memory_warning(host, 2), EH_ERR);
        assert_eq!(engine_host_audio(host, 3), EH_ERR);
        assert_eq!(engine_host_lifecycle(host, 4), EH_ERR);
        assert_eq!(engine_host_lifecycle(host, EH_ACTIVE), EH_OK);
    }
    // Touches: 10 concurrent ids; the 11th is ignored and not counted (U1).
    let t = frames(host, 1., 3, 0.02);
    unsafe {
        for id in 0..11u64 {
            assert_eq!(engine_host_touch(host, id, 0, 50., 50.), EH_OK);
        }
    }
    assert_eq!(report(host)["touch_events"], 10);
    // A touch outside ACTIVE is dropped and not counted either.
    unsafe {
        engine_host_lifecycle(host, EH_BACKGROUND);
        assert_eq!(engine_host_touch(host, 99, 0, 50., 50.), EH_OK);
    }
    assert_eq!(report(host)["touch_events"], 10);
    let _ = t;
    // Log (C1): 50 lines per 1 s window, the excess counted in one summary line that the first
    // frame or poll after the window sends, and 1,024 bytes cut at a character boundary.
    let logged = |from: usize| harness.shell.logs.lock().unwrap()[from..].to_vec();
    let window = std::time::Duration::from_millis(1050);
    std::thread::sleep(window); // the next line starts a fresh window
    let from = harness.shell.logs.lock().unwrap().len();
    for line in 0..60 {
        unsafe { debug_log(host, 3, &format!("line {line}")) };
    }
    let expected: Vec<_> = (0..50).map(|line| format!("line {line}")).collect();
    assert_eq!(logged(from), expected);
    std::thread::sleep(window);
    assert_eq!(unsafe { engine_host_poll(host) }, EH_OK);
    assert_eq!(
        logged(from + 50),
        ["10 log lines dropped by the rate limit"]
    );
    let long = format!("a{}", "\u{e9}".repeat(600)); // 1,201 bytes; byte 1,024 is mid-character
    unsafe { debug_log(host, 3, &long) };
    assert_eq!(logged(from + 51), [format!("a{}", "\u{e9}".repeat(511))]);
    unsafe { engine_host_destroy(host) };
}

#[test]
fn idle_mixer_cue_reaches_frames() {
    let _serial = serial();
    let harness = Harness::with_content(write_idle_cue_content);
    let host = harness.running();
    let t = frames(host, 10., 40, 0.02);
    let done = report(host);
    assert!(done["frames"].as_u64().unwrap_or(0) > 1, "{done}");
    assert!(done["error"].is_null(), "{done}");
    frames(host, t, 5, 0.02);
    unsafe { engine_host_destroy(host) };
}

#[test]
fn idle_mixer_cue_survives_early_pause() {
    let _serial = serial();
    for pause in [EH_INACTIVE, EH_BACKGROUND] {
        let harness = Harness::with_content(write_idle_cue_content);
        let host = harness.running();
        assert_eq!(
            unsafe { engine_host_lifecycle(host, pause) },
            EH_OK,
            "{}",
            last_error(host)
        );
        assert!(report(host)["error"].is_null(), "{}", report(host));
        unsafe { engine_host_destroy(host) };
    }
}

#[test]
fn idle_mixer_cue_survives_resume_then_pause() {
    let _serial = serial();
    for pause in [EH_INACTIVE, EH_BACKGROUND] {
        let harness = Harness::with_content(write_idle_cue_content);
        let host = harness.running();
        let t = frames(host, 10., 40, 0.02);
        unsafe {
            assert_eq!(engine_host_lifecycle(host, EH_BACKGROUND), EH_OK);
            assert_eq!(engine_host_lifecycle(host, EH_INACTIVE), EH_OK);
            assert_eq!(engine_host_lifecycle(host, EH_ACTIVE), EH_OK);
            assert_eq!(
                engine_host_lifecycle(host, pause),
                EH_OK,
                "{}",
                last_error(host)
            );
        }
        frames(host, t, 5, 0.02);
        assert!(report(host)["error"].is_null(), "{}", report(host));
        unsafe { engine_host_destroy(host) };
    }
}

/// L3/L4: leaving ACTIVE silences voices that are still live while the re-admitted devices load
/// their clips, so OBSCURED (which renders nothing, so H13 never syncs) is not left playing.
#[test]
fn leaving_active_during_readmission_silences_live_voices() {
    let _serial = serial();
    for leave in ["overlay", "inactive"] {
        let harness = Harness::with_content(write_looping_audio_content);
        let host = harness.running();
        let t = frames_until_voices(host, 10.);
        // The re-admission frame keeps the audio device and its voices, but the new resources
        // have not polled their clips yet.
        unsafe { debug_lose_device(host) };
        let t = frames(host, t, 1, 0.05);
        let readmitted = report(host);
        assert_eq!(readmitted["device_loss"]["total"], 1, "{readmitted}");
        assert_eq!(readmitted["presented_frames"], 0, "{readmitted}");
        match leave {
            "overlay" => assert!(unsafe { debug_force_overlay(host, true) }),
            _ => assert_eq!(
                unsafe { engine_host_lifecycle(host, EH_INACTIVE) },
                EH_OK,
                "{}",
                last_error(host)
            ),
        }
        let left = report(host);
        assert_eq!(left["audio"]["voices"], 0, "{leave}: {left}");
        assert!(left["error"].is_null(), "{left}");
        match leave {
            "overlay" => assert!(unsafe { debug_force_overlay(host, false) }),
            _ => assert_eq!(unsafe { engine_host_lifecycle(host, EH_ACTIVE) }, EH_OK),
        }
        frames_until_voices(host, t);
        let back = report(host);
        assert!(back["error"].is_null(), "{back}");
        unsafe { engine_host_destroy(host) };
    }
}
