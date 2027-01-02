//! The first frame after launch and resume under the frame pacer, driven
//! through the real exported `engine_host_*` functions on the macOS embed configuration
//! (`EH_PLATFORM_DESKTOP`, `EH_SURFACE_HEADLESS`):
//!
//! - the pacer is Active (rate 60) from launch, and from a return to an awake state, until the
//!   first presented frame; that frame counts as a touch, so Idle 30 follows 2 s after it;
//! - the dev route follows a callback that returned at a resource readiness wait at once
//!   (`debug_frame_loading`, below the marker).
//!
//! The ABI symbols, the lock and the fixture come from `mobile_device_loss` (one `#[no_mangle]`
//! set per binary); the content is this file's own copy of `mobile_presentation_faults.rs`'s
//! writer (one mesh, one texture, one audio clip, so the first callbacks wait on readiness) with
//! the fixture's per-tick UI motion hidden. No touch is ever sent: every Idle below is untouched.
use super::mobile_device_loss::{
    application, engine_host_attach_surface, engine_host_destroy, engine_host_frame,
    engine_host_lifecycle, engine_host_poll, engine_host_prepare, fixture, serial,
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
    time::{Duration, Instant},
};

const EH_OK: u32 = 0;
const EH_ACTIVE: u32 = 0;
const EH_INACTIVE: u32 = 1;
const EH_BACKGROUND: u32 = 3;
const EH_SURFACE_HEADLESS: u32 = 3;
const EH_FLAG_DEV_DIAGNOSTICS: u32 = 1;
const EH_STATE_PRESENTED: u32 = 8;
const APP: &str = "com.engine.launch-pacing";
const MESH_ENTITY: &str = "cb000000-0000-4000-8000-000000000050";
const TEXTURE_ENTITY: &str = "cb000000-0000-4000-8000-000000000051";
/// The vsync step of `lab_pacing.rs`: 17,477 / 2^20 s, just above the 1/60 s tick and exact in
/// binary.
const STEP: f64 = 17_477. / 1_048_576.;

