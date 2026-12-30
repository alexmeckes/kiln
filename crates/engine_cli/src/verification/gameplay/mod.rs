//! Local gameplay feedback. Suggestions are hypotheses. A watcher never writes
//! authored data, and a repair never consumes a cached verdict as evidence.
mod batch;
mod check;
mod repair;
mod schema;
mod suggest;
pub mod visual;
mod watch;

use crate::{CliError, project::Project, scenario::explore::ExploreRequest, toolchain, wire_value};
use engine_cli_core::{json_byte_len, json_digest};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;

use batch::Batch;
pub use check::Plan;
pub use repair::{Publish, Repair, Target};
pub use schema::request_schema;
pub use suggest::Suggest;
pub use watch::Watch;
pub(crate) use watch::{WatchOwner, foreground};

const MAX_REQUEST: usize = 1024 * 1024;
const MAX_REPORT: usize = 3 * 1024 * 1024;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
pub enum Request {
    Suggest(Suggest),
    Frame { png_sha256: String },
    Check(Plan),
    Repair(Box<Repair>),
    Watch(Watch),
    Status {},
    Stop {},
}

fn token(name: &str) -> String {
    name.replace('~', "~0").replace('/', "~1")
}

fn invalid(reason: &str) -> CliError {
    CliError::new("invalid_gameplay_loop", reason, json!({}))
}

/// A halted script records a one-tick receipt even if the engine keeps running.
/// Inspect it at the boundary, before a later tick clears the evidence.
fn script_error(
    runtime: &crate::scenario::ScenarioRuntime,
    boundary: u32,
    entity: Option<&str>,
) -> Option<Value> {
    use crate::scenario::ScenarioRuntime;
    let simulation = match runtime {
        ScenarioRuntime::Scene(simulation) => simulation,
        ScenarioRuntime::Session(session) => session.active(),
    };
    let state = simulation
        .engine()
        .world()
        .resource::<engine_features::ScriptState>()?;
    let error = state
        .last_errors
        .iter()
        .find(|error| entity.is_none_or(|id| id == error.entity_id))?;
    Some(json!({"input_boundary":boundary, "tick":error.tick,
        "entity_id":error.entity_id,"code":error.code}))
}

fn bound_report(report: Value) -> Result<Value, CliError> {
    if json_byte_len(&report)? > MAX_REPORT {
        return Err(invalid(
            "Gameplay feedback exceeds 3 MiB. Use fewer checks or shorter tapes.",
        ));
    }
    Ok(report)
}

impl Request {
    pub fn validate(&self) -> Result<(), CliError> {
        if json_byte_len(self)? > MAX_REQUEST {
            return Err(invalid("The expanded loop request exceeds 1 MiB"));
        }
        match self {
            Self::Suggest(options) => options.validate(),
            Self::Frame { .. } => Ok(()),
            Self::Check(plan) => plan.validate(),
            Self::Repair(repair) => repair.validate(),
            Self::Watch(watch) => watch.validate(),
            Self::Status {} | Self::Stop {} => Ok(()),
        }
    }
}

/// Previous dependency digests are private to a live watcher. Even there, the
/// worker returns "unchanged", never a pass, for work it did not execute.
type Prior = BTreeMap<String, String>;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Evaluation {
    request: Request,
    prior: Prior,
}

impl Project {
    pub fn gameplay_loop(&self, request: Request) -> Result<Value, CliError> {
        request.validate()?;
        match request {
            Request::Frame { png_sha256 } => {
                let bytes = self.visual_frame(&png_sha256)?;
                let data = engine_cli_network::collab::relay::base64_encode(&bytes);
                Ok(
                    json!({"schema":"kiln.visual.png@1","passed":true,"scope":"frame_retrieval",
                        "png_sha256":png_sha256,"mime_type":"image/png","data":data}),
                )
            }
            Request::Watch(watch) => self.gameplay_watch.start(self, watch),
            Request::Status {} => self.gameplay_watch.status(),
            Request::Stop {} => self.gameplay_watch.stop(),
            request => evaluate(self, request, Prior::new()),
        }
    }
}

fn evaluate(project: &Project, request: Request, prior: Prior) -> Result<Value, CliError> {
    if let Request::Repair(repair) = &request
        && let Some(replayed) = repair.replay(project)?
    {
        return Ok(replayed);
    }
    let job = Evaluation { request, prior };
    // A Rust application must already be selected. Never run Cargo or replace
    // a selected build in the background, even on the first poll.
    if !engine_runtime::has_application()
        && let Some(result) =
            toolchain::dispatch_read_only(project.root(), "gameplay_loop", wire_value(&job)?)
    {
        return result;
    }
    run(project, job, None)
}

pub(crate) fn selected(project: &Project, job: Evaluation) -> Result<Value, CliError> {
    job.request.validate()?;
    if matches!(&job.request, Request::Repair(repair) if repair.publish.is_some()) {
        // Publication rechecks selection under its guard immediately before
        // committing. A later build change must not mask a durable receipt.
        let build = crate::playtest::selected_native_build(project)?;
        return run(project, job, Some(&build));
    }
    crate::playtest::with_selected(project, |build| run(project, job, Some(build)))
}

fn run(project: &Project, job: Evaluation, build: Option<&Value>) -> Result<Value, CliError> {
    let policy = visual::Policy::observe(project, &job.request)?;
    let mut batch = Batch::observe(project, build, policy)?;
    let result = match job.request {
        Request::Suggest(options) => options.run(&mut batch)?,
        Request::Check(plan) => plan.run(&mut batch, &job.prior)?,
        // Publication has its own re-admission and retry boundary.
        Request::Repair(repair) => return repair.run(&mut batch),
        _ => return Err(invalid("Session controls belong to the watch owner")),
    };
    batch.verify()?;
    bound_report(result)
}
