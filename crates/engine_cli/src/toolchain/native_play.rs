//! The native-only build behind `engine play`. It compiles what the native
//! window runs (the export worker and, later, the player) for one profile and
//! never touches the Wasm build, bindgen or the release publication.
use super::{
    BuildProfile, BuildSelectionGuard, application_identity, desktop::ExpectedBuild,
    guard_build_selection, identity::Identities, manifest, native_build, progress::PhaseProgress,
    require_unchanged_inputs,
};
use crate::{CliError, project::Project, store::digest};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
};

/// A compiled and identity-checked export worker for one profile. Its source
/// hash and identities bind the content staged by the worker and the player
/// compiled afterwards to the same inputs.
pub(crate) struct NativePlayBuild {
    pub(crate) profile: BuildProfile,
    pub(crate) source_hash: String,
    pub(super) identities: Identities,
    pub(crate) native: PathBuf,
    pub(crate) executable_sha256: String,
    pub(crate) cargo_output: Value,
    pub(crate) timings_ms: Value,
}

impl NativePlayBuild {
    /// The application the player must be compiled against.
    pub(crate) fn expected(&self) -> ExpectedBuild {
        ExpectedBuild {
            profile: self.profile,
            source_hash: self.source_hash.clone(),
            simulation: self.identities.simulation.clone(),
            authoring: self.identities.authoring.clone(),
        }
    }

    /// What the worker must still match. There is no publication: the build
    /// is the profile's private worker artifact.
    fn expected_content(&self) -> Value {
        json!({"profile":self.profile,"source_hash":self.source_hash,"identities":self.identities})
    }
}

/// Compiles `engine_project_native` for `profile` in the project-private target
/// shared with `engine build`, `engine dev` and `engine feedback` (`release`
/// and `debug`), so an unchanged relaunch compiles nothing. The returned guard
/// excludes concurrent builds; hold it until the worker has staged its content.
pub(crate) fn native_play_build(
    root: &Path,
    profile: BuildProfile,
) -> Result<(NativePlayBuild, BuildSelectionGuard), CliError> {
    let project = Project::open(root)?;
    let waiting = PhaseProgress::start("build_lock");
    let selection = guard_build_selection(project.root())?;
    drop(waiting);
    let prepared = native_build::prepare_profile(project.root(), profile, selection)?;
    let native_build::PreparedNativeBuild {
        _selection: selection,
        artifact,
    } = prepared;
    // Verify the selected profile's factory and its original source observation.
    application_identity::verify(
        &artifact.root,
        &artifact.native,
        &artifact.sources.inputs.identities,
    )?;
    artifact.sources.verify()?;
    let native_build::NativeArtifact {
        sources,
        native,
        executable_hash,
        cargo_output,
        resolution_ms,
        native_ms,
        integrity_ms,
        ..
    } = artifact;
    let inputs = sources.inputs;
    let build = NativePlayBuild {
        profile,
        source_hash: inputs.source_hash,
        identities: inputs.identities,
        native,
        executable_sha256: executable_hash,
        cargo_output,
        timings_ms: json!({"dependency_resolution":resolution_ms,"native_cargo":native_ms,"integrity":integrity_ms}),
    };
    Ok((build, selection))
}

/// Has the worker stage `scene`'s native content into the new directory `output`.
/// The worker is the artifact `build` compiled: it admits the scene or world
/// against the game's own registry and refuses to run if the source changed.
pub(crate) fn stage_content(
    root: &Path,
    build: &NativePlayBuild,
    scene: &str,
    output: &Path,
    purpose: ContentPurpose,
) -> Result<Value, CliError> {
    verify_worker(build)?;
    let staged = super::call_application(
        &build.native,
        root,
        "native_play_content",
        &json!({"path":scene,"output":output,"expected":build.expected_content(),"purpose":purpose}),
    )?;
    verify_worker(build)?;
    Ok(staged)
}

fn verify_worker(build: &NativePlayBuild) -> Result<(), CliError> {
    let bytes = fs::read(&build.native).map_err(|cause| CliError::io(&build.native, cause))?;
    if digest(&bytes) != build.executable_sha256 {
        return Err(CliError::new(
            "build_inputs_changed",
            "The native play worker changed after compilation; retry",
            json!({"path":build.native}),
        ));
    }
    Ok(())
}

/// What staged native content is for. It only labels the manifest's
/// `application_build.kind`; admission and bounds are identical.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ContentPurpose {
    /// The private package `engine play` launches.
    #[default]
    Play,
    /// A delivered `engine export --backend native` package staged without the web build.
    Export,
}

