//! Structured visual inspection backing `kiln see` and MCP `kiln_see` (`engine_see`).
//!
//! Steps a scene deterministically to tick `N`, projects all active 2D/3D entities
//! and resolved UI layout elements through the active camera, detects HUD/entity
//! overlaps, emits high-signal visual warnings, and—when `native-capture` is
//! compiled and a hardware or software `wgpu` adapter is available—renders an RGBA
//! frame to compute pixel-level `image_health` (luminance, contrast, edge density,
//! 4x4 spatial luminance grid) and optionally save a PNG.
//!
//! Always succeeds with a complete structured screen report (`render_status: "analytical_only"`,
//! `adapter_kind: "analytical_only"`) even on 100% GPU-less / ICD-less containers.

use crate::CliError;
use crate::project::Project;
use crate::store::SceneStore;
use clap::Args;
use engine_core::{Engine, RenderEntity};
use engine_desktop::screen_report::{
    CameraSpec, ImageHealth, UiElementInput, WorldEntityInput, build_screen_report,
};
use engine_features::{FollowCamera, FollowCameraProjection, UiLayoutDevice, UiLayoutRequest};
use engine_model::Scene;
use engine_runtime::Simulation;
use engine_runtime::presentation::PresentationHistory;
use glam::{Mat4, Quat, Vec3};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

const MAX_SEE_TICKS: u32 = 100_000;
const MAX_SEE_SIDE: u32 = 2048;
const MAX_SEE_PIXELS: u64 = 4_194_304;

fn default_width() -> u32 {
    800
}
fn default_height() -> u32 {
    450
}
fn default_seed() -> u64 {
    1
}

#[derive(Clone, Debug, Args)]
pub struct SeeArgs {
    /// Project directory containing `engine.toml` or scene files (defaults to `.`).
    #[arg(long, default_value = ".")]
    pub project: PathBuf,
    /// Project-relative scene path (defaults to `engine.toml`'s `entry_scene`).
    #[arg(long)]
    pub scene: Option<String>,
    /// Deterministic simulation tick to step to before capturing (default: 0).
    #[arg(long, default_value_t = 0)]
    pub tick: u32,
    /// Deterministic RNG seed (default: 1).
    #[arg(long, default_value_t = 1)]
    pub seed: u64,
    /// Viewport width in pixels (1..=2048, default: 800).
    #[arg(long, default_value_t = 800)]
    pub width: u32,
    /// Viewport height in pixels (1..=2048, default: 450).
    #[arg(long, default_value_t = 450)]
    pub height: u32,
    /// Optional output path to write the rendered PNG when GPU/software rendering is available.
    #[arg(long)]
    pub out: Option<PathBuf>,
    /// Force software wgpu adapter (`force_fallback_adapter: true`) instead of hardware GPU.
    #[arg(long)]
    pub software: bool,
    /// Optional JSON camera override (`{"projection":"perspective","target":[0,0,0],...}`).
    #[arg(long)]
    pub camera: Option<String>,
    /// Emit single-line compact JSON output.
    #[arg(long)]
    pub compact: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SeeRequest {
    /// Project-relative scene path (defaults to `engine.toml`'s `entry_scene`).
    #[serde(default)]
    pub scene: Option<String>,
    /// Deterministic simulation tick to step to before capturing (default: 0).
    #[serde(default)]
    pub tick: u32,
    /// Deterministic RNG seed (default: 1).
    #[serde(default = "default_seed")]
    pub seed: u64,
    /// Viewport width in pixels (1..=2048, default: 800).
    #[serde(default = "default_width")]
    pub width: u32,
    /// Viewport height in pixels (1..=2048, default: 450).
    #[serde(default = "default_height")]
    pub height: u32,
    /// Optional PNG output path.
    #[serde(default)]
    pub out: Option<String>,
    /// Force software wgpu adapter (`force_fallback_adapter: true`).
    #[serde(default)]
    pub software: bool,
    /// Optional JSON camera override.
    #[serde(default)]
    pub camera: Option<Value>,
}

impl Default for SeeRequest {
    fn default() -> Self {
        Self {
            scene: None,
            tick: 0,
            seed: default_seed(),
            width: default_width(),
            height: default_height(),
            out: None,
            software: false,
            camera: None,
        }
    }
}

pub fn parse_camera_arg(raw: Option<&str>) -> Result<Option<Value>, CliError> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    let parsed: Value = serde_json::from_str(raw).map_err(|err| {
        CliError::new(
            "invalid_see_options",
            format!("--camera must be valid JSON: {err}"),
            json!({ "camera": raw }),
        )
    })?;
    Ok(Some(parsed))
}

fn validate_request(req: &SeeRequest) -> Result<Option<CameraSpec>, CliError> {
    if req.tick > MAX_SEE_TICKS {
        return Err(CliError::new(
            "invalid_see_options",
            format!("tick must be at most {MAX_SEE_TICKS}"),
            json!({ "tick": req.tick }),
        ));
    }
    if req.width == 0
        || req.width > MAX_SEE_SIDE
        || req.height == 0
        || req.height > MAX_SEE_SIDE
        || u64::from(req.width) * u64::from(req.height) > MAX_SEE_PIXELS
    {
        return Err(CliError::new(
            "invalid_see_options",
            format!(
                "Viewport dimensions must be 1..={MAX_SEE_SIDE} per side and at most {MAX_SEE_PIXELS} pixels"
            ),
            json!({ "width": req.width, "height": req.height }),
        ));
    }
    let camera_override = match &req.camera {
        Some(value) => Some(CameraSpec::from_json(value).map_err(|msg| {
            CliError::new("invalid_see_options", msg, json!({ "camera": value }))
        })?),
        None => None,
    };
    Ok(camera_override)
}

