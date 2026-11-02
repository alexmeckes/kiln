//! Platform state: the session resource `engine.platform@1`, its scene-scoped companion
//! `engine.platform_owners@1`, every sub-structure of the contract's state section, the
//! typed validators and the world validator.
//!
//! Entity references stay scene-local: request owners (and the `share.image` camera or UI
//! root, which is the request's owner entity) live only in [`PlatformOwners`].
//!
//! The per-tick validators never serialize and never scan text; they check counts,
//! orderings, serial rules and string lengths. Wire text rules are enforced when a
//! message is decoded or a request is made. Manifest key membership of transient state and
//! of the remote-config snapshots runs in [`validate_world`] as sorted merges.
use crate::clock::{Elapsed, WallStamp};
use crate::contract::PlatformContract;
use crate::manifest::{PlatformManifest, ProductKind};
use crate::services;
use crate::wire::{
    AdFormat, AdsRequestConfiguration, AdsRevenue, ClockSample, CloudStatus, ConsentStatus, Effect,
    EntState, HostEnvironment, HostUpdate, MAX_INT, NotifAuth, Outcome, Ownership, PlanEntry,
    PlatformRequest, PurchasesCatalog, ReceiptCode, RemoteConfigSnapshot, RequestKind, Revocation,
    SessionInfo, TxState,
};
use engine_core::{EngineWorld, deferred_commands::EntityLifetime};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

pub const MAX_REQUESTS: usize = 32;
pub const MAX_EFFECTS: usize = 128;
pub const MAX_EFFECTS_PER_BOUNDARY: u32 = 32;
pub const MAX_INBOX: usize = 64;
pub const MAX_FINISH_QUEUE: usize = 64;
pub const MAX_LEDGER: usize = 256;
pub const MAX_MARKS: usize = 8;
pub const MAX_ENTITLEMENTS: usize = 64;
pub const MAX_CATALOG: usize = 64;
pub const MAX_PLAN: usize = 16;
pub const MAX_USER_PROPERTIES: usize = 16;
pub const MAX_RECEIPTS: usize = 32;
pub const MAX_RECEIPT_DETAIL: usize = 128;
pub const MAX_RECEIPT_KIND: usize = 48;
pub const MAX_RECEIPT_EVENTS: usize = 16;
pub const MAX_CONFIG_VALUES: usize = 128;
pub const MAX_EXPERIMENTS: usize = 16;
/// Placements (at most 32) times formats (3): availability is keyed by both.
pub const MAX_AVAILABILITY: usize = 96;

/// The closed set of game-facing API errors.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlatformError {
    UnknownKey,
    InvalidParameters,
    /// The kind's concurrency group already has a pending request.
    Concurrency,
    /// 32 request records exist (finished records stay until taken).
    TableFull,
    /// `ads.show` and `purchases.buy` are refused below two free inbox slots.
    InboxFull,
    /// 32 effects were appended at this boundary already.
    EffectBudget,
    SchemaViolation,
    InvalidPlan,
}
impl std::fmt::Display for PlatformError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for PlatformError {}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RequestId(pub u64);

/// The session the host reported.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostSession {
    pub session: Uuid,
    pub info: SessionInfo,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
