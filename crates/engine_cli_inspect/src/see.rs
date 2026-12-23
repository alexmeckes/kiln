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
use clap::Args;
use engine_core::{Engine, RenderEntity};
use engine_desktop::screen_report::{CameraSpec, UiElementInput, WorldEntityInput};
use engine_features::{FollowCamera, FollowCameraProjection, UiLayoutDevice, UiLayoutRequest};
use engine_model::Scene;
use engine_runtime::Simulation;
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

pub fn validate_request(req: &SeeRequest) -> Result<Option<CameraSpec>, CliError> {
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

pub fn resolve_scene_path(project_root: &Path, explicit: Option<&str>) -> Result<String, CliError> {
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

pub fn build_see_simulation(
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

pub fn active_follow_target_id(engine: &Engine) -> Option<String> {
    let world = engine.world();
    if !world.has_component_type::<FollowCamera>() {
        return None;
    }
    world
        .iter::<FollowCamera>()
        .find(|(id, _)| world.is_entity_active(id))
        .map(|(_, cam)| cam.target.clone())
}

pub fn resolve_analytical_camera(
    asset_bytes: &dyn Fn(&str) -> Result<Vec<u8>, CliError>,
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
        if let Some((lo, hi)) = entity_local_bounds(asset_bytes, entity, &mut mesh_bounds_cache) {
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

pub fn collect_world_entities(
    asset_bytes: &dyn Fn(&str) -> Result<Vec<u8>, CliError>,
    entities: &[RenderEntity],
    follow_target_id: Option<&str>,
) -> Vec<WorldEntityInput> {
    let mut mesh_bounds_cache: BTreeMap<String, ([f32; 3], [f32; 3])> = BTreeMap::new();
    let mut out = Vec::new();
    for entity in entities.iter().filter(|e| e.active) {
        let Some((local_min, local_max)) =
            entity_local_bounds(asset_bytes, entity, &mut mesh_bounds_cache)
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
    asset_bytes: &dyn Fn(&str) -> Result<Vec<u8>, CliError>,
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
        let bounds = asset_bytes(mesh_id)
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

pub fn collect_ui_elements(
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