impl ContentPurpose {
    fn kind(self) -> &'static str {
        match self {
            Self::Play => "native_play",
            Self::Export => "native_export",
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ContentRequest {
    path: String,
    output: PathBuf,
    expected: ExpectedContent,
    #[serde(default)]
    purpose: ContentPurpose,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ExpectedContent {
    profile: BuildProfile,
    source_hash: String,
    identities: Identities,
}

/// Worker side of `native_play_content`. Runs inside the compiled application.
pub(crate) fn execute_content(project: &Project, args: &Value) -> Result<Value, CliError> {
    let request: ContentRequest =
        serde_json::from_value(args.clone()).map_err(crate::serialization_error)?;
    let expected = request.expected;
    let (root, manifest) = manifest(project.root())?;
    // The inputs this worker was compiled from must still be the current ones.
    require_unchanged_inputs(&root, &manifest, expected.profile, &expected.source_hash)?;
    // The manifest's `application_build`: the identities the package was admitted against.
    let application_build = json!({"kind":request.purpose.kind(),"profile":expected.profile,"source_hash":expected.source_hash,"identities":expected.identities});
    project.export_native_content(&request.path, &request.output, &application_build)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::toolchain::fingerprint;

    /// A manifest project whose scene, credits and one world-less layout the
    /// worker stages, plus web platform bindings it ignores; the SDK is empty
    /// because the arm never compiles.
    fn fixture(directory: &Path) -> PathBuf {
        let root = directory.join("project");
        let sdk = directory.join("sdk");
        fs::create_dir_all(root.join("game")).unwrap();
        fs::create_dir_all(sdk.join("crates")).unwrap();
        fs::create_dir_all(sdk.join("web")).unwrap();
        Project::open(&root)
            .unwrap()
            .create_scene("scene.json", "empty")
            .unwrap();
        fs::write(
            root.join("engine.toml"),
            format!(
                "format_version = 1\nname = \"test\"\nentry_scene = \"scene.json\"\ngame_crate = \"game\"\nengine_path = {:?}\n",
                sdk.to_str().unwrap()
            ),
        )
        .unwrap();
        fs::write(root.join("game.rs"), "fn main() {}").unwrap();
        fs::write(root.join("CREDITS.md"), "Fixture attribution").unwrap();
        // Web-only bindings the native content arm must neither admit nor stage;
        // they are invalid, so reading them would refuse the play.
        fs::write(root.join("platform.toml"), "not = [valid").unwrap();
        root
    }

    /// The compiled factory a worker runs; its bound identities are what a
    /// native play build expects.
    fn factory() -> Result<engine_core::EngineBuilder, String> {
        let mut builder = engine_core::EngineBuilder::new();
        builder.set_application_identity(&"a".repeat(64))?;
        builder.set_authoring_identity(&"b".repeat(64))?;
        Ok(builder)
    }

    fn request(profile: BuildProfile, source_hash: String, output: &Path) -> Value {
        let catalog = engine_runtime::application_catalog().unwrap();
        let authoring = engine_runtime::application_authoring_catalog().unwrap();
        let identity = |value: &Value| value.as_str().unwrap().to_owned();
        json!({"path":"scene.json","output":output,"expected":{
            "profile":profile,"source_hash":source_hash,
            "identities":{"simulation":identity(&catalog["application_identity"]),
                "authoring":identity(&authoring["authoring_identity"]),
                "presentation":"","editor":"","native":"","wasm":""}}})
    }

    #[test]
    fn content_arm_stages_only_content_and_refuses_changed_source() {
        engine_runtime::install_application(factory).unwrap();
        let directory = tempfile::tempdir().unwrap();
        let root = fixture(directory.path());
        let project = Project::open(&root).unwrap();
        let (_, parsed) = manifest(&root).unwrap();
        let current = fingerprint(&root, &parsed, BuildProfile::Dev).unwrap();
        let output = directory.path().join("player");
        let staged = execute_content(
            &project,
            &request(BuildProfile::Dev, current.clone(), &output),
        )
        .unwrap();
        let mut names: Vec<_> = fs::read_dir(&output)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(
            names,
            [
                "CREDITS.md",
                "assets.index.json",
                "export-manifest.json",
                "scene.json"
            ]
        );
        let build = &staged["manifest"]["application_build"];
        assert_eq!(build["kind"], "native_play");
        assert_eq!(build["profile"], "dev");
        assert_eq!(build["source_hash"], current);
        assert_eq!(staged["manifest"]["package_kind"], "native_content");
        assert!(staged["manifest"].get("entrypoint").is_none());
        let on_disk: Value =
            serde_json::from_slice(&fs::read(output.join("export-manifest.json")).unwrap())
                .unwrap();
        assert_eq!(on_disk, staged["manifest"]);

        // A worker compiled from other inputs, or for the other profile, stages nothing.
        for (index, (profile, hash)) in [
            (BuildProfile::Dev, "0".repeat(64)),
            (BuildProfile::Release, current),
        ]
        .into_iter()
        .enumerate()
        {
            let refused = directory.path().join(format!("refused-{index}"));
            let error = execute_content(&project, &request(profile, hash, &refused)).unwrap_err();
            assert_eq!(error.code, "build_inputs_changed");
            assert!(!refused.exists());
        }
    }
}
