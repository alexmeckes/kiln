//! The shared host driver (`PlatformHost`).
//!
//! One Rust implementation of the exactly-once host rules (D1) for every host: it reads
//! the world through `engine_platform::view`, queues the facts and journaled grants the
//! simulation must see, composes them into the input lane in the D9 order, talks to a
//! [`PlatformProvider`] and keeps the two-phase journal (J1-J12).
//!
//! # Call protocol
//!
//! A host calls, per frame: `before_step` (poll, journal, append), the engine step, then
//! `after_step` (dispatch new requests, effects and desired state once) or `step_failed`
//! when the step returned `Err`. `pump` is the first half of `before_step` and nothing
//! else; hosts call it in every lifecycle state, between sessions too. `committed` is
//! called only after a durable progress write, `take_journal_write` /
//! `journal_persisted` bracket every journal write.
//!
//! # Brief decisions
//!
//! * **Replay** polls nothing, appends nothing and never dispatches (I7): the recorded tape
//!   already carries every platform message, so adding any would break exact replay.
//! * **Messages.** Non-granting messages wait in an outbox. A message carried by a step
//!   counts as delivered once `PlatformView::boundary` has advanced past that step (J10);
//!   otherwise it is requeued in its original order. Granting messages are not queued:
//!   each `before_step` recomputes the journal entries above the world's mark (J2).
//! * **Lane order.** Independent outbox messages, then granting injections, then the
//!   outbox messages that depend on a grant (`closed{rewarded: true}` and `purchased`
//!   results wait for their entry's seq, so the grant always travels first, J7).
//! * **Lifecycle time.** A host reports lifecycle changes without a timestamp, so the
//!   interval since the previous driver call never counts as ACTIVE time when a
//!   non-ACTIVE state was reported in it (the watchdog errs towards waiting).
//! * **Provider messages the contract leaves open.** The launch consent gather is an
//!   internal `request` with an id from `INTERNAL_REQUEST_BASE`; ad load retries and the
//!   55-minute reload are repeated `reconcile` messages carrying `ads_preload`; a paid
//!   event forwarded to GameAnalytics is an `effect` with `effect: "ads.paid"` and serial 0.
pub mod budget;
pub mod journal;
pub mod provider;
pub mod timing;

mod dispatch;
mod events;

pub use events::{config_revision, transaction_id};

use crate::bindings::{AnalyticsProvider, Bindings, Channel, ConsentModeSetting, Profile};
use crate::consent::{self, ConsentInputs, ConsentMode};
use crate::port::{self, ConsentInfo};
use budget::{Lane, Offer};
use engine_core::{EngineWorld, InputMessage, InputState};
use engine_platform::PlatformView;
use engine_platform::durable::DurableView;
use engine_platform::wire::{
    AdFormat, AdsPolicy, AttStatus, CapabilityInfo, ClockSample, ConsentStatus, DeviceClass,
    HostEnvironment, HostMessage, HostUpdate, Launch, LifecycleResumed, NotificationsOpened,
    Platform, PreviousExit, Service, SessionInfo, UnsupportedReason,
};
use journal::{Body, Journal};
use provider::PlatformProvider;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use timing::AdSlot;
use uuid::Uuid;

pub use journal::{durable_view_of_progress, peek_live_ops};

/// Request ids the driver issues itself (the launch consent gather) start here, far above
/// any simulation request id (at most 2^53 - 1).
pub const INTERNAL_REQUEST_BASE: u64 = 1 << 60;
const MAX_LOG_LINES: usize = 128;
const MAX_REQUEST_LOG: usize = 256;
const MAX_SHOWS: usize = 128;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostMode {
    /// A real provider; the driver dispatches.
    Live,
    /// Replaying a tape: the driver polls nothing, appends nothing and never dispatches (I7).
    Replay,
    /// The mock provider around a scenario run; `host_ms` is derived from the tick.
    Mock,
}

#[derive(Clone, Debug)]
pub struct AppInfo {
    pub app_version: String,
    pub build: u64,
    pub os: String,
    pub device_class: DeviceClass,
    pub locale: String,
    pub test_mode: bool,
}

#[derive(Clone, Debug)]
pub struct HostConfig {
    pub mode: HostMode,
    pub platform: Platform,
    pub channel: Channel,
    pub profile: Profile,
    /// Platform messages per step, 1 to 8.
    pub budget_messages: u8,
    pub bindings: Bindings,
    pub app: AppInfo,
    /// A fresh instance is `uuid::Builder::from_random_bytes(entropy)`; the driver has no
    /// source of randomness of its own (session ids derive from it too).
    pub entropy: [u8; 16],
}

#[derive(Clone, Debug)]
pub struct LaunchInfo {
    pub cold: bool,
    pub from_notification: Option<String>,
    pub previous_exit: PreviousExit,
    pub adopted_cloud: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lifecycle {
    Active,
    Inactive,
    Obscured,
    Background,
}

/// A fact from the host core (clock, lifecycle, environment); never from an SDK module.
#[derive(Clone, Debug)]
pub enum HostFact {
    Clock(ClockSample),
    Resumed { from_notification: Option<String> },
    Environment(HostEnvironment),
    Lifecycle(Lifecycle),
}

/// A journal image to write atomically, then confirm with `journal_persisted(version)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JournalWrite {
    pub version: u64,
    pub bytes: Vec<u8>,
}

/// The engine live-ops values (J12).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct LiveOps {
    pub min_build: Option<u64>,
    pub recommended_build: Option<u64>,
    pub disabled: BTreeSet<Service>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoggedRequest {
    pub id: u64,
    pub kind: String,
    pub placement: Option<String>,
    pub unit_id: Option<String>,
    pub test_unit: bool,
    pub host_ms: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostError {
    Config(String),
    Slot(u8),
    DuplicateSlot(u8),
    NotAttached,
    Lane(String),
}
impl std::fmt::Display for HostError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            HostError::Config(why) => write!(f, "invalid host configuration: {why}"),
            HostError::Slot(slot) => write!(f, "progress slot {slot} is out of range 0..=3"),
            HostError::DuplicateSlot(slot) => write!(f, "progress slot {slot} is listed twice"),
            HostError::NotAttached => write!(f, "the host has no attached session"),
            HostError::Lane(why) => write!(f, "input lane: {why}"),
        }
    }
}
impl std::error::Error for HostError {}

