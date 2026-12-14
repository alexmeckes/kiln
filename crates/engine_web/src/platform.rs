//! The web platform host slice: the shared `PlatformHost` driver in Wasm with a minimal
//! browser provider (WEB-6).
//!
//! JavaScript reads the clocks and the page lifecycle, persists bytes and moves effects to
//! the network. Everything else lives here, in Rust: the driver's exactly-once rules, the
//! journal, the consent mapping and the encoding of the first-party consent sheet's answer
//! (EI-031).
//!
//! The slice provider serves two services. `analytics` is `first_party`: the driver forwards
//! an `analytics.event` effect only while its `analytics` facet is `allowed`, and this module
//! hands the forwarded effects back to JavaScript from [`Core::after_step`]. `consent` is the
//! first-party sheet: the driver's `consent.gather` and `consent.privacy_options` requests
//! (the launch gather is an internal request, id at least `INTERNAL_REQUEST_BASE`) become
//! `sheet` messages for JavaScript, and the user's choice returns through
//! [`Core::sheet_answer`] as the raw `consent.info` values below. Every other service is
//! unsupported (`platform`).
//!
//! # The sheet's `consent.info`
//!
//! The driver's mapping is unchanged and shells never map purposes (D11), so the host
//! writes the raw TCF and GPP values of the regime named by `consent.sheet_regime`:
//!
//! | Regime | State | `status` | `tcf` | `gpp` |
//! | --- | --- | --- | --- | --- |
//! | `gdpr` | no answer | `required` | `gdpr_applies 1` | none |
//! | `gdpr` | accept | `obtained` | `gdpr_applies 1`, `purpose_consents` with `1` at every purpose of `consent.analytics_purposes` (default `1000000111`) | none |
//! | `gdpr` | decline | `obtained` | `gdpr_applies 1`, `purpose_consents` all `0` (default `0000000000`) | none |
//! | `us_state` | no answer | `required` | none | `sid "7"`, no string (an undecodable listed section: every opt-out) |
//! | `us_state` | accept | `obtained` | none | `sid "7"`, `string "DBABL~BVVqAAAAAq"` (sale, sharing and targeted advertising: did not opt out) |
//! | `us_state` | decline | `obtained` | none | `sid "7"`, `string "DBABL~BVVVAAAAAq"` (all three opted out) |
//! | `none` | any | `not_required` | none | none |
//!
//! `can_request_ads` is always false (the browser serves no ads), `privacy_options_required`
//! and `form_available` are true for `gdpr` and `us_state` and false for `none`. The driver
//! derives `analytics` from these values: `gdpr` allows it only after an accept, `us_state`
//! and `none` allow it whatever the answer.
use crate::{WasmSimulation, error};
use engine_core::{EngineWorld, InputState, progress::ProgressSave};
use engine_platform::Uuid;
use engine_platform::durable::DurableView;
use engine_platform::wire::{
    AdsPolicy, AllowDeny, AttStatus, ClockSample, ConsentState, DeviceClass, FailReason,
    HostEnvironment, Outcome, PreviousExit, Service, UnsupportedReason,
};
use engine_platform_host::bindings::{AnalyticsProvider, Bindings, Channel, Profile, SheetRegime};
use engine_platform_host::consent::{self, ConsentInputs};
use engine_platform_host::host::INTERNAL_REQUEST_BASE;
use engine_platform_host::host::journal::MAX_SLOTS;
use engine_platform_host::port::{
    self, ConsentFormDismissed, ConsentInfo, ConsentTrigger, Gpp, ProviderEvent, ResultEvent, Tcf,
};
use engine_platform_host::{
    AppInfo, Capabilities, HostConfig, HostFact, HostMode, LaunchInfo, Lifecycle, PlatformHost,
    PlatformProvider, durable_view_of_progress,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::cell::RefCell;
use std::rc::Rc;
use wasm_bindgen::prelude::*;

const BASE64URL: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
/// The GPP section id of the US national section (`usnat`).
const USNAT: u64 = 7;
/// TCF purposes the string always covers (1 to 10); a longer list covers its highest.
const TCF_PURPOSES: usize = 10;

// ------------------------------------------------------------------ the answer

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Answer {
    Accept,
    Decline,
}

/// The stored answer: what the sheet recorded, not its encoding. The encoding is rebuilt
/// from the bindings at every use, so a build that changes the regime still reads it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StoredAnswer {
    pub answer: Answer,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub utc_ms: Option<u64>,
}

