//! `engine.platform.port@1`: the JSON protocol between the Rust driver and a provider.
//!
//! Provider code outside Rust (the mobile shells' SDK modules, the browser's
//! `platform-host.js`) speaks UTF-8 JSON messages of at most 64 KiB, parsed with
//! duplicate-key rejection.
//!
//! * Outbound, from the driver: `{"port":1,"type":T, ...}` with store and ad unit ids
//!   already resolved from bindings. `T` is `begin_session`, `request`, `reconcile`,
//!   `effect`, `refresh` or `finish`. [`encode`] produces the bytes.
//! * Inbound, from the provider: `{"port":1,"type":"event","kind":K,"data":D}` using store
//!   ids. [`validate`] parses and bounds one message into a [`ProviderEvent`]; in-process
//!   providers hand the driver typed events and the driver runs
//!   [`ProviderEvent::normalize`] on each one.
//!
//! **Bounds.** Display strings longer than their bound are truncated at a character
//! boundary (control characters are dropped); an identity string over its bound rejects the
//! event, so the shell can never smuggle an unbounded id into a journal or the simulation.
//! Raw store transaction ids may be up to 4,096 bytes (D10 hashes them for the simulation);
//! store product ids and ad unit ids are at most 128 bytes.
use crate::consent::ConsentMode;
use crate::host::provider::Capabilities;
use engine_platform::wire::{
    AdFormat, AdsPolicy, AttStatus, ConfigSource, ConsentState, Effect as WireEffect, EntState,
    FinishStatus, Launch, MAX_INT, NotificationsOpened, NotificationsStatus, Outcome, Ownership,
    PlanEntry, Platform, Precision, Revocation, Service, TxEnvironment, Verification,
};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use uuid::Uuid;

pub use crate::bindings::Channel;

pub const PORT_VERSION: u64 = 1;
pub const MAX_PORT_BYTES: usize = 64 * 1024;
pub const MAX_STORE_TRANSACTION_ID: usize = 4096;
pub const MAX_STORE_PRODUCT: usize = 128;
pub const MAX_UNIT_ID: usize = 128;
pub const MAX_CONSENT_STRING: usize = 8 * 1024;
pub const MAX_CONFIG_VALUES: usize = 256;
pub const MAX_CONFIG_STRING: usize = 4 * 1024;
const MAX_DISPLAY_PRICE: usize = 32;
const MAX_TITLE: usize = 96;
const MAX_ERROR: usize = 128;
const MAX_CODE: usize = 64;

// ------------------------------------------------------------------ outbound

/// The `services` entry of `begin_session`: whether the module starts and its bindings
/// subset for this channel.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServiceConfig {
    pub enabled: bool,
    pub config: Value,
}

/// `begin_session`: a new session starts.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct BeginSession {
    pub session: Uuid,
    pub instance: Uuid,
    pub platform: Platform,
    pub channel: Channel,
    pub launch: Launch,
    pub services: BTreeMap<Service, ServiceConfig>,
}

/// `request`: a simulation request with ids mapped (`ads.show` carries `unit_id`,
/// `purchases.buy` carries `store_product` and the Play `purchase_option_id`).
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct OutboundRequest {
    pub id: u64,
    pub kind: String,
    pub params: Value,
}

/// `crash_collection` of a reconcile.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CrashCollection {
    pub enabled: bool,
    /// Delete reports captured while collection was off (`crash.consent = consent`).
    pub delete_unsent: bool,
}

/// `reconcile`: desired state, idempotent. A field is present when it changed since the
/// last reconcile or the host forces a full one (every exit from the active state).
/// `ads_request_configuration` is the resulting policy, applied in full. `ads_preload`
/// asks the provider to hold a loaded ad per distinct unit of each listed format; the
/// driver repeats the message on its load-retry and reload schedule, and a provider drops
/// an ad older than 55 minutes before it loads another.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Desired {
    pub revision: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notifications: Option<Vec<PlanEntry>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user_properties: Option<BTreeMap<String, String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ads_preload: Option<Vec<AdFormat>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ads_request_configuration: Option<AdsPolicy>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub consent_mode: Option<ConsentMode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub crash_collection: Option<CrashCollection>,
}

