use super::*;
use crate::Cli;
use clap::Parser;
use std::io::{Read, Write};
use std::net::TcpStream;

#[test]
fn command_defaults_and_explicit_project_entry_selection() {
    let cli = Cli::try_parse_from(["engine", "play"]).unwrap();
    let crate::Command::Play(options) = cli.command else {
        panic!("Play command")
    };
    assert_eq!(options.port, 4181);
    assert_eq!(options.target, PlayTarget::Native);
    assert!(!options.no_open);
    // Absent means release: the human playtest of what ships.
    assert_eq!(options.profile, None);
    assert_eq!(
        options.profile.unwrap_or_default(),
        toolchain::BuildProfile::Release
    );
    assert_eq!(options.present_mode, None);
    assert_eq!(
        options.present_mode.unwrap_or_default(),
        PlayPresentMode::Auto
    );
    assert!(!options.fps_overlay);
    let cli = Cli::try_parse_from([
        "engine",
        "play",
        "--profile",
        "dev",
        "--present-mode",
        "mailbox",
        "--fps-overlay",
    ])
    .unwrap();
    let crate::Command::Play(options) = cli.command else {
        panic!("Play command")
    };
    assert_eq!(options.profile, Some(toolchain::BuildProfile::Dev));
    assert_eq!(options.present_mode, Some(PlayPresentMode::Mailbox));
    assert!(options.fps_overlay);
    let mut cmd = Command::new("engine-native");
    native::append_performance_args(&mut cmd, &options);
    let forwarded: Vec<&str> = cmd
        .get_args()
        .map(|arg| arg.to_str().expect("utf-8 arg"))
        .collect();
    assert_eq!(
        forwarded,
        vec!["--present-mode", "mailbox", "--fps-overlay"]
    );
    assert!(Cli::try_parse_from(["engine", "play", "--profile", "fast"]).is_err());
    assert!(Cli::try_parse_from(["engine", "play", "--present-mode", "bogus"]).is_err());
    let sdk = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let project = sdk.join("examples/workshop-game");
    let (_, manifest) = toolchain::manifest(&project).unwrap();
    let options = PlayOptions {
        project,
        target: PlayTarget::Web,
        profile: None,
        app_id: None,
        app_name: None,
        data_dir: None,
        script: None,
        report: None,
        scene: None,
        port: 0,
        web: None,
        no_open: true,
        coop_join: None,
        udp_join: None,
        udp_relay: None,
        room: None,
        rollback_window: None,
        coop_peer: None,
        coop_ticket_file: None,
        coop_lead: None,
        coop_camera: None,
        coop_camera_distance: None,
        coop_camera_follow_platform_yaw: false,
        hot_reload: false,
        present_mode: None,
        fps_overlay: false,
        device: None,
        list_devices: false,
        smoke_test: false,
        screenshot: None,
        timeout_secs: mobile::DEFAULT_TIMEOUT_SECS,
    };
    let (root, scene, web) = selection(&options).unwrap();
    assert_eq!(root, fs::canonicalize(&options.project).unwrap());
    assert_eq!(scene, manifest.entry_scene);
    assert_eq!(web, manifest.engine_path.join("web"));
}

#[test]
fn scene_only_selection_requires_explicit_confined_scene() {
    let temp = tempfile::tempdir().unwrap();
    fs::write(temp.path().join("main.scene.json"), b"{}").unwrap();
    let mut options = PlayOptions {
        project: temp.path().into(),
        target: PlayTarget::Web,
        profile: None,
        app_id: None,
        app_name: None,
        data_dir: None,
        script: None,
        report: None,
        scene: None,
        port: 0,
        web: None,
        no_open: true,
        coop_join: None,
        udp_join: None,
        udp_relay: None,
        room: None,
        rollback_window: None,
        coop_peer: None,
        coop_ticket_file: None,
        coop_lead: None,
        coop_camera: None,
        coop_camera_distance: None,
        coop_camera_follow_platform_yaw: false,
        hot_reload: false,
        present_mode: None,
        fps_overlay: false,
        device: None,
        list_devices: false,
        smoke_test: false,
        screenshot: None,
        timeout_secs: mobile::DEFAULT_TIMEOUT_SECS,
    };
    assert_eq!(selection(&options).unwrap_err().code, "play_scene_required");
    options.scene = Some("main.scene.json".into());
    assert_eq!(selection(&options).unwrap().1, "main.scene.json");
    options.scene = Some("../outside.json".into());
    assert!(selection(&options).is_err());
    options.scene = Some("missing.json".into());
    assert!(selection(&options).is_err());
}

