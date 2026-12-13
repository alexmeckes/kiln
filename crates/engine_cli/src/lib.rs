mod audio_assets;
mod bitmap_font;
mod entry;
mod instance_assets;
mod mesh_lod;
mod terrain_assets;
mod tile_assets;
pub use entry::{
    authoring_entry_with_application, feedback_entry_with_application, main_entry,
    main_entry_with_application,
};
pub mod asset_pipeline;
mod asset_references;
pub mod audio;
mod authoring;
pub mod behavior;
pub mod changes;
pub mod character;
pub mod cloud_progress;
pub mod collider;
pub mod content;
pub mod debug;
pub mod discovery;
pub mod doctor;
pub mod effects;
pub mod export;
pub mod material;
pub mod mcp;
pub mod navigation;
pub mod navigation2d;
pub mod network;
mod network_proxy;
pub mod platform;
pub mod play;
pub mod profile;
pub mod progress;
pub mod project;
pub mod query;
mod regression_suite;
pub mod scenario;
mod schema;
pub mod sequence;
pub mod service;
pub mod sprites;
pub mod store;
pub mod tiles;
pub mod toolchain;
pub mod trails;
pub mod transaction;
pub mod ui;
pub mod verification;
pub mod verify_package;
pub mod world;

use clap::{Parser, Subcommand};
use engine_legacy::sample_scene;
use engine_runtime::{InputFrame, Simulation};
use serde::Serialize;
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use store::{MAX_DOCUMENT_BYTES, SceneStore, atomic_write_new, catalog_revision, read_bounded};