fn resolve_scene_path(project_root: &Path, explicit: Option<&str>) -> Result<String, CliError> {
    if let Some(raw) = explicit {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(CliError::new(
                "invalid_see_options",
                "scene must be a non-empty project-relative path",
                json!({ "scene": raw }),
            ));
        }
        return Ok(trimmed.to_owned());
    }
    let manifest_path = project_root.join("engine.toml");
    if manifest_path.is_file() {
        let raw =
            fs::read_to_string(&manifest_path).map_err(|err| CliError::io(&manifest_path, err))?;
        if let Ok(parsed) = toml::from_str::<toml::Value>(&raw)
            && let Some(entry) = parsed.get("entry_scene").and_then(toml::Value::as_str)
            && !entry.trim().is_empty()
        {
            return Ok(entry.trim().to_owned());
        }
    }
    if project_root.join("scene.json").is_file() {
        return Ok("scene.json".to_owned());
    }
    Err(CliError::new(
        "missing_scene",
        "No --scene provided and no entry_scene found in engine.toml",
        json!({
            "hint": "Pass --scene <relative-scene-path> (for example --scene scenes/main.scene.json)."
        }),
    ))
}

impl Project {
    /// Step a scene to `request.tick`, analyze camera framing, entity visibility,
    /// UI layout overlaps, and—when a hardware or software wgpu adapter is available—
    /// render an RGBA frame for `image_health` and optional PNG output.
    pub fn see(&self, request: SeeRequest) -> Result<Value, CliError> {
        let camera_override = validate_request(&request)?;
        let scene_rel = resolve_scene_path(self.root(), request.scene.as_deref())?;

        // If a fresh compiled project worker is already present, dispatch to it so
        // custom Rust game crates and worker-compiled native-capture run seamlessly.
        // Never block on a cold Cargo build; fall back to zero-compile local execution.
        let mut dispatched_req = request.clone();
        dispatched_req.scene = Some(scene_rel.clone());
        if let Some(Ok(result)) = crate::toolchain::dispatch_read_only(
            self.root(),
            "see",
            serde_json::to_value(&dispatched_req).map_err(crate::serialization_error)?,
        ) {
            return Ok(result);
        }

        self.see_local(&scene_rel, &request, camera_override)
    }

    pub(crate) fn see_local(
        &self,
        scene_rel: &str,
        request: &SeeRequest,
        camera_override: Option<CameraSpec>,
    ) -> Result<Value, CliError> {
        let scene_path = self.scene_path(scene_rel)?;
        let _guard = self.observation_guard()?;
        let loaded = SceneStore::open_for_observation(&scene_path)?.read_source_scene()?;
        let document_revision = loaded.document_revision;
        let mut scene = loaded.model;
        self.hydrate_scene_rigs(&mut scene)?;

        let is_scripted = crate::scripted_runtime::is_scripted_project(self.root());
        let (mut simulation, simulation_mode, skipped_custom_components) =
            build_see_simulation(&scene, request.seed, is_scripted)?;

        let mut history = PresentationHistory::default();
        history.set_enabled(true, simulation.engine());
        for _ in 0..request.tick {
            simulation
                .step(Default::default())
                .map_err(crate::runtime_error)?;
            history.observe(simulation.engine());
        }

        let viewport = [request.width, request.height];
        let aspect = viewport[0] as f32 / viewport[1].max(1) as f32;
        let sample = history
            .sample(simulation.engine(), 1.0, true)
            .map_err(crate::runtime_error)?;
        let follow_camera = history
            .camera(simulation.engine(), 1.0)
            .map_err(crate::runtime_error)?;

        let render_outcome = attempt_render_frame(
            self,
            simulation.engine(),
            &history,
            request,
            &sample.entities,
        );

        // Prefer the exact camera JSON emitted by the GPU renderer when rendered,
        // else resolve analytically with identical rules.
        let camera = render_outcome
            .rendered_camera
            .clone()
            .or(camera_override)
            .unwrap_or_else(|| {
                resolve_analytical_camera(self, &sample.entities, follow_camera, viewport, aspect)
            });

        let follow_target_id = active_follow_target_id(simulation.engine());
        let world_inputs =
            collect_world_entities(self, &sample.entities, follow_target_id.as_deref());
        let ui_inputs = collect_ui_elements(
            simulation.engine(),
            &camera,
            viewport,
            sample.matrices.as_ref(),
        )?;

        let report = build_screen_report(
            viewport,
            camera,
            &world_inputs,
            &ui_inputs,
            render_outcome.image_health,
        );

        let mut response = json!({
            "scene": scene_rel,
            "document_revision": document_revision,
            "tick": simulation.engine().tick(),
            "seed": request.seed,
            "simulation_mode": simulation_mode,
            "adapter_kind": render_outcome.adapter_kind,
            "render_status": render_outcome.render_status,
            "viewport": report.viewport,
            "camera": report.camera,
            "entity_counts": report.entity_counts,
            "entities": report.entities,
            "ui_elements": report.ui_elements,
            "hud_overlaps": report.hud_overlaps,
            "entity_overlaps": report.entity_overlaps,
            "warnings": report.warnings,
            "summary": report.summary,
        });
        if let Some(health) = report.image_health {
            response["image_health"] =
                serde_json::to_value(health).map_err(crate::serialization_error)?;
        }
        if let Some(sha) = render_outcome.pixel_sha256 {
            response["pixel_sha256"] = json!(sha);
        }
        if let Some(out) = render_outcome.output_png {
            response["output_png"] = json!(out);
        }
        if let Some(note) = render_outcome.render_note {
            response["render_note"] = json!(note);
        }
        if !skipped_custom_components.is_empty() {
            response["skipped_custom_components"] = json!(skipped_custom_components);
        }
        Ok(response)
    }
}

