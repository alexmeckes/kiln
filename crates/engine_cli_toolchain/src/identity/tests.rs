use super::*;

struct Fixture {
    temporary: tempfile::TempDir,
    root: PathBuf,
    sdk: PathBuf,
}
impl Fixture {
    fn new() -> Self {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path().join("project");
        let sdk = temporary.path().join("sdk");
        let fixture = Self {
            temporary,
            root,
            sdk,
        };
        for (name, value) in [
            (
                "Cargo.toml",
                "[workspace]\nmembers=['game','app_native','app_web']\n",
            ),
            ("Cargo.lock", "version = 4\n"),
            (
                "game/Cargo.toml",
                "[package]\nname='game'\nversion='0.1.0'\n",
            ),
            ("game/src/lib.rs", "pub fn game() {}"),
            (
                "app_native/Cargo.toml",
                "[package]\nname='native'\nversion='0.1.0'\n",
            ),
            ("app_native/src/main.rs", "fn main() {}"),
            (
                "app_web/Cargo.toml",
                "[package]\nname='web'\nversion='0.1.0'\n",
            ),
            ("app_web/src/lib.rs", "pub fn main() {}"),
        ] {
            fixture.project(name, value);
        }
        for (name, value) in [
            (
                "Cargo.toml",
                "[workspace]\nmembers=['crates/engine_render','crates/engine_web','crates/engine_core','crates/engine_cli','crates/engine_desktop']\n[workspace.dependencies]\nview={package='engine_render',path='crates/engine_render'}\n",
            ),
            ("Cargo.lock", "version = 4\n"),
            (
                "crates/engine_render/Cargo.toml",
                "[package]\nname='engine_render'\nversion='0.1.0'\n",
            ),
            (
                "crates/engine_render/src/lib.rs",
                "const SHADER: &str = include_str!(\"arena.wgsl\");",
            ),
            ("crates/engine_render/src/arena.wgsl", "shader-one"),
            (
                "crates/engine_web/Cargo.toml",
                "[package]\nname='engine_web'\nversion='0.1.0'\n[dependencies]\nview.workspace=true\n",
            ),
            ("crates/engine_web/src/lib.rs", "pub fn bridge() {}"),
            (
                "crates/engine_core/Cargo.toml",
                "[package]\nname='engine_core'\nversion='0.1.0'\n",
            ),
            ("crates/engine_core/src/lib.rs", "pub fn step() {}"),
            (
                "crates/engine_cli/Cargo.toml",
                "[package]\nname='engine_cli'\nversion='0.1.0'\n",
            ),
            ("crates/engine_cli/src/lib.rs", "pub fn inspect() {}"),
            (
                "crates/engine_desktop/Cargo.toml",
                "[package]\nname='engine_desktop'\nversion='0.1.0'\n",
            ),
            ("crates/engine_desktop/src/lib.rs", "pub fn shell() {}"),
            ("web/app.js", "// studio"),
            ("web/visual-preview.js", "// studio visual preview"),
            ("web/game-host.js", "// shared host"),
            ("web/player.css", "body {color:red}"),
            ("web/progress-panel.js", "// shared save panel"),
        ] {
            fixture.engine(name, value);
        }
        fixture
    }
    fn project(&self, path: &str, source: &str) {
        write(&self.root.join(path), source);
    }
    fn engine(&self, path: &str, source: &str) {
        write(&self.sdk.join(path), source);
    }
    fn observe(&self) -> BuildInputs {
        self.with(BuildProfile::Dev, BTreeMap::new()).unwrap()
    }
    fn manifest(&self) -> Manifest {
        Manifest {
            format_version: 1,
            runtime: Default::default(),
            name: "fixture".into(),
            entry_scene: "scene.json".into(),
            game_crate: "game".into(),
            engine_path: self.sdk.clone(),
            engine_git: None,
            tests: vec![],
            build: Default::default(),
            limits: Default::default(),
        }
    }
    fn with(
        &self,
        profile: BuildProfile,
        environment: BTreeMap<String, Option<String>>,
    ) -> Result<BuildInputs, CliError> {
        observe_with_environment(&self.root, &self.manifest(), profile, environment)
    }
}
fn write(path: &Path, source: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, source).unwrap();
}
fn previous(inputs: &BuildInputs) -> Value {
    serde_json::to_value(inputs).unwrap()
}

#[test]
fn reload_polls_match_fresh_status_across_source_content_and_publication_edits() {
    let fixture = Fixture::new();
    let root = &fixture.root;
    let manifest = toml::to_string(&fixture.manifest()).unwrap();
    fixture.project("engine.toml", &manifest);
    fixture.project("scenes/main.scene.json", "{}");
    fixture.project("scene.json", "{}");
    let polls = std::sync::Mutex::new(super::super::BuildObservations::default());
    let with_content = |root: &Path, mut result: Value| -> Result<Value, CliError> {
        let mut files = BTreeMap::new();
        super::super::source_files(root, root, &mut files, "content", true)?;
        result["content_revision"] =
            json!(super::super::digest(&serde_json::to_vec(&files).unwrap()));
        Ok(result)
    };
    let poll_once = |root: &Path| -> Result<Value, CliError> {
        let (root, manifest) = super::super::manifest(root)?;
        let status = polls
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .status(&root, &manifest)?;
        with_content(&root, status)
    };
    let poll = || {
        let result = poll_once(root).unwrap();
        let fresh = with_content(root, super::super::status(root).unwrap()).unwrap();
        assert_eq!(result, fresh);
        result
    };

    let initial = poll();
    assert_eq!(initial, poll());
    fixture.project("scenes/main.scene.json", "{ }");
    let authored = poll();
    assert_ne!(authored["content_revision"], initial["content_revision"]);
    assert_eq!(
        authored["current_source_hash"],
        initial["current_source_hash"]
    );

    fixture.project("game/src/lib.rs", "pub fn move_() {}");
    let edited = poll();
    for profile in ["dev", "release"] {
        assert_ne!(
            edited["retained_profiles"][profile]["current_source_hash"],
            initial["retained_profiles"][profile]["current_source_hash"]
        );
    }
    fixture.project(
        ".engine/build-status-release.json",
        r#"{"profile":"release","status":"failed"}"#,
    );
    assert_eq!(poll()["retained_profiles"]["release"]["status"], "failed");
    fixture.project("engine.toml", "[[");
    assert_eq!(poll_once(root).unwrap_err().code, "invalid_manifest");
    fixture.project("engine.toml", &manifest);
    fixture.project("game/src/lib.rs", "pub fn game() {}");
    assert_eq!(
        poll()["current_source_hash"],
        initial["current_source_hash"]
    );
    assert!(!root.join(".engine/target").exists());
}