#[derive(Debug, Parser)]
#[command(
    name = "engine",
    version,
    about = "Inspectable Rust game scenes and reproducible simulation"
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Prepare a deterministic bitmap atlas without running game startup.
    UiBitmapFont(bitmap_font::BitmapFontArgs),
    /// Import a project-relative source into immutable storage; returns asset_id.
    AssetImport {
        #[arg(long, default_value = ".")]
        project: PathBuf,
        #[arg(long)]
        path: String,
    },
    /// List imported assets with their asset_id and content paths.
    Assets {
        #[arg(long, default_value = ".")]
        project: PathBuf,
    },
    /// Verify a web or native macOS project; full mode exports and checks its player.
    Verify(verification::VerifyArgs),
    /// Statically check an exported mobile package; exits 1 when any check fails.
    VerifyPackage {
        /// The export output directory (holds `export-manifest.json`).
        #[arg(long)]
        package: PathBuf,
        /// Fail unless the package was built for this channel (lab or internal).
        #[arg(long, value_enum)]
        expect_channel: Option<export::ReleaseChannel>,
    },
    /// One online Gradle build of the Android template that fills `~/.gradle` for the
    /// offline `engine export --package aab` (developer-approved setup I-7).
    AndroidGradleWarmup,
    /// Observe every declared regression scenario without building or running gameplay.
    TestSuite {
        #[arg(long, default_value = ".")]
        project: PathBuf,
        /// Also include the read-only build-status report under `build` in the same reply.
        #[arg(long)]
        with_build: bool,
    },
    /// Prepare, evaluate and publish a guarded scene change against fixed scenarios.
    Change {
        #[arg(long, default_value = ".")]
        project: PathBuf,
        #[arg(long, alias = "request-json")]
        request: PathBuf,
    },
    /// Discover compact capability summaries or exact selected contracts without building.
    Discover {
        #[arg(long, default_value = ".")]
        project: PathBuf,
        #[arg(long, alias = "request-json")]
        request: PathBuf,
    },
    /// Compile the native dev application for discovery, inspection, guarded UI batches or scene edits.
    NativeAuthoring {
        #[arg(long, default_value = ".")]
        project: PathBuf,
        #[arg(long, alias = "request-json")]
        request: PathBuf,
    },
    #[command(hide = true)]
    NativeAuthoringWorker {
        #[arg(long)]
        parent_watch: bool,
    },
    /// Query bounded authored entities and asset consumers without building or running startup.
    Query {
        #[arg(long, default_value = ".")]
        project: PathBuf,
        #[arg(long, alias = "request-json")]
        request: PathBuf,
    },
    /// Inspect dependencies, prepare tracked-source reimport, or publish a reviewed plan.
    AssetPipeline {
        #[arg(long, default_value = ".")]
        project: PathBuf,
        #[arg(long, alias = "request-json")]
        request: PathBuf,
    },
    /// Inspect, migrate or verify durable progress in an isolated current runtime.
    Progress {
        #[arg(long, default_value = ".")]
        project: PathBuf,
        #[arg(long, alias = "request-json")]
        request: PathBuf,
    },
    /// Inspect the platform-services contract, bindings and mock device of the selected application.
    Platform {
        #[arg(long, default_value = ".")]
        project: PathBuf,
        #[arg(long, alias = "request-json")]
        request: PathBuf,
    },
    /// Inspect or preview an isolated audio mixer without building or running game startup.
    Audio {
        #[arg(long, default_value = ".")]
        project: PathBuf,
        #[arg(long, alias = "request-json")]
        request: PathBuf,
    },
    /// Discover registered behavior operations or prepare a guarded state machine.
    Behavior {
        #[arg(long, default_value = ".")]
        project: PathBuf,
        #[arg(long, alias = "request-json")]
        request: PathBuf,
    },
    /// Discover typed sequence targets or prepare guarded isolated sequence candidates.
    Sequence {
        #[arg(long, default_value = ".")]
        project: PathBuf,
        #[arg(long, alias = "request-json")]
        request: PathBuf,
    },
    /// Inspect, prepare or preview named tile maps without building or writing.
    Tiles {
        #[arg(long, default_value = ".")]
        project: PathBuf,
        #[arg(long, alias = "request-json")]
        request: PathBuf,
    },
    /// Prepare sprites from pixels, inspect or preview clips without game startup.
    Sprites {
        #[arg(long, default_value = ".")]
        project: PathBuf,
        #[arg(long, alias = "request-json")]
        request: PathBuf,
    },
    /// Inspect particles or preview a complete engine-only effect scene without game startup.
    Effects {
        #[arg(long, default_value = ".")]
        project: PathBuf,
        #[arg(long, alias = "request-json")]
        request: PathBuf,
    },
    /// Inspect, prepare or preview guarded trail history without game startup.
    Trails {
        #[arg(long, default_value = ".")]
        project: PathBuf,
        #[arg(long, alias = "request-json")]
        request: PathBuf,
    },
    /// Inspect, prepare or preview a guarded surface material without game startup.
    Material {
        #[arg(long, default_value = ".")]
        project: PathBuf,
        #[arg(long, alias = "request-json")]
        request: PathBuf,
    },
    /// Inspect imported geometry or prepare guarded 3D collision components.
    Collider {
        #[arg(long, default_value = ".")]
        project: PathBuf,
        #[arg(long, alias = "request-json")]
        request: PathBuf,
    },
    /// Inspect, prepare or query bounded static navigation without building or writing.
    Navigation {
        #[arg(long, default_value = ".")]
        project: PathBuf,
        #[arg(long, alias = "request-json")]
        request: PathBuf,
    },
    /// Inspect or prepare guarded XY navigation grids and clearance-aware routes.
    Navigation2d {
        #[arg(long, default_value = ".")]
        project: PathBuf,
        #[arg(long, alias = "request-json")]
        request: PathBuf,
    },
    /// Resolve authored UI rectangles, clipping, focus and input diagnostics.
    UiLayout {
        #[arg(long, default_value = ".")]
        project: PathBuf,
        #[arg(long, alias = "request-json")]
        request: PathBuf,
    },
    /// Resolve up to sixteen guarded authored UI observations in one call.
    UiLayoutBatch {
        #[arg(long, default_value = ".")]
        project: PathBuf,
        #[arg(long, alias = "request-json")]
        request: PathBuf,
    },
    /// Apply, undo, inspect or recover one guarded group of authored scene edits.
    Transact {
        #[arg(long, default_value = ".")]
        project: PathBuf,
        #[arg(long, alias = "request-json")]
        request: PathBuf,
    },
    /// Inspect a world graph or resolve its pinned multi-scene bundle.
    World {
        #[arg(long, default_value = ".")]
        project: PathBuf,
        #[arg(long, alias = "request-json")]
        request: PathBuf,
    },
    /// Inspect/prepare GLB characters, or prepare/validate local character, interaction and objective/game-flow recipes.
    Character {
        #[arg(long, default_value = ".")]
        project: PathBuf,
        #[arg(long, alias = "request-json")]
        request: PathBuf,
    },
    /// Run a guarded isolated debugger operation described by engine schema.
    Debug {
        #[arg(long, default_value = ".")]
        project: PathBuf,
        #[arg(long, alias = "request-json")]
        request: PathBuf,
    },
    #[command(hide = true)]
    DebugWorker {
        #[arg(long, hide = true)]
        parent_watch: bool,
    },
    #[command(hide = true)]
    ChangeJobWorker {
        #[arg(long)]
        project: PathBuf,
        #[arg(long)]
        job_id: String,
        #[arg(long)]
        generation: u64,
    },
    /// Discover component schemas and the validation catalog identity.
    Schema,
    /// List the capabilities implemented by this local CLI.
    Capabilities,
    /// Expose project tools through MCP 2025-11-25 stdio.
    Mcp {
        #[arg(long, default_value = ".")]
        project: PathBuf,
        #[arg(long, default_value = "web")]
        web: PathBuf,
        /// Serve compact tool schemas (preserving full engine_discover) to cut LLM context overhead.
        #[arg(long)]
        compact_schemas: bool,
    },
    /// Discover scenes, imported assets, and supported project operations.
    Project {
        #[arg(long, default_value = ".")]
        project: PathBuf,
        /// Return a compact read-only bootstrap summary (build status, scenes with entity counts, test suite, counts) without capabilities schemas or implicit builds.
        #[arg(long)]
        summary: bool,
    },
    /// Run an authoritative loopback multiplayer session with per-peer invitations.
    NetworkServe {
        #[arg(long, default_value = ".")]
        project: PathBuf,
        #[arg(long)]
        scene: String,
        #[arg(long, default_value_t = 4198)]
        port: u16,
        #[arg(long, default_value = "web")]
        web: PathBuf,
        #[arg(long)]
        tickets: PathBuf,
        #[arg(long)]
        view: Option<PathBuf>,
        /// Private HTTPS reverse-proxy configuration (origin and bridge token).
        #[arg(long)]
        proxy: Option<PathBuf>,
    },
    /// Serve authenticated durable progress slots (optional HTTPS proxy ingress).
    CloudProgressServe {
        #[arg(long)]
        store: PathBuf,
        #[arg(long)]
        credentials: PathBuf,
        #[arg(long, default_value_t = 4199)]
        port: u16,
        #[arg(long)]
        proxy: Option<PathBuf>,
    },
    /// Serve the project API and browser editor on loopback.
    Serve {
        #[arg(long, default_value = ".")]
        project: PathBuf,
        #[arg(long, default_value_t = 4180)]
        port: u16,
        #[arg(long, default_value = "web")]
        web: PathBuf,
        /// Internal supervisor lifetime channel; EOF on stdin terminates the service.
        #[arg(long, hide = true)]
        parent_watch: bool,
    },
    /// Export a selected scene, referenced assets, and built web runtime.
    Export {
        #[arg(long, default_value = ".")]
        project: PathBuf,
        #[arg(long)]
        scene: String,
        #[arg(long, default_value = "web")]
        web: PathBuf,
        #[arg(long)]
        output: PathBuf,
        #[command(flatten)]
        options: export::ExportOptions,
    },
    /// Create a scene-only sample or an independent Rust game project.
    New {
        path: PathBuf,
        #[arg(long, default_value = "scene", value_parser = ["scene", "game"])]
        template: String,
    },
    /// Discover or mutate reusable prefab sources and instances.
    Prefab {
        #[arg(value_parser = ["list", "inspect", "prepare", "preview", "put", "capture", "instantiate", "rebase", "set_parameters"])]
        operation: String,
        #[arg(long, default_value = ".")]
        project: PathBuf,
        #[arg(long, alias = "request-json")]
        request: Option<PathBuf>,
    },
    /// Compile an independent application's native and browser runtimes.
    Build {
        #[arg(long, default_value = ".")]
        project: PathBuf,
        #[arg(long, value_enum, default_value = "release")]
        profile: toolchain::BuildProfile,
        /// Build and publish only the native runtime (skips Wasm compilation and wasm-bindgen).
        #[arg(long)]
        native_only: bool,
    },
    /// Check authored scenes and target prerequisites without building or running startup.
    Doctor {
        #[arg(long, default_value = ".")]
        project: PathBuf,
        #[command(flatten)]
        options: doctor::DoctorRequest,
    },
    /// Inspect source/build identities and diagnostics without compiling.
    BuildStatus {
        #[arg(long, default_value = ".")]
        project: PathBuf,
    },
    /// Play in a native desktop window (or --target web), without Studio.
    Play(play::PlayOptions),
    /// Build and watch a game project, serving its last successful build.
    Dev {
        #[arg(long, default_value = ".")]
        project: PathBuf,
        #[arg(long, default_value_t = 4180)]
        port: u16,
    },
    /// Run the manifest's scenario assertion suite using its compiled application.
    Test {
        #[arg(long, default_value = ".")]
        project: PathBuf,
        /// Run Rust tests only; scenario evidence is not produced by this scope.
        #[arg(long)]
        rust_only: bool,
        /// Run one named Cargo integration test target with the selected game configuration.
        #[arg(long, value_name = "NAME")]
        rust_target: Option<String>,
        /// Return bounded evidence per scenario, preserving authored projection paths.
        #[arg(long)]
        compact: bool,
    },
    #[command(hide = true)]
    ProjectOperation {
        #[arg(long)]
        project: PathBuf,
        #[arg(long)]
        operation: String,
    },
    #[command(hide = true)]
    ProjectOperationWorker {
        #[arg(long)]
        project: PathBuf,
        #[arg(long)]
        parent_watch: bool,
    },
    /// Validate a scene and return document and semantic revisions.
    Check { scene: PathBuf },
    /// Return validated scene content and the guards needed for an edit.
    Inspect {
        scene: PathBuf,
        #[arg(long)]
        project: Option<PathBuf>,
        #[arg(long)]
        source_only: bool,
        /// Omit full component payloads and return guards plus a compact entity directory.
        #[arg(long)]
        summary: bool,
        /// Return only the specified entity UUIDs (repeatable or comma-separated).
        #[arg(long = "entity-id", value_delimiter = ',')]
        entity_ids: Vec<String>,
    },
    /// Run fixed-tick native simulation. Inputs are a JSON array of frames.
    Simulate {
        scene: PathBuf,
        #[arg(long, default_value_t = 60)]
        ticks: u32,
        #[arg(long, default_value_t = 1)]
        seed: u64,
        #[arg(long)]
        inputs: Option<PathBuf>,
        #[arg(long)]
        output: Option<PathBuf>,
        /// Read only these JSON pointers plus state_hash instead of returning a full snapshot (repeatable or comma-separated, max 32).
        #[arg(long = "paths", value_delimiter = ',')]
        paths: Vec<String>,
        /// Omit the serialized checkpoint payload from the reply.
        #[arg(long)]
        no_checkpoint: bool,
    },
    /// Run named actions and evaluate assertions against generic engine state.
    Scenario {
        #[arg(long, default_value = ".")]
        project: PathBuf,
        #[arg(long, alias = "request-json")]
        request: PathBuf,
    },
    /// Compile only the native dev application and check scenarios; never publishes a paired build.
    Feedback {
        #[arg(long, default_value = ".")]
        project: PathBuf,
        #[arg(long, alias = "request-json")]
        request: PathBuf,
        /// Interpret --request as a batch of named scenarios.
        #[arg(long)]
        batch: bool,
        /// Optional JSON array of native frame captures; requires a single scenario.
        #[arg(long)]
        captures: Option<PathBuf>,
        /// Save a PNG for each scenario UI observation in an existing directory.
        #[arg(long, value_name = "DIR", conflicts_with_all = ["captures", "batch"])]
        capture_ui: Option<PathBuf>,
        /// Entire game worker deadline (including every batch case); compilation is outside it.
        #[arg(long)]
        timeout_ms: Option<u64>,
        /// Validation policy of every case: full (default) or periodic:N (scene scenarios; N in 1..=600).
        #[arg(long)]
        validation: Option<String>,
    },
    /// Check successive scene edits. Send one feedback request per stdin line; close stdin to finish.
    FeedbackSession {
        #[arg(long, default_value = ".")]
        project: PathBuf,
    },
    #[command(hide = true)]
    FeedbackSessionWorker {
        #[arg(long)]
        parent_watch: bool,
    },
    #[command(hide = true)]
    FeedbackWorker {
        #[arg(long)]
        parent_watch: bool,
    },
    /// Measure a pinned scenario on a fresh selected build without rebuilding.
    Profile {
        #[arg(long, default_value = ".")]
        project: PathBuf,
        #[arg(long, alias = "request-json")]
        request: PathBuf,
    },
    /// Apply a guarded project.apply request to exactly one scene file.
    Apply {
        scene: PathBuf,
        /// Validate project assets and treat SCENE as a confined project-relative path.
        #[arg(long)]
        project: Option<PathBuf>,
        #[arg(long, alias = "request-json")]
        request: PathBuf,
        /// Validate guards, operations, schemas and assets without writing the scene or journal.
        #[arg(long)]
        dry_run: bool,
    },
    /// Create a new transaction restoring a transaction's previous bytes.
    Undo {
        scene: PathBuf,
        /// Treat SCENE as a confined project-relative path.
        #[arg(long)]
        project: Option<PathBuf>,
        #[arg(long)]
        transaction: String,
        #[arg(long)]
        request_id: Option<String>,
    },
    /// Recover a pending decision and retrieve its durable request receipt.
    Transaction {
        scene: PathBuf,
        #[arg(long)]
        request_id: String,
    },
}