struct RenderOutcome {
    adapter_kind: &'static str,
    render_status: &'static str,
    image_health: Option<ImageHealth>,
    pixel_sha256: Option<String>,
    output_png: Option<String>,
    render_note: Option<String>,
    rendered_camera: Option<CameraSpec>,
}

#[cfg(feature = "native-capture")]
fn attempt_render_frame(
    project: &Project,
    engine: &Engine,
    history: &PresentationHistory,
    request: &SeeRequest,
    _entities: &[RenderEntity],
) -> RenderOutcome {
    use engine_desktop::native_capture::{
        CaptureAsset, CaptureAssetProvider, CaptureRequest, NativeCapture,
    };
    use engine_desktop::screen_report::analyze_rgba_image_health;

    struct SeeAssetProvider {
        project: Project,
    }
    impl CaptureAssetProvider for SeeAssetProvider {
        fn assets(&self) -> engine_desktop::Result<Vec<CaptureAsset>> {
            let entries = self.project.assets().map_err(|e| e.message)?;
            entries
                .into_iter()
                .map(|entry| {
                    Ok(CaptureAsset {
                        asset_id: entry["asset_id"]
                            .as_str()
                            .ok_or("Missing asset_id")?
                            .to_owned(),
                        kind: entry["kind"].as_str().ok_or("Missing kind")?.to_owned(),
                        bytes: entry["bytes"].as_u64().ok_or("Missing bytes")?,
                    })
                })
                .collect()
        }
        fn read(&self, asset_id: &str) -> engine_desktop::Result<Vec<u8>> {
            self.project.asset_bytes(asset_id).map_err(|e| e.message)
        }
    }

    let size = [request.width, request.height];
    let mut capture = match NativeCapture::new_with_options(size, request.software) {
        Ok(capture) => capture,
        Err(err) => {
            let note = if request.software {
                format!(
                    "Requested --software fallback adapter, but no software GPU/ICD adapter is available on this host ({err}); fell back to analytical_only report."
                )
            } else {
                format!("No GPU or software adapter available: {err}")
            };
            return RenderOutcome {
                adapter_kind: "analytical_only",
                render_status: "analytical_only",
                image_health: None,
                pixel_sha256: None,
                output_png: None,
                render_note: Some(note),
                rendered_camera: None,
            };
        }
    };

    let capture_request = CaptureRequest {
        size,
        alpha: 1.0,
        camera: request.camera.clone(),
        observe_entities: vec![],
        ui_scale: 1.0,
    };
    let provider = SeeAssetProvider {
        project: project.clone(),
    };
    match capture.capture_with_history(engine, &provider, &capture_request, history) {
        Ok(captured) => {
            let adapter_kind = capture.adapter_kind();
            let health = analyze_rgba_image_health(
                &captured.frame.rgba,
                captured.frame.width,
                captured.frame.height,
            );
            let pixel_sha256 = Some(captured.frame.pixel_sha256());
            let rendered_camera = CameraSpec::from_json(&captured.receipt["camera"]).ok();
            let mut output_png = None;
            let mut render_note = None;
            if let Some(out_raw) = &request.out {
                let out_path = Path::new(out_raw);
                match captured.frame.png_bytes() {
                    Ok(png_bytes) => {
                        if let Some(parent) = out_path.parent()
                            && !parent.as_os_str().is_empty()
                            && let Err(err) = fs::create_dir_all(parent)
                        {
                            render_note = Some(format!(
                                "Rendered frame but could not create parent directory for {}: {err}",
                                out_path.display()
                            ));
                        }
                        if render_note.is_none() {
                            match fs::write(out_path, &png_bytes) {
                                Ok(()) => output_png = Some(out_path.display().to_string()),
                                Err(err) => {
                                    render_note = Some(format!(
                                        "Rendered frame but failed to write PNG {}: {err}",
                                        out_path.display()
                                    ));
                                }
                            }
                        }
                    }
                    Err(err) => {
                        render_note = Some(format!("PNG encoding failed: {err}"));
                    }
                }
            }
            RenderOutcome {
                adapter_kind,
                render_status: "rendered",
                image_health: Some(health),
                pixel_sha256,
                output_png,
                render_note,
                rendered_camera,
            }
        }
        Err(err) => RenderOutcome {
            adapter_kind: "analytical_only",
            render_status: "analytical_only",
            image_health: None,
            pixel_sha256: None,
            output_png: None,
            render_note: Some(format!(
                "Offscreen render fell back to analytical mode: {err}"
            )),
            rendered_camera: None,
        },
    }
}

