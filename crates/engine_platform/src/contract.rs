//! The two catalog extensions and the JSON Schemas.
//!
//! * `engine.platform_services_contract@1` (value [`PlatformContract`]): protocol,
//!   kinds with their concurrency and outcome sets, effects and bounds. Its value also
//!   carries the manifest's sorted key index for the per-tick validator.
//! * `engine.platform_manifest@1` (value [`PlatformManifest`]): the game's keys. Two
//!   extensions are needed because each descriptor is limited to 64 KiB.
use crate::manifest::{ManifestIndex, PlatformManifest};
use crate::wire::*;
use serde::Serialize;
use serde_json::{Value, json};

/// The immutable service behind `engine.platform_services_contract@1`.
#[derive(Clone, Debug)]
pub struct PlatformContract {
    pub index: ManifestIndex,
}
impl PlatformContract {
    pub fn new(manifest: &PlatformManifest) -> Self {
        Self {
            index: ManifestIndex::new(manifest),
        }
    }
}

fn names<T: Serialize>(all: &[T]) -> Value {
    Value::Array(
        all.iter()
            .map(|item| serde_json::to_value(item).unwrap_or(Value::Null))
            .collect(),
    )
}
fn en<T: Serialize>(all: &[T]) -> Value {
    json!({ "enum": names(all) })
}
fn string(max: usize) -> Value {
    json!({ "type": "string", "maxLength": max })
}
fn key(max: usize) -> Value {
    json!({ "type": "string", "pattern": format!("^[a-z][a-z0-9_]{{0,{}}}$", max - 1) })
}
fn int() -> Value {
    json!({ "type": "integer", "minimum": 0, "maximum": MAX_INT })
}
fn boolean() -> Value {
    json!({ "type": "boolean" })
}
fn uuid() -> Value {
    json!({ "type": "string", "format": "uuid" })
}
fn array(items: Value, max: usize) -> Value {
    json!({ "type": "array", "items": items, "maxItems": max })
}
fn object(properties: &[(&str, Value)], required: &[&str]) -> Value {
    let properties: serde_json::Map<String, Value> = properties
        .iter()
        .map(|(name, schema)| ((*name).to_owned(), schema.clone()))
        .collect();
    json!({
        "type": "object",
        "properties": properties,
        "required": required,
        "additionalProperties": false,
    })
}

fn clock_sample_schema() -> Value {
    object(
        &[
            ("utc_ms", int()),
            (
                "utc_offset_min",
                json!({ "type": "integer", "minimum": -840, "maximum": 840 }),
            ),
            ("monotonic_ms", int()),
            ("boot", uuid()),
            ("trust", en(Trust::ALL)),
        ],
        &["utc_ms", "utc_offset_min", "monotonic_ms", "trust"],
    )
}