// ------------------------------------------------------------------ internals

/// What a queued message is, for delivery bookkeeping.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Tag {
    Plain,
    Session,
    Floor(u64),
    Ready,
    /// A `request.result` that ends the ad show `id`.
    ShowResult(u64),
}

struct Queued {
    msg: HostMessage,
    session: Uuid,
    /// The seq of a journal entry that must travel in an earlier or the same step.
    after_seq: Option<u64>,
    /// The boundary before the step that carries it; `None` while queued.
    carried: Option<u64>,
    tag: Tag,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ShowPhase {
    Active,
    ResultQueued,
}
/// One dispatched `ads.show`, kept after its result, and across a re-attach, so a repeated
/// reward callback for the same show id is recognized and a late one is granted (J1, J7).
/// A show of a previous session is retired when this session dispatches its id again.
struct Show {
    placement: String,
    session: Uuid,
    on_screen: bool,
    reward_seq: Option<u64>,
    cleared_ms: Option<u64>,
    dismissed_ms: Option<u64>,
    phase: ShowPhase,
}

struct Dispatched {
    kind: engine_platform::wire::RequestKind,
    /// ACTIVE milliseconds since the last provider event for this request.
    active_ms: u64,
}

/// What the provider has been told, so a reconcile carries only what changed.
#[derive(Default)]
struct Sent {
    desired_revision: Option<u64>,
    plan: Option<Vec<engine_platform::wire::PlanEntry>>,
    user_properties: Option<BTreeMap<String, String>>,
    ad_preload: Option<Vec<AdFormat>>,
    policy: Option<AdsPolicy>,
    mode: Option<ConsentMode>,
    crash: Option<port::CrashCollection>,
    /// Analytics wiped the user properties when `analytics_storage` or `ad_storage` was
    /// last denied; the first grant sends them (and the consent types) again.
    properties_dirty: bool,
}

struct Resume {
    from: Lifecycle,
    /// BACKGROUND was entered since the last time the app was ACTIVE.
    was_background: bool,
    since_ms: u64,
}

pub struct PlatformHost {
    cfg: HostConfig,
    budget: u8,
    provider: Box<dyn PlatformProvider>,
    journal: Journal,
    /// J5: `restorable_slots` has run in this process (transient).
    slots_reported: bool,
    /// J5: `attach` has run in this process (transient).
    attached: bool,
    /// J5: this instance's mark in the world the driver last saw; `None` sets no bound.
    world_mark: Option<u64>,
    instance: Uuid,
    log: Vec<String>,
    request_log: Vec<LoggedRequest>,

    session: Option<Uuid>,
    sessions_started: u64,
    lifecycle: Lifecycle,
    skip_accrual: bool,
    background_since: Option<u64>,
    resume: Option<Resume>,
    last_ms: u64,
    last_step_ms: Option<u64>,
    work_hint: bool,
    faulted: bool,
    clock: Option<ClockSample>,
    env: Option<HostEnvironment>,
    caps_overlay: Option<provider::Capabilities>,

    outbox: Vec<Queued>,
    pending_floor: Option<u64>,
    /// Gap floors `before_step` offered to a step's lane across a seq the journal no longer
    /// holds, in this process; diagnostics only (a frame killed before persist or inject, or a
    /// failed step, counts a floor the world never admitted; the next process offers it again).
    gap_floors: u64,
    ready_queued: bool,
    /// The `host_ms` of the first driver call after the attach (the 10 s consent clock).
    attach_ms: Option<u64>,

    handled: BTreeSet<u64>,
    dispatched: BTreeMap<u64, Dispatched>,
    shows: BTreeMap<u64, Show>,
    effect_cursor: u64,
    refresh_serial: u64,
    refresh_basis: BTreeMap<u64, u64>,
    internal_serial: u64,
    /// The id of the launch consent gather this attach dispatched.
    gather_id: Option<u64>,

    seen_stores: BTreeSet<String>,
    refinish: BTreeSet<String>,
    refinished: BTreeSet<String>,
    /// Store revocations of ids the ledger holds, resent until it shows `Revoked`.
    revocations: BTreeMap<String, engine_platform::wire::PurchasesRevoked>,
    last_update: Option<HostUpdate>,

    consent_info: Option<ConsentInfo>,
    att: AttStatus,
    status: Option<ConsentStatus>,
    mode: ConsentMode,
    status_policy: Option<AdsPolicy>,
    status_dirty: bool,
    reported_status: Option<ConsentStatus>,
    consent_update_done: bool,
    launch_gather: LaunchGather,

