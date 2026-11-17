//! The desktop embed driver (docs/mobile-hosts.md "Architecture"): drives the real exported
//! `engine_host_*` functions from a scripted tape on `EH_PLATFORM_DESKTOP` with
//! `EH_SURFACE_HEADLESS`, synthetic `frame_seconds` and scripted `read_clock` values, and writes
//! the standard development reports so `scripts/check-mobile-replay.mjs` can replay them in Wasm.
//! It is the builders' inner loop and never mobile-host evidence.
//!
//! `cargo run -p engine_desktop --features mobile --example mobile_embed_driver -- --content DIR
//! --data-dir DIR --tape FILE --output NEW_DIR [--release] [--factory arena|platform-mobile]`
//!
//! `EhConfig.flags` comes from the tape's `flags` (default `EH_FLAG_DEV_DIAGNOSTICS`, so the
//! development reports exist); `--release` passes 0, a release build, which writes no report.
//!
//! `--factory` picks the game factory once, before the first prepare (W7): `arena` (default) is
//! the bundled Arena, `platform-mobile` the game of `examples/platform-fixture-mobile/`. A tape's
//! optional `platform_mock` (a `{policy, platform}` JSON file beside the tape) is applied with
//! `debug_platform_mock` after every prepare, before the binding call (B10); its optional
//! `entropy` (32 hex digits) becomes `ENGINE_PLATFORM_ENTROPY` before every prepare, with the
//! prepare ordinal XORed into the last byte so a relaunch gets a new session id (EI-791).
use engine_desktop::native::mobile::ffi::{
    EhCallbacks, EhClockSample, EhConfig, EngineHost, debug_lose_device, debug_platform_mock,
    debug_report,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    ffi::{CStr, CString, c_char, c_void},
    fs,
    path::{Path, PathBuf},
    ptr,
    sync::{Mutex, OnceLock},
};

#[allow(dead_code)]
#[path = "../../../examples/platform-fixture-mobile/game/src/lib.rs"]
mod platform_mobile;

/// `--factory platform-mobile`: set once, before the first prepare.
static PLATFORM_MOBILE: OnceLock<bool> = OnceLock::new();
/// The exported package's `application_identity`: `engine build` compiles the project's game with
/// `ENGINE_PROJECT_BUILD_ID`, which this example's `#[path]` copy of the game never sees.
static IDENTITY: OnceLock<String> = OnceLock::new();
/// The mobile fixture's factory under the package's application identity.
fn platform_mobile_application() -> Result<engine_core::EngineBuilder, String> {
    let mut builder = platform_mobile::application()?;
    if let Some(identity) = IDENTITY.get() {
        builder.set_application_identity(identity)?;
    }
    Ok(builder)
}
/// One factory per run (W7): the mobile fixture's, or none (the bundled Arena).
fn factory() -> Option<engine_runtime::ApplicationFactory> {
    PLATFORM_MOBILE
        .get()
        .copied()
        .unwrap_or(false)
        .then_some(platform_mobile_application as engine_runtime::ApplicationFactory)
}

engine_desktop::engine_host_exports!(factory());

const MAX_TAPE_BYTES: u64 = 1024 * 1024;
const MAX_STEPS: usize = 100_000;
const STATUS: [&str; 6] = [
    "EH_OK",
    "EH_ERR",
    "EH_BUSY",
    "EH_FAULTED",
    "EH_ABI_MISMATCH",
    "EH_WRONG_THREAD",
];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Surface {
    width_px: u32,
    height_px: u32,
    scale: f32,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Tape {
    format: String,
    /// `EhConfig.flags`.
    #[serde(default = "dev_diagnostics")]
    flags: u32,
    surface: Surface,
    /// A `{policy, platform}` JSON file, relative to the tape, for `debug_platform_mock`.
    #[serde(default)]
    platform_mock: Option<PathBuf>,
    /// 32 hex digits for `ENGINE_PLATFORM_ENTROPY`.
    #[serde(default)]
    entropy: Option<String>,
    steps: Vec<Value>,
}
fn dev_diagnostics() -> u32 {
    1
}
#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Op {
    Prepare,
    Poll,
    Attach,
    Resize {
        width_px: u32,
        height_px: u32,
        scale: f32,
    },
    Insets {
        safe: [f32; 4],
        gesture: [f32; 4],
    },
    Detach,
    Lifecycle {
        state: u32,
    },
    Frames {
        count: u32,
        dt_s: f64,
    },
    Touch {
        id: u64,
        phase: u32,
        x_px: f32,
        y_px: f32,
    },
    Back,
    Memory {
        level: u32,
    },
    Environment {
        thermal: u32,
        flags: u32,
        text_scale_percent: u32,
    },
    Audio {
        event: u32,
    },
    Clock {
        utc_ms: i64,
        monotonic_ms: u64,
        utc_offset_min: i32,
        boot_id: String,
    },
    ServiceEvent {
        json: String,
        #[serde(default)]
        pad_bytes: usize,
    },
    LabEvent {
        json: String,
    },
    /// Destroy the live renderer's GPU device (a test hook outside the ABI); the next frame
    /// sees the loss.
    LoseDevice,
    Destroy,
    Snapshot {
        name: String,
    },
}