fn encode_bits(fields: &[(u64, usize)]) -> String {
    let mut bits = Vec::new();
    for (value, width) in fields {
        for shift in (0..*width).rev() {
            bits.push(value >> shift & 1 == 1);
        }
    }
    while bits.len() % 6 != 0 {
        bits.push(false);
    }
    bits.chunks(6)
        .map(|chunk| {
            let index = chunk
                .iter()
                .fold(0usize, |acc, bit| acc << 1 | usize::from(*bit));
            char::from(BASE64URL[index])
        })
        .collect()
}

/// The GPP header listing exactly the `usnat` section: type 3, version 1, one range entry
/// that is a single id, 7 as a Fibonacci code (`01011`).
fn gpp_header() -> String {
    encode_bits(&[(3, 6), (1, 6), (1, 12), (0, 1), (0b01011, 5)])
}

/// The `usnat` v1 core segment (60 bits): notices "provided", the sale, sharing and
/// targeted-advertising fields set to `opted out` (1) or `did not opt out` (2), the
/// sensitive-data fields "not applicable" (0), the MSPA fields "no" (2).
fn usnat_core(answer: Answer) -> String {
    let choice: u64 = match answer {
        Answer::Accept => 2,
        Answer::Decline => 1,
    };
    encode_bits(&[
        (1, 6),
        (1, 2),
        (1, 2),
        (1, 2),
        (1, 2),
        (1, 2),
        (1, 2),
        (choice, 2),
        (choice, 2),
        (choice, 2),
        (0, 24),
        (0, 4),
        (0, 2),
        (2, 2),
        (2, 2),
        (2, 2),
    ])
}

/// `IABGPP_HDR_GppString` for a `us_state` answer.
pub fn gpp_string(answer: Answer) -> String {
    format!("{}~{}", gpp_header(), usnat_core(answer))
}

/// `IABTCF_PurposeConsents` for a `gdpr` answer: `1` at every purpose of `wanted` after an
/// accept, `0` everywhere else.
pub fn purpose_consents(answer: Answer, wanted: &[u8]) -> String {
    let width = wanted
        .iter()
        .map(|p| usize::from(*p))
        .max()
        .unwrap_or(0)
        .max(TCF_PURPOSES);
    (1..=width)
        .map(|purpose| {
            let consented =
                answer == Answer::Accept && wanted.iter().any(|p| usize::from(*p) == purpose);
            if consented { '1' } else { '0' }
        })
        .collect()
}

// -------------------------------------------------------------- configuration

/// `platform.json`: the web subset of `platform.toml` plus the `profile` and `channel` of
/// the build (default `release` and `store`, the strictest). Everything else is the
/// driver's [`Bindings`] model.
struct WebBindings {
    bindings: Bindings,
    profile: Profile,
    channel: Channel,
}

fn parse_choice<T: for<'de> Deserialize<'de>>(
    value: Option<Value>,
    what: &str,
) -> Result<Option<T>, String> {
    value
        .map(|value| {
            serde_json::from_value(value).map_err(|e| format!("platform.json {what}: {e}"))
        })
        .transpose()
}

fn parse_bindings(json: &str) -> Result<WebBindings, String> {
    let mut value: Value = serde_json::from_str(json).map_err(|e| format!("platform.json: {e}"))?;
    let object = value
        .as_object_mut()
        .ok_or_else(|| "platform.json must be an object".to_owned())?;
    let profile = parse_choice::<Profile>(object.remove("profile"), "profile")?;
    let channel = parse_choice::<Channel>(object.remove("channel"), "channel")?;
    let bindings: Bindings =
        serde_json::from_value(value).map_err(|e| format!("platform.json bindings: {e}"))?;
    Ok(WebBindings {
        bindings,
        profile: profile.unwrap_or(Profile::Release),
        channel: channel.unwrap_or(Channel::Store),
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HostJson {
    app_version: String,
    build: u64,
    os: String,
    locale: String,
    device_class: DeviceClass,
    #[serde(default)]
    test_mode: bool,
    /// 32 hexadecimal digits from `crypto.getRandomValues`: the driver has no randomness.
    entropy: String,
    /// The answer stored in IndexedDB beside the journal.
    #[serde(default)]
    consent: Option<StoredAnswer>,
}

fn entropy_of(hex: &str) -> Result<[u8; 16], String> {
    if hex.len() != 32 || !hex.is_ascii() {
        return Err("entropy must be 32 hexadecimal digits".to_owned());
    }
    let mut bytes = [0u8; 16];
    for (index, byte) in bytes.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&hex[index * 2..index * 2 + 2], 16)
            .map_err(|_| "entropy must be 32 hexadecimal digits".to_owned())?;
    }
    Ok(bytes)
}

// ------------------------------------------------------------------- provider

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SheetMode {
    Gather,
    PrivacyOptions,
}
impl SheetMode {
    fn name(self) -> &'static str {
        match self {
            SheetMode::Gather => "gather",
            SheetMode::PrivacyOptions => "privacy_options",
        }
    }
}