    sent: Sent,
    force_reconcile: bool,
    availability: BTreeMap<String, bool>,
    ad_slots: BTreeMap<(AdFormat, String), AdSlot>,
    preload_resend: bool,
    pending_paid: Vec<port::AdsPaidEffect>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LaunchGather {
    NotNeeded,
    WaitingForUpdate,
    Due,
    Running,
    Done,
}

/// Append to the host log, dropping the oldest line past [`MAX_LOG_LINES`].
fn push_log(log: &mut Vec<String>, line: String) {
    if log.len() >= MAX_LOG_LINES {
        log.remove(0);
    }
    log.push(line);
}

impl PlatformHost {
    pub fn new(
        cfg: HostConfig,
        journal: Option<Vec<u8>>,
        provider: Box<dyn PlatformProvider>,
    ) -> Result<Self, HostError> {
        if cfg.budget_messages == 0
            || usize::from(cfg.budget_messages) > budget::MAX_PLATFORM_MESSAGES
        {
            return Err(HostError::Config(
                "budget_messages must be 1 to 8".to_owned(),
            ));
        }
        let mut journal = journal
            .as_deref()
            .and_then(Journal::load)
            .unwrap_or_else(|| {
                Journal::fresh(uuid::Builder::from_random_bytes(cfg.entropy).into_uuid())
            });
        let dropped_live_ops = journal::bound_live_ops(&mut journal.live_ops);
        if !dropped_live_ops.is_empty() {
            journal.mark_dirty();
        }
        let instance = journal.instance;
        let att = journal.att.unwrap_or(AttStatus::Unsupported);
        let mut host = Self {
            budget: cfg.budget_messages,
            cfg,
            provider,
            journal,
            slots_reported: false,
            attached: false,
            world_mark: None,
            instance,
            log: Vec::new(),
            request_log: Vec::new(),
            session: None,
            sessions_started: 0,
            lifecycle: Lifecycle::Active,
            skip_accrual: false,
            background_since: None,
            resume: None,
            last_ms: 0,
            last_step_ms: None,
            work_hint: false,
            faulted: false,
            clock: None,
            env: None,
            caps_overlay: None,
            outbox: Vec::new(),
            pending_floor: None,
            gap_floors: 0,
            ready_queued: false,
            attach_ms: None,
            handled: BTreeSet::new(),
            dispatched: BTreeMap::new(),
            shows: BTreeMap::new(),
            effect_cursor: 0,
            refresh_serial: 0,
            refresh_basis: BTreeMap::new(),
            internal_serial: 0,
            gather_id: None,
            seen_stores: BTreeSet::new(),
            refinish: BTreeSet::new(),
            refinished: BTreeSet::new(),
            revocations: BTreeMap::new(),
            last_update: None,
            consent_info: None,
            att,
            status: None,
            mode: ConsentMode::DENIED,
            status_policy: None,
            status_dirty: true,
            reported_status: None,
            consent_update_done: false,
            launch_gather: LaunchGather::NotNeeded,
            sent: Sent::default(),
            force_reconcile: false,
            availability: BTreeMap::new(),
            ad_slots: BTreeMap::new(),
            preload_resend: false,
            pending_paid: Vec::new(),
        };
        for key in dropped_live_ops {
            host.note(format!(
                "dropped the journal's live-ops {key}: above 2^53 - 1"
            ));
        }
        Ok(host)
    }

    pub fn live_ops(&self) -> &LiveOps {
        &self.journal.live_ops
    }
    pub fn instance(&self) -> Uuid {
        self.instance
    }
    /// The newest 256 dispatches, for lab reports (release builds keep it in memory only).
    pub fn request_log(&self) -> &[LoggedRequest] {
        &self.request_log
    }
    /// Host-side log lines (dropped events, synthesized dismissals, bound hits).
    pub fn host_log(&self) -> &[String] {
        &self.log
    }
    /// Gap floors offered in this process (diagnostics; see the field).
    pub fn gap_floors(&self) -> u64 {
        self.gap_floors
    }

    pub(crate) fn note(&mut self, line: String) {
        push_log(&mut self.log, line);
    }
    fn replay(&self) -> bool {
        self.cfg.mode == HostMode::Replay
    }
    fn view<'a>(&self, w: &'a EngineWorld) -> Result<PlatformView<'a>, HostError> {
        engine_platform::view(w)
            .ok_or_else(|| HostError::Config("the world has no platform plugin".to_owned()))
    }

    /// The lifecycle state as the driver sees it: an ad on screen is OBSCURED.
    fn effective_state(&self) -> Lifecycle {
        if self.lifecycle == Lifecycle::Active && self.shows.values().any(|show| show.on_screen) {
            Lifecycle::Obscured
        } else {
            self.lifecycle
        }
    }

    fn queue(&mut self, msg: HostMessage, after_seq: Option<u64>, tag: Tag) {
        let Some(session) = self.session else {
            return;
        };
        if self.replay() {
            // The tape already carries every platform message.
            return;
        }
        if after_seq.is_none() {
            self.work_hint = true;
        }
        self.outbox.push(Queued {
            msg,
            session,
            after_seq,
            carried: None,
            tag,
        });
    }
    pub(crate) fn queue_fact(&mut self, msg: HostMessage) {
        self.queue(msg, None, Tag::Plain);
    }

    /// An opened notification that arrives before `host.session` was delivered is delivered in
    /// the same step, directly after it (and after any other such tap), so the game counts the
    /// launch as opened by the notification.
    pub(crate) fn queue_opened(&mut self, opened: NotificationsOpened) {
        let message = HostMessage::NotificationsOpened(opened);
        let session_at = self
            .outbox
            .iter()
            .position(|q| matches!(q.tag, Tag::Session));
        let (Some(session_at), Some(session)) = (session_at, self.session) else {
            self.queue_fact(message);
            return;
        };
        let mut at = session_at + 1;
        while self
            .outbox
            .get(at)
            .is_some_and(|q| matches!(q.msg, HostMessage::NotificationsOpened(_)))
        {
            at += 1;
        }
        self.work_hint = true;
        self.outbox.insert(
            at,
            Queued {
                msg: message,
                session,
                after_seq: None,
                carried: None,
                tag: Tag::Plain,
            },
        );
    }

    // ------------------------------------------------------------ host core facts

