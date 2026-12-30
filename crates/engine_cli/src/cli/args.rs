use crate::{
    asset_audit, asset_cook, bitmap_font, collab, context, doctor, export, find, health, play,
    playtest, scene_diff, scene_tree, scripted_runtime, see, self_teach, set, texture_cli,
    toolchain, verification, why,
};
use clap::{Parser, Subcommand};
use std::path::PathBuf;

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

#[derive(Debug, clap::Args)]
pub struct McpArgs {
    #[arg(long, default_value = ".")]
    pub project: PathBuf,
    #[arg(long, default_value = "web")]
    pub web: PathBuf,
    /// List every MCP tool (70+ tools) on `tools/list` instead of the default 19-tool Core surface.
    #[arg(long)]
    pub all_tools: bool,
    /// Serve compact tool schemas (default behavior; kept for backwards compatibility).
    #[arg(long, conflicts_with = "full_schemas")]
    pub compact_schemas: bool,
    /// Serve full, uncompacted JSON schemas for every MCP tool on `tools/list`.
    #[arg(long, conflicts_with = "compact_schemas")]
    pub full_schemas: bool,
}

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

#[derive(Debug, clap::Args)]
pub struct VerifyPackageArgs {
    /// The export output directory (holds `export-manifest.json` or `manifest.json`).
    #[arg(long)]
    pub package: PathBuf,
    /// Fail unless the package was built for this channel (lab or internal).
    #[arg(long, value_enum)]
    pub expect_channel: Option<export::ReleaseChannel>,
    /// Optional explicit target check (`web`, `windows`, `macos`, `linux`, `android`, `ios`).
    #[arg(long, value_enum)]
    pub target: Option<export::ExportTarget>,
    /// Require a valid `steam_appid.txt` for a Steam-targeted desktop package.
    #[arg(long)]
    pub require_steam: bool,
    /// Require `steam_appid.txt` matching this exact positive numeric Steam AppID.
    #[arg(long)]
    pub steam_appid: Option<u32>,
}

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
    /// Watch `--scene` for live edits and push synchronized hot-reloads to connected native TCP co-op peers.
    #[arg(long)]
    pub hot_reload: bool,
    /// Polling interval in milliseconds for `--hot-reload` scene watching (`1..=60000`, default `250`).
    #[arg(long, default_value_t = 250)]
    pub hot_reload_poll_ms: u64,
}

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

#[derive(Debug, clap::Subcommand)]
pub enum CacheAction {
    /// Inspect disk usage across project caches, shared SDK build caches, OS build cache, and evidence runs.
    Status {
        #[arg(long, default_value = ".")]
        project: PathBuf,
        /// Also include the SDK checkout's own `target/` directory.
        #[arg(long)]
        include_sdk_target: bool,
        /// Emit single-line compact JSON output.
        #[arg(long)]
        compact: bool,
    },
    /// Surgically prune stale Cargo deps/examples, old `.engine/builds/`, and old `.engine/evidence/` while keeping active builds warm.
    Prune {
        #[arg(long, default_value = ".")]
        project: PathBuf,
        /// Remove stale Cargo `deps/`/`examples/`/`incremental/` artifacts older than this many days.
        #[arg(long, default_value_t = toolchain::cache_gc::DEFAULT_PRUNE_DAYS)]
        days: u32,
        /// Number of newest non-active historical builds to keep under `.engine/builds/`.
        #[arg(long, default_value_t = toolchain::cache_gc::DEFAULT_KEEP_BUILDS)]
        keep_builds: usize,
        /// Number of newest runs to keep under `.engine/evidence/`.
        #[arg(long, default_value_t = toolchain::cache_gc::DEFAULT_KEEP_EVIDENCE)]
        keep_evidence: usize,
        /// Optional total size cap in GiB; evicts oldest Cargo `deps/`/`examples/` files (LRU) until under budget.
        #[arg(long)]
        max_gb: Option<f64>,
        /// Also prune shared SDK `.engine-cache/*` and OS build caches.
        #[arg(long)]
        shared: bool,
        /// Also prune stale Cargo artifacts inside the SDK checkout's `target/` directory.
        #[arg(long)]
        include_sdk_target: bool,
        /// Report what would be removed without deleting anything.
        #[arg(long)]
        dry_run: bool,
        /// Emit single-line compact JSON output.
        #[arg(long)]
        compact: bool,
    },
    /// Remove full cache directories cleanly (`project` caches by default, or `--shared`, `--evidence`, `--all`, `--sdk-target`).
    Clean {
        #[arg(long, default_value = ".")]
        project: PathBuf,
        /// Remove shared SDK `.engine-cache/*` and OS build caches.
        #[arg(long)]
        shared: bool,
        /// Also remove `.engine/evidence/`.
        #[arg(long)]
        evidence: bool,
        /// Remove project caches, shared SDK/OS caches, and `.engine/evidence/` (excludes `--sdk-target` unless explicitly passed).
        #[arg(long)]
        all: bool,
        /// Also remove the SDK checkout's own `target/` directory.
        #[arg(long)]
        sdk_target: bool,
        /// Report what would be removed without deleting anything.
        #[arg(long)]
        dry_run: bool,
        /// Emit single-line compact JSON output.
        #[arg(long)]
        compact: bool,
    },
}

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