/// Every `set_frame_rate` triple and `host_state` flag set the host sent, in order.
#[derive(Default)]
struct Shell {
    rates: Mutex<Vec<[f32; 3]>>,
    host_states: Mutex<Vec<u32>>,
}
unsafe fn shell<'a>(user: *mut c_void) -> &'a Shell {
    unsafe { &*(user as *const Shell) }
}
unsafe extern "C" fn on_log(_: *mut c_void, _: u32, _: *const c_char) {}
unsafe extern "C" fn on_fault(_: *mut c_void, _: *const c_char, _: *const c_char, _: u32) {}
unsafe extern "C" fn on_host_state(user: *mut c_void, flags: u32) {
    unsafe { shell(user) }
        .host_states
        .lock()
        .unwrap()
        .push(flags);
}
unsafe extern "C" fn on_rate(user: *mut c_void, min: f32, max: f32, preferred: f32) {
    unsafe {
        shell(user)
            .rates
            .lock()
            .unwrap()
            .push([min, max, preferred])
    };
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
/// The same picture under another content hash: a private chunk holding `n` before `IEND`.
fn numbered_png(png: &[u8], n: u8) -> Vec<u8> {
    let (image, end) = png.split_at(png.len() - 12);
    let chunk = [b'n', b'u', b'M', b'b', n];
    let crc = !chunk.iter().fold(!0u32, |crc, byte| {
        (0..8).fold(crc ^ u32::from(*byte), |crc, _| {
            (crc >> 1) ^ (0xedb8_8320 * (crc & 1))
        })
    });
    [image, &1u32.to_be_bytes(), &chunk, &crc.to_be_bytes(), end].concat()
}
fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// A native content package whose scene references one mesh, one texture and one audio clip (the
/// same three files `prepare-mobile-fixture.py --presentation-assets` imports). The fixture
/// rewrites its collection's price label every tick, and that UI motion holds the pacer Active;
/// here the priced item is scrolled out of the collection's viewport, so nothing on screen changes
/// without input (hiding the panel is not enough: hidden nodes still count as a change).
///
/// `extra_textures` more boxes each use a texture of their own.
fn write_content(content: &Path, extra_textures: u8) {
    let player = content.join("player");
    std::fs::create_dir_all(player.join("assets")).unwrap();
    let smallest_glb = std::fs::read_dir(root().join("examples/action-game/assets"))
        .unwrap()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "glb"))
        .min_by_key(|path| std::fs::metadata(path).unwrap().len())
        .unwrap();
    let sources = [
        (
            "texture",
            "png",
            root().join("scripts/fixtures/resource-green.png"),
        ),
        (
            "audio",
            "wav",
            root().join("scripts/fixtures/resource-tone.wav"),
        ),
        ("mesh", "glb", smallest_glb),
    ];
    let mut index = Vec::new();
    let mut files = Vec::new();
    let mut ids = Vec::new();
    for (kind, extension, source) in &sources {
        let bytes = std::fs::read(source).unwrap();
        let id = hash(&bytes);
        let path = format!("assets/{id}.{extension}");
        index.push(json!({"asset_id":id,"kind":kind,"path":path,"bytes":bytes.len()}));
        files.push((path, bytes));
        ids.push(id);
    }
    let [texture, audio, mesh] = [&ids[0], &ids[1], &ids[2]];
    let mut scene = fixture::scene(audio);
    for n in 0..extra_textures {
        let bytes = numbered_png(&std::fs::read(&sources[0].2).unwrap(), n);
        let id = hash(&bytes);
        let path = format!("assets/{id}.png");
        index.push(json!({"asset_id":id,"kind":"texture","path":path,"bytes":bytes.len()}));
        files.push((path, bytes));
        scene.entities.insert(
            format!("cb000000-0000-4000-8000-0000000001{n:02x}"),
            serde_json::from_value(json!({"label":format!("Extra texture {n}"),"parent":null,"components":{
                "engine.transform3d@1":{"translation":[f64::from(n),3,0],"rotation":[0,0,0,1],"scale":[1,1,1]},
                "engine.shape@1":{"kind":"box","color":[0.2,0.8,0.3]},
                "engine.material@1":{"color":[0.2,0.8,0.3],"roughness":0.6,"metallic":0,"color_texture":id}}}))
            .unwrap(),
        );
    }
    // The live price is the second item of a one-row viewport, so it is never on screen.
    let collection = &mut scene
        .entities
        .get_mut(fixture::COLLECTION)
        .unwrap()
        .components;
    collection.get_mut("engine.ui@1").unwrap()["rect"] = json!([360, 250, 240, 32]);
    collection.get_mut("engine.ui_widget@1").unwrap()["control"]["collection"]["items"] = json!([
        {"id": "locked", "label": "Disabled"},
        {"id": "offer", "label": "Live price"}
    ]);
    for (id, label, components) in [
        (
            MESH_ENTITY,
            "Launch fixture mesh",
            json!({"engine.transform3d@1":{"translation":[2,1.5,0],"rotation":[0,0,0,1],"scale":[1,1,1]},
                "engine.mesh@1":{"asset":mesh}}),
        ),
        (
            TEXTURE_ENTITY,
            "Launch fixture texture",
            json!({"engine.transform3d@1":{"translation":[-2,1.5,0],"rotation":[0,0,0,1],"scale":[1,1,1]},
                "engine.shape@1":{"kind":"box","color":[0.2,0.8,0.3]},
                "engine.material@1":{"color":[0.2,0.8,0.3],"roughness":0.6,"metallic":0,"color_texture":texture}}),
        ),
    ] {
        scene.entities.insert(
            id.into(),
            serde_json::from_value(json!({"label":label,"parent":null,"components":components}))
                .unwrap(),
        );
    }
    let simulation =
        engine_runtime::Simulation::from_builder(application().unwrap(), scene.clone(), 1).unwrap();
    files.push(("scene.json".into(), serde_json::to_vec(&scene).unwrap()));
    files.push((
        "assets.index.json".into(),
        serde_json::to_vec(&index).unwrap(),
    ));
    files.push((
        "export-manifest.json".into(),
        serde_json::to_vec(&json!({"format_version":1,"package_kind":"native_content","entry_kind":"scene","game_module_bindings":{"catalog":simulation.engine().catalog()}})).unwrap(),
    ));
    let mut payloads = Vec::new();
    for (path, bytes) in &files {
        std::fs::write(player.join(path), bytes).unwrap();
        payloads.push(json!({"path":path,"bytes":bytes.len(),"sha256":hash(bytes)}));
    }
    std::fs::write(
        content.join("desktop.json"),
        serde_json::to_vec(&json!({"format":"engine-desktop","version":1,"app_id":APP,"app_name":"Launch Pacing","app_version":"1.0.0","backend":"native","width":390,"height":844,"payloads":payloads})).unwrap(),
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
    /// A development build with no lab request.
    fn new() -> Self {
        Self::with_textures(0)
    }
    /// The same with this many textures beside the fixture's own.
    fn with_textures(extra: u8) -> Self {
        let dir = tempfile::tempdir().unwrap();
        // The package verifier forbids symlinks (/var is one on macOS).
        let base = dir.path().canonicalize().unwrap();
        let content = base.join("content");
        write_content(&content, extra);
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
    /// Prepare and attach a headless surface; the lifecycle is still the initial INACTIVE.
    fn attached(&self) -> Live {
        let mut host = ptr::null_mut();
        let mut error = [0 as c_char; 256];
        let status =
            unsafe { engine_host_prepare(&self.config, &mut host, error.as_mut_ptr(), 256) };
        let text = error.map(|byte| byte as u8);
        let text = String::from_utf8_lossy(text.split(|byte| *byte == 0).next().unwrap());
        assert_eq!(status, EH_OK, "{text}");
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
        }
        Live(host)
    }
    /// Prepared, attached and ACTIVE: launched.
    fn launched(&self) -> Live {
        let live = self.attached();
        lifecycle(live.0, EH_ACTIVE);
        live
    }
    /// The last `set_frame_rate` preferred rate.
    fn rate(&self) -> f32 {
        self.shell.rates.lock().unwrap().last().unwrap()[2]
    }
    /// Whether any flag set so far held `EH_STATE_PRESENTED`.
    fn ever_presented(&self) -> bool {
        self.shell
            .host_states
            .lock()
            .unwrap()
            .iter()
            .any(|flags| flags & EH_STATE_PRESENTED != 0)
    }
    fn rates_sent(&self) -> usize {
        self.shell.rates.lock().unwrap().len()
    }
    fn rate_sent(&self, index: usize) -> [f32; 3] {
        self.shell.rates.lock().unwrap()[index]
    }
}

