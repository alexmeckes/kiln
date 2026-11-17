//! F5 (`docs/mobile-hosts.md`, BETA-E5): a mesh, texture or audio clip that passed prepare and then
//! cannot be had degrades instead of quarantining. Driven through the real exported
//! `engine_host_*` functions on the macOS embed configuration (`EH_PLATFORM_DESKTOP`,
//! `EH_SURFACE_HEADLESS`). The ABI symbols, the lock and the fixture come from
//! `mobile_device_loss` (one `#[no_mangle]` set per binary); the harness below is this file's own.
//!
//! Run A is clean. Run B has the same content and the same scripted frames (no input) plus a lab
//! request that fails the first mesh, texture and audio resource on purpose. Worker timing decides
//! on which frame the first tick runs, so the two runs are compared at the same simulation tick,
//! not the same frame count: a checkpoint depends on the tick alone.
use super::mobile_device_loss::{
    application, engine_host_attach_surface, engine_host_destroy, engine_host_frame,
    engine_host_last_error, engine_host_lifecycle, engine_host_poll, engine_host_prepare, fixture,
    serial,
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
const EH_ACTIVE: u32 = 0;
const EH_BACKGROUND: u32 = 3;
const EH_SURFACE_HEADLESS: u32 = 3;
const EH_FLAG_DEV_DIAGNOSTICS: u32 = 1;
const APP: &str = "com.engine.presentation-faults";
const MESH_ENTITY: &str = "cb000000-0000-4000-8000-000000000050";
const TEXTURE_ENTITY: &str = "cb000000-0000-4000-8000-000000000051";

#[derive(Default)]
struct Shell {
    faults: Mutex<Vec<String>>,
    logs: Mutex<Vec<String>>,
}
unsafe fn shell<'a>(user: *mut c_void) -> &'a Shell {
    unsafe { &*(user as *const Shell) }
}
unsafe fn text(pointer: *const c_char) -> String {
    unsafe { std::ffi::CStr::from_ptr(pointer) }
        .to_string_lossy()
        .into_owned()
}
unsafe extern "C" fn on_log(user: *mut c_void, _: u32, line: *const c_char) {
    unsafe { shell(user).logs.lock().unwrap().push(text(line)) };
}
unsafe extern "C" fn on_fault(user: *mut c_void, code: *const c_char, _: *const c_char, _: u32) {
    unsafe { shell(user).faults.lock().unwrap().push(text(code)) };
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
fn base64url(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let n = chunk
            .iter()
            .enumerate()
            .fold(0u32, |n, (i, b)| n | (u32::from(*b) << (16 - 8 * i)));
        for i in 0..=chunk.len() {
            out.push(ALPHABET[(n >> (18 - 6 * i) & 63) as usize] as char);
        }
    }
    out
}
fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// The ids of the three presentation assets.
struct Assets {
    texture: String,
    audio: String,
    mesh: String,
}

/// A native content package whose scene references one mesh, one texture and one audio clip (the
/// same three files `prepare-mobile-fixture.py --presentation-assets` imports).
fn write_content(content: &Path) -> Assets {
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
    let assets = Assets {
        texture: ids[0].clone(),
        audio: ids[1].clone(),
        mesh: ids[2].clone(),
    };
    let mut scene = fixture::scene(&assets.audio);
    for (id, label, components) in [
        (
            MESH_ENTITY,
            "Fault fixture mesh",
            json!({"engine.transform3d@1":{"translation":[2,1.5,0],"rotation":[0,0,0,1],"scale":[1,1,1]},
                "engine.mesh@1":{"asset":assets.mesh}}),
        ),
        (
            TEXTURE_ENTITY,
            "Fault fixture texture",
            json!({"engine.transform3d@1":{"translation":[-2,1.5,0],"rotation":[0,0,0,1],"scale":[1,1,1]},
                "engine.shape@1":{"kind":"box","color":[0.2,0.8,0.3]},
                "engine.material@1":{"color":[0.2,0.8,0.3],"roughness":0.6,"metallic":0,"color_texture":assets.texture}}),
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
        serde_json::to_vec(&json!({"format":"engine-desktop","version":1,"app_id":APP,"app_name":"Presentation Faults","app_version":"1.0.0","backend":"native","width":390,"height":844,"payloads":payloads})).unwrap(),
    )
    .unwrap();
    assets
}

struct Harness {
    _dir: tempfile::TempDir,
    content: PathBuf,
    assets: Assets,
    shell: Box<Shell>,
    strings: Vec<CString>,
    config: EhConfig,
}
impl Harness {
    /// A development build; `lab` is the `presentation_faults` kinds of a lab request, if any.
    fn new(lab: Option<&[&str]>) -> Self {
        let dir = tempfile::tempdir().unwrap();
        // The package verifier forbids symlinks (/var is one on macOS).
        let base = dir.path().canonicalize().unwrap();
        let content = base.join("content");
        let assets = write_content(&content);
        let mut harness = Self {
            _dir: dir,
            content: content.clone(),
            assets,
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
        if let Some(kinds) = lab {
            // The lab run outlasts the test: its duration is wall-clock.
            let request = json!({"format":"engine.lab-request@1","run_id":"presentation-faults",
                "mode":"play","duration_s":3600,"presentation_faults":kinds});
            harness.config.lab_request = harness.cstr(&base64url(request.to_string().as_bytes()));
            harness.config.lab_dir = harness.cstr(base.join("lab").to_str().unwrap());
        }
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
    /// Prepare and bind. `corrupt` runs between prepare and the surface attach.
    fn start(&self, corrupt: impl FnOnce()) -> *mut EngineHost {
        let mut host = ptr::null_mut();
        let mut error = [0 as c_char; 256];
        let status =
            unsafe { engine_host_prepare(&self.config, &mut host, error.as_mut_ptr(), 256) };
        assert_eq!(status, EH_OK, "{}", unsafe { text(error.as_ptr()) });
        corrupt();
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
    /// How many C1 `presentation_fault` lines named `id`.
    fn lines_for(&self, id: &str) -> usize {
        self.shell
            .logs
            .lock()
            .unwrap()
            .iter()
            .filter(|line| line.starts_with("presentation_fault ") && line.contains(id))
            .count()
    }
    fn fault_lines(&self) -> usize {
        self.shell
            .logs
            .lock()
            .unwrap()
            .iter()
            .filter(|line| line.starts_with("presentation_fault "))
            .count()
    }
}
fn last_error(host: *mut EngineHost) -> String {
    let mut buffer = [0 as c_char; 256];
    unsafe { engine_host_last_error(host, buffer.as_mut_ptr(), 256) };
    unsafe { text(buffer.as_ptr()) }
}
fn report(host: *mut EngineHost) -> Value {
    unsafe { debug_report(host) }.expect("a live host")
}
/// Advance at 60 Hz until the simulation reaches `tick`.
fn run_to_tick(host: *mut EngineHost, t: &mut f64, tick: u64) {
    for _ in 0..3000 {
        let now = report(host)["tick"].as_u64().unwrap();
        if now == tick {
            return;
        }
        assert!(now < tick, "overshot tick {tick}: at {now}");
        *t += 1. / 60.;
        assert_eq!(
            unsafe { engine_host_frame(host, *t) },
            EH_OK,
            "{}",
            last_error(host)
        );
    }
    panic!("never reached tick {tick}");
}
/// The scripted run: to tick 60, a background and resume, to tick 120. Returns the checkpoint hash
/// at each of the two ticks.
fn script(host: *mut EngineHost) -> Vec<(u64, Value)> {
    let mut t = 10.;
    let mut seen = Vec::new();
    run_to_tick(host, &mut t, 60);
    seen.push((60, report(host)["checkpoint_hash"].clone()));
    assert_eq!(unsafe { engine_host_lifecycle(host, EH_BACKGROUND) }, EH_OK);
    t += 5.;
    assert_eq!(
        unsafe { engine_host_frame(host, t) },
        EH_OK,
        "{}",
        last_error(host)
    );
    assert_eq!(unsafe { engine_host_lifecycle(host, EH_ACTIVE) }, EH_OK);
    t += 5.;
    run_to_tick(host, &mut t, 120);
    seen.push((120, report(host)["checkpoint_hash"].clone()));
    assert!(seen.iter().all(|(_, hash)| hash.is_string()), "{seen:?}");
    seen
}

#[test]
fn degrade_keeps_running_and_state() {
    let _serial = serial();

    // Run A: clean. Zero presentation faults.
    let clean = Harness::new(None);
    let host = clean.start(|| {});
    let a = script(host);
    let report_a = report(host);
    assert_eq!(report_a["presentation_faults"], json!([]), "{report_a}");
    assert_eq!(clean.fault_lines(), 0);
    assert!(report_a["presented_frames"].as_u64().unwrap() > 0);
    unsafe { engine_host_destroy(host) };

    // Run B: the first mesh, texture and audio resource fail on purpose.
    let degraded = Harness::new(Some(&["mesh", "texture", "audio"]));
    let host = degraded.start(|| {});
    let b = script(host);
    let report_b = report(host);
    assert!(degraded.faults().is_empty(), "{:?}", degraded.faults());
    assert_eq!(report_b["error"], Value::Null, "{report_b}");
    assert!(
        report_b["presented_frames"].as_u64().unwrap() > 0,
        "{report_b}"
    );
    assert_eq!(report_b["effective_state"], "active");
    let listed = report_b["presentation_faults"].as_array().unwrap();
    assert_eq!(listed.len(), 3, "{listed:?}");
    let applied = report_b["presentation_fault_injection"]["applied"]
        .as_array()
        .unwrap();
    assert_eq!(applied.len(), 3, "{report_b}");
    for (kind, id) in [
        ("mesh", &degraded.assets.mesh),
        ("texture", &degraded.assets.texture),
        ("audio", &degraded.assets.audio),
    ] {
        assert_eq!(
            listed.iter().filter(|e| e["id"] == id.as_str()).count(),
            1,
            "{kind} listed once"
        );
        assert!(
            applied
                .iter()
                .any(|e| e["kind"] == kind && e["id"] == id.as_str())
        );
        assert_eq!(
            degraded.lines_for(id),
            1,
            "{kind}: one C1 line, across the background cycle"
        );
    }
    assert!(
        listed.iter().all(|e| e["reason"] == "lab_injected"),
        "{listed:?}"
    );
    // The same simulation, tick for tick (equal tick, not equal frame count).
    assert_eq!(a, b, "state hashes equal a clean run's at an equal tick");
    unsafe { engine_host_destroy(host) };

    // A payload that changes on disk after prepare degrades with the digest error: the texture at
    // the worker, the audio clip when `Resources::new` reads its metadata.
    let changed = Harness::new(None);
    let paths = [
        (&changed.assets.texture, "png"),
        (&changed.assets.audio, "wav"),
    ]
    .map(|(id, extension)| {
        changed
            .content
            .join(format!("player/assets/{id}.{extension}"))
    });
    let host = changed.start(|| {
        for path in &paths {
            let mut bytes = std::fs::read(path).unwrap();
            bytes[40] ^= 0xff;
            std::fs::write(path, bytes).unwrap();
        }
    });
    let mut t = 10.;
    run_to_tick(host, &mut t, 30);
    let report_c = report(host);
    assert!(changed.faults().is_empty(), "{:?}", changed.faults());
    assert_eq!(report_c["error"], Value::Null, "{report_c}");
    let listed = report_c["presentation_faults"].as_array().unwrap();
    assert_eq!(listed.len(), 2, "{listed:?}");
    for entry in listed {
        assert!(
            entry["reason"]
                .as_str()
                .unwrap()
                .starts_with("Packaged asset changed"),
            "{entry}"
        );
    }
    assert_eq!(changed.fault_lines(), 2);
    unsafe { engine_host_destroy(host) };
}