struct Config {
    regime: Option<SheetRegime>,
    sheet_text: Option<String>,
    analytics_purposes: Vec<u8>,
    analytics: bool,
    inputs: ConsentInputs,
    policy: AdsPolicy,
}

#[derive(Default)]
struct Shared {
    session: Option<Uuid>,
    stored: Option<StoredAnswer>,
    /// The latest host clock, for the stored answer's time.
    utc_ms: Option<u64>,
    /// Provider events the driver has not polled yet.
    events: Vec<ProviderEvent>,
    /// Messages for JavaScript, drained by `after_step`.
    out: Vec<Value>,
    /// The sheet that waits for an answer: its request id and kind.
    pending: Option<(u64, SheetMode)>,
    /// The `persistence.flush` request currently waiting on IndexedDB.
    pending_flush: Option<u64>,
    /// The stored answer changed and JavaScript has not persisted it.
    consent_write: Option<StoredAnswer>,
}

struct SliceProvider {
    config: Rc<Config>,
    shared: Rc<RefCell<Shared>>,
}

impl Config {
    /// The `consent.info` for the stored answer.
    fn info(&self, stored: Option<StoredAnswer>, trigger: ConsentTrigger) -> ConsentInfo {
        let answer = stored.map(|s| s.answer);
        let mut info = ConsentInfo {
            trigger,
            error: None,
            can_request_ads: false,
            status: if answer.is_some() {
                ConsentState::Obtained
            } else {
                ConsentState::Required
            },
            privacy_options_required: true,
            form_available: true,
            tcf: Tcf::default(),
            gpp: Gpp::default(),
        };
        match self.regime {
            Some(SheetRegime::Gdpr) => {
                info.tcf.gdpr_applies = Some(1);
                info.tcf.purpose_consents =
                    answer.map(|a| purpose_consents(a, &self.analytics_purposes));
            }
            Some(SheetRegime::UsState) => {
                info.gpp.sid = Some(USNAT.to_string());
                info.gpp.string = answer.map(gpp_string);
            }
            Some(SheetRegime::None) | None => {
                info.status = ConsentState::NotRequired;
                info.privacy_options_required = false;
                info.form_available = false;
            }
        }
        info
    }

    fn analytics_allowed(&self, stored: Option<StoredAnswer>) -> bool {
        let info = self
            .regime
            .map(|_| self.info(stored, ConsentTrigger::Update));
        consent::derive(
            info.as_ref(),
            AttStatus::Unsupported,
            &self.policy,
            &self.inputs,
        )
        .0
        .analytics
            == AllowDeny::Allowed
    }
}

impl SliceProvider {
    fn push_info(&self, trigger: ConsentTrigger) {
        let mut shared = self.shared.borrow_mut();
        let info = self.config.info(shared.stored, trigger);
        shared
            .events
            .push(ProviderEvent::ConsentInfo(Box::new(info)));
    }

    fn complete(&self, id: u64, outcome: Outcome) {
        // The port bounds an event id by 2^53 - 1, which the driver's own launch gather
        // never meets; the driver finishes it from the non-update `consent.info` (EI-399).
        if id < INTERNAL_REQUEST_BASE {
            self.shared
                .borrow_mut()
                .events
                .push(ProviderEvent::Result(ResultEvent { id, outcome }));
        }
    }

    fn open_sheet(&self, id: u64, mode: SheetMode) {
        let mut shared = self.shared.borrow_mut();
        let previous = shared.stored.map(|s| s.answer);
        shared.pending = Some((id, mode));
        shared.out.push(json!({
            "type": "sheet",
            "mode": mode.name(),
            "regime": self.config.regime,
            "text": self.config.sheet_text,
            "answer": previous,
        }));
    }

    fn consent_request(&self, id: u64, mode: SheetMode) {
        let regime = self.config.regime;
        if regime.is_none()
            || regime == Some(SheetRegime::None) && mode == SheetMode::PrivacyOptions
        {
            return self.complete(
                id,
                Outcome::Failed {
                    reason: FailReason::FormUnavailable,
                },
            );
        }
        if mode == SheetMode::Gather && id < INTERNAL_REQUEST_BASE {
            // UMP's gather runs an update first.
            self.push_info(ConsentTrigger::Update);
        }
        let stored = self.shared.borrow().stored;
        let required = regime != Some(SheetRegime::None) && stored.is_none();
        if mode == SheetMode::PrivacyOptions || required {
            return self.open_sheet(id, mode);
        }
        let status = self.config.info(stored, ConsentTrigger::Update).status;
        self.complete(
            id,
            match mode {
                SheetMode::Gather => Outcome::Completed {
                    restored: None,
                    consent: Some(status),
                    att: None,
                    authorization: None,
                    changed: None,
                    shared: None,
                    preparation_hash: None,
                },
                SheetMode::PrivacyOptions => completed_empty(),
            },
        );
    }
}

