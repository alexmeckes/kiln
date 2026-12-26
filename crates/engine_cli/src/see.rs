//! Backwards-compatible re-export facade over [`engine_cli_inspect::see`] plus
//! `Project::see` and optional `native-capture` GPU rendering.

pub use engine_cli_inspect::see::*;

use crate::CliError;
use crate::project::Project;
use crate::store::SceneStore;
use engine_core::{Engine, RenderEntity};
use engine_desktop::screen_report::{CameraSpec, ImageHealth, build_screen_report};
use engine_runtime::presentation::PresentationHistory;
use serde_json::{Value, json};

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
                resolve_analytical_camera(
                    &|id| self.asset_bytes(id),
                    &sample.entities,
                    follow_camera,
                    viewport,
                    aspect,
                )
            });

        let follow_target_id = active_follow_target_id(simulation.engine());
        let world_inputs = collect_world_entities(
            &|id| self.asset_bytes(id),
            &sample.entities,
            follow_target_id.as_deref(),
        );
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
    use std::{fs, path::Path};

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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::McpAdapter;
    use std::fs;
    use std::path::Path;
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