/// The JSON Schema of one host to simulation kind's `data` object.
pub fn host_data_schema(kind: HostKind) -> Value {
    match kind {
        HostKind::HostSession => object(
            &[
                ("instance", uuid()),
                ("platform", en(Platform::ALL)),
                ("app_version", string(32)),
                ("build", int()),
                ("os", string(32)),
                ("device_class", en(DeviceClass::ALL)),
                ("locale", string(35)),
                ("test_mode", boolean()),
                (
                    "capabilities",
                    json!({
                        "type": "object",
                        "propertyNames": en(Service::ALL),
                        "additionalProperties": object(
                            &[("available", boolean()), ("reason", en(UnsupportedReason::ALL))],
                            &["available"],
                        ),
                    }),
                ),
                (
                    "launch",
                    object(
                        &[
                            ("cold", boolean()),
                            ("from_notification", string(48)),
                            ("previous_exit", en(PreviousExit::ALL)),
                            ("adopted_cloud", boolean()),
                        ],
                        &["cold", "previous_exit"],
                    ),
                ),
            ],
            &[
                "instance",
                "platform",
                "app_version",
                "build",
                "os",
                "device_class",
                "locale",
                "test_mode",
                "capabilities",
                "launch",
            ],
        ),
        HostKind::HostReady => object(&[], &[]),
        HostKind::HostUpdate => object(
            &[
                ("required", boolean()),
                ("recommended", boolean()),
                ("min_build", int()),
                ("recommended_build", int()),
            ],
            &["required", "recommended", "min_build", "recommended_build"],
        ),
        HostKind::HostEnvironment => object(
            &[
                ("reduce_motion", boolean()),
                (
                    "text_scale_percent",
                    json!({ "type": "integer", "minimum": 50, "maximum": 400 }),
                ),
                ("low_power", boolean()),
            ],
            &["reduce_motion", "text_scale_percent", "low_power"],
        ),
        HostKind::ClockSample => clock_sample_schema(),
        HostKind::LifecycleResumed => object(&[("from_notification", string(48))], &[]),
        HostKind::ConsentStatus => object(
            &[
                ("regime", en(Regime::ALL)),
                ("consent", en(ConsentState::ALL)),
                ("can_request_ads", boolean()),
                ("personalized_ads", en(Personalized::ALL)),
                ("analytics", en(AllowDeny::ALL)),
                ("crash", en(AllowDeny::ALL)),
                ("privacy_options_required", boolean()),
                ("att", en(AttStatus::ALL)),
                (
                    "ads_policy",
                    object(
                        &[
                            ("max_ad_content_rating", en(Rating::ALL)),
                            ("age_treatment", en(AgeTreatment::ALL)),
                        ],
                        &["max_ad_content_rating", "age_treatment"],
                    ),
                ),
            ],
            &[
                "regime",
                "consent",
                "can_request_ads",
                "personalized_ads",
                "analytics",
                "crash",
                "privacy_options_required",
                "att",
                "ads_policy",
            ],
        ),
        HostKind::NotificationsStatus => {
            object(&[("authorization", en(NotifAuth::ALL))], &["authorization"])
        }
        HostKind::NotificationsOpened => {
            object(&[("key", key(48)), ("plan_revision", int())], &["key"])
        }
        HostKind::AdsAvailability => object(
            &[
                ("format", en(AdFormat::ALL)),
                ("placement", key(48)),
                ("ready", boolean()),
            ],
            &["format", "placement", "ready"],
        ),
        HostKind::AdsRevenue => object(
            &[
                ("format", en(AdFormat::ALL)),
                ("placement", key(48)),
                ("value_micros", int()),
                (
                    "currency",
                    json!({ "type": "string", "pattern": "^[A-Z]{3}$" }),
                ),
                ("precision", en(Precision::ALL)),
            ],
            &[
                "format",
                "placement",
                "value_micros",
                "currency",
                "precision",
            ],
        ),
        HostKind::PurchasesCatalog => object(
            &[(
                "products",
                array(
                    object(
                        &[
                            ("product", key(48)),
                            ("available", boolean()),
                            ("display_price", string(32)),
                            (
                                "currency",
                                json!({ "type": "string", "pattern": "^[A-Z]{3}$" }),
                            ),
                            ("price_micros", int()),
                            ("title", string(96)),
                        ],
                        &[
                            "product",
                            "available",
                            "display_price",
                            "currency",
                            "price_micros",
                        ],
                    ),
                    64,
                ),
            )],
            &["products"],
        ),
        HostKind::PurchasesEntitlements => object(
            &[
                ("complete", boolean()),
                ("basis_serial", int()),
                ("as_of_utc_ms", int()),
                (
                    "items",
                    array(
                        object(
                            &[
                                ("product", key(48)),
                                ("state", en(EntState::ALL)),
                                ("original_transaction_id", string(128)),
                                ("expires_utc_ms", int()),
                                ("ownership", en(Ownership::ALL)),
                            ],
                            &["product", "state", "original_transaction_id", "ownership"],
                        ),
                        64,
                    ),
                ),
            ],
            &["complete", "basis_serial", "as_of_utc_ms", "items"],
        ),
        HostKind::RemoteConfigSnapshot => object(
            &[
                ("revision", string(64)),
                ("fetched_utc_ms", int()),
                ("source", en(ConfigSource::ALL)),
                (
                    "values",
                    json!({ "type": "object", "maxProperties": 128, "propertyNames": { "pattern": key(48)["pattern"].clone() } }),
                ),
                (
                    "experiments",
                    json!({ "type": "object", "maxProperties": 16, "additionalProperties": string(48) }),
                ),
            ],
            &[
                "revision",
                "fetched_utc_ms",
                "source",
                "values",
                "experiments",
            ],
        ),
        HostKind::CloudStatus => object(
            &[
                ("available", boolean()),
                ("signed_in", boolean()),
                (
                    "remote",
                    object(
                        &[
                            ("revision", string(64)),
                            ("saved_utc_ms", int()),
                            (
                                "progress_key",
                                json!({ "type": "string", "x-engine-type": "engine.bignum@1" }),
                            ),
                        ],
                        &["revision", "saved_utc_ms", "progress_key"],
                    ),
                ),
            ],
            &["available", "signed_in"],
        ),
        HostKind::AdsReward => object(
            &[("request", int()), ("placement", key(48))],
            &["placement"],
        ),
        HostKind::PurchasesTransaction => object(
            &[
                ("request", int()),
                (
                    "transaction",
                    object(
                        &[
                            ("id", string(128)),
                            ("original_id", string(128)),
                            (
                                "product",
                                json!({ "type": ["string", "null"], "pattern": key(48)["pattern"].clone() }),
                            ),
                            ("store_product", string(128)),
                            (
                                "quantity",
                                json!({ "type": "integer", "minimum": 1, "maximum": 10 }),
                            ),
                            ("purchased_utc_ms", int()),
                            ("environment", en(TxEnvironment::ALL)),
                            ("verification", en(Verification::ALL)),
                            ("ownership", en(Ownership::ALL)),
                            ("revoked_utc_ms", int()),
                            ("revocation", en(Revocation::ALL)),
                            (
                                "revoked_percent_milli",
                                json!({ "type": "integer", "minimum": 0, "maximum": 100000 }),
                            ),
                        ],
                        &[
                            "id",
                            "original_id",
                            "product",
                            "store_product",
                            "quantity",
                            "purchased_utc_ms",
                            "environment",
                            "verification",
                            "ownership",
                        ],
                    ),
                ),
            ],
            &["transaction"],
        ),
        HostKind::PurchasesFinished => object(
            &[
                ("transaction_id", string(128)),
                ("status", en(FinishStatus::ALL)),
            ],
            &["transaction_id", "status"],
        ),
        HostKind::PurchasesRevoked => object(
            &[
                ("transaction_id", string(128)),
                ("revoked_utc_ms", int()),
                ("revocation", en(Revocation::ALL)),
                (
                    "revoked_percent_milli",
                    json!({ "type": "integer", "minimum": 0, "maximum": 100000 }),
                ),
            ],
            &["transaction_id", "revoked_utc_ms"],
        ),
        HostKind::JournalFloor => object(
            &[
                ("instance", uuid()),
                (
                    "seq",
                    json!({ "type": "integer", "minimum": 0, "maximum": MAX_INT }),
                ),
            ],
            &["instance", "seq"],
        ),
        HostKind::RequestResult => object(
            &[("request", int()), ("outcome", outcome_schema())],
            &["request", "outcome"],
        ),
    }
}