fn completed_empty() -> Outcome {
    Outcome::Completed {
        restored: None,
        consent: None,
        att: None,
        authorization: None,
        changed: None,
        shared: None,
        preparation_hash: None,
    }
}

impl PlatformProvider for SliceProvider {
    fn capabilities(&self) -> Capabilities {
        let mut caps = Capabilities::none();
        if self.config.analytics {
            caps = caps.with(Service::Analytics, true, None);
        }
        if self.config.regime.is_some() {
            caps = caps.with(Service::Consent, true, None);
        }
        caps
    }

    fn begin_session(&mut self, s: &port::BeginSession) {
        let mut shared = self.shared.borrow_mut();
        shared.session = Some(s.session);
        // A sheet or flush of the previous session answers a request the world no longer holds.
        if shared.pending.take().is_some() {
            shared.out.push(json!({"type": "sheet_close"}));
        }
        shared.pending_flush = None;
        shared.events.clear();
    }

    fn dispatch(&mut self, r: &port::OutboundRequest) {
        match r.kind.as_str() {
            "consent.gather" => self.consent_request(r.id, SheetMode::Gather),
            "consent.privacy_options" => self.consent_request(r.id, SheetMode::PrivacyOptions),
            "persistence.flush" => {
                let reason = r
                    .params
                    .get("reason")
                    .and_then(Value::as_str)
                    .unwrap_or("platform");
                let mut shared = self.shared.borrow_mut();
                shared.pending_flush = Some(r.id);
                shared.out.push(json!({
                    "type": "persistence_flush",
                    "id": r.id,
                    "reason": reason,
                }));
            }
            _ => self.complete(r.id, Outcome::unsupported(UnsupportedReason::Platform)),
        }
    }

    fn reconcile(&mut self, _: &port::Desired) {}

    fn effect(&mut self, e: &port::Effect) {
        let port::EffectBody::World(effect) = &e.effect else {
            return;
        };
        use engine_platform::wire::Effect;
        if !matches!(
            effect,
            Effect::AnalyticsEvent { .. } | Effect::PlatformReceipt { .. }
        ) {
            return;
        }
        let mut message = port::encode_value(e);
        let mut shared = self.shared.borrow_mut();
        if let (Some(fields), Some(session)) = (message.as_object_mut(), shared.session) {
            fields.insert("session".into(), json!(session));
        }
        shared.out.push(message);
    }

    fn refresh(&mut self, r: &port::Refresh) {
        if r.what == port::RefreshWhat::ConsentInfo && self.config.regime.is_some() {
            self.push_info(ConsentTrigger::Update);
        }
    }

    fn finish(&mut self, _: &port::Finish) {}

    fn poll(&mut self, sink: &mut Vec<ProviderEvent>) {
        sink.append(&mut self.shared.borrow_mut().events);
    }
}

// ----------------------------------------------------------------------- core

/// The slice without `wasm_bindgen`: every method takes the world and returns plain
/// strings, so native tests drive it the way the browser does.
pub(crate) struct Core {
    host: PlatformHost,
    config: Rc<Config>,
    shared: Rc<RefCell<Shared>>,
    journal_version: Option<u64>,
}

fn lifecycle_of(name: &str) -> Result<Lifecycle, String> {
    match name {
        "active" => Ok(Lifecycle::Active),
        "inactive" => Ok(Lifecycle::Inactive),
        "obscured" => Ok(Lifecycle::Obscured),
        "background" => Ok(Lifecycle::Background),
        other => Err(format!("unknown lifecycle state {other}")),
    }
}