/// Impression-level revenue forwarded to GameAnalytics when it is the selected provider.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdsPaidEffect {
    pub format: AdFormat,
    pub placement: String,
    pub unit_id: String,
    pub value_micros: u64,
    pub currency: String,
    pub precision: Precision,
}

/// The `effect` of an `effect` message: a world effect with ids mapped, or a forwarded
/// paid event.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(untagged)]
pub enum EffectBody {
    World(WireEffect),
    AdsPaid(AdsPaidEffectTagged),
}
/// [`AdsPaidEffect`] with the `effect: "ads.paid"` tag.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct AdsPaidEffectTagged {
    pub effect: &'static str,
    #[serde(flatten)]
    pub paid: AdsPaidEffect,
}
impl EffectBody {
    pub fn ads_paid(paid: AdsPaidEffect) -> Self {
        EffectBody::AdsPaid(AdsPaidEffectTagged {
            effect: "ads.paid",
            paid,
        })
    }
}

/// `effect`: a fire-and-forget effect. `serial` is the world effect serial (0 for a
/// forwarded paid event, which has none).
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Effect {
    pub serial: u64,
    pub effect: EffectBody,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RefreshWhat {
    Catalog,
    Entitlements,
    Unfinished,
    ConsentInfo,
    RemoteConfig,
}
/// `refresh`: a store, consent or config query the driver schedules. The provider echoes
/// `id` as `refresh_id` on the event that answers it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Refresh {
    pub id: u64,
    pub what: RefreshWhat,
}

/// `finish`: acknowledge (`consume: false`) or consume a store transaction, only from the
/// commit barrier (J4).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Finish {
    pub store_transaction_id: String,
    pub consume: bool,
}

