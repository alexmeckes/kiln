use super::{desktop, manifest, prerequisites};
use engine_cli_toolchain::scaffold::*;
use std::fs;
use std::path::{Path, PathBuf};

mod tests {
    use super::*;

    #[test]
    fn all_four_game_templates_scaffold_cleanly_and_pass_five_pillar_health() {
        for (name, expect_p2d, expect_p3d) in [
            ("game", true, false),
            ("3d-action", false, true),
            ("2d-horde", true, false),
            ("2d-tactics", true, false),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path().join(format!("proj-{name}"));
            let template = ScaffoldTemplate::parse(name).unwrap();
            let res = scaffold_with_template(&root, template).unwrap();
            assert_eq!(res["template"], name);

            let (_, parsed_manifest) = super::manifest(&root).unwrap();
            assert_eq!(parsed_manifest.build.physics2d, expect_p2d, "{name}");
            assert_eq!(parsed_manifest.build.physics3d, expect_p3d, "{name}");

            let game_toml = fs::read_to_string(root.join("game/Cargo.toml")).unwrap();
            assert_eq!(
                game_toml.contains("engine_physics "),
                expect_p3d,
                "{name} game/Cargo.toml:\n{game_toml}"
            );
            let game_lib = fs::read_to_string(root.join("game/src/lib.rs")).unwrap();
            assert_eq!(
                game_lib.contains("engine_physics::"),
                expect_p3d,
                "{name} game/src/lib.rs"
            );
            assert_eq!(
                game_lib.contains("engine_physics2d::"),
                expect_p2d,
                "{name} game/src/lib.rs"
            );
            let app_native_toml = fs::read_to_string(root.join("app_native/Cargo.toml")).unwrap();
            assert!(
                app_native_toml.contains("default = [\"full-cli\"]"),
                "{name}"
            );
            assert!(
                app_native_toml.contains("full-cli = [\"engine_cli/full-cli\"]"),
                "{name}"
            );
            assert!(
                app_native_toml
                    .contains("required-features = [\"full-cli\", \"engine-feedback-worker\"]"),
                "{name}"
            );

            let health = crate::health::build_project_health(&root, 10).unwrap();
            assert_eq!(health["passed"], true, "{name}: {health}");
            assert_eq!(health["status"], "ok", "{name}: {health}");
            assert_eq!(health["issue_count"], 0, "{name}: {health}");
            assert_eq!(health["advisory_count"], 0, "{name}: {health}");
            assert_eq!(
                health["performance"]["advisory_count"], 0,
                "{name}: {health}"
            );
            assert_eq!(health["scenes"]["error_count"], 0, "{name}: {health}");
            assert_eq!(health["budget"]["passed"], true, "{name}: {health}");
        }

        // Invalid template returns structured unknown_template error with suggestions.
        let err = ScaffoldTemplate::parse("3d-shooter").unwrap_err();
        assert_eq!(err.code, "unknown_template");
        assert!(
            err.details["valid_templates"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v == "3d-action")
        );
        assert!(
            err.details["suggestions"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v == "3d-action")
        );
    }

