//! Fixed-tick headless native captures. Never constructs a Tao window/event loop.
use super::{Options, PlayerRuntime, resources};
use crate::{Result, VerifiedPackage, native_ui::NativeUi};
use engine_core::InputState;
use engine_render::{MAX_CAPTURE_PIXELS, MAX_CAPTURE_SIDE, SceneRenderer};
use engine_runtime::presentation::PresentationHistory;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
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
    },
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
            } => {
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
                    || observe_entities.iter().any(|id| {
                        uuid::Uuid::parse_str(id).map_or(true, |parsed| parsed.to_string() != *id)
                    })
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
    if engine_features::needs_chunk_pages(runtime.engine().world())? {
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
    let mut renderer = pollster::block_on(SceneRenderer::create_native_offscreen(size))?;
    renderer.set_grid(false);
    renderer.set_gizmos(false);
    let mut ui = NativeUi::default();
    let mut history = PresentationHistory::default();
    history.set_enabled(true, runtime.engine());
    let mut receipts = vec![];
    for operation in script {
        match operation {
            Operation::Step { input } => {
                runtime.step(input)?;
                admitted(&runtime)?;
                history.observe(runtime.engine());
            }
            Operation::Capture {
                output,
                width,
                height,
                camera,
                alpha,
                observe_entities,
            } => {
                admitted(&runtime)?;
                let requested_alpha = alpha;
                let alpha = alpha as f32;
                let before_hash = engine_core::canonical_hash(&runtime.observation()?)?;
                let engine = runtime.engine();
                let tick = engine.tick();
                // Every capture admits the complete current declared asset set;
                // a fixed tick may spawn a new visual owner or replace a source.
                let images = resources::admit_offscreen(&package, &mut renderer, engine)?;
                renderer.resize(width, height)?;
                renderer.set_logical_size([width as f32, height as f32])?;
                let sample = history.sample(engine, alpha, true)?;
                let entities = sample.entities;
                renderer.frame_scene(&entities, history.camera(engine, alpha)?);
                if let Some(camera) = camera {
                    renderer
                        .set_camera(&serde_json::to_string(&camera).map_err(|e| e.to_string())?)?;
                }
                let projections = super::window::world_ui_projections(
                    &renderer,
                    engine,
                    sample.matrices.as_ref(),
                )?;
                let frame = ui.render_with_projected_images(
                    engine.world(),
                    width,
                    height,
                    &images,
                    &projections,
                )?;
                let observations: Vec<_> = observe_entities
                    .iter()
                    .map(|id| {
                        let visual =
                            entities
                                .iter()
                                .find(|entity| entity.id == *id)
                                .map(|entity| {
                                    json!({
                                        "translation":entity.translation,
                                        "rotation":entity.rotation,
                                        "scale":entity.scale,
                                        "world_matrix":entity.world_matrix,
                                    })
                                });
                        let element = frame.layout.elements.get(id).map(|element| {
                            json!({
                                "rect":element.rect,
                                "visible":element.visible,
                                "progress":element.progress,
                            })
                        });
                        json!({"id":id,"visual":visual,"ui":element})
                    })
                    .collect();
                renderer.set_ui_overlay(width, height, &frame.rgba)?;
                renderer.set_presentation_time(
                    (tick % 60_000_000) as f32 / engine_core::TICK_HZ as f32,
                )?;
                pollster::block_on(renderer.prepare_scene_render_pipeline(&entities)?)?;
                renderer.draw_entities_with_trails(
                    &entities,
                    &engine_features::extract_particles(engine.world())?,
                    &engine_features::extract_trails(engine.world())?,
                )?;
                let capture = renderer.capture_rgba()?;
                if before_hash != engine_core::canonical_hash(&runtime.observation()?)? {
                    return Err("Offscreen capture changed complete simulation state".into());
                }
                OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&output)
                    .map_err(|e| e.to_string())?
                    .write_all(&capture.png_bytes()?)
                    .map_err(|e| e.to_string())?;
                let camera = serde_json::from_str::<Value>(&renderer.camera_json())
                    .map_err(|e| e.to_string())?;
                receipts.push(json!({"output":output,"width":width,"height":height,"tick":tick,"alpha":alpha,"requested_alpha":requested_alpha,"camera":camera,"pixel_sha256":capture.pixel_sha256(),"state_sha256":before_hash,"unchanged_state":true,"observations":observations,"ui":"shared_native_ui","window_created":false,"surface_created":false}));
            }
        }
    }
    let report = json!({"passed":true,"mode":"native_offscreen","window_created":false,"surface_created":false,"captures":receipts,"final_state":runtime.observation()?,"renderer":serde_json::from_str::<Value>(&renderer.capabilities_json()).map_err(|e|e.to_string())?});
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