/// An outbound message type; [`encode`] adds `port` and `type`.
pub trait Outbound: Serialize {
    const TYPE: &'static str;
}
macro_rules! outbound {
    ($($ty:ty => $name:literal),+ $(,)?) => { $(impl Outbound for $ty { const TYPE: &'static str = $name; })+ };
}
outbound!(BeginSession => "begin_session", OutboundRequest => "request", Desired => "reconcile",
          Effect => "effect", Refresh => "refresh", Finish => "finish");

/// The JSON value of an outbound message: `{"port":1,"type":T, ...fields}`.
pub fn encode_value<T: Outbound>(message: &T) -> Value {
    let mut fields = match serde_json::to_value(message) {
        Ok(Value::Object(fields)) => fields,
        _ => Map::new(),
    };
    fields.insert("port".into(), Value::from(PORT_VERSION));
    fields.insert("type".into(), Value::from(T::TYPE));
    Value::Object(fields)
}
/// The bytes of an outbound message.
pub fn encode<T: Outbound>(message: &T) -> Vec<u8> {
    serde_json::to_vec(&encode_value(message)).unwrap_or_default()
}

// ------------------------------------------------------------------- inbound

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResultEvent {
    pub id: u64,
    pub outcome: Outcome,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdUnit {
    pub format: AdFormat,
    pub unit_id: String,
}
/// Ad load failure codes after the SDK mapping tables.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LoadError {
    NoFill,
    Network,
    InvalidRequest,
    Internal,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdsLoadFailed {
    pub format: AdFormat,
    pub unit_id: String,
    pub code: LoadError,
}
/// An event that names an ad show by its id (the `ads.show` request id).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShowId {
    pub id: u64,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdsShowFailed {
    pub id: u64,
    pub code: String,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdsRewardEvent {
    pub id: u64,
    pub unit_id: String,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdsPaid {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<u64>,
    pub format: AdFormat,
    pub unit_id: String,
    pub value_micros: u64,
    pub currency: String,
    pub precision: Precision,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConsentTrigger {
    Update,
    Form,
    PrivacyOptions,
}
/// The SDK's standard-storage TCF values, raw.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Tcf {
    /// `IABTCF_gdprApplies`, read as an integer and forwarded as a number.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gdpr_applies: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub purpose_consents: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub purpose_legitimate_interests: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vendor_consents: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vendor_legitimate_interests: Option<String>,
}
/// The SDK's GPP values, raw.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Gpp {
    /// `IABGPP_GppSID`: the applicable section ids.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sid: Option<String>,
    /// `IABGPP_HDR_GppString`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub string: Option<String>,
}
/// `consent.info`: UMP's state after an update, a form or the privacy-options form.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConsentInfo {
    pub trigger: ConsentTrigger,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub can_request_ads: bool,
    /// UMP's `consentStatus`.
    pub status: ConsentState,
    pub privacy_options_required: bool,
    pub form_available: bool,
    #[serde(default)]
    pub tcf: Tcf,
    #[serde(default)]
    pub gpp: Gpp,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConsentFormDismissed {
    pub id: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TrackingStatus {
    pub att: AttStatus,
}

/// `purchases.transaction` with the store's ids. `request_id` names the `purchases.buy`
/// request when the transaction answers one. A transaction event is the store's report
/// of a transaction it still lists as unfinished (or a revocation).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StoreTransaction {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<u64>,
    /// StoreKit's decimal `Transaction.id` or Play's `purchaseToken`.
    pub store_transaction_id: String,
    /// StoreKit's `originalID` or Play's `orderId`; absent means the same id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original_store_transaction_id: Option<String>,
    pub store_product: String,
    pub quantity: u8,
    pub purchased_utc_ms: u64,
    pub environment: TxEnvironment,
    pub verification: Verification,
    pub ownership: Ownership,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revoked_utc_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revocation: Option<Revocation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revoked_percent_milli: Option<u32>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StoreEntitlement {
    pub store_product: String,
    pub state: EntState,
    pub original_store_transaction_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_utc_ms: Option<u64>,
    pub ownership: Ownership,
}
/// `purchases.entitlements`. A `complete` snapshot answers a driver-issued refresh and
/// names it in `refresh_id`; without a known `refresh_id` the driver downgrades it to
/// partial.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StoreEntitlements {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh_id: Option<u64>,
    pub complete: bool,
    pub as_of_utc_ms: u64,
    pub items: Vec<StoreEntitlement>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StoreCatalogProduct {
    pub store_product: String,
    pub available: bool,
    pub display_price: String,
    pub currency: String,
    pub price_micros: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StoreCatalog {
    pub products: Vec<StoreCatalogProduct>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StoreFinished {
    pub store_transaction_id: String,
    pub status: FinishStatus,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StoreFinishFailed {
    pub store_transaction_id: String,
    pub code: String,
}
/// `remote_config.values`: the SDK's activated values for the manifest keys, the
/// `engine_exp_*` experiment keys and the live-ops keys.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RemoteValues {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh_id: Option<u64>,
    pub source: ConfigSource,
    pub fetched_utc_ms: u64,
    pub values: BTreeMap<String, Value>,
}

/// A validated inbound provider event.
#[derive(Clone, Debug, PartialEq)]
pub enum ProviderEvent {
    Capabilities(Capabilities),
    Result(ResultEvent),
    AdsLoaded(AdUnit),
    AdsLoadFailed(AdsLoadFailed),
    AdsExpired(AdUnit),
    AdsPresented(ShowId),
    AdsShowFailed(AdsShowFailed),
    AdsImpression(ShowId),
    AdsClicked(ShowId),
    AdsReward(AdsRewardEvent),
    AdsDismissed(ShowId),
    AdsSurfaceCleared(ShowId),
    AdsPaid(AdsPaid),
    ConsentInfo(Box<ConsentInfo>),
    ConsentFormDismissed(ConsentFormDismissed),
    TrackingStatus(TrackingStatus),
    PurchasesTransaction(StoreTransaction),
    PurchasesEntitlements(StoreEntitlements),
    PurchasesCatalog(StoreCatalog),
    PurchasesFinished(StoreFinished),
    PurchasesFinishFailed(StoreFinishFailed),
    RemoteConfigValues(RemoteValues),
    NotificationsStatus(NotificationsStatus),
    NotificationsOpened(NotificationsOpened),
}

/// Every inbound kind name.
pub const EVENT_KINDS: &[&str] = &[
    "capabilities",
    "result",
    "ads.loaded",
    "ads.load_failed",
    "ads.expired",
    "ads.presented",
    "ads.show_failed",
    "ads.impression",
    "ads.clicked",
    "ads.reward",
    "ads.dismissed",
    "ads.surface_cleared",
    "ads.paid",
    "consent.info",
    "consent.form_dismissed",
    "tracking.status",
    "purchases.transaction",
    "purchases.entitlements",
    "purchases.catalog",
    "purchases.finished",
    "purchases.finish_failed",
    "remote_config.values",
    "notifications.status",
    "notifications.opened",
];

/// Why a message was rejected.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PortError {
    TooLarge,
    NotUtf8,
    Json(String),
    Envelope(&'static str),
    UnknownKind(String),
    Data {
        kind: String,
        reason: String,
    },
    /// An identity string over its bound (or empty), an out-of-range integer.
    Identity {
        kind: String,
        field: &'static str,
    },
}
impl std::fmt::Display for PortError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PortError::TooLarge => write!(f, "port message over {MAX_PORT_BYTES} bytes"),
            PortError::NotUtf8 => write!(f, "port message is not UTF-8"),
            PortError::Json(reason) => write!(f, "port message is not unique-key JSON: {reason}"),
            PortError::Envelope(reason) => write!(f, "port envelope: {reason}"),
            PortError::UnknownKind(kind) => write!(f, "unknown port event kind {kind}"),
            PortError::Data { kind, reason } => write!(f, "{kind}: {reason}"),
            PortError::Identity { kind, field } => write!(f, "{kind}: {field} is out of bounds"),
        }
    }
}
impl std::error::Error for PortError {}

// ---------------------------------------------------------------- bounds help

fn safe(value: u64) -> bool {
    value <= MAX_INT
}
/// Every number in `value`, recursively, is inside the JS-safe range that
/// `InputState::validate` admits: no integer above 2^53 - 1 or below -(2^53 - 1), and no
/// float of magnitude above 2^53 - 1 (`engine_core`'s `validate_wire_numbers`).
pub(crate) fn wire_safe(value: &Value) -> bool {
    match value {
        Value::Number(number) => {
            !(number.as_u64().is_some_and(|v| v > MAX_INT)
                || number.as_i64().is_some_and(|v| v < -(MAX_INT as i64))
                || number.as_f64().is_some_and(|v| v.abs() > MAX_INT as f64))
        }
        Value::Array(values) => values.iter().all(wire_safe),
        Value::Object(values) => values.values().all(wire_safe),
        _ => true,
    }
}
fn control_free(text: &str) -> bool {
    !text.chars().any(char::is_control)
}
/// Drop control characters, then cut at a character boundary within `max` bytes.
fn display(text: &mut String, max: usize) {
    if !control_free(text) {
        text.retain(|c| !c.is_control());
    }
    if text.len() > max {
        let mut end = max;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
    }
}
fn display_opt(text: &mut Option<String>, max: usize) {
    if let Some(text) = text {
        display(text, max);
    }
}
fn currency_ok(code: &str) -> bool {
    code.len() == 3 && code.bytes().all(|b| b.is_ascii_uppercase())
}

struct Checker {
    kind: &'static str,
}
impl Checker {
    fn fail(&self, field: &'static str) -> PortError {
        PortError::Identity {
            kind: self.kind.to_owned(),
            field,
        }
    }
    fn ident(&self, text: &str, max: usize, field: &'static str) -> Result<(), PortError> {
        if text.is_empty() || text.len() > max || !control_free(text) {
            Err(self.fail(field))
        } else {
            Ok(())
        }
    }
    fn int(&self, value: u64, field: &'static str) -> Result<(), PortError> {
        if safe(value) {
            Ok(())
        } else {
            Err(self.fail(field))
        }
    }
    fn int_opt(&self, value: Option<u64>, field: &'static str) -> Result<(), PortError> {
        value.map_or(Ok(()), |value| self.int(value, field))
    }
    fn currency(&self, code: &str) -> Result<(), PortError> {
        if currency_ok(code) {
            Ok(())
        } else {
            Err(self.fail("currency"))
        }
    }
}

impl ProviderEvent {
    /// The inbound `kind` string.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Capabilities(_) => "capabilities",
            Self::Result(_) => "result",
            Self::AdsLoaded(_) => "ads.loaded",
            Self::AdsLoadFailed(_) => "ads.load_failed",
            Self::AdsExpired(_) => "ads.expired",
            Self::AdsPresented(_) => "ads.presented",
            Self::AdsShowFailed(_) => "ads.show_failed",
            Self::AdsImpression(_) => "ads.impression",
            Self::AdsClicked(_) => "ads.clicked",
            Self::AdsReward(_) => "ads.reward",
            Self::AdsDismissed(_) => "ads.dismissed",
            Self::AdsSurfaceCleared(_) => "ads.surface_cleared",
            Self::AdsPaid(_) => "ads.paid",
            Self::ConsentInfo(_) => "consent.info",
            Self::ConsentFormDismissed(_) => "consent.form_dismissed",
            Self::TrackingStatus(_) => "tracking.status",
            Self::PurchasesTransaction(_) => "purchases.transaction",
            Self::PurchasesEntitlements(_) => "purchases.entitlements",
            Self::PurchasesCatalog(_) => "purchases.catalog",
            Self::PurchasesFinished(_) => "purchases.finished",
            Self::PurchasesFinishFailed(_) => "purchases.finish_failed",
            Self::RemoteConfigValues(_) => "remote_config.values",
            Self::NotificationsStatus(_) => "notifications.status",
            Self::NotificationsOpened(_) => "notifications.opened",
        }
    }

    /// The `data` object.
    pub fn data(&self) -> Value {
        fn to<T: Serialize>(value: &T) -> Value {
            serde_json::to_value(value).unwrap_or(Value::Null)
        }
        match self {
            Self::Capabilities(d) => to(d),
            Self::Result(d) => to(d),
            Self::AdsLoaded(d) | Self::AdsExpired(d) => to(d),
            Self::AdsLoadFailed(d) => to(d),
            Self::AdsPresented(d)
            | Self::AdsImpression(d)
            | Self::AdsClicked(d)
            | Self::AdsDismissed(d)
            | Self::AdsSurfaceCleared(d) => to(d),
            Self::AdsShowFailed(d) => to(d),
            Self::AdsReward(d) => to(d),
            Self::AdsPaid(d) => to(d),
            Self::ConsentInfo(d) => to(d),
            Self::ConsentFormDismissed(d) => to(d),
            Self::TrackingStatus(d) => to(d),
            Self::PurchasesTransaction(d) => to(d),
            Self::PurchasesEntitlements(d) => to(d),
            Self::PurchasesCatalog(d) => to(d),
            Self::PurchasesFinished(d) => to(d),
            Self::PurchasesFinishFailed(d) => to(d),
            Self::RemoteConfigValues(d) => to(d),
            Self::NotificationsStatus(d) => to(d),
            Self::NotificationsOpened(d) => to(d),
        }
    }

    /// The full inbound message `{"port":1,"type":"event","kind":K,"data":D}`.
    pub fn to_value(&self) -> Value {
        serde_json::json!({"port": PORT_VERSION, "type": "event", "kind": self.kind(), "data": self.data()})
    }
    pub fn to_bytes(&self) -> Vec<u8> {
        serde_json::to_vec(&self.to_value()).unwrap_or_default()
    }

    /// Bound the event in place: display strings are cleaned and truncated, identity
    /// strings and integers outside their bounds reject it. Idempotent.
    pub fn normalize(&mut self) -> Result<(), PortError> {
        let check = Checker { kind: self.kind() };
        match self {
            Self::Capabilities(_) | Self::TrackingStatus(_) | Self::NotificationsStatus(_) => {}
            Self::Result(e) => check.int(e.id, "id")?,
            Self::AdsLoaded(e) | Self::AdsExpired(e) => {
                check.ident(&e.unit_id, MAX_UNIT_ID, "unit_id")?;
            }
            Self::AdsLoadFailed(e) => check.ident(&e.unit_id, MAX_UNIT_ID, "unit_id")?,
            Self::AdsPresented(e)
            | Self::AdsImpression(e)
            | Self::AdsClicked(e)
            | Self::AdsDismissed(e)
            | Self::AdsSurfaceCleared(e) => check.int(e.id, "id")?,
            Self::AdsShowFailed(e) => {
                check.int(e.id, "id")?;
                display(&mut e.code, MAX_CODE);
            }
            Self::AdsReward(e) => {
                check.int(e.id, "id")?;
                check.ident(&e.unit_id, MAX_UNIT_ID, "unit_id")?;
            }
            Self::AdsPaid(e) => {
                check.int_opt(e.id, "id")?;
                check.ident(&e.unit_id, MAX_UNIT_ID, "unit_id")?;
                check.int(e.value_micros, "value_micros")?;
                check.currency(&e.currency)?;
            }
            Self::ConsentInfo(e) => {
                display_opt(&mut e.error, MAX_ERROR);
                for (text, field) in [
                    (&e.tcf.purpose_consents, "purpose_consents"),
                    (
                        &e.tcf.purpose_legitimate_interests,
                        "purpose_legitimate_interests",
                    ),
                    (&e.tcf.vendor_consents, "vendor_consents"),
                    (
                        &e.tcf.vendor_legitimate_interests,
                        "vendor_legitimate_interests",
                    ),
                    (&e.gpp.sid, "sid"),
                    (&e.gpp.string, "string"),
                ] {
                    if text
                        .as_ref()
                        .is_some_and(|text| text.len() > MAX_CONSENT_STRING)
                    {
                        return Err(check.fail(field));
                    }
                }
            }
            Self::ConsentFormDismissed(e) => {
                check.int(e.id, "id")?;
                display_opt(&mut e.error, MAX_ERROR);
            }
            Self::PurchasesTransaction(e) => {
                check.int_opt(e.request_id, "request_id")?;
                check.ident(
                    &e.store_transaction_id,
                    MAX_STORE_TRANSACTION_ID,
                    "store_transaction_id",
                )?;
                if let Some(original) = &e.original_store_transaction_id {
                    check.ident(
                        original,
                        MAX_STORE_TRANSACTION_ID,
                        "original_store_transaction_id",
                    )?;
                }
                check.ident(&e.store_product, MAX_STORE_PRODUCT, "store_product")?;
                if !(1..=10).contains(&e.quantity) {
                    return Err(check.fail("quantity"));
                }
                check.int(e.purchased_utc_ms, "purchased_utc_ms")?;
                check.int_opt(e.revoked_utc_ms, "revoked_utc_ms")?;
                if e.revoked_percent_milli.is_some_and(|p| p > 100_000) {
                    return Err(check.fail("revoked_percent_milli"));
                }
            }
            Self::PurchasesEntitlements(e) => {
                check.int_opt(e.refresh_id, "refresh_id")?;
                check.int(e.as_of_utc_ms, "as_of_utc_ms")?;
                if e.items.len() > 64 {
                    return Err(check.fail("items"));
                }
                for item in &e.items {
                    check.ident(&item.store_product, MAX_STORE_PRODUCT, "store_product")?;
                    check.ident(
                        &item.original_store_transaction_id,
                        MAX_STORE_TRANSACTION_ID,
                        "original_store_transaction_id",
                    )?;
                    check.int_opt(item.expires_utc_ms, "expires_utc_ms")?;
                }
            }
            Self::PurchasesCatalog(e) => {
                if e.products.len() > 64 {
                    return Err(check.fail("products"));
                }
                for product in &mut e.products {
                    check.ident(&product.store_product, MAX_STORE_PRODUCT, "store_product")?;
                    check.currency(&product.currency)?;
                    check.int(product.price_micros, "price_micros")?;
                    display(&mut product.display_price, MAX_DISPLAY_PRICE);
                    display_opt(&mut product.title, MAX_TITLE);
                }
            }
            Self::PurchasesFinished(e) => {
                check.ident(
                    &e.store_transaction_id,
                    MAX_STORE_TRANSACTION_ID,
                    "store_transaction_id",
                )?;
            }
            Self::PurchasesFinishFailed(e) => {
                check.ident(
                    &e.store_transaction_id,
                    MAX_STORE_TRANSACTION_ID,
                    "store_transaction_id",
                )?;
                display(&mut e.code, MAX_CODE);
            }
            Self::RemoteConfigValues(e) => {
                check.int_opt(e.refresh_id, "refresh_id")?;
                check.int(e.fetched_utc_ms, "fetched_utc_ms")?;
                if e.values.len() > MAX_CONFIG_VALUES {
                    return Err(check.fail("values"));
                }
                for (key, value) in &e.values {
                    check.ident(key, 96, "key")?;
                    if let Value::String(text) = value
                        && text.len() > MAX_CONFIG_STRING
                    {
                        return Err(check.fail("value"));
                    }
                }
            }
            Self::NotificationsOpened(e) => {
                if !engine_platform::wire::key_ok(&e.key, 48) {
                    return Err(check.fail("key"));
                }
                check.int_opt(e.plan_revision, "plan_revision")?;
            }
        }
        Ok(())
    }
}

fn data<T: DeserializeOwned>(kind: &str, value: Value) -> Result<T, PortError> {
    serde_json::from_value(value).map_err(|error| PortError::Data {
        kind: kind.to_owned(),
        reason: error.to_string(),
    })
}

/// Parse and bound one inbound message: UTF-8, at most 64 KiB, unique-key JSON, the
/// envelope `{"port":1,"type":"event","kind":K,"data":D}`, then the kind's typed data
/// with display strings truncated and identity strings checked.
pub fn validate(bytes: &[u8]) -> Result<ProviderEvent, PortError> {
    if bytes.len() > MAX_PORT_BYTES {
        return Err(PortError::TooLarge);
    }
    let text = std::str::from_utf8(bytes).map_err(|_| PortError::NotUtf8)?;
    let value = engine_model::parse_unique_json(text, MAX_PORT_BYTES).map_err(PortError::Json)?;
    let Value::Object(mut fields) = value else {
        return Err(PortError::Envelope("not an object"));
    };
    if fields.len() != 4 {
        return Err(PortError::Envelope("expected port, type, kind and data"));
    }
    if fields.get("port") != Some(&Value::from(PORT_VERSION)) {
        return Err(PortError::Envelope("port must be 1"));
    }
    if fields.get("type") != Some(&Value::from("event")) {
        return Err(PortError::Envelope("type must be event"));
    }
    let Some(Value::String(kind)) = fields.remove("kind") else {
        return Err(PortError::Envelope("kind must be a string"));
    };
    let Some(payload) = fields.remove("data") else {
        return Err(PortError::Envelope("missing data"));
    };
    if !payload.is_object() {
        return Err(PortError::Envelope("data must be an object"));
    }
    let k = kind.as_str();
    let mut event = match k {
        "capabilities" => {
            let services: BTreeMap<Service, engine_platform::wire::CapabilityInfo> = {
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct Data {
                    services: BTreeMap<Service, engine_platform::wire::CapabilityInfo>,
                }
                data::<Data>(k, payload)?.services
            };
            ProviderEvent::Capabilities(Capabilities { services })
        }
        "result" => ProviderEvent::Result(data(k, payload)?),
        "ads.loaded" => ProviderEvent::AdsLoaded(data(k, payload)?),
        "ads.load_failed" => ProviderEvent::AdsLoadFailed(data(k, payload)?),
        "ads.expired" => ProviderEvent::AdsExpired(data(k, payload)?),
        "ads.presented" => ProviderEvent::AdsPresented(data(k, payload)?),
        "ads.show_failed" => ProviderEvent::AdsShowFailed(data(k, payload)?),
        "ads.impression" => ProviderEvent::AdsImpression(data(k, payload)?),
        "ads.clicked" => ProviderEvent::AdsClicked(data(k, payload)?),
        "ads.reward" => ProviderEvent::AdsReward(data(k, payload)?),
        "ads.dismissed" => ProviderEvent::AdsDismissed(data(k, payload)?),
        "ads.surface_cleared" => ProviderEvent::AdsSurfaceCleared(data(k, payload)?),
        "ads.paid" => ProviderEvent::AdsPaid(data(k, payload)?),
        "consent.info" => ProviderEvent::ConsentInfo(Box::new(data(k, payload)?)),
        "consent.form_dismissed" => ProviderEvent::ConsentFormDismissed(data(k, payload)?),
        "tracking.status" => ProviderEvent::TrackingStatus(data(k, payload)?),
        "purchases.transaction" => ProviderEvent::PurchasesTransaction(data(k, payload)?),
        "purchases.entitlements" => ProviderEvent::PurchasesEntitlements(data(k, payload)?),
        "purchases.catalog" => ProviderEvent::PurchasesCatalog(data(k, payload)?),
        "purchases.finished" => ProviderEvent::PurchasesFinished(data(k, payload)?),
        "purchases.finish_failed" => ProviderEvent::PurchasesFinishFailed(data(k, payload)?),
        "remote_config.values" => ProviderEvent::RemoteConfigValues(data(k, payload)?),
        "notifications.status" => ProviderEvent::NotificationsStatus(data(k, payload)?),
        "notifications.opened" => ProviderEvent::NotificationsOpened(data(k, payload)?),
        _ => return Err(PortError::UnknownKind(kind)),
    };
    event.normalize()?;
    Ok(event)
}
