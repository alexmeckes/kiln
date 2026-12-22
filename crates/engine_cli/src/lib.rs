#[cfg(feature = "full-cli")]
mod audio_assets;
#[cfg(feature = "full-cli")]
mod bitmap_font;
mod entry;
#[cfg(feature = "full-cli")]
mod instance_assets;
#[cfg(feature = "full-cli")]
mod mesh_lod;
#[cfg(feature = "full-cli")]
mod terrain_assets;
#[cfg(feature = "full-cli")]
mod tile_assets;
pub use entry::feedback_entry_with_application;
#[cfg(feature = "full-cli")]
pub use entry::{authoring_entry_with_application, main_entry, main_entry_with_application};
#[cfg(feature = "full-cli")]
pub mod asset_audit;
#[cfg(feature = "full-cli")]
pub mod asset_pipeline;
#[cfg(feature = "full-cli")]
mod asset_references;
#[cfg(feature = "full-cli")]
pub mod audio;
#[cfg(feature = "full-cli")]
mod authoring;
#[cfg(feature = "full-cli")]
pub mod behavior;
#[cfg(feature = "full-cli")]
pub mod budget;
#[cfg(feature = "full-cli")]
pub mod changes;
#[cfg(feature = "full-cli")]
pub mod character;
#[cfg(feature = "full-cli")]
pub mod cloud_progress;
#[cfg(feature = "full-cli")]
pub mod collider;
#[cfg(feature = "full-cli")]
pub mod content;
#[cfg(feature = "full-cli")]
pub mod context;
#[cfg_attr(not(feature = "full-cli"), path = "debug_worker_slim.rs")]
pub mod debug;
#[cfg(feature = "full-cli")]
pub mod discovery;
#[cfg(feature = "full-cli")]
pub mod doctor;
#[cfg(feature = "full-cli")]
pub mod effects;
#[cfg(feature = "full-cli")]
pub mod export;
#[cfg(feature = "full-cli")]
pub mod find;
#[cfg(feature = "full-cli")]
pub mod health;
#[cfg(feature = "full-cli")]
pub mod image_diff;
#[cfg(feature = "full-cli")]
pub mod material;
#[cfg(feature = "full-cli")]
pub mod mcp;
#[cfg(feature = "full-cli")]
pub mod navigation;
#[cfg(feature = "full-cli")]
pub mod navigation2d;
#[cfg(feature = "full-cli")]
pub mod network;
#[cfg(feature = "full-cli")]
pub mod network_native;
#[cfg(feature = "full-cli")]
mod network_proxy;
#[cfg(feature = "full-cli")]
pub mod perf_fix;
#[cfg(feature = "full-cli")]
pub mod platform;
#[cfg(feature = "full-cli")]
pub mod play;
#[cfg(feature = "full-cli")]
pub mod playtest;
#[cfg(feature = "full-cli")]
pub mod profile;
#[cfg(feature = "full-cli")]
pub mod progress;
#[cfg_attr(not(feature = "full-cli"), path = "project_worker.rs")]
pub mod project;
#[cfg(feature = "full-cli")]
pub mod query;
#[cfg(feature = "full-cli")]
mod regression_suite;
#[cfg_attr(not(feature = "full-cli"), allow(dead_code))]
pub mod scenario;
#[cfg(feature = "full-cli")]
pub mod scene_diff;
#[cfg(feature = "full-cli")]
pub mod scene_tree;
#[cfg(feature = "full-cli")]
pub mod schema;
#[cfg(feature = "full-cli")]
pub mod script_check;
#[cfg(feature = "full-cli")]
pub mod scripted_runtime;
#[cfg(feature = "full-cli")]
pub mod see;
#[cfg(feature = "full-cli")]
pub mod self_teach;
#[cfg(feature = "full-cli")]
pub mod sequence;
#[cfg(feature = "full-cli")]
pub mod service;
#[cfg(feature = "full-cli")]
pub mod set;
#[cfg(feature = "full-cli")]
pub mod sprites;
#[cfg_attr(not(feature = "full-cli"), allow(dead_code))]
pub mod store;
#[cfg(feature = "full-cli")]
pub mod tiles;
#[cfg_attr(not(feature = "full-cli"), path = "toolchain/worker.rs")]
pub mod toolchain;
#[cfg(feature = "full-cli")]
pub mod trails;
#[cfg_attr(not(feature = "full-cli"), path = "transaction_worker.rs")]
pub mod transaction;
#[cfg(feature = "full-cli")]
pub mod ui;
#[cfg(feature = "full-cli")]
pub mod validate_scenes;
#[cfg(feature = "full-cli")]
pub mod verification;
#[cfg(feature = "full-cli")]
pub mod verify_package;
#[cfg(feature = "full-cli")]
pub mod why;
pub mod world;

#[cfg(feature = "full-cli")]
use clap::{Parser, Subcommand};
#[cfg(feature = "full-cli")]
use engine_legacy::sample_scene;
#[cfg(feature = "full-cli")]
use engine_runtime::{InputFrame, Simulation};
use serde::Serialize;
use serde_json::{Value, json};
#[cfg(feature = "full-cli")]
use std::fs;
use std::path::Path;
#[cfg(feature = "full-cli")]
use std::path::PathBuf;
#[cfg(feature = "full-cli")]
use store::{MAX_DOCUMENT_BYTES, SceneStore, atomic_write_new, catalog_revision, read_bounded};

