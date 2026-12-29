//! Diagnostics (D1-D5): the development report `mobile-report.json` with today's keys and cadence,
//! the release breadcrumb ring (D2) and the lab hooks of `lab.rs` (D3-D5).
use super::lab::Lab;
use crate::Result;
use engine_core::InputState;
use serde_json::{Value, json};
use std::{collections::VecDeque, fs, path::PathBuf};

/// D2: the last 64 KiB of breadcrumb text: lifecycle, loss and fault lines in every build.
pub(crate) struct Breadcrumbs {
    ring: VecDeque<u8>,
}
impl Breadcrumbs {
    const CAPACITY: usize = 64 * 1024;
    fn new() -> Self {
        Self {
            ring: VecDeque::new(),
        }
    }
    pub fn push(&mut self, text: &str) {
        for byte in text.bytes().chain(std::iter::once(b'\n')) {
            if self.ring.len() == Self::CAPACITY {
                self.ring.pop_front();
            }
            self.ring.push_back(byte);
        }
    }
    pub fn snapshot(&self) -> Vec<u8> {
        self.ring.iter().copied().collect()
    }
}

/// What a report reads from the host that `Diagnostics` does not own.
pub(crate) struct ReportView<'a> {
    pub runtime: &'a crate::native::PlayerRuntime,
    pub renderer: Option<&'a engine_render::SceneRenderer>,
    pub audio: Option<&'a crate::native_audio::NativeAudio>,
    /// `{logical, scale, content_rect}` while devices exist.
    pub viewport: Option<Value>,
    pub focused: bool,
    pub effective: &'static str,
    pub host_state: u32,
    pub ui: Value,
    pub saves: Value,
    pub platform: Value,
    pub device_loss: Value,
    /// F5: `presentation_faults`, `presentation_faults_dropped` and, with a lab injection,
    /// `presentation_fault_injection`.
    pub presentation: Value,
    /// `FramePacer::report`.
    pub pacing: Value,
}

/// The bound of `mobile-report.json`.
const MAX_REPORT_BYTES: usize = 32 * 1024 * 1024;
/// Input frames kept in the report's tape.
const MAX_INPUT_FRAMES: usize = 4096;
const MAX_TRACE_BYTES: usize = 2 * 1024 * 1024;

pub(crate) struct Diagnostics {
    /// D3-D5: inactive without a request.
    pub lab: Lab,
    pub breadcrumbs: Breadcrumbs,
    root: PathBuf,
    runtime_name: &'static str,
    /// D1: `EH_FLAG_DEV_DIAGNOSTICS`. Without it no report is written and no input tape is kept.
    dev: bool,
    pub frames: u64,
    pub touches: u64,
    pub resumes: u64,
    /// GPU devices created by this handle.
    pub renderer_creations: u64,
    action_samples: u64,
    loaded: bool,
    restored_checkpoint_hash: Option<String>,
    initial_checkpoint: engine_core::Checkpoint,
    input_frames: Vec<InputState>,
    trace_bytes: usize,
    trace_truncated: bool,
    pub failure: Option<String>,
}
impl Diagnostics {
    pub fn new(
        lab: Lab,
        root: PathBuf,
        runtime_name: &'static str,
        dev: bool,
        loaded: bool,
        restored_checkpoint_hash: Option<String>,
        initial_checkpoint: engine_core::Checkpoint,
    ) -> Self {
        Self {
            lab,
            breadcrumbs: Breadcrumbs::new(),
            root,
            runtime_name,
            dev,
            frames: 0,
            touches: 0,
            resumes: 0,
            renderer_creations: 0,
            action_samples: 0,
            loaded,
            restored_checkpoint_hash,
            initial_checkpoint,
            input_frames: Vec::new(),
            trace_bytes: 0,
            trace_truncated: false,
            failure: None,
        }
    }

