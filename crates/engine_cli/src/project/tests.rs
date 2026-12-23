mod build_profile_tests {
    use super::super::export::{export_build_metadata, validate_export_runtime};
    use super::super::*;

    #[test]
    fn export_rejects_a_new_bundle_published_after_worker_dispatch() {
        let old_catalog = json!({"application_identity": "a".repeat(64)});
        let old_build = json!({"source_hash": "a".repeat(64), "build_id":"old"});
        let new_build = json!({"source_hash": "b".repeat(64), "build_id":"new"});
        validate_export_runtime(Some(&old_build), &old_catalog, &json!({})).unwrap();
        let error =
            validate_export_runtime(Some(&new_build), &old_catalog, &json!({})).unwrap_err();
        assert_eq!(error.code, "build_inputs_changed");
        assert_eq!(error.details["build_id"], "new");
        assert_eq!(error.details["actual_application_identity"], "a".repeat(64));
        assert!(validate_export_runtime(Some(&old_build), &json!({}), &json!({})).is_err());
        // Legacy non-manifest exports have no application identity contract.
        validate_export_runtime(None, &json!({}), &json!({})).unwrap();
    }

    #[test]
    fn export_rejects_same_simulation_workers_with_stale_authoring_identity() {
        let catalog = json!({"application_identity":"a".repeat(64)});
        let authoring = json!({"authoring_identity":"b".repeat(64)});
        let mut build = json!({"source_hash":"c".repeat(64),"build_id":"original",
            "identities":{"simulation":"a".repeat(64),"authoring":"b".repeat(64)}});
        validate_export_runtime(Some(&build), &catalog, &authoring).unwrap();
        assert!(validate_export_runtime(Some(&build), &catalog, &json!({})).is_err());

        build["build_id"] = json!("changed-authoring");
        build["identities"]["authoring"] = json!("d".repeat(64));
        let error = validate_export_runtime(Some(&build), &catalog, &authoring).unwrap_err();
        assert_eq!(error.code, "build_inputs_changed");
        assert_eq!(error.details["actual_authoring_identity"], "b".repeat(64));
        assert_eq!(error.details["expected_authoring_identity"], "d".repeat(64));
        assert_eq!(error.details["build_id"], "changed-authoring");
    }

    #[test]
    fn export_retains_source_and_artifact_provenance_alongside_dependency_identities() {
        let legacy = json!({"build_id":"publication","source_hash":"a".repeat(64),
            "provenance":{"payloads":{"native":"b".repeat(64)}}});
        assert_eq!(export_build_metadata(&legacy), legacy);
        let mut split = legacy.clone();
        split["identities"] = json!({"simulation":"c".repeat(64),"authoring":"d".repeat(64),
            "presentation":"e".repeat(64),"editor":"f".repeat(64)});
        assert_eq!(export_build_metadata(&split), split);
    }
}

mod payload_tests {
    use super::super::export::DEV_ONLY_PAYLOADS;
    use super::super::*;
    use crate::export::WebShell;

    const DEV: [&str; 28] = [
        "index.html",
        "player.js",
        "player.css",
        "player-runtime.js",
        "renderer-recovery.js",
        "playtest-recorder.js",
        "playtest-panel.js",
        "playtest.css",
        "game-host.js",
        "controller-device.js",
        "game-host-audio.js",
        "audio-reverb.js",
        "audio-stretch.js",
        "game-host-ui.js",
        "game-host-ui-masks.js",
        "game-host-ui-stylized.js",
        "game-host-ui-images.js",
        "game-host-widgets.js",
        "desktop-storage.js",
        "progress-storage.js",
        "progress-panel.js",
        "progress-cloud.js",
        "progress-cloud-panel.js",
        "package.json",
        "pkg/engine_web.js",
        "pkg/engine_web_bg.wasm",
        "network-host.js",
        "network-view-runtime.js",
    ];

    fn destinations(web: &Path, shell: WebShell) -> Vec<String> {
        player_payloads(web, shell)
            .unwrap()
            .into_iter()
            .map(|(destination, _)| destination)
            .collect()
    }