/// What the shell records: every callback, in order, and the scripted clock.
#[derive(Default)]
struct Shell {
    events: Mutex<Vec<Value>>,
    clock: Mutex<Option<(i64, u64, i32, String)>>,
}
unsafe fn shell<'a>(user: *mut c_void) -> &'a Shell {
    // SAFETY: `user` is the `Shell` this program passes in the configuration.
    unsafe { &*(user as *const Shell) }
}
unsafe fn text(pointer: *const c_char) -> String {
    // SAFETY: the engine passes NUL-terminated strings.
    unsafe { CStr::from_ptr(pointer) }
        .to_string_lossy()
        .into_owned()
}
unsafe extern "C" fn on_log(user: *mut c_void, level: u32, message: *const c_char) {
    let message = unsafe { text(message) };
    unsafe { shell(user) }
        .events
        .lock()
        .unwrap()
        .push(json!({"callback":"log","level":level,"message":message}));
}
unsafe extern "C" fn on_fault(
    user: *mut c_void,
    code: *const c_char,
    message: *const c_char,
    options: u32,
) {
    let (code, message) = unsafe { (text(code), text(message)) };
    unsafe { shell(user) }
        .events
        .lock()
        .unwrap()
        .push(json!({"callback":"fault","code":code,"message":message,"options":options}));
}
unsafe extern "C" fn on_host_state(user: *mut c_void, flags: u32) {
    unsafe { shell(user) }
        .events
        .lock()
        .unwrap()
        .push(json!({"callback":"host_state","flags":flags}));
}
unsafe extern "C" fn on_rate(user: *mut c_void, min: f32, max: f32, preferred: f32) {
    unsafe { shell(user) }
        .events
        .lock()
        .unwrap()
        .push(json!({"callback":"set_frame_rate","hz":[min,max,preferred]}));
}
unsafe extern "C" fn on_request(
    user: *mut c_void,
    service: *const c_char,
    json: *const u8,
    len: usize,
) {
    let service = unsafe { text(service) };
    unsafe { shell(user) }.events.lock().unwrap().push(
        json!({"callback":"service_request","service":service,"bytes":len,"json":json.is_null()}),
    );
}
unsafe extern "C" fn on_clock(user: *mut c_void, out: *mut EhClockSample) -> bool {
    let shell = unsafe { shell(user) };
    let Some((utc_ms, monotonic_ms, utc_offset_min, boot_id)) = shell.clock.lock().unwrap().clone()
    else {
        shell
            .events
            .lock()
            .unwrap()
            .push(json!({"callback":"read_clock","available":false}));
        return false;
    };
    let out = unsafe { &mut *out };
    out.utc_ms = utc_ms;
    out.monotonic_ms = monotonic_ms;
    out.utc_offset_min = utc_offset_min;
    out.reserved = 0;
    out.boot_id = [0; 64];
    for (slot, byte) in out.boot_id.iter_mut().zip(boot_id.bytes().take(63)) {
        *slot = byte as c_char;
    }
    shell.events.lock().unwrap().push(json!({"callback":"read_clock","available":true,"utc_ms":utc_ms,"monotonic_ms":monotonic_ms}));
    true
}
unsafe extern "C" fn on_wake(user: *mut c_void) {
    unsafe { shell(user) }
        .events
        .lock()
        .unwrap()
        .push(json!({"callback":"wake"}));
}