#[cfg(feature = "full-cli")]
#[derive(Debug, Parser)]
#[command(
    name = "kiln",
    version,
    about = "Kiln — deterministic Rust game engine CLI, MCP server, and Studio host",
    after_help = self_teach::CORE_HELP_FOOTER
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
}

#[cfg(feature = "full-cli")]
#[derive(Debug, clap::Args)]
pub struct McpArgs {
    #[arg(long, default_value = ".")]
    pub project: PathBuf,
    #[arg(long, default_value = "web")]
    pub web: PathBuf,
    /// List every MCP tool (70+ tools) on `tools/list` instead of the default 18-tool Core surface.
    #[arg(long)]
    pub all_tools: bool,
    /// Serve compact tool schemas (default behavior; kept for backwards compatibility).
    #[arg(long, conflicts_with = "full_schemas")]
    pub compact_schemas: bool,
    /// Serve full, uncompacted JSON schemas for every MCP tool on `tools/list`.
    #[arg(long, conflicts_with = "compact_schemas")]
    pub full_schemas: bool,
}

#[cfg(feature = "full-cli")]
#[derive(Debug, clap::Args)]
pub struct ReplayReleaseArgs {
    #[arg(long, default_value = ".")]
    pub project: PathBuf,
    /// Fresh output directory outside the project or under .engine/evidence/ or test-results/.
    #[arg(long)]
    pub output: Option<PathBuf>,
    /// Write gzip-compressed snapshot artifacts instead of raw JSON.
    #[arg(long)]
    pub gzip_snapshots: bool,
    /// Node executable used to run scripts/verify-simulation.mjs.
    #[arg(long, default_value = "node")]
    pub node: String,
}

#[cfg(feature = "full-cli")]
#[derive(Debug, clap::Args)]
pub struct VerifyPackageArgs {
    /// The export output directory (holds `export-manifest.json` or `manifest.json`).
    #[arg(long)]
    pub package: PathBuf,
    /// Fail unless the package was built for this channel (lab or internal).
    #[arg(long, value_enum)]
    pub expect_channel: Option<export::ReleaseChannel>,
    /// Optional explicit target check (`web`, `windows`, `macos`, `linux`, `android`).
    #[arg(long, value_enum)]
    pub target: Option<export::ExportTarget>,
    /// Require a valid `steam_appid.txt` for a Steam-targeted desktop package.
    #[arg(long)]
    pub require_steam: bool,
    /// Require `steam_appid.txt` matching this exact positive numeric Steam AppID.
    #[arg(long)]
    pub steam_appid: Option<u32>,
}

#[cfg(feature = "full-cli")]
#[derive(Debug, clap::Args)]
pub struct NetworkServeArgs {
    #[arg(long, default_value = ".")]
    pub project: PathBuf,
    #[arg(long)]
    pub scene: String,
    #[arg(long, default_value_t = 4198)]
    pub port: u16,
    #[arg(long, default_value = "web")]
    pub web: PathBuf,
    #[arg(long)]
    pub tickets: PathBuf,
    #[arg(long)]
    pub view: Option<PathBuf>,
    /// Private HTTPS reverse-proxy configuration (origin and bridge token).
    #[arg(long)]
    pub proxy: Option<PathBuf>,
    /// Optional native desktop co-op TCP bind address (loopback or LAN IP:PORT).
    #[arg(long)]
    pub native_bind: Option<String>,
    /// Optional native fast-action UDP bind address (loopback or LAN IP:PORT).
    #[arg(long)]
    pub udp_bind: Option<String>,
    /// Optional RFC 6455 WebSocket ENGF v1 bind address (loopback or LAN IP:PORT).
    #[arg(long)]
    pub ws_bind: Option<String>,
}

#[cfg(feature = "full-cli")]
#[derive(Debug, clap::Args)]
pub struct CloudProgressServeArgs {
    #[arg(long)]
    pub store: PathBuf,
    #[arg(long)]
    pub credentials: PathBuf,
    #[arg(long, default_value_t = 4199)]
    pub port: u16,
    #[arg(long)]
    pub proxy: Option<PathBuf>,
}

#[cfg(feature = "full-cli")]
#[derive(Debug, clap::Args)]
pub struct ImageDiffArgs {
    /// Baseline PNG file path.
    #[arg(long)]
    pub from: PathBuf,
    /// Candidate PNG file path.
    #[arg(long)]
    pub to: PathBuf,
    /// Per-channel tolerance (`0..=255`, default `0`).
    #[arg(long, default_value_t = 0)]
    pub channel_tolerance: u8,
    /// Optional maximum differing pixel percentage (`0.0..=100.0`) still treated as matched.
    #[arg(long)]
    pub max_diff_percent: Option<f64>,
    /// Optional output path to write an RGBA diff heatmap PNG.
    #[arg(long)]
    pub heatmap: Option<PathBuf>,
    /// Emit single-line compact JSON output.
    #[arg(long)]
    pub compact: bool,
}