pub enum RequestState {
    Pending,
    Done { outcome: Outcome },
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RequestRecord {
    pub id: u64,
    pub session: Uuid,
    pub request: PlatformRequest,
    /// Whether an owner entry in [`PlatformOwners`] governs this record's lifetime.
    pub owned: bool,
    pub issued_tick: u64,
    pub issued_boundary: u64,
    pub state: RequestState,
}
impl RequestRecord {
    pub fn kind(&self) -> RequestKind {
        self.request.kind()
    }
    pub fn pending(&self) -> bool {
        self.state == RequestState::Pending
    }
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Requests {
    pub serial: u64,
    pub records: BTreeMap<u64, RequestRecord>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EffectEntry {
    pub serial: u64,
    pub tick: u64,
    pub effect: Effect,
}
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EffectLog {
    pub serial: u64,
    /// Effects appended at the current boundary (reset at step 1).
    pub appended: u32,
    /// The newest 128, oldest first.
    pub entries: Vec<EffectEntry>,
}
impl EffectLog {
    /// Hosts baseline their cursor after load or restore; historical effects never replay.
    pub fn cursor_lost(&self, cursor: u64) -> bool {
        cursor > self.serial
            || self
                .entries
                .first()
                .is_some_and(|entry| cursor.saturating_add(1) < entry.serial)
    }
    /// Entries with a serial above `cursor`.
    pub fn after(&self, cursor: u64) -> &[EffectEntry] {
        let start = self.entries.partition_point(|entry| entry.serial <= cursor);
        &self.entries[start..]
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Desired {
    /// Bumps on every change of any desired value; an equal value never bumps it.
    pub revision: u64,
    pub plan: Vec<PlanEntry>,
    pub user_properties: BTreeMap<String, String>,
    /// Sorted, unique.
    pub ad_preload: Vec<AdFormat>,
    pub ads_request_configuration: AdsRequestConfiguration,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClockFacts {
    pub sample: Option<ClockSample>,
    pub at_tick: u64,
    pub at_boundary: u64,
    /// The durable `last_seen` (or the last extrapolated sample before a new session or
    /// resume): where time away is measured from.
    pub baseline: Option<WallStamp>,
    /// A session or resume started and the next `clock.sample` computes `last_away`.
    pub away_pending: bool,
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OpenedNotification {
    pub key: String,
    pub plan_revision: Option<u64>,
    /// Counts `notifications.opened` facts so a game sees repeats of the same key.
    pub serial: u64,
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NotificationFacts {
    pub authorization: Option<NotifAuth>,
    pub opened: Option<OpenedNotification>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AvailabilityEntry {
    pub format: AdFormat,
    pub placement: String,
    pub ready: bool,
}
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RemoteConfigFacts {
    pub active: Option<RemoteConfigSnapshot>,
    pub staged: Option<RemoteConfigSnapshot>,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Lifecycle {
    pub sessions: u64,
    pub resumes: u64,
}
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Facts {
    pub clock: ClockFacts,
    /// Raised only by `trust: network` samples.
    pub trusted_high_water_utc_ms: u64,
    pub last_away: Option<Elapsed>,
    pub consent: Option<ConsentStatus>,
    pub notifications: NotificationFacts,
    pub environment: Option<HostEnvironment>,
    /// Sorted by `(format, placement)`.
    pub ads_availability: Vec<AvailabilityEntry>,
    pub ads_revenue: Option<AdsRevenue>,
    pub catalog: Option<PurchasesCatalog>,
    pub remote_config: RemoteConfigFacts,
    pub cloud: Option<CloudStatus>,
    pub update: Option<HostUpdate>,
    pub lifecycle: Lifecycle,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entitlement {
    pub state: EntState,
    /// Set while a purchase granted this entitlement and no snapshot has confirmed it.
    pub provisional_serial: Option<u64>,
    pub as_of_utc_ms: u64,
    pub original_transaction_id: String,
    pub expires_utc_ms: Option<u64>,
    pub ownership: Ownership,
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entitlements {
    pub items: BTreeMap<String, Entitlement>,
}

/// A grant the game honors exactly once.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "grant", rename_all = "snake_case", deny_unknown_fields)]
pub enum Grant {
    AdReward {
        placement: String,
        request: Option<u64>,
    },
    Purchase {
        product: String,
        product_kind: ProductKind,
        quantity: u8,
        transaction_id: String,
        request: Option<u64>,
    },
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum InboxItem {
    Grant(Grant),
    EntitlementChanged {
        product: String,
        state: EntState,
    },
    TransactionRevoked {
        transaction_id: String,
        revocation: Option<Revocation>,
        revoked_percent_milli: Option<u32>,
    },
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InboxEntry {
    pub serial: u64,
    pub item: InboxItem,
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Inbox {
    pub serial: u64,
    pub items: Vec<InboxEntry>,
}

/// The high-water mark of one install instance.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Mark {
    pub seq: u64,
    pub last_serial: u64,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TransactionRecord {
    pub product: Option<String>,
    pub kind: Option<ProductKind>,
    pub quantity: u8,
    pub granted_serial: u64,
    pub state: TxState,
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Ledger {
    /// Persisted, monotonic: +1 per admitted granting message.
    pub admission_serial: u64,
    /// Keyed by the canonical hyphenated instance UUID. At most 8, LRU by `last_serial`.
    pub hwm: BTreeMap<String, Mark>,
    /// Keyed by simulation transaction id. At most 256.
    pub transactions: BTreeMap<String, TransactionRecord>,
    /// Transaction ids awaiting a store finish, oldest first. At most 64.
    pub finish_queue: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Receipt {
    pub boundary: u64,
    pub kind: String,
    pub code: ReceiptCode,
    pub detail: String,
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Receipts {
    /// The newest 32, oldest first.
    pub ring: Vec<Receipt>,
    /// Codes already forwarded as `engine_platform_receipt` effects this session, for the
    /// rate limit (one per code, 16 per session). Cleared at `host.session`.
    pub emitted: Vec<ReceiptCode>,
}

/// The session resource `engine.platform@1`. It survives world travel; durable parts are
/// captured by PS-3's section, everything else is transient.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlatformState {
    /// Platform boundaries admitted (every step call). Transient.
    pub boundary: u64,
    pub session: Option<HostSession>,
    pub ready: bool,
    pub requests: Requests,
    pub effects: EffectLog,
    pub desired: Desired,
    pub facts: Facts,
    pub entitlements: Entitlements,
    pub inbox: Inbox,
    pub ledger: Ledger,
    pub receipts: Receipts,
}

/// The scene-scoped companion `engine.platform_owners@1`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlatformOwners {
    /// False in a fresh world. Admission sets it at the world's first boundary; until
    /// then an `owned` record may lack an owner entry (it came through world travel).
    pub synced: bool,
    /// Owner (and `share.image` reference) per request id.
    pub owners: BTreeMap<u64, EntityLifetime>,
}

// ------------------------------------------------------------------- context

/// Everything an admission or API operation needs: the two platform resources taken out of
/// the world for the duration of the call, the manifest, and read-only world access.
pub struct Ctx<'a> {
    pub state: &'a mut PlatformState,
    pub owners: &'a mut PlatformOwners,
    pub manifest: &'a PlatformManifest,
    pub world: &'a EngineWorld,
    /// The world tick the operation runs at.
    pub tick: u64,
    /// Instances whose granting admission deferred at this boundary: a deferred seq stops
    /// every later seq of the same instance (strict contiguous prefix). Not state.
    pub deferred: BTreeSet<Uuid>,
}

impl Ctx<'_> {
    /// Push a receipt into the ring (newest 32) and let `services::on_receipt` react.
    pub fn push_receipt(&mut self, kind: &str, code: ReceiptCode, detail: &str) {
        let receipt = Receipt {
            boundary: self.state.boundary,
            kind: truncate(kind, MAX_RECEIPT_KIND).to_owned(),
            code,
            detail: truncate(detail, MAX_RECEIPT_DETAIL).to_owned(),
        };
        let ring = &mut self.state.receipts.ring;
        ring.push(receipt.clone());
        if ring.len() > MAX_RECEIPTS {
            ring.remove(0);
        }
        services::on_receipt(self, &receipt);
    }

    /// Resolve a pending record with a terminal outcome. False when there is no pending
    /// record with this id.
    pub fn resolve(&mut self, id: u64, outcome: Outcome) -> bool {
        match self.state.requests.records.get_mut(&id) {
            Some(record) if record.pending() => {
                record.state = RequestState::Done { outcome };
                true
            }
            _ => false,
        }
    }

    /// Append an effect to the log (newest 128, at most 32 per boundary). The effect is
    /// not checked here; `api::emit` runs the per-service check first.
    pub fn append_effect(&mut self, effect: Effect) -> Result<u64, PlatformError> {
        let log = &mut self.state.effects;
        if log.appended >= MAX_EFFECTS_PER_BOUNDARY {
            return Err(PlatformError::EffectBudget);
        }
        log.appended += 1;
        log.serial += 1;
        let serial = log.serial;
        log.entries.push(EffectEntry {
            serial,
            tick: self.tick,
            effect,
        });
        if log.entries.len() > MAX_EFFECTS {
            log.entries.remove(0);
        }
        Ok(serial)
    }

    /// Whether `lifetime` names the entity's current incarnation in the running world.
    pub fn owner_live(&self, lifetime: &EntityLifetime) -> bool {
        self.world.entity_lifetime(&lifetime.entity_id).as_ref() == Some(lifetime)
    }

    /// Remove a record and its owner entry.
    pub fn drop_record(&mut self, id: u64) -> Option<RequestRecord> {
        self.owners.owners.remove(&id);
        self.state.requests.records.remove(&id)
    }
}

/// Truncate to at most `max` bytes at a character boundary.
pub fn truncate(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

// ---------------------------------------------------------------- validators

fn bound(what: &str, len: usize, max: usize) -> Result<(), String> {
    if len > max {
        Err(format!("{what}: {len} exceeds the bound of {max}"))
    } else {
        Ok(())
    }
}
fn safe(what: &str, value: u64) -> Result<(), String> {
    if value > MAX_INT {
        Err(format!("{what} exceeds 2^53-1"))
    } else {
        Ok(())
    }
}

impl PlatformState {
    /// The typed per-tick validator: counts, orderings, serial rules and string lengths.
    pub fn validate(&self) -> Result<(), String> {
        let requests = &self.requests;
        bound("requests", requests.records.len(), MAX_REQUESTS)?;
        safe("request serial", requests.serial)?;
        for (id, record) in &requests.records {
            if record.id != *id || *id == 0 || *id > requests.serial {
                return Err(format!("request {id}: id outside the serial rules"));
            }
            if record.issued_boundary > self.boundary {
                return Err(format!("request {id}: issued after the current boundary"));
            }
        }

        let effects = &self.effects;
        bound("effects", effects.entries.len(), MAX_EFFECTS)?;
        bound(
            "effects appended at one boundary",
            effects.appended as usize,
            MAX_EFFECTS_PER_BOUNDARY as usize,
        )?;
        safe("effect serial", effects.serial)?;
        let mut previous = 0;
        for entry in &effects.entries {
            if entry.serial <= previous || entry.serial > effects.serial {
                return Err("effect serials must increase and not pass the log serial".into());
            }
            previous = entry.serial;
            if let Effect::AnalyticsEvent { name, params } = &entry.effect {
                bound("effect analytics name", name.len(), 40)?;
                bound("effect analytics params", params.len(), 25)?;
            }
        }

        let desired = &self.desired;
        safe("desired revision", desired.revision)?;
        bound("notification plan", desired.plan.len(), MAX_PLAN)?;
        for entry in &desired.plan {
            bound("plan key", entry.key.len(), 48)?;
            bound("plan title", entry.title.len(), 128)?;
            bound("plan body", entry.body.len(), 384)?;
            bound("plan window", entry.window_min as usize, 240)?;
            if let Some(thread) = &entry.thread {
                bound("plan thread", thread.len(), 64)?;
            }
        }
        bound(
            "user properties",
            desired.user_properties.len(),
            MAX_USER_PROPERTIES,
        )?;
        for value in desired.user_properties.values() {
            bound("user property value", value.len(), 36)?;
        }
        if desired.ad_preload.len() > 3 || desired.ad_preload.windows(2).any(|w| w[0] >= w[1]) {
            return Err("ad_preload is a sorted set of formats".into());
        }

        let facts = &self.facts;
        safe("trusted high-water mark", facts.trusted_high_water_utc_ms)?;
        bound(
            "ads availability",
            facts.ads_availability.len(),
            MAX_AVAILABILITY,
        )?;
        if facts.ads_availability.windows(2).any(|w| {
            (w[0].format, w[0].placement.as_str()) >= (w[1].format, w[1].placement.as_str())
        }) {
            return Err("ads availability must be sorted by (format, placement)".into());
        }
        if let Some(catalog) = &facts.catalog {
            bound("catalog products", catalog.products.len(), MAX_CATALOG)?;
            for product in &catalog.products {
                bound("catalog display price", product.display_price.len(), 32)?;
                if let Some(title) = &product.title {
                    bound("catalog title", title.len(), 96)?;
                }
            }
        }
        for snapshot in [&facts.remote_config.active, &facts.remote_config.staged]
            .into_iter()
            .flatten()
        {
            bound("config values", snapshot.values.len(), MAX_CONFIG_VALUES)?;
            bound(
                "config experiments",
                snapshot.experiments.len(),
                MAX_EXPERIMENTS,
            )?;
            bound("config revision", snapshot.revision.len(), 64)?;
        }

        bound(
            "entitlements",
            self.entitlements.items.len(),
            MAX_ENTITLEMENTS,
        )?;
        for (key, item) in &self.entitlements.items {
            bound("entitlement product", key.len(), 48)?;
            bound(
                "entitlement transaction id",
                item.original_transaction_id.len(),
                128,
            )?;
            if item
                .provisional_serial
                .is_some_and(|serial| serial > self.ledger.admission_serial)
            {
                return Err("provisional serial passes the admission serial".into());
            }
        }

        let inbox = &self.inbox;
        bound("inbox", inbox.items.len(), MAX_INBOX)?;
        safe("inbox serial", inbox.serial)?;
        let mut previous = 0;
        for entry in &inbox.items {
            if entry.serial <= previous || entry.serial > inbox.serial {
                return Err("inbox serials must increase and not pass the inbox serial".into());
            }
            previous = entry.serial;
        }

        let ledger = &self.ledger;
        safe("admission serial", ledger.admission_serial)?;
        bound("instance marks", ledger.hwm.len(), MAX_MARKS)?;
        for (instance, mark) in &ledger.hwm {
            bound("instance key", instance.len(), 36)?;
            safe("mark seq", mark.seq)?;
            if mark.last_serial > ledger.admission_serial {
                return Err("mark serial passes the admission serial".into());
            }
        }
        bound("ledger", ledger.transactions.len(), MAX_LEDGER)?;
        for (id, record) in &ledger.transactions {
            bound("ledger transaction id", id.len(), 128)?;
            if record.granted_serial > ledger.admission_serial || record.quantity > 10 {
                return Err("ledger entry outside the serial and quantity rules".into());
            }
        }
        bound("finish queue", ledger.finish_queue.len(), MAX_FINISH_QUEUE)?;
        for id in &ledger.finish_queue {
            bound("finish queue id", id.len(), 128)?;
        }

        let receipts = &self.receipts;
        bound("receipts", receipts.ring.len(), MAX_RECEIPTS)?;
        let mut previous = 0;
        for receipt in &receipts.ring {
            bound("receipt detail", receipt.detail.len(), MAX_RECEIPT_DETAIL)?;
            bound("receipt kind", receipt.kind.len(), MAX_RECEIPT_KIND)?;
            if receipt.boundary < previous || receipt.boundary > self.boundary {
                return Err("receipt boundaries must not decrease or pass the boundary".into());
            }
            previous = receipt.boundary;
        }
        bound("receipt events", receipts.emitted.len(), MAX_RECEIPT_EVENTS)?;
        Ok(())
    }
}

impl PlatformOwners {
    pub fn validate(&self) -> Result<(), String> {
        bound("owners", self.owners.len(), MAX_REQUESTS)?;
        for lifetime in self.owners.values() {
            bound("owner entity id", lifetime.entity_id.len(), 36)?;
        }
        Ok(())
    }
}

/// Whether every key of a sorted sequence appears in a sorted slice (one merge walk).
fn all_declared<'a>(keys: impl Iterator<Item = &'a String>, declared: &[String]) -> bool {
    let mut index = 0;
    for key in keys {
        while index < declared.len() && declared[index] < *key {
            index += 1;
        }
        if index == declared.len() || declared[index] != *key {
            return false;
        }
    }
    true
}
fn declared_one(key: &str, declared: &[String]) -> bool {
    declared
        .binary_search_by(|candidate| candidate.as_str().cmp(key))
        .is_ok()
}

/// The world validator: what needs more than the state itself.
///
/// * every `owned` record has an owner entry, except while the companion is not `synced`
///   (world travel), and every owner entry has an owned record;
/// * transient references name declared manifest keys: request parameters, ads
///   availability placements, plan channels, user property names, and the keys and
///   experiments of both remote-config snapshots. Durable collections (entitlements,
///   inbox, ledger) are not checked here: a build that drops a product must still load
///   its players' saves, so PS-3's section seed reconciles them.
pub fn validate_world(world: &EngineWorld) -> Result<(), String> {
    let state = world
        .resource::<PlatformState>()
        .ok_or("engine.platform@1 is not registered")?;
    let owners = world
        .resource::<PlatformOwners>()
        .ok_or("engine.platform_owners@1 is not registered")?;
    let index = &world
        .extension::<PlatformContract>()
        .ok_or("engine.platform_services_contract@1 is not registered")?
        .index;

    let mut entries = owners.owners.keys().peekable();
    for (id, record) in &state.requests.records {
        if entries.next_if(|owner| **owner < *id).is_some() {
            return Err(format!("owner entry without a request record before {id}"));
        }
        let has_entry = entries.next_if(|owner| **owner == *id).is_some();
        if has_entry && !record.owned {
            return Err(format!("request {id}: owner entry on an unowned record"));
        }
        if record.owned && !has_entry && owners.synced {
            return Err(format!("request {id}: owned record without an owner entry"));
        }
        match &record.request {
            PlatformRequest::AdsShow { placement, .. } if record.pending() => {
                if !declared_one(placement, &index.placements) {
                    return Err(format!("request {id}: undeclared placement"));
                }
            }
            PlatformRequest::PurchasesBuy { product, .. } if record.pending() => {
                if !declared_one(product, &index.products) {
                    return Err(format!("request {id}: undeclared product"));
                }
            }
            PlatformRequest::ShareImage { url: Some(url), .. }
                if record.pending() && !declared_one(url, &index.urls) =>
            {
                return Err(format!("request {id}: undeclared url key"));
            }
            _ => {}
        }
    }
    if entries.next().is_some() {
        return Err("owner entry without a request record".into());
    }

    for entry in &state.facts.ads_availability {
        if !declared_one(&entry.placement, &index.placements) {
            return Err(format!(
                "ads availability names undeclared placement {}",
                entry.placement
            ));
        }
    }
    for snapshot in [
        &state.facts.remote_config.active,
        &state.facts.remote_config.staged,
    ]
    .into_iter()
    .flatten()
    {
        if !all_declared(snapshot.values.keys(), &index.config_keys) {
            return Err("remote config snapshot holds an undeclared key".into());
        }
        if !all_declared(snapshot.experiments.keys(), &index.experiments) {
            return Err("remote config snapshot holds an undeclared experiment".into());
        }
    }
    if !all_declared(state.desired.user_properties.keys(), &index.user_properties) {
        return Err("desired user properties hold an undeclared name".into());
    }
    for entry in &state.desired.plan {
        if !declared_one(&entry.channel, &index.channels) {
            return Err(format!(
                "plan entry {} names an undeclared channel",
                entry.key
            ));
        }
    }
    Ok(())
}