impl Core {
    pub(crate) fn new(
        bindings_json: &str,
        host_json: &str,
        journal: Option<Vec<u8>>,
    ) -> Result<Core, String> {
        let web = parse_bindings(bindings_json)?;
        let host: HostJson =
            serde_json::from_str(host_json).map_err(|e| format!("host configuration: {e}"))?;
        let bindings = &web.bindings;
        let policy = bindings.ads_policy.policy();
        let config = Rc::new(Config {
            regime: bindings.consent.sheet_regime,
            sheet_text: bindings.consent.sheet_text.clone(),
            analytics_purposes: bindings.consent.analytics_purposes.clone(),
            analytics: bindings.analytics.provider == AnalyticsProvider::FirstParty
                && bindings.analytics.endpoint.is_some(),
            inputs: ConsentInputs::from_bindings(bindings),
            policy,
        });
        let shared = Rc::new(RefCell::new(Shared {
            stored: host.consent,
            ..Shared::default()
        }));
        let cfg = HostConfig {
            mode: HostMode::Live,
            platform: engine_platform::wire::Platform::Web,
            channel: web.channel,
            profile: web.profile,
            budget_messages: 8,
            bindings: web.bindings,
            app: AppInfo {
                app_version: host.app_version,
                build: host.build,
                os: host.os,
                device_class: host.device_class,
                locale: host.locale,
                test_mode: host.test_mode,
            },
            entropy: entropy_of(&host.entropy)?,
        };
        let provider = SliceProvider {
            config: Rc::clone(&config),
            shared: Rc::clone(&shared),
        };
        let host =
            PlatformHost::new(cfg, journal, Box::new(provider)).map_err(|e| e.to_string())?;
        Ok(Core {
            host,
            config,
            shared,
            journal_version: None,
        })
    }

    pub(crate) fn attach(&mut self, world: &EngineWorld, launch_json: &str) -> Result<(), String> {
        if engine_platform::view(world).is_none() {
            return Err("the game has no platform plugin".to_owned());
        }
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Launch {
            #[serde(default = "yes")]
            cold: bool,
            #[serde(default = "unknown_exit")]
            previous_exit: PreviousExit,
        }
        fn yes() -> bool {
            true
        }
        fn unknown_exit() -> PreviousExit {
            PreviousExit::Unknown
        }
        let launch: Launch =
            serde_json::from_str(launch_json).map_err(|e| format!("launch: {e}"))?;
        self.host
            .attach(
                world,
                LaunchInfo {
                    cold: launch.cold,
                    from_notification: None,
                    previous_exit: launch.previous_exit,
                    adopted_cloud: false,
                },
            )
            .map_err(|e| e.to_string())
    }

    /// `{"kind":"clock", ...ClockSample}`, `{"kind":"resumed"}`,
    /// `{"kind":"environment", ...HostEnvironment}` or `{"kind":"lifecycle","state":S}`.
    pub(crate) fn host_fact(&mut self, fact_json: &str) -> Result<(), String> {
        let mut value: Value = serde_json::from_str(fact_json).map_err(|e| format!("fact: {e}"))?;
        let kind = value
            .as_object_mut()
            .and_then(|fields| fields.remove("kind"))
            .and_then(|kind| kind.as_str().map(str::to_owned))
            .ok_or_else(|| "fact needs a kind".to_owned())?;
        let fact = match kind.as_str() {
            "clock" => {
                let sample: ClockSample =
                    serde_json::from_value(value).map_err(|e| format!("clock fact: {e}"))?;
                self.shared.borrow_mut().utc_ms = Some(sample.utc_ms);
                HostFact::Clock(sample)
            }
            "environment" => {
                let environment: HostEnvironment =
                    serde_json::from_value(value).map_err(|e| format!("environment fact: {e}"))?;
                HostFact::Environment(environment)
            }
            "resumed" => HostFact::Resumed {
                from_notification: None,
            },
            "lifecycle" => HostFact::Lifecycle(lifecycle_of(
                value["state"]
                    .as_str()
                    .ok_or("lifecycle fact needs a state")?,
            )?),
            other => return Err(format!("unknown fact kind {other}")),
        };
        self.host.host_fact(fact);
        Ok(())
    }

    /// The input with the platform batch appended after its actions and kernel messages
    /// (D9): at most 8 messages and 16 KiB of payload, and the lane stays valid.
    pub(crate) fn before_step(
        &mut self,
        world: &EngineWorld,
        input_json: &str,
        host_ms: u64,
    ) -> Result<String, String> {
        let mut input: InputState =
            serde_json::from_str(input_json).map_err(|e| format!("input: {e}"))?;
        self.host
            .before_step(world, &mut input, host_ms)
            .map_err(|e| e.to_string())?;
        serde_json::to_string(&input).map_err(|e| e.to_string())
    }

    /// The outbound messages for JavaScript, a JSON array: `effect` (port message plus the
    /// driver's `session`) for each forwarded analytics event, `sheet` and `sheet_close`.
    pub(crate) fn after_step(
        &mut self,
        world: &EngineWorld,
        host_ms: u64,
    ) -> Result<String, String> {
        self.host
            .after_step(world, host_ms)
            .map_err(|e| e.to_string())?;
        Ok(self.drain())
    }

    fn drain(&mut self) -> String {
        let mut shared = self.shared.borrow_mut();
        if shared.out.is_empty() {
            return "[]".to_owned();
        }
        let out = std::mem::take(&mut shared.out);
        serde_json::to_string(&out).expect("platform messages serialize")
    }