// `defer` builds each subcommand's arguments in its own function. Without it,
// unoptimized builds put every subcommand's builder temporaries in one stack
// frame of well over 1 MiB, which overflows 2 MiB test threads.
#[derive(Debug, Subcommand)]
#[command(defer = true)]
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
    /// List imported assets with their asset_id and content paths, or run `kiln assets cook`.
    Assets {
        #[arg(long, default_value = ".")]
        project: PathBuf,
        #[command(subcommand)]
        action: Option<asset_cook::AssetsAction>,
    },
    /// Compress PNG/JPEG textures into deterministic full-mip KTX2 or inspect texture formats and VRAM footprints.
    Texture {
        #[command(subcommand)]
        action: texture_cli::TextureAction,
    },
    /// Inspect, prune, or clean Kiln project and shared SDK/OS build caches.
    Cache {
        #[command(subcommand)]
        action: CacheAction,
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
    /// List declared scenarios without running them. Use `kiln test` to execute them.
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
    /// Find project controls (--kind action), capabilities (--search) or exact contracts (--name).
    Discover {
        #[arg(long, default_value = ".")]
        project: PathBuf,
        /// Advanced discovery JSON, including pagination and get_many.
        #[arg(long, alias = "request-json", conflicts_with_all = ["kind", "search", "name"])]
        request: Option<PathBuf>,
        /// Filter by declaration kind. With --name the default is operation.
        #[arg(long, value_enum)]
        kind: Option<crate::discovery::DiscoveryKind>,
        /// Case-insensitive substring of a name or description.
        #[arg(long, conflicts_with = "name")]
        search: Option<String>,
        /// Get an exact contract, e.g. --name branch, --name apply or --name project.apply.
        #[arg(long)]
        name: Option<String>,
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
    /// Expose project tools through MCP 2025-11-25 stdio (Core 19-tool surface <12 KiB by default).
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
    /// Host, join, and coordinate collaborative multi-agent/human editing sessions.
    Collab(Box<collab::CollabArgs>),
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
    /// Export a selected scene, referenced assets, and runtime for web, desktop, iOS, or Android.
    Export {
        #[arg(long, default_value = ".")]
        project: PathBuf,
        /// Project-relative scene path (defaults to `engine.toml`'s `entry_scene` when omitted).
        #[arg(long)]
        scene: Option<String>,
        /// Web player directory (only required for `--target web` or WebView shell builds; defaults to `<sdk>/web` when omitted).
        #[arg(long)]
        web: Option<PathBuf>,
        /// Export output directory (defaults to `<project>/.engine/exports/<target-slug>` when omitted).
        #[arg(long)]
        output: Option<PathBuf>,
        /// Run production asset cooking (KRIG2 rigs, mesh LODs, KTX2 textures, and budget audit) non-destructively on the exported bundle.
        #[arg(long)]
        cook: bool,
        /// Target platform budget profile for `--cook` (`web`, `mobile`, or `desktop`; defaults from `--target` when omitted).
        #[arg(long, value_enum)]
        cook_profile: Option<asset_cook::CookProfile>,
        /// Compress exported PNG/JPEG and embedded `.glb` textures into KTX2 inside the exported bundle without mutating source assets.
        #[arg(long)]
        compress_textures: bool,
        /// Texture compression format for `--compress-textures` or `--cook` (`auto`, `bc7`, `bc1`, `bc4`, `bc5`, `etc2`; default `auto`).
        #[arg(long, value_enum)]
        texture_format: Option<asset_cook::TextureFormatArg>,
        /// Optional maximum texture width/height in pixels for `--compress-textures` or `--cook`.
        #[arg(long)]
        max_texture_dim: Option<u32>,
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
    /// Run declared tests (scripted games run in process without compilation). Use `test-suite` to list them.
    Test {
        #[arg(long, default_value = ".")]
        project: PathBuf,
        /// Run only changed declared scenarios using a local passing baseline. Skips Rust tests and Wasm.
        #[arg(long, conflicts_with_all = ["rust_only", "rust_target"])]
        changed: bool,
        /// Run Rust tests only; scenario evidence is not produced by this scope.
        #[arg(long)]
        rust_only: bool,
        /// Run one named Cargo integration test target with the selected game configuration.
        #[arg(long, value_name = "NAME")]
        rust_target: Option<String>,
        /// Return single-line bounded evidence for passes and failures, preserving selected paths.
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
        /// Observe authored source without starting the game.
        #[arg(long)]
        source_only: bool,
        /// Return guards, a compact entity directory and any startup error. Omit runtime catalog and schedule.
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
    /// Check gameplay and visual checkpoints, retrieve frames or preview a guarded repair.
    #[command(
        after_help = "Use operation check to run checks/visual.json with the gameplay suite. Use operation frame with png_sha256 to read a saved screenshot. Inspect the matched frames for review_required before publishing a player-facing fix."
    )]
    Loop {
        #[arg(long, default_value = ".")]
        project: PathBuf,
        /// JSON file, inline JSON or '-' for stdin. Watch streams compact JSON lines.
        #[arg(long, alias = "request-json")]
        request: PathBuf,
        /// End a foreground watch after this many polls. The default watches until interrupted.
        #[arg(long)]
        polls: Option<u32>,
        #[arg(long)]
        compact: bool,
    },
    /// Search a scene for gameplay failures and return a verified, reduced regression.
    Explore {
        #[arg(long, default_value = ".")]
        project: PathBuf,
        #[arg(long, alias = "request-json")]
        request: PathBuf,
        /// Emit single-line compact JSON output.
        #[arg(long)]
        compact: bool,
    },
    /// Compare alternative moves from one scenario checkpoint and optionally verify a replay.
    #[command(
        after_help = "Example on a scripted starter:\n  kiln branch --scenario tests/smoke.scenario.json --at 17 --try move_right --try move_left --replay move_right\nUse kiln discover --kind action for controls, or kiln discover --name branch for timed sequences."
    )]
    Branch {
        #[arg(long, default_value = ".")]
        project: PathBuf,
        /// JSON request file, inline JSON, or - for stdin. Supports simultaneous actions and timed sequences.
        #[arg(long, alias = "request-json", conflicts_with_all = ["scenario", "at", "moves", "ticks", "observe", "replay", "expected_state_hash"])]
        request: Option<PathBuf>,
        /// Project-relative single-scene scenario. Use --at N to keep its first N inputs.
        #[arg(long, required_unless_present = "request")]
        scenario: Option<String>,
        /// Input boundary to fork from (0 = initial state). Use 'kiln why' to find a change.
        #[arg(long, required_unless_present = "request")]
        at: Option<u32>,
        /// One named action at value 1, or idle. Repeat to compare alternatives.
        #[arg(
            long = "try",
            value_name = "ACTION",
            required_unless_present = "request"
        )]
        moves: Vec<String>,
        /// Number of input frames to hold each action (default 1).
        #[arg(long)]
        ticks: Option<u32>,
        /// Snapshot JSON pointer to read before and after each move. Repeatable. Defaults to scenario assertion paths.
        #[arg(long)]
        observe: Vec<String>,
        /// Include a verified regression scenario for this candidate ID (the action name for --try).
        #[arg(long)]
        replay: Option<String>,
        /// Refuse to compare if the checkpoint state hash differs from a previous result.
        #[arg(long)]
        expected_state_hash: Option<String>,
        #[arg(long)]
        compact: bool,
    },
    /// Replay one scenario and check assertions. Trace a value with `kiln why --scenario FILE --pointer PATH`.
    Scenario {
        #[arg(long, default_value = ".")]
        project: PathBuf,
        /// Scenario file, stdin (-) or inline JSON with path, ticks and 1–128 assertions.
        #[arg(long, visible_alias = "request-json")]
        request: PathBuf,
        /// Bounded assertions, state hash and save verdict on one line. Explicit response settings win.
        #[arg(long)]
        compact: bool,
    },
    /// Check gameplay assertions. Use --compact for probes and `kiln why --scenario FILE --pointer PATH` for a trace.
    Feedback {
        #[arg(long, default_value = ".")]
        project: PathBuf,
        /// File, stdin (-) or inline JSON. Each scenario needs path, ticks and 1–128 assertions.
        #[arg(long, visible_alias = "request-json")]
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
        /// Bounded evidence per scenario on one line. Explicit response settings win.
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