    #[test]
    fn export_payload_sets_list_the_dev_and_ship_players() {
        let directory = tempfile::tempdir().unwrap();
        // Export canonicalizes the web root before it lists payloads.
        let web = fs::canonicalize(directory.path()).unwrap();
        let web = web.as_path();
        // Each source file holds its own name so the entry mapping is visible.
        let sources = DEV.iter().filter(|name| **name != "index.html").chain(&[
            "player.html",
            "ship/index.html",
            "ship/ship.js",
            "ship/ship.css",
            "ship/persistence.js",
            "ship/platform-slice.js",
            "ship/analytics-uploader.js",
        ]);
        for file in sources {
            let path = web.join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, file).unwrap();
        }

        // The dev set is the pre-shell list in its original order; dev manifests
        // list payloads in this order, so it must not change.
        let mut expected_dev: Vec<&str> = DEV.to_vec();
        assert_eq!(destinations(web, WebShell::Dev), expected_dev);

        // The ship set drops the dev panels, adds the ship chrome and its persistence
        // before the optional network modules, and keeps the recorder every tick passes
        // through.
        expected_dev.retain(|name| !DEV_ONLY_PAYLOADS.contains(name));
        let network = expected_dev.split_off(expected_dev.len() - 2);
        expected_dev.extend([
            "ship/ship.js",
            "ship/ship.css",
            "ship/persistence.js",
            "ship/platform-slice.js",
            "ship/analytics-uploader.js",
        ]);
        expected_dev.extend(network);
        assert_eq!(destinations(web, WebShell::Ship), expected_dev);

        let entry = |shell| {
            let payloads = player_payloads(web, shell).unwrap();
            let (_, source) = payloads
                .iter()
                .find(|(name, _)| name == "index.html")
                .unwrap();
            fs::read_to_string(source).unwrap()
        };
        assert_eq!(entry(WebShell::Dev), "player.html");
        assert_eq!(entry(WebShell::Ship), "ship/index.html");
    }
}

mod collect_files_tests {
    use super::super::*;
    use crate::store::digest;
    use crate::{Cli, Command};

    fn write_many(dir: &Path, count: usize) {
        fs::create_dir_all(dir).unwrap();
        for i in 0..=count {
            fs::write(dir.join(format!("s{i}.json")), "{}").unwrap();
        }
    }

