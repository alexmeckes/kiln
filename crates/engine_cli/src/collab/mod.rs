//! Collaborative multi-agent/human CLI workflows (`kiln collab ...`) and shared
//! helpers backing the MCP `kiln_collab_*` agent tools.

mod fs_helpers;
mod host;
pub mod jam;
mod jam_play;
mod ops;

#[cfg(test)]
mod jam_tests;
#[cfg(test)]
mod mirror_tests;
#[cfg(test)]
mod tests;

pub use host::{
    StartedCollabHost, StartedCollabRelay, run_host_until, run_join_until, run_relay_until,
    start_host, start_relay,
};
pub use jam as collab_jam;
pub use jam::{
    CollabJamArgs, CollabPlayArgs, StartedCollabJam, derive_coop_ticket, run_jam_until,
    run_play_until, start_jam, write_peer_coop_ticket_file,
};
pub use ops::{
    CollabAssetJobInput, CollabClaimInput, apply_request, asset_job, claim, release, status,
};

use crate::CliError;
use crate::cli::read_request_bytes_for_project;
use engine_cli_network::collab::{
    DEFAULT_CLAIM_TTL_SECS, DEFAULT_RELAY_BRIDGE_WORKERS, MAX_OP_REQUEST_BYTES,
};
use engine_cli_sim::pending_assets::PendingAssetStatus;
use engine_cli_sim::store::ApplyRequest;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

pub(crate) const PRESENCE_REFRESH_INTERVAL: Duration = Duration::from_secs(30);

#[derive(Debug, clap::Args)]
pub struct CollabArgs {
    #[command(subcommand)]
    pub command: CollabCommand,
}

#[derive(Debug, clap::Subcommand)]
pub enum CollabCommand {
    /// Start an authoritative collaborative editing hub for a project.
    Host(CollabHostArgs),
    /// Start a self-hostable NAT-friendly room-code HTTP relay for remote collab sessions.
    Relay(CollabRelayArgs),
    /// Join a collaborative hub and mirror scenes and SHA-256 assets locally.
    Join(CollabJoinArgs),
    /// Start a 1-command co-op jam host (collab hub + optional relay + hot-reload co-op server + `kiln play`).
    Jam(CollabJamArgs),
    /// Join a 1-command co-op jam as a guest (live mirror sync + derived co-op ticket + `kiln play`).
    Play(CollabPlayArgs),
    /// Fetch live collaborative hub status (connected actors, claims, asset jobs, scenes, head seq).
    Status(CollabStatusArgs),
    /// Acquire a soft advisory entity claim on the collaborative hub.
    Claim(CollabClaimArgs),
    /// Release an active soft entity claim on the collaborative hub.
    Release(CollabReleaseArgs),
    /// Submit a guarded project.apply request through the hub with automatic semantic rebase.
    Apply(CollabApplyArgs),
    /// Register/update an async placeholder asset job, optionally uploading and auto-swapping it.
    AssetJob(CollabAssetJobArgs),
}

#[derive(Debug, clap::Args)]
pub struct CollabRelayArgs {
    /// Socket address to bind (`IP:PORT`). Non-loopback binds require `--allow-lan`.
    #[arg(long, default_value = "127.0.0.1:7790")]
    pub bind: String,
    /// Allow binding to a non-loopback interface (e.g. `0.0.0.0:7790` behind TLS or on a LAN).
    #[arg(long)]
    pub allow_lan: bool,
}

#[derive(Debug, clap::Args)]
pub struct CollabHostArgs {
    #[arg(long, default_value = ".")]
    pub project: PathBuf,
    #[arg(long, default_value = "127.0.0.1:0")]
    pub bind: String,
    #[arg(long)]
    pub room_code: Option<String>,
    #[arg(long)]
    pub ticket_file: Option<PathBuf>,
    #[arg(long, default_value = "host")]
    pub actor: String,
    #[arg(long)]
    pub agent: bool,
    #[arg(long)]
    pub allow_lan: bool,
    #[arg(long)]
    pub entry_scene: Option<String>,
    #[arg(long)]
    pub print_ticket: bool,
    /// Optional internet relay base URL (`kiln collab relay` or Cloudflare Worker URL) for zero-port-forwarding sessions.
    #[arg(long)]
    pub relay: Option<String>,
    /// Number of concurrent outbound relay puller workers (`1..=8`, default `4`).
    #[arg(long, default_value_t = DEFAULT_RELAY_BRIDGE_WORKERS)]
    pub relay_workers: usize,
}

#[derive(Debug, clap::Args)]
pub struct CollabJoinArgs {
    /// Direct hub URL (e.g. `http://192.168.1.42:4190`). Mutually exclusive with `--relay`.
    #[arg(long, conflicts_with = "relay")]
    pub url: Option<String>,
    /// Relay base URL (e.g. `https://relay.example.workers.dev`). Requires `--room-code`.
    #[arg(long, conflicts_with = "url", requires = "room_code")]
    pub relay: Option<String>,
    /// Room code registered on `--relay`.
    #[arg(long, requires = "relay")]
    pub room_code: Option<String>,
    #[arg(long)]
    pub ticket_file: PathBuf,
    #[arg(long)]
    pub project: PathBuf,
    #[arg(long)]
    pub actor: String,
    #[arg(long)]
    pub display_name: Option<String>,
    #[arg(long)]
    pub agent: bool,
    #[arg(long)]
    pub owner: Option<String>,
    #[arg(long)]
    pub scene: Option<String>,
    #[arg(long)]
    pub once: bool,
    #[arg(long, default_value_t = 15_000)]
    pub poll_ms: u64,
}