    pub fn host_fact(&mut self, f: HostFact) {
        match f {
            HostFact::Clock(sample) => {
                self.clock = Some(sample);
                if self.session.is_some() {
                    self.queue_fact(HostMessage::ClockSample(sample));
                }
            }
            HostFact::Environment(environment) => {
                self.env = Some(environment);
                if self.session.is_some() {
                    self.queue_fact(HostMessage::Environment(environment));
                }
            }
            HostFact::Resumed { from_notification } => {
                if self.session.is_some() {
                    self.queue_fact(HostMessage::Resumed(LifecycleResumed { from_notification }));
                }
            }
            HostFact::Lifecycle(next) => {
                let previous = self.lifecycle;
                if next == previous {
                    return;
                }
                // The interval since the last driver call may hold time spent outside
                // ACTIVE, so it never counts towards the watchdog.
                self.skip_accrual = true;
                if next == Lifecycle::Active {
                    let was_background = self.background_since.is_some();
                    self.resume = Some(Resume {
                        from: previous,
                        was_background,
                        since_ms: self.background_since.take().unwrap_or(self.last_ms),
                    });
                } else {
                    // Every exit from the active state reconciles.
                    self.force_reconcile = true;
                    if next == Lifecycle::Background && self.background_since.is_none() {
                        self.background_since = Some(self.last_ms);
                    }
                }
                self.lifecycle = next;
            }
        }
    }

    // ----------------------------------------------------------------- attach

    /// Start a session on `w`: queue `host.session`, any `journal.floor` (J9), pending
    /// `purchases.finished` re-sends (J4), the initial facts, then `host.ready`; tell the
    /// provider; run this attach's store and consent refreshes. Granting re-injections
    /// follow `host.ready` (J2).
    pub fn attach(&mut self, w: &EngineWorld, launch: LaunchInfo) -> Result<(), HostError> {
        let view = self.view(w)?;
        self.world_mark = view.mark(&self.instance);
        self.attached = true;
        self.sessions_started += 1;
        let session = self.derive_session();
        self.session = Some(session);
        // A tap that no step has carried yet moves to the new session instead of being lost.
        let unseen_taps: Vec<NotificationsOpened> = self
            .outbox
            .drain(..)
            .filter_map(|q| match (q.msg, q.carried) {
                (HostMessage::NotificationsOpened(opened), None) => Some(opened),
                _ => None,
            })
            .collect();
        // Shows survive the attach: this process dispatched them, so a late reward is
        // still journaled once (J1, J7), without a `request` reference (cw17). Their
        // results belonged to the previous session and are never queued.
        self.dispatched.clear();
        self.handled.clear();
        self.seen_stores.clear();
        self.refinish.clear();
        self.refinished.clear();
        self.revocations.clear();
        self.refresh_basis.clear();
        self.pending_floor = None;
        self.ready_queued = false;
        self.sent = Sent::default();
        self.availability.clear();
        self.ad_slots.clear();
        self.last_update = None;
        self.reported_status = None;
        self.consent_update_done = false;
        self.status_dirty = true;
        self.preload_resend = false;
        self.faulted = false;
        self.effect_cursor = view.effect_serial();
        for entry in &mut self.journal.entries {
            entry.session = None;
            entry.request = None;
        }
        // The previous session's stored consent status applies until this attach's
        // update answers (the 10 s rule); ATT is re-read by the shell.
        self.consent_info = self.journal.consent.clone();
        self.att = self.initial_att();
        self.attach_ms = None;
        if self.replay() {
            return Ok(());
        }

        let capabilities = self.session_capabilities();
        let info = SessionInfo {
            instance: self.instance,
            platform: self.cfg.platform,
            app_version: self.cfg.app.app_version.clone(),
            build: self.cfg.app.build,
            os: self.cfg.app.os.clone(),
            device_class: self.cfg.app.device_class,
            locale: self.cfg.app.locale.clone(),
            test_mode: self.cfg.app.test_mode,
            capabilities: capabilities.clone(),
            launch: Launch {
                cold: launch.cold,
                from_notification: launch.from_notification.clone(),
                previous_exit: launch.previous_exit,
                adopted_cloud: launch.adopted_cloud.then_some(true),
            },
        };
        self.queue(HostMessage::Session(info), None, Tag::Session);

        // J5: compact (gated, bounded by this world) before J9 compares.
        self.compact_journal(false);
        // J9: floors from the world's mark, read before the session message is admitted.
        let low = self.journal.lowest_seq();
        let floor = match view.mark(&self.instance) {
            None => self.journal.next_seq - 1,
            Some(mark) if mark + 1 < low => low - 1,
            Some(_) => 0,
        };
        if floor >= 1 {
            self.pending_floor = Some(floor);
            self.queue(
                HostMessage::JournalFloor(engine_platform::wire::JournalFloor {
                    instance: self.instance,
                    seq: floor,
                }),
                None,
                Tag::Floor(floor),
            );
        }
        // J4: finished transactions the world's ledger has not confirmed.
        self.queue_finished_resends(w);
        if let Some(sample) = self.clock {
            self.queue_fact(HostMessage::ClockSample(sample));
        }
        if let Some(environment) = self.env {
            self.queue_fact(HostMessage::Environment(environment));
        }
        self.queue_host_update();

        self.launch_gather = if self.cfg.mode != HostMode::Replay
            && view.manifest().consent.gather_on_launch
            && self.service_enabled(&capabilities, Service::Consent)
        {
            LaunchGather::WaitingForUpdate
        } else {
            LaunchGather::NotNeeded
        };
        let consent_available = self.service_enabled(&capabilities, Service::Consent);
        if !consent_available {
            self.consent_update_done = true;
        }

        let begin = port::BeginSession {
            session,
            instance: self.instance,
            platform: self.cfg.platform,
            channel: self.cfg.channel,
            launch: Launch {
                cold: launch.cold,
                from_notification: launch.from_notification,
                previous_exit: launch.previous_exit,
                adopted_cloud: launch.adopted_cloud.then_some(true),
            },
            services: self.service_configs(&view, &capabilities),
        };
        self.provider.begin_session(&begin);
        self.refresh_status(&view);
        self.reconcile(&view, true);
        if consent_available {
            self.send_refresh(&view, port::RefreshWhat::ConsentInfo);
        }
        if self.service_enabled(&capabilities, Service::Purchases) {
            for what in [
                port::RefreshWhat::Entitlements,
                port::RefreshWhat::Unfinished,
                port::RefreshWhat::Catalog,
            ] {
                self.send_refresh(&view, what);
            }
        }
        if self.service_enabled(&capabilities, Service::RemoteConfig) && self.remote_config_stale()
        {
            self.send_refresh(&view, port::RefreshWhat::RemoteConfig);
        }
        self.finish_tick(self.last_ms);
        self.maybe_ready(&view);
        for opened in unseen_taps {
            self.queue_opened(opened);
        }
        self.update_hint(&view);
        Ok(())
    }