/// The envelope for one host kind, with its data schema.
pub fn host_envelope_schema(kind: HostKind) -> Value {
    let mut properties = vec![
        ("v", json!({ "const": PROTOCOL_VERSION })),
        ("session", uuid()),
        ("kind", json!({ "const": kind.name() })),
        ("data", host_data_schema(kind)),
    ];
    let mut required = vec!["v", "session", "kind", "data"];
    if kind.granting() {
        properties.push(("instance", uuid()));
        properties.push((
            "seq",
            json!({ "type": "integer", "minimum": 1, "maximum": MAX_INT }),
        ));
        required.extend(["instance", "seq"]);
    }
    object(&properties, &required)
}

/// Every outcome object the wire admits, before the per-kind legality of [`outcome_legal`].
pub fn outcome_schema() -> Value {
    json!({
        "oneOf": [
            object(&[("status", json!({ "const": "closed" })), ("rewarded", boolean())], &["status", "rewarded"]),
            object(&[("status", json!({ "const": "purchased" })), ("transaction_id", string(128))], &["status", "transaction_id"]),
            object(&[("status", en(&["pending", "cancelled", "already_owned", "conflict", "interrupted", "abandoned"]))], &["status"]),
            object(
                &[
                    ("status", json!({ "const": "completed" })),
                    ("restored", int()),
                    ("consent", en(ConsentState::ALL)),
                    ("att", en(AttStatus::ALL)),
                    ("authorization", en(NotifAuth::ALL)),
                    ("changed", boolean()),
                    ("shared", boolean()),
                    ("preparation_hash", string(64)),
                ],
                &["status"],
            ),
            object(
                &[("status", json!({ "const": "committed" })), ("tick", int()), ("remote_revision", string(64))],
                &["status"],
            ),
            object(&[("status", json!({ "const": "failed" })), ("reason", en(FailReason::ALL))], &["status", "reason"]),
            object(&[("status", json!({ "const": "unsupported" })), ("reason", en(UnsupportedReason::ALL))], &["status", "reason"]),
            object(&[("status", json!({ "const": "rejected" })), ("reason", en(RejectReason::ALL))], &["status", "reason"]),
        ]
    })
}