#[cfg(feature = "full-cli")]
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
    /// Replay the currently selected release build across native and Wasm without rebuilding.
    ReplayRelease(Box<ReplayReleaseArgs>),
    /// Statically check an exported web, mobile, or desktop package; exits 1 when any check fails.
    VerifyPackage(Box<VerifyPackageArgs>),
    /// One online Gradle build of the Android template that fills `~/.gradle` for
    /// offline `kiln export --package aab`.
    AndroidGradleWarmup,
    /// Observe every declared regression scenario without building or running gameplay.
    TestSuite {
        #[arg(long, default_value = ".")]
        project: PathBuf,
        /// Also include the read-only build-status report under `build` in the same reply.
        #[arg(long)]
        with_build: bool,
        /// Emit single-line compact JSON output.
        #[arg(long)]
        compact: bool,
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
        /// Emit single-line compact JSON output.
        #[arg(long)]
        compact: bool,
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
    /// Look up authoritative built-in component schemas without compiling (or `--full` for legacy bundle).
    Schema {
        /// Optional exact component kind to inspect (e.g. `engine.material@1`).
        #[arg(long)]
        component: Option<String>,
        /// Optional case-insensitive substring filter when listing component kinds.
        #[arg(long)]
        filter: Option<String>,
        /// Emit the legacy full engine schema bundle instead of the component schema lookup.
        #[arg(long)]
        full: bool,
        /// Emit single-line compact JSON output.
        #[arg(long)]
        compact: bool,
    },
    /// List the capabilities implemented by this local CLI.
    Capabilities,
    /// Expose project tools through MCP 2025-11-25 stdio (Core 18-tool surface <12 KiB by default).
    Mcp(Box<McpArgs>),
    /// Discover scenes, imported assets, and supported project operations.
    Project {
        #[arg(long, default_value = ".")]
        project: PathBuf,
        /// Return a compact read-only bootstrap summary (build status, scenes with entity counts, test suite, counts) without capabilities schemas or implicit builds.
        #[arg(long)]
        summary: bool,
        /// Emit single-line compact JSON output.
        #[arg(long)]
        compact: bool,
    },
    /// Run an authoritative loopback multiplayer session with per-peer invitations.
    NetworkServe(Box<NetworkServeArgs>),
    /// Serve authenticated durable progress slots (optional HTTPS proxy ingress).
    CloudProgressServe(Box<CloudProgressServeArgs>),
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
        /// Project-relative scene path (defaults to `engine.toml`'s `entry_scene` when omitted).
        #[arg(long)]
        scene: Option<String>,
        #[arg(long, default_value = "web")]
        web: PathBuf,
        #[arg(long)]
        output: PathBuf,
        #[command(flatten)]
        options: export::ExportOptions,
    },
    /// Create a scene-only sample, zero-compile scripted project (`--scripted`), or Rust game project (`game`, `3d-action`, `2d-horde`, `2d-tactics`, `scene`).
    New {
        path: PathBuf,
        #[arg(long, default_value = "game")]
        template: String,
        #[command(flatten)]
        scripted_args: scripted_runtime::ScriptedNewArgs,
        /// Explicit local Kiln SDK path (relative or absolute) written into the scaffolded workspace.
        #[arg(long, conflicts_with = "sdk_git")]
        sdk_path: Option<PathBuf>,
        /// Portable Git repository URL for Kiln crates instead of a local SDK path.
        #[arg(long, conflicts_with = "sdk_path")]
        sdk_git: Option<String>,
        /// Omit `app_web/` and Wasm dependencies to scaffold a pure-native desktop Rust project.
        #[arg(long)]
        native_only: bool,
        /// Emit single-line compact JSON output.
        #[arg(long)]
        compact: bool,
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
        /// Emit single-line compact JSON output.
        #[arg(long)]
        compact: bool,
    },
    /// Play in a native desktop window (or --target web), without Studio.
    Play(play::PlayOptions),
    /// Compute a compact structural diff between two authored scene files.
    SceneDiff {
        /// Baseline scene file path.
        #[arg(long)]
        from: PathBuf,
        /// Candidate scene file path.
        #[arg(long)]
        to: PathBuf,
        /// Maximum component-level JSON pointer changes to retain (1..=512, default 64).
        #[arg(long, default_value_t = scene_diff::DEFAULT_MAX_CHANGES)]
        max_changes: usize,
        /// Emit single-line compact JSON output.
        #[arg(long)]
        compact: bool,
    },
    /// Compare two PNG images for visual regression testing with optional diff heatmap output.
    ImageDiff(Box<ImageDiffArgs>),
    /// Validate and optionally fuel-profile `engine.script@1` scripts without booting a game.
    ScriptCheck {
        /// Optional project directory used to confine relative `--file` / `--scene` paths.
        #[arg(long)]
        project: Option<PathBuf>,
        /// Path to a script source file.
        #[arg(long)]
        file: Option<PathBuf>,
        /// Inline script source code.
        #[arg(long)]
        source: Option<String>,
        /// Path to a scene JSON file whose `engine.script@1` components will all be validated.
        #[arg(long)]
        scene: Option<PathBuf>,
        /// Validate `engine.script@1` components across all discovered project scenes.
        #[arg(long)]
        all_scenes: bool,
        /// Optional deterministic dry-run tick count (`0..=120`, default `0`).
        #[arg(long, default_value_t = 0)]
        dry_run_ticks: u32,
        /// Optional per-tick fuel limit override (`64..=16384`).
        #[arg(long)]
        fuel_limit: Option<u32>,
        /// Emit single-line compact JSON output.
        #[arg(long)]
        compact: bool,
    },
    /// Return a zero-compile, one-shot project onboarding snapshot for AI agents.
    Context {
        /// Project directory containing `engine.toml` (defaults to `.`).
        #[arg(long, default_value = ".")]
        project: PathBuf,
        /// Optional project-relative scene path to inspect instead of `engine.toml`'s `entry_scene`.
        #[arg(long)]
        scene: Option<String>,
        /// Maximum number of entry-scene entities to return (`1..=256`, default `64`).
        #[arg(long, default_value_t = context::DEFAULT_MAX_ENTITIES)]
        max_entities: usize,
        /// Emit single-line compact JSON output.
        #[arg(long)]
        compact: bool,
    },
    /// Search authored entities across project scenes by label and/or component kind without compiling.
    Find {
        /// Project directory containing `engine.toml` or `scenes/` (defaults to `.`).
        #[arg(long, default_value = ".")]
        project: PathBuf,
        /// Optional case-insensitive substring filter against entity label or ID.
        #[arg(long)]
        label: Option<String>,
        /// Optional exact component kind filter (e.g. `engine.script@1`).
        #[arg(long)]
        component: Option<String>,
        /// Optional project-relative scene path to restrict search to one scene.
        #[arg(long)]
        scene: Option<String>,
        /// Maximum number of matches to return (`1..=256`, default `64`).
        #[arg(long, default_value_t = find::DEFAULT_FIND_LIMIT)]
        limit: usize,
        /// Emit single-line compact JSON output.
        #[arg(long)]
        compact: bool,
    },
    /// Audit project asset integrity, missing references, orphans, and sizes without compiling.
    AssetAudit {
        /// Project directory containing `assets/` and `scenes/` (defaults to `.`).
        #[arg(long, default_value = ".")]
        project: PathBuf,
        /// Number of largest assets to report (`1..=50`, default `10`).
        #[arg(long, default_value_t = asset_audit::DEFAULT_TOP_LARGEST)]
        top: usize,
        /// Emit single-line compact JSON output.
        #[arg(long)]
        compact: bool,
    },
    /// Run a one-shot zero-compile project health gate (scenes, scripts, assets, and perf readiness).
    Health {
        /// Project directory containing `engine.toml` or `scenes/` (defaults to `.`).
        #[arg(long, default_value = ".")]
        project: PathBuf,
        /// Optional deterministic script dry-run tick count (`0..=120`, default `10`).
        #[arg(long, default_value_t = health::DEFAULT_HEALTH_TICKS)]
        dry_run_ticks: u32,
        /// Emit single-line compact JSON output.
        #[arg(long)]
        compact: bool,
    },
    /// Inspect a scene's parent-child entity hierarchy and topology without compiling.
    SceneTree {
        /// Project directory containing `engine.toml` or `scenes/` (defaults to `.`).
        #[arg(long, default_value = ".")]
        project: PathBuf,
        /// Optional project-relative scene path to inspect (defaults to `entry_scene` or first discovered scene).
        #[arg(long)]
        scene: Option<String>,
        /// Maximum nesting depth to expand (`1..=32`, default `16`).
        #[arg(long, default_value_t = scene_tree::DEFAULT_MAX_DEPTH)]
        max_depth: usize,
        /// Maximum total nodes to emit (`1..=512`, default `128`).
        #[arg(long, default_value_t = scene_tree::DEFAULT_MAX_NODES)]
        max_nodes: usize,
        /// Emit single-line compact JSON output.
        #[arg(long)]
        compact: bool,
    },
    /// Audit scene & project GPU/runtime resource counts against engine ceilings without compiling.
    Budget {
        /// Project directory containing `engine.toml` or `scenes/` (defaults to `.`).
        #[arg(long, default_value = ".")]
        project: PathBuf,
        /// Optional project-relative scene path to audit instead of all discovered scenes.
        #[arg(long)]
        scene: Option<String>,
        /// Emit single-line compact JSON output.
        #[arg(long)]
        compact: bool,
    },
    /// Surgically patch `Cargo.toml` release and Wasm release profiles for optimal performance.
    PerfFix {
        /// Project directory containing `Cargo.toml` (defaults to `.`).
        #[arg(long, default_value = ".")]
        project: PathBuf,
        /// Preview changes and simulated post-fix audit without writing `Cargo.toml`.
        #[arg(long)]
        dry_run: bool,
        /// Emit single-line compact JSON output.
        #[arg(long)]
        compact: bool,
    },
    /// Validate built-in component payloads across project scenes without compiling.
    ValidateScenes {
        /// Project directory containing `engine.toml` or `scenes/` (defaults to `.`).
        #[arg(long, default_value = ".")]
        project: PathBuf,
        /// Optional project-relative scene path to validate instead of all discovered scenes.
        #[arg(long)]
        scene: Option<String>,
        /// Emit single-line compact JSON output.
        #[arg(long)]
        compact: bool,
    },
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
        /// Emit single-line compact JSON output.
        #[arg(long)]
        compact: bool,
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
        /// Emit single-line compact JSON output.
        #[arg(long)]
        compact: bool,
    },
    /// Run a scenario against a scripted project (zero-compile) or native dev build; never publishes a paired build.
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
        /// Emit single-line compact JSON output.
        #[arg(long)]
        compact: bool,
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
    /// Visually inspect a scene: camera framing, screen-space entity boxes, HUD overlaps, and optional PNG/image-health capture.
    See(Box<see::SeeArgs>),
    /// Ergonomically set one component field (or replace/add a component) via guarded `apply`.
    Set(Box<set::SetArgs>),
    /// Run N parallel deterministic bot playtests to measure fun, pacing, reachability, and skill spread.
    Playtest(Box<playtest::PlaytestArgs>),
    /// Retroactively explain why a snapshot JSON pointer holds its value at tick `T`.
    Why(Box<why::WhyArgs>),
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
        /// Emit single-line compact JSON output.
        #[arg(long)]
        compact: bool,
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

