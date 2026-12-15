//! The version-1 wire: the envelope, every kind's data object, the outcome and reason sets,
//! the legality table and the concurrency groups.
//!
//! Every `data` object is `deny_unknown_fields`; every integer is at most 2^53 - 1; text
//! never contains control characters. [`decode`] never panics: any shape, size or bound
//! failure is a [`ReceiptCode`]. The hosts build messages with [`HostMessage`].
use crate::PLATFORM_CHANNEL;
use engine_core::{InputMessage, host_channels::HOST_ENTITY};
use engine_numeric::BigNum;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use uuid::Uuid;

pub const PROTOCOL_VERSION: u8 = 1;
/// 2^53 - 1: the bound of every wire and state integer.
pub const MAX_INT: u64 = 9_007_199_254_740_991;
pub const MAX_ENVELOPE_BYTES: usize = 16 * 1024;
/// Remote-config text is bounded in characters: a manifest `Text` key declares at most this
/// many, and admission drops snapshot string values longer than this. The validator checks
/// the byte equivalent, `4 *` this.
pub const MAX_CONFIG_TEXT_CHARS: usize = 256;
/// A remote-config string within [`MAX_CONFIG_TEXT_CHARS`] characters.
pub fn config_text_fits(text: &str) -> bool {
    text.chars().nth(MAX_CONFIG_TEXT_CHARS).is_none()
}

