//! `engine platform`: the agent surface of the platform-services contract
//! (`docs/platform-services.md`, "Agent discovery"). Seven read-only actions over the
//! installed application's `engine.platform@1` channel and `engine.platform_manifest@1`:
//! `catalog`, `schema`, `inspect`, `validate_event`, `bindings_template`, `journal` and
//! `simulate`. `simulate` runs the mock device in memory and writes nothing to the project.
//!
//! Dispatch precedes every lock, as for `progress`: a manifest project answers through its
//! current worker build (a stale build is `build_not_fresh`, never rebuilt here), and nothing
//! reads the bundled catalog. An application that did not install `engine_platform` is
//! `platform_unregistered`.
mod catalog;
mod inspect;
mod journal;
mod simulate;

use crate::{CliError, project::Project, wire_value};
use engine_platform::{
    PLATFORM_CHANNEL,
    contract::{host_envelope_schema, outcome_schema, request_schema as contract_request_schema},
    wire::{HostKind, RequestKind},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub const MAX_REQUEST_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_RESPONSE_BYTES: usize = 1024 * 1024;
pub const MAX_ERROR_BYTES: usize = 64 * 1024;
pub const MAX_ROWS: usize = 256;
pub const MAX_PAGE_BYTES: usize = 64 * 1024;
pub const MAX_TICKS: u64 = 100_000;
pub const MAX_SCHEDULE: usize = 256;

/// One scheduled device event of `simulate`; see [`simulate::life_event`] for the names.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ScheduleEvent {
    pub at: u64,
    pub event: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slot: Option<u8>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum PlatformRequest {
    Catalog {},
    Schema {
        kind: String,
        #[serde(default)]
        cursor: Option<String>,
    },
    Inspect {
        scene: String,
        #[serde(default)]
        checkpoint: Option<Value>,
        #[serde(default)]
        snapshot: Option<Value>,
        #[serde(default)]
        progress_save: Option<Value>,
        #[serde(default)]
        mobile_report: Option<Value>,
    },
    ValidateEvent {
        event: Value,
    },
    BindingsTemplate {},
    Journal {
        journal: String,
        #[serde(default)]
        save: Option<Value>,
    },
    Simulate {
        scene: String,
        policy: Value,
        #[serde(default)]
        bindings: Option<Value>,
        #[serde(default)]
        channel: Option<String>,
        #[serde(default)]
        seed: Option<u64>,
        #[serde(default)]
        schedule: Option<Vec<ScheduleEvent>>,
        ticks: u64,
    },
}

impl PlatformRequest {
    pub fn from_json(bytes: &[u8]) -> Result<Self, CliError> {
        let text = std::str::from_utf8(bytes).map_err(|error| invalid("/", error.to_string()))?;
        let value = engine_model::parse_unique_json(text, MAX_REQUEST_BYTES)
            .map_err(|error| invalid("/", error))?;
        serde_json::from_value(value).map_err(|error| invalid("/", error.to_string()))
    }

    fn validate(&self) -> Result<(), CliError> {
        if let Self::Simulate {
            ticks, schedule, ..
        } = self
        {
            simulate::check_bounds(*ticks, schedule.as_deref())?;
        }
        if let Self::Inspect {
            mobile_report: Some(report),
            ..
        } = self
        {
            let bytes = serde_json::to_vec(report)
                .map_err(crate::serialization_error)?
                .len();
            if bytes > MAX_REQUEST_BYTES {
                return Err(CliError::new(
                    "invalid_platform_request",
                    OVERSIZE_MESSAGE,
                    json!({"field":"mobile_report","bytes":bytes,"maximum_bytes":MAX_REQUEST_BYTES}),
                ));
            }
        }
        let bytes = serde_json::to_vec(self)
            .map_err(crate::serialization_error)?
            .len();
        if bytes > MAX_REQUEST_BYTES {
            return Err(CliError::new(
                "invalid_platform_request",
                OVERSIZE_MESSAGE,
                json!({"field":"/","bytes":bytes,"maximum_bytes":MAX_REQUEST_BYTES}),
            ));
        }
        Ok(())
    }
}

const OVERSIZE_MESSAGE: &str = "The platform request exceeds its 8 MiB bound; for inspect with a large mobile_report, pass the report's initial_checkpoint as checkpoint";

/// Maps a transport `size_limit` refusal to the platform's own bounds refusal.
pub(crate) fn oversize(error: CliError) -> CliError {
    if error.code != "size_limit" {
        return error;
    }
    let maximum = error
        .details
        .get("maximum")
        .cloned()
        .unwrap_or_else(|| json!(MAX_REQUEST_BYTES));
    CliError::new(
        "invalid_platform_request",
        OVERSIZE_MESSAGE,
        json!({"field":"/","maximum_bytes":maximum}),
    )
}

/// A shape or bounds refusal; `field` names the offending request field.
pub(crate) fn invalid(field: &str, message: impl Into<String>) -> CliError {
    CliError::new("invalid_platform_request", message, json!({"field":field}))
}

/// Failure evidence stays within 64 KiB, keeping the original digest.
fn bounded_error(error: CliError) -> CliError {
    let Ok(bytes) = serde_json::to_vec(&error) else {
        return error;
    };
    if bytes.len() <= MAX_ERROR_BYTES {
        return error;
    }
    CliError::new(
        &error.code,
        error.message.chars().take(2048).collect::<String>(),
        json!({"truncated":true,"original_bytes":bytes.len(),
            "original_sha256":crate::store::digest(&bytes),"maximum_bytes":MAX_ERROR_BYTES}),
    )
}

/// The newest `MAX_ROWS` rows; the cut is recorded in `totals` under `name`.
pub(crate) fn newest(name: &str, mut rows: Vec<Value>, totals: &mut Value) -> Value {
    let total = rows.len();
    if total > MAX_ROWS {
        rows.drain(..total - MAX_ROWS);
        totals[name] = json!({"total":total,"truncated":true});
    }
    Value::Array(rows)
}

/// The installed application's catalog, or `platform_unregistered`. The bundled registry is
/// never consulted: the factory must be installed and register the platform channel and
/// manifest.
pub(crate) fn installed_catalog() -> Result<Value, CliError> {
    let unregistered = |message: &str| {
        CliError::new(
            "platform_unregistered",
            message,
            json!({"channel":PLATFORM_CHANNEL}),
        )
    };
    if engine_runtime::installed_application().is_none() {
        return Err(unregistered(
            "No application is installed; install an application that registers engine_platform",
        ));
    }
    let catalog = engine_runtime::application_catalog().map_err(crate::runtime_error)?;
    let channel = catalog
        .pointer("/host_channels/channels")
        .and_then(Value::as_array)
        .is_some_and(|names| names.iter().any(|name| name == PLATFORM_CHANNEL));
    if !channel || crate::export::platform::manifest(&catalog).is_none() {
        return Err(unregistered(
            "The installed application registers no engine.platform@1 host channel and manifest; install engine_platform",
        ));
    }
    Ok(catalog)
}

impl Project {
    pub fn platform(&self, request: PlatformRequest) -> Result<Value, CliError> {
        self.platform_read_only(request).map_err(bounded_error)
    }

    fn platform_read_only(&self, request: PlatformRequest) -> Result<Value, CliError> {
        request.validate()?;
        // Dispatch precedes project locks. A stale or missing build fails here; the
        // actions never compile or select an application.
        if let Some(result) =
            crate::toolchain::dispatch_read_only(self.root(), "platform", wire_value(&request)?)
        {
            return result;
        }
        let catalog = installed_catalog()?;
        let result = match request {
            PlatformRequest::Catalog {} => catalog::catalog(self, &catalog)?,
            PlatformRequest::Schema { kind, cursor } => schema_page(&kind, cursor.as_deref())?,
            PlatformRequest::Inspect {
                scene,
                checkpoint,
                snapshot,
                progress_save,
                mobile_report,
            } => inspect::inspect(
                self,
                &scene,
                inspect::Source {
                    checkpoint,
                    snapshot,
                    progress_save,
                    mobile_report,
                },
            )?,
            PlatformRequest::ValidateEvent { event } => validate_event(&event)?,
            PlatformRequest::BindingsTemplate {} => catalog::template(&catalog)?,
            PlatformRequest::Journal { journal, save } => {
                journal::journal(&journal, save.as_ref())?
            }
            PlatformRequest::Simulate {
                scene,
                policy,
                bindings,
                channel,
                seed,
                schedule,
                ticks,
            } => simulate::simulate(
                self,
                &catalog,
                simulate::Request {
                    scene,
                    policy,
                    bindings,
                    channel,
                    seed,
                    schedule,
                    ticks,
                },
            )?,
        };
        let bytes = serde_json::to_vec(&result)
            .map_err(crate::serialization_error)?
            .len();
        if bytes > MAX_RESPONSE_BYTES {
            return Err(CliError::new(
                "platform_response_limit",
                "The platform answer exceeds its 1 MiB response bound",
                json!({"bytes":bytes,"maximum_bytes":MAX_RESPONSE_BYTES}),
            ));
        }
        Ok(result)
    }
}

// ------------------------------------------------------------------- schema

/// Every `schema` kind, in listing order.
pub(crate) fn schema_kinds() -> Vec<String> {
    HostKind::ALL
        .iter()
        .map(|kind| format!("host:{}", kind.name()))
        .chain(
            RequestKind::ALL
                .iter()
                .map(|kind| format!("request:{}", kind.name())),
        )
        .chain(["outcome".to_owned()])
        .collect()
}

fn schema_of(kind: &str) -> Option<Value> {
    if kind == "outcome" {
        return Some(outcome_schema());
    }
    if let Some(name) = kind.strip_prefix("host:") {
        return HostKind::ALL
            .iter()
            .find(|candidate| candidate.name() == name)
            .map(|kind| host_envelope_schema(*kind));
    }
    let name = kind.strip_prefix("request:")?;
    RequestKind::ALL
        .iter()
        .find(|candidate| candidate.name() == name)
        .map(|kind| contract_request_schema(*kind))
}

fn schema_page(kind: &str, cursor: Option<&str>) -> Result<Value, CliError> {
    let Some(schema) = schema_of(kind) else {
        return Err(CliError::new(
            "invalid_platform_request",
            format!("Unknown schema kind {kind}"),
            json!({"field":"kind","valid_kinds":schema_kinds()}),
        ));
    };
    let text = serde_json::to_string(&schema).map_err(crate::serialization_error)?;
    let sha256 = crate::store::digest(text.as_bytes());
    let offset = match cursor {
        None => 0,
        Some(cursor) => cursor
            .strip_prefix(&format!("{sha256}:"))
            .and_then(|offset| offset.parse::<usize>().ok())
            .filter(|offset| *offset < text.len() && text.is_char_boundary(*offset))
            .ok_or_else(|| invalid("cursor", "The schema cursor does not match this schema"))?,
    };
    let mut end = (offset + MAX_PAGE_BYTES).min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    Ok(json!({
        "kind":kind,"sha256":sha256,"total_bytes":text.len(),"offset":offset,
        "text":&text[offset..end],
        "next_cursor": (end < text.len()).then(|| format!("{sha256}:{end}")),
    }))
}

// ------------------------------------------------------------ validate_event

fn event_error_code(error: &engine_platform_host::port::PortError) -> &'static str {
    use engine_platform_host::port::PortError;
    match error {
        PortError::TooLarge => "too_large",
        PortError::NotUtf8 => "not_utf8",
        PortError::Json(_) => "json",
        PortError::Envelope(_) => "envelope",
        PortError::UnknownKind(_) => "unknown_kind",
        PortError::Data { .. } => "data",
        PortError::Identity { .. } => "identity",
    }
}