    pub(crate) fn step_failed(&mut self) {
        self.host.step_failed();
    }

    /// Poll and reconcile without a step: the page is about to be hidden, or is hidden.
    pub(crate) fn suspend(&mut self, world: &EngineWorld, host_ms: u64) -> Result<String, String> {
        self.host.pump(world, host_ms).map_err(|e| e.to_string())?;
        self.host.suspend(world).map_err(|e| e.to_string())?;
        Ok(self.drain())
    }

    pub(crate) fn pump(&mut self, world: &EngineWorld, host_ms: u64) -> Result<String, String> {
        self.host.pump(world, host_ms).map_err(|e| e.to_string())?;
        Ok(self.drain())
    }

    pub(crate) fn neutral_step_due(&self, host_ms: u64) -> bool {
        self.host.neutral_step_due(host_ms)
    }

    /// Settles a dispatched `persistence.flush` request (PS-8): `Some(tick)` reports
    /// `committed{tick}`; `None` reports `failed{busy}` or `failed{io}`. A late result for a
    /// previous session's flush is ignored cleanly.
    pub(crate) fn persistence_flush_result(
        &mut self,
        id: u64,
        tick: Option<u64>,
        fail_reason: Option<&str>,
    ) -> Result<(), String> {
        if id >= INTERNAL_REQUEST_BASE {
            return Err("persistence flush id out of range".to_owned());
        }
        let mut shared = self.shared.borrow_mut();
        if shared.pending_flush != Some(id) {
            return Ok(());
        }
        shared.pending_flush = None;
        let outcome = match tick {
            Some(tick) => Outcome::Committed {
                tick: Some(tick),
                remote_revision: None,
            },
            None => Outcome::Failed {
                reason: match fail_reason {
                    Some("busy") => FailReason::Busy,
                    _ => FailReason::Io,
                },
            },
        };
        shared
            .events
            .push(ProviderEvent::Result(ResultEvent { id, outcome }));
        Ok(())
    }

    /// EI-438 / J5(a) (PS-8): report the complete set of restorable progress slots on disk
    /// (`[{"slot": 0, "json": "..."}]`). Envelopes that do not decode or carry no
    /// `engine.platform@1` durable view are omitted, per the platform contract.
    pub(crate) fn restorable_slots(&mut self, slots_json: &str) -> Result<(), String> {
        let views = decode_slot_views(slots_json)?;
        let borrowed: Vec<(u8, &DurableView)> =
            views.iter().map(|(slot, view)| (*slot, view)).collect();
        self.host
            .restorable_slots(&borrowed)
            .map_err(|e| e.to_string())
    }

    /// EI-438 / J3, J5(c) (PS-8): report progress slot writes that completed with strict
    /// durability (`[{"slot": 0, "json": "..."}]`). Never called for the exact resume slot.
    pub(crate) fn committed(&mut self, writes_json: &str) -> Result<(), String> {
        let views = decode_slot_views(writes_json)?;
        if views.is_empty() {
            return Ok(());
        }
        let borrowed: Vec<(u8, &DurableView)> =
            views.iter().map(|(slot, view)| (*slot, view)).collect();
        self.host.committed(&borrowed).map_err(|e| e.to_string())
    }

    /// EI-438 / J5 (PS-8): report that a progress ring slot was removed or moved out of the
    /// live ring (quarantine, foreign, archive). Call only after the IndexedDB transaction
    /// completed.
    pub(crate) fn slot_retired(&mut self, slot: u8) {
        self.host.slot_retired(slot);
    }

