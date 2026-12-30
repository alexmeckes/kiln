//! Run the renderer tests with `cargo test -p engine_cli --test it --
//! visual_verification:: --include-ignored --test-threads=1` on a native adapter.
use engine_cli::{CliError, project::Project, verification::gameplay::Request};
use serde_json::{Value, json};
use std::fs;

const SCENE: &str = "scenes/main.scene.json";
const HUD: &str = "60000000-0000-4000-8000-000000000040";
const POLICY: &str = "checks/visual.json";

fn policy() -> Value {
    serde_json::from_str(include_str!(
        "../../../examples/scripted-arcade/checks/visual.json"
    ))
    .unwrap()
}

fn fixture() -> (tempfile::TempDir, Project) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for folder in ["scenes", "tests", "checks", "web"] {
        fs::create_dir(root.join(folder)).unwrap();
    }
    for file in [
        "engine.toml",
        SCENE,
        "tests/playthrough.scenario.json",
        "tests/hazard_loss.scenario.json",
    ] {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../examples/scripted-arcade")
            .join(file);
        fs::copy(path, root.join(file)).unwrap();
    }
    let project = Project::open(root).unwrap();
    (dir, project)
}

fn run(project: &Project, request: Value) -> Result<Value, CliError> {
    let request: Request = serde_json::from_value(request).unwrap();
    project.gameplay_loop(request)
}

#[test]
fn authored_visual_policy_is_strict_bounded_and_cannot_be_shadowed() {
    let (dir, p) = fixture();
    let baseline = run(&p, json!({"operation":"check","probes":0})).unwrap();
    assert_eq!(baseline["visual"]["status"], "unchecked");
    let path = dir.path().join(POLICY);
    fs::write(&path, policy().to_string()).unwrap();
    assert_eq!(
        run(&p, json!({"operation":"check","visual":{}}))
            .unwrap_err()
            .code,
        "invalid_gameplay_loop"
    );
    for (pointer, value) in [
        ("/viewport", json!([0, 720])),
        ("/cases/0/name", json!("../cache")),
        ("/cases/0/checkpoints/0/at", json!(8)),
        ("/cases/0/checkpoints/0/name", json!("first_hit")),
        (
            "/cases/0/checkpoints/1",
            json!({"name":"both","at":1,"when":{"path":"/tick","op":"eq","value":1}}),
        ),
        ("/cases/0/rules/1/entity", json!("HUD")),
        ("/cases/0/rules/2/rect", json!([0.1, 0., 1., 1.])),
        ("/cases/0/rules/3/other", json!(HUD)),
        ("/cases/0/checkpoints/0/rules/0/min_contrast", json!(21.01)),
        ("/cases/0/scenario", json!("../../not-a-test.json")),
    ] {
        let mut plan = policy();
        *plan.pointer_mut(pointer).unwrap() = value;
        fs::write(&path, plan.to_string()).unwrap();
        assert_eq!(
            run(&p, json!({"operation":"check","declared":false}))
                .unwrap_err()
                .code,
            "invalid_gameplay_loop",
            "{pointer}"
        );
    }
    for invalid in [r#"{"cases":[],"cases":[]}"#, r#"{"unknown":1}"#] {
        fs::write(&path, invalid).unwrap();
        assert!(run(&p, json!({"operation":"check","probes":0})).is_err());
    }
    assert!(!dir.path().join(".engine/evidence/visual").exists());
}

