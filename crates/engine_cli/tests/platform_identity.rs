//! I12: host code is not simulation identity. Editing only `engine_platform_host` leaves a
//! game's `identities.simulation` unchanged (so exact checkpoints stay valid) and changes
//! the native and Wasm applications; editing the simulation crate changes the simulation.
use engine_cli::toolchain;
use serde_json::Value;
use std::{fs, path::Path};

fn write(path: &Path, source: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, source).unwrap();
}

/// A temporary SDK with the platform crates and a project beside it.
fn fixture(directory: &Path) {
    let sdk = directory.join("sdk");
    let project = directory.join("project");
    for (name, source) in [
        (
            "Cargo.toml",
            "[workspace]\nmembers=['crates/engine_core','crates/engine_platform','crates/engine_platform_host','crates/engine_cli']\n",
        ),
        ("Cargo.lock", "version = 4\n"),
        (
            "crates/engine_core/Cargo.toml",
            "[package]\nname='engine_core'\nversion='0.1.0'\n",
        ),
        ("crates/engine_core/src/lib.rs", "pub fn step() {}"),
        (
            "crates/engine_platform/Cargo.toml",
            "[package]\nname='engine_platform'\nversion='0.1.0'\n[dependencies]\nengine_core={path='../engine_core'}\n",
        ),
        ("crates/engine_platform/src/lib.rs", "pub fn admit() {}"),
        (
            "crates/engine_platform_host/Cargo.toml",
            "[package]\nname='engine_platform_host'\nversion='0.1.0'\n[dependencies]\nengine_platform={path='../engine_platform'}\n",
        ),
        ("crates/engine_platform_host/src/lib.rs", "pub mod host;\n"),
        (
            "crates/engine_platform_host/src/host/mod.rs",
            "pub fn pump() {}",
        ),
        (
            "crates/engine_cli/Cargo.toml",
            "[package]\nname='engine_cli'\nversion='0.1.0'\n[dependencies]\nengine_platform_host={path='../engine_platform_host'}\n",
        ),
        ("crates/engine_cli/src/lib.rs", "pub fn inspect() {}"),
        // Mobile reaches desktop, which shares the CLI's hash domain but does
        // not import its scenario driver. Follow only reachable outgoing edges.
        (
            "crates/engine_desktop/Cargo.toml",
            "[package]\nname='engine_desktop'\nversion='0.1.0'\n",
        ),
        (
            "crates/engine_android/Cargo.toml",
            "[package]\nname='engine_android'\nversion='0.1.0'\n[dependencies]\nengine_desktop={path='../engine_desktop'}\n",
        ),
    ] {
        write(&sdk.join(name), source);
    }
    for (name, source) in [
        (
            "engine.toml",
            "format_version = 1\nname = \"fixture\"\nentry_scene = \"main.scene.json\"\ngame_crate = \"game\"\nengine_path = \"../sdk\"\n",
        ),
        ("main.scene.json", "{}"),
        ("Cargo.toml", "[workspace]\nmembers=['game']\n"),
        ("Cargo.lock", "version = 4\n"),
        (
            "game/Cargo.toml",
            "[package]\nname='game'\nversion='0.1.0'\n[dependencies]\nengine_platform={path='../../sdk/crates/engine_platform'}\n",
        ),
        ("game/src/lib.rs", "pub fn game() {}"),
    ] {
        write(&project.join(name), source);
    }
}

fn identities(project: &Path) -> Value {
    let status = toolchain::status(project).unwrap();
    status["current_identities"].clone()
}

#[test]
fn driver_only_edit_keeps_simulation_identity() {
    let directory = tempfile::tempdir().unwrap();
    fixture(directory.path());
    let project = directory.path().join("project");
    let sdk = directory.path().join("sdk");
    let before = identities(&project);

    // The driver: every file under engine_platform_host that is source.
    write(
        &sdk.join("crates/engine_platform_host/src/host/mod.rs"),
        "pub fn pump() { /* journal a reward while no step runs */ }",
    );
    write(
        &sdk.join("crates/engine_platform_host/src/port.rs"),
        "pub fn validate() {}",
    );
    let driver = identities(&project);
    assert_eq!(driver["simulation"], before["simulation"]);
    assert_eq!(driver["authoring"], before["authoring"]);
    assert_ne!(driver["native"], before["native"]);
    assert_ne!(driver["wasm"], before["wasm"]);

    // The simulation crate it reads is still simulation identity.
    write(
        &sdk.join("crates/engine_platform/src/lib.rs"),
        "pub fn admit() { /* a changed admission rule */ }",
    );
    let simulation = identities(&project);
    assert_ne!(simulation["simulation"], driver["simulation"]);
    assert_ne!(simulation["native"], driver["native"]);
    assert_ne!(simulation["wasm"], driver["wasm"]);
}

/// EI-153: bindings are read at export time, never compiled. A `platform.toml` edit changes the
/// package (`source_hash`, `presentation`) but not the simulation, authoring, native or Wasm
/// identities, so exact checkpoints and the built application stay valid.
#[test]
fn bindings_edit_keeps_simulation_identity() {
    let directory = tempfile::tempdir().unwrap();
    fixture(directory.path());
    let project = directory.path().join("project");
    write(
        &project.join("platform.toml"),
        "[placements.feast.android]\nstore = 'ca-app-pub-1/2'\n",
    );
    let status = toolchain::status(&project).unwrap();
    let (before, hash) = (
        status["current_identities"].clone(),
        status["current_source_hash"].clone(),
    );

    write(
        &project.join("platform.toml"),
        "[placements.feast.android]\nstore = 'ca-app-pub-1/3'\n",
    );
    let status = toolchain::status(&project).unwrap();
    let after = &status["current_identities"];
    for kept in ["simulation", "authoring", "native", "wasm"] {
        assert_eq!(after[kept], before[kept], "{kept}");
    }
    assert_ne!(after["presentation"], before["presentation"]);
    assert_ne!(status["current_source_hash"], hash);
}