#[test]
fn caller_jobs_do_not_change_identity_but_project_jobs_and_compiler_flags_do() {
    let fixture = Fixture::new();
    let before = fixture.observe();
    for caller in ["1", "2", "64", "invalid"] {
        let observed = fixture
            .with(
                BuildProfile::Dev,
                BTreeMap::from([("CARGO_BUILD_JOBS".into(), Some(caller.into()))]),
            )
            .unwrap();
        assert_eq!(previous(&before), previous(&observed));
    }
    let mut sources = SourceObservation {
        files: before.files.clone(),
        domains: before
            .files
            .keys()
            .map(|key| (key.clone(), domain(key)))
            .collect(),
        boundary: Default::default(),
        settings: super::super::BuildSettings {
            jobs: Some(3),
            ..Default::default()
        },
    };
    let jobs = sources.with_environment(BuildProfile::Dev, BTreeMap::new());
    assert_ne!(before.identities.simulation, jobs.identities.simulation);
    sources.settings = super::super::BuildSettings {
        physics2d: false,
        ..Default::default()
    };
    let physics = sources.with_environment(BuildProfile::Dev, BTreeMap::new());
    assert_ne!(before.identities.simulation, physics.identities.simulation);
    assert_ne!(before.identities.native, physics.identities.native);
    assert_ne!(before.identities.wasm, physics.identities.wasm);
    assert_ne!(
        before.configuration["physics2d"],
        physics.configuration["physics2d"]
    );
    sources.settings = Default::default();
    let flags = sources.with_environment(
        BuildProfile::Dev,
        BTreeMap::from([(
            "RUSTFLAGS".into(),
            Some("--cfg diagnostic_secret_value".into()),
        )]),
    );
    assert_ne!(before.identities.simulation, flags.identities.simulation);
    assert!(
        !serde_json::to_string(&flags)
            .unwrap()
            .contains("diagnostic_secret_value")
    );
}

#[test]
fn invalidation_names_configuration_and_source_changes_without_disclosing_values() {
    let fixture = Fixture::new();
    let before = fixture.observe();
    let id = "a".repeat(64);
    let bytes = serde_json::to_vec(&before).unwrap();
    write(
        &fixture
            .root
            .join(".engine/builds")
            .join(&id)
            .join("inputs.json"),
        std::str::from_utf8(&bytes).unwrap(),
    );
    let saved = json!({"build_id":id,"source_hash":before.source_hash,"profile":"dev",
        "provenance":{"input_hash":digest(&bytes)}});
    fixture.project("game/src/lib.rs", "pub fn changed() {}");
    let after = fixture
        .with(
            BuildProfile::Dev,
            BTreeMap::from([(
                "RUSTFLAGS".into(),
                Some("--cfg diagnostic_secret_value".into()),
            )]),
        )
        .unwrap();
    let changes = super::super::input_changes(&fixture.root, &saved, &after).unwrap();
    assert_eq!(
        changes["changed_inputs"][0]["path"],
        "project/game/src/lib.rs"
    );
    assert_eq!(
        changes["configuration_changes"]["changed_inputs"][0]["key"],
        "environment/RUSTFLAGS"
    );
    assert_eq!(changes["environment_or_policy_changed"], true);
    assert_eq!(changes["previous_configuration_available"], true);
    assert_eq!(changes["remediation"]["command"][5], "dev");
    assert!(!changes.to_string().contains("diagnostic_secret_value"));
    let many = (0..40)
        .map(|i| (format!("input-{i}"), "a".repeat(64)))
        .collect();
    let bounded = super::super::input_difference(&BTreeMap::new(), &many, "key");
    assert_eq!(bounded["total_changed"], 40);
    assert_eq!(bounded["changed_inputs"].as_array().unwrap().len(), 32);
    assert_eq!(bounded["truncated"], true);
}

#[test]
fn one_source_observation_derives_profiles_but_next_observation_reads_edits() {
    let fixture = Fixture::new();
    let manifest = Manifest {
        format_version: 1,
        runtime: Default::default(),
        name: "fixture".into(),
        entry_scene: "scene.json".into(),
        game_crate: "game".into(),
        engine_path: fixture.sdk.clone(),
        engine_git: None,
        tests: vec![],
        build: Default::default(),
        limits: Default::default(),
    };
    let sources = observe_sources(&fixture.root, &manifest).unwrap();
    let dev = sources.with_environment(BuildProfile::Dev, BTreeMap::new());
    let release = sources.with_environment(BuildProfile::Release, BTreeMap::new());
    assert_eq!(previous(&dev), previous(&fixture.observe()));
    assert_eq!(
        previous(&release),
        previous(
            &fixture
                .with(BuildProfile::Release, BTreeMap::new())
                .unwrap()
        )
    );
    assert_eq!(dev.files, release.files);
    assert_ne!(dev.identities.simulation, release.identities.simulation);

    fixture.project("game/src/lib.rs", "pub fn changed_game() {}");
    assert_eq!(
        previous(&dev),
        previous(&sources.with_environment(BuildProfile::Dev, BTreeMap::new()))
    );
    assert_ne!(
        dev.identities.simulation,
        fixture.observe().identities.simulation
    );
}

#[test]
fn editor_renderer_authoring_and_common_edits_have_distinct_effects() {
    let fixture = Fixture::new();
    let before = fixture.observe();
    assert!(before.boundary.fallback_reasons.is_empty());
    assert!(before.boundary.promotions.is_empty());
    fixture.engine("web/app.js", "// changed studio");
    fixture.engine("web/visual-preview.js", "// changed visual preview");
    let editor = fixture.observe();
    assert_eq!(editor.identities.simulation, before.identities.simulation);
    assert_eq!(editor.identities.native, before.identities.native);
    assert_eq!(editor.identities.wasm, before.identities.wasm);
    assert_ne!(editor.identities.editor, before.identities.editor);
    assert_ne!(editor.source_hash, before.source_hash);
    assert_eq!(rebuild_plan(&previous(&before), &editor)["native"], false);
    fixture.engine("crates/engine_render/src/arena.wgsl", "shader-two");
    let render = fixture.observe();
    assert_eq!(render.identities.simulation, editor.identities.simulation);
    assert_eq!(render.identities.native, editor.identities.native);
    assert_ne!(render.identities.wasm, editor.identities.wasm);
    let mut capture_build = previous(&editor);
    assert_eq!(rebuild_plan(&capture_build, &render)["native"], false);
    capture_build["provenance"] = json!({"native_capture":true});
    assert_eq!(rebuild_plan(&capture_build, &render)["native"], true);
    assert_eq!(rebuild_plan(&capture_build, &editor)["native"], false);
    assert_ne!(
        render.identities.presentation,
        editor.identities.presentation
    );
    fixture.engine("web/player.css", "body {color:blue}");
    let style = fixture.observe();
    assert_eq!(style.identities.wasm, render.identities.wasm);
    assert_ne!(
        style.identities.presentation,
        render.identities.presentation
    );
    fixture.engine(
        "crates/engine_cli/src/lib.rs",
        "pub fn inspect() { /* better diagnostic */ }",
    );
    let authoring = fixture.observe();
    assert_eq!(authoring.identities.simulation, style.identities.simulation);
    assert_eq!(authoring.identities.wasm, style.identities.wasm);
    assert_ne!(authoring.identities.authoring, style.identities.authoring);
    assert_ne!(authoring.identities.native, style.identities.native);
    fixture.project("game/src/lib.rs", "pub fn game() { /* changed rule */ }");
    let game = fixture.observe();
    assert_ne!(game.identities.simulation, authoring.identities.simulation);
    assert_ne!(game.identities.authoring, authoring.identities.authoring);
    assert_ne!(game.identities.native, authoring.identities.native);
    assert_ne!(game.identities.wasm, authoring.identities.wasm);
    assert_eq!(
        rebuild_plan(&previous(&authoring), &game)["simulation_compatible"],
        false
    );
}