#[test]
fn image_access_rejects_paths_wrong_bytes_and_symlinks() {
    let (dir, p) = fixture();
    let bad = "0".repeat(64);
    for id in ["", "../engine.toml", "file:///etc/passwd", &bad] {
        assert!(p.visual_frame(id).is_err());
        assert!(p.visual_review(id).is_err());
    }
    let root = dir.path().join("checks/visual");
    fs::create_dir(&root).unwrap();
    let image = include_bytes!("../../../test-assets/particles/atlas.png");
    fs::write(root.join(format!("{bad}.png")), image).unwrap();
    assert!(p.visual_frame(&bad).is_err());
    let truncated = b"\x89PNG\r\n\x1a\nbad";
    let malformed_id = engine_cli_core::digest(truncated);
    fs::write(root.join(format!("{malformed_id}.png")), truncated).unwrap();
    assert_eq!(
        p.visual_frame(&malformed_id).unwrap_err().code,
        "visual_evidence_conflict"
    );
    let id = engine_cli_core::digest(image);
    let path = root.join(format!("{id}.png"));
    #[cfg(unix)]
    {
        let target = dir.path().join("external.png");
        fs::write(&target, image).unwrap();
        std::os::unix::fs::symlink(&target, &path).unwrap();
        assert!(p.visual_frame(&id).is_err());
        fs::remove_file(&path).unwrap();
    }
    fs::write(&path, image).unwrap();
    assert_eq!(p.visual_frame(&id).unwrap(), image);
    let cli = std::process::Command::new(env!("CARGO_BIN_EXE_kiln"))
        .arg("loop")
        .arg("--project")
        .arg(dir.path())
        .arg("--request-json")
        .arg(json!({"operation":"frame","png_sha256":id}).to_string())
        .arg("--compact")
        .output()
        .unwrap();
    assert!(
        cli.status.success(),
        "{}",
        String::from_utf8_lossy(&cli.stderr)
    );
    let envelope: Value = serde_json::from_slice(&cli.stdout).unwrap();
    let frame = &envelope["result"];
    assert_eq!(frame["passed"], true);
    assert_eq!(frame["scope"], "frame_retrieval");
    assert_eq!(frame["png_sha256"], id);
    let mut mcp = engine_cli::mcp::McpAdapter::new(dir.path(), &dir.path().join("web")).unwrap();
    mcp.handle(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25"}}));
    mcp.handle(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
    for name in ["kiln_loop", "engine_loop"] {
        let reply = mcp
            .handle(json!({"jsonrpc":"2.0","id":2,"method":"tools/call",
            "params":{"name":name,"arguments":{"request":{"operation":"frame","png_sha256":id}}}}))
            .unwrap();
        let message = &reply["result"];
        assert_eq!(message["isError"], false);
        assert_eq!(message["content"][0]["type"], "image");
        assert_eq!(message["content"][0]["mimeType"], "image/png");
        assert_eq!(message["content"][0]["data"], frame["data"]);
        assert!(
            message["content"][0]["data"]
                .as_str()
                .unwrap()
                .starts_with("iVBORw0KGgo")
        );
        assert_eq!(message["structuredContent"]["result"]["png_sha256"], id);
        assert!(message["structuredContent"]["result"].get("data").is_none());
    }
}

#[cfg(not(feature = "native-capture"))]
#[test]
fn gameplay_only_builds_cannot_certify_pixels() {
    let (_dir, p) = fixture();
    let cause = run(
        &p,
        json!({"operation":"check","visual":policy(),"declared":false}),
    )
    .unwrap_err();
    assert_eq!(cause.code, "native_capture_unavailable");
}

#[cfg(feature = "native-capture")]
mod renderer {
    use super::*;
    use engine_cli::set::SetRequest;

    fn set(p: &Project, pointer: &str, value: Value) {
        p.set_field(SetRequest {
            scene: Some(SCENE.into()),
            entity: HUD.into(),
            component: "engine.ui@1".into(),
            pointer: Some(pointer.into()),
            value,
            dry_run: false,
        })
        .unwrap();
    }

    fn check(p: &Project, plan: &Value) -> Value {
        let report = run(
            p,
            json!({"operation":"check","visual":plan,"declared":false}),
        )
        .unwrap();
        report["cases"][0]["result"].clone()
    }

    fn first_input() -> Value {
        let mut plan = policy();
        let c = &mut plan["cases"][0];
        c["scenario"] = json!({"path":SCENE,"ticks":1, "seed":7,
            "assertions":[{"path":"/tick","op":"eq","value":1}]});
        c["checkpoints"].as_array_mut().unwrap().truncate(1);
        plan
    }

    #[test]
    #[ignore = "needs a native graphics adapter or software GPU"]
    fn read_actual_glyphs_and_higher_layers_and_reject_a_gameplay_only_fix() {
        let (dir, p) = fixture();
        let plan = first_input();
        set(&p, "/color", json!([0.10, 0.14, 0.19, 1.]));
        let dark = check(&p, &plan);
        assert_eq!(dark["gameplay_passed"], true);
        assert_eq!(
            dark["checkpoints"][0]["checks"][4]["reason"],
            "low_contrast"
        );
        set(&p, "/color", json!([1., 1., 1., 1.]));
        set(&p, "/font_size", json!(12));
        let small = check(&p, &plan);
        assert_eq!(
            small["checkpoints"][0]["checks"][4]["reason"],
            "font_too_small"
        );
        set(&p, "/font_size", json!(18));
        let request = json!({"operation":"repair","visual":plan,"max_attempts":1,"proposals":[false],
        "target":{"entity":HUD,"component":"engine.ui@1","pointer":"/visible"},
        "check":{"scenario":{"path":SCENE,"ticks":1,"assertions":[{
            "path":format!("/scene/entities/{HUD}/components/engine.ui@1/visible"),"op":"eq","value":false
        }]}}});
        let rejected = run(&p, request).unwrap();
        assert_eq!(rejected["attempts"][0]["stage"], "visual", "{rejected}");
        assert_eq!(rejected["published"], false);
        assert!(rejected.get("preview_id").is_none());
        let path = dir.path().join(SCENE);
        let mut scene: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        let other = "60000000-0000-4000-8000-000000000099";
        let mut block = scene["entities"][HUD].clone();
        block["label"] = json!("Cover");
        let ui = &mut block["components"]["engine.ui@1"];
        ui["text"] = json!("Panel");
        ui["background"] = json!([0., 0., 0., 1.]);
        ui["z_index"] = json!(25);
        ui["rect"] = json!([16., 16., 140., 34.]);
        scene["entities"][other] = block;
        fs::write(&path, scene.to_string()).unwrap();
        let mut overlay = first_input();
        overlay["cases"][0]["rules"][3]["other"] = json!(other);
        let covered = check(&p, &overlay);
        let rules = &covered["checkpoints"][0]["checks"];
        assert_eq!(rules[1]["reason"], "occluded", "{rules}");
        assert_eq!(rules[3]["reason"], "overlap", "{rules}");
        assert_eq!(rules[4]["reason"], "low_contrast", "{rules}");
        assert_eq!(rules[3]["overlap_percent"], 100.);
    }

    #[test]
    #[ignore = "needs a native graphics adapter or software GPU"]
    fn a_watch_cannot_keep_a_green_result_for_a_corrupt_png() {
        use std::time::{Duration, Instant};
        let (dir, p) = fixture();
        let until = |condition: fn(&Value) -> bool| {
            let deadline = Instant::now() + Duration::from_secs(120);
            loop {
                let status = run(&p, json!({"operation":"status"})).unwrap();
                if condition(&status) {
                    return status;
                }
                assert!(Instant::now() < deadline, "watch timed out: {status}");
                std::thread::sleep(Duration::from_millis(50));
            }
        };
        fs::write(dir.path().join(POLICY), first_input().to_string()).unwrap();
        run(
            &p,
            json!({"operation":"watch","plan":{"declared":false},"interval_ms":300}),
        )
        .unwrap();
        let good = until(|s| s["passed"] == true);
        let png = &good["latest"]["cases"][0]["result"]["frames"][0]["output"];
        let path = dir.path().join(png.as_str().unwrap());
        let bytes = fs::read(&path).unwrap();
        fs::write(&path, b"corrupt").unwrap();
        let failed = until(|s| s["latest"]["error"]["code"] == "visual_evidence_conflict");
        assert_eq!(failed["passed"], false);
        fs::write(&path, &bytes).unwrap();
        let recovered = until(|s| s["passed"] == true);
        assert_eq!(recovered["latest"]["executed"], 1);
        run(&p, json!({"operation":"stop"})).unwrap();
    }

    #[test]
    #[ignore = "needs a native graphics adapter or software GPU"]
    fn primary_event_repair_keeps_the_failure_and_reviews_matching_inputs() {
        let (dir, p) = fixture();
        let mut plan = policy();
        let case = &mut plan["cases"][0];
        case["checkpoints"].as_array_mut().unwrap().remove(0);
        let runner = "60000000-0000-4000-8000-000000000010";
        let scene: Value =
            serde_json::from_slice(&fs::read(dir.path().join(SCENE)).unwrap()).unwrap();
        let healthy = scene["entities"][runner]["components"]["engine.script@1"]["source"]
            .as_str()
            .unwrap();
        // A temporary drop to 1 HP triggers first_hit at input 2. The final
        // health assertion still passes. The real hit arrives at input 6.
        let broken = format!(
            "if tick() == 1 {{ game_set(\"hp\", 1); }}\nif tick() == 5 {{ game_set(\"hp\", 3); }}\n{healthy}"
        );
        p.set_field(SetRequest {
            scene: Some(SCENE.into()),
            entity: runner.into(),
            component: "engine.script@1".into(),
            pointer: Some("/source".into()),
            value: json!(broken),
            dry_run: false,
        })
        .unwrap();
        let mut request = json!({
            "operation":"repair", "max_attempts":1, "proposals":[healthy],
            "check":{"scenario":case["scenario"]},
            "target":{"entity":runner,"component":"engine.script@1","pointer":"/source"},
            "visual":plan
        });
        let preview = run(&p, request.clone()).unwrap();
        assert_eq!(preview["status"], "review_required", "{preview}");
        let failure = &preview["original_visual"];
        assert_eq!(failure["gameplay_passed"], true);
        assert_eq!(failure["visual_counterexample"]["at"], 2);
        let visual = &preview["verification"]["visual"];
        let comparison = &visual["comparison"];
        assert_eq!(comparison["basis"], "candidate_input_boundaries");
        assert_eq!(comparison["failure_evidence_id"], failure["evidence_id"]);
        assert_eq!(comparison["evidence_id"], visual["original"]["evidence_id"]);
        assert_ne!(comparison["evidence_id"], failure["evidence_id"]);
        assert_eq!(visual["candidate"]["checkpoints"][0]["at"], 6);
        assert_eq!(comparison["frames"].as_array().unwrap().len(), 3);
        for (i, at) in [5, 6, 7].into_iter().enumerate() {
            let pair = &comparison["frames"][i];
            let before = &visual["original"]["frames"][i];
            let after = &visual["candidate"]["frames"][i];
            assert_eq!(pair["at"], at);
            assert_eq!(before["at"], at);
            assert_eq!(after["at"], at);
            assert_eq!(pair["baseline"], before["png_sha256"]);
            assert_eq!(pair["current"], after["png_sha256"]);
        }

        // The repair comparison may align events. A pinned baseline cannot.
        let mut pinned = request.clone();
        pinned["visual"]["cases"][0]["baseline"] = json!({"id":failure["evidence_id"]});
        let rejected = run(&p, pinned).unwrap();
        assert_eq!(rejected["status"], "unresolved");
        assert_eq!(
            rejected["visual_failure"]["candidate"]["baseline"]["reason"],
            "different_boundaries"
        );
        request["publish"] = json!({"request_id":"fix-first-hit","preview_id":preview["preview_id"],
            "visual_review":{"approved":true,"reviewer":"test","notes":"Simulated review of the aligned HP counter.",
                "evidence_id":preview["visual_review"]["evidence_id"]}});
        let published = run(&p, request).unwrap();
        assert_eq!(published["published"], true);
    }

    #[test]
    #[ignore = "needs a native graphics adapter or software GPU"]
    fn replay_matches_reviewed_images_and_exposes_a_hidden_hud_even_when_gameplay_passes() {
        let (dir, p) = fixture();
        let root = dir.path();
        let mut plan = policy();
        let original = check(&p, &plan);
        assert_eq!(original["passed"], true, "{original}");
        assert_eq!(
            original["checkpoints"][1]["window"],
            json!({"before":5,"at":6,"after":7})
        );
        assert_eq!(original["checkpoints"][1]["checks"][4]["passed"], true);
        assert_eq!(original["frames"].as_array().unwrap().len(), 6);
        let pinned = root.join("checks/visual");
        fs::create_dir(&pinned).unwrap();
        let manifest = root.join(original["manifest"].as_str().unwrap());
        let record: Value = serde_json::from_slice(&fs::read(&manifest).unwrap()).unwrap();
        assert_eq!(record["document_revision"], original["document_revision"]);
        let replay = p
            .scenario(serde_json::from_value(record["scenario"].clone()).unwrap())
            .unwrap();
        assert_eq!(replay["state_hash"], original["frames"][5]["state_hash"]);
        assert!(record["frames"][1]["camera"].is_object());
        assert!(record["frames"][1]["checkpoint_sha256"].is_string());
        assert!(record["frames"][1]["snapshot_sha256"].is_string());
        for file in fs::read_dir(manifest.parent().unwrap()).unwrap() {
            let file = file.unwrap();
            fs::rename(file.path(), pinned.join(file.file_name())).unwrap();
        }
        plan["cases"][0]["baseline"] = json!({"id":original["evidence_id"]});
        let same = check(&p, &plan);
        assert_eq!(same["baseline"]["comparable"], true);
        assert!(
            same["baseline"]["frames"]
                .as_array()
                .unwrap()
                .iter()
                .all(|f| f["diff"]["changed_pixels"] == 0)
        );
        let mut wrong = plan.clone();
        wrong["cases"][0]["scenario"]["seed"] = json!(8);
        let changed = check(&p, &wrong);
        assert_eq!(changed["baseline"]["reason"], "different_inputs");
        assert_eq!(changed["passed"], false);
        let mut missing = policy();
        missing["cases"][0]["checkpoints"][1]["when"]["value"] = json!(-1);
        let result = check(&p, &missing);
        assert_eq!(result["passed"], false);
        assert_eq!(result["checkpoints"][1]["reason"], "event_not_reached");

        set(&p, "/visible", json!(false));
        fs::write(root.join(POLICY), plan.to_string()).unwrap();
        let checked = run(&p, json!({"operation":"check","probes":0})).unwrap();
        assert_eq!(checked["passed"], false);
        assert_eq!(checked["visual"]["status"], "failed");
        assert_eq!(checked["summary"]["declared_failed"], 0);
        let failure = &checked["cases"][2]["result"];
        assert_eq!(failure["gameplay_passed"], true);
        assert_eq!(
            failure["checkpoints"][1]["checks"][4]["reason"],
            "not_visible"
        );
        assert_eq!(failure["visual_counterexample"]["at"], 1);
        for row in failure["baseline"]["frames"].as_array().unwrap() {
            assert!(row["diff"]["changed_pixels"].as_u64().unwrap() > 0);
            assert!(
                p.visual_frame(row["heatmap"]["png_sha256"].as_str().unwrap())
                    .is_ok()
            );
        }
        let mut fix = json!({"operation":"repair","target":{"entity":HUD,"component":"engine.ui@1","pointer":"/visible"},
            "check":{"scenario":plan["cases"][0]["scenario"]}});
        let combined = run(
            &p,
            json!({"operation":"check","declared":false,
            "checks":[fix["check"]], "preview_repair":fix["target"]}),
        )
        .unwrap();
        assert_eq!(combined["passed"], false);
        assert_eq!(combined["cases"][0]["result"]["passed"], true);
        assert_eq!(combined["cases"][1]["result"]["passed"], false);
        let auto = &combined["cases"][0]["result"]["repair"];
        let preview = run(&p, fix.clone()).unwrap();
        assert_eq!(auto["preview_id"], preview["preview_id"]);
        assert_eq!(preview["status"], "review_required", "{preview}");
        assert_eq!(preview["original"]["passed"], true);
        assert_eq!(preview["original_visual"]["passed"], false);
        assert_eq!(preview["after"], true);
        assert_eq!(preview["attempts"][0]["origin"], "visibility");
        assert_eq!(
            preview["verification"]["visual"]["candidate"]["baseline"]["passed"],
            true
        );
        let before = fs::read(root.join(SCENE)).unwrap();
        fix["publish"] = json!({"request_id":"restore-hud","preview_id":preview["preview_id"]});
        assert_eq!(
            run(&p, fix.clone()).unwrap_err().code,
            "visual_review_required"
        );
        fix["publish"]["visual_review"] = json!({"approved":true,"reviewer":"test",
            "evidence_id":"0".repeat(64),"notes":"Simulated visibility review on an isolated fixture."});
        assert_eq!(run(&p, fix.clone()).unwrap_err().code, "stale_repair");
        fix["publish"]["visual_review"]["evidence_id"] =
            preview["visual_review"]["evidence_id"].clone();
        let mut changed = plan.clone();
        changed["cases"][0]["rules"][0]["min_pixels"] = json!(13);
        fs::write(root.join(POLICY), changed.to_string()).unwrap();
        assert_eq!(run(&p, fix.clone()).unwrap_err().code, "stale_repair");
        assert_eq!(fs::read(root.join(SCENE)).unwrap(), before);
        fs::write(root.join(POLICY), plan.to_string()).unwrap();
        let published = run(&p, fix.clone()).unwrap();
        assert_eq!(published["published"], true);
        let retried = run(&p, fix).unwrap();
        assert_eq!(retried["replayed"], true);
        assert_eq!(retried["receipt"], published["receipt"]);
        assert_eq!(
            retried["visual_review"]["evidence_id"],
            preview["visual_review"]["evidence_id"]
        );
        let filename = original["frames"][1]["output"]
            .as_str()
            .unwrap()
            .rsplit('/')
            .next()
            .unwrap();
        fs::write(pinned.join(filename), b"corrupt").unwrap();
        assert_eq!(
            run(&p, json!({"operation":"check","declared":false}))
                .unwrap_err()
                .code,
            "visual_evidence_conflict"
        );
    }
}
