//! Crash reporting hooks (REL-9a): a panic hook and `<data_dir>/crash/last-fault.json`
//! (`engine.last-fault@1`), the newest fault only. A crash module reports the file at the next
//! session start. The D2 breadcrumb ring in `diagnostics.rs` is the breadcrumb store.
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    panic,
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard, Once, TryLockError},
    time::{SystemTime, UNIX_EPOCH},
};

const FORMAT: &str = "engine.last-fault@1";
const MAX_RECORD: usize = 16 * 1024;
const MAX_MESSAGE: usize = 1024;
const MAX_FRAMES: usize = 64;
const TAIL: usize = 4 * 1024;

struct Target {
    root: PathBuf,
    build: u64,
    app_version: String,
}
#[derive(Clone)]
struct Location {
    file: String,
    line: u32,
    column: u32,
}
#[derive(Clone)]
struct Frame {
    image: String,
    offset: String,
}
/// What the hook saw: the payload, the source location, the thread and the stack.
#[derive(Clone)]
struct Hook {
    message: String,
    location: Option<Location>,
    thread: String,
    frames: Vec<Frame>,
}
struct State {
    target: Option<Target>,
    /// The hook's record that no `record` call has consumed yet.
    hook: Option<Hook>,
}
static STATE: Mutex<State> = Mutex::new(State {
    target: None,
    hook: None,
});
static HOOK: Once = Once::new();

fn lock() -> MutexGuard<'static, State> {
    STATE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Prepare's `crash.install()` (A7): points the record at `<root>/crash` and, once per process,
/// installs the panic hook. The hook calls the previous one after it wrote the record.
pub(crate) fn install(root: &Path, build: u64, app_version: &str) {
    lock().target = Some(Target {
        root: root.to_owned(),
        build,
        app_version: app_version.to_owned(),
    });
    HOOK.call_once(|| {
        let previous = panic::take_hook();
        panic::set_hook(Box::new(move |info| {
            on_panic(info);
            previous(info);
        }));
    });
}