#[cfg(feature = "full-cli")]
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
        Command::ReplayRelease(args) => run_replay_release(
            &args.project,
            args.output.as_deref(),
            args.gzip_snapshots,
            &args.node,
        ),
        Command::VerifyPackage(args) => verify_package::verify_with_options(
            &args.package,
            args.expect_channel,
            args.target,
            verify_package::SteamVerifyOptions {
                require_steam: args.require_steam,
                expected_app_id: args.steam_appid,
            },
        ),
        Command::AndroidGradleWarmup => export::android_gradle_warmup(),
        Command::Doctor { project, options } => project::Project::open(&project)?.doctor(options),
        Command::TestSuite {
            project,
            with_build,
            compact: _,
        } => {
            let project = project::Project::open(&project)?;
            let mut suite = project.verification_suite()?;
            if with_build {
                suite["build"] = toolchain::status(project.root())?;
            }
            Ok(suite)
        }
        Command::Change { project, request } => project::Project::open(&project)?.change(
            changes::ChangeRequest::from_json(&read_request_bytes_for_project(
                &project,
                &request,
                changes::MAX_REQUEST_BYTES as u64,
            )?)?,
        ),
        Command::Discover {
            project,
            request,
            compact: _,
        } => project::Project::open(&project)?.discover(discovery::DiscoveryRequest::from_json(
            &read_request_bytes_for_project(
                &project,
                &request,
                discovery::MAX_REQUEST_BYTES as u64,
            )?,
        )?),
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
        Command::Schema {
            component,
            filter,
            full,
            compact: _,
        } => {
            if full {
                if component.is_some() || filter.is_some() {
                    return Err(CliError::new(
                        "invalid_schema_query",
                        "--full cannot be combined with --component or --filter",
                        json!({}),
                    ));
                }
                schema::full_schema()
            } else {
                schema::query_component_schema(component.as_deref(), filter.as_deref())
            }
        }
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
        Command::Scenario {
            project,
            request,
            compact: _,
        } => {
            let request = serde_json::from_slice(&read_request_bytes_for_project(
                &project,
                &request,
                MAX_DOCUMENT_BYTES,
            )?)
            .map_err(|error| request_deserialization_error("invalid_request", "scenario", error))?;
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
            compact: _,
        } => {
            let validation = validation
                .map(|text| {
                    engine_core::ValidationPolicy::parse(&text)
                        .map_err(|error| CliError::new("invalid_request", error, json!({})))
                })
                .transpose()?;
            let bytes = read_request_bytes_for_project(&project, &request, MAX_DOCUMENT_BYTES)?;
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
                serde_json::from_slice(&read_request_bytes_for_project(
                    &project,
                    &path,
                    MAX_DOCUMENT_BYTES,
                )?)
                .map_err(|error| CliError::new("invalid_request", error.to_string(), json!({})))?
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
        Command::Project {
            project,
            summary,
            compact: _,
        } => {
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
        Command::Mcp(args) => {
            mcp::run_stdio_with_surface(
                &args.project,
                &args.web,
                !args.full_schemas,
                args.all_tools || args.full_schemas,
            )?;
            Ok(Value::Null)
        }
        Command::NetworkServe(args) => network::serve_project_with_all_transports(
            &args.project,
            &args.scene,
            &args.web,
            args.port,
            &args.tickets,
            args.view.as_deref(),
            args.proxy.as_deref(),
            args.native_bind.as_deref(),
            args.udp_bind.as_deref(),
            args.ws_bind.as_deref(),
        ),
        Command::CloudProgressServe(args) => cloud_progress::serve(
            &args.store,
            &args.credentials,
            args.port,
            args.proxy.as_deref(),
        ),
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
        } => {
            let opened = project::Project::open(&project)?;
            let resolved_scene = export::resolve_export_scene(opened.root(), scene.as_deref())?;
            opened.export_with_options(&resolved_scene, &web, &output, options)
        }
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
        Command::BuildStatus {
            project,
            compact: _,
        } => toolchain::status(&project),
        Command::SceneDiff {
            from,
            to,
            max_changes,
            compact: _,
        } => scene_diff::diff_files(&from, &to, scene_diff::SceneDiffOptions { max_changes }),
        Command::ImageDiff(args) => image_diff::diff_files(
            &args.from,
            &args.to,
            image_diff::ImageDiffOptions {
                channel_tolerance: args.channel_tolerance,
                max_diff_percent: args.max_diff_percent,
                heatmap: args.heatmap,
            },
        ),
        Command::ScriptCheck {
            project,
            file,
            source,
            scene,
            all_scenes,
            dry_run_ticks,
            fuel_limit,
            compact: _,
        } => script_check::run_script_check(script_check::ScriptCheckOptions {
            project,
            file,
            source,
            scene,
            all_scenes,
            dry_run_ticks,
            fuel_limit,
            params: std::collections::BTreeMap::new(),
        }),
        Command::Context {
            project,
            scene,
            max_entities,
            compact: _,
        } => context::build_project_context_with_options(&project, scene.as_deref(), max_entities),
        Command::Find {
            project,
            label,
            component,
            scene,
            limit,
            compact: _,
        } => find::find_project_entities(
            &project,
            &find::FindOptions {
                label: label.as_deref(),
                component: component.as_deref(),
                scene: scene.as_deref(),
                limit,
            },
        ),
        Command::AssetAudit {
            project,
            top,
            compact: _,
        } => asset_audit::audit_project_assets(&project, top),
        Command::Health {
            project,
            dry_run_ticks,
            compact: _,
        } => health::build_project_health(&project, dry_run_ticks),
        Command::SceneTree {
            project,
            scene,
            max_depth,
            max_nodes,
            compact: _,
        } => scene_tree::build_scene_tree(&project, scene.as_deref(), max_depth, max_nodes),
        Command::Budget {
            project,
            scene,
            compact: _,
        } => budget::audit_project_budget(&project, scene.as_deref()),
        Command::PerfFix {
            project,
            dry_run,
            compact: _,
        } => perf_fix::apply_perf_fix(&project, dry_run),
        Command::ValidateScenes {
            project,
            scene,
            compact: _,
        } => validate_scenes::validate_project_scenes(&project, scene.as_deref()),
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
        Command::New {
            path,
            template,
            scripted_args,
            sdk_path,
            sdk_git,
            native_only,
            compact: _,
        } => {
            if scripted_args.scripted {
                return scripted_runtime::scaffold_scripted(&path, scripted_args.dim_3d);
            }
            if template.trim() != "scene" {
                let parsed = toolchain::ScaffoldTemplate::parse(&template)?;
                return toolchain::scaffold_with_options(
                    &path,
                    parsed,
                    toolchain::ScaffoldOptions {
                        sdk_path,
                        sdk_git,
                        native_only,
                    },
                );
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
            compact: _,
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
            compact: _,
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
        Command::See(args) => {
            let camera = see::parse_camera_arg(args.camera.as_deref())?;
            project::Project::open(&args.project)?.see(see::SeeRequest {
                scene: args.scene,
                tick: args.tick,
                seed: args.seed,
                width: args.width,
                height: args.height,
                out: args.out.map(|p| p.display().to_string()),
                software: args.software,
                camera,
            })
        }
        Command::Set(args) => {
            let parsed_value = set::parse_json_value(&args.value)?;
            project::Project::open(&args.project)?.set_field(set::SetRequest {
                scene: args.scene,
                entity: args.entity,
                component: args.component,
                pointer: args.pointer,
                value: parsed_value,
                dry_run: args.dry_run,
            })
        }
        Command::Playtest(args) => {
            let request = playtest::PlaytestRequest::from_cli_args(&args)?;
            let project = project::Project::open(&args.project)?;
            playtest::run_project_playtest(&project, request)
        }
        Command::Why(args) => project::Project::open(&args.project)?.why(why::WhyRequest {
            scene: args.scene,
            scenario: args.scenario,
            tick: args.tick,
            pointer: args.pointer,
            seed: args.seed,
            lookback: args.lookback,
            depth: args.depth,
            timeout_ms: args.timeout_ms,
        }),
        Command::Apply {
            scene,
            project,
            request,
            dry_run,
            compact: _,
        } => {
            let bytes = match project.as_deref() {
                Some(root) => read_request_bytes_for_project(root, &request, MAX_DOCUMENT_BYTES)?,
                None => read_request_bytes(&request, MAX_DOCUMENT_BYTES)?,
            };
            let mut request: store::ApplyRequest =
                serde_json::from_slice(&bytes).map_err(|error| {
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

#[cfg(feature = "full-cli")]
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
#[cfg(feature = "full-cli")]
struct SceneInspection {
    model: engine_model::Scene,
    report: Value,
}

#[cfg(feature = "full-cli")]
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
                Ok(simulation) => {
                    if let Ok(plan) = engine_runtime::schedule_telemetry::summarize_engine_schedule(
                        simulation.engine(),
                    ) {
                        self.report["schedule_plan"] = json!(plan);
                    }
                    self.report["runtime_catalog"] = simulation.catalog();
                }
                Err(error) => self.report["runtime_diagnostic"] = json!(error),
            }
        }
        self.report
    }
}

#[cfg(feature = "full-cli")]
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

#[cfg(feature = "full-cli")]
fn read_request_bytes_for_project(
    project: &Path,
    path: &Path,
    max_bytes: u64,
) -> Result<Vec<u8>, CliError> {
    if path.is_relative()
        && path != Path::new("-")
        && !path.exists()
        && !path
            .to_str()
            .is_some_and(|s| s.trim_start().starts_with(['{', '[']))
    {
        let candidate = project.join(path);
        if candidate.is_file() {
            return read_bounded(&candidate, max_bytes);
        }
    }
    read_request_bytes(path, max_bytes)
}

#[cfg(feature = "full-cli")]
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

#[cfg(feature = "full-cli")]
pub(crate) fn require_selected_release(root: &Path, build: &Value) -> Result<(), CliError> {
    let profile = build["profile"].as_str();
    let status = build["status"].as_str();
    let stale = build["stale"].as_bool().unwrap_or(true);
    let native_only = build["provenance"]["native_only"] == true;
    let source_matches =
        build["current_source_hash"] == build["source_hash"] && !build["source_hash"].is_null();
    let identities_match =
        build["current_identities"] == build["identities"] && !build["identities"].is_null();
    if profile == Some("release")
        && status == Some("ready")
        && !stale
        && !native_only
        && source_matches
        && identities_match
    {
        return Ok(());
    }
    let message = if native_only {
        "Selected release is native-only; select a paired native+Wasm release with `engine build --profile release --project PROJECT`"
    } else if !source_matches || !identities_match || stale {
        "Selected release is stale or source/identities changed; rebuild with `engine build --profile release --project PROJECT`"
    } else {
        "Select a current paired release with `engine build --profile release --project PROJECT`"
    };
    Err(CliError::new(
        "release_not_selected",
        message,
        json!({
            "profile": build["profile"],
            "status": build["status"],
            "stale": build["stale"],
            "native_only": native_only,
            "command": ["engine", "build", "--profile", "release", "--project", root],
        }),
    ))
}

#[cfg(feature = "full-cli")]
fn normalize_lexical(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

#[cfg(feature = "full-cli")]
pub(crate) fn validate_replay_output_location(root: &Path, output: &Path) -> Result<(), CliError> {
    let abs_output = if output.is_absolute() {
        normalize_lexical(output)
    } else {
        let cwd = std::env::current_dir().map_err(|error| CliError::io(output, error))?;
        normalize_lexical(&cwd.join(output))
    };
    let abs_root = normalize_lexical(root);
    let Ok(rel) = abs_output.strip_prefix(&abs_root) else {
        return Ok(());
    };
    let parts: Vec<String> = rel
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    let allowed = (parts.len() >= 3 && parts[0] == ".engine" && parts[1] == "evidence")
        || (parts.len() >= 2 && parts[0] == "test-results");
    if !allowed {
        return Err(CliError::new(
            "invalid_replay_output",
            "Write replay evidence outside the project or under .engine/evidence/ or test-results/",
            json!({"path": output}),
        ));
    }
    Ok(())
}

/// Resolve a project-relative output path for MCP/HTTP `replay-release`,
/// restricting writes strictly to fresh subdirectories of `.engine/evidence/` or `test-results/`.
#[cfg(feature = "full-cli")]
pub(crate) fn resolve_replay_evidence_path(
    root: &Path,
    relative: &str,
) -> Result<PathBuf, CliError> {
    use std::path::Component;
    let path = Path::new(relative);
    if relative.is_empty()
        || relative.contains('\\')
        || path
            .components()
            .any(|c| !matches!(c, Component::Normal(_)))
    {
        return Err(CliError::new(
            "invalid_replay_output",
            "Use a project-relative path under .engine/evidence/ or test-results/",
            json!({"path": relative}),
        ));
    }
    let parts: Vec<String> = path
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    let (prefix_len, allowed) =
        if parts.len() >= 3 && parts[0] == ".engine" && parts[1] == "evidence" {
            (2, true)
        } else if parts.len() >= 2 && parts[0] == "test-results" {
            (1, true)
        } else {
            (0, false)
        };
    if !allowed || parts[prefix_len..].iter().any(|part| part.starts_with('.')) {
        return Err(CliError::new(
            "invalid_replay_output",
            "Use a project-relative path under .engine/evidence/ or test-results/",
            json!({"path": relative}),
        ));
    }
    let mut full = root.to_path_buf();
    for part in &parts {
        full.push(part);
        if let Ok(meta) = fs::symlink_metadata(&full)
            && meta.file_type().is_symlink()
        {
            return Err(CliError::new(
                "invalid_replay_output",
                "Symlink paths are not permitted for replay evidence",
                json!({"path": relative}),
            ));
        }
    }
    Ok(full)
}

/// Replay the currently selected paired release build across native and Wasm
/// via `scripts/verify-simulation.mjs --current-release` without rebuilding.
#[cfg(feature = "full-cli")]
pub fn run_replay_release(
    project: &Path,
    output: Option<&Path>,
    gzip_snapshots: bool,
    node: &str,
) -> Result<Value, CliError> {
    let (root, manifest) = toolchain::manifest(project)?;
    let build = toolchain::status(&root)?;
    require_selected_release(&root, &build)?;
    let script = manifest.engine_path.join("scripts/verify-simulation.mjs");
    if !script.is_file() {
        return Err(CliError::new(
            "replay_unavailable",
            "Project SDK is missing scripts/verify-simulation.mjs",
            json!({"path": script}),
        ));
    }
    let output_dir = match output {
        Some(path) => {
            if fs::symlink_metadata(path).is_ok() {
                return Err(CliError::new(
                    "replay_output_exists",
                    "Replay requires a fresh output directory; choose another --output or move the old one aside",
                    json!({"path": path}),
                ));
            }
            validate_replay_output_location(&root, path)?;
            path.to_path_buf()
        }
        None => {
            let evidence_root = root.join(".engine/evidence");
            fs::create_dir_all(&evidence_root).map_err(|e| CliError::io(&evidence_root, e))?;
            evidence_root.join(format!("replay-release-{}", uuid::Uuid::new_v4().simple()))
        }
    };
    let mut command = std::process::Command::new(node);
    command
        .arg(&script)
        .arg("--current-release")
        .arg("--project")
        .arg(&root)
        .arg("--output")
        .arg(&output_dir);
    if gzip_snapshots {
        command.arg("--gzip-snapshots");
    }
    let child = command.output().map_err(|error| {
        CliError::new(
            "replay_launch_failed",
            format!("Could not start {node} for release replay: {error}"),
            json!({"node": node, "script": script}),
        )
    })?;
    let stdout = String::from_utf8_lossy(&child.stdout);
    let stderr = String::from_utf8_lossy(&child.stderr);
    let parsed: Option<Value> = serde_json::from_str(stdout.trim()).ok();
    if child.status.success()
        && let Some(summary) = &parsed
        && summary["passed"] == true
    {
        return Ok(json!({
            "passed": true,
            "build_id": build["build_id"],
            "source_hash": build["source_hash"],
            "output": output_dir,
            "report": summary["report"],
            "gzip_snapshots": gzip_snapshots,
        }));
    }
    let stderr_tail: String = stderr
        .chars()
        .rev()
        .take(4096)
        .collect::<String>()
        .chars()
        .rev()
        .collect();
    let error_msg = parsed
        .as_ref()
        .and_then(|v| v["error"].as_str())
        .map(str::to_owned)
        .unwrap_or_else(|| format!("Release replay failed (exit {:?})", child.status.code()));
    Err(CliError::new(
        "replay_release_failed",
        error_msg,
        json!({
            "build_id": build["build_id"],
            "output": output_dir,
            "exit_code": child.status.code(),
            "report": parsed.as_ref().and_then(|v| v.get("report")).cloned(),
            "diagnostic": parsed.as_ref().and_then(|v| v.get("diagnostic")).cloned(),
            "stderr_tail": stderr_tail,
        }),
    ))
}

#[cfg(feature = "full-cli")]
pub(crate) fn request_deserialization_error(
    code: &str,
    operation: &str,
    error: impl std::fmt::Display,
) -> CliError {
    request_deserialization_error_with_tool(code, operation, None, error)
}

#[cfg(feature = "full-cli")]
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
        },
        "working_example": self_teach::working_example_for_operation(operation, tool)
    });
    if let Some(cli_ex) = self_teach::cli_example_for_command(operation) {
        details["cli_example"] = json!(cli_ex);
    }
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