#[cfg(not(feature = "native-capture"))]
fn attempt_render_frame(
    _project: &Project,
    _engine: &Engine,
    _history: &PresentationHistory,
    request: &SeeRequest,
    _entities: &[RenderEntity],
) -> RenderOutcome {
    let note = if request.out.is_some() {
        "Binary built without native-capture feature; analytical report generated without writing PNG. Rebuild engine_cli with --features native-capture to enable GPU/software rendering."
    } else {
        "Binary built without native-capture feature; analytical projection & UI overlap report generated without GPU rendering."
    };
    RenderOutcome {
        adapter_kind: "analytical_only",
        render_status: "analytical_only",
        image_health: None,
        pixel_sha256: None,
        output_png: None,
        render_note: Some(note.into()),
        rendered_camera: None,
    }
}

fn build_see_simulation(
    scene: &Scene,
    seed: u64,
    is_scripted: bool,
) -> Result<(Simulation, &'static str, Vec<String>), CliError> {
    if let Ok(sim) = Simulation::new(scene.clone(), seed) {
        let mode = if engine_runtime::has_application() {
            "project_runtime"
        } else if is_scripted {
            "scripted_runtime"
        } else {
            "builtin_runtime"
        };
        return Ok((sim, mode, Vec::new()));
    }

    // Zero-compile fallback: strip unregistered custom non-engine.* components on a
    // read-only in-memory copy so `kiln see` works instantly even on uncompiled projects.
    let registry = engine_runtime::application_registry().map_err(crate::runtime_error)?;
    let mut filtered = scene.clone();
    let mut skipped = BTreeSet::new();
    for entity in filtered.entities.values_mut() {
        entity.components.retain(|name, _| {
            if registry.contains(name) {
                true
            } else {
                skipped.insert(name.clone());
                false
            }
        });
    }
    if let Ok(sim) = Simulation::new(filtered.clone(), seed) {
        return Ok((sim, "source_preview", skipped.into_iter().collect()));
    }

    // Some uncompiled game projects declare `engine.input_map@1` / `engine.ui_control@1`
    // bindings for actions registered only by their Rust game crate. Strip those
    // non-visual binding components on the read-only preview copy so stepping succeeds.
    for entity in filtered.entities.values_mut() {
        for binding in [engine_features::INPUT_MAP, engine_features::UI_CONTROL] {
            if entity.components.remove(binding).is_some() {
                skipped.insert(binding.to_owned());
            }
        }
    }
    if let Ok(sim) = Simulation::new(filtered.clone(), seed) {
        return Ok((sim, "source_preview", skipped.into_iter().collect()));
    }

    let sim = Simulation::preview(filtered, seed).map_err(crate::runtime_error)?;
    Ok((sim, "source_preview_static", skipped.into_iter().collect()))
}

fn active_follow_target_id(engine: &Engine) -> Option<String> {
    let world = engine.world();
    if !world.has_component_type::<FollowCamera>() {
        return None;
    }
    world
        .iter::<FollowCamera>()
        .find(|(id, _)| world.is_entity_active(id))
        .map(|(_, cam)| cam.target.clone())
}

fn resolve_analytical_camera(
    project: &Project,
    entities: &[RenderEntity],
    follow_camera: Option<engine_features::FollowCameraView>,
    viewport: [u32; 2],
    aspect: f32,
) -> CameraSpec {
    if let Some(view) = follow_camera {
        return CameraSpec {
            projection: match view.projection {
                FollowCameraProjection::Perspective => "perspective".into(),
                FollowCameraProjection::Orthographic => "orthographic".into(),
            },
            target: view.target,
            yaw: view.yaw,
            pitch: view.pitch,
            distance: view.distance,
            ortho_height: view.ortho_height,
            fov_y: view.fov_y,
            near: view.near,
            far: view.far,
        };
    }
    if let Some(cam_entity) = entities.iter().find(|e| e.active && e.camera2d.is_some()) {
        let settings = cam_entity.camera2d.as_ref().unwrap();
        let mat = entity_mat4(cam_entity);
        let origin = mat.transform_point3(Vec3::ZERO);
        return CameraSpec::authored_2d(
            [
                origin.x + settings.offset[0],
                origin.y + settings.offset[1],
                origin.z,
            ],
            settings.height,
            settings.minimum_width,
            settings.viewport_insets,
            [viewport[0] as f32, viewport[1] as f32],
            aspect,
        );
    }

    let has_2d = entities
        .iter()
        .any(|e| e.active && (e.sprite.is_some() || e.tilemap.is_some()));
    let has_3d = entities.iter().any(|e| {
        e.active
            && (e.mesh_id.is_some()
                || e.procedural_mesh.is_some()
                || e.terrain.is_some()
                || ["box", "sphere", "capsule", "cylinder", "ring"].contains(&e.kind.as_str()))
    });
    let flat_2d = has_2d && !has_3d;

    let mut mesh_bounds_cache: BTreeMap<String, ([f32; 3], [f32; 3])> = BTreeMap::new();
    let mut min = Vec3::splat(f32::INFINITY);
    let mut max = Vec3::splat(f32::NEG_INFINITY);
    for entity in entities.iter().filter(|e| e.active) {
        if let Some((lo, hi)) = entity_local_bounds(project, entity, &mut mesh_bounds_cache) {
            let mat = entity_mat4(entity);
            for cx in [lo[0], hi[0]] {
                for cy in [lo[1], hi[1]] {
                    for cz in [lo[2], hi[2]] {
                        let p = mat.transform_point3(Vec3::new(cx, cy, cz));
                        min = min.min(p);
                        max = max.max(p);
                    }
                }
            }
        }
    }
    if !min.is_finite() {
        min = Vec3::splat(-1.0);
        max = Vec3::splat(1.0);
    }
    CameraSpec::frame_bounds(min.to_array(), max.to_array(), aspect, flat_2d)
}