#[derive(Debug, Serialize)]
pub struct CliError {
    pub code: String,
    pub message: String,
    pub details: Value,
}

impl CliError {
    pub fn new(code: &str, message: impl Into<String>, details: Value) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            details,
        }
    }

    pub fn io(path: &Path, error: std::io::Error) -> Self {
        Self::new("io_error", error.to_string(), json!({ "path": path }))
    }
}

impl std::fmt::Display for CliError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for CliError {}

pub fn execute(cli: Cli) -> Result<Value, CliError> {
    if let Some(result) = toolchain::dispatch_cli(&cli) {
        return result;
    }
    match cli.command {
        Command::UiBitmapFont(args) => bitmap_font::prepare(args),
        Command::AssetImport { project, path } => {
            project::Project::open(&project)?.import_asset_path(&path)
        }
        Command::Assets { project } => {
            Ok(json!({"assets": project::Project::open(&project)?.assets()?}))
        }
        Command::Verify(args) => verification::run(args),
        Command::VerifyPackage {
            package,
            expect_channel,
        } => verify_package::verify(&package, expect_channel),
        Command::AndroidGradleWarmup => export::android_gradle_warmup(),
        Command::Doctor { project, options } => project::Project::open(&project)?.doctor(options),
        Command::TestSuite {
            project,
            with_build,
        } => {
            let project = project::Project::open(&project)?;
            let mut suite = project.verification_suite()?;
            if with_build {
                suite["build"] = toolchain::status(project.root())?;
            }
            Ok(suite)
        }
        Command::Change { project, request } => {
            project::Project::open(&project)?.change(changes::ChangeRequest::from_json(
                &read_request_bytes(&request, changes::MAX_REQUEST_BYTES as u64)?,
            )?)
        }
        Command::Discover { project, request } => {
            project::Project::open(&project)?.discover(discovery::DiscoveryRequest::from_json(
                &read_request_bytes(&request, discovery::MAX_REQUEST_BYTES as u64)?,
            )?)
        }
        Command::NativeAuthoring { project, request } => project::Project::open(&project)?
            .native_authoring(
                toolchain::native_authoring::NativeAuthoringRequest::from_json(
                    &read_request_bytes(
                        &request,
                        toolchain::native_authoring::MAX_REQUEST_BYTES as u64,
                    )?,
                )?,
            ),
        Command::NativeAuthoringWorker { .. } => Err(CliError::new(
            "native_authoring_protocol",
            "Native authoring workers require a supervised parent-watch channel",
            json!({}),
        )),
        Command::Query { project, request } => {
            project::Project::open(&project)?.query(query::QueryRequest::from_json(
                &read_request_bytes(&request, query::MAX_REQUEST_BYTES as u64)?,
            )?)
        }
        Command::Transact { project, request } => {
            let request =
                serde_json::from_slice(&read_request_bytes(&request, MAX_DOCUMENT_BYTES)?)
                    .map_err(|error| {
                        request_deserialization_error(
                            "invalid_transaction_request",
                            "transact",
                            error,
                        )
                    })?;
            project::Project::open(&project)?.transaction(request)
        }
        Command::Debug { project, request } => {
            let request =
                serde_json::from_slice(&read_request_bytes(&request, MAX_DOCUMENT_BYTES)?)
                    .map_err(|e| {
                        request_deserialization_error("invalid_debug_request", "debug", e)
                    })?;
            project::Project::open(&project)?.debug(request)
        }
        Command::DebugWorker { parent_watch } => {
            if parent_watch {
                debug::worker::run_stdio_with_parent_watch()
            } else {
                debug::worker::run_stdio()
            }
        }
        Command::ChangeJobWorker {
            project,
            job_id,
            generation,
        } => changes::run_job_worker(&project, &job_id, generation),
        Command::UiLayout { project, request } => {
            let request =
                serde_json::from_slice(&read_request_bytes(&request, MAX_DOCUMENT_BYTES)?)
                    .map_err(|e| {
                        request_deserialization_error("invalid_ui_request", "ui-layout", e)
                    })?;
            project::Project::open(&project)?.ui_layout(request)
        }
        Command::UiLayoutBatch { project, request } => {
            let request = serde_json::from_slice(&read_request_bytes(&request, 64 * 1024)?)
                .map_err(|e| {
                    request_deserialization_error("invalid_ui_request", "ui-layout-batch", e)
                })?;
            project::Project::open(&project)?.ui_layout_batch(request)
        }
        Command::Schema => schema::full_schema(),
        Command::Capabilities => {
            let mut value = json!({
            "protocol_version": "1.0",
            "doctor":{"command":"engine doctor --project ROOT --target web","scope":"read-only static authored-scene and target prerequisite checks; no builds/startup/devices","success":"Inspect result.passed and coverage; not game acceptance"},
            "verification": verification::capabilities(),
            "asset_import": {"command":"engine asset-import --project ROOT --path sources/asset.png", "receipt_reference":"result.asset_id", "list_command":"engine assets --project ROOT"},
            "scope": "local_project",
            "transaction_scope": "guarded_project_scene_groups; legacy_apply_is_single_scene",
            "document_revision": "sha256_of_exact_file_bytes",
            "scene_revision": "canonical_model_revision",
            "max_simulation_ticks": 100_000,
            "max_seed": u32::MAX,
            "max_asset_bytes": project::MAX_ASSET_BYTES,
            "max_export_content_bytes": project::MAX_EXPORT_BYTES,
            "export_targets": export::targets(),
            "export_options_schema": export::options_schema(),
            "max_document_bytes": MAX_DOCUMENT_BYTES,
            "max_world_bytes": world::MAX_WORLD_BYTES,
            "max_operations": store::MAX_OPERATIONS,
            "debug_limits": debug::schema::limits(),
            "profile_limits": profile::limits(),
            "progress_limits": progress::limits(),
            "progress_schema": progress::request_schema(),
            "platform_limits": platform::limits(),
            "platform_schema": platform::request_schema(),
            "native_authoring_schema": toolchain::native_authoring::request_schema(),
            "transaction_limits": transaction::limits(),
            "validation_catalog": catalog_revision(),
            "build_profiles": {
                "supported": ["dev", "release"],
                "build_default": "release",
                "dev_watcher": "dev",
                "production_export": "release",
                "profile_is_part_of_application_identity": true,
                "export_preserves_selected_preview": true
            },
            "authoring_operations": [
                "entity.create",
                "entity.delete",
                "entity.rename",
                "entity.reparent",
                "component.add",
                "component.remove",
                "component.set",
                "scene.replace"
            ],
            "limitations": [
                "Group transactions cover declared scenes and their prefab instances; Rust code, build files and prefab source archives are outside scope",
                "No runtime hot application",
                "Group isolation requires cooperating Project operations and their project lock; raw filesystem readers can observe partial publication"
            ],
            });
            value["operations"] = json!([
                "schema",
                "discover",
                "native_authoring.discover",
                "native_authoring.inspect",
                "native_authoring.apply",
                "native_authoring.ui_layout_batch",
                "debug",
                "new",
                "project",
                "check",
                "inspect",
                "ui_layout",
                "ui_layout_batch",
                "simulate",
                "project.apply",
                "project.undo",
                "transaction.get",
                "project.transaction.apply",
                "project.transaction.undo",
                "project.transaction.status",
                "project.transaction.recover",
                "scene.create",
                "assets.import",
                "assets.list",
                "tiles.inspect",
                "tiles.prepare",
                "tiles.preview",
                "progress.catalog",
                "progress.inspect",
                "progress.prepare",
                "progress.verify",
                "progress.capture",
                "platform.catalog",
                "platform.schema",
                "platform.inspect",
                "platform.validate_event",
                "platform.bindings_template",
                "platform.journal",
                "platform.simulate",
                "audio.inspect",
                "audio.preview",
                "sequence.inspect",
                "behavior.inspect",
                "behavior.prepare",
                "sequence.prepare",
                "sequence.preview",
                "sprites.inspect",
                "sprites.pack",
                "sprites.preview",
                "effects.inspect",
                "effects.preview",
                "trails.inspect",
                "trails.prepare",
                "trails.preview",
                "material.inspect",
                "material.prepare",
                "material.preview",
                "collider.inspect",
                "collider.prepare",
                "navigation.inspect",
                "navigation.prepare",
                "navigation.prepare_triangles",
                "navigation.prepare_asset",
                "navigation.route",
                "navigation2d.inspect",
                "navigation2d.prepare",
                "navigation2d.route",
                "character.inspect",
                "character.prepare",
                "character.retarget",
                "character.map_rig",
                "world.inspect",
                "world.bundle",
                "scenario.session",
                "feedback.native_scenario",
                "feedback.native_batch",
                "feedback.native_captures",
                "export",
                "scenario",
                "profile",
                "build",
                "build.status",
                "dev",
                "test",
                "test.suite",
                "prefab.list",
                "prefab.inspect",
                "prefab.prepare",
                "prefab.preview",
                "prefab.set_parameters",
                "prefab.put",
                "prefab.capture",
                "prefab.instantiate",
                "prefab.rebase"
            ]);
            value["discovery_schema"] = discovery::request_schema();
            value["discovery_limits"] = discovery::limits();
            value["change_schema"] = changes::request_schema();
            value["change_limits"] = changes::limits();
            value["query_schema"] = query::request_schema();
            value["query_limits"] = query::limits();
            value["asset_pipeline_schema"] = asset_pipeline::request_schema();
            value["asset_pipeline_limits"] = asset_pipeline::limits();
            value["operations"]
                .as_array_mut()
                .expect("capability operations")
                .extend([
                    json!("change.suite"),
                    json!("change.prepare"),
                    json!("change.status"),
                    json!("change.evaluate"),
                    json!("change.job_start"),
                    json!("change.job_status"),
                    json!("change.job_cancel"),
                    json!("change.job_resume"),
                    json!("change.bundle"),
                    json!("change.publish"),
                    json!("query.entities"),
                    json!("query.asset_consumers"),
                    json!("query.guards"),
                    json!("asset_pipeline.inspect"),
                    json!("asset_pipeline.prepare"),
                    json!("asset_pipeline.apply"),
                ]);
            Ok(value)
        }
        Command::Scenario { project, request } => {
            let request =
                serde_json::from_slice(&read_request_bytes(&request, MAX_DOCUMENT_BYTES)?)
                    .map_err(|error| {
                        request_deserialization_error("invalid_request", "scenario", error)
                    })?;
            project::Project::open(&project)?.scenario(request)
        }
        Command::Feedback {
            project,
            request,
            timeout_ms,
            batch,
            captures,
            capture_ui,
            validation,
        } => {
            let validation = validation
                .map(|text| {
                    engine_core::ValidationPolicy::parse(&text)
                        .map_err(|error| CliError::new("invalid_request", error, json!({})))
                })
                .transpose()?;
            let bytes = read_request_bytes(&request, MAX_DOCUMENT_BYTES)?;
            if batch {
                if captures.is_some() {
                    return Err(CliError::new(
                        "invalid_feedback_capture",
                        "Frame captures require a single feedback scenario",
                        json!({}),
                    ));
                }
                let mut request: toolchain::feedback::FeedbackBatchRequest =
                    serde_json::from_slice(&bytes).map_err(|error| {
                        request_deserialization_error("invalid_request", "feedback-batch", error)
                    })?;
                request.timeout_ms = timeout_ms.unwrap_or(request.timeout_ms);
                request.validation = validation.unwrap_or(request.validation);
                return project::Project::open(&project)?.feedback_batch(request);
            }
            let scenario: scenario::ScenarioRequest =
                serde_json::from_slice(&bytes).map_err(|error| {
                    request_deserialization_error("invalid_request", "feedback", error)
                })?;
            let captures = if let Some(directory) = capture_ui {
                toolchain::feedback::FeedbackCapture::for_ui(&scenario.ui_observations, &directory)?
            } else if let Some(path) = captures {
                serde_json::from_slice(&read_request_bytes(&path, MAX_DOCUMENT_BYTES)?).map_err(
                    |error| CliError::new("invalid_request", error.to_string(), json!({})),
                )?
            } else {
                Vec::new()
            };
            let timeout_ms = timeout_ms.unwrap_or_else(|| {
                toolchain::feedback::default_timeout_for_ticks(u64::from(scenario.ticks))
            });
            project::Project::open(&project)?.feedback(toolchain::feedback::FeedbackRequest {
                scenario,
                captures,
                timeout_ms,
                validation: validation.unwrap_or_default(),
            })
        }
        Command::FeedbackSession { project } => toolchain::feedback::session::run(&project),
        Command::FeedbackSessionWorker { .. } | Command::FeedbackWorker { .. } => {
            Err(CliError::new(
                "feedback_protocol",
                "Feedback workers require a supervised parent-watch channel",
                json!({}),
            ))
        }
        Command::Profile { project, request } => {
            let request =
                serde_json::from_slice(&read_request_bytes(&request, MAX_DOCUMENT_BYTES)?)
                    .map_err(|error| {
                        CliError::new(
                            "invalid_profile_request",
                            error.to_string(),
                            json!({
                                "operation": "profile",
                                "discover": {"operation": "get", "kind": "operation", "name": "profile"},
                                "hint": "scenario.actions contains complete input frames, not bare action maps",
                                "example": {"scenario": {"path": "scenes/main.scene.json", "ticks": 1, "actions": [{"actions": {"move_x": 1.0}}]}}
                            }),
                        )
                    })?;
            project::Project::open(&project)?.profile_input(request)
        }
        Command::Project { project, summary } => {
            let project = project::Project::open(&project)?;
            if summary {
                project.describe_summary()
            } else {
                project.describe()
            }
        }
        Command::AssetPipeline { project, request } => project::Project::open(&project)?
            .asset_pipeline(asset_pipeline::AssetRequest::from_json(
                &read_request_bytes(&request, asset_pipeline::MAX_REQUEST_BYTES as u64)?,
            )?),
        Command::Progress { project, request } => {
            project::Project::open(&project)?.progress(progress::ProgressRequest::from_json(
                &read_request_bytes(&request, progress::MAX_REQUEST_BYTES as u64)?,
            )?)
        }
        Command::Platform { project, request } => {
            project::Project::open(&project)?.platform(platform::PlatformRequest::from_json(
                &read_request_bytes(&request, platform::MAX_REQUEST_BYTES as u64)
                    .map_err(platform::oversize)?,
            )?)
        }
        Command::Audio { project, request } => project::Project::open(&project)?.audio(
            serde_json::from_slice(&read_request_bytes(&request, MAX_DOCUMENT_BYTES)?)
                .map_err(|e| request_deserialization_error("serialization_error", "audio", e))?,
        ),
        Command::Behavior { project, request } => project::Project::open(&project)?.behavior(
            serde_json::from_slice(&read_request_bytes(&request, MAX_DOCUMENT_BYTES)?)
                .map_err(|e| request_deserialization_error("serialization_error", "behavior", e))?,
        ),
        Command::Sequence { project, request } => project::Project::open(&project)?.sequence(
            serde_json::from_slice(&read_request_bytes(&request, MAX_DOCUMENT_BYTES)?)
                .map_err(|e| request_deserialization_error("serialization_error", "sequence", e))?,
        ),
        Command::Tiles { project, request } => project::Project::open(&project)?.tiles(
            serde_json::from_slice(&read_request_bytes(&request, MAX_DOCUMENT_BYTES)?)
                .map_err(|e| request_deserialization_error("serialization_error", "tiles", e))?,
        ),
        Command::Sprites { project, request } => project::Project::open(&project)?.sprites(
            serde_json::from_slice(&read_request_bytes(&request, MAX_DOCUMENT_BYTES)?)
                .map_err(|e| request_deserialization_error("serialization_error", "sprites", e))?,
        ),
        Command::Effects { project, request } => project::Project::open(&project)?.effects(
            serde_json::from_slice(&read_request_bytes(&request, MAX_DOCUMENT_BYTES)?)
                .map_err(|e| request_deserialization_error("serialization_error", "effects", e))?,
        ),
        Command::Trails { project, request } => project::Project::open(&project)?.trails(
            serde_json::from_slice(&read_request_bytes(&request, MAX_DOCUMENT_BYTES)?)
                .map_err(|e| request_deserialization_error("serialization_error", "trails", e))?,
        ),
        Command::Material { project, request } => project::Project::open(&project)?.material(
            serde_json::from_slice(&read_request_bytes(&request, MAX_DOCUMENT_BYTES)?)
                .map_err(|e| request_deserialization_error("serialization_error", "material", e))?,
        ),
        Command::Collider { project, request } => project::Project::open(&project)?.collider(
            serde_json::from_slice(&read_request_bytes(&request, MAX_DOCUMENT_BYTES)?)
                .map_err(|e| request_deserialization_error("serialization_error", "collider", e))?,
        ),
        Command::Navigation { project, request } => project::Project::open(&project)?.navigation(
            serde_json::from_slice(&read_request_bytes(&request, MAX_DOCUMENT_BYTES)?).map_err(
                |e| request_deserialization_error("serialization_error", "navigation", e),
            )?,
        ),
        Command::Navigation2d { project, request } => project::Project::open(&project)?
            .navigation2d(
                serde_json::from_slice(&read_request_bytes(&request, MAX_DOCUMENT_BYTES)?)
                    .map_err(|e| {
                        request_deserialization_error("serialization_error", "navigation2d", e)
                    })?,
            ),
        Command::Character { project, request } => project::Project::open(&project)?.character(
            serde_json::from_slice(&read_request_bytes(&request, MAX_DOCUMENT_BYTES)?).map_err(
                |e| request_deserialization_error("serialization_error", "character", e),
            )?,
        ),
        Command::World { project, request } => project::Project::open(&project)?.world(
            serde_json::from_slice(&read_request_bytes(&request, MAX_DOCUMENT_BYTES)?)
                .map_err(|e| request_deserialization_error("serialization_error", "world", e))?,
        ),
        Command::Mcp {
            project,
            web,
            compact_schemas,
        } => {
            mcp::run_stdio_with_options(&project, &web, compact_schemas)?;
            Ok(Value::Null)
        }
        Command::NetworkServe {
            project,
            scene,
            port,
            web,
            tickets,
            view,
            proxy,
        } => network::serve_project(
            &project,
            &scene,
            &web,
            port,
            &tickets,
            view.as_deref(),
            proxy.as_deref(),
        ),
        Command::CloudProgressServe {
            store,
            credentials,
            port,
            proxy,
        } => cloud_progress::serve(&store, &credentials, port, proxy.as_deref()),
        Command::Serve {
            project,
            port,
            web,
            parent_watch: _,
        } => {
            if toolchain::has_manifest(&project) && !engine_runtime::has_application() {
                return toolchain::serve_project(&project, port);
            }
            service::ProjectService::bind(&project, &web, port)?.run()
        }
        Command::Export {
            project,
            scene,
            web,
            output,
            options,
        } => project::Project::open(&project)?.export_with_options(&scene, &web, &output, options),
        Command::Prefab {
            operation,
            project,
            request,
        } => {
            let args = match request {
                Some(path) => {
                    serde_json::from_slice(&read_request_bytes(&path, MAX_DOCUMENT_BYTES)?)
                        .map_err(serialization_error)?
                }
                None => json!({}),
            };
            project::Project::open(&project)?.prefab_operation(&operation, args)
        }
        Command::Build {
            project,
            profile,
            native_only,
        } => {
            if native_only {
                toolchain::build_native_only(&project, profile)
            } else {
                toolchain::build_with_profile(&project, profile)
            }
        }
        Command::BuildStatus { project } => toolchain::status(&project),
        Command::Dev { project, port } => toolchain::dev(&project, port),
        Command::Play(options) => play::run(options),
        Command::Test {
            project,
            rust_only,
            rust_target,
            compact,
        } => {
            if let Some(target) = rust_target {
                toolchain::test_rust_target(&project, &target)
            } else if rust_only {
                toolchain::test_rust_project(&project)
            } else {
                toolchain::test_project_with_options(&project, toolchain::TestOptions { compact })
            }
        }
        Command::ProjectOperation { project, operation } => {
            toolchain::execute_bridge(&project, &operation)
        }
        Command::ProjectOperationWorker { .. } => Err(CliError::new(
            "operation_session_protocol",
            "Project operation session workers require a supervised parent-watch channel",
            json!({}),
        )),
        Command::New { path, template } => {
            if template == "game" {
                return toolchain::scaffold(&path);
            }
            if template != "scene" {
                return Err(CliError::new(
                    "unknown_template",
                    "Templates are scene and game",
                    json!({}),
                ));
            }
            // create_dir refuses an existing directory, so new never replaces user files.
            if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
                fs::create_dir_all(parent).map_err(|e| CliError::io(parent, e))?;
            }
            fs::create_dir(&path).map_err(|error| {
                if error.kind() == std::io::ErrorKind::AlreadyExists {
                    CliError::new(
                        "path_exists",
                        "Project path already exists; choose a new directory",
                        json!({ "path": path }),
                    )
                } else {
                    CliError::io(&path, error)
                }
            })?;
            let scene_path = path.join("scene.json");
            let contents = sample_scene()
                .to_pretty_json()
                .map_err(serialization_error)?;
            atomic_write_new(&scene_path, contents.as_bytes())?;
            let store = SceneStore::open(&scene_path)?;
            let scene = store.read_scene()?;
            Ok(json!({
                "project": fs::canonicalize(&path).map_err(|e| CliError::io(&path, e))?,
                "scene": store.scene_path(),
                "document_id": scene.document_id,
                "document_revision": scene.document_revision,
                "scene_revision": scene.model.revision(),
            }))
        }
        Command::Check { scene } => {
            let store = SceneStore::open(&scene)?;
            let loaded = store.read_scene()?;
            Ok(json!({
                "valid": true,
                "document_id": loaded.document_id,
                "document_revision": loaded.document_revision,
                "scene_revision": loaded.model.revision(),
                "validation_catalog": catalog_revision(),
                "diagnostics": [],
            }))
        }
        Command::Inspect {
            scene,
            project: Some(root),
            source_only,
            summary,
            entity_ids,
        } => {
            if entity_ids.len() > 256 {
                return Err(CliError::new(
                    "invalid_arguments",
                    "entity-id may list at most 256 entities",
                    json!({"maximum": 256, "actual": entity_ids.len()}),
                ));
            }
            let project = project::Project::open(&root)?;
            let path = scene.to_str().ok_or_else(|| {
                CliError::new("invalid_path", "Scene path must be UTF-8", Value::Null)
            })?;
            project.inspect_filtered(path, source_only, summary, &entity_ids)
        }
        Command::Inspect {
            scene,
            project: None,
            source_only,
            summary,
            entity_ids,
        } => {
            if entity_ids.len() > 256 {
                return Err(CliError::new(
                    "invalid_arguments",
                    "entity-id may list at most 256 entities",
                    json!({"maximum": 256, "actual": entity_ids.len()}),
                ));
            }
            let report = inspect_scene(&scene, !source_only)?;
            Ok(project::project_inspection(report, summary, &entity_ids))
        }
        Command::Simulate {
            scene,
            ticks,
            seed,
            inputs,
            output,
            paths,
            no_checkpoint,
        } => {
            if ticks > 100_000 {
                return Err(CliError::new(
                    "tick_limit",
                    "A run may advance at most 100000 ticks",
                    json!({ "requested": ticks, "maximum": 100_000 }),
                ));
            }
            if !paths.is_empty() {
                scenario::ScenarioResponse::Compact {
                    paths: paths.clone(),
                }
                .validate()?;
            }
            let (original_scene_path, loaded) = {
                let store = SceneStore::open(&scene)?;
                (store.scene_path().to_path_buf(), store.read_scene()?)
            };
            let frames: Vec<InputFrame> = match inputs {
                Some(path) => {
                    serde_json::from_slice(&read_request_bytes(&path, MAX_DOCUMENT_BYTES)?)
                        .map_err(|error| {
                            CliError::new(
                                "invalid_inputs",
                                error.to_string(),
                                json!({ "path": path }),
                            )
                        })?
                }
                None => Vec::new(),
            };
            if frames.len() > ticks as usize {
                return Err(CliError::new(
                    "unused_inputs",
                    "Input array has frames beyond the requested run",
                    json!({ "frames": frames.len(), "ticks": ticks }),
                ));
            }
            let scene_revision = loaded.model.revision();
            let document_revision = loaded.document_revision;
            let mut simulation = Simulation::new(loaded.model, seed).map_err(runtime_error)?;
            let mut frames = frames.into_iter();
            for _ in 0..ticks {
                simulation
                    .step(frames.next().unwrap_or_default())
                    .map_err(runtime_error)?;
            }
            let result = project::build_simulate_output(
                &simulation,
                document_revision,
                scene_revision,
                ticks,
                seed,
                &paths,
                no_checkpoint,
            )?;
            if let Some(path) = output {
                if fs::canonicalize(&path).ok().as_ref() == Some(&original_scene_path) {
                    return Err(CliError::new(
                        "output_conflict",
                        "Simulation output cannot replace its source scene",
                        json!({ "path": path }),
                    ));
                }
                if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
                    fs::create_dir_all(parent).map_err(|e| CliError::io(parent, e))?;
                }
                atomic_write_new(
                    &path,
                    &serde_json::to_vec_pretty(&result).map_err(serialization_error)?,
                )?;
            }
            Ok(result)
        }
        Command::Apply {
            scene,
            project,
            request,
            dry_run,
        } => {
            let mut request: store::ApplyRequest = serde_json::from_slice(&read_request_bytes(
                &request,
                MAX_DOCUMENT_BYTES,
            )?)
            .map_err(|error| {
                CliError::new(
                    "invalid_request",
                    error.to_string(),
                    json!({
                        "path": request,
                        "operation": "apply",
                        "discover": {"operation": "get", "kind": "operation", "name": "apply"}
                    }),
                )
            })?;
            if dry_run {
                request.params.dry_run = true;
            }
            match project {
                Some(root) => {
                    project::Project::open(&root)?.apply(relative_scene_text(&scene)?, request)
                }
                None if request.params.dry_run => {
                    SceneStore::open_for_observation(&scene)?.apply(request)
                }
                None => SceneStore::open(&scene)?.apply(request),
            }
        }
        Command::Undo {
            scene,
            project,
            transaction,
            request_id,
        } => {
            let request_id = request_id.unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
            match project {
                Some(root) => project::Project::open(&root)?.undo(
                    relative_scene_text(&scene)?,
                    &transaction,
                    request_id,
                ),
                None => SceneStore::open(&scene)?.undo(&transaction, request_id),
            }
        }
        Command::Transaction { scene, request_id } => {
            let store = SceneStore::open(&scene)?;
            store.transaction(&request_id)
        }
    }
}