/// The live handle, destroyed on drop, so a failed assertion does not leave the process's one
/// live host to fail the next test's prepare.
struct Live(*mut EngineHost);
impl Drop for Live {
    fn drop(&mut self) {
        unsafe { engine_host_destroy(self.0) };
    }
}

fn lifecycle(host: *mut EngineHost, state: u32) {
    assert_eq!(unsafe { engine_host_lifecycle(host, state) }, EH_OK);
}
fn frame(host: *mut EngineHost, t: f64) {
    assert_eq!(unsafe { engine_host_frame(host, t) }, EH_OK);
}
fn report(host: *mut EngineHost) -> Value {
    unsafe { debug_report(host) }.expect("a live host")
}
/// What the current renderer presented (0 with no devices).
fn presented(host: *mut EngineHost) -> u64 {
    report(host)["presented_frames"].as_u64().unwrap_or(0)
}
/// The pacer's state as of the last vsync.
fn state(host: *mut EngineHost) -> String {
    report(host)["pacing"]["state"].as_str().unwrap().to_owned()
}

/// Frames at `STEP` from `*t` until the first frame after the wake (the renderer's count rising
/// above what it is now), asserting the pacer Active on each callback before it. The loop's
/// wall-clock load decides how many callbacks that takes, so it is bounded by a 90 s deadline, not
/// a count. Returns the vsync `t` of the drawing callback.
fn until_drawn(host: *mut EngineHost, t: &mut f64) -> f64 {
    let deadline = Instant::now() + Duration::from_secs(90);
    let before = presented(host);
    loop {
        assert!(Instant::now() < deadline, "the host never drew");
        *t += STEP;
        frame(host, *t);
        if presented(host) > before {
            return *t;
        }
        assert_eq!(state(host), "active", "before the first draw, at {t}");
        std::thread::sleep(Duration::from_millis(1));
    }
}
/// Frames at `STEP` from `*t` while `*t < until`.
fn frames_until(host: *mut EngineHost, t: &mut f64, until: f64) {
    while *t < until {
        *t += STEP;
        frame(host, *t);
    }
}
/// After a draw at `drawn`, which counts as a touch: Active through `drawn + 1.9` s, Idle 30 by
/// `drawn + 2.1` s.
fn assert_touch_hold_from(harness: &Harness, host: *mut EngineHost, t: &mut f64, drawn: f64) {
    while *t < drawn + 1.9 {
        *t += STEP;
        frame(host, *t);
        assert_eq!(state(host), "active", "{} s after the draw", *t - drawn);
        assert_eq!(harness.rate(), 60.);
    }
    frames_until(host, t, drawn + 2.1);
    let pacing = report(host)["pacing"].clone();
    assert_eq!(
        (pacing["state"].as_str(), harness.rate()),
        (Some("idle"), 30.),
        "{} s after the draw: {pacing}",
        *t - drawn
    );
}