fn collect_world_entities(
    project: &Project,
    entities: &[RenderEntity],
    follow_target_id: Option<&str>,
) -> Vec<WorldEntityInput> {
    let mut mesh_bounds_cache: BTreeMap<String, ([f32; 3], [f32; 3])> = BTreeMap::new();
    let mut out = Vec::new();
    for entity in entities.iter().filter(|e| e.active) {
        let Some((local_min, local_max)) =
            entity_local_bounds(project, entity, &mut mesh_bounds_cache)
        else {
            continue;
        };
        let label_lower = entity.label.to_ascii_lowercase();
        let role_lower = entity.role.to_ascii_lowercase();
        let is_focal = follow_target_id == Some(entity.id.as_str())
            || role_lower == "player"
            || label_lower.contains("player")
            || label_lower.contains("hero")
            || label_lower.contains("avatar")
            || label_lower.contains("character");
        let kind = if entity.mesh_id.is_some() {
            "mesh".to_owned()
        } else if entity.procedural_mesh.is_some() {
            "procedural_mesh".to_owned()
        } else if entity.terrain.is_some() {
            "terrain".to_owned()
        } else if entity.sprite.is_some() {
            "sprite".to_owned()
        } else if entity.tilemap.is_some() {
            "tilemap".to_owned()
        } else {
            entity.kind.clone()
        };
        let mat = entity_mat4(entity);
        out.push(WorldEntityInput {
            entity_id: entity.id.clone(),
            label: entity.label.clone(),
            kind,
            role: entity.role.clone(),
            is_focal,
            local_min,
            local_max,
            world_matrix: mat.to_cols_array_2d(),
        });
    }
    out
}

fn entity_local_bounds(
    project: &Project,
    entity: &RenderEntity,
    mesh_cache: &mut BTreeMap<String, ([f32; 3], [f32; 3])>,
) -> Option<([f32; 3], [f32; 3])> {
    if let Some(source) = &entity.procedural_mesh {
        source.validate().ok()?;
        return Some(source.bounds());
    }
    if let Some(terrain) = &entity.terrain {
        return Some(terrain.bounds());
    }
    if let Some(sprite) = &entity.sprite {
        let w = sprite.size[0];
        let h = sprite.size[1];
        let x0 = -sprite.anchor[0] * w;
        let y0 = -sprite.anchor[1] * h;
        return Some(([x0, y0, -0.01], [x0 + w, y0 + h, 0.01]));
    }
    if let Some(tilemap) = &entity.tilemap {
        let cols = tilemap.columns.max(1) as f32;
        let rows = tilemap
            .tiles
            .len()
            .div_ceil(tilemap.columns.max(1) as usize)
            .max(1) as f32;
        let w = cols * tilemap.tile_size[0];
        let h = rows * tilemap.tile_size[1];
        return Some(([0.0, -h, -0.01], [w, 0.0, 0.01]));
    }
    if let Some(mesh_id) = &entity.mesh_id {
        if let Some(bounds) = mesh_cache.get(mesh_id) {
            return Some(*bounds);
        }
        let bounds = project
            .asset_bytes(mesh_id)
            .ok()
            .and_then(|bytes| engine_assets::CharacterAsset::parse(&bytes).ok())
            .and_then(|asset| glb_local_bounds(&asset))
            .unwrap_or(([-0.5, -0.5, -0.5], [0.5, 0.5, 0.5]));
        mesh_cache.insert(mesh_id.clone(), bounds);
        return Some(bounds);
    }
    // Match exact vertex bounds generated by `engine_render::renderer_primitives`:
    // cube/sphere/cylinder occupy [-0.5, 0.5]^3; capsule has radius 0.25 and straight length 0.5
    // (total height 1.0); ring is a torus with major 0.35 and minor 0.15.
    match entity.kind.as_str() {
        "box" | "sphere" | "cylinder" => Some(([-0.5, -0.5, -0.5], [0.5, 0.5, 0.5])),
        "capsule" => Some(([-0.25, -0.5, -0.25], [0.25, 0.5, 0.25])),
        "ring" => Some(([-0.5, -0.15, -0.5], [0.5, 0.15, 0.5])),
        _ => None,
    }
}