fn relative_scene_text(scene: &Path) -> Result<&str, CliError> {
    scene.to_str().ok_or_else(|| {
        CliError::new(
            "invalid_path",
            "Project-relative scene path must be valid Unicode",
            json!({}),
        )
    })
}

/// Shared inspection envelope; discovery may omit expensive runtime composition.
/// An authored scene and its original guards travel together after source admission.
struct SceneInspection {
    model: engine_model::Scene,
    report: Value,
}

impl SceneInspection {
    fn read(store: &SceneStore, display_path: &Path) -> Result<Self, CliError> {
        let loaded = store.read_scene()?;
        let report = json!({
            "path": display_path,
            "document_id": loaded.document_id,
            "document_revision": loaded.document_revision,
            "scene_revision": loaded.model.revision(),
            "validation_catalog": catalog_revision(),
            "scene": loaded.value,
        });
        Ok(Self {
            model: loaded.model,
            report,
        })
    }

    /// Startup executes trusted game code. Call after releasing all source guards.
    fn finish(mut self, include_runtime: bool) -> Value {
        if include_runtime {
            match Simulation::new(self.model, 1) {
                Ok(simulation) => self.report["runtime_catalog"] = simulation.catalog(),
                Err(error) => self.report["runtime_diagnostic"] = json!(error),
            }
        }
        self.report
    }
}

