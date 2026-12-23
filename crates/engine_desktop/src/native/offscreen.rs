//! Fixed-tick headless native captures. Never constructs a Tao window/event loop.
use super::{
    DesktopHostStats, DesktopProgress, HostRequestSink, Options, PlayerRuntime,
    count_events_at_tick, dispatch_desktop_host_requests,
};
use crate::{
    Result, SaveStore, VerifiedPackage,
    native_capture::{CaptureAsset, CaptureAssetProvider, CaptureRequest, NativeCapture},
};
use engine_core::InputState;
use engine_render::{MAX_CAPTURE_PIXELS, MAX_CAPTURE_SIDE};
use engine_runtime::presentation::PresentationHistory;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeSet, HashMap},
    fs::{self, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
};

fn one() -> f64 {
    1.
}
#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Operation {
    Step {
        #[serde(default)]
        input: InputState,
    },
    Capture {
        output: PathBuf,
        width: u32,
        height: u32,
        #[serde(default)]
        camera: Option<Value>,
        #[serde(default = "one")]
        alpha: f64,
        #[serde(default)]
        observe_entities: Vec<String>,
        /// Device scale for the UI (1 = today's pixels); the UI lays out in `size / ui_scale` points.
        #[serde(default = "one_f32")]
        ui_scale: f32,
    },
}
fn one_f32() -> f32 {
    1.
}
fn fresh_output(path: &Path) -> Result<PathBuf> {
    let name = path
        .file_name()
        .ok_or("Capture output requires a file name")?;
    if path.as_os_str().len() > 4096 {
        return Err("Capture output path exceeds 4,096 bytes".into());
    }
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let output = parent.canonicalize().map_err(|e| e.to_string())?.join(name);
    if fs::symlink_metadata(&output).is_ok() {
        return Err(format!(
            "Capture output already exists: {}",
            output.display()
        ));
    }
    Ok(output)
}
fn output_key(path: &Path) -> String {
    let key = path.to_string_lossy().into_owned();
    if cfg!(any(target_os = "windows", target_os = "macos")) {
        key.to_lowercase()
    } else {
        key
    }
}
fn parse_script(bytes: &[u8]) -> Result<Vec<Operation>> {
    let value = engine_model::parse_unique_json(
        std::str::from_utf8(bytes).map_err(|e| e.to_string())?,
        1024 * 1024,
    )?;
    let mut script: Vec<Operation> = serde_json::from_value(value).map_err(|e| e.to_string())?;
    if script.is_empty() || script.len() > 4096 {
        return Err("Offscreen script requires 1..4096 operations".into());
    }
    let mut outputs = BTreeSet::new();
    for operation in &mut script {
        match operation {
            Operation::Step { input } => input.validate()?,
            Operation::Capture {
                output,
                width,
                height,
                camera,
                alpha,
                observe_entities,
                ui_scale,
            } => {
                if !(0.5..=8.).contains(ui_scale) {
                    return Err("Capture UI scale requires 0.5..8".into());
                }
                if *width == 0
                    || *height == 0
                    || *width > MAX_CAPTURE_SIDE
                    || *height > MAX_CAPTURE_SIDE
                    || u64::from(*width) * u64::from(*height) > MAX_CAPTURE_PIXELS
                {
                    return Err("Offscreen capture dimensions require 1..2048 per side and at most 4,194,304 pixels".into());
                }
                if !alpha.is_finite() || !(0. ..=1.).contains(alpha) {
                    return Err("Capture alpha requires a finite number in 0..1".into());
                }
                if observe_entities.len() > 16
                    || observe_entities
                        .iter()
                        .any(|id| !engine_model::is_canonical_uuid(id))
                {
                    return Err(
                        "Capture observations allow at most 16 canonical entity UUIDs".into(),
                    );
                }
                if let Some(camera) = camera {
                    let validated = engine_model::RenderPipeline::parse_value(
                        json!({"views":[{"id":"capture","size":[16,16],"camera":camera,"rect":[0,0,1,1]}]}),
                    )?;
                    // Preserve the authored camera defaults accepted during preflight
                    // when passing the complete camera to the device renderer.
                    *camera = serde_json::to_value(&validated.views[0].camera)
                        .map_err(|error| error.to_string())?;
                }
                *output = fresh_output(output)?;
                if !outputs.insert(output_key(output)) {
                    return Err("Offscreen capture output paths must be distinct".into());
                }
            }
        }
    }
    if outputs.is_empty() || outputs.len() > 64 {
        return Err("Offscreen script requires 1..64 captures".into());
    }
    Ok(script)
}
fn admitted(runtime: &PlayerRuntime) -> Result<()> {
    let world = runtime.engine().world();
    if (world.has_component_type::<engine_features::terrain::stream::TerrainStream>()
        || world.has_component_type::<engine_features::ChunkedLevelMap>())
        && engine_features::needs_chunk_pages(world)?
    {
        return Err("Offscreen capture requires admitted terrain/tile pages; page loading is not supported by this script host".into());
    }
    if matches!(runtime, PlayerRuntime::World(world) if world.status().pending.is_some()) {
        return Err("Offscreen capture cannot activate a pending world transition".into());
    }
    Ok(())
}
pub(super) fn run(
    package: VerifiedPackage,
    mut runtime: PlayerRuntime,
    mut progress: DesktopProgress,
    options: Options,
) -> Result<()> {
    let path = options
        .script
        .as_ref()
        .ok_or("--offscreen requires --script")?;
    let report_path = fresh_output(
        options
            .report
            .as_ref()
            .ok_or("--offscreen requires --report")?,
    )?;
    let mut source = vec![];
    fs::File::open(path)
        .map_err(|e| e.to_string())?
        .take(1024 * 1024 + 1)
        .read_to_end(&mut source)
        .map_err(|e| e.to_string())?;
    let script = parse_script(&source)?;
    let report_key = output_key(&report_path);
    if script.iter().any(|operation| {
        matches!(operation,
            Operation::Capture { output, .. } if output_key(output) == report_key
        )
    }) {
        return Err("Offscreen report and PNG outputs must be distinct".into());
    }
    admitted(&runtime)?;
    let size = script
        .iter()
        .find_map(|op| match op {
            Operation::Capture { width, height, .. } => Some([*width, *height]),
            _ => None,
        })
        .unwrap();
    let store = options
        .data_dir
        .as_deref()
        .map(|dir| SaveStore::open(dir, &package.config.app_id))
        .transpose()?;
    let mut host_requests = DesktopHostStats::default();
    let mut capture = NativeCapture::new(size)?;
    let assets = PackageAssets::new(&package)?;
    let mut history = PresentationHistory::default();
    history.set_enabled(true, runtime.engine());
    let mut receipts = vec![];
    for operation in script {
        match operation {
            Operation::Step { input } => {
                let tick_before = runtime.engine().tick();
                let pre_tick_events = count_events_at_tick(&runtime, tick_before);
                runtime.step(input)?;
                admitted(&runtime)?;
                if let Some(store) = &store {
                    dispatch_desktop_host_requests(
                        &mut runtime,
                        tick_before,
                        pre_tick_events,
                        HostRequestSink {
                            store,
                            app_id: &package.config.app_id,
                            stats: &mut host_requests,
                            progress: &mut progress,
                            fail_fast: true,
                        },
                    )?;
                }
                history.observe(runtime.engine());
            }
            Operation::Capture {
                output,
                width,
                height,
                camera,
                alpha,
                observe_entities,
                ui_scale,
            } => {
                admitted(&runtime)?;
                let before_hash = engine_core::canonical_hash(&runtime.observation()?)?;
                let result = capture.capture_with_history(
                    runtime.engine(),
                    &assets,
                    &CaptureRequest {
                        size: [width, height],
                        alpha,
                        camera,
                        observe_entities,
                        ui_scale,
                    },
                    &history,
                )?;
                if before_hash != engine_core::canonical_hash(&runtime.observation()?)? {
                    return Err("Offscreen capture changed complete simulation state".into());
                }
                OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&output)
                    .map_err(|e| e.to_string())?
                    .write_all(&result.frame.png_bytes()?)
                    .map_err(|e| e.to_string())?;
                let mut receipt = result.receipt;
                receipt["output"] = json!(output);
                receipt["state_sha256"] = json!(before_hash);
                receipt["unchanged_state"] = json!(true);
                receipts.push(receipt);
            }
        }
    }
    if let Some(store) = &store {
        let outcome = progress.finish(&runtime, store, false);
        HostRequestSink {
            store,
            app_id: &package.config.app_id,
            stats: &mut host_requests,
            progress: &mut progress,
            fail_fast: true,
        }
        .settle(outcome)?;
    }
    let report = json!({"passed":true,"mode":"native_offscreen","window_created":false,"surface_created":false,"captures":receipts,"host_requests":host_requests,"progress":progress.report(),"final_state":runtime.observation()?,"renderer":capture.capabilities()?});
    let bytes = serde_json::to_vec_pretty(&report).map_err(|e| e.to_string())?;
    if bytes.len() > 32 * 1024 * 1024 {
        return Err("Offscreen report exceeds 32 MiB".into());
    }
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(report_path)
        .map_err(|e| e.to_string())?
        .write_all(&bytes)
        .map_err(|e| e.to_string())?;
    Ok(())
}
/// The package and live project provide the same immutable render inputs; package
/// verification remains the host's responsibility before constructing this adapter.
struct PackageAssets<'a> {
    package: &'a VerifiedPackage,
    entries: Vec<PackageAsset>,
    index: HashMap<String, usize>,
}
#[derive(Deserialize)]
struct PackageAsset {
    asset_id: String,
    kind: String,
    path: String,
    bytes: u64,
}
impl<'a> PackageAssets<'a> {
    fn new(package: &'a VerifiedPackage) -> Result<Self> {
        let entries: Vec<PackageAsset> = serde_json::from_slice(package.file("assets.index.json")?)
            .map_err(|e| e.to_string())?;
        let mut index = HashMap::with_capacity(entries.len());
        for (i, asset) in entries.iter().enumerate() {
            index.entry(asset.asset_id.clone()).or_insert(i);
        }
        Ok(Self {
            package,
            entries,
            index,
        })
    }
}
impl CaptureAssetProvider for PackageAssets<'_> {
    fn assets(&self) -> Result<Vec<CaptureAsset>> {
        Ok(self
            .entries
            .iter()
            .map(|asset| CaptureAsset {
                asset_id: asset.asset_id.clone(),
                kind: asset.kind.clone(),
                bytes: asset.bytes,
            })
            .collect())
    }
    fn read(&self, id: &str) -> Result<Vec<u8>> {
        let &idx = self.index.get(id).ok_or("Unknown capture asset")?;
        self.package
            .read_payload(&self.entries[idx].path)
            .map(|bytes| bytes.to_vec())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn invalid_capture_requests_fail_before_any_gpu_or_window() {
        for source in [
            json!([]),
            json!([{"op":"capture","output":"x.png","width":0,"height":10}]),
            json!([{"op":"capture","output":"x.png","width":2049,"height":10}]),
            json!([{"op":"step"}]),
            json!([{"op":"capture","output":"x.png","width":1,"height":1,"alpha":1.000000001}]),
            json!([{"op":"capture","output":"x.png","width":1,"height":1,"unknown":true}]),
        ] {
            assert!(parse_script(&serde_json::to_vec(&source).unwrap()).is_err());
        }
        let dir = tempfile::tempdir().unwrap();
        let output = dir.path().join("new.png");
        let capture = json!({"op":"capture","output":output,"width":65,"height":37});
        assert!(parse_script(&serde_json::to_vec(&json!([capture.clone()])).unwrap()).is_ok());
        let partial_camera = json!([{"op":"capture","output":output,"width":1,"height":1,"camera":{"projection":"orthographic"}}]);
        let parsed = parse_script(&serde_json::to_vec(&partial_camera).unwrap()).unwrap();
        let Operation::Capture {
            camera: Some(camera),
            ..
        } = &parsed[0]
        else {
            panic!("expected a capture camera");
        };
        assert!(camera["fov_y"].as_f64().unwrap() > 0.);
        assert!(camera["near"].as_f64().unwrap() > 0.);
        assert!(camera["far"].as_f64().unwrap() > 0.);
        assert!(
            parse_script(&serde_json::to_vec(&json!([capture.clone(), capture.clone()])).unwrap())
                .is_err()
        );
        fs::write(&output, b"existing").unwrap();
        assert!(parse_script(&serde_json::to_vec(&json!([capture])).unwrap()).is_err());
        assert_eq!(fs::read(output).unwrap(), b"existing");
    }
}