#[cfg(all(test, feature = "full-cli"))]
mod replay_release_tests {
    use super::*;
    use clap::Parser;

    #[test]
    fn replay_release_cli_parsing_guards_and_output_confinement() {
        let parsed = Cli::try_parse_from([
            "engine",
            "replay-release",
            "--project",
            ".",
            "--output",
            ".engine/evidence/r1",
            "--gzip-snapshots",
        ])
        .unwrap();
        match parsed.command {
            Command::ReplayRelease(args) => {
                assert_eq!(args.output, Some(PathBuf::from(".engine/evidence/r1")));
                assert!(args.gzip_snapshots);
                assert_eq!(args.node, "node");
            }
            other => panic!("unexpected command: {other:?}"),
        }

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let hash = "a".repeat(64);
        let identities = json!({"simulation": hash, "authoring": hash});
        let good = json!({
            "profile": "release",
            "status": "ready",
            "stale": false,
            "source_hash": hash,
            "current_source_hash": hash,
            "identities": identities,
            "current_identities": identities,
            "provenance": {"native_only": false}
        });
        require_selected_release(root, &good).unwrap();

        let mut dev = good.clone();
        dev["profile"] = json!("dev");
        assert_eq!(
            require_selected_release(root, &dev).unwrap_err().code,
            "release_not_selected"
        );
        let mut stale = good.clone();
        stale["stale"] = json!(true);
        assert_eq!(
            require_selected_release(root, &stale).unwrap_err().code,
            "release_not_selected"
        );
        let mut native_only = good.clone();
        native_only["provenance"]["native_only"] = json!(true);
        let err = require_selected_release(root, &native_only).unwrap_err();
        assert_eq!(err.code, "release_not_selected");
        assert!(err.message.contains("native-only"));
        let mut changed_source = good.clone();
        changed_source["current_source_hash"] = json!("b".repeat(64));
        assert_eq!(
            require_selected_release(root, &changed_source)
                .unwrap_err()
                .code,
            "release_not_selected"
        );

        // Output location confinement checks
        assert!(validate_replay_output_location(root, &root.join(".engine/evidence/run1")).is_ok());
        assert!(validate_replay_output_location(root, &root.join("test-results/run1")).is_ok());
        assert!(
            validate_replay_output_location(
                root,
                &root.parent().unwrap().join("outside-replay-out")
            )
            .is_ok()
        );
        assert_eq!(
            validate_replay_output_location(root, &root.join("scenes/run1"))
                .unwrap_err()
                .code,
            "invalid_replay_output"
        );
        assert_eq!(
            validate_replay_output_location(root, &root.join(".engine/builds/run1"))
                .unwrap_err()
                .code,
            "invalid_replay_output"
        );

        // MCP/HTTP relative evidence path confinement
        assert_eq!(
            resolve_replay_evidence_path(root, ".engine/evidence/run1").unwrap(),
            root.join(".engine/evidence/run1")
        );
        assert_eq!(
            resolve_replay_evidence_path(root, "test-results/run1").unwrap(),
            root.join("test-results/run1")
        );
        for bad in [
            "",
            "scenes/run1",
            "../outside",
            ".engine/evidence/.hidden",
            ".engine/builds/run1",
        ] {
            assert_eq!(
                resolve_replay_evidence_path(root, bad).unwrap_err().code,
                "invalid_replay_output",
                "expected rejection for {bad}"
            );
        }

        // MCP exposes kiln_replay_release in both full and compact definitions
        assert!(
            mcp::tool_definitions()
                .iter()
                .any(|t| t["name"] == "kiln_replay_release")
        );
        assert!(
            mcp::compact_tool_definitions()
                .iter()
                .any(|t| t["name"] == "kiln_replay_release")
        );
    }
}