    /// A fresh session id from the entropy and the session count.
    fn derive_session(&self) -> Uuid {
        use sha2::{Digest, Sha256};
        let mut hasher = Sha256::new();
        hasher.update(b"engine.platform.session");
        hasher.update(self.cfg.entropy);
        hasher.update(self.sessions_started.to_be_bytes());
        let digest = hasher.finalize();
        let mut bytes = [0u8; 16];
        bytes.copy_from_slice(&digest[..16]);
        uuid::Builder::from_random_bytes(bytes).into_uuid()
    }

    fn initial_att(&self) -> AttStatus {
        if self.cfg.platform == Platform::Ios {
            self.journal.att.unwrap_or(AttStatus::NotDetermined)
        } else {
            AttStatus::Unsupported
        }
    }

    /// What a service reports at session start: the provider's answer, the live-ops kill
    /// switches and the bindings.
    fn session_capabilities(&mut self) -> BTreeMap<Service, CapabilityInfo> {
        let mut reported = self.provider.capabilities().services;
        if let Some(overlay) = &self.caps_overlay {
            reported.extend(overlay.services.clone());
        }
        let mut capabilities = BTreeMap::new();
        for service in Service::ALL {
            let info = if self.journal.live_ops.disabled.contains(service) {
                CapabilityInfo {
                    available: false,
                    reason: Some(UnsupportedReason::RemoteDisabled),
                }
            } else {
                let mut info = reported.get(service).copied().unwrap_or(CapabilityInfo {
                    available: false,
                    reason: Some(UnsupportedReason::Platform),
                });
                if info.available && !self.configured(*service) {
                    info = CapabilityInfo {
                        available: false,
                        reason: Some(UnsupportedReason::NotConfigured),
                    };
                }
                info
            };
            capabilities.insert(*service, info);
        }
        capabilities
    }

    /// Whether the bindings map what a service needs on this build.
    fn configured(&self, service: Service) -> bool {
        let bindings = &self.cfg.bindings;
        let (platform, profile, channel) = (self.cfg.platform, self.cfg.profile, self.cfg.channel);
        match service {
            Service::Ads => {
                // Placements are checked against the manifest by `engine doctor`; the
                // driver only needs one mapped unit to serve the service.
                bindings.placements.is_empty()
                    || bindings.placements.keys().any(|placement| {
                        bindings
                            .resolve_unit(placement, platform, profile, channel)
                            .is_some()
                    })
                    || platform == Platform::Mock
            }
            Service::Purchases => {
                bindings.products.is_empty()
                    || bindings
                        .products
                        .keys()
                        .any(|key| bindings.resolve_product(key, platform).is_some())
                    || platform == Platform::Mock
            }
            _ => true,
        }
    }

    fn service_enabled(
        &self,
        capabilities: &BTreeMap<Service, CapabilityInfo>,
        service: Service,
    ) -> bool {
        capabilities
            .get(&service)
            .is_some_and(|info| info.available)
    }

    /// Each module's bindings subset for this channel.
    fn service_configs(
        &self,
        view: &PlatformView<'_>,
        capabilities: &BTreeMap<Service, CapabilityInfo>,
    ) -> BTreeMap<Service, port::ServiceConfig> {
        use serde_json::json;
        let b = &self.cfg.bindings;
        let (platform, profile, channel) = (self.cfg.platform, self.cfg.profile, self.cfg.channel);
        let mut services = BTreeMap::new();
        for service in Service::ALL {
            let config = match service {
                Service::Ads => {
                    let units: BTreeMap<String, String> = b
                        .placements
                        .keys()
                        .filter_map(|placement| {
                            Some((
                                placement.clone(),
                                b.resolve_unit(placement, platform, profile, channel)?,
                            ))
                        })
                        .collect();
                    json!({
                        "units": units,
                        "test_device_ids": b.test_devices(channel),
                        "ads_policy": b.ads_policy.policy(),
                    })
                }
                Service::Purchases => {
                    let products: Vec<_> = b
                        .products
                        .iter()
                        .filter_map(|(key, binding)| {
                            Some(json!({
                                "product": key,
                                "store_product": b.resolve_product(key, platform)?,
                                "purchase_option_id": binding.purchase_option_id,
                            }))
                        })
                        .collect();
                    json!({"products": products, "play_license_key": b.play_license_key})
                }
                Service::Consent => json!({
                    "debug_geography": if profile == Profile::Dev || channel == Channel::Lab {
                        serde_json::to_value(b.consent.debug_geography).unwrap_or_default()
                    } else {
                        serde_json::Value::Null
                    },
                    "under_age": b.ads_policy.age_treatment == engine_platform::wire::AgeTreatment::Child,
                    "sheet_text": b.consent.sheet_text,
                    "sheet_regime": b.consent.sheet_regime,
                }),
                Service::Tracking => json!({
                    "usage": b.att.usage,
                    "markdown_usage": b.att.markdown_usage,
                }),
                Service::Notifications => {
                    // A channel without a display name is left out; the doctor rejects it.
                    let channels: BTreeMap<&str, serde_json::Value> = view
                        .manifest()
                        .notification_channels
                        .iter()
                        .filter_map(|channel| {
                            let name = b.notifications.channels.get(&channel.key)?;
                            Some((
                                channel.key.as_str(),
                                json!({"name": name, "importance": channel.importance}),
                            ))
                        })
                        .collect();
                    json!({"channels": channels})
                }
                Service::Analytics => json!({
                    "provider": b.analytics.provider,
                    "consent_mode": b.analytics.consent_mode,
                    "endpoint": b.analytics.endpoint,
                }),
                Service::RemoteConfig => json!({
                    "minimum_fetch_interval_s": b.minimum_fetch_interval_s(profile, channel),
                }),
                Service::Crash => json!({"consent": b.crash.consent}),
                Service::StorePage => json!({"app_store_id": b.app_store_id}),
                Service::NetworkTime => json!({"time_url": b.time_url}),
                Service::Share | Service::OpenUrl => json!({"urls": b.urls}),
                Service::Haptics | Service::Review | Service::Cloud => json!({}),
            };
            services.insert(
                *service,
                port::ServiceConfig {
                    enabled: self.service_enabled(capabilities, *service),
                    config,
                },
            );
        }
        services
    }