fn describe(op: &Op) -> String {
    match op {
        Op::Prepare => "prepare".into(),
        Op::Poll => "poll".into(),
        Op::Attach => "attach".into(),
        Op::Resize { .. } => "resize".into(),
        Op::Insets { .. } => "insets".into(),
        Op::Detach => "detach".into(),
        Op::Lifecycle { state } => format!("lifecycle {state}"),
        Op::Frames { count, .. } => format!("frames {count}"),
        Op::Touch { .. } => "touch".into(),
        Op::Back => "back".into(),
        Op::Memory { .. } => "memory".into(),
        Op::Environment { .. } => "environment".into(),
        Op::Audio { .. } => "audio".into(),
        Op::Clock { .. } => "clock".into(),
        Op::ServiceEvent { .. } => "service_event".into(),
        Op::LabEvent { .. } => "lab_event".into(),
        Op::LoseDevice => "lose_device".into(),
        Op::Destroy => "destroy".into(),
        Op::Snapshot { name } => format!("snapshot {name}"),
    }
}

fn status_of(name: &str) -> Result<u32, String> {
    STATUS
        .iter()
        .position(|s| *s == name)
        .map(|i| i as u32)
        .ok_or_else(|| format!("unknown status {name}"))
}

fn copy_dir(from: &Path, to: &Path) -> Result<(), String> {
    fs::create_dir_all(to).map_err(|e| e.to_string())?;
    for entry in fs::read_dir(from).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let target = to.join(entry.file_name());
        if entry.file_type().map_err(|e| e.to_string())?.is_dir() {
            copy_dir(&entry.path(), &target)?;
        } else {
            fs::copy(entry.path(), target).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

fn last_error(host: *mut EngineHost) -> String {
    let mut buffer = [0 as c_char; 512];
    // SAFETY: a writable buffer of the stated capacity.
    unsafe { engine_host_last_error(host, buffer.as_mut_ptr(), buffer.len()) };
    unsafe { text(buffer.as_ptr()) }
}

fn run() -> Result<bool, String> {
    let mut args = std::env::args().skip(1);
    let (mut content, mut data, mut tape_path, mut output) = (None, None, None, None);
    let mut release = false;
    let mut platform_mobile = false;
    while let Some(arg) = args.next() {
        let slot = match arg.as_str() {
            "--release" => {
                release = true;
                continue;
            }
            "--factory" => {
                platform_mobile = match args.next().as_deref() {
                    Some("arena") => false,
                    Some("platform-mobile") => true,
                    other => return Err(format!("unknown factory {other:?}")),
                };
                continue;
            }
            "--content" => &mut content,
            "--data-dir" => &mut data,
            "--tape" => &mut tape_path,
            "--output" => &mut output,
            other => return Err(format!("unknown argument {other}")),
        };
        *slot = Some(PathBuf::from(args.next().ok_or("missing argument value")?));
    }
    let content = content.ok_or("--content is required")?;
    let data = data.ok_or("--data-dir is required")?;
    let tape_path = tape_path.ok_or("--tape is required")?;
    let output = output.ok_or("--output is required")?;
    if output.exists() {
        return Err("--output must be a new directory".into());
    }
    let length = fs::metadata(&tape_path).map_err(|e| e.to_string())?.len();
    if length > MAX_TAPE_BYTES {
        return Err("tape exceeds 1 MiB".into());
    }
    let tape: Tape = serde_json::from_slice(&fs::read(&tape_path).map_err(|e| e.to_string())?)
        .map_err(|e| format!("invalid tape: {e}"))?;
    if tape.format != "engine.embed-tape@1" || tape.steps.len() > MAX_STEPS {
        return Err("unsupported tape format or too many steps".into());
    }
    let _ = PLATFORM_MOBILE.set(platform_mobile);
    let platform_mock = match &tape.platform_mock {
        Some(path) => {
            let path = tape_path.parent().unwrap_or(Path::new(".")).join(path);
            Some(fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?)
        }
        None => None,
    };
    let entropy = match &tape.entropy {
        Some(hex) if hex.len() == 32 && hex.bytes().all(|b| b.is_ascii_hexdigit()) => {
            Some(hex.to_ascii_lowercase())
        }
        Some(_) => return Err("tape entropy must be 32 hex digits".into()),
        None => None,
    };
    let mut prepares: u8 = 0;
    fs::create_dir_all(&output).map_err(|e| e.to_string())?;
    let output = fs::canonicalize(output).map_err(|e| e.to_string())?;
    let content = fs::canonicalize(content).map_err(|e| e.to_string())?;
    fs::create_dir_all(&data).map_err(|e| e.to_string())?;
    copy_dir(&content, &output.join("export/resources"))?;
    if platform_mobile {
        let manifest: Value = serde_json::from_slice(
            &fs::read(content.join("player/export-manifest.json")).map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())?;
        if let Some(identity) =
            manifest["game_module_bindings"]["catalog"]["application_identity"].as_str()
        {
            let _ = IDENTITY.set(identity.to_owned());
        }
    }

    let shell = Box::<Shell>::default();
    let strings: Vec<CString> = [
        data.to_str().ok_or("data dir is not UTF-8")?,
        content.to_str().ok_or("content dir is not UTF-8")?,
        "0.1.0",
        "macOS embed driver",
        "embed-driver",
        "en-US",
        r#"{"modules":[]}"#,
    ]
    .map(|s| CString::new(s).unwrap())
    .into();
    // SAFETY: an all-zero `EhConfig` (null pointers, no callbacks) is valid.
    let mut config: EhConfig = unsafe { std::mem::zeroed() };
    config.abi = 1;
    config.size = std::mem::size_of::<EhConfig>() as u32;
    config.platform = 3;
    config.device_class = 1;
    config.flags = if release { 0 } else { tape.flags };
    config.build = 1;
    config.data_dir = strings[0].as_ptr();
    config.content_dir = strings[1].as_ptr();
    config.app_version = strings[2].as_ptr();
    config.os_version = strings[3].as_ptr();
    config.device_model = strings[4].as_ptr();
    config.locale = strings[5].as_ptr();
    config.modules_json = strings[6].as_ptr();
    config.environment.text_scale_percent = 100;
    config.callbacks = EhCallbacks {
        user: &*shell as *const Shell as *mut c_void,
        log: Some(on_log),
        fault: Some(on_fault),
        host_state: Some(on_host_state),
        set_frame_rate: Some(on_rate),
        service_request: Some(on_request),
        read_clock: Some(on_clock),
        wake: Some(on_wake),
    };

    let mut host: *mut EngineHost = ptr::null_mut();
    let mut time = 100.0f64;
    let mut records = Vec::new();
    let mut passed = true;
    for (index, raw) in tape.steps.iter().enumerate() {
        let mut raw = raw.clone();
        let expect = match raw.as_object_mut().and_then(|o| o.remove("expect")) {
            Some(Value::String(name)) => status_of(&name)?,
            Some(_) => return Err(format!("step {index}: expect must be a status name")),
            None => 0,
        };
        let op: Op = serde_json::from_value(raw).map_err(|e| format!("step {index}: {e}"))?;
        let name = describe(&op);
        // SAFETY: the calls below follow `hosts/abi/engine_host.h`; `host` is the handle prepare returned.
        let status = unsafe {
            match op {
                Op::Prepare => {
                    if let Some(hex) = &entropy {
                        let last = u8::from_str_radix(&hex[30..], 16).unwrap_or(0) ^ prepares;
                        // SAFETY: this driver is single-threaded; prepare reads it on this thread.
                        std::env::set_var(
                            "ENGINE_PLATFORM_ENTROPY",
                            format!("{}{last:02x}", &hex[..30]),
                        );
                    }
                    prepares = prepares.wrapping_add(1);
                    let mut error = [0 as c_char; 512];
                    let mut out = ptr::null_mut();
                    let mut status =
                        engine_host_prepare(&config, &mut out, error.as_mut_ptr(), error.len());
                    if status == 0 {
                        host = out;
                        if let Some(json) = &platform_mock
                            && !debug_platform_mock(host, json)
                        {
                            eprintln!("platform_mock: {}", last_error(host));
                            status = 1;
                        }
                    } else {
                        if expect == 0 {
                            eprintln!("prepare: {}", text(error.as_ptr()));
                        }
                    }
                    status
                }
                Op::Poll => engine_host_poll(host),
                Op::Attach => {
                    let s = &tape.surface;
                    engine_host_attach_surface(
                        host,
                        3,
                        ptr::null_mut(),
                        s.width_px,
                        s.height_px,
                        s.scale,
                    )
                }
                Op::Resize {
                    width_px,
                    height_px,
                    scale,
                } => engine_host_resize(host, width_px, height_px, scale),
                Op::Insets { safe, gesture } => {
                    engine_host_insets(host, safe.as_ptr(), gesture.as_ptr())
                }
                Op::Detach => engine_host_detach_surface(host),
                Op::Lifecycle { state } => engine_host_lifecycle(host, state),
                Op::Frames { count, dt_s } => {
                    let mut status = 0;
                    for _ in 0..count {
                        time += dt_s;
                        status = engine_host_frame(host, time);
                        if status != 0 {
                            break;
                        }
                    }
                    status
                }
                Op::Touch {
                    id,
                    phase,
                    x_px,
                    y_px,
                } => engine_host_touch(host, id, phase, x_px, y_px),
                Op::Back => {
                    let mut consumed = false;
                    engine_host_back(host, &mut consumed)
                }
                Op::Memory { level } => engine_host_memory_warning(host, level),
                Op::Environment {
                    thermal,
                    flags,
                    text_scale_percent,
                } => {
                    let mut env = config.environment;
                    (env.thermal, env.flags, env.text_scale_percent) =
                        (thermal, flags, text_scale_percent);
                    engine_host_environment(host, &env)
                }
                Op::Audio { event } => engine_host_audio(host, event),
                Op::Clock {
                    utc_ms,
                    monotonic_ms,
                    utc_offset_min,
                    boot_id,
                } => {
                    *shell.clock.lock().unwrap() =
                        Some((utc_ms, monotonic_ms, utc_offset_min, boot_id));
                    engine_host_clock_changed(host)
                }
                Op::ServiceEvent { json, pad_bytes } => {
                    let mut bytes = json.into_bytes();
                    bytes.resize(bytes.len() + pad_bytes, b' ');
                    engine_host_service_event(host, bytes.as_ptr(), bytes.len())
                }
                Op::LabEvent { json } => engine_host_lab_event(host, json.as_ptr(), json.len()),
                Op::LoseDevice => {
                    debug_lose_device(host);
                    0
                }
                Op::Destroy => {
                    engine_host_destroy(host);
                    host = ptr::null_mut();
                    0
                }
                Op::Snapshot { name: snapshot } => match debug_report(host) {
                    Some(report) => {
                        let bytes = serde_json::to_vec(&report).map_err(|e| e.to_string())?;
                        fs::write(output.join(format!("{snapshot}.json")), bytes)
                            .map_err(|e| e.to_string())?;
                        0
                    }
                    None => 1,
                },
            }
        };
        let ok = status == expect;
        passed &= ok;
        records.push(json!({"index":index,"op":name,"status":STATUS.get(status as usize).copied().unwrap_or("?"),
            "expected":STATUS[expect as usize],"ok":ok,"error":(!ok && !host.is_null()).then(|| last_error(host))}));
        if !ok {
            break;
        }
    }
    if !host.is_null() {
        // SAFETY: the live handle on this thread.
        unsafe { engine_host_destroy(host) };
    }
    let report = json!({"format":"engine.embed-report@1","passed":passed,"steps":records,"callbacks":*shell.events.lock().unwrap()});
    fs::write(
        output.join("embed-report.json"),
        serde_json::to_vec_pretty(&report).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    Ok(passed)
}

fn main() {
    match run() {
        Ok(true) => {}
        Ok(false) => {
            eprintln!("embed driver: a step returned an unexpected status; see embed-report.json");
            std::process::exit(1);
        }
        Err(error) => {
            eprintln!("embed driver: {error}");
            std::process::exit(2);
        }
    }
}