    /// The user's choice on the sheet that waits: `accept`, `decline` or `keep` (the
    /// privacy-options sheet closed without a change).
    pub(crate) fn sheet_answer(&mut self, choice: &str) -> Result<(), String> {
        let answer = match choice {
            "accept" => Some(Answer::Accept),
            "decline" => Some(Answer::Decline),
            "keep" => None,
            other => return Err(format!("unknown sheet choice {other}")),
        };
        let mut shared = self.shared.borrow_mut();
        let (id, mode) = shared
            .pending
            .take()
            .ok_or_else(|| "no consent sheet is waiting".to_owned())?;
        if let Some(answer) = answer {
            let stored = StoredAnswer {
                answer,
                utc_ms: shared.utc_ms,
            };
            shared.stored = Some(stored);
            shared.consent_write = Some(stored);
        }
        let trigger = match mode {
            SheetMode::Gather => ConsentTrigger::Form,
            SheetMode::PrivacyOptions => ConsentTrigger::PrivacyOptions,
        };
        let info = self.config.info(shared.stored, trigger);
        let status = info.status;
        // Order of the contract's UMP rows: dismissal, then the new state, then the result.
        // Internal ids exceed the port's id bound and are finished by the `consent.info`.
        if id < INTERNAL_REQUEST_BASE {
            shared
                .events
                .push(ProviderEvent::ConsentFormDismissed(ConsentFormDismissed {
                    id,
                    error: None,
                }));
        }
        shared
            .events
            .push(ProviderEvent::ConsentInfo(Box::new(info)));
        if id < INTERNAL_REQUEST_BASE {
            let outcome = match mode {
                SheetMode::Gather => Outcome::Completed {
                    restored: None,
                    consent: Some(status),
                    att: None,
                    authorization: None,
                    changed: None,
                    shared: None,
                    preparation_hash: None,
                },
                SheetMode::PrivacyOptions => completed_empty(),
            };
            shared
                .events
                .push(ProviderEvent::Result(ResultEvent { id, outcome }));
        }
        Ok(())
    }

    /// The stored answer to persist (`{"answer":"accept","utc_ms":...}`), once per change.
    pub(crate) fn take_consent_write(&mut self) -> Option<String> {
        let stored = self.shared.borrow_mut().consent_write.take()?;
        serde_json::to_string(&stored).ok()
    }

    /// Whether the driver's `analytics` facet is `allowed` for the stored answer.
    pub(crate) fn analytics_allowed(&self) -> bool {
        self.config.analytics_allowed(self.shared.borrow().stored)
    }

    pub(crate) fn take_journal_write(&mut self) -> Option<Vec<u8>> {
        let write = self.host.take_journal_write()?;
        self.journal_version = Some(write.version);
        Some(write.bytes)
    }

    pub(crate) fn journal_version(&self) -> u64 {
        self.journal_version.unwrap_or(0)
    }

    pub(crate) fn journal_persisted(&mut self, version: u64) {
        self.host.journal_persisted(version);
    }

    pub(crate) fn request_log_json(&self) -> String {
        let log: Vec<Value> = self
            .host
            .request_log()
            .iter()
            .map(|r| {
                json!({
                    "id": r.id.to_string(),
                    "kind": r.kind,
                    "host_ms": r.host_ms,
                })
            })
            .collect();
        Value::Array(log).to_string()
    }

    pub(crate) fn host_log_json(&self) -> String {
        serde_json::to_string(self.host.host_log()).unwrap_or_else(|_| "[]".to_owned())
    }

    pub(crate) fn instance(&self) -> String {
        self.host.instance().to_string()
    }
}

/// At most 4 progress envelopes (each <= 1 MiB) plus JSON wrapper overhead.
const MAX_SLOT_ENVELOPES_BYTES: usize = 8 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SlotEnvelope {
    slot: u8,
    json: String,
}

fn decode_slot_views(slots_json: &str) -> Result<Vec<(u8, DurableView)>, String> {
    if slots_json.len() > MAX_SLOT_ENVELOPES_BYTES {
        return Err("progress slot list exceeds 8 MiB".to_owned());
    }
    let entries: Vec<SlotEnvelope> =
        serde_json::from_str(slots_json).map_err(|e| format!("slot envelopes: {e}"))?;
    if entries.len() > usize::from(MAX_SLOTS) {
        return Err(format!(
            "at most {MAX_SLOTS} progress slots may be reported"
        ));
    }
    let mut seen = [false; MAX_SLOTS as usize];
    let mut views = Vec::with_capacity(entries.len());
    for entry in entries {
        if entry.slot >= MAX_SLOTS {
            return Err(format!("progress slot {} out of range", entry.slot));
        }
        if std::mem::replace(&mut seen[usize::from(entry.slot)], true) {
            return Err(format!("duplicate progress slot {}", entry.slot));
        }
        if let Ok(save) = ProgressSave::from_json(&entry.json)
            && let Some(view) = durable_view_of_progress(&save)
        {
            views.push((entry.slot, view));
        }
    }
    Ok(views)
}

/// The world's retained effect log (at most 128 entries) as `[{serial, tick, effect}]`:
/// the independent record the telemetry check compares uploads against.
fn effect_log(world: &EngineWorld) -> Result<String, String> {
    let view = engine_platform::view(world).ok_or("the game has no platform plugin")?;
    let (_, entries) = view.effects_after(0);
    serde_json::to_string(entries).map_err(|e| e.to_string())
}

// ----------------------------------------------------------------- wasm_bindgen

/// The browser slice of the shared driver (WEB-6). See `web/ship/platform-slice.js`.
#[wasm_bindgen]
pub struct WasmPlatformHost {
    core: Core,
}