    fn remote_config_stale(&self) -> bool {
        let interval_ms = u64::from(
            self.cfg
                .bindings
                .minimum_fetch_interval_s(self.cfg.profile, self.cfg.channel),
        ) * 1000;
        match (self.journal.rc_fetched_utc_ms, self.clock) {
            (Some(fetched), Some(clock)) => clock.utc_ms.saturating_sub(fetched) >= interval_ms,
            _ => true,
        }
    }

    /// `host.update` from the live-ops values when they require or recommend an update.
    fn queue_host_update(&mut self) {
        let ops = &self.journal.live_ops;
        let build = self.cfg.app.build;
        let update = HostUpdate {
            required: ops.min_build.is_some_and(|min| build < min),
            recommended: ops.recommended_build.is_some_and(|rec| build < rec),
            min_build: ops.min_build.unwrap_or(0),
            recommended_build: ops.recommended_build.unwrap_or(0),
        };
        if (update.required || update.recommended) && self.last_update != Some(update) {
            self.last_update = Some(update);
            self.queue_fact(HostMessage::Update(update));
        }
    }

    // ------------------------------------------------------------ the lane

    /// Account time since the previous call and apply a pending resume.
    pub(crate) fn tick_time(&mut self, host_ms: u64) {
        if self.session.is_some() && self.attach_ms.is_none() {
            self.attach_ms = Some(host_ms);
        }
        let delta = host_ms.saturating_sub(self.last_ms);
        if self.skip_accrual {
            self.skip_accrual = false;
        } else if self.effective_state() == Lifecycle::Active && delta > 0 {
            for request in self.dispatched.values_mut() {
                request.active_ms += delta;
            }
        }
        self.last_ms = self.last_ms.max(host_ms);
    }

    /// Requeue what a failed step did not deliver, drop what it delivered (J10).
    fn settle_inflight(&mut self, boundary: u64) {
        if self.outbox.is_empty() {
            return;
        }
        let mut floor_delivered = false;
        let mut delivered_shows: Option<Vec<u64>> = None;
        self.outbox.retain_mut(|queued| match queued.carried {
            Some(carried) if boundary > carried => {
                match queued.tag {
                    Tag::Floor(_) => floor_delivered = true,
                    Tag::ShowResult(id) => {
                        delivered_shows.get_or_insert_with(Vec::new).push(id);
                    }
                    Tag::Plain | Tag::Session | Tag::Ready => {}
                }
                false
            }
            Some(_) => {
                queued.carried = None;
                true
            }
            None => true,
        });
        if floor_delivered {
            self.pending_floor = None;
        }
        if let Some(ids) = delivered_shows {
            for id in ids {
                if let Some(show) = self.shows.get_mut(&id) {
                    show.phase = ShowPhase::ResultQueued;
                }
            }
        }
    }

    /// Poll the provider, journal grants, order the facts for the next delivery and run
    /// the `host_ms` timers. Never touches an input lane, the world or the provider's
    /// outbound calls.
    fn poll_and_process(&mut self, view: &PlatformView<'_>, host_ms: u64) {
        self.tick_time(host_ms);
        self.settle_inflight(view.boundary());
        if self.replay() || self.session.is_none() {
            return;
        }
        let mut events = Vec::new();
        self.provider.poll(&mut events);
        for mut event in events {
            if let Err(error) = event.normalize() {
                self.note(format!("dropped {}: {error}", event.kind()));
                continue;
            }
            self.handle_event(view, event, host_ms);
        }
        self.drive_shows(host_ms);
        self.drive_watchdog();
        self.refresh_status(view);
        self.maybe_ready(view);
        self.update_hint(view);
    }

    /// Poll and journal with no step: a reward that arrives while no step runs
    /// is journaled and offered through `take_journal_write`, and nothing is appended to
    /// any input. Hosts call it in every lifecycle state, between sessions too.
    pub fn pump(&mut self, w: &EngineWorld, host_ms: u64) -> Result<(), HostError> {
        let view = self.view(w)?;
        self.world_mark = view.mark(&self.instance);
        self.poll_and_process(&view, host_ms);
        Ok(())
    }