/// A port event is answered, never raised: an invalid one is a successful
/// `{valid:false}` answer.
fn validate_event(event: &Value) -> Result<Value, CliError> {
    let bytes = match event {
        Value::String(text) => text.as_bytes().to_vec(),
        other => serde_json::to_vec(other).map_err(crate::serialization_error)?,
    };
    Ok(match engine_platform_host::port::validate(&bytes) {
        Ok(event) => json!({"valid":true,"normalized":event.to_value()}),
        Err(error) => json!({"valid":false,
            "error":{"code":event_error_code(&error),"message":error.to_string()}}),
    })
}

// ----------------------------------------------------------- limits and schema

pub fn limits() -> Value {
    json!({"max_request_bytes":MAX_REQUEST_BYTES,"max_response_bytes":MAX_RESPONSE_BYTES,
        "max_error_bytes":MAX_ERROR_BYTES,"max_rows":MAX_ROWS,"schema_page_bytes":MAX_PAGE_BYTES,
        "max_simulation_ticks":MAX_TICKS,"max_schedule_events":MAX_SCHEDULE,
        "read_only":true,"writes":false,"automatic_builds":false})
}

pub fn request_schema() -> Value {
    let scene = json!({"type":"string","description":"Project-relative scene path (directly buildable, as the platform fixture's)."});
    let value = json!({"type":"object"});
    let policy = json!({"type":"object","description":"A MockPolicy (docs/platform-services.md), at most 256 KiB."});
    let schedule = json!({"type":"array","maxItems":MAX_SCHEDULE,"items":{
        "type":"object","additionalProperties":false,"required":["at","event"],"properties":{
            "at":{"type":"integer","minimum":0},
            "event":{"enum":simulate::EVENT_NAMES,"description":"A device event. press needs action, away needs ms, retire_slot and retire_slot_while_down need slot below 4; app_update is refused (one build)."},
            "action":{"type":"string"},"ms":{"type":"integer","minimum":0},"slot":{"type":"integer","minimum":0,"maximum":3}}}});
    json!({"oneOf":[
        {"type":"object","additionalProperties":false,"required":["action"],"properties":{"action":{"const":"catalog"}},
         "description":"The contract, the manifest, bindings validated per target, the provider support matrix, packaging requirements and one example per action."},
        {"type":"object","additionalProperties":false,"required":["action","kind"],"properties":{"action":{"const":"schema"},
            "kind":{"type":"string","description":"host:<name>, request:<name> or outcome."},
            "cursor":{"type":"string","description":"The previous page's next_cursor."}},
         "description":"One contract schema as canonical JSON text in 64 KiB pages."},
        {"type":"object","additionalProperties":false,"required":["action","scene"],"properties":{"action":{"const":"inspect"},"scene":scene,
            "checkpoint":value,"snapshot":value,"progress_save":{"description":"A progress save object or its JSON text."},"mobile_report":value},
         "description":"The platform tables of a restored world. Exactly one of checkpoint, snapshot, progress_save or mobile_report."},
        {"type":"object","additionalProperties":false,"required":["action","event"],"properties":{"action":{"const":"validate_event"},
            "event":{"description":"A port event as a JSON value or its text."}},
         "description":"Bound and normalize one inbound host port event. An invalid event is answered with valid:false."},
        {"type":"object","additionalProperties":false,"required":["action"],"properties":{"action":{"const":"bindings_template"}},
         "description":"A platform.toml covering every key the manifest needs, with the placeholder key paths."},
        {"type":"object","additionalProperties":false,"required":["action","journal"],"properties":{"action":{"const":"journal"},
            "journal":{"type":"string","description":"The journal file's UTF-8 JSON text."},"save":{"description":"A progress save object or its JSON text, to compare marks and transactions."}},
         "description":"Read a host journal and optionally compare it with a progress save."},
        {"type":"object","additionalProperties":false,"required":["action","scene","policy","ticks"],"properties":{"action":{"const":"simulate"},"scene":scene,
            "policy":policy,"bindings":{"type":"object","description":"platform.toml model as JSON; absent means the project's platform.toml, else defaults."},
            "channel":{"enum":["lab","panel"],"default":"lab"},"seed":{"type":"integer","minimum":0},
            "schedule":schedule,"ticks":{"type":"integer","minimum":1,"maximum":MAX_TICKS}},
         "description":"Run the mock device (kills, saves, rollbacks, redelivery) in memory and report grants, duplicates and violations. Writes nothing."}
    ]})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schema_pages_concatenate_and_unknown_kinds_list_the_valid_ones() {
        let kind = "request:ads.show";
        let first = schema_page(kind, None).unwrap();
        assert_eq!(first["offset"], 0);
        let error = schema_page("nope", None).unwrap_err();
        assert_eq!(error.code, "invalid_platform_request");
        assert!(
            error.details["valid_kinds"]
                .as_array()
                .unwrap()
                .contains(&json!("outcome"))
        );
        assert!(schema_kinds().contains(&kind.to_owned()));
        assert!(schema_of("host:nope").is_none());
    }
}