#[test]
fn host_driver_edits_reach_native_and_wasm_but_not_simulation_unless_a_game_links_it() {
    let fixture = Fixture::new();
    fixture.engine(
        "crates/engine_platform_host/Cargo.toml",
        "[package]\nname='engine_platform_host'\nversion='0.1.0'\n",
    );
    fixture.engine("crates/engine_platform_host/src/lib.rs", "pub fn pump() {}");
    // Authoring and browser-binding crates link the driver; neither promotes it.
    let host = "host={package='engine_platform_host',path='../engine_platform_host'}\n";
    fixture.engine(
        "crates/engine_cli/Cargo.toml",
        &format!("[package]\nname='engine_cli'\nversion='0.1.0'\n[dependencies]\n{host}"),
    );
    fixture.engine(
        "crates/engine_web/Cargo.toml",
        &format!("[package]\nname='engine_web'\nversion='0.1.0'\n[dependencies]\nview.workspace=true\n{host}"),
    );
    let before = fixture.observe();
    assert!(before.boundary.fallback_reasons.is_empty());
    assert!(before.boundary.promotions.is_empty());

    fixture.engine(
        "crates/engine_platform_host/src/lib.rs",
        "pub fn pump() { /* journal a reward */ }",
    );
    let edited = fixture.observe();
    assert_eq!(edited.identities.simulation, before.identities.simulation);
    assert_eq!(edited.identities.authoring, before.identities.authoring);
    assert_ne!(edited.identities.native, before.identities.native);
    assert_ne!(edited.identities.wasm, before.identities.wasm);
    assert_ne!(edited.source_hash, before.source_hash);
    let plan = rebuild_plan(&previous(&before), &edited);
    assert_eq!(plan["simulation_compatible"], true);
    assert_eq!(plan["authoring_compatible"], true);
    assert_eq!(
        (plan["native"].clone(), plan["wasm"].clone()),
        (true.into(), true.into())
    );
    assert!(edited.boundary.promotions.is_empty());

    // The driver is not simulation: the other domains still behave as before.
    fixture.engine(
        "crates/engine_core/src/lib.rs",
        "pub fn step() { /* rule */ }",
    );
    let common = fixture.observe();
    assert_ne!(common.identities.simulation, edited.identities.simulation);

    // A game crate that links the driver compiles it into its factory: the driver then
    // belongs to the simulation identity, and the promotion is recorded.
    fixture.project(
        "game/Cargo.toml",
        "[package]\nname='game'\nversion='0.1.0'\n[dependencies]\nhost={package='engine_platform_host',path='../../sdk/crates/engine_platform_host'}\n",
    );
    let linked = fixture.observe();
    assert_eq!(
        linked.boundary.promotions,
        ["host_dependency:project/game:host"]
    );
    fixture.engine(
        "crates/engine_platform_host/src/lib.rs",
        "pub fn pump() { /* journal two rewards */ }",
    );
    let relinked = fixture.observe();
    assert_ne!(relinked.identities.simulation, linked.identities.simulation);

    // The promotion is transitive like the others: once a game consumes the authoring
    // crate, that crate's edge to the driver promotes it too.
    let second = Fixture::new();
    second.engine(
        "crates/engine_platform_host/Cargo.toml",
        "[package]\nname='engine_platform_host'\nversion='0.1.0'\n",
    );
    second.engine("crates/engine_platform_host/src/lib.rs", "pub fn pump() {}");
    second.engine(
        "crates/engine_cli/Cargo.toml",
        &format!("[package]\nname='engine_cli'\nversion='0.1.0'\n[dependencies]\n{host}"),
    );
    second.project(
        "game/Cargo.toml",
        "[package]\nname='game'\nversion='0.1.0'\n[dependencies]\ncli={package='engine_cli',path='../../sdk/crates/engine_cli'}\n",
    );
    let chained = second.observe();
    assert!(
        chained
            .boundary
            .promotions
            .iter()
            .any(|entry| entry.starts_with("host_dependency:sdk/crates/engine_cli:")),
        "{:?}",
        chained.boundary.promotions
    );
}

#[test]
fn desktop_consumers_only_promote_cli_sources_they_actually_use() {
    let fixture = Fixture::new();
    fixture.engine(
        "crates/engine_android/Cargo.toml",
        "[package]\nname='engine_android'\nversion='0.1.0'\n[dependencies]\nengine_desktop={path='../engine_desktop'}",
    );
    let original = fixture.observe();
    fixture.engine(
        "crates/engine_cli/src/lib.rs",
        "pub fn inspect_updated() {}",
    );
    let edited = fixture.observe();
    assert_eq!(edited.identities.simulation, original.identities.simulation);
    assert_eq!(edited.identities.wasm, original.identities.wasm);
    assert_ne!(edited.identities.authoring, original.identities.authoring);
    assert_ne!(edited.identities.native, original.identities.native);
    assert_ne!(edited.source_hash, original.source_hash);

    fixture.engine(
        "crates/engine_desktop/src/lib.rs",
        "pub fn shell_updated() {}",
    );
    assert_ne!(
        fixture.observe().identities.simulation,
        edited.identities.simulation
    );

    // A cross-crate module can compile sibling files without any Cargo edge.
    fixture.engine("crates/engine_cli/src/shared.rs", "mod nested;");
    fixture.engine("crates/engine_cli/src/nested.rs", "pub fn first() {}");
    fixture.engine(
        "crates/engine_desktop/src/lib.rs",
        r#"include!("../../engine_cli/src/shared.rs");"#,
    );
    let included = fixture.observe();
    fixture.engine("crates/engine_cli/src/nested.rs", "pub fn updated() {}");
    assert_ne!(
        fixture.observe().identities.simulation,
        included.identities.simulation
    );

    fixture.engine("crates/engine_desktop/src/lib.rs", "pub fn shell() {}");
    // If desktop itself begins depending on the CLI, promote the entire crate.
    fixture.engine(
        "crates/engine_desktop/Cargo.toml",
        "[package]\nname='engine_desktop'\nversion='0.1.0'\n[dependencies]\ntools={package='engine_cli',path='../engine_cli'}",
    );
    let linked = fixture.observe();
    fixture.engine("crates/engine_cli/src/lib.rs", "pub fn inspect_again() {}");
    assert_ne!(
        fixture.observe().identities.simulation,
        linked.identities.simulation
    );
}