    /// Append this step's platform batch after the actions and kernel messages already in
    /// `input` and before any UI adapter (D9).
    pub fn before_step(
        &mut self,
        w: &EngineWorld,
        input: &mut InputState,
        host_ms: u64,
    ) -> Result<(), HostError> {
        let view = self.view(w)?;
        self.world_mark = view.mark(&self.instance);
        self.faulted = false;
        self.poll_and_process(&view, host_ms);
        self.last_step_ms = Some(host_ms);
        if self.replay() || self.session.is_none() {
            return Ok(());
        }
        self.queue_finished_resends(w);
        let boundary = view.boundary();
        let mark = view.mark(&self.instance).unwrap_or(0);
        let mut lane = Lane::new(input, self.budget);
        let mut blocked = false;

        // Independent facts first, in queue order.
        let mut index = 0;
        while index < self.outbox.len() && !blocked {
            let queued = &self.outbox[index];
            if queued.after_seq.is_some() {
                index += 1;
                continue;
            }
            match lane.offer(queued.msg.to_input_message(queued.session, None)) {
                Offer::Taken => {
                    self.outbox[index].carried = Some(boundary);
                    index += 1;
                }
                Offer::Full => blocked = true,
                Offer::Never => {
                    let kind = self.outbox[index].msg.kind().name();
                    self.note(format!("dropped a {kind} message the lane can never carry"));
                    self.outbox.remove(index);
                }
            }
        }

        // J2: journal entries above the world's mark, in seq order.
        let mut injected_up_to = 0;
        if self.ready_queued && !blocked {
            let threshold = mark.max(self.pending_floor.unwrap_or(0));
            let mut free = view.inbox_free();
            let mut expected = threshold + 1;
            for i in self.journal.injectable(threshold) {
                let entry = &self.journal.entries[i];
                let Some(seq) = entry.seq else { continue };
                let cost = if entry.is_reward() { 1 } else { 2 };
                if free < cost {
                    break;
                }
                let session = self.session.unwrap_or_default();
                // EI-425 / J9: persisted entries form a seq prefix, so a seq skipped here is one
                // the journal no longer holds (a superseded redelivery, J11, or J5's cap eviction).
                // Floor across it only as the first entry of this step: an entry already offered
                // in this lane may still defer, and a floor would pass over it.
                if seq > expected {
                    if injected_up_to != 0 {
                        break;
                    }
                    let floor = engine_platform::wire::JournalFloor {
                        instance: self.instance,
                        seq: seq - 1,
                    };
                    let floor = HostMessage::JournalFloor(floor).to_input_message(session, None);
                    if lane.offer(floor) != Offer::Taken {
                        break;
                    }
                    self.gap_floors += 1;
                }
                let message = self.grant_message(entry, session);
                match lane.offer(message) {
                    Offer::Taken => {
                        free -= cost;
                        injected_up_to = seq;
                        expected = seq + 1;
                    }
                    Offer::Full | Offer::Never => break,
                }
            }
        }

        // Results that wait for a grant travel after it.
        if !blocked {
            let reached = mark.max(injected_up_to);
            let mut index = 0;
            while index < self.outbox.len() {
                let queued = &self.outbox[index];
                let ready = queued.after_seq.is_some_and(|seq| seq <= reached);
                if !ready {
                    index += 1;
                    continue;
                }
                match lane.offer(queued.msg.to_input_message(queued.session, None)) {
                    Offer::Taken => {
                        self.outbox[index].carried = Some(boundary);
                        index += 1;
                    }
                    Offer::Full => break,
                    Offer::Never => {
                        let kind = self.outbox[index].msg.kind().name();
                        self.note(format!("dropped a {kind} message the lane can never carry"));
                        self.outbox.remove(index);
                    }
                }
            }
        }
        Ok(())
    }

    /// The lane message of a journal entry (a granting kind with `instance` and `seq`).
    fn grant_message(&self, entry: &journal::Entry, session: Uuid) -> InputMessage {
        let seq = entry.seq.unwrap_or_default();
        // `request` only when the entry was produced for a request of this session.
        let request = if entry.session == Some(session) {
            entry.request
        } else {
            None
        };
        let message = match &entry.body {
            Body::AdReward { placement } => {
                HostMessage::AdsReward(engine_platform::wire::AdsReward {
                    request,
                    placement: placement.clone(),
                })
            }
            Body::Purchase { transaction, .. } => {
                HostMessage::PurchasesTransaction(engine_platform::wire::PurchasesTransaction {
                    request,
                    transaction: transaction.clone(),
                })
            }
        };
        message.to_input_message(session, Some((self.instance, seq)))
    }

    /// Whether a queued message or an injectable grant is waiting for a step.
    fn update_hint(&mut self, view: &PlatformView<'_>) {
        let mark = view.mark(&self.instance).unwrap_or(0);
        let threshold = mark.max(self.pending_floor.unwrap_or(0));
        let grants = self.ready_queued && self.journal.has_injectable(threshold);
        self.work_hint = self.session.is_some()
            && !self.replay()
            && (self
                .outbox
                .iter()
                .any(|queued| queued.after_seq.is_none_or(|seq| seq <= mark))
                || grants);
    }

    /// If the world is paused and the host is not otherwise stepping, the driver asks for
    /// at most one neutral step per host frame carrying the queued platform messages, only
    /// while ACTIVE.
    pub fn neutral_step_due(&self, host_ms: u64) -> bool {
        self.work_hint
            && self.effective_state() == Lifecycle::Active
            && self.last_step_ms != Some(host_ms)
    }

    /// The host reports that the step it just ran returned `Err`: what it carried is
    /// requeued and nothing is dispatched for it (J8, J10).
    pub fn step_failed(&mut self) {
        self.faulted = true;
        for queued in &mut self.outbox {
            queued.carried = None;
        }
    }

    // ------------------------------------------------------------ commit barrier

    /// J3: one save job's completed progress writes, each slot (0 to 3) with the view of
    /// the bytes now in it. Entries at or below each view's mark become committed, and
    /// transactions in each finish queue may now be finished (I6). Every view is applied
    /// (ascending by this instance's mark), then the journal compacts once (J5). Nothing
    /// is applied when a slot id is out of range or listed twice.
    pub fn committed(&mut self, writes: &[(u8, &DurableView)]) -> Result<(), HostError> {
        self.apply_views(writes, false)
    }

    /// J5(a): the complete set of progress slots on the device, each with the view decoded
    /// from its own bytes (`durable_view_of_progress`). The set replaces the retained one:
    /// an unlisted slot is retired and a stale-high mark is replaced, never kept. Every
    /// listed view gets J3's effects, and the journal compacts once. Reward compaction waits
    /// for this call and `attach`, in either order. A repeat call (a restart or a new game
    /// in the same process) follows the new world's `attach`: `attached` and the world mark
    /// are not reset, so the bound is the last world the driver saw.
    pub fn restorable_slots(&mut self, slots: &[(u8, &DurableView)]) -> Result<(), HostError> {
        self.apply_views(slots, true)
    }