fn on_panic(info: &panic::PanicHookInfo<'_>) {
    // A panic while another thread holds the state writes nothing (a panic while panicking
    // aborts, as std does).
    let mut state = match STATE.try_lock() {
        Ok(state) => state,
        Err(TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
        Err(TryLockError::WouldBlock) => return,
    };
    let hook = Hook {
        message: truncate(&super::ffi::panic_message(info.payload()), MAX_MESSAGE),
        location: info.location().map(|at| Location {
            file: at.file().to_owned(),
            line: at.line(),
            column: at.column(),
        }),
        thread: std::thread::current()
            .name()
            .unwrap_or("<unnamed>")
            .to_owned(),
        frames: backtrace(),
    };
    if let Some(target) = &state.target {
        let rec = Rec::from_hook("panic", &hook, None, "", target);
        write(&target.root, &rec.render());
    }
    state.hook = Some(hook);
}

/// Writes the record of a fault: `kind` is the ABI fault code or `restore_failed`. Consumes the
/// unreported hook record: a `panic` fault amends it, any other kind carries it as `panic`.
pub(crate) fn record(kind: &str, message: &str, tick: Option<u64>, ring: &[u8]) {
    let mut state = lock();
    let hook = state.hook.take();
    let Some(target) = &state.target else {
        return;
    };
    let tail = breadcrumb_tail(ring);
    let message = truncate(message, MAX_MESSAGE);
    let rec = match &hook {
        Some(hook) if kind == "panic" => Rec::from_hook(kind, hook, tick, &tail, target),
        _ => {
            let mut rec = Rec::new(kind, message, tick, tail, target);
            rec.panic = hook;
            rec
        }
    };
    write(&target.root, &rec.render());
}

/// The record under construction; `panic` is the hook record a non-panic fault carries.
struct Rec {
    kind: String,
    message: String,
    location: Option<Location>,
    thread: Option<String>,
    frames: Vec<Frame>,
    panic: Option<Hook>,
    tick: Option<u64>,
    breadcrumbs: String,
    app_version: String,
    build: u64,
}
impl Rec {
    fn new(kind: &str, message: String, tick: Option<u64>, tail: String, target: &Target) -> Self {
        Self {
            kind: kind.to_owned(),
            message,
            location: None,
            thread: None,
            frames: Vec::new(),
            panic: None,
            tick,
            breadcrumbs: tail,
            app_version: target.app_version.clone(),
            build: target.build,
        }
    }
    fn from_hook(kind: &str, hook: &Hook, tick: Option<u64>, tail: &str, target: &Target) -> Self {
        let mut rec = Self::new(kind, hook.message.clone(), tick, tail.to_owned(), target);
        rec.location = hook.location.clone();
        rec.thread = Some(hook.thread.clone());
        rec.frames = hook.frames.clone();
        rec
    }
    fn json(&self) -> Value {
        let mut value = json!({
            "format": FORMAT,
            "kind": self.kind,
            "message": self.message,
            "location": location_json(&self.location),
            "thread": self.thread,
            "frames": frames_json(&self.frames),
            "app_version": self.app_version,
            "build": self.build,
            "tick": self.tick,
            "breadcrumbs": self.breadcrumbs,
            "written_utc_ms": SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_millis() as u64),
        });
        // A2.3: the key is present only on a record that carries an unreported hook record.
        if let Some(hook) = &self.panic {
            value["panic"] = json!({
                "message": hook.message,
                "location": location_json(&hook.location),
                "thread": hook.thread,
                "frames": frames_json(&hook.frames),
            });
        }
        value
    }
    /// One line of JSON of at most 16 KiB: the breadcrumbs shrink first, then the messages,
    /// then the frames.
    fn render(mut self) -> String {
        loop {
            let mut text = self.json().to_string();
            // The bound counts the trailing newline.
            if text.len() < MAX_RECORD {
                text.push('\n');
                return text;
            }
            if !self.breadcrumbs.is_empty() {
                let keep = self.breadcrumbs.len() / 2;
                self.breadcrumbs = tail_str(&self.breadcrumbs, keep).to_owned();
            } else if self.message.len() > 16
                || self.panic.as_ref().is_some_and(|p| p.message.len() > 16)
            {
                self.message = truncate(&self.message, self.message.len() / 2);
                if let Some(hook) = &mut self.panic {
                    hook.message = truncate(&hook.message, hook.message.len() / 2);
                }
            } else if self.frames.pop().is_none()
                && !self
                    .panic
                    .as_mut()
                    .is_some_and(|p| p.frames.pop().is_some())
            {
                text.push('\n');
                return text;
            }
        }
    }
}
fn location_json(at: &Option<Location>) -> Value {
    at.as_ref().map_or(
        Value::Null,
        |l| json!({"file": l.file, "line": l.line, "column": l.column}),
    )
}
fn frames_json(frames: &[Frame]) -> Value {
    Value::Array(
        frames
            .iter()
            .map(|f| json!({"image": f.image, "offset": f.offset}))
            .collect(),
    )
}

/// At most `max` bytes of `text`, cut at a char boundary.
fn truncate(text: &str, max: usize) -> String {
    let mut end = max.min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}
/// At most the last `max` bytes of `text`, starting at a char boundary.
fn tail_str(text: &str, max: usize) -> &str {
    let mut start = text.len().saturating_sub(max);
    while !text.is_char_boundary(start) {
        start += 1;
    }
    &text[start..]
}
/// The last 4 KiB of the D2 ring, lossy UTF-8, starting at a line boundary.
fn breadcrumb_tail(ring: &[u8]) -> String {
    if ring.len() <= TAIL {
        return String::from_utf8_lossy(ring).into_owned();
    }
    let tail = &ring[ring.len() - TAIL..];
    let tail = match tail.iter().position(|b| *b == b'\n') {
        Some(newline) => &tail[newline + 1..],
        None => tail,
    };
    String::from_utf8_lossy(tail).into_owned()
}