/// Launch: the callbacks that wait on readiness keep the pacer Active (main: the first vsync was
/// the touch, so 2.5 s of loading came back at Idle 30), and the 2 s touch hold runs from the
/// first draw.
#[test]
fn ei868_launch_is_active_until_the_first_draw() {
    let _serial = serial();
    // Enough to load that the second callback cannot finish and draw.
    let harness = Harness::with_textures(240);
    let live = harness.launched();
    let host = live.0;
    frame(host, 0.0);
    frame(host, 2.5);
    assert_eq!(presented(host), 0, "{}", report(host));
    let pacing = report(host)["pacing"].clone();
    assert_eq!(
        (harness.rate(), pacing["state"].as_str()),
        (60., Some("active")),
        "2.5 s into loading: {pacing}"
    );
    let mut t = 2.5;
    let drawn = until_drawn(host, &mut t);
    assert_touch_hold_from(&harness, host, &mut t, drawn);
}

/// Resume: a run at Deep idle 20 goes INACTIVE (its pending frame), BACKGROUND and ACTIVE. The first
/// rate after the wake is 60 (main: 20), Active holds until the first frame after it, and Idle 30
/// follows 2 s after that draw (the wake restarted the Deep-idle clock).
#[test]
fn ei868_resume_is_active_until_drawn() {
    let _serial = serial();
    let harness = Harness::new();
    let live = harness.launched();
    let host = live.0;
    let mut t = 0.;
    frame(host, t);
    let drawn = until_drawn(host, &mut t);
    frames_until(host, &mut t, drawn + 65.);
    let pacing = report(host)["pacing"].clone();
    assert_eq!(
        (pacing["state"].as_str(), harness.rate()),
        (Some("deep_idle"), 20.),
        "65 s untouched: {pacing}"
    );
    lifecycle(host, EH_INACTIVE);
    t += STEP;
    frame(host, t);
    lifecycle(host, EH_BACKGROUND);
    assert_eq!(harness.rate(), 0.);
    let sent = harness.rates_sent();
    lifecycle(host, EH_ACTIVE);
    assert!(harness.rates_sent() > sent, "the wake sent no rate");
    assert_eq!(
        harness.rate_sent(sent),
        [60.; 3],
        "the first rate after the wake"
    );
    let resumed = until_drawn(host, &mut t);
    assert_touch_hold_from(&harness, host, &mut t, resumed);
}