#[test]
fn immutable_bytes_survive_staging_removal_and_refuse_symlinks() {
    let temp = tempfile::tempdir().unwrap();
    fs::create_dir(temp.path().join("pkg")).unwrap();
    fs::write(temp.path().join("index.html"), b"original player").unwrap();
    fs::write(temp.path().join("pkg/runtime.wasm"), b"wasm").unwrap();
    let payloads = read_payloads(temp.path()).unwrap();
    fs::write(temp.path().join("index.html"), b"later changes").unwrap();
    temp.close().unwrap();
    assert_eq!(&*payloads["index.html"], b"original player");
    assert_eq!(&*payloads["pkg/runtime.wasm"], b"wasm");
    #[cfg(unix)]
    {
        let temp = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink("/etc/passwd", temp.path().join("secret")).unwrap();
        assert_eq!(
            read_payloads(temp.path()).unwrap_err().code,
            "play_payload_path"
        );
    }
}

#[test]
fn player_serves_only_pinned_files_and_rejects_authoring_and_foreign_origins() {
    let mut server = PlayerServer::bind(0).unwrap();
    server
        .files
        .insert("index.html".into(), Arc::from(&b"standalone player"[..]));
    server
        .files
        .insert("pkg/engine_web_bg.wasm".into(), Arc::from(&b"wasm"[..]));
    server
        .files
        .insert("assets/a b.png".into(), Arc::from(&b"image"[..]));
    let address = server.address;
    assert_eq!(
        PlayerServer::bind(address.port()).err().unwrap().code,
        "server_bind"
    );
    let cases = [
        ("GET", "/", "", 200),
        ("GET", "/?backend=webgpu", "", 200),
        ("GET", "/pkg/engine_web_bg.wasm", "", 200),
        ("HEAD", "/", "", 200),
        ("GET", "/assets/a%20b.png", "", 200),
        ("GET", "/%ff", "", 400),
        ("GET", "/api/project", "", 404),
        ("POST", "/api/apply", "", 405),
        ("GET", "/app.js", "", 404),
        ("GET", "/../Cargo.toml", "", 404),
        ("GET", "/%2e%2e/Cargo.toml", "", 404),
        ("GET", "/", "Origin: https://example.com\r\n", 403),
    ];
    let worker = std::thread::spawn(move || {
        for _ in cases {
            server.serve_one().unwrap();
        }
    });
    for (method, path, extra, status) in cases {
        let mut client = TcpStream::connect(address).unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        write!(
            client,
            "{method} {path} HTTP/1.1\r\nHost: {address}\r\n{extra}Connection: close\r\n\r\n"
        )
        .unwrap();
        let mut response = String::new();
        client.read_to_string(&mut response).unwrap();
        assert!(
            response.starts_with(&format!("HTTP/1.1 {status}")),
            "{response}"
        );
        if path.contains("wasm") {
            assert!(response.contains("application/wasm"));
        }
        if method == "HEAD" {
            assert!(!response.contains("standalone player"));
        }
    }
    worker.join().unwrap();
    assert_stops_listening(address);
}