#[test]
fn cargo_targets_and_conditional_modules_cannot_hide_cli_sources() {
    assert_eq!(
        rust_includes(
            r#"#[cfg_attr(path="predicate", helper(path="other"), cfg_attr(unix, path="child.rs"))] mod child;"#
        ),
        vec![Some("child.rs".into())]
    );
    let fixture = Fixture::new();
    fixture.engine("crates/engine_cli/src/other.rs", "pub fn original() {}");
    fixture.engine("crates/engine_core/src/lib.rs",
        r#"#[cfg_attr(all(unix, not(test)), path = "../../engine_cli/src/other.rs")] mod selected;"#);
    let conditional = fixture.observe();
    assert!(
        conditional
            .boundary
            .fallback_reasons
            .iter()
            .any(|reason| reason.starts_with("cross_crate_authoring_include:"))
    );
    fixture.engine("crates/engine_cli/src/other.rs", "pub fn updated() {}");
    assert_ne!(
        fixture.observe().identities.simulation,
        conditional.identities.simulation
    );

    fixture.engine("crates/engine_core/src/lib.rs", "pub fn core() {}");
    fixture.engine(
        "crates/engine_core/Cargo.toml",
        "[package]\nname='engine_core'\nversion='0.1.0'\n[lib]\npath='../engine_cli/src/other.rs'",
    );
    let external = fixture.observe();
    assert!(
        external
            .boundary
            .fallback_reasons
            .iter()
            .any(|reason| reason.starts_with("external_cargo_target:"))
    );
    fixture.engine("crates/engine_cli/src/other.rs", "pub fn final_edit() {}");
    assert_ne!(
        fixture.observe().identities.simulation,
        external.identities.simulation
    );
}

#[test]
fn common_alias_target_and_workspace_edges_promote_the_render_boundary() {
    let fixture = Fixture::new();
    fixture.engine("crates/engine_core/Cargo.toml", "[package]\nname='engine_core'\nversion='0.1.0'\n[target.'cfg(windows)'.dev-dependencies]\nview.workspace=true\n");
    let before = fixture.observe();
    assert!(
        before
            .boundary
            .promotions
            .iter()
            .any(|reason| reason.starts_with("renderer_dependency:"))
    );
    fixture.engine("crates/engine_render/src/arena.wgsl", "changed");
    assert_ne!(
        before.identities.simulation,
        fixture.observe().identities.simulation
    );
}

#[test]
fn direct_path_alias_and_game_web_edges_cannot_hide_render_dependencies() {
    for dependency in [
        "alias={path='../../sdk/crates/engine_render'}",
        "view={package='engine_web',version='0.1'}",
    ] {
        let fixture = Fixture::new();
        fixture.project(
            "game/Cargo.toml",
            &format!(
                "[package]\nname='game'\nversion='0.1.0'\n[build-dependencies]\n{dependency}\n"
            ),
        );
        let before = fixture.observe();
        fixture.engine("crates/engine_render/src/arena.wgsl", "changed");
        assert_ne!(
            before.identities.simulation,
            fixture.observe().identities.simulation
        );
    }
}

#[test]
fn cli_dependencies_are_allowed_only_through_authoring_or_native_wrapper() {
    let fixture = Fixture::new();
    fixture.project(
        "app_native/Cargo.toml",
        "[package]\nname='native'\nversion='0.1.0'\n[dependencies]\nengine_cli={version='0.1'}\n",
    );
    let before = fixture.observe();
    fixture.engine("crates/engine_cli/src/lib.rs", "changed cli");
    assert_eq!(
        before.identities.simulation,
        fixture.observe().identities.simulation
    );
    fixture.project("game/Cargo.toml", "[package]\nname='game'\nversion='0.1.0'\n[dependencies]\nother={package='engine_cli',version='0.1'}\n");
    let direct = fixture.observe();
    fixture.engine("crates/engine_cli/src/lib.rs", "changed cli again");
    assert_ne!(
        direct.identities.simulation,
        fixture.observe().identities.simulation
    );
}

#[test]
fn literal_includes_add_non_code_inputs_and_promote_excluded_consumers() {
    let fixture = Fixture::new();
    fixture.project("game/src/lib.rs", "const DATA:&[u8]=include_bytes!(\"../rules.data\"); const EDITOR:&str=include_str!(\"../../../sdk/web/app.js\");");
    fixture.project("game/rules.data", "one");
    let before = fixture.observe();
    assert_eq!(before.files["project/game/rules.data"], digest(b"one"));
    fixture.engine("web/app.js", "changed editor");
    let editor = fixture.observe();
    assert_ne!(before.identities.simulation, editor.identities.simulation);
    fixture.project("game/rules.data", "two");
    assert_ne!(
        editor.identities.simulation,
        fixture.observe().identities.simulation
    );
}

#[test]
fn runtime_build_scripts_and_complex_includes_disable_every_exclusion() {
    for source in [
        "const DATA:&str=include_str!(concat!(env!(\"OUT_DIR\"),\"/generated.rs\"));",
        "pub fn game() {}",
    ] {
        let fixture = Fixture::new();
        fixture.project("game/src/lib.rs", source);
        if !source.contains("include_str!") {
            fixture.project("game/build.rs", "fn main() {}");
        }
        let before = fixture.observe();
        assert!(!before.boundary.fallback_reasons.is_empty());
        fixture.engine("web/app.js", "changed editor");
        assert_ne!(
            before.identities.simulation,
            fixture.observe().identities.simulation
        );
    }
}

#[test]
fn source_inventory_lock_environment_profile_and_shared_js_are_guarded() {
    let fixture = Fixture::new();
    let before = fixture.observe();
    let mut inventory = BTreeMap::new();
    source_files(
        &fixture.root,
        &fixture.root,
        &mut inventory,
        "project",
        false,
    )
    .unwrap();
    source_files(
        &fixture.sdk,
        &fixture.sdk.join("crates"),
        &mut inventory,
        "sdk",
        false,
    )
    .unwrap();
    source_files(
        &fixture.sdk,
        &fixture.sdk.join("web"),
        &mut inventory,
        "sdk",
        false,
    )
    .unwrap();
    for (key, value) in normalize_keys(inventory) {
        assert_eq!(before.files[&key], value);
    }
    fixture.project("Cargo.lock", "version=4\n#changed");
    let lock = fixture.observe();
    assert_ne!(before.identities.simulation, lock.identities.simulation);
    let env = fixture
        .with(
            BuildProfile::Dev,
            BTreeMap::from([("RUSTFLAGS".into(), Some("-Copt-level=1".into()))]),
        )
        .unwrap();
    assert_ne!(lock.identities.simulation, env.identities.simulation);
    let release = fixture
        .with(BuildProfile::Release, BTreeMap::new())
        .unwrap();
    assert_ne!(lock.identities.simulation, release.identities.simulation);
    fixture.engine("web/game-host.js", "import './app.js';");
    let shared = fixture.observe();
    fixture.engine("web/app.js", "changed imported editor");
    assert_ne!(
        shared.identities.simulation,
        fixture.observe().identities.simulation
    );
}

#[test]
fn large_sdk_scan_matches_serial_inventory_and_rejects_changed_bytes() {
    let fixture = Fixture::new();
    for index in 0..160 {
        fixture.engine(
            &format!("crates/engine_core/src/part_{index}.rs"),
            &format!("const PART: u32 = {index};"),
        );
    }
    let directory = fixture.sdk.join("crates");
    let mut expected = BTreeMap::new();
    let mut plain_rust = BTreeSet::new();
    super::super::visit_source_files(
        &fixture.sdk,
        &directory,
        &mut expected,
        "sdk",
        false,
        &mut |ext, bytes, hash| {
            if inventory::has_no_directives(ext, bytes) {
                plain_rust.insert(hash.to_owned());
            }
        },
    )
    .unwrap();
    let mut actual = BTreeMap::new();
    let mut inspected = inventory::DirectiveIndex::new();
    inventory::sdk_crates(&fixture.sdk, &directory, &mut actual, Some(&mut inspected)).unwrap();
    assert_eq!(actual, expected);
    let absent = inspected
        .iter()
        .filter(|(_, hints)| matches!(hints, inventory::Directives::Absent))
        .map(|(hash, _)| hash.clone())
        .collect::<BTreeSet<_>>();
    assert_eq!(absent, plain_rust);
    let observation = NativeObservation::resolve(&fixture.root, &fixture.manifest()).unwrap();
    observation.verify().unwrap();
    fixture.engine(
        "crates/engine_core/src/part_131.rs",
        "const PART: u32 = 132;",
    );
    assert_eq!(
        observation.verify().unwrap_err().code,
        "build_inputs_changed"
    );
    let oversized = fixture.sdk.join("crates/engine_core/src/oversized.rs");
    fs::File::create(oversized)
        .unwrap()
        .set_len(MAX_SOURCE_BYTES + 1)
        .unwrap();
    assert_eq!(observation.verify().unwrap_err().code, "size_limit");
}

#[test]
fn indexed_includes_use_the_consumers_directory_and_recheck_source_content() {
    let fixture = Fixture::new();
    let original = r#"include_bytes!("old.data");"#;
    for group in ["first", "second"] {
        let dir = format!("crates/engine_core/src/{group}");
        fixture.engine(&format!("{dir}/module.rs"), original);
        fixture.engine(&format!("{dir}/old.data"), group);
    }
    let many = original.repeat(9);
    fixture.engine("crates/engine_core/src/second/many.rs", &many);
    let (root, sdk) = observation_roots(&fixture.root, &fixture.manifest()).unwrap();
    let mut index = inventory::DirectiveIndex::new();
    let inventory = source_inventory(&root, &sdk, Some(&mut index)).unwrap();
    assert!(matches!(
        index.get(&digest(original.as_bytes())),
        Some(inventory::Directives::Parsed(_))
    ));
    assert!(!index.contains_key(&digest(many.as_bytes())));

    let resolve = |hints: &inventory::DirectiveIndex, resolution: &mut Resolution<'_>| {
        let mut files = inventory.clone();
        let mut domains = files.keys().map(|key| (key.clone(), domain(key))).collect();
        let mut boundary = BoundaryEvidence::default();
        include_closure(
            &root,
            &sdk,
            &mut files,
            &mut domains,
            &mut boundary,
            hints,
            resolution,
        )?;
        Ok::<_, CliError>((files, domains, serde_json::to_value(boundary).unwrap()))
    };
    let expected = resolve(&Default::default(), &mut Resolution::default()).unwrap();
    assert_eq!(
        resolve(&index, &mut Resolution::default()).unwrap(),
        expected
    );
    for group in ["first", "second"] {
        assert_eq!(
            expected.0[&format!("sdk/crates/engine_core/src/{group}/old.data")],
            digest(group.as_bytes())
        );
    }
    fixture.engine(
        "crates/engine_core/src/first/module.rs",
        r#"include_bytes!("new.data");"#,
    );
    fixture.engine("crates/engine_core/src/first/new.data", "replacement");
    let changed = resolve(&index, &mut Resolution::default()).unwrap();
    assert_eq!(
        changed,
        resolve(&Default::default(), &mut Resolution::default()).unwrap()
    );
    assert_eq!(
        changed.0["sdk/crates/engine_core/src/first/new.data"],
        digest(b"replacement")
    );
    assert!(
        !changed
            .0
            .contains_key("sdk/crates/engine_core/src/first/old.data")
    );
    let mut paths = recheck::DependencyPaths::default();
    let error = resolve(
        &index,
        &mut Resolution {
            plan: Some(&mut paths),
        },
    )
    .unwrap_err();
    assert_eq!(error.code, "build_inputs_changed");
}