fn world_of(simulation: &WasmSimulation) -> &EngineWorld {
    simulation.simulation().engine().world()
}

#[wasm_bindgen]
impl WasmPlatformHost {
    /// `bindings_json` is `platform.json`; `host_json` is `{app_version, build, os, locale,
    /// device_class, test_mode?, entropy, consent?}`; `journal_bytes` the stored journal.
    #[wasm_bindgen(constructor)]
    pub fn new(
        bindings_json: &str,
        host_json: &str,
        journal_bytes: Option<Vec<u8>>,
    ) -> Result<WasmPlatformHost, JsValue> {
        Core::new(bindings_json, host_json, journal_bytes)
            .map(|core| WasmPlatformHost { core })
            .map_err(error)
    }

    /// `launch_json` is `{cold?, previous_exit?}`.
    pub fn attach(
        &mut self,
        simulation: &WasmSimulation,
        launch_json: &str,
    ) -> Result<(), JsValue> {
        self.core
            .attach(world_of(simulation), launch_json)
            .map_err(error)
    }

    pub fn host_fact(&mut self, fact_json: &str) -> Result<(), JsValue> {
        self.core.host_fact(fact_json).map_err(error)
    }

    pub fn before_step(
        &mut self,
        simulation: &WasmSimulation,
        input_json: &str,
        host_ms: f64,
    ) -> Result<String, JsValue> {
        self.core
            .before_step(world_of(simulation), input_json, host_ms as u64)
            .map_err(error)
    }

    pub fn after_step(
        &mut self,
        simulation: &WasmSimulation,
        host_ms: f64,
    ) -> Result<String, JsValue> {
        self.core
            .after_step(world_of(simulation), host_ms as u64)
            .map_err(error)
    }

    pub fn step_failed(&mut self) {
        self.core.step_failed();
    }

    pub fn suspend(
        &mut self,
        simulation: &WasmSimulation,
        host_ms: f64,
    ) -> Result<String, JsValue> {
        self.core
            .suspend(world_of(simulation), host_ms as u64)
            .map_err(error)
    }

    pub fn pump(&mut self, simulation: &WasmSimulation, host_ms: f64) -> Result<String, JsValue> {
        self.core
            .pump(world_of(simulation), host_ms as u64)
            .map_err(error)
    }

    pub fn neutral_step_due(&self, host_ms: f64) -> bool {
        self.core.neutral_step_due(host_ms as u64)
    }

    pub fn persistence_flush_result(
        &mut self,
        id: f64,
        committed: bool,
        tick: f64,
        fail_reason: Option<String>,
    ) -> Result<(), JsValue> {
        if !id.is_finite() || id < 0.0 || (committed && (!tick.is_finite() || tick < 0.0)) {
            return Err(error(
                "persistence flush result values must be non-negative finite numbers",
            ));
        }
        self.core
            .persistence_flush_result(
                id as u64,
                committed.then_some(tick as u64),
                fail_reason.as_deref(),
            )
            .map_err(error)
    }

    pub fn restorable_slots(&mut self, slots_json: &str) -> Result<(), JsValue> {
        self.core.restorable_slots(slots_json).map_err(error)
    }

    pub fn committed(&mut self, writes_json: &str) -> Result<(), JsValue> {
        self.core.committed(writes_json).map_err(error)
    }

    pub fn slot_retired(&mut self, slot: u8) {
        self.core.slot_retired(slot);
    }

    pub fn sheet_answer(&mut self, choice: &str) -> Result<(), JsValue> {
        self.core.sheet_answer(choice).map_err(error)
    }

    pub fn take_consent_write(&mut self) -> Option<String> {
        self.core.take_consent_write()
    }

    pub fn analytics_allowed(&self) -> bool {
        self.core.analytics_allowed()
    }

    pub fn take_journal_write(&mut self) -> Option<Vec<u8>> {
        self.core.take_journal_write()
    }

    /// The version of the write `take_journal_write` returned last.
    pub fn journal_version(&self) -> f64 {
        self.core.journal_version() as f64
    }

    pub fn journal_persisted(&mut self, version: f64) {
        self.core.journal_persisted(version as u64);
    }

    pub fn request_log_json(&self) -> String {
        self.core.request_log_json()
    }

    pub fn host_log_json(&self) -> String {
        self.core.host_log_json()
    }

    pub fn instance(&self) -> String {
        self.core.instance()
    }

    /// The world's retained effect log, for tests.
    pub fn effect_log_json(&self, simulation: &WasmSimulation) -> Result<String, JsValue> {
        effect_log(world_of(simulation)).map_err(error)
    }
}

#[cfg(test)]
mod tests;