/// Asserts that a dropped player server stops accepting connections within five
/// seconds. tiny_http's accept loop owns the listener on a detached thread, and
/// dropping the server only signals that thread and wakes it, so the port keeps
/// accepting until the thread notices and exits. A connect made right after the
/// drop succeeded in 142 of 300 tries on an idle machine, and the port took up to
/// about 50 ms to close.
fn assert_stops_listening(address: std::net::SocketAddr) {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while TcpStream::connect(address).is_ok() {
        assert!(
            std::time::Instant::now() < deadline,
            "{address} still accepts connections 5 s after the player server was dropped"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn dropped_player_servers_close_their_port_after_the_accept_thread_exits() {
    // Twenty back-to-back drops: an immediate connect check fails here almost
    // every run, the bounded wait never does.
    for _ in 0..20 {
        let server = PlayerServer::bind(0).unwrap();
        let address = server.address;
        drop(server);
        assert_stops_listening(address);
    }
}

#[test]
fn target_specific_options_reject_before_export() {
    let sdk = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for flags in [
        vec!["--no-open"],
        vec!["--port", "0"],
        vec!["--target", "web", "--app-id", "com.example.game"],
        // Scene-only web projects supply prebuilt Wasm and cannot choose its profile.
        vec!["--target", "web", "--profile", "release"],
        vec!["--target", "web", "--profile", "dev"],
        vec!["--target", "web", "--present-mode", "mailbox"],
        vec!["--target", "web", "--fps-overlay"],
    ] {
        let mut args = vec![
            "engine",
            "play",
            "--project",
            sdk.to_str().unwrap(),
            "--scene",
            "examples/physics.scene.json",
        ];
        args.extend(flags);
        let cli = Cli::try_parse_from(args).unwrap();
        assert_eq!(
            crate::execute(cli).unwrap_err().code,
            "invalid_play_options"
        );
    }
    assert!(Cli::try_parse_from(["engine", "play", "--script", "tape.json"]).is_err());
}

#[test]
fn dev_default_app_id_is_separate_stable_and_valid() {
    use toolchain::BuildProfile::{Dev, Release};
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("game");
    let other = temp.path().join("other");
    let release = native::default_app_id(&root, Release);
    let dev = native::default_app_id(&root, Dev);
    assert_ne!(release, dev);
    assert_eq!(dev, native::default_app_id(&root, Dev));
    assert_ne!(dev, native::default_app_id(&other, Dev));
    fs::create_dir(&root).unwrap();
    let project = Project::open(&root).unwrap();
    for app_id in [release, dev] {
        let options = crate::export::ExportOptions {
            target: crate::export::ExportTarget::Macos,
            backend: Some(crate::export::DesktopBackend::Native),
            app_id: Some(app_id),
            app_name: Some("Game".into()),
            ..Default::default()
        };
        crate::export::desktop_config(&project, &options).unwrap();
    }
}

#[test]
fn relative_data_dir_with_parent_components_resolves_before_any_build() {
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    fs::create_dir_all(base.join("a/b")).unwrap();
    // `..` is applied by the filesystem on the existing part; the new tail is kept.
    let resolved = native::resolve_data_dir(Path::new("../../out/saves"), &base.join("a/b"));
    assert_eq!(resolved.unwrap(), base.join("out/saves"));
    let existing = native::resolve_data_dir(Path::new("../b"), &base.join("a/b")).unwrap();
    assert_eq!(existing, base.join("a/b"));
    let absolute = native::resolve_data_dir(&base.join("a/x/y"), Path::new("/")).unwrap();
    assert_eq!(absolute, base.join("a/x/y"));
    // A `..` below the first missing component cannot be resolved lexically.
    let error = native::resolve_data_dir(Path::new("new/../x"), &base).unwrap_err();
    assert_eq!(error.code, "invalid_play_options");
    fs::write(base.join("file"), b"x").unwrap();
    let error = native::resolve_data_dir(Path::new("file"), &base).unwrap_err();
    assert_eq!(error.code, "invalid_play_options");
    // A dangling link is not a missing name the player could create.
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(base.join("missing"), base.join("dangling")).unwrap();
        assert!(native::resolve_data_dir(Path::new("dangling/saves"), &base).is_err());
    }
}

#[test]
fn hot_reload_parses_resolves_scene_and_rejects_web_or_coop_combinations() {
    let cli = Cli::try_parse_from(["engine", "play", "--hot-reload"]).unwrap();
    let crate::Command::Play(options) = cli.command else {
        panic!("Play command");
    };
    assert!(options.hot_reload);

    let sdk = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempfile::tempdir().unwrap();
    let ticket_file = dir.path().join("alice.ticket");
    fs::write(
        &ticket_file,
        "hot-reload-test-ticket-0123456789abcdef0123456789\n",
    )
    .unwrap();

    for flags in [
        vec!["--target", "web", "--hot-reload"],
        vec![
            "--hot-reload",
            "--udp-join",
            "127.0.0.1:7778",
            "--coop-peer",
            "alice",
            "--coop-ticket-file",
            ticket_file.to_str().unwrap(),
        ],
    ] {
        let mut args = vec![
            "engine",
            "play",
            "--project",
            sdk.to_str().unwrap(),
            "--scene",
            "examples/physics.scene.json",
        ];
        args.extend(flags);
        let cli = Cli::try_parse_from(args).unwrap();
        assert_eq!(
            crate::execute(cli).unwrap_err().code,
            "invalid_play_options"
        );
    }

    // TCP co-op `--coop-join` + `--hot-reload` is allowed (forwards `--hot-reload-assets` only).
    let coop_reload_cli = Cli::try_parse_from([
        "engine",
        "play",
        "--hot-reload",
        "--coop-join",
        "127.0.0.1:7777",
        "--coop-peer",
        "alice",
        "--coop-ticket-file",
        ticket_file.to_str().unwrap(),
    ])
    .unwrap();
    let crate::Command::Play(coop_opts) = coop_reload_cli.command else {
        panic!("Play command");
    };
    assert!(coop_opts.hot_reload);
    assert_eq!(coop_opts.coop_join.as_deref(), Some("127.0.0.1:7777"));

    let project = Project::open(&sdk).unwrap();
    let resolved =
        native::resolve_hot_reload_scene(&project, "examples/physics.scene.json").unwrap();
    assert!(resolved.is_file());
    assert!(resolved.ends_with("examples/physics.scene.json"));
}

#[test]
fn hot_reload_assets_resolution_and_cli_forwarding_rejects_symlinks_and_files() {
    let temp = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(temp.path()).unwrap();

    // Scene-only directory without assets/ returns None without creating assets/.
    let scene_only = root.join("scene_only");
    fs::create_dir(&scene_only).unwrap();
    let project = Project::open(&scene_only).unwrap();
    assert_eq!(native::resolve_hot_reload_assets(&project).unwrap(), None);
    assert!(!scene_only.join("assets").exists());

    // Existing ordinary assets/ directory is resolved and forwarded to engine-native.
    fs::create_dir(scene_only.join("assets")).unwrap();
    let resolved_assets = native::resolve_hot_reload_assets(&project)
        .unwrap()
        .expect("assets dir resolved");
    assert_eq!(resolved_assets, scene_only.join("assets"));

    let scene_file = scene_only.join("main.scene.json");
    let mut cmd = Command::new("engine-native");
    native::append_hot_reload_args(&mut cmd, Some(&scene_file), Some(&resolved_assets));
    let forwarded: Vec<&str> = cmd
        .get_args()
        .map(|arg| arg.to_str().expect("utf-8 arg"))
        .collect();
    assert_eq!(
        forwarded,
        vec![
            "--hot-reload",
            scene_file.to_str().unwrap(),
            "--hot-reload-assets",
            resolved_assets.to_str().unwrap(),
        ]
    );

    // Co-op live hot-reload forwards `--hot-reload-assets` without `--hot-reload <scene>`.
    let mut coop_cmd = Command::new("engine-native");
    native::append_hot_reload_args(&mut coop_cmd, None, Some(&resolved_assets));
    let coop_forwarded: Vec<&str> = coop_cmd
        .get_args()
        .map(|arg| arg.to_str().expect("utf-8 arg"))
        .collect();
    assert_eq!(
        coop_forwarded,
        vec!["--hot-reload-assets", resolved_assets.to_str().unwrap(),]
    );

    // Manifest project creates assets/ automatically when absent so first generated asset hot-swaps.
    let manifest_proj = root.join("manifest_proj");
    fs::create_dir(&manifest_proj).unwrap();
    fs::write(manifest_proj.join("engine.toml"), b"name = \"demo\"\n").unwrap();
    let project = Project::open(&manifest_proj).unwrap();
    let created = native::resolve_hot_reload_assets(&project)
        .unwrap()
        .expect("manifest project creates assets/");
    assert_eq!(created, manifest_proj.join("assets"));
    assert!(created.is_dir());

    // Regular file at assets is rejected.
    let bad_file = root.join("bad_file");
    fs::create_dir(&bad_file).unwrap();
    fs::write(bad_file.join("assets"), b"not a dir").unwrap();
    let project = Project::open(&bad_file).unwrap();
    assert_eq!(
        native::resolve_hot_reload_assets(&project)
            .unwrap_err()
            .code,
        "invalid_play_options"
    );

    // Symlink at assets is rejected.
    #[cfg(unix)]
    {
        let bad_link = root.join("bad_link");
        fs::create_dir(&bad_link).unwrap();
        std::os::unix::fs::symlink(scene_only.join("assets"), bad_link.join("assets")).unwrap();
        let project = Project::open(&bad_link).unwrap();
        assert_eq!(
            native::resolve_hot_reload_assets(&project)
                .unwrap_err()
                .code,
            "invalid_play_options"
        );
    }
}

#[test]
fn udp_join_and_relay_play_flags_validate_and_reject_invalid_combinations() {
    let sdk = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempfile::tempdir().unwrap();
    let ticket_file = dir.path().join("alice.ticket");
    let secret = "udp-play-test-ticket-0123456789abcdef0123456789";
    fs::write(&ticket_file, format!("{secret}\n")).unwrap();
    let ticket_str = ticket_file.to_str().unwrap();

    // Direct UDP join parses and produces expected player_args + redacted summary.
    let cli = Cli::try_parse_from([
        "engine",
        "play",
        "--udp-join",
        "127.0.0.1:7779",
        "--coop-peer",
        "alice",
        "--coop-ticket-file",
        ticket_str,
        "--rollback-window",
        "12",
    ])
    .unwrap();
    let crate::Command::Play(options) = cli.command else {
        panic!("Play command");
    };
    let spec = crate::network_native::validate_play_udp_flags(
        options.udp_join.as_deref(),
        options.udp_relay.as_deref(),
        options.room.as_deref(),
        options.coop_peer.as_deref(),
        options.coop_ticket_file.as_deref(),
        options.rollback_window,
    )
    .unwrap()
    .unwrap();
    assert_eq!(spec.rollback_window, 12);
    assert_eq!(
        spec.player_args(),
        vec![
            std::ffi::OsString::from("--udp-join"),
            std::ffi::OsString::from("127.0.0.1:7779"),
            std::ffi::OsString::from("--coop-peer"),
            std::ffi::OsString::from("alice"),
            std::ffi::OsString::from("--coop-ticket-file"),
            std::ffi::OsString::from(ticket_str),
            std::ffi::OsString::from("--rollback-window"),
            std::ffi::OsString::from("12"),
        ]
    );
    assert!(!spec.redacted_summary().to_string().contains(secret));

    // Relay UDP join parses cleanly and forwards --udp-relay + --room.
    let relay_spec = crate::network_native::validate_play_udp_flags(
        None,
        Some("127.0.0.1:7780"),
        Some("WAVE-17"),
        Some("alice"),
        Some(&ticket_file),
        None,
    )
    .unwrap()
    .unwrap();
    assert_eq!(
        relay_spec.rollback_window,
        crate::network_native::DEFAULT_ROLLBACK_WINDOW
    );
    assert_eq!(
        relay_spec.redacted_summary()["transport"],
        json!("udp_relay")
    );
    assert_eq!(relay_spec.redacted_summary()["room_code"], json!("WAVE-17"));

    // Invalid combinations rejected before any native build/launch.
    for (flags, expected_code) in [
        (
            vec![
                "--target",
                "web",
                "--udp-join",
                "127.0.0.1:7779",
                "--coop-peer",
                "alice",
                "--coop-ticket-file",
                ticket_str,
            ],
            "invalid_play_options",
        ),
        (
            vec![
                "--udp-join",
                "127.0.0.1:7779",
                "--coop-join",
                "127.0.0.1:7777",
                "--coop-peer",
                "alice",
                "--coop-ticket-file",
                ticket_str,
            ],
            "invalid_play_options",
        ),
        (
            vec![
                "--hot-reload",
                "--udp-join",
                "127.0.0.1:7779",
                "--coop-peer",
                "alice",
                "--coop-ticket-file",
                ticket_str,
            ],
            "invalid_play_options",
        ),
        (
            vec![
                "--udp-join",
                "127.0.0.1:7779",
                "--udp-relay",
                "127.0.0.1:7780",
                "--room",
                "WAVE-17",
                "--coop-peer",
                "alice",
                "--coop-ticket-file",
                ticket_str,
            ],
            "invalid_play_options",
        ),
        (
            vec![
                "--udp-relay",
                "127.0.0.1:7780",
                "--coop-peer",
                "alice",
                "--coop-ticket-file",
                ticket_str,
            ],
            "invalid_coop_relay",
        ),
        (
            vec![
                "--udp-join",
                "127.0.0.1:7779",
                "--coop-peer",
                "alice",
                "--coop-ticket-file",
                ticket_str,
                "--rollback-window",
                "0",
            ],
            "invalid_rollback_window",
        ),
        (
            vec![
                "--udp-join",
                "127.0.0.1:7779",
                "--coop-peer",
                "alice",
                "--coop-ticket-file",
                ticket_str,
                "--rollback-window",
                "31",
            ],
            "invalid_rollback_window",
        ),
    ] {
        let mut args = vec![
            "engine",
            "play",
            "--project",
            sdk.to_str().unwrap(),
            "--scene",
            "examples/physics.scene.json",
        ];
        args.extend(flags);
        let cli = Cli::try_parse_from(args).unwrap();
        assert_eq!(
            crate::execute(cli).unwrap_err().code,
            expected_code,
            "unexpected error code for args"
        );
    }
}

#[test]
fn mobile_play_flags_parse_and_reject_incompatible_combinations() {
    let cli = Cli::try_parse_from([
        "engine",
        "play",
        "--target",
        "ios",
        "--device",
        "iPhone 17e",
        "--smoke-test",
        "--screenshot",
        "out.png",
        "--timeout-secs",
        "45",
    ])
    .unwrap();
    let crate::Command::Play(options) = cli.command else {
        panic!("Play command")
    };
    assert_eq!(options.target, PlayTarget::Ios);
    assert_eq!(options.device.as_deref(), Some("iPhone 17e"));
    assert!(options.smoke_test);
    assert_eq!(options.screenshot.as_deref(), Some(Path::new("out.png")));
    assert_eq!(options.timeout_secs, 45);
    assert!(!options.list_devices);

    let cli =
        Cli::try_parse_from(["engine", "play", "--target", "android", "--list-devices"]).unwrap();
    let crate::Command::Play(options) = cli.command else {
        panic!("Play command")
    };
    assert_eq!(options.target, PlayTarget::Android);
    assert!(options.list_devices);

    let sdk = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempfile::tempdir().unwrap();
    let ticket_file = dir.path().join("alice.ticket");
    fs::write(
        &ticket_file,
        "mobile-reject-test-ticket-0123456789abcdef0123456789\n",
    )
    .unwrap();
    let ticket_str = ticket_file.to_str().unwrap();

    for flags in [
        vec!["--target", "ios", "--hot-reload"],
        vec!["--target", "android", "--hot-reload"],
        vec![
            "--target",
            "ios",
            "--coop-join",
            "127.0.0.1:7777",
            "--coop-peer",
            "alice",
            "--coop-ticket-file",
            ticket_str,
        ],
        vec![
            "--target",
            "android",
            "--udp-join",
            "127.0.0.1:7779",
            "--coop-peer",
            "alice",
            "--coop-ticket-file",
            ticket_str,
        ],
        vec!["--target", "ios", "--port", "9000"],
        vec!["--target", "android", "--profile", "dev"],
        vec!["--target", "native", "--smoke-test"],
        vec!["--target", "web", "--device", "iPhone 17e"],
        vec!["--target", "web", "--list-devices"],
        vec!["--target", "ios", "--list-devices", "--smoke-test"],
        vec!["--target", "ios", "--timeout-secs", "0"],
    ] {
        let mut args = vec![
            "engine",
            "play",
            "--project",
            sdk.to_str().unwrap(),
            "--scene",
            "examples/physics.scene.json",
        ];
        args.extend(flags);
        let cli = Cli::try_parse_from(args).unwrap();
        assert_eq!(
            crate::execute(cli).unwrap_err().code,
            "invalid_play_options"
        );
    }
}

#[test]
fn coop_camera_flags_parse_validate_and_forward_to_native_player() {
    let sdk = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempfile::tempdir().unwrap();
    let ticket_file = dir.path().join("alice.ticket");
    fs::write(
        &ticket_file,
        "coop-camera-test-ticket-0123456789abcdef0123456789\n",
    )
    .unwrap();

    // Camera flags without co-op fail closed.
    let solo_err = Cli::try_parse_from([
        "engine",
        "play",
        "--project",
        sdk.to_str().unwrap(),
        "--scene",
        "examples/physics.scene.json",
        "--coop-camera",
        "first-person",
    ])
    .unwrap();
    assert_eq!(
        crate::execute(solo_err).unwrap_err().code,
        "invalid_play_options"
    );

    // Out-of-range distance fails closed.
    let bad_dist = Cli::try_parse_from([
        "engine",
        "play",
        "--project",
        sdk.to_str().unwrap(),
        "--scene",
        "examples/physics.scene.json",
        "--coop-join",
        "127.0.0.1:7777",
        "--coop-peer",
        "alice",
        "--coop-ticket-file",
        ticket_file.to_str().unwrap(),
        "--coop-camera-distance",
        "0.1",
    ])
    .unwrap();
    assert_eq!(
        crate::execute(bad_dist).unwrap_err().code,
        "invalid_play_options"
    );

    // Valid camera options forward cleanly to `engine-native`.
    let cli = Cli::try_parse_from([
        "engine",
        "play",
        "--coop-join",
        "127.0.0.1:7777",
        "--coop-peer",
        "alice",
        "--coop-ticket-file",
        ticket_file.to_str().unwrap(),
        "--coop-camera",
        "third-person",
        "--coop-camera-distance",
        "8.5",
        "--coop-camera-follow-platform-yaw",
    ])
    .unwrap();
    let crate::Command::Play(options) = cli.command else {
        panic!("Play command");
    };
    let mut cmd = Command::new("engine-native");
    native::append_coop_camera_args(&mut cmd, &options);
    let forwarded: Vec<&str> = cmd
        .get_args()
        .map(|arg| arg.to_str().expect("utf-8 arg"))
        .collect();
    assert_eq!(
        forwarded,
        vec![
            "--coop-camera",
            "third-person",
            "--coop-camera-distance",
            "8.5",
            "--coop-camera-follow-platform-yaw",
        ]
    );
}