#[cfg(windows)]
#[test]
fn absolute_paths_match_canonical_windows_roots_without_escaping_them() {
    let temporary = tempfile::tempdir().unwrap();
    for directory in ["game", "sdk/crates/core"] {
        fs::create_dir_all(temporary.path().join(directory)).unwrap();
    }
    let base = fs::canonicalize(temporary.path()).unwrap();
    let (root, sdk) = (base.join("game"), base.join("sdk"));
    let plain = base.to_str().unwrap().trim_start_matches(r"\\?\");
    for spelled in [
        format!("{}/sdk/crates/core", plain.replace('\\', "/")),
        format!(r"{plain}\sdk\crates\..\crates\core"),
    ] {
        assert_eq!(
            super::check_path(Path::new(&spelled), &root, &sdk).unwrap(),
            sdk.join(r"crates\core")
        );
    }
    for outside in ["sdk/../outside", "sdk-other"] {
        let path = format!("{}/{outside}", plain.replace('\\', "/"));
        assert_eq!(
            super::check_path(Path::new(&path), &root, &sdk)
                .unwrap_err()
                .code,
            "source_outside_root"
        );
    }
    let share = super::match_verbatim(Path::new("//server/share/sdk"), &root, &sdk);
    assert_eq!(share, Path::new(r"\\?\UNC\server\share\sdk"));
}

#[test]
fn includes_refuse_external_paths_and_symlinks() {
    let fixture = Fixture::new();
    write(&fixture.temporary.path().join("outside.data"), "untracked");
    fixture.project(
        "game/src/lib.rs",
        "const DATA:&str=include_str!(\"../../../outside.data\");",
    );
    assert_eq!(
        fixture
            .with(BuildProfile::Dev, BTreeMap::new())
            .unwrap_err()
            .code,
        "source_outside_root"
    );
    #[cfg(unix)]
    {
        fixture.project(
            "game/src/lib.rs",
            "const DATA:&str=include_str!(\"../linked.data\");",
        );
        std::os::unix::fs::symlink(
            fixture.sdk.join("web/app.js"),
            fixture.root.join("game/linked.data"),
        )
        .unwrap();
        assert_eq!(
            fixture
                .with(BuildProfile::Dev, BTreeMap::new())
                .unwrap_err()
                .code,
            "source_symlink"
        );
    }
}

#[test]
fn literal_parser_ignores_comments_and_strings_and_understands_raw_literals() {
    let source = r###"// include_str!("fake")
/* nested /* include!(dynamic!()) */ comment */
const S:&str="include_bytes!(malformed)";
include_str!("one.data"); include_bytes!(r#"two.data"#,); include!(concat!("three", ".rs"));
"###;
    assert_eq!(
        rust_includes(source),
        vec![Some("one.data".into()), Some("two.data".into()), None]
    );
}

#[test]
fn include_windows_preserve_overlaps_literals_and_conservative_fallbacks() {
    for (source, expected) in [
        (
            r###"#[path = r##"é/模块.rs"##] mod child;
                include!(include_str!("inner.rs"));
                include_bytes! /* comment */ (r#"tail.bin"#,);"###,
            vec![Some("é/模块.rs"), None, Some("inner.rs"), Some("tail.bin")],
        ),
        (
            r###"let path = "include!(fake)"; let r = r##"#[path="fake"]"##;
                # /* gap */ [path /* gap */ = "real.rs"] mod real;
                include_str!("one\u002edata"); include_str!("bad\x2edata");"###,
            vec![Some("real.rs"), Some("one.data"), None],
        ),
        (
            "include_str!(\"bad\npath\"); include!(dynamic!());",
            vec![None, None],
        ),
        ("include_str!(\"unterminated", vec![None]),
    ] {
        assert_eq!(
            rust_includes(source),
            expected
                .into_iter()
                .map(|value| value.map(str::to_owned))
                .collect::<Vec<_>>(),
            "{source}"
        );
    }
    // Disjoint windows must not combine into a fabricated include or path.
    assert_eq!(
        rust_includes(
            "include a b c d e ignored ! (\"fake\"); # a b c d e ignored [path=\"fake\"]; include!(\"real\");"
        ),
        vec![Some("real".into())]
    );
}

#[test]
fn include_prefilter_skips_ordinary_names_and_preserves_macro_tokens() {
    assert!(!may_have_rust_include(
        "fn include_runtime() { let included_assets = include_str_count + include_bytes_loaded; }"
    ));
    for source in [
        r#"include !("data.bin")"#,
        "include_bytes // comment\n !(\"data.bin\")",
        r#"include_str /* outer /* nested */ */ !("data.bin")"#,
        r#"r#include_str!'x'("data.bin")"#,
        r#"include_bytes'é' !("data.bin")"#,
        r#"tokens!(cfg_attr(feature = "included", path = "data.bin"))"#,
    ] {
        assert_eq!(
            rust_includes(source),
            vec![Some("data.bin".into())],
            "{source}"
        );
    }
}

#[test]
fn path_attribute_prefilter_keeps_lexer_whitespace_and_skipped_tokens() {
    assert!(!may_have_rust_include(
        "#[cfg_attr(feature = \"serde\", derive(Serialize))] fn include_runtime(path: &Path) {}"
    ));
    for source in [
        "# [ path = \"child.rs\"] mod child;",
        "#/*outer /*nested*/ */[path=\"child.rs\"] mod child;",
        "#[// comment\npath=\"child.rs\"] mod child;",
        // Character literals are skipped by the existing lexical contract even
        // in text that the Rust compiler itself would not admit as an attribute.
        "#'x'[path=\"child.rs\"]",
        "#['é'path=\"child.rs\"]",
        "#[cfg_attr(unix, path /* gap */ = \"child.rs\")]",
        "#[cfg_attr(unix, path 'é' = \"child.rs\")]",
    ] {
        assert_eq!(
            rust_includes(source),
            vec![Some("child.rs".into())],
            "{source}"
        );
    }
    assert!(rust_includes("#[derive(Debug)] struct Path { path: String }").is_empty());
}

#[test]
fn deferred_javascript_literals_preserve_import_and_regex_decisions() {
    assert_eq!(
        javascript_imports(
            r#"const text = "import 'fake'";
            if (ready) /"/.test(value); import "./a\u002ejs";
            export { x } from './b.js'; import(`./c.js`); import('./d.js', {});"#
        ),
        ["./a.js", "./b.js", "./c.js", "./d.js"].map(|value| Some(value.into()))
    );
    for source in [
        "import(`./${name}.js`)",
        r"import('./bad\x2ejs')",
        "import(unknown)",
    ] {
        assert_eq!(javascript_imports(source), vec![None], "{source}");
    }
}

#[test]
fn ordinary_rust_file_can_gain_transitive_non_rust_includes() {
    let fixture = Fixture::new();
    let plain = fixture.observe();
    fixture.project("game/src/lib.rs", "include!(\"generated.data\");");
    fixture.project("game/src/generated.data", "include_bytes!(\"asset.bin\");");
    fixture.project("game/src/asset.bin", "one");
    let included = fixture.observe();
    assert!(included.files.contains_key("project/game/src/asset.bin"));
    fixture.project("game/src/asset.bin", "two");
    assert_ne!(
        included.identities.simulation,
        fixture.observe().identities.simulation
    );
    fixture.project("game/src/lib.rs", "pub fn game() {}");
    assert_eq!(plain.source_hash, fixture.observe().source_hash);
}

#[test]
fn each_source_observation_rechecks_bytes_inventory_and_include_existence() {
    let fixture = Fixture::new();
    fixture.project(
        "game/src/lib.rs",
        "const DATA: &str = include_str!(\"rules.data\");",
    );
    fixture.project("game/src/rules.data", "first");
    let before = fixture.observe();
    let path = fixture.root.join("game/src/rules.data");
    let metadata = fs::metadata(&path).unwrap();
    fs::write(&path, b"other").unwrap();
    fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_times(fs::FileTimes::new().set_modified(metadata.modified().unwrap()))
        .unwrap();
    assert_eq!(fs::metadata(&path).unwrap().len(), metadata.len());
    assert_eq!(
        fs::metadata(&path).unwrap().modified().unwrap(),
        metadata.modified().unwrap()
    );
    let edited = fixture.observe();
    assert_ne!(edited.source_hash, before.source_hash);
    assert_ne!(edited.identities.simulation, before.identities.simulation);
    fixture.project("game/src/added.rs", "pub const ADDED: u32 = 1;");
    let added = fixture.observe();
    assert_ne!(added.source_hash, edited.source_hash);
    fs::remove_file(fixture.root.join("game/src/added.rs")).unwrap();
    assert_eq!(fixture.observe().source_hash, edited.source_hash);
    fs::remove_file(&path).unwrap();
    assert_eq!(
        fixture
            .with(BuildProfile::Dev, BTreeMap::new())
            .unwrap_err()
            .code,
        "io_error"
    );
    fixture.project("game/src/rules.data", "first");
    assert_eq!(fixture.observe().source_hash, before.source_hash);
}

#[test]
fn unversioned_previous_build_requires_rebuild_and_rejects_compatibility() {
    let current = Fixture::new().observe();
    let plan = rebuild_plan(&json!({"source_hash":current.source_hash}), &current);
    assert_eq!(plan["native"], true);
    assert_eq!(plan["wasm"], true);
    assert_eq!(plan["simulation_compatible"], false);
    assert_eq!(plan["authoring_compatible"], false);
}

#[test]
fn repository_boundaries_remain_available_without_opaque_source_generators() {
    let fixture = Fixture::new();
    let sdk = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap();
    let inputs = observe_with_environment(
        &fixture.root,
        &Manifest {
            format_version: 1,
            runtime: Default::default(),
            name: "repository-boundary".into(),
            entry_scene: "scene.json".into(),
            game_crate: "game".into(),
            engine_path: sdk,
            engine_git: None,
            tests: vec![],
            build: Default::default(),
            limits: Default::default(),
        },
        BuildProfile::Dev,
        BTreeMap::new(),
    )
    .unwrap();
    println!(
        "observed_files={} boundary={}",
        inputs.files.len(),
        serde_json::to_string(&inputs.boundary).unwrap()
    );
    assert!(
        inputs.boundary.fallback_reasons.is_empty(),
        "{:?}",
        inputs.boundary.fallback_reasons
    );
    // Mobile hosts consume desktop, so only desktop's actual outgoing edges
    // follow that promotion. CLI-only dependencies must not join the closure.
    // Desktop now directly consumes the platform host; that real edge remains
    // conservatively promoted (the broader I12 boundary is tracked as EI-492).
    let mut promotions = inputs.boundary.promotions;
    promotions.sort();
    assert_eq!(
        promotions,
        [
            "authoring_dependency:sdk/crates/engine_android:engine_desktop",
            "authoring_dependency:sdk/crates/engine_ios:engine_desktop",
            "authoring_dependency:sdk/crates/engine_ios_scene:engine_desktop",
            "host_dependency:sdk/crates/engine_desktop:engine_platform_host",
            "renderer_dependency:sdk/crates/engine_desktop:engine_render",
        ]
    );
}

#[test]
fn explicit_module_paths_and_quoted_chars_do_not_hide_dependencies() {
    let fixture = Fixture::new();
    fixture.project(
        "game/src/lib.rs",
        "const QUOTE:char='\"'; #[path=\"../logic.generated\"] mod logic;",
    );
    fixture.project(
        "game/logic.generated",
        "const DATA:&str=include_str!(\"rules.data\");",
    );
    fixture.project("game/rules.data", "one");
    let before = fixture.observe();
    assert!(before.files.contains_key("project/game/logic.generated"));
    fixture.project("game/rules.data", "two");
    assert_ne!(
        before.identities.simulation,
        fixture.observe().identities.simulation
    );
}

#[test]
fn authoring_build_scripts_local_macros_and_dynamic_shared_imports_use_fallback() {
    for source in ["authoring_build", "macro", "dynamic_js"] {
        let fixture = Fixture::new();
        match source {
            "authoring_build" => fixture.engine("crates/engine_cli/build.rs", "fn main() {}"),
            "macro" => fixture.project(
                "game/Cargo.toml",
                "[package]\nname='game'\nversion='0.1'\n[lib]\nproc-macro=true\n",
            ),
            _ => fixture.engine(
                "web/game-host.js",
                "async function load(name) { return import(name); }",
            ),
        }
        let before = fixture.observe();
        assert!(!before.boundary.fallback_reasons.is_empty());
        fixture.engine("crates/engine_render/src/arena.wgsl", "changed renderer");
        assert_ne!(
            before.identities.simulation,
            fixture.observe().identities.simulation
        );
    }
}

#[test]
fn packaged_binary_assets_are_observed_and_transitive_authoring_edges_promote_renderer() {
    let fixture = Fixture::new();
    fixture.engine("web/font.woff2", "binary-one");
    let before = fixture.observe();
    assert!(before.files.contains_key("sdk/web/font.woff2"));
    fixture.engine("web/font.woff2", "binary-two");
    assert_ne!(before.source_hash, fixture.observe().source_hash);
    fixture.project(
        "game/Cargo.toml",
        "[package]\nname='game'\nversion='0.1'\n[dependencies]\nengine_cli='0.1'\n",
    );
    fixture.engine(
        "crates/engine_cli/Cargo.toml",
        "[package]\nname='engine_cli'\nversion='0.1'\n[dependencies]\nengine_render='0.1'\n",
    );
    let consumer = fixture.observe();
    fixture.engine("crates/engine_render/src/arena.wgsl", "changed shader");
    assert_ne!(
        consumer.identities.simulation,
        fixture.observe().identities.simulation
    );
}

#[test]
fn transitive_sdk_path_dependencies_are_added_to_the_observed_source_closure() {
    let fixture = Fixture::new();
    fixture.project("game/Cargo.toml", "[package]\nname='game'\nversion='0.1'\n[dependencies]\nalias={path='../../sdk/support/extra'}\n");
    fixture.engine(
        "support/extra/Cargo.toml",
        "[package]\nname='extra'\nversion='0.1'\n[dependencies]\nnext={path='../next'}\n",
    );
    fixture.engine("support/extra/src/lib.rs", "pub fn extra() {}");
    fixture.engine(
        "support/next/Cargo.toml",
        "[package]\nname='next'\nversion='0.1'\n",
    );
    fixture.engine("support/next/src/lib.rs", "pub fn next() {}");
    let before = fixture.observe();
    assert!(before.files.contains_key("sdk/support/next/src/lib.rs"));
    assert!(before.boundary.fallback_reasons.is_empty());
    fixture.engine("support/next/src/lib.rs", "pub fn next() { /* changed */ }");
    assert_ne!(
        before.identities.simulation,
        fixture.observe().identities.simulation
    );
}

#[test]
fn native_rechecks_pin_source_bytes_inventory_config_and_external_dependencies() {
    let fixture = Fixture::new();
    fixture.project("game/Cargo.toml", "[package]\nname='game'\nversion='0.1'\n[dependencies]\nhelper={path='../../sdk/support/helper'}\n");
    fixture.engine(
        "support/helper/Cargo.toml",
        "[package]\nname='helper'\nversion='0.1'\n",
    );
    fixture.engine(
        "support/helper/src/lib.rs",
        "include_str!(\"settings.data\");",
    );
    fixture.engine("support/helper/src/settings.data", "123");
    let manifest = fixture.manifest();
    let observed = NativeObservation::resolve(&fixture.root, &manifest).unwrap();
    assert_eq!(
        previous(&observed.inputs),
        previous(&observe(&fixture.root, &manifest, BuildProfile::Dev).unwrap())
    );
    fixture.project("scene.json", "content edited independently");
    observed.verify().unwrap();
    let literal = fixture.sdk.join("support/helper/src/settings.data");
    let modified = fs::metadata(&literal).unwrap().modified().unwrap();
    fs::write(&literal, "456").unwrap();
    fs::File::options()
        .write(true)
        .open(&literal)
        .unwrap()
        .set_times(fs::FileTimes::new().set_modified(modified))
        .unwrap();
    assert_eq!(observed.verify().unwrap_err().code, "build_inputs_changed");
    fs::write(&literal, "123").unwrap();
    for path in [
        fixture.sdk.join("support/helper/src/new.rs"),
        fixture.root.join(".cargo/config.toml"),
        fixture.root.join("game/build.rs"),
    ] {
        write(&path, "");
        assert_eq!(
            observed.verify().unwrap_err().code,
            "build_inputs_changed",
            "{}",
            path.display()
        );
        fs::remove_file(path).unwrap();
    }
    observed.verify().unwrap();
    fs::remove_file(literal).unwrap();
    assert!(observed.verify().is_err());
}

#[cfg(unix)]
#[test]
fn native_recheck_revalidates_hidden_segments_before_parent_traversal() {
    let fixture = Fixture::new();
    fixture.project("game/src/lib.rs", "include_str!(\".jump/../rules.data\");");
    fixture.project("game/src/rules.data", "fixed");
    let hidden = fixture.root.join("game/src/.jump");
    fs::create_dir(&hidden).unwrap();
    let observed = NativeObservation::resolve(&fixture.root, &fixture.manifest()).unwrap();
    observed.verify().unwrap();
    fs::remove_dir(&hidden).unwrap();
    std::os::unix::fs::symlink(&fixture.sdk, hidden).unwrap();
    assert_eq!(observed.verify().unwrap_err().code, "source_symlink");
}

#[test]
fn regex_quotes_do_not_hide_shared_imports_and_url_suffixes_resolve_source() {
    let fixture = Fixture::new();
    fixture.engine(
        "web/game-host.js",
        "const quote = /\"/; import './app.js?version=one#module';",
    );
    let before = fixture.observe();
    assert!(before.boundary.fallback_reasons.is_empty());
    fixture.engine("web/app.js", "changed editor import");
    assert_ne!(
        before.identities.simulation,
        fixture.observe().identities.simulation
    );
    fixture.engine(
        "web/game-host.js",
        "if (enabled) {} /\"/.test(value); import './app.js';",
    );
    assert!(
        !fixture.observe().boundary.fallback_reasons.is_empty(),
        "ambiguous statement/expression slash must not silently hide imports"
    );
}

/// Compare observations from retained before/after test executables on identical
/// live sources. Digests cover all inputs, identities, promotions and fallbacks.
#[test]
#[ignore = "requires ENGINE_SETUP_BENCH_PROJECT; read-only source benchmark"]
fn source_observation_benchmark() {
    let (root, manifest) = super::super::manifest(&PathBuf::from(
        std::env::var_os("ENGINE_SETUP_BENCH_PROJECT").unwrap(),
    ))
    .unwrap();
    let mut samples = Vec::new();
    let mut profile_samples = Vec::new();
    let mut expected = None;
    let mut expected_release = None;
    for _ in 0..6 {
        let started = std::time::Instant::now();
        let sources = observe_sources(&root, &manifest).unwrap();
        let seconds = started.elapsed().as_secs_f64();
        let profiles_started = std::time::Instant::now();
        let inputs = sources.for_profile(BuildProfile::Dev);
        let release = sources.for_profile(BuildProfile::Release);
        profile_samples.push(profiles_started.elapsed().as_secs_f64());
        let release_identity = hash(previous(&release));
        assert_eq!(
            expected_release.get_or_insert(release_identity.clone()),
            &release_identity
        );
        let identity = hash(serde_json::to_value(&inputs).unwrap());
        if let Some(expected) = &expected {
            assert_eq!(&identity, expected);
        }
        expected = Some(identity);
        samples.push(seconds);
    }
    let resolved = NativeObservation::resolve(&root, &manifest).unwrap();
    assert_eq!(
        expected.as_ref().unwrap(),
        &hash(previous(&resolved.inputs))
    );
    let mut rechecks = Vec::new();
    for _ in 0..6 {
        let started = std::time::Instant::now();
        resolved.verify().unwrap();
        rechecks.push(started.elapsed().as_secs_f64());
    }
    println!(
        "{}",
        json!({"observation_digest":expected,"samples_seconds":samples,"native_recheck_seconds":rechecks,
            "release_digest":expected_release,"both_profiles_seconds":profile_samples})
    );
}

#[test]
fn web_bindings_change_the_package_without_invalidating_game_saves() {
    let fixture = Fixture::new();
    let before = fixture.observe();
    fixture.project("platform.toml", "[consent]\nsheet_regime='gdpr'\n");
    let after = fixture.observe();
    assert_ne!(before.source_hash, after.source_hash);
    assert_eq!(before.identities.simulation, after.identities.simulation);
    assert_eq!(before.identities.wasm, after.identities.wasm);
    assert_ne!(
        before.identities.presentation,
        after.identities.presentation
    );
}

#[test]
fn native_play_observation_preserves_dev_and_release_profiles() {
    let fixture = Fixture::new();
    let manifest = fixture.manifest();
    for profile in [BuildProfile::Dev, BuildProfile::Release] {
        let observed =
            NativeObservation::resolve_profile(&fixture.root, &manifest, profile).unwrap();
        assert_eq!(
            previous(&observed.inputs),
            previous(&observe(&fixture.root, &manifest, profile).unwrap())
        );
        observed.verify().unwrap();
        fixture.project("game/src/changed.rs", "pub fn changed() {}");
        assert_eq!(observed.verify().unwrap_err().code, "build_inputs_changed");
        fs::remove_file(fixture.root.join("game/src/changed.rs")).unwrap();
    }
}

#[test]
fn cargo_build_build_dir_env_does_not_change_build_identity() {
    let fixture = Fixture::new();
    let baseline = fixture.with(BuildProfile::Dev, BTreeMap::new()).unwrap();
    let with_build_dir = fixture
        .with(
            BuildProfile::Dev,
            BTreeMap::from([(
                "CARGO_BUILD_BUILD_DIR".into(),
                Some("/tmp/custom-shared-cache".into()),
            )]),
        )
        .unwrap();
    assert_eq!(baseline.source_hash, with_build_dir.source_hash);
    assert_eq!(
        baseline.identities.simulation,
        with_build_dir.identities.simulation
    );
    assert_eq!(baseline.identities.native, with_build_dir.identities.native);
    assert_eq!(baseline.identities.wasm, with_build_dir.identities.wasm);
}