    #[test]
    fn test_results_is_tool_output() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        fs::write(root.join("main.scene.json"), "{}").unwrap();
        fs::create_dir_all(root.join("test-results/x")).unwrap();
        fs::write(root.join("test-results/x/copied.scene.json"), "{}").unwrap();
        write_many(&root.join("test-results/kstages"), MAX_PROJECT_FILES);
        let mut files = Vec::new();
        collect_files(root, root, &mut files, true).unwrap();
        assert_eq!(files, vec![root.join("main.scene.json")]);
    }

    #[test]
    fn authored_files_keep_the_limit() {
        let root = tempfile::tempdir().unwrap();
        write_many(&root.path().join("kstages"), MAX_PROJECT_FILES);
        let error = collect_files(root.path(), root.path(), &mut Vec::new(), true).unwrap_err();
        assert_eq!(error.code, "file_limit");
    }

    #[test]
    fn simulate_with_paths_and_no_checkpoint_uses_targeted_reads() {
        let dir = tempfile::tempdir().unwrap();
        let entity_id = uuid::Uuid::new_v4().to_string();
        let scene = json!({
            "schema_version": 1,
            "id": uuid::Uuid::new_v4().to_string(),
            "label": "Simulate Targeted",
            "entities": {
                &entity_id: {
                    "label": "Box",
                    "parent": null,
                    "components": {
                        "engine.transform3d@1": {
                            "translation": [2.0, 3.0, 4.0],
                            "rotation": [0.0, 0.0, 0.0, 1.0],
                            "scale": [1.0, 1.0, 1.0]
                        }
                    }
                }
            }
        });
        fs::write(
            dir.path().join("main.scene.json"),
            serde_json::to_vec(&scene).unwrap(),
        )
        .unwrap();
        let project = Project::open(dir.path()).unwrap();
        let full = project.simulate("main.scene.json", 3, 9, vec![]).unwrap();
        let paths = vec![
            "/tick".to_string(),
            format!("/scene/entities/{entity_id}/components/engine.transform3d@1/translation/1"),
            "/resources/missing@1".to_string(),
        ];
        let targeted = project
            .simulate_with_options("main.scene.json", 3, 9, vec![], &paths, true)
            .unwrap();
        assert!(targeted.get("snapshot").is_none());
        assert!(targeted.get("checkpoint").is_none());
        assert_eq!(targeted["state_hash"], full["snapshot"]["state_hash"]);
        assert_eq!(targeted["fields"][0]["value"], 3);
        assert_eq!(targeted["fields"][1]["value"], 3.0);
        assert_eq!(targeted["fields"][2]["exists"], false);

        // Broad pointer falls back transparently to snapshot extraction.
        let broad = project
            .simulate_with_options(
                "main.scene.json",
                3,
                9,
                vec![],
                &["/scene/label".to_string(), "/missing/path".to_string()],
                false,
            )
            .unwrap();
        assert!(broad.get("snapshot").is_none());
        assert!(broad.get("checkpoint").is_some());
        assert_eq!(broad["fields"][0]["value"], "Simulate Targeted");
        assert_eq!(broad["fields"][1]["exists"], false);
    }

    #[test]
    fn cli_parses_simulate_paths_and_test_suite_with_build() {
        use clap::Parser;
        let sim_cli = Cli::try_parse_from([
            "engine",
            "simulate",
            "main.scene.json",
            "--ticks",
            "5",
            "--paths",
            "/tick,/seed",
            "--no-checkpoint",
        ])
        .unwrap();
        match sim_cli.command {
            Command::Simulate {
                ticks,
                paths,
                no_checkpoint,
                ..
            } => {
                assert_eq!(ticks, 5);
                assert_eq!(paths, vec!["/tick", "/seed"]);
                assert!(no_checkpoint);
            }
            other => panic!("unexpected command: {other:?}"),
        }
        let suite_cli =
            Cli::try_parse_from(["engine", "test-suite", "--project", ".", "--with-build"])
                .unwrap();
        assert!(matches!(
            suite_cli.command,
            Command::TestSuite {
                with_build: true,
                ..
            }
        ));
    }

    #[test]
    fn inspect_source_summary_matches_project_inspection_bit_for_bit() {
        let dir = tempfile::tempdir().unwrap();
        let e1 = Uuid::new_v4().to_string();
        let e2 = Uuid::new_v4().to_string();
        let missing = Uuid::new_v4().to_string();
        let scene = json!({
            "schema_version": 1,
            "id": Uuid::new_v4().to_string(),
            "label": "Summary Parity",
            "entities": {
                e1.clone(): {
                    "label": "Hero",
                    "parent": null,
                    "components": {
                        "engine.transform3d@1": {
                            "translation": [0.0, 1.0, 0.0],
                            "rotation": [0.0, 0.0, 0.0, 1.0],
                            "scale": [1.0, 1.0, 1.0]
                        }
                    }
                },
                e2.clone(): {
                    "label": "Child",
                    "parent": e1.clone(),
                    "components": {}
                }
            }
        });
        fs::write(dir.path().join("main.scene.json"), scene.to_string()).unwrap();
        let project = Project::open(dir.path()).unwrap();

        let full = project.inspect_source("main.scene.json").unwrap();
        let expected_all = project_inspection(full.clone(), true, &[]);
        let fast_all = project
            .inspect_filtered("main.scene.json", true, true, &[])
            .unwrap();
        assert_eq!(fast_all, expected_all);

        let filter = vec![e2, missing];
        let expected_filtered = project_inspection(full, true, &filter);
        let fast_filtered = project
            .inspect_filtered("main.scene.json", true, true, &filter)
            .unwrap();
        assert_eq!(fast_filtered, expected_filtered);

        assert_eq!(
            project.asset_count().unwrap(),
            project.assets().unwrap().len()
        );
        let (stream_sha, stream_len) = crate::store::json_digest_and_len(&fast_all).unwrap();
        let vec_bytes = serde_json::to_vec(&fast_all).unwrap();
        assert_eq!(stream_len, vec_bytes.len());
        assert_eq!(stream_sha, digest(&vec_bytes));
    }
}