fn inspect_scene(scene: &Path, include_runtime: bool) -> Result<Value, CliError> {
    let inspection = {
        let store = if include_runtime {
            SceneStore::open(scene)?
        } else {
            SceneStore::open_for_observation(scene)?
        };
        SceneInspection::read(&store, store.scene_path())?
    };
    Ok(inspection.finish(include_runtime))
}

fn read_request_bytes(path: &Path, max_bytes: u64) -> Result<Vec<u8>, CliError> {
    if path == Path::new("-") {
        use std::io::Read;
        let mut bytes = Vec::new();
        std::io::stdin()
            .take(max_bytes.saturating_add(1))
            .read_to_end(&mut bytes)
            .map_err(|error| CliError::io(path, error))?;
        if bytes.len() as u64 > max_bytes {
            return Err(CliError::new(
                "size_limit",
                "Stdin request exceeds its maximum size",
                json!({ "path": "-", "maximum": max_bytes }),
            ));
        }
        return Ok(bytes);
    }
    if let Some(text) = path.to_str() {
        let trimmed = text.trim_start();
        if (trimmed.starts_with('{') || trimmed.starts_with('[')) && !path.exists() {
            let bytes = text.as_bytes();
            if bytes.len() as u64 > max_bytes {
                return Err(CliError::new(
                    "size_limit",
                    "Inline JSON request exceeds its maximum size",
                    json!({ "maximum": max_bytes }),
                ));
            }
            return Ok(bytes.to_vec());
        }
    }
    read_bounded(path, max_bytes)
}

pub(crate) fn request_deserialization_error(
    code: &str,
    operation: &str,
    error: impl std::fmt::Display,
) -> CliError {
    request_deserialization_error_with_tool(code, operation, None, error)
}

pub(crate) fn request_deserialization_error_with_tool(
    code: &str,
    operation: &str,
    tool: Option<&str>,
    error: impl std::fmt::Display,
) -> CliError {
    let mut details = json!({
        "operation": operation,
        "discover": {
            "operation": "get",
            "kind": "operation",
            "name": operation
        }
    });
    if let Some(tool) = tool {
        details["tool"] = json!(tool);
    }
    CliError::new(code, error.to_string(), details)
}

fn serialization_error(error: serde_json::Error) -> CliError {
    CliError::new("serialization_error", error.to_string(), Value::Null)
}

fn wire_value(value: &impl Serialize) -> Result<Value, CliError> {
    let bytes = serde_json::to_vec(value).map_err(serialization_error)?;
    serde_json::from_slice(&bytes).map_err(serialization_error)
}

fn runtime_error(error: String) -> CliError {
    CliError::new("simulation_error", error, Value::Null)
}