fn glb_local_bounds(asset: &engine_assets::CharacterAsset) -> Option<([f32; 3], [f32; 3])> {
    let mut lo = [f32::INFINITY; 3];
    let mut hi = [f32::NEG_INFINITY; 3];
    let mut found = false;
    for prim in &asset.primitives {
        for v in &prim.vertices {
            found = true;
            for axis in 0..3 {
                lo[axis] = lo[axis].min(v.position[axis]);
                hi[axis] = hi[axis].max(v.position[axis]);
            }
        }
    }
    found.then_some((lo, hi))
}

fn entity_mat4(entity: &RenderEntity) -> Mat4 {
    if let Some(cols) = entity.world_matrix {
        Mat4::from_cols_array_2d(&cols)
    } else {
        let q = Quat::from_array(entity.rotation);
        let rot = if q.length_squared() > 1.0e-12 {
            q.normalize()
        } else {
            Quat::IDENTITY
        };
        Mat4::from_scale_rotation_translation(
            Vec3::from_array(entity.scale),
            rot,
            Vec3::from_array(entity.translation),
        )
    }
}

fn collect_ui_elements(
    engine: &Engine,
    camera: &CameraSpec,
    viewport: [u32; 2],
    matrices: Option<&engine_runtime::presentation::PresentationMatrices>,
) -> Result<Vec<UiElementInput>, CliError> {
    let world = engine.world();
    let aspect = viewport[0] as f32 / viewport[1].max(1) as f32;
    let points =
        engine_features::ui_world_anchor_points(world, matrices).map_err(crate::runtime_error)?;
    let mut projections = engine_features::UiWorldProjections::default();
    for (id, point) in points {
        let projected = point
            .and_then(|p| camera.project_point(aspect, [p[0], p[1], p[2]]))
            .map(|p| [p[0], p[1]]);
        projections.insert(id, projected);
    }

    let layout = engine_features::resolve_world_ui_layout_projected(
        world,
        &UiLayoutRequest {
            device: Some(UiLayoutDevice {
                surface: viewport,
                scale: 1.0,
                pixel_k: None,
                align: [0; 2],
            }),
            viewport: [viewport[0] as f32, viewport[1] as f32],
            scroll: BTreeMap::new(),
        },
        &projections,
    )
    .map_err(crate::runtime_error)?;

    let mut out = Vec::with_capacity(layout.elements.len());
    for (id, el) in layout.elements {
        let label = world
            .label(&id)
            .map(str::to_owned)
            .unwrap_or_else(|| id.clone());
        let raw_ui = world.get::<engine_features::UiElement>(&id);
        let text_preview = el
            .text
            .as_ref()
            .map(|t| t.plain_text.as_str())
            .or_else(|| raw_ui.map(|u| u.text.as_str()))
            .and_then(|raw| {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    None
                } else if trimmed.chars().count() > 64 {
                    let prefix: String = trimmed.chars().take(61).collect();
                    Some(format!("{prefix}..."))
                } else {
                    Some(trimmed.to_owned())
                }
            });
        let has_paint = el.visual.as_ref().is_some_and(|v| {
            v.normal.background.is_some_and(|c| c[3] > 0.01)
                || v.normal.border_color.is_some_and(|c| c[3] > 0.01)
                || v.normal.face_image.is_some()
        }) || raw_ui.is_some_and(|u| u.background[3] > 0.01);
        let has_visual_content = text_preview.is_some()
            || el.image.is_some()
            || el.widget.is_some()
            || el.progress.is_some()
            || has_paint;
        let parent_id = world
            .get::<engine_features::UiLayout>(&id)
            .and_then(|layout| layout.parent.clone())
            .or_else(|| world.parent(&id).map(str::to_owned));
        out.push(UiElementInput {
            entity_id: id,
            label,
            visible: el.visible,
            interactive: el.interactive,
            z_index: el.z_index,
            has_visual_content,
            parent_id,
            pixel_rect: el.clip,
            text_preview,
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::McpAdapter;
    use tempfile::tempdir;

    #[test]
    fn kiln_see_analyzes_sky_citadel_and_neon_swarm_zero_compile() {
        let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
        for (example, expected_scene) in [
            ("examples/sky-citadel", "scenes/citadel.scene.json"),
            ("examples/neon-swarm", "scenes/arena.scene.json"),
        ] {
            let root = manifest_dir.join("../..").join(example);
            let project = Project::open(&root).unwrap();
            let report = project
                .see(SeeRequest {
                    tick: 2,
                    width: 640,
                    height: 360,
                    ..Default::default()
                })
                .unwrap_or_else(|e| panic!("{example} kiln see failed: {e:?}"));

            assert_eq!(report["scene"], expected_scene);
            assert_eq!(report["tick"], 2);
            assert_eq!(report["viewport"], json!([640, 360]));
            assert!(
                matches!(
                    report["adapter_kind"].as_str(),
                    Some("hardware" | "software" | "analytical_only")
                ),
                "unexpected adapter_kind: {:?}",
                report["adapter_kind"]
            );
            assert!(
                matches!(
                    report["render_status"].as_str(),
                    Some("rendered" | "analytical_only")
                ),
                "unexpected render_status: {:?}",
                report["render_status"]
            );
            assert!(
                report["entity_counts"]["total"].as_u64().unwrap() > 0,
                "{example} should report renderable entities: {report}"
            );
            assert!(
                report["summary"].as_str().is_some_and(|s| !s.is_empty()),
                "summary must be populated"
            );
        }
    }

    #[test]
    fn kiln_see_mcp_tool_and_engine_see_alias_both_work_and_detect_hud_overlap() {
        let dir = tempdir().unwrap();
        fs::write(
            dir.path().join("engine.toml"),
            "format_version = 1\nname = \"SeeTest\"\nentry_scene = \"scene.json\"\n",
        )
        .unwrap();
        let scene = json!({
            "schema_version": 1,
            "id": "10000000-0000-4000-8000-000000000001",
            "label": "See Test Scene",
            "entities": {
                "20000000-0000-4000-8000-000000000001": {
                    "label": "Player",
                    "parent": null,
                    "components": {
                        "engine.transform3d@1": {"translation": [0, 0, 0], "rotation": [0, 0, 0, 1], "scale": [2, 2, 2]},
                        "engine.shape@1": {"kind": "box", "color": [0.2, 0.8, 1.0]}
                    }
                },
                "20000000-0000-4000-8000-000000000002": {
                    "label": "OffscreenHero",
                    "parent": null,
                    "components": {
                        "engine.transform3d@1": {"translation": [200, 0, 0], "rotation": [0, 0, 0, 1], "scale": [1, 1, 1]},
                        "engine.shape@1": {"kind": "box", "color": [1.0, 0.2, 0.2]}
                    }
                },
                "20000000-0000-4000-8000-000000000003": {
                    "label": "CenterHudBanner",
                    "parent": null,
                    "components": {
                        "engine.ui@1": {
                            "kind": "text",
                            "text": "CENTER BANNER",
                            "rect": [300, 165, 200, 120],
                            "color": [1.0, 1.0, 1.0, 1.0],
                            "background": [0.1, 0.1, 0.2, 0.9],
                            "font_size": 24,
                            "visible": true,
                            "z_index": 5
                        }
                    }
                }
            }
        });
        fs::write(
            dir.path().join("scene.json"),
            serde_json::to_vec_pretty(&scene).unwrap(),
        )
        .unwrap();

        let mut mcp = McpAdapter::new(dir.path(), dir.path()).unwrap();
        let init = mcp
            .handle(json!({
                "jsonrpc": "2.0",
                "id": 0,
                "method": "initialize",
                "params": {"protocolVersion": "2025-11-25"}
            }))
            .unwrap();
        assert!(init.get("result").is_some());
        assert!(
            mcp.handle(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}))
                .is_none()
        );

        // Verify kiln_see is advertised in tools/list
        let list_resp = mcp
            .handle(json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/list",
                "params": {}
            }))
            .unwrap();
        let tools = list_resp["result"]["tools"].as_array().unwrap();
        assert!(tools.iter().any(|t| t["name"] == "kiln_see"));

        let call_args = json!({
            "width": 800,
            "height": 450,
            "camera": {
                "projection": "perspective",
                "target": [0, 0, 0],
                "yaw": 0,
                "pitch": 0,
                "distance": 10,
                "fov_y": 1.0,
                "near": 0.1,
                "far": 100
            }
        });

        for (id, tool_name) in [(2, "kiln_see"), (3, "engine_see")] {
            let resp = mcp
                .handle(json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "method": "tools/call",
                    "params": {
                        "name": tool_name,
                        "arguments": call_args
                    }
                }))
                .unwrap();
            assert!(
                resp.get("error").is_none(),
                "{tool_name} returned error: {resp}"
            );
            assert_eq!(
                resp["result"]["isError"], false,
                "{tool_name} returned isError: {resp}"
            );
            let result = &resp["result"]["structuredContent"]["result"];
            assert_eq!(result["entity_counts"]["visible"], 1, "{result}");
            assert_eq!(result["entity_counts"]["offscreen"], 1, "{result}");
            assert_eq!(result["entity_counts"]["ui_visible"], 1, "{result}");
            assert!(
                result["hud_overlaps"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|o| o["kind"] == "hud_over_entity" && o["b_label"] == "Player"),
                "{tool_name} must detect CenterHudBanner overlapping Player: {result}"
            );
            assert!(
                result["warnings"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|w| w["code"] == "focal_entity_offscreen"),
                "{tool_name} must warn about OffscreenHero: {result}"
            );
            assert!(
                result["warnings"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|w| w["code"] == "severe_hud_overlap"),
                "{tool_name} must warn about severe HUD overlap: {result}"
            );
        }
    }

    #[cfg(feature = "native-capture")]
    #[test]
    fn kiln_see_renders_png_and_image_health_with_native_capture() {
        let dir = tempdir().unwrap();
        let out_png = dir.path().join("citadel.png");
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/sky-citadel");
        let project = Project::open(&root).unwrap();
        let report = project
            .see(SeeRequest {
                tick: 0,
                width: 320,
                height: 180,
                out: Some(out_png.display().to_string()),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(report["render_status"], "rendered");
        assert!(matches!(
            report["adapter_kind"].as_str(),
            Some("hardware" | "software")
        ));
        assert!(report["image_health"].is_object());
        assert_eq!(
            report["image_health"]["luminance_grid_4x4"]
                .as_array()
                .unwrap()
                .len(),
            4
        );
        assert!(out_png.is_file());
        let png_bytes = fs::read(&out_png).unwrap();
        assert!(png_bytes.starts_with(b"\x89PNG\r\n\x1a\n"));

        // Explicit --software mode must ALWAYS succeed: rendering with software adapter when
        // available, or degrading cleanly to analytical_only when the host has no software ICD.
        let sw_report = project
            .see(SeeRequest {
                tick: 0,
                width: 160,
                height: 90,
                software: true,
                ..Default::default()
            })
            .unwrap();
        assert!(matches!(
            sw_report["adapter_kind"].as_str(),
            Some("software" | "analytical_only")
        ));
        assert!(matches!(
            sw_report["render_status"].as_str(),
            Some("rendered" | "analytical_only")
        ));
        assert!(sw_report["entity_counts"]["total"].as_u64().unwrap() > 0);
    }

    #[test]
    fn kiln_see_steps_scripted_runtime_spawns_primitives_and_uses_exact_capsule_bounds() {
        // 1. Verify examples/scripted-arcade reports scripted_runtime and exact capsule bounds
        // (no phantom Runner <-> Sentinel_2 overlap at tick 0).
        let arcade_root =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/scripted-arcade");
        let arcade = Project::open(&arcade_root).unwrap();
        let report_t0 = arcade
            .see(SeeRequest {
                tick: 0,
                width: 800,
                height: 450,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(report_t0["simulation_mode"], "scripted_runtime");
        assert!(
            report_t0["entity_overlaps"].as_array().unwrap().is_empty(),
            "Exact capsule local bounds must not report phantom Runner/Sentinel_2 overlap: {}",
            report_t0["entity_overlaps"]
        );

        // 2. Verify a scripted project that spawns a primitive and updates HUD text across ticks,
        // plus a tight parent HUD panel + child label (must not emit false hud_over_hud).
        let dir = tempdir().unwrap();
        fs::write(
            dir.path().join("engine.toml"),
            "format_version = 1\nname = \"ScriptedSeeTest\"\nruntime = \"scripted\"\nentry_scene = \"scene.json\"\n",
        )
        .unwrap();
        let scene = json!({
            "schema_version": 1,
            "id": "11000000-0000-4000-8000-000000000001",
            "label": "Scripted See Test",
            "entities": {
                "21000000-0000-4000-8000-000000000001": {
                    "label": "Player",
                    "parent": null,
                    "components": {
                        "engine.transform3d@1": {"translation": [0, 0, 0], "rotation": [0, 0, 0, 1], "scale": [1, 1, 1]},
                        "engine.shape@1": {"kind": "capsule", "color": [0.2, 0.9, 1.0]},
                        "engine.script@1": {
                            "enabled": true,
                            "source": "if game_get(\"spawned\", 0) == 0 {\n  game_set(\"spawned\", 1);\n  spawn_primitive(\"sphere\", 3.0, 0.0, 0.0, \"SpawnedOrb\", 1.0, 0.8, 0.1, 0.6, 0.6, 0.6);\n  set_ui_text(\"21000000-0000-4000-8000-000000000003\", \"ORBS: 1\");\n}\n"
                        }
                    }
                },
                "21000000-0000-4000-8000-000000000002": {
                    "label": "HudPanel",
                    "parent": null,
                    "components": {
                        "engine.ui@1": {
                            "kind": "panel",
                            "text": "",
                            "rect": [12, 12, 200, 36],
                            "color": [1, 1, 1, 1],
                            "background": [0.1, 0.1, 0.15, 0.85],
                            "font_size": 16,
                            "visible": true,
                            "z_index": 10
                        }
                    }
                },
                "21000000-0000-4000-8000-000000000003": {
                    "label": "HudLabel",
                    "parent": "21000000-0000-4000-8000-000000000002",
                    "components": {
                        "engine.ui@1": {
                            "kind": "text",
                            "text": "ORBS: 0",
                            "rect": [18, 16, 180, 28],
                            "color": [1, 1, 1, 1],
                            "background": [0, 0, 0, 0],
                            "font_size": 16,
                            "visible": true,
                            "z_index": 11
                        }
                    }
                }
            }
        });
        fs::write(
            dir.path().join("scene.json"),
            serde_json::to_vec_pretty(&scene).unwrap(),
        )
        .unwrap();

        let project = Project::open(dir.path()).unwrap();
        let report = project
            .see(SeeRequest {
                tick: 3,
                width: 800,
                height: 450,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(report["simulation_mode"], "scripted_runtime");
        assert_eq!(report["tick"], 3);
        let entities = report["entities"].as_array().unwrap();
        assert!(
            entities.iter().any(|e| e["label"] == "SpawnedOrb"),
            "Script-spawned primitive must appear in kiln see report: {report}"
        );
        let ui = report["ui_elements"].as_array().unwrap();
        assert!(
            ui.iter()
                .any(|u| u["label"] == "HudLabel" && u["text_preview"] == "ORBS: 1"),
            "Script-updated UI text must appear in kiln see report: {report}"
        );
        assert!(
            !report["hud_overlaps"]
                .as_array()
                .unwrap()
                .iter()
                .any(|o| o["kind"] == "hud_over_hud"),
            "Parent HudPanel + child HudLabel must not trigger false hud_over_hud: {report}"
        );
    }
}