    fn apply_views(
        &mut self,
        views: &[(u8, &DurableView)],
        replace: bool,
    ) -> Result<(), HostError> {
        let mut seen = [false; journal::MAX_SLOTS as usize];
        for (slot, _) in views {
            if *slot >= journal::MAX_SLOTS {
                return Err(HostError::Slot(*slot));
            }
            if std::mem::replace(&mut seen[*slot as usize], true) {
                return Err(HostError::DuplicateSlot(*slot));
            }
        }
        let mut order: Vec<&(u8, &DurableView)> = views.iter().collect();
        order.sort_by_key(|(_, v)| v.instance_marks.get(&self.instance).copied().unwrap_or(0));
        let mut changed = !replace;
        if replace {
            let before = self.journal.slots.clone();
            self.journal.slots.clear();
            changed = false;
            for (slot, view) in order {
                changed |= self.journal.apply_view(*slot, view);
            }
            changed |= self.journal.slots != before;
            self.slots_reported = true;
        } else {
            for (slot, view) in order {
                self.journal.apply_view(*slot, view);
            }
        }
        if changed {
            self.journal.mark_dirty();
        }
        self.compact_journal(!replace);
        if !self.replay() {
            self.finish_tick(self.last_ms);
        }
        Ok(())
    }

    /// J5: the host no longer retains `slot` as restorable; call it only after the slot is
    /// gone.
    pub fn slot_retired(&mut self, slot: u8) {
        self.journal.retire_slot(slot);
        self.compact_journal(true);
    }

    /// J5: compact once. Rewards compact only after both `restorable_slots` and `attach`
    /// have run, with at least one retained slot, up to the lowest slot mark and the
    /// running world's mark.
    ///
    /// `sweep_tickets` is true only for `committed` and `slot_retired`: the launch-time
    /// calls (`attach`, `restorable_slots`) keep a finished host-only ticket until J4's
    /// re-send has run.
    fn compact_journal(&mut self, sweep_tickets: bool) {
        let floor = if self.slots_reported && self.attached {
            self.journal
                .slots
                .values()
                .min()
                .copied()
                .map(|slots| self.world_mark.map_or(slots, |world| slots.min(world)))
        } else {
            None
        };
        self.journal.compact(floor, sweep_tickets);
    }

    /// The next journal image to write atomically, if anything changed (J1).
    pub fn take_journal_write(&mut self) -> Option<JournalWrite> {
        self.journal.take_write()
    }
    /// The host confirmed that the write of `version` is durable.
    pub fn journal_persisted(&mut self, version: u64) {
        self.journal.persisted(version);
    }

    /// Force a full reconcile (the app is about to leave the active state).
    pub fn suspend(&mut self, w: &EngineWorld) -> Result<(), HostError> {
        let view = self.view(w)?;
        self.world_mark = view.mark(&self.instance);
        if !self.replay() && self.session.is_some() {
            self.reconcile(&view, true);
        }
        Ok(())
    }

    // ------------------------------------------------------------- consent

    /// Derive the consent facets when their inputs or the active policy changed.
    fn refresh_status(&mut self, view: &PlatformView<'_>) {
        let policy = self.active_policy(view);
        if !self.status_dirty && self.status_policy == Some(policy) {
            return;
        }
        let inputs = ConsentInputs::from_bindings(&self.cfg.bindings);
        let (status, mode) =
            consent::derive(self.consent_info.as_ref(), self.att, &policy, &inputs);
        self.status = Some(status);
        self.mode = mode;
        self.status_policy = Some(policy);
        self.status_dirty = false;
        self.report_status();
    }

    /// Queue `consent.status` when it changed, once the initial report has been made.
    fn report_status(&mut self) {
        if !self.ready_queued {
            return;
        }
        if let Some(status) = self.status
            && self.reported_status != Some(status)
        {
            self.reported_status = Some(status);
            self.queue_fact(HostMessage::ConsentStatus(status));
        }
    }

    /// The ads policy after bindings and any desired override.
    fn active_policy(&self, view: &PlatformView<'_>) -> AdsPolicy {
        let mut policy = self.cfg.bindings.ads_policy.policy();
        let over = &view.desired().ads_request_configuration;
        if let Some(rating) = over.max_ad_content_rating {
            policy.max_ad_content_rating = rating;
        }
        if let Some(age) = over.age_treatment {
            policy.age_treatment = age;
        }
        policy
    }

    /// Queue the initial `consent.status` and `host.ready` once this attach's consent
    /// update (and launch gather) finished, or 10 s after attach.
    fn maybe_ready(&mut self, view: &PlatformView<'_>) {
        if self.ready_queued || self.session.is_none() {
            return;
        }
        let gather_pending = matches!(
            self.launch_gather,
            LaunchGather::WaitingForUpdate | LaunchGather::Due | LaunchGather::Running
        );
        let resolved = self.consent_update_done && !gather_pending;
        let timed_out = self
            .attach_ms
            .is_some_and(|at| self.last_ms.saturating_sub(at) >= timing::CONSENT_UPDATE_TIMEOUT_MS);
        if !resolved && !timed_out {
            return;
        }
        self.refresh_status(view);
        self.ready_queued = true;
        if let Some(status) = self.status {
            self.reported_status = Some(status);
            self.queue_fact(HostMessage::ConsentStatus(status));
        }
        self.queue(
            HostMessage::Ready(engine_platform::wire::Empty {}),
            None,
            Tag::Ready,
        );
    }

    fn analytics_gated(&self) -> bool {
        let analytics = &self.cfg.bindings.analytics;
        analytics.provider != AnalyticsProvider::Firebase
            || analytics.consent_mode == ConsentModeSetting::Basic
    }
}