fn write(root: &Path, text: &str) {
    if let Err(error) = write_with(root, text, |from, to| fs::rename(from, to)) {
        eprintln!("engine-mobile: last-fault.json not written: {error}");
    }
}
/// `create_dir_all`, a temp file, `sync_all`, then `rename` (`rename` is a parameter so a test can
/// fail it). A failure leaves the previous file and no temp file.
fn write_with(
    root: &Path,
    text: &str,
    rename: impl FnOnce(&Path, &Path) -> std::io::Result<()>,
) -> std::io::Result<()> {
    let dir = root.join("crash");
    fs::create_dir_all(&dir)?;
    let temp = dir.join("last-fault.json.tmp");
    let result = (|| {
        let mut file = fs::File::create(&temp)?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        rename(&temp, &dir.join("last-fault.json"))
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

#[cfg(unix)]
fn backtrace() -> Vec<Frame> {
    use std::ffi::{CStr, c_char, c_int, c_void};
    #[repr(C)]
    struct DlInfo {
        dli_fname: *const c_char,
        dli_fbase: *mut c_void,
        dli_sname: *const c_char,
        dli_saddr: *mut c_void,
    }
    unsafe extern "C" {
        fn _Unwind_Backtrace(
            trace: extern "C" fn(*mut c_void, *mut c_void) -> c_int,
            arg: *mut c_void,
        ) -> c_int;
        fn _Unwind_GetIP(context: *mut c_void) -> usize;
        fn dladdr(address: *const c_void, info: *mut DlInfo) -> c_int;
    }
    extern "C" fn step(context: *mut c_void, arg: *mut c_void) -> c_int {
        // SAFETY: `arg` is the `Vec` of `backtrace`; `context` is the unwinder's.
        let frames = unsafe { &mut *(arg as *mut Vec<Frame>) };
        let ip = unsafe { _Unwind_GetIP(context) };
        let mut info = DlInfo {
            dli_fname: std::ptr::null(),
            dli_fbase: std::ptr::null_mut(),
            dli_sname: std::ptr::null(),
            dli_saddr: std::ptr::null_mut(),
        };
        // SAFETY: `info` is a valid, writable `Dl_info`.
        if ip != 0
            && unsafe { dladdr(ip as *const c_void, &mut info) } != 0
            && !info.dli_fname.is_null()
        {
            // SAFETY: `dladdr` returns a NUL-terminated path.
            let path = unsafe { CStr::from_ptr(info.dli_fname) }.to_string_lossy();
            let image = path.rsplit('/').next().unwrap_or_default();
            if !image.is_empty() {
                frames.push(Frame {
                    image: image.to_owned(),
                    offset: format!("{:#x}", ip.wrapping_sub(info.dli_fbase as usize)),
                });
            }
        }
        // 5 = _URC_END_OF_STACK stops the walk; 0 = _URC_NO_REASON continues.
        if frames.len() >= MAX_FRAMES { 5 } else { 0 }
    }
    let mut frames = Vec::new();
    // SAFETY: `step` only reads the context during the call and `frames` outlives it.
    unsafe { _Unwind_Backtrace(step, &mut frames as *mut Vec<Frame> as *mut c_void) };
    frames
}
#[cfg(not(unix))]
fn backtrace() -> Vec<Frame> {
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The tests share the process-global state.
    static SERIAL: Mutex<()> = Mutex::new(());
    fn serial() -> MutexGuard<'static, ()> {
        SERIAL.lock().unwrap_or_else(|p| p.into_inner())
    }
    fn target(root: &Path) {
        lock().target = Some(Target {
            root: root.to_owned(),
            build: 7,
            app_version: "1.2.3".into(),
        });
    }
    fn read(root: &Path) -> Value {
        let text = fs::read_to_string(root.join("crash/last-fault.json")).unwrap();
        serde_json::from_str(&text).unwrap()
    }
    fn hook(message: &str) -> Hook {
        Hook {
            message: message.into(),
            location: Some(Location {
                file: "a/b.rs".into(),
                line: 3,
                column: 4,
            }),
            thread: "worker".into(),
            frames: vec![Frame {
                image: "libx.so".into(),
                offset: "0x10".into(),
            }],
        }
    }

    #[test]
    fn a_long_message_and_a_full_ring_stay_within_bounds() {
        let _serial = serial();
        let dir = tempfile::tempdir().unwrap();
        target(dir.path());
        lock().hook = None;
        let message = format!("{}é", "x".repeat(4 * 1024 - 1));
        let ring = "line é\n".repeat(64 * 1024 / 8);
        record("runtime_error", &message, Some(9), ring.as_bytes());
        let bytes = fs::read(dir.path().join("crash/last-fault.json")).unwrap();
        assert!(bytes.len() <= MAX_RECORD, "{}", bytes.len());
        let value: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(value["format"], FORMAT);
        assert!(value["message"].as_str().unwrap().len() <= MAX_MESSAGE);
        assert!(value["breadcrumbs"].as_str().unwrap().len() <= TAIL);
        assert!(value["breadcrumbs"].as_str().unwrap().starts_with("line"));
        assert_eq!(value["tick"], 9);
        assert!(value["location"].is_null() && value.get("panic").is_none());
    }

    /// Escaped control bytes (6 bytes each) plus 0-5 plain bytes walk the record across the
    /// 16 KiB boundary one byte at a time; the trailing newline counts toward the bound.
    #[test]
    fn records_at_the_boundary_count_the_newline() {
        let _serial = serial();
        let dir = tempfile::tempdir().unwrap();
        target(dir.path());
        let ring = [1u8; TAIL];
        let target = Target {
            root: dir.path().to_owned(),
            build: 7,
            app_version: "1.2.3".into(),
        };
        let mut at_bound = None;
        for pad in 0..6 {
            for controls in 0..=MAX_MESSAGE - pad {
                let message = format!("{}{}", "x".repeat(pad), "\u{1}".repeat(controls));
                // What `record` writes, without the file system.
                let text = Rec::new(
                    "runtime_error",
                    truncate(&message, MAX_MESSAGE),
                    Some(9),
                    breadcrumb_tail(&ring),
                    &target,
                )
                .render();
                assert!(text.len() <= MAX_RECORD, "{pad} {controls}: {}", text.len());
                if text.len() == MAX_RECORD {
                    at_bound = Some(message);
                }
            }
        }
        let message = at_bound.expect("the sweep reaches the bound");
        lock().hook = None;
        record("runtime_error", &message, Some(9), &ring);
        let bytes = fs::read(dir.path().join("crash/last-fault.json")).unwrap();
        assert_eq!(bytes.len(), MAX_RECORD);
        assert!(bytes.ends_with(b"\n"));
        let value: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(value["message"], message.as_str());
    }

    #[test]
    fn a_failed_rename_keeps_the_previous_file_and_leaves_no_temp() {
        let dir = tempfile::tempdir().unwrap();
        write_with(dir.path(), "old\n", |from, to| fs::rename(from, to)).unwrap();
        let before = fs::read(dir.path().join("crash/last-fault.json")).unwrap();
        let error = write_with(dir.path(), "new\n", |_, _| {
            Err(std::io::Error::other("forced"))
        });
        assert!(error.is_err());
        assert_eq!(
            fs::read(dir.path().join("crash/last-fault.json")).unwrap(),
            before
        );
        assert!(!dir.path().join("crash/last-fault.json.tmp").exists());
    }

    #[test]
    fn a_hook_record_rides_on_the_next_non_panic_fault_once() {
        let _serial = serial();
        let dir = tempfile::tempdir().unwrap();
        target(dir.path());
        lock().hook = Some(hook("callback exploded"));
        record("runtime_error", "step failed", Some(5), b"a\nb\n");
        let first = read(dir.path());
        assert_eq!(first["kind"], "runtime_error");
        assert!(first["location"].is_null());
        assert_eq!(first["frames"], json!([]));
        assert_eq!(first["panic"]["message"], "callback exploded");
        assert_eq!(first["panic"]["location"]["file"], "a/b.rs");
        assert_eq!(first["panic"]["thread"], "worker");
        assert_eq!(first["panic"]["frames"][0]["image"], "libx.so");
        record("runtime_error", "again", Some(6), b"");
        assert!(read(dir.path()).get("panic").is_none());
    }

    #[test]
    fn a_panic_fault_amends_the_hook_record() {
        let _serial = serial();
        let dir = tempfile::tempdir().unwrap();
        target(dir.path());
        lock().hook = Some(hook("boom"));
        record("panic", "panic: boom", Some(11), b"crumb\n");
        let value = read(dir.path());
        assert_eq!(value["kind"], "panic");
        assert_eq!(value["message"], "boom");
        assert_eq!(value["location"]["line"], 3);
        assert_eq!(value["tick"], 11);
        assert_eq!(value["breadcrumbs"], "crumb\n");
        assert!(value.get("panic").is_none());
    }
}