#[derive(Debug, clap::Args)]
pub struct CollabStatusArgs {
    #[arg(long, default_value = ".")]
    pub project: PathBuf,
}

#[derive(Debug, clap::Args)]
pub struct CollabClaimArgs {
    #[arg(long, default_value = ".")]
    pub project: PathBuf,
    #[arg(long)]
    pub scene: String,
    #[arg(long, value_delimiter = ',')]
    pub entities: Vec<String>,
    #[arg(long)]
    pub intent: String,
    #[arg(long)]
    pub area: Option<String>,
    #[arg(long, default_value_t = DEFAULT_CLAIM_TTL_SECS)]
    pub ttl_secs: u64,
}

#[derive(Debug, clap::Args)]
pub struct CollabReleaseArgs {
    #[arg(long, default_value = ".")]
    pub project: PathBuf,
    #[arg(long)]
    pub claim_id: String,
}

#[derive(Debug, clap::Args)]
pub struct CollabApplyArgs {
    #[arg(long, default_value = ".")]
    pub project: PathBuf,
    #[arg(long)]
    pub path: String,
    #[arg(long, alias = "request-json")]
    pub request: PathBuf,
    #[arg(long)]
    pub summary: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum CollabAssetStatusArg {
    Pending,
    Generating,
    Ready,
    Failed,
}

impl From<CollabAssetStatusArg> for PendingAssetStatus {
    fn from(value: CollabAssetStatusArg) -> Self {
        match value {
            CollabAssetStatusArg::Pending => Self::Pending,
            CollabAssetStatusArg::Generating => Self::Generating,
            CollabAssetStatusArg::Ready => Self::Ready,
            CollabAssetStatusArg::Failed => Self::Failed,
        }
    }
}

#[derive(Debug, clap::Args)]
pub struct CollabAssetJobArgs {
    #[arg(long, default_value = ".")]
    pub project: PathBuf,
    #[arg(long)]
    pub job_id: String,
    #[arg(long)]
    pub scene: String,
    #[arg(long)]
    pub entity: String,
    #[arg(long)]
    pub component: String,
    #[arg(long)]
    pub pointer: String,
    #[arg(long)]
    pub kind: String,
    #[arg(long)]
    pub label: String,
    #[arg(long, value_enum)]
    pub status: CollabAssetStatusArg,
    #[arg(long)]
    pub placeholder: Option<String>,
    #[arg(long)]
    pub asset_file: Option<PathBuf>,
    #[arg(long)]
    pub error: Option<String>,
    #[arg(long)]
    pub auto_swap: bool,
}

pub fn run(args: CollabArgs) -> Result<Value, CliError> {
    match args.command {
        CollabCommand::Host(host_args) => {
            run_host_until(host_args, Arc::new(AtomicBool::new(false)))
        }
        CollabCommand::Relay(relay_args) => {
            run_relay_until(relay_args, Arc::new(AtomicBool::new(false)))
        }
        CollabCommand::Join(join_args) => {
            run_join_until(join_args, Arc::new(AtomicBool::new(false)))
        }
        CollabCommand::Jam(jam_args) => run_jam_until(jam_args, Arc::new(AtomicBool::new(false))),
        CollabCommand::Play(play_args) => {
            run_play_until(play_args, Arc::new(AtomicBool::new(false)))
        }
        CollabCommand::Status(status_args) => status(&status_args.project),
        CollabCommand::Claim(claim_args) => claim(
            &claim_args.project,
            CollabClaimInput {
                scene: claim_args.scene,
                entities: claim_args.entities,
                intent: claim_args.intent,
                area: claim_args.area,
                ttl_secs: Some(claim_args.ttl_secs),
            },
        ),
        CollabCommand::Release(release_args) => {
            release(&release_args.project, &release_args.claim_id)
        }
        CollabCommand::Apply(apply_args) => {
            let bytes = read_request_bytes_for_project(
                &apply_args.project,
                &apply_args.request,
                MAX_OP_REQUEST_BYTES as u64,
            )?;
            let source = std::str::from_utf8(&bytes)
                .map_err(|error| CliError::new("invalid_request", error.to_string(), json!({})))?;
            let raw_value = engine_model::parse_unique_json(source, MAX_OP_REQUEST_BYTES)
                .map_err(|error| CliError::new("invalid_request", error, json!({})))?;
            let request: ApplyRequest = serde_json::from_value(raw_value).map_err(|error| {
                crate::request_deserialization_error_with_tool(
                    "invalid_request",
                    "apply",
                    None,
                    error,
                )
            })?;
            apply_request(
                &apply_args.project,
                &apply_args.path,
                request,
                apply_args.summary,
            )
        }
        CollabCommand::AssetJob(job_args) => asset_job(
            &job_args.project,
            CollabAssetJobInput {
                job_id: job_args.job_id,
                scene: job_args.scene,
                entity: job_args.entity,
                component: job_args.component,
                pointer: job_args.pointer,
                kind: job_args.kind,
                label: job_args.label,
                status: job_args.status.into(),
                placeholder: job_args.placeholder,
                asset_file: job_args.asset_file,
                asset_sha256: None,
                error: job_args.error,
                auto_swap: job_args.auto_swap,
                confine_asset_file_to_project: false,
            },
        ),
    }
}