    /// F4 START_NEW: a fresh game replaces the failed restore.
    pub fn restart(&mut self, initial_checkpoint: engine_core::Checkpoint) {
        self.loaded = false;
        self.restored_checkpoint_hash = None;
        self.initial_checkpoint = initial_checkpoint;
        self.input_frames.clear();
        self.trace_bytes = 0;
        self.trace_truncated = false;
        self.failure = None;
    }

    /// D1: whether the development report is wanted at all.
    pub fn dev(&self) -> bool {
        self.dev
    }

    /// Count the sampled input and extend the bounded input tape (H7.4). `trace_inputs` is the
    /// lab's per-tick trace condition. Without development diagnostics nothing is collected.
    pub fn record_input(&mut self, input: &InputState) -> Result<()> {
        if input.actions.values().any(|value| *value != 0.) {
            self.action_samples += 1;
        }
        if !self.dev || !cfg!(feature = "lab") {
            return Ok(());
        }
        let bytes = serde_json::to_vec(input).map_err(|e| e.to_string())?.len();
        if !self.trace_truncated
            && self.input_frames.len() < MAX_INPUT_FRAMES
            && self.trace_bytes + bytes <= MAX_TRACE_BYTES
            && self.lab.trace_inputs()
        {
            self.trace_bytes += bytes;
            self.input_frames.push(input.clone());
        } else {
            self.trace_truncated = true;
        }
        Ok(())
    }

    /// D1: a bounded replaceable diagnostic, not game authority. Saves remain in `SaveStore`, with
    /// their original factory/catalog validation on restore.
    pub fn report(&self, view: ReportView<'_>) -> Value {
        let mut report = json!({"runtime":self.runtime_name,"paused":view.runtime.paused(),"error":self.failure,
            "frames":self.frames,"presented_frames":view.renderer.map(|r|r.frame_count()),
            "touch_events":self.touches,"resumes":self.resumes,
            "renderer_creations":self.renderer_creations,
            "loaded_save":self.loaded,"restored_checkpoint_hash":self.restored_checkpoint_hash,
            "checkpoint_hash":view.runtime.engine().checkpoint().and_then(|value|engine_core::canonical_hash(&value)).ok(),
            "action_samples":self.action_samples,"focused":view.focused,
            "viewport":view.viewport,
            "renderer":view.renderer.and_then(|r|serde_json::from_str::<Value>(&r.capabilities_json()).ok()),
            "audio":view.audio.map(|a|a.stats()),"tick":view.runtime.engine().tick(),
            "initial_checkpoint":self.initial_checkpoint,"input_frames":self.input_frames,
            "trace_truncated":self.trace_truncated,"state":view.runtime.observation().ok(),
            "effective_state":view.effective,"host_state":view.host_state,"abi":1,
            "ui":view.ui,"pacing":view.pacing,"saves":view.saves,"platform":view.platform,"device_loss":view.device_loss});
        if let (Some(keys), Some(target)) = (view.presentation.as_object(), report.as_object_mut())
        {
            target.extend(keys.clone());
        }
        report
    }

    /// Write `report` to the path the lab arms for it, else `mobile-report.json` in the data root.
    pub fn write(&self, report: &Value) {
        if !self.dev || !cfg!(feature = "lab") {
            return;
        }
        match serde_json::to_vec(report) {
            Ok(bytes) if bytes.len() <= MAX_REPORT_BYTES => {
                if let Err(error) = fs::write(self.lab.full_report_path(&self.root), bytes) {
                    eprintln!("engine-mobile report: {error}");
                }
            }
            _ => eprintln!("engine-mobile report exceeds bound"),
        }
    }
}

/// A failure before a `Host` exists (or a refused launch): `{"error": ...}` at the data root,
/// as the winit entry always wrote it.
pub(crate) fn write_error_report(root: &std::path::Path, error: &str) {
    if !cfg!(feature = "lab") {
        return;
    }
    let _ = fs::create_dir_all(root);
    let _ = fs::write(
        root.join("mobile-report.json"),
        json!({"error": error}).to_string(),
    );
}