/// Before the first frame a callback keeps loading instead of starting two assets and waiting for
/// the next vsync: 240 extra textures would take at least 120 callbacks that way.
#[test]
fn first_load_is_not_two_assets_per_callback() {
    let _serial = serial();
    let harness = Harness::with_textures(240);
    let live = harness.launched();
    let host = live.0;
    let mut callbacks = 0;
    while presented(host) == 0 {
        callbacks += 1;
        assert!(callbacks < 120, "{}", report(host));
        frame(host, f64::from(callbacks) * STEP);
    }
}

/// C3: the first frame of a fresh runtime is drawn without `EH_STATE_PRESENTED`, which the first
/// frame after a step sets; an INACTIVE start draws and does not set it until ACTIVE has stepped.
#[test]
fn presented_waits_for_a_tick() {
    let _serial = serial();
    {
        let harness = Harness::new();
        let live = harness.launched();
        let host = live.0;
        let mut t = 0.;
        frame(host, t);
        until_drawn(host, &mut t);
        assert_eq!(report(host)["tick"], 0);
        assert!(!harness.ever_presented(), "{}", report(host));
        t += STEP;
        frame(host, t);
        assert_eq!(report(host)["tick"], 1);
        assert!(harness.ever_presented(), "{}", report(host));
    }
    let harness = Harness::new();
    let live = harness.attached();
    let host = live.0;
    let deadline = Instant::now() + Duration::from_secs(90);
    let mut t = 0.;
    while presented(host) == 0 {
        assert!(Instant::now() < deadline, "the INACTIVE start never drew");
        t += STEP;
        frame(host, t);
    }
    frames_until(host, &mut t, 1.);
    assert!(!harness.ever_presented(), "{}", report(host));
    lifecycle(host, EH_ACTIVE);
    let deadline = Instant::now() + Duration::from_secs(90);
    while !harness.ever_presented() {
        assert!(Instant::now() < deadline, "{}", report(host));
        t += STEP;
        frame(host, t);
    }
    assert!(report(host)["tick"].as_u64().unwrap() > 0);
}

// ---- EN-35 dev route (new API below this line) ----

/// The dev route's flag: a callback that returned at a readiness wait is loading; the drawing
/// callback, one the pacer skips at Idle 30 and one in INACTIVE after its pending frame are not,
/// and the last two present nothing. (Before the first ACTIVE the attach leaves a pending INACTIVE
/// frame, which waits on readiness like any other, so INACTIVE with no pending frame comes after a
/// draw.)
#[test]
fn ei868_readiness_wait_is_loading() {
    use engine_desktop::native::mobile::ffi::debug_frame_loading;
    let loading = |host| unsafe { debug_frame_loading(host) };
    let _serial = serial();
    let harness = Harness::new();
    let live = harness.launched();
    let host = live.0;
    let mut t = 0.;
    frame(host, t);
    assert_eq!(loading(host), Some(true), "{}", report(host));
    assert_eq!(presented(host), 0);
    let drawn = until_drawn(host, &mut t);
    assert_eq!(loading(host), Some(false), "the drawing callback");
    frames_until(host, &mut t, drawn + 2.5);
    assert_eq!(state(host), "idle");
    let mut skipped = false;
    for _ in 0..4 {
        let before = report(host);
        t += STEP;
        frame(host, t);
        let after = report(host);
        if after["pacing"]["skips"] != before["pacing"]["skips"] {
            assert_eq!(after["presented_frames"], before["presented_frames"]);
            assert_eq!(loading(host), Some(false), "a pacing Skip");
            skipped = true;
        }
    }
    assert!(skipped, "no Skip in four callbacks at Idle 30");
    // INACTIVE presents one pending frame (the pacer may skip a callback first), then none.
    lifecycle(host, EH_INACTIVE);
    let before = presented(host);
    for _ in 0..4 {
        if presented(host) > before {
            break;
        }
        t += STEP;
        frame(host, t);
    }
    assert_eq!(presented(host), before + 1, "the pending INACTIVE frame");
    t += STEP;
    frame(host, t);
    assert_eq!(loading(host), Some(false), "INACTIVE with no pending frame");
    assert_eq!(presented(host), before + 1);
}