macro_rules! wire_enum {
    ($(#[$meta:meta])* $vis:vis enum $name:ident { $($(#[$vmeta:meta])* $variant:ident),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(rename_all = "snake_case")]
        $vis enum $name { $($(#[$vmeta])* $variant),+ }
        impl $name {
            pub const ALL: &'static [$name] = &[$($name::$variant),+];
        }
    };
}

wire_enum! {
    pub enum Platform { Ios, Android, Desktop, Web, Mock }
}
wire_enum! {
    pub enum DeviceClass { Phone, Tablet, Desktop, Browser, Unknown }
}
wire_enum! {
    pub enum PreviousExit { Clean, Unknown }
}
wire_enum! {
    /// Services a `host.session` reports capabilities for.
    pub enum Service {
        Ads, Consent, Tracking, Purchases, Notifications, Analytics, RemoteConfig, Crash,
        Haptics, Share, Review, OpenUrl, StorePage, Cloud, NetworkTime
    }
}
wire_enum! {
    pub enum UnsupportedReason {
        NoHost, Platform, NotConfigured, RemoteDisabled, TestLab, NoPlayServices,
        BillingUnavailable, PaymentsNotAllowed, ConsentRequired, Policy, ProviderError
    }
}
wire_enum! {
    pub enum RejectReason { InvalidParameters, UnmappedBinding }
}
wire_enum! {
    /// The union of every `failed{reason}`; each kind admits a subset ([`outcome_legal`]).
    pub enum FailReason {
        NoFill, NotReady, ConsentRequired, Network, InvalidRequest, ShowFailed, Internal,
        Backlog, StoreUnavailable, ProductUnavailable, NotAllowed, PaymentDeclined, Ineligible,
        FormUnavailable, Throttled, CaptureFailed, Io, Busy, SignedOut, Timeout
    }
}
wire_enum! {
    pub enum AdFormat { Rewarded, Interstitial, AppOpen }
}
wire_enum! {
    /// `Device` < `Network`: only a network sample raises the trusted high-water mark.
    pub enum Trust { Device, Network }
}
wire_enum! {
    pub enum Regime { Gdpr, UsState, None, Unknown }
}
wire_enum! {
    pub enum ConsentState { Unknown, Required, NotRequired, Obtained }
}
wire_enum! {
    pub enum Personalized { Allowed, Denied, Unknown }
}
wire_enum! {
    pub enum AllowDeny { Allowed, Denied }
}
wire_enum! {
    pub enum AttStatus { NotDetermined, Restricted, Denied, Authorized, Unsupported }
}
wire_enum! {
    pub enum Rating {
        #[serde(rename = "G")] G,
        #[serde(rename = "PG")] Pg,
        #[serde(rename = "T")] T,
        #[serde(rename = "MA")] Ma
    }
}
wire_enum! {
    pub enum AgeTreatment { Unspecified, Child, Teen }
}
wire_enum! {
    pub enum NotifAuth { NotDetermined, Denied, Authorized, Provisional }
}
wire_enum! {
    pub enum Precision { Unknown, Estimated, PublisherProvided, Precise }
}
wire_enum! {
    pub enum EntState { Active, Grace, BillingRetry, Expired, Revoked }
}
wire_enum! {
    pub enum Ownership { Purchased, FamilyShared }
}
wire_enum! {
    pub enum ConfigSource { Network, Cache }
}
wire_enum! {
    pub enum TxEnvironment { Production, Sandbox, Xcode, Mock, Unknown }
}
wire_enum! {
    pub enum Verification { StoreVerified, ServerVerified, Unverified }
}
wire_enum! {
    pub enum Revocation { Refund, Prorated, FamilySharing }
}
wire_enum! {
    pub enum FinishStatus { Ok, UnknownTransaction }
}
wire_enum! {
    pub enum ShareTarget { Camera, UiRoot }
}
wire_enum! {
    pub enum HapticPattern {
        Selection, ImpactLight, ImpactMedium, ImpactHeavy, NotifySuccess, NotifyWarning,
        NotifyError
    }
}
wire_enum! {
    /// The closed receipt-code set.
    pub enum ReceiptCode {
        Oversize, Malformed, StaleSession, Orphan, IllegalOutcome, Duplicate, DeferredOrder,
        DeferredCapacity, UnknownPlacement, UnknownProduct, AlreadyGranted, Unverified,
        FloorRaised, LateReward, OwnerLeftScene, ConfigInvalid, RequestReferenceDropped,
        InstanceEvicted
    }
}
wire_enum! {
    /// Ledger transaction states.
    pub enum TxState { Granted, Finished, Revoked, Withheld, Unknown }
}

// ---------------------------------------------------------------- text rules

/// Wire text never contains control characters (U+0000..U+001F, U+007F, U+0080..U+009F),
/// so the worst JSON escape of a text byte is `"` or `\` (two bytes) and the worst per
/// character is a four-byte code point.
pub fn text_ok(text: &str, max_bytes: usize) -> bool {
    text.len() <= max_bytes && !text.chars().any(char::is_control)
}
pub fn text_ok_chars(text: &str, max_chars: usize) -> bool {
    !text.chars().any(char::is_control) && text.chars().take(max_chars + 1).count() <= max_chars
}
fn nonempty(text: &str, max_bytes: usize) -> bool {
    !text.is_empty() && text_ok(text, max_bytes)
}
/// `^[a-z][a-z0-9_]{0,max-1}$`.
pub fn key_ok(key: &str, max_len: usize) -> bool {
    let bytes = key.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= max_len
        && bytes[0].is_ascii_lowercase()
        && bytes
            .iter()
            .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_'))
}
/// A simulation transaction id: at most 128 bytes of `[A-Za-z0-9._:-]`.
pub fn id_ok(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
}
fn currency_ok(code: &str) -> bool {
    code.len() == 3 && code.bytes().all(|b| b.is_ascii_uppercase())
}
fn safe(value: u64) -> bool {
    value <= MAX_INT
}

type Check = Result<(), &'static str>;
fn ensure(condition: bool, message: &'static str) -> Check {
    if condition { Ok(()) } else { Err(message) }
}

// ----------------------------------------------------------- facts and data

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Empty {}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CapabilityInfo {
    pub available: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<UnsupportedReason>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Launch {
    pub cold: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_notification: Option<String>,
    pub previous_exit: PreviousExit,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adopted_cloud: Option<bool>,
}

/// `host.session` data. The envelope's `session` names the session; the install
/// `instance` is part of the data.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionInfo {
    pub instance: Uuid,
    pub platform: Platform,
    pub app_version: String,
    pub build: u64,
    pub os: String,
    pub device_class: DeviceClass,
    pub locale: String,
    pub test_mode: bool,
    pub capabilities: BTreeMap<Service, CapabilityInfo>,
    pub launch: Launch,
}
impl SessionInfo {
    fn validate(&self) -> Check {
        ensure(safe(self.build), "build exceeds 2^53-1")?;
        ensure(nonempty(&self.app_version, 32), "app_version")?;
        ensure(nonempty(&self.os, 32), "os")?;
        ensure(nonempty(&self.locale, 35), "locale")?;
        ensure(
            self.launch
                .from_notification
                .as_deref()
                .is_none_or(|key| nonempty(key, 48)),
            "launch.from_notification",
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostUpdate {
    pub required: bool,
    pub recommended: bool,
    pub min_build: u64,
    pub recommended_build: u64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostEnvironment {
    pub reduce_motion: bool,
    pub text_scale_percent: u16,
    pub low_power: bool,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClockSample {
    pub utc_ms: u64,
    pub utc_offset_min: i32,
    pub monotonic_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub boot: Option<Uuid>,
    pub trust: Trust,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LifecycleResumed {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_notification: Option<String>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdsPolicy {
    pub max_ad_content_rating: Rating,
    pub age_treatment: AgeTreatment,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConsentStatus {
    pub regime: Regime,
    pub consent: ConsentState,
    pub can_request_ads: bool,
    pub personalized_ads: Personalized,
    pub analytics: AllowDeny,
    pub crash: AllowDeny,
    pub privacy_options_required: bool,
    pub att: AttStatus,
    pub ads_policy: AdsPolicy,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NotificationsStatus {
    pub authorization: NotifAuth,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NotificationsOpened {
    pub key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_revision: Option<u64>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdsAvailability {
    pub format: AdFormat,
    pub placement: String,
    pub ready: bool,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdsRevenue {
    pub format: AdFormat,
    pub placement: String,
    pub value_micros: u64,
    pub currency: String,
    pub precision: Precision,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CatalogProduct {
    pub product: String,
    pub available: bool,
    pub display_price: String,
    pub currency: String,
    pub price_micros: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PurchasesCatalog {
    pub products: Vec<CatalogProduct>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EntitlementItem {
    pub product: String,
    pub state: EntState,
    pub original_transaction_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_utc_ms: Option<u64>,
    pub ownership: Ownership,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PurchasesEntitlements {
    pub complete: bool,
    pub basis_serial: u64,
    pub as_of_utc_ms: u64,
    pub items: Vec<EntitlementItem>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RemoteConfigSnapshot {
    pub revision: String,
    pub fetched_utc_ms: u64,
    pub source: ConfigSource,
    pub values: BTreeMap<String, Value>,
    pub experiments: BTreeMap<String, String>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CloudRemote {
    pub revision: String,
    pub saved_utc_ms: u64,
    pub progress_key: BigNum,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CloudStatus {
    pub available: bool,
    pub signed_in: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote: Option<CloudRemote>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdsReward {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request: Option<u64>,
    pub placement: String,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Transaction {
    pub id: String,
    pub original_id: String,
    pub product: Option<String>,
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
pub struct PurchasesTransaction {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request: Option<u64>,
    pub transaction: Transaction,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PurchasesFinished {
    pub transaction_id: String,
    pub status: FinishStatus,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PurchasesRevoked {
    pub transaction_id: String,
    pub revoked_utc_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revocation: Option<Revocation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revoked_percent_milli: Option<u32>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JournalFloor {
    pub instance: Uuid,
    pub seq: u64,
}

// ------------------------------------------------------ requests and outcomes

wire_enum! {
    /// Request kinds in contract order.
    pub enum RequestKind {
        AdsShow, PurchasesBuy, PurchasesRestore, PurchasesRefreshCatalog, ConsentGather,
        ConsentPrivacyOptions, TrackingAuthorize, NotificationsAuthorize, RemoteConfigFetch,
        ReviewRequest, ShareImage, PersistenceFlush, SystemOpenStorePage, CloudUpload,
        CloudDownload, CloudAdopt
    }
}
wire_enum! {
    /// Concurrency groups from the contract's concurrency column: at most one pending
    /// request per group.
    pub enum Concurrency {
        Ads, Purchase, Catalog, Consent, Tracking, Notifications, RemoteConfig, Review, Share,
        Persistence, StorePage, Cloud
    }
}
impl RequestKind {
    pub fn name(self) -> &'static str {
        match self {
            Self::AdsShow => "ads.show",
            Self::PurchasesBuy => "purchases.buy",
            Self::PurchasesRestore => "purchases.restore",
            Self::PurchasesRefreshCatalog => "purchases.refresh_catalog",
            Self::ConsentGather => "consent.gather",
            Self::ConsentPrivacyOptions => "consent.privacy_options",
            Self::TrackingAuthorize => "tracking.authorize",
            Self::NotificationsAuthorize => "notifications.authorize",
            Self::RemoteConfigFetch => "remote_config.fetch",
            Self::ReviewRequest => "review.request",
            Self::ShareImage => "share.image",
            Self::PersistenceFlush => "persistence.flush",
            Self::SystemOpenStorePage => "system.open_store_page",
            Self::CloudUpload => "cloud.upload",
            Self::CloudDownload => "cloud.download",
            Self::CloudAdopt => "cloud.adopt",
        }
    }
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|kind| kind.name() == name)
    }
    pub fn concurrency(self) -> Concurrency {
        match self {
            Self::AdsShow => Concurrency::Ads,
            Self::PurchasesBuy | Self::PurchasesRestore => Concurrency::Purchase,
            Self::PurchasesRefreshCatalog => Concurrency::Catalog,
            Self::ConsentGather | Self::ConsentPrivacyOptions => Concurrency::Consent,
            Self::TrackingAuthorize => Concurrency::Tracking,
            Self::NotificationsAuthorize => Concurrency::Notifications,
            Self::RemoteConfigFetch => Concurrency::RemoteConfig,
            Self::ReviewRequest => Concurrency::Review,
            Self::ShareImage => Concurrency::Share,
            Self::PersistenceFlush => Concurrency::Persistence,
            Self::SystemOpenStorePage => Concurrency::StorePage,
            Self::CloudUpload | Self::CloudDownload | Self::CloudAdopt => Concurrency::Cloud,
        }
    }
    /// The capability a session must report for this kind; `persistence.flush` is served
    /// by the host core and has none.
    pub fn service(self) -> Option<Service> {
        Some(match self {
            Self::AdsShow => Service::Ads,
            Self::PurchasesBuy | Self::PurchasesRestore | Self::PurchasesRefreshCatalog => {
                Service::Purchases
            }
            Self::ConsentGather | Self::ConsentPrivacyOptions => Service::Consent,
            Self::TrackingAuthorize => Service::Tracking,
            Self::NotificationsAuthorize => Service::Notifications,
            Self::RemoteConfigFetch => Service::RemoteConfig,
            Self::ReviewRequest => Service::Review,
            Self::ShareImage => Service::Share,
            Self::PersistenceFlush => return None,
            Self::SystemOpenStorePage => Service::StorePage,
            Self::CloudUpload | Self::CloudDownload | Self::CloudAdopt => Service::Cloud,
        })
    }
    /// Kinds that raise system UI (the descriptor's `modal_system_ui`).
    pub fn modal_system_ui(self) -> bool {
        matches!(
            self,
            Self::PurchasesBuy
                | Self::PurchasesRestore
                | Self::PurchasesRefreshCatalog
                | Self::TrackingAuthorize
                | Self::NotificationsAuthorize
                | Self::ConsentGather
                | Self::ConsentPrivacyOptions
                | Self::ReviewRequest
                | Self::ShareImage
                | Self::SystemOpenStorePage
        )
    }
}

/// A request and its parameters, as stored in the request table and sent to the host.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", deny_unknown_fields)]
pub enum PlatformRequest {
    #[serde(rename = "ads.show")]
    AdsShow { format: AdFormat, placement: String },
    #[serde(rename = "purchases.buy")]
    PurchasesBuy { product: String, quantity: u8 },
    #[serde(rename = "purchases.restore")]
    PurchasesRestore {},
    #[serde(rename = "purchases.refresh_catalog")]
    PurchasesRefreshCatalog {},
    #[serde(rename = "consent.gather")]
    ConsentGather {},
    #[serde(rename = "consent.privacy_options")]
    ConsentPrivacyOptions {},
    #[serde(rename = "tracking.authorize")]
    TrackingAuthorize {},
    #[serde(rename = "notifications.authorize")]
    NotificationsAuthorize { provisional: bool },
    #[serde(rename = "remote_config.fetch")]
    RemoteConfigFetch {},
    #[serde(rename = "review.request")]
    ReviewRequest {},
    #[serde(rename = "share.image")]
    ShareImage {
        target: ShareTarget,
        width_px: u32,
        height_px: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        url: Option<String>,
    },
    #[serde(rename = "persistence.flush")]
    PersistenceFlush { reason: String },
    #[serde(rename = "system.open_store_page")]
    SystemOpenStorePage {},
    #[serde(rename = "cloud.upload")]
    CloudUpload { local_slot_revision: String },
    #[serde(rename = "cloud.download")]
    CloudDownload {
        remote_revision: String,
        local_slot_revision: String,
    },
    #[serde(rename = "cloud.adopt")]
    CloudAdopt { preparation_hash: String },
}
impl PlatformRequest {
    pub fn kind(&self) -> RequestKind {
        match self {
            Self::AdsShow { .. } => RequestKind::AdsShow,
            Self::PurchasesBuy { .. } => RequestKind::PurchasesBuy,
            Self::PurchasesRestore {} => RequestKind::PurchasesRestore,
            Self::PurchasesRefreshCatalog {} => RequestKind::PurchasesRefreshCatalog,
            Self::ConsentGather {} => RequestKind::ConsentGather,
            Self::ConsentPrivacyOptions {} => RequestKind::ConsentPrivacyOptions,
            Self::TrackingAuthorize {} => RequestKind::TrackingAuthorize,
            Self::NotificationsAuthorize { .. } => RequestKind::NotificationsAuthorize,
            Self::RemoteConfigFetch {} => RequestKind::RemoteConfigFetch,
            Self::ReviewRequest {} => RequestKind::ReviewRequest,
            Self::ShareImage { .. } => RequestKind::ShareImage,
            Self::PersistenceFlush { .. } => RequestKind::PersistenceFlush,
            Self::SystemOpenStorePage {} => RequestKind::SystemOpenStorePage,
            Self::CloudUpload { .. } => RequestKind::CloudUpload,
            Self::CloudDownload { .. } => RequestKind::CloudDownload,
            Self::CloudAdopt { .. } => RequestKind::CloudAdopt,
        }
    }
    /// The wire-level text and range rules of a request's own parameters (the part that
    /// needs no manifest). Key membership is the per-service check.
    pub fn validate_shape(&self) -> Check {
        match self {
            Self::AdsShow { placement, .. } => ensure(key_ok(placement, 48), "placement"),
            Self::PurchasesBuy { product, quantity } => {
                ensure(key_ok(product, 48), "product")?;
                ensure((1..=10).contains(quantity), "quantity")
            }
            Self::ShareImage {
                width_px,
                height_px,
                text,
                url,
                ..
            } => {
                ensure((64..=2048).contains(width_px), "width_px")?;
                ensure((64..=2048).contains(height_px), "height_px")?;
                ensure(text.as_deref().is_none_or(|t| text_ok(t, 280)), "text")?;
                ensure(url.as_deref().is_none_or(|u| key_ok(u, 48)), "url")
            }
            Self::PersistenceFlush { reason } => ensure(text_ok(reason, 32), "reason"),
            Self::CloudUpload {
                local_slot_revision,
            } => ensure(nonempty(local_slot_revision, 64), "local_slot_revision"),
            Self::CloudDownload {
                remote_revision,
                local_slot_revision,
            } => {
                ensure(nonempty(remote_revision, 64), "remote_revision")?;
                ensure(nonempty(local_slot_revision, 64), "local_slot_revision")
            }
            Self::CloudAdopt { preparation_hash } => {
                ensure(nonempty(preparation_hash, 64), "preparation_hash")
            }
            _ => Ok(()),
        }
    }
}

/// A request's terminal outcome. `completed` and `committed` carry the fields of whichever
/// kind they answer; [`outcome_legal`] checks that exactly that kind's fields are present.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub enum Outcome {
    Closed {
        rewarded: bool,
    },
    Purchased {
        transaction_id: String,
    },
    Pending,
    Cancelled,
    AlreadyOwned,
    Conflict,
    Interrupted,
    Abandoned,
    Completed {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        restored: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        consent: Option<ConsentState>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        att: Option<AttStatus>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        authorization: Option<NotifAuth>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        changed: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        shared: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        preparation_hash: Option<String>,
    },
    Committed {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tick: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        remote_revision: Option<String>,
    },
    Failed {
        reason: FailReason,
    },
    Unsupported {
        reason: UnsupportedReason,
    },
    Rejected {
        reason: RejectReason,
    },
}
impl Outcome {
    /// `completed` with no fields.
    pub fn completed() -> Self {
        Self::Completed {
            restored: None,
            consent: None,
            att: None,
            authorization: None,
            changed: None,
            shared: None,
            preparation_hash: None,
        }
    }
    pub fn unsupported(reason: UnsupportedReason) -> Self {
        Self::Unsupported { reason }
    }
}

/// Failure reasons each kind admits besides the universal `timeout`.
pub fn failure_reasons(kind: RequestKind) -> &'static [FailReason] {
    use FailReason::*;
    match kind {
        RequestKind::AdsShow => &[
            NoFill,
            NotReady,
            ConsentRequired,
            Network,
            InvalidRequest,
            ShowFailed,
            Internal,
            Backlog,
        ],
        RequestKind::PurchasesBuy => &[
            Network,
            StoreUnavailable,
            ProductUnavailable,
            NotAllowed,
            PaymentDeclined,
            Ineligible,
            InvalidRequest,
            Internal,
            Backlog,
        ],
        RequestKind::PurchasesRestore | RequestKind::PurchasesRefreshCatalog => {
            &[Network, StoreUnavailable, Internal]
        }
        RequestKind::ConsentGather => &[Network, FormUnavailable, Internal],
        RequestKind::ConsentPrivacyOptions => &[FormUnavailable, Internal],
        RequestKind::TrackingAuthorize
        | RequestKind::NotificationsAuthorize
        | RequestKind::ReviewRequest => &[],
        RequestKind::RemoteConfigFetch => &[Network, Throttled, Internal],
        RequestKind::ShareImage => &[CaptureFailed, Internal],
        RequestKind::PersistenceFlush => &[Io, Busy],
        RequestKind::SystemOpenStorePage | RequestKind::CloudAdopt => &[Internal],
        RequestKind::CloudUpload | RequestKind::CloudDownload => &[Network, SignedOut, Internal],
    }
}

/// Whether `outcome` is a legal terminal outcome of `kind`: the kind's own set plus the
/// universal `unsupported{reason}`, `interrupted`, `rejected{reason}`, `abandoned` and
/// `failed{timeout}`.
pub fn outcome_legal(kind: RequestKind, outcome: &Outcome) -> bool {
    use Outcome as O;
    use RequestKind as K;
    match outcome {
        O::Unsupported { .. } | O::Interrupted | O::Rejected { .. } | O::Abandoned => true,
        O::Failed { reason } => {
            *reason == FailReason::Timeout || failure_reasons(kind).contains(reason)
        }
        O::Closed { .. } => kind == K::AdsShow,
        O::Purchased { transaction_id } => kind == K::PurchasesBuy && id_ok(transaction_id),
        O::Pending | O::AlreadyOwned => kind == K::PurchasesBuy,
        O::Cancelled => matches!(kind, K::PurchasesBuy | K::PurchasesRestore),
        O::Conflict => matches!(kind, K::CloudUpload | K::CloudDownload),
        O::Committed {
            tick,
            remote_revision,
        } => match kind {
            K::PersistenceFlush => tick.is_some_and(safe) && remote_revision.is_none(),
            K::CloudUpload => {
                tick.is_none() && remote_revision.as_deref().is_some_and(|r| nonempty(r, 64))
            }
            _ => false,
        },
        O::Completed {
            restored,
            consent,
            att,
            authorization,
            changed,
            shared,
            preparation_hash,
        } => {
            let fields = [
                restored.is_some(),
                consent.is_some(),
                att.is_some(),
                authorization.is_some(),
                changed.is_some(),
                shared.is_some(),
                preparation_hash.is_some(),
            ];
            let only = |index: usize| {
                fields
                    .iter()
                    .enumerate()
                    .all(|(i, present)| *present == (i == index))
            };
            match kind {
                K::PurchasesRestore => only(0),
                K::ConsentGather => only(1),
                K::TrackingAuthorize => only(2) && *att != Some(AttStatus::Unsupported),
                K::NotificationsAuthorize => only(3),
                K::RemoteConfigFetch => only(4),
                K::ShareImage => fields.iter().enumerate().all(|(i, p)| !*p || i == 5),
                K::CloudDownload => {
                    only(6) && preparation_hash.as_deref().is_some_and(|h| nonempty(h, 64))
                }
                K::PurchasesRefreshCatalog
                | K::ConsentPrivacyOptions
                | K::ReviewRequest
                | K::SystemOpenStorePage
                | K::CloudAdopt => fields.iter().all(|p| !*p),
                _ => false,
            }
        }
    }
}

// ---------------------------------------------------- effects and desired state

/// A fire-and-forget effect.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "effect", deny_unknown_fields)]
pub enum Effect {
    #[serde(rename = "haptics.play")]
    HapticsPlay { pattern: HapticPattern },
    #[serde(rename = "analytics.event")]
    AnalyticsEvent {
        name: String,
        params: BTreeMap<String, Value>,
    },
    #[serde(rename = "system.open_url")]
    SystemOpenUrl { url: String },
    /// The engine-reserved receipt event (`engine_platform_receipt{kind, code}`).
    #[serde(rename = "engine_platform_receipt")]
    PlatformReceipt { kind: String, code: ReceiptCode },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Fire {
    At {
        utc_ms: u64,
    },
    Local {
        local_day: i64,
        hour: u8,
        minute: u8,
    },
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanEntry {
    pub key: String,
    pub fire: Fire,
    pub window_min: u16,
    pub channel: String,
    pub title: String,
    pub body: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread: Option<String>,
}
impl PlanEntry {
    /// Shape bounds: key and channel patterns, `window_min` 0..=240, hour and minute
    /// ranges and text byte limits.
    pub fn validate_shape(&self) -> Check {
        ensure(key_ok(&self.key, 48), "plan key")?;
        ensure(key_ok(&self.channel, 48), "plan channel")?;
        ensure(self.window_min <= 240, "window_min")?;
        ensure(text_ok(&self.title, 128), "plan title")?;
        ensure(text_ok(&self.body, 384), "plan body")?;
        ensure(
            self.thread.as_deref().is_none_or(|t| text_ok(t, 64)),
            "plan thread",
        )?;
        match self.fire {
            Fire::At { utc_ms } => ensure(safe(utc_ms), "fire.utc_ms"),
            Fire::Local {
                local_day,
                hour,
                minute,
            } => {
                ensure(local_day.unsigned_abs() <= MAX_INT, "fire.local_day")?;
                ensure(hour <= 23 && minute <= 59, "fire time")
            }
        }
    }
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdsRequestConfiguration {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_ad_content_rating: Option<Rating>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub age_treatment: Option<AgeTreatment>,
}

// ------------------------------------------------------------------ envelope

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Envelope {
    pub v: u8,
    pub session: Uuid,
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seq: Option<u64>,
    pub data: Value,
}

wire_enum! {
    /// Host to simulation kinds.
    pub enum HostKind {
        HostSession, HostReady, HostUpdate, HostEnvironment, ClockSample, LifecycleResumed,
        ConsentStatus, NotificationsStatus, NotificationsOpened, AdsAvailability, AdsRevenue,
        PurchasesCatalog, PurchasesEntitlements, RemoteConfigSnapshot, CloudStatus, AdsReward,
        PurchasesTransaction, PurchasesFinished, PurchasesRevoked, JournalFloor, RequestResult
    }
}
impl HostKind {
    pub fn name(self) -> &'static str {
        match self {
            Self::HostSession => "host.session",
            Self::HostReady => "host.ready",
            Self::HostUpdate => "host.update",
            Self::HostEnvironment => "host.environment",
            Self::ClockSample => "clock.sample",
            Self::LifecycleResumed => "lifecycle.resumed",
            Self::ConsentStatus => "consent.status",
            Self::NotificationsStatus => "notifications.status",
            Self::NotificationsOpened => "notifications.opened",
            Self::AdsAvailability => "ads.availability",
            Self::AdsRevenue => "ads.revenue",
            Self::PurchasesCatalog => "purchases.catalog",
            Self::PurchasesEntitlements => "purchases.entitlements",
            Self::RemoteConfigSnapshot => "remote_config.snapshot",
            Self::CloudStatus => "cloud.status",
            Self::AdsReward => "ads.reward",
            Self::PurchasesTransaction => "purchases.transaction",
            Self::PurchasesFinished => "purchases.finished",
            Self::PurchasesRevoked => "purchases.revoked",
            Self::JournalFloor => "journal.floor",
            Self::RequestResult => "request.result",
        }
    }
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|kind| kind.name() == name)
    }
    /// Granting kinds carry `instance` and `seq` in the envelope and are not session-fenced.
    pub fn granting(self) -> bool {
        matches!(self, Self::AdsReward | Self::PurchasesTransaction)
    }
    /// Idempotent kinds are session-independent and carry no envelope instance or seq.
    pub fn idempotent(self) -> bool {
        matches!(
            self,
            Self::PurchasesFinished | Self::PurchasesRevoked | Self::JournalFloor
        )
    }
    /// Kinds whose envelope `session` must be the current session (everything except
    /// `host.session` itself, the granting kinds and the idempotent kinds).
    pub fn session_bound(self) -> bool {
        !(self == Self::HostSession || self.granting() || self.idempotent())
    }
}

/// Kind names the contract reserves for later; they decode as `malformed`.
pub const RESERVED_KINDS: &[&str] = &[
    "host.deeplink",
    "achievements.unlock",
    "achievements.progress",
    "purchases.promoted_intent",
    "purchases.redeem_offer_code",
];

/// Every host to simulation message.
#[derive(Clone, Debug, PartialEq)]
pub enum HostMessage {
    Session(SessionInfo),
    Ready(Empty),
    Update(HostUpdate),
    Environment(HostEnvironment),
    ClockSample(ClockSample),
    Resumed(LifecycleResumed),
    ConsentStatus(ConsentStatus),
    NotificationsStatus(NotificationsStatus),
    NotificationsOpened(NotificationsOpened),
    AdsAvailability(AdsAvailability),
    AdsRevenue(AdsRevenue),
    PurchasesCatalog(PurchasesCatalog),
    PurchasesEntitlements(PurchasesEntitlements),
    RemoteConfigSnapshot(RemoteConfigSnapshot),
    CloudStatus(CloudStatus),
    AdsReward(AdsReward),
    PurchasesTransaction(PurchasesTransaction),
    PurchasesFinished(PurchasesFinished),
    PurchasesRevoked(PurchasesRevoked),
    JournalFloor(JournalFloor),
    RequestResult { request: u64, outcome: Outcome },
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ResultData {
    request: u64,
    outcome: Outcome,
}

impl HostMessage {
    pub fn kind(&self) -> HostKind {
        match self {
            Self::Session(_) => HostKind::HostSession,
            Self::Ready(_) => HostKind::HostReady,
            Self::Update(_) => HostKind::HostUpdate,
            Self::Environment(_) => HostKind::HostEnvironment,
            Self::ClockSample(_) => HostKind::ClockSample,
            Self::Resumed(_) => HostKind::LifecycleResumed,
            Self::ConsentStatus(_) => HostKind::ConsentStatus,
            Self::NotificationsStatus(_) => HostKind::NotificationsStatus,
            Self::NotificationsOpened(_) => HostKind::NotificationsOpened,
            Self::AdsAvailability(_) => HostKind::AdsAvailability,
            Self::AdsRevenue(_) => HostKind::AdsRevenue,
            Self::PurchasesCatalog(_) => HostKind::PurchasesCatalog,
            Self::PurchasesEntitlements(_) => HostKind::PurchasesEntitlements,
            Self::RemoteConfigSnapshot(_) => HostKind::RemoteConfigSnapshot,
            Self::CloudStatus(_) => HostKind::CloudStatus,
            Self::AdsReward(_) => HostKind::AdsReward,
            Self::PurchasesTransaction(_) => HostKind::PurchasesTransaction,
            Self::PurchasesFinished(_) => HostKind::PurchasesFinished,
            Self::PurchasesRevoked(_) => HostKind::PurchasesRevoked,
            Self::JournalFloor(_) => HostKind::JournalFloor,
            Self::RequestResult { .. } => HostKind::RequestResult,
        }
    }
    /// The `data` object of this message.
    pub fn data(&self) -> Value {
        fn to<T: Serialize>(value: &T) -> Value {
            serde_json::to_value(value).unwrap_or(Value::Null)
        }
        match self {
            Self::Session(d) => to(d),
            Self::Ready(d) => to(d),
            Self::Update(d) => to(d),
            Self::Environment(d) => to(d),
            Self::ClockSample(d) => to(d),
            Self::Resumed(d) => to(d),
            Self::ConsentStatus(d) => to(d),
            Self::NotificationsStatus(d) => to(d),
            Self::NotificationsOpened(d) => to(d),
            Self::AdsAvailability(d) => to(d),
            Self::AdsRevenue(d) => to(d),
            Self::PurchasesCatalog(d) => to(d),
            Self::PurchasesEntitlements(d) => to(d),
            Self::RemoteConfigSnapshot(d) => to(d),
            Self::CloudStatus(d) => to(d),
            Self::AdsReward(d) => to(d),
            Self::PurchasesTransaction(d) => to(d),
            Self::PurchasesFinished(d) => to(d),
            Self::PurchasesRevoked(d) => to(d),
            Self::JournalFloor(d) => to(d),
            Self::RequestResult { request, outcome } => {
                #[derive(Serialize)]
                struct ResultDataRef<'a> {
                    request: u64,
                    outcome: &'a Outcome,
                }
                to(&ResultDataRef {
                    request: *request,
                    outcome,
                })
            }
        }
    }
    /// The envelope for this message. `granting` is `(instance, seq)` and is attached only
    /// to granting kinds.
    pub fn to_envelope(&self, session: Uuid, granting: Option<(Uuid, u64)>) -> Envelope {
        let kind = self.kind();
        let (instance, seq) = match granting {
            Some((instance, seq)) if kind.granting() => (Some(instance), Some(seq)),
            _ => (None, None),
        };
        Envelope {
            v: PROTOCOL_VERSION,
            session,
            kind: kind.name().to_owned(),
            instance,
            seq,
            data: self.data(),
        }
    }
    /// The lane message a host appends: channel `engine.platform@1`, addressed to the nil
    /// entity.
    pub fn to_input_message(&self, session: Uuid, granting: Option<(Uuid, u64)>) -> InputMessage {
        let kind = self.kind();
        let (instance, seq) = match granting {
            Some((instance, seq)) if kind.granting() => (Some(instance), Some(seq)),
            _ => (None, None),
        };
        let mut map = serde_json::Map::with_capacity(
            4 + usize::from(instance.is_some()) + usize::from(seq.is_some()),
        );
        map.insert(
            "v".into(),
            Value::Number(u64::from(PROTOCOL_VERSION).into()),
        );
        map.insert("session".into(), Value::String(session.to_string()));
        map.insert("kind".into(), Value::String(kind.name().to_owned()));
        if let Some(instance) = instance {
            map.insert("instance".into(), Value::String(instance.to_string()));
        }
        if let Some(seq) = seq {
            map.insert("seq".into(), Value::Number(seq.into()));
        }
        map.insert("data".into(), self.data());
        InputMessage {
            channel: PLATFORM_CHANNEL.to_owned(),
            entity: HOST_ENTITY.to_owned(),
            payload: Value::Object(map),
        }
    }
}

/// A decoded, bound-checked message.
#[derive(Clone, Debug, PartialEq)]
pub struct Decoded {
    pub session: Uuid,
    pub instance: Option<Uuid>,
    pub seq: Option<u64>,
    pub message: HostMessage,
}
/// Why a message could not be decoded.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecodeFailure {
    pub code: ReceiptCode,
    pub detail: &'static str,
    /// The envelope's kind when it names a known host kind (for the receipt).
    pub kind: Option<HostKind>,
}
fn failure(code: ReceiptCode, detail: &'static str, kind: Option<HostKind>) -> DecodeFailure {
    DecodeFailure { code, detail, kind }
}

/// Counts bytes without allocating.
struct Counter(usize);
impl std::io::Write for Counter {
    fn write(&mut self, buffer: &[u8]) -> std::io::Result<usize> {
        self.0 += buffer.len();
        Ok(buffer.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

pub(crate) fn json_byte_len(value: &impl Serialize) -> Option<usize> {
    let mut counter = Counter(0);
    serde_json::to_writer(&mut counter, value).ok()?;
    Some(counter.0)
}

pub(crate) fn parse_canonical_uuid(s: &str) -> Option<Uuid> {
    let b = s.as_bytes();
    if b.len() != 36 {
        return None;
    }
    for (i, &ch) in b.iter().enumerate() {
        let hyphen = matches!(i, 8 | 13 | 18 | 23);
        if hyphen {
            if ch != b'-' {
                return None;
            }
        } else if !(ch.is_ascii_digit() || (b'a'..=b'f').contains(&ch)) {
            return None;
        }
    }
    Uuid::parse_str(s).ok()
}

/// Decode one lane message. Never panics: a size failure is `oversize`; every shape,
/// kind, bound or granting-field failure is `malformed`.
pub fn decode(message: &InputMessage) -> Result<Decoded, ReceiptCode> {
    decode_detailed(message).map_err(|failure| failure.code)
}

/// [`decode`] with the reason, for the receipt detail.
pub fn decode_detailed(message: &InputMessage) -> Result<Decoded, DecodeFailure> {
    if message.channel != PLATFORM_CHANNEL || message.entity != HOST_ENTITY {
        return Err(failure(ReceiptCode::Malformed, "wrong channel", None));
    }
    let Some(bytes) = json_byte_len(&message.payload) else {
        return Err(failure(ReceiptCode::Malformed, "unserializable", None));
    };
    if bytes > MAX_ENVELOPE_BYTES {
        return Err(failure(ReceiptCode::Oversize, "envelope over 16 KiB", None));
    }
    // Validate the outer envelope directly without cloning `data: Value` twice.
    // The wire is objects with absent optionals and canonical lowercase hyphenated UUIDs.
    let shape_err = || failure(ReceiptCode::Malformed, "envelope shape", None);
    let obj = message.payload.as_object().ok_or_else(shape_err)?;
    let v = obj
        .get("v")
        .and_then(Value::as_u64)
        .and_then(|n| u8::try_from(n).ok())
        .ok_or_else(shape_err)?;
    let session = obj
        .get("session")
        .and_then(Value::as_str)
        .and_then(parse_canonical_uuid)
        .ok_or_else(shape_err)?;
    let kind_str = obj
        .get("kind")
        .and_then(Value::as_str)
        .ok_or_else(shape_err)?;
    let data = obj.get("data").ok_or_else(shape_err)?;
    let instance = match obj.get("instance") {
        None => None,
        Some(val) => Some(
            val.as_str()
                .and_then(parse_canonical_uuid)
                .ok_or_else(shape_err)?,
        ),
    };
    let seq = match obj.get("seq") {
        None => None,
        Some(val) => Some(val.as_u64().ok_or_else(shape_err)?),
    };
    let expected_fields = 4 + usize::from(instance.is_some()) + usize::from(seq.is_some());
    if obj.len() != expected_fields {
        return Err(shape_err());
    }
    if v != PROTOCOL_VERSION {
        return Err(failure(ReceiptCode::Malformed, "unsupported version", None));
    }
    let Some(kind) = HostKind::from_name(kind_str) else {
        let detail = if RESERVED_KINDS.contains(&kind_str) {
            "reserved kind"
        } else {
            "unknown kind"
        };
        return Err(failure(ReceiptCode::Malformed, detail, None));
    };
    let bad = |detail| failure(ReceiptCode::Malformed, detail, Some(kind));
    if kind.granting() {
        let (Some(_), Some(seq)) = (instance, seq) else {
            return Err(bad("granting kinds need instance and seq"));
        };
        if !(1..=MAX_INT).contains(&seq) {
            return Err(bad("seq out of range"));
        }
    } else if instance.is_some() || seq.is_some() {
        return Err(bad("instance and seq only on granting kinds"));
    }
    let message = decode_data(kind, data).map_err(bad)?;
    if message.data() != *data {
        return Err(bad("data shape"));
    }
    Ok(Decoded {
        session,
        instance,
        seq,
        message,
    })
}

fn parse<T: serde::de::DeserializeOwned>(data: &Value) -> Result<T, &'static str> {
    T::deserialize(data).map_err(|_| "data shape")
}

fn decode_data(kind: HostKind, data: &Value) -> Result<HostMessage, &'static str> {
    Ok(match kind {
        HostKind::HostSession => {
            let d: SessionInfo = parse(data)?;
            d.validate()?;
            HostMessage::Session(d)
        }
        HostKind::HostReady => HostMessage::Ready(parse(data)?),
        HostKind::HostUpdate => {
            let d: HostUpdate = parse(data)?;
            ensure(safe(d.min_build) && safe(d.recommended_build), "build")?;
            HostMessage::Update(d)
        }
        HostKind::HostEnvironment => {
            let d: HostEnvironment = parse(data)?;
            ensure(
                (50..=400).contains(&d.text_scale_percent),
                "text_scale_percent",
            )?;
            HostMessage::Environment(d)
        }
        HostKind::ClockSample => {
            let d: ClockSample = parse(data)?;
            ensure(safe(d.utc_ms) && safe(d.monotonic_ms), "clock value")?;
            ensure((-840..=840).contains(&d.utc_offset_min), "utc_offset_min")?;
            HostMessage::ClockSample(d)
        }
        HostKind::LifecycleResumed => {
            let d: LifecycleResumed = parse(data)?;
            ensure(
                d.from_notification
                    .as_deref()
                    .is_none_or(|key| nonempty(key, 48)),
                "from_notification",
            )?;
            HostMessage::Resumed(d)
        }
        HostKind::ConsentStatus => HostMessage::ConsentStatus(parse(data)?),
        HostKind::NotificationsStatus => HostMessage::NotificationsStatus(parse(data)?),
        HostKind::NotificationsOpened => {
            let d: NotificationsOpened = parse(data)?;
            ensure(key_ok(&d.key, 48), "key")?;
            ensure(d.plan_revision.is_none_or(safe), "plan_revision")?;
            HostMessage::NotificationsOpened(d)
        }
        HostKind::AdsAvailability => {
            let d: AdsAvailability = parse(data)?;
            ensure(key_ok(&d.placement, 48), "placement")?;
            HostMessage::AdsAvailability(d)
        }
        HostKind::AdsRevenue => {
            let d: AdsRevenue = parse(data)?;
            ensure(key_ok(&d.placement, 48), "placement")?;
            ensure(safe(d.value_micros), "value_micros")?;
            ensure(currency_ok(&d.currency), "currency")?;
            HostMessage::AdsRevenue(d)
        }
        HostKind::PurchasesCatalog => {
            let d: PurchasesCatalog = parse(data)?;
            ensure(d.products.len() <= 64, "catalog products")?;
            for product in &d.products {
                ensure(key_ok(&product.product, 48), "product")?;
                ensure(text_ok(&product.display_price, 32), "display_price")?;
                ensure(currency_ok(&product.currency), "currency")?;
                ensure(safe(product.price_micros), "price_micros")?;
                ensure(
                    product.title.as_deref().is_none_or(|t| text_ok(t, 96)),
                    "title",
                )?;
            }
            HostMessage::PurchasesCatalog(d)
        }
        HostKind::PurchasesEntitlements => {
            let d: PurchasesEntitlements = parse(data)?;
            ensure(d.items.len() <= 64, "entitlement items")?;
            ensure(
                safe(d.basis_serial) && safe(d.as_of_utc_ms),
                "snapshot value",
            )?;
            for item in &d.items {
                ensure(key_ok(&item.product, 48), "product")?;
                ensure(
                    id_ok(&item.original_transaction_id),
                    "original_transaction_id",
                )?;
                ensure(item.expires_utc_ms.is_none_or(safe), "expires_utc_ms")?;
            }
            HostMessage::PurchasesEntitlements(d)
        }
        HostKind::RemoteConfigSnapshot => {
            let d: RemoteConfigSnapshot = parse(data)?;
            ensure(text_ok(&d.revision, 64), "revision")?;
            ensure(safe(d.fetched_utc_ms), "fetched_utc_ms")?;
            ensure(d.values.len() <= 128, "config values")?;
            ensure(d.experiments.len() <= 16, "experiments")?;
            ensure(d.values.keys().all(|key| key_ok(key, 48)), "config key")?;
            ensure(
                d.experiments
                    .iter()
                    .all(|(key, variant)| key_ok(key, 48) && text_ok(variant, 48)),
                "experiment",
            )?;
            HostMessage::RemoteConfigSnapshot(d)
        }
        HostKind::CloudStatus => {
            let d: CloudStatus = parse(data)?;
            if let Some(remote) = &d.remote {
                ensure(nonempty(&remote.revision, 64), "revision")?;
                ensure(safe(remote.saved_utc_ms), "saved_utc_ms")?;
            }
            HostMessage::CloudStatus(d)
        }
        HostKind::AdsReward => {
            let d: AdsReward = parse(data)?;
            ensure(key_ok(&d.placement, 48), "placement")?;
            ensure(d.request.is_none_or(safe), "request")?;
            HostMessage::AdsReward(d)
        }
        HostKind::PurchasesTransaction => {
            let d: PurchasesTransaction = parse(data)?;
            let t = &d.transaction;
            ensure(d.request.is_none_or(safe), "request")?;
            ensure(id_ok(&t.id) && id_ok(&t.original_id), "transaction id")?;
            ensure(
                t.product.as_deref().is_none_or(|key| key_ok(key, 48)),
                "product",
            )?;
            ensure(nonempty(&t.store_product, 128), "store_product")?;
            ensure((1..=10).contains(&t.quantity), "quantity")?;
            ensure(safe(t.purchased_utc_ms), "purchased_utc_ms")?;
            ensure(t.revoked_utc_ms.is_none_or(safe), "revoked_utc_ms")?;
            ensure(
                t.revoked_percent_milli.is_none_or(|p| p <= 100_000),
                "revoked_percent_milli",
            )?;
            HostMessage::PurchasesTransaction(d)
        }
        HostKind::PurchasesFinished => {
            let d: PurchasesFinished = parse(data)?;
            ensure(id_ok(&d.transaction_id), "transaction_id")?;
            HostMessage::PurchasesFinished(d)
        }
        HostKind::PurchasesRevoked => {
            let d: PurchasesRevoked = parse(data)?;
            ensure(id_ok(&d.transaction_id), "transaction_id")?;
            ensure(safe(d.revoked_utc_ms), "revoked_utc_ms")?;
            ensure(
                d.revoked_percent_milli.is_none_or(|p| p <= 100_000),
                "revoked_percent_milli",
            )?;
            HostMessage::PurchasesRevoked(d)
        }
        HostKind::JournalFloor => {
            let d: JournalFloor = parse(data)?;
            ensure(safe(d.seq), "seq")?;
            HostMessage::JournalFloor(d)
        }
        HostKind::RequestResult => {
            let d: ResultData = parse(data)?;
            ensure(safe(d.request), "request")?;
            HostMessage::RequestResult {
                request: d.request,
                outcome: d.outcome,
            }
        }
    })
}