    #[test]
    fn scaffold_uses_portable_relative_paths_sdk_git_and_kiln_readme() {
        // 1. Portable relative path helper produces clean relative paths for sibling/nested dirs.
        assert_eq!(
            portable_relative_path(
                Path::new("/Users/dev/work/my-game"),
                Path::new("/Users/dev/work/kiln")
            ),
            Some(PathBuf::from("../kiln"))
        );
        assert_eq!(
            portable_relative_path(
                Path::new("/Users/dev/work/kiln/examples/demo"),
                Path::new("/Users/dev/work/kiln")
            ),
            Some(PathBuf::from("../.."))
        );
        assert_eq!(
            portable_relative_path(
                Path::new("/tmp/isolated"),
                Path::new("/Users/dev/work/kiln")
            ),
            None
        );

        // 2. Adjacent custom SDK checkout produces relative engine_path & Cargo paths (no absolute leak).
        let base = tempfile::tempdir().unwrap();
        let fake_sdk = base.path().join("kiln-sdk");
        fs::create_dir_all(fake_sdk.join("crates/engine_core")).unwrap();
        fs::write(
            fake_sdk.join("crates/engine_core/Cargo.toml"),
            "[package]\nname = \"engine_core\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();
        let rel_project = base.path().join("my-game");
        scaffold_with_options(
            &rel_project,
            ScaffoldTemplate::Action3d,
            ScaffoldOptions {
                sdk_path: Some(fake_sdk.clone()),
                sdk_git: None,
                native_only: false,
            },
        )
        .unwrap();
        let engine_toml = fs::read_to_string(rel_project.join("engine.toml")).unwrap();
        assert!(
            engine_toml.contains("engine_path = \"../kiln-sdk\""),
            "expected portable relative engine_path in:\n{engine_toml}"
        );
        let game_toml = fs::read_to_string(rel_project.join("game/Cargo.toml")).unwrap();
        assert!(
            game_toml.contains("path = \"../../kiln-sdk/crates/engine_core\""),
            "expected relative crate path in:\n{game_toml}"
        );
        let readme = fs::read_to_string(rel_project.join("README.md")).unwrap();
        assert!(readme.contains("kiln feedback"));
        assert!(readme.contains("kiln set"));
        assert!(!readme.contains("`engine "));

        // 3. --sdk-git emits portable git dependencies, engine_git in engine.toml, and passes manifest + health.
        let git_project = base.path().join("git-game");
        let git_url = "https://github.com/alexmeckes/kiln.git";
        scaffold_with_options(
            &git_project,
            ScaffoldTemplate::Game,
            ScaffoldOptions {
                sdk_path: None,
                sdk_git: Some(git_url.into()),
                native_only: false,
            },
        )
        .unwrap();
        let git_manifest_text = fs::read_to_string(git_project.join("engine.toml")).unwrap();
        assert!(git_manifest_text.contains(&format!("engine_git = \"{git_url}\"")));
        assert!(!git_manifest_text.contains("engine_path"));
        assert!(!git_project.join("Cargo.lock").exists());
        let git_game_toml = fs::read_to_string(git_project.join("game/Cargo.toml")).unwrap();
        assert!(git_game_toml.contains(&format!("git = \"{git_url}\"")));
        assert!(!git_game_toml.contains("crates/engine_core"));
        let (_, parsed_git_manifest) = super::manifest(&git_project).unwrap();
        assert_eq!(parsed_git_manifest.engine_git.as_deref(), Some(git_url));
        assert!(parsed_git_manifest.engine_path.is_dir());
        let health = crate::health::build_project_health(&git_project, 10).unwrap();
        assert_eq!(health["passed"], true, "{health}");
    }

    #[test]
    fn scaffold_native_only_omits_app_web_and_resolves_locked_without_wasm() {
        let base = tempfile::tempdir().unwrap();
        let project = base.path().join("pure-native-game");
        let receipt = scaffold_with_options(
            &project,
            ScaffoldTemplate::Action3d,
            ScaffoldOptions {
                sdk_path: None,
                sdk_git: None,
                native_only: true,
            },
        )
        .unwrap();
        assert_eq!(receipt["native_only"], true);
        assert!(!project.join("app_web").exists());
        let workspace_toml = fs::read_to_string(project.join("Cargo.toml")).unwrap();
        assert!(workspace_toml.contains(r#"members = ["game", "app_native"]"#));
        assert!(!workspace_toml.contains("app_web"));
        assert!(project.join("Cargo.lock").is_file());
        let lock = fs::read_to_string(project.join("Cargo.lock")).unwrap();
        assert!(!lock.contains("name = \"engine_project_web\""));
        assert!(!lock.contains("name = \"engine_web\""));
        assert!(lock.contains("name = \"engine_project_native\""));
        // Pure-native project resolves cleanly with `cargo metadata --locked --offline`.
        let status = std::process::Command::new("cargo")
            .args([
                prerequisites::rust_selector(),
                "metadata",
                "--locked",
                "--offline",
                "--format-version",
                "1",
            ])
            .current_dir(&project)
            .output()
            .unwrap();
        assert!(
            status.status.success(),
            "cargo metadata failed: {}",
            String::from_utf8_lossy(&status.stderr)
        );
        // Native desktop player wrapper generation succeeds without `app_web/`.
        let (_, manifest) = super::manifest(&project).unwrap();
        let wrapper = super::desktop::native_wrapper_manifest(&project, &manifest.engine_path)
            .expect("native wrapper manifest for pure-native project");
        assert!(wrapper.contains("engine_desktop"));
        assert!(!wrapper.contains("engine_web"));

        // CLI flag `--native-only` parses cleanly on `kiln new`.
        use clap::Parser;
        let parsed = crate::Cli::try_parse_from([
            "kiln",
            "new",
            "my-desktop-game",
            "--template",
            "3d-action",
            "--native-only",
        ])
        .unwrap();
        let crate::Command::New { native_only, .. } = parsed.command else {
            panic!("expected New command");
        };
        assert!(native_only);
    }
}