/// The JSON Schema of one request's parameters (`kind` plus its fields).
pub fn request_schema(kind: RequestKind) -> Value {
    let kind_field = ("kind", json!({ "const": kind.name() }));
    match kind {
        RequestKind::AdsShow => object(
            &[
                kind_field,
                ("format", en(AdFormat::ALL)),
                ("placement", key(48)),
            ],
            &["kind", "format", "placement"],
        ),
        RequestKind::PurchasesBuy => object(
            &[
                kind_field,
                ("product", key(48)),
                (
                    "quantity",
                    json!({ "type": "integer", "minimum": 1, "maximum": 10 }),
                ),
            ],
            &["kind", "product", "quantity"],
        ),
        RequestKind::NotificationsAuthorize => object(
            &[kind_field, ("provisional", boolean())],
            &["kind", "provisional"],
        ),
        RequestKind::ShareImage => object(
            &[
                kind_field,
                ("target", en(ShareTarget::ALL)),
                (
                    "width_px",
                    json!({ "type": "integer", "minimum": 64, "maximum": 2048 }),
                ),
                (
                    "height_px",
                    json!({ "type": "integer", "minimum": 64, "maximum": 2048 }),
                ),
                ("text", string(280)),
                ("url", key(48)),
            ],
            &["kind", "target", "width_px", "height_px"],
        ),
        RequestKind::PersistenceFlush => {
            object(&[kind_field, ("reason", string(32))], &["kind", "reason"])
        }
        RequestKind::CloudUpload => object(
            &[kind_field, ("local_slot_revision", string(64))],
            &["kind", "local_slot_revision"],
        ),
        RequestKind::CloudDownload => object(
            &[
                kind_field,
                ("remote_revision", string(64)),
                ("local_slot_revision", string(64)),
            ],
            &["kind", "remote_revision", "local_slot_revision"],
        ),
        RequestKind::CloudAdopt => object(
            &[kind_field, ("preparation_hash", string(64))],
            &["kind", "preparation_hash"],
        ),
        _ => object(&[kind_field], &["kind"]),
    }
}

/// The outcome statuses a kind's own set admits (the universal ones are listed once).
fn own_statuses(kind: RequestKind) -> &'static [&'static str] {
    use RequestKind::*;
    match kind {
        AdsShow => &["closed", "failed"],
        PurchasesBuy => &[
            "purchased",
            "pending",
            "cancelled",
            "already_owned",
            "failed",
        ],
        PurchasesRestore => &["completed", "cancelled", "failed"],
        PersistenceFlush => &["committed", "failed"],
        CloudUpload => &["committed", "conflict", "failed"],
        CloudDownload => &["completed", "conflict", "failed"],
        TrackingAuthorize | NotificationsAuthorize | ReviewRequest => &["completed"],
        _ => &["completed", "failed"],
    }
}

/// The `engine.platform_services_contract@1` descriptor.
pub fn contract_descriptor() -> Value {
    let hosts: Vec<Value> = HostKind::ALL
        .iter()
        .map(|kind| {
            json!({
                "kind": kind.name(),
                "session_bound": kind.session_bound(),
                "granting": kind.granting(),
                "idempotent": kind.idempotent(),
                "schema": host_envelope_schema(*kind),
            })
        })
        .collect();
    let requests: Vec<Value> = RequestKind::ALL
        .iter()
        .map(|kind| {
            json!({
                "kind": kind.name(),
                "concurrency": kind.concurrency(),
                "service": kind.service(),
                "modal_system_ui": kind.modal_system_ui(),
                "statuses": own_statuses(*kind),
                "failed": names(failure_reasons(*kind)),
                "schema": request_schema(*kind),
            })
        })
        .collect();
    json!({
        "protocol": crate::PLATFORM_CHANNEL,
        "version": PROTOCOL_VERSION,
        "envelope": { "max_bytes": MAX_ENVELOPE_BYTES, "max_integer": MAX_INT, "text": "no control characters" },
        "host_kinds": hosts,
        "reserved_kinds": RESERVED_KINDS,
        "requests": requests,
        "universal_outcomes": {
            "unsupported": names(UnsupportedReason::ALL),
            "rejected": names(RejectReason::ALL),
            "interrupted": true,
            "abandoned": true,
            "failed": ["timeout"],
        },
        "outcome": outcome_schema(),
        "effects": ["haptics.play", "analytics.event", "system.open_url", "engine_platform_receipt"],
        "receipt_codes": names(ReceiptCode::ALL),
        "services": names(Service::ALL),
        "bounds": {
            "requests": crate::state::MAX_REQUESTS,
            "effect_log": crate::state::MAX_EFFECTS,
            "effects_per_boundary": crate::state::MAX_EFFECTS_PER_BOUNDARY,
            "inbox": crate::state::MAX_INBOX,
            "finish_queue": crate::state::MAX_FINISH_QUEUE,
            "ledger": crate::state::MAX_LEDGER,
            "instance_marks": crate::state::MAX_MARKS,
            "entitlements": crate::state::MAX_ENTITLEMENTS,
            "catalog_products": crate::state::MAX_CATALOG,
            "notification_plan": crate::state::MAX_PLAN,
            "user_properties": crate::state::MAX_USER_PROPERTIES,
            "receipts": crate::state::MAX_RECEIPTS,
            "validator_median_us": 25,
        },
    })
}

/// The `engine.platform_manifest@1` descriptor: the manifest itself.
pub fn manifest_descriptor(manifest: &PlatformManifest) -> Result<Value, String> {
    serde_json::to_value(manifest).map_err(|error| error.to_string())
}
