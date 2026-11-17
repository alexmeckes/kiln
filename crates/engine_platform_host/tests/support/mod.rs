//! Shared test support: a scripted provider, a generic fixture game and a rig that runs
//! the driver around an engine the way a host does.
//!
//! * [`ScriptProvider`] records every call the driver makes and plays queued events at
//!   `poll`. Keep the [`ScriptHandle`] it returns: the driver owns the provider.
//! * [`fixture_builder`] is a generic monetized game: two rewarded placements (`feast`,
//!   `bonus`), a consumable, a non-consumable and a subscription, config keys (one `Big`),
//!   an experiment, analytics events (one with a `Big` parameter), a user property, a
//!   notification channel and URL keys. A `ProgressContract` over a coin counter makes the
//!   commit barrier reachable (`platform_progress_contract_required`); the `drain` action
//!   takes the inbox and credits the coins.
//! * [`Rig`] is `before_step`, `Engine::step`, `step_failed` or `after_step`, the way
//!   MobileCore, the desktop player and the web host drive the crate.
#![allow(dead_code)]
use engine_core::progress::{ProgressContract, ProgressResources, ProgressSave};
use engine_core::{Engine, EngineBuilder, EngineWorld, InputMessage, InputState, SystemDescriptor};
use engine_model::{EntityDef, Scene};
use engine_numeric::BigNum;
use engine_platform::api;
use engine_platform::durable::{DurableView, durable_view};
use engine_platform::manifest::*;
use engine_platform::state::{Grant, InboxItem, RequestId};
use engine_platform::wire::*;
use engine_platform_host::bindings::{
    Bindings, Channel, PlacementBinding, PlatformUnits, ProductBinding, Profile,
};
use engine_platform_host::port::{self, ProviderEvent};
use engine_platform_host::{
    AppInfo, Capabilities, HostConfig, HostFact, HostMode, LaunchInfo, PlatformHost,
    PlatformProvider,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use uuid::Uuid;

pub const SCENE: &str = "cb000000-0000-4000-8000-0000000000ff";
pub const OWNER: &str = "cb000000-0000-4000-8000-000000000001";
pub const ENTROPY: [u8; 16] = [7; 16];
pub const LIVE_UNIT: &str = "ca-app-pub-1111111111111111/2222222222";
pub const TEST_UNIT: &str = "ca-app-pub-3940256099942544/5224354917";

// --------------------------------------------------------------- script provider

/// One call the driver made to the provider.
#[derive(Clone, Debug, PartialEq)]
pub enum Call {
    BeginSession(port::BeginSession),
    Dispatch(port::OutboundRequest),
    Reconcile(port::Desired),
    Effect(port::Effect),
    Refresh(port::Refresh),
    Finish(port::Finish),
    Poll,
}

#[derive(Default)]
struct Shared {
    calls: Vec<Call>,
    queued: Vec<ProviderEvent>,
    capabilities: Capabilities,
    /// Answer every `finish` with this status the moment it is called.
    auto_finish: Option<FinishStatus>,
}

pub struct ScriptProvider(Rc<RefCell<Shared>>);
#[derive(Clone)]
pub struct ScriptHandle(Rc<RefCell<Shared>>);

impl ScriptProvider {
    /// A provider that serves every service, and the handle that scripts it.
    pub fn new() -> (ScriptProvider, ScriptHandle) {
        let shared = Rc::new(RefCell::new(Shared {
            capabilities: Capabilities::available(Service::ALL),
            ..Shared::default()
        }));
        (ScriptProvider(Rc::clone(&shared)), ScriptHandle(shared))
    }
}
impl PlatformProvider for ScriptProvider {
    fn capabilities(&self) -> Capabilities {
        self.0.borrow().capabilities.clone()
    }
    fn begin_session(&mut self, s: &port::BeginSession) {
        self.0
            .borrow_mut()
            .calls
            .push(Call::BeginSession(s.clone()));
    }
    fn dispatch(&mut self, r: &port::OutboundRequest) {
        self.0.borrow_mut().calls.push(Call::Dispatch(r.clone()));
    }
    fn reconcile(&mut self, d: &port::Desired) {
        self.0.borrow_mut().calls.push(Call::Reconcile(d.clone()));
    }
    fn effect(&mut self, e: &port::Effect) {
        self.0.borrow_mut().calls.push(Call::Effect(e.clone()));
    }
    fn refresh(&mut self, r: &port::Refresh) {
        self.0.borrow_mut().calls.push(Call::Refresh(*r));
    }
    fn finish(&mut self, f: &port::Finish) {
        let mut shared = self.0.borrow_mut();
        shared.calls.push(Call::Finish(f.clone()));
        if let Some(status) = shared.auto_finish {
            shared
                .queued
                .push(ProviderEvent::PurchasesFinished(port::StoreFinished {
                    store_transaction_id: f.store_transaction_id.clone(),
                    status,
                }));
        }
    }
    fn poll(&mut self, sink: &mut Vec<ProviderEvent>) {
        let mut shared = self.0.borrow_mut();
        shared.calls.push(Call::Poll);
        sink.append(&mut shared.queued);
    }
}

impl ScriptHandle {
    /// Queue an event for the next `poll`.
    pub fn queue(&self, event: ProviderEvent) {
        self.0.borrow_mut().queued.push(event);
    }
    pub fn set_capabilities(&self, capabilities: Capabilities) {
        self.0.borrow_mut().capabilities = capabilities;
    }
    pub fn auto_finish(&self, status: Option<FinishStatus>) {
        self.0.borrow_mut().auto_finish = status;
    }
    /// Every call so far, polls excluded.
    pub fn calls(&self) -> Vec<Call> {
        self.0
            .borrow()
            .calls
            .iter()
            .filter(|call| !matches!(call, Call::Poll))
            .cloned()
            .collect()
    }
    pub fn polls(&self) -> usize {
        self.0
            .borrow()
            .calls
            .iter()
            .filter(|call| matches!(call, Call::Poll))
            .count()
    }
    /// Drop the recorded calls (polls included).
    pub fn clear(&self) {
        self.0.borrow_mut().calls.clear();
    }
    pub fn dispatches(&self) -> Vec<port::OutboundRequest> {
        self.calls()
            .into_iter()
            .filter_map(|call| match call {
                Call::Dispatch(r) => Some(r),
                _ => None,
            })
            .collect()
    }
    pub fn finishes(&self) -> Vec<port::Finish> {
        self.calls()
            .into_iter()
            .filter_map(|call| match call {
                Call::Finish(f) => Some(f),
                _ => None,
            })
            .collect()
    }
    pub fn refreshes(&self) -> Vec<port::RefreshWhat> {
        self.calls()
            .into_iter()
            .filter_map(|call| match call {
                Call::Refresh(r) => Some(r.what),
                _ => None,
            })
            .collect()
    }
    pub fn reconciles(&self) -> Vec<port::Desired> {
        self.calls()
            .into_iter()
            .filter_map(|call| match call {
                Call::Reconcile(d) => Some(d),
                _ => None,
            })
            .collect()
    }
    pub fn effects(&self) -> Vec<port::Effect> {
        self.calls()
            .into_iter()
            .filter_map(|call| match call {
                Call::Effect(e) => Some(e),
                _ => None,
            })
            .collect()
    }
    /// Calls that reach a provider through `dispatch`, `reconcile`, `effect`, `refresh`,
    /// `finish` or `begin_session`.
    pub fn side_effects(&self) -> usize {
        self.calls().len()
    }
}

// ---------------------------------------------------------------- event builders

pub mod ev {
    use super::*;

    pub fn unit(show_id: u64) -> port::ShowId {
        port::ShowId { id: show_id }
    }
    pub fn presented(id: u64) -> ProviderEvent {
        ProviderEvent::AdsPresented(unit(id))
    }
    pub fn reward(id: u64, unit_id: &str) -> ProviderEvent {
        ProviderEvent::AdsReward(port::AdsRewardEvent {
            id,
            unit_id: unit_id.into(),
        })
    }
    pub fn dismissed(id: u64) -> ProviderEvent {
        ProviderEvent::AdsDismissed(unit(id))
    }
    pub fn surface_cleared(id: u64) -> ProviderEvent {
        ProviderEvent::AdsSurfaceCleared(unit(id))
    }
    pub fn loaded(unit_id: &str) -> ProviderEvent {
        ProviderEvent::AdsLoaded(port::AdUnit {
            format: AdFormat::Rewarded,
            unit_id: unit_id.into(),
        })
    }
    pub fn result(id: u64, outcome: Outcome) -> ProviderEvent {
        ProviderEvent::Result(port::ResultEvent { id, outcome })
    }
    pub fn transaction(store_id: &str, store_product: &str) -> port::StoreTransaction {
        port::StoreTransaction {
            request_id: None,
            store_transaction_id: store_id.into(),
            original_store_transaction_id: None,
            store_product: store_product.into(),
            quantity: 1,
            purchased_utc_ms: 1_790_000_000_000,
            environment: TxEnvironment::Mock,
            verification: Verification::StoreVerified,
            ownership: Ownership::Purchased,
            revoked_utc_ms: None,
            revocation: None,
            revoked_percent_milli: None,
        }
    }
    pub fn purchase(store_id: &str, store_product: &str) -> ProviderEvent {
        ProviderEvent::PurchasesTransaction(transaction(store_id, store_product))
    }
    pub fn finished(store_id: &str, status: FinishStatus) -> ProviderEvent {
        ProviderEvent::PurchasesFinished(port::StoreFinished {
            store_transaction_id: store_id.into(),
            status,
        })
    }
    pub fn finish_failed(store_id: &str, code: &str) -> ProviderEvent {
        ProviderEvent::PurchasesFinishFailed(port::StoreFinishFailed {
            store_transaction_id: store_id.into(),
            code: code.into(),
        })
    }
    pub fn consent_info(status: ConsentState, can_request_ads: bool) -> port::ConsentInfo {
        port::ConsentInfo {
            trigger: port::ConsentTrigger::Update,
            error: None,
            can_request_ads,
            status,
            privacy_options_required: false,
            form_available: false,
            tcf: port::Tcf::default(),
            gpp: port::Gpp::default(),
        }
    }
}

// ---------------------------------------------------------------- fixture game

pub fn fixture_manifest(gather_on_launch: bool) -> PlatformManifest {
    PlatformManifest {
        products: vec![
            Product {
                key: "coin_pack".into(),
                kind: ProductKind::Consumable,
                max_quantity: 10,
            },
            Product {
                key: "remove_wait".into(),
                kind: ProductKind::NonConsumable,
                max_quantity: 1,
            },
            Product {
                key: "vip".into(),
                kind: ProductKind::AutoRenewable,
                max_quantity: 1,
            },
        ],
        placements: vec![
            Placement {
                key: "feast".into(),
                format: AdFormat::Rewarded,
            },
            Placement {
                key: "bonus".into(),
                format: AdFormat::Rewarded,
            },
        ],
        remote_config: vec![
            ConfigKey {
                key: "reward_mult".into(),
                ty: ConfigType::Int { min: 1, max: 10 },
                default: ConfigValue::Int(2),
            },
            ConfigKey {
                key: "boost_cap".into(),
                ty: ConfigType::Big {
                    min: BigNum::from_u64(1),
                    max: BigNum::parse_lenient("1e30").expect("literal"),
                },
                default: ConfigValue::Big(BigNum::from_u64(1_000_000)),
            },
        ],
        config_activation: Activation::Explicit,
        experiments: vec![Experiment {
            key: "offer_layout".into(),
            variants: vec!["a".into(), "b".into()],
            default: "a".into(),
        }],
        analytics: vec![
            AnalyticsEvent {
                name: "level_up".into(),
                params: vec![AnalyticsParam {
                    name: "level".into(),
                    ty: ParamType::Int,
                }],
            },
            AnalyticsEvent {
                name: "big_spend".into(),
                params: vec![AnalyticsParam {
                    name: "amount".into(),
                    ty: ParamType::Big,
                }],
            },
        ],
        user_properties: vec![PropertyDecl {
            name: "tier".into(),
            ty: PropertyType::Enum(vec!["free".into(), "paid".into()]),
        }],
        notification_channels: vec![Channel_ {
            key: "reminders".into(),
            importance: Importance::Default,
        }],
        urls: vec![UrlKey("privacy_policy".into())],
        purchases_require_verification: false,
        consent: ConsentPolicy { gather_on_launch },
    }
}
// `Channel` is also the bindings channel; the manifest's one is imported by this name.
use engine_platform::manifest::Channel as Channel_;

/// Bindings that cover the fixture manifest on both stores.
pub fn fixture_bindings() -> Bindings {
    let mut bindings = Bindings::default();
    for (key, ios, android) in [
        ("coin_pack", "com.fixture.coin_pack", "coin_pack"),
        ("remove_wait", "com.fixture.remove_wait", "remove_wait"),
        ("vip", "com.fixture.vip", "vip"),
    ] {
        bindings.products.insert(
            key.into(),
            ProductBinding {
                ios: Some(ios.into()),
                android: Some(android.into()),
                purchase_option_id: None,
            },
        );
    }
    for (placement, n) in [("feast", 1), ("bonus", 2)] {
        let units = |tag: &str| PlatformUnits {
            dev: Some(format!("ca-app-pub-3940256099942544/{tag}1")),
            lab: Some(format!("ca-app-pub-3940256099942544/{tag}2")),
            panel: Some(format!("ca-app-pub-3940256099942544/{tag}3")),
            internal: Some(format!("ca-app-pub-1111111111111111/{n}00000000{tag}")),
            store: Some(format!("ca-app-pub-1111111111111111/{n}11111111{tag}")),
        };
        bindings.placements.insert(
            placement.into(),
            PlacementBinding {
                ios: units("10"),
                android: units("20"),
            },
        );
    }
    bindings.urls.insert(
        "privacy_policy".into(),
        "https://example.com/privacy".into(),
    );
    bindings
        .notifications
        .channels
        .insert("reminders".into(), "Reminders".into());
    bindings
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Fixture {
    /// Request ids the game asked for and has not yet seen resolved.
    pub asked: Vec<u64>,
    /// Resolved requests, in the order the game took them.
    pub results: Vec<(u64, Outcome)>,
    /// What `drain` took from the inbox, in order.
    pub log: Vec<String>,
}
pub const FIXTURE: &str = "fixture.game@1";

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Coins {
    pub coins: u64,
}
pub const COINS: &str = "fixture.coins@1";

fn validate_coins(value: &Coins) -> Result<(), String> {
    if value.coins <= 1_000_000_000 {
        Ok(())
    } else {
        Err("coins out of range".into())
    }
}
fn capture_coins(world: &EngineWorld) -> Result<Coins, String> {
    world
        .resource::<Coins>()
        .cloned()
        .ok_or_else(|| "coins are not registered".into())
}
fn resume_coins(value: &Coins) -> Result<ProgressResources, String> {
    let mut resources = ProgressResources::new();
    resources.insert(COINS, value.clone())?;
    Ok(resources)
}

pub const ACTIONS: [&str; 16] = [
    "boom",
    "hold",
    "ask_feast",
    "ask_bonus",
    "buy_pack",
    "buy_remove",
    "restore",
    "gather",
    "refresh_catalog",
    "fetch_config",
    "flush",
    "drain",
    "plan",
    "props",
    "event_level",
    "event_big",
];

pub fn scene() -> Scene {
    Scene {
        schema_version: 1,
        id: SCENE.into(),
        label: "Host fixture".into(),
        entities: BTreeMap::from([(
            OWNER.into(),
            EntityDef {
                label: "Owner".into(),
                parent: None,
                components: BTreeMap::new(),
            },
        )]),
    }
}

/// The generic monetized fixture game.
pub fn fixture_builder(gather_on_launch: bool) -> EngineBuilder {
    let mut builder = EngineBuilder::new();
    for action in ACTIONS {
        builder
            .register_action(action, "Host fixture action", 0., 1.)
            .expect("action");
    }
    builder.enable_player_controls("pause").expect("pause");
    builder
        .register_resource(FIXTURE, Fixture::default(), |_| Ok(()))
        .expect("fixture resource");
    builder
        .register_resource(COINS, Coins::default(), validate_coins)
        .expect("coins resource");
    builder
        .register_progress(
            ProgressContract::new::<Coins>(
                "games.host-fixture",
                1,
                json!({"type": "object", "version": 1}),
                validate_coins,
                capture_coins,
                resume_coins,
            )
            .expect("contract"),
        )
        .expect("progress contract");
    engine_platform::install(&mut builder, fixture_manifest(gather_on_launch)).expect("install");
    builder
        .add_system(SystemDescriptor::new("fixture.host_game"), |world, tick| {
            game_system(world, &tick.input)
        })
        .expect("game system");
    builder
}

fn game_system(world: &mut EngineWorld, input: &InputState) -> Result<(), String> {
    let pressed = |name: &str| input.action(name) > 0.;
    let mut asked = Vec::new();
    let mut ask = |world: &mut EngineWorld, request: PlatformRequest| {
        if let Ok(id) = api::request(world, request, None) {
            asked.push(id.0);
        }
    };
    let ad = |placement: &str| PlatformRequest::AdsShow {
        format: AdFormat::Rewarded,
        placement: placement.into(),
    };
    if pressed("ask_feast") {
        ask(world, ad("feast"));
    }
    if pressed("ask_bonus") {
        ask(world, ad("bonus"));
    }
    if pressed("buy_pack") {
        ask(
            world,
            PlatformRequest::PurchasesBuy {
                product: "coin_pack".into(),
                quantity: 1,
            },
        );
    }
    if pressed("buy_remove") {
        ask(
            world,
            PlatformRequest::PurchasesBuy {
                product: "remove_wait".into(),
                quantity: 1,
            },
        );
    }
    if pressed("restore") {
        ask(world, PlatformRequest::PurchasesRestore {});
    }
    if pressed("gather") {
        ask(world, PlatformRequest::ConsentGather {});
    }
    if pressed("refresh_catalog") {
        ask(world, PlatformRequest::PurchasesRefreshCatalog {});
    }
    if pressed("fetch_config") {
        ask(world, PlatformRequest::RemoteConfigFetch {});
    }
    if pressed("flush") {
        ask(
            world,
            PlatformRequest::PersistenceFlush {
                reason: "fixture".into(),
            },
        );
    }
    if pressed("plan") {
        let now = api::now(world).map_or(0, |now| now.utc_ms);
        let plan = vec![PlanEntry {
            key: "daily".into(),
            fire: Fire::At {
                utc_ms: now + 3_600_000,
            },
            window_min: 5,
            channel: "reminders".into(),
            title: "Come back".into(),
            body: "Your feast is ready".into(),
            thread: None,
        }];
        api::set_notification_plan(world, plan).map_err(|e| format!("{e:?}"))?;
    }
    if pressed("props") {
        let values = BTreeMap::from([("tier".to_string(), "free".to_string())]);
        api::set_user_properties(world, values).map_err(|e| format!("{e:?}"))?;
    }
    if pressed("event_level") {
        api::emit(
            world,
            Effect::AnalyticsEvent {
                name: "level_up".into(),
                params: BTreeMap::from([("level".into(), json!(3))]),
            },
        )
        .map_err(|e| format!("{e:?}"))?;
    }
    if pressed("event_big") {
        api::emit(
            world,
            Effect::AnalyticsEvent {
                name: "big_spend".into(),
                params: BTreeMap::from([("amount".into(), json!("1e12"))]),
            },
        )
        .map_err(|e| format!("{e:?}"))?;
    }
    if pressed("boom") {
        return Err("boom".into());
    }
    // Take every resolved request the game asked for.
    let mut ids = world
        .resource::<Fixture>()
        .map_or_else(Vec::new, |f| f.asked.clone());
    ids.append(&mut asked);
    let mut results = Vec::new();
    if !pressed("hold") {
        ids.retain(|id| match api::take_result(world, RequestId(*id)) {
            Some(outcome) => {
                results.push((*id, outcome));
                false
            }
            None => true,
        });
    }
    let mut log = Vec::new();
    let mut coins = 0;
    if pressed("drain") {
        for item in api::take_inbox(world) {
            match item {
                InboxItem::Grant(Grant::AdReward { placement, .. }) => {
                    coins += 10;
                    log.push(format!("reward:{placement}"));
                }
                InboxItem::Grant(Grant::Purchase {
                    product,
                    product_kind,
                    quantity,
                    ..
                }) => {
                    if product_kind == ProductKind::Consumable {
                        coins += 100 * u64::from(quantity);
                    }
                    log.push(format!("purchase:{product}x{quantity}"));
                }
                InboxItem::EntitlementChanged { product, state } => {
                    log.push(format!("entitlement:{product}:{state:?}"));
                }
                InboxItem::TransactionRevoked { transaction_id, .. } => {
                    log.push(format!("revoked:{transaction_id}"));
                }
            }
        }
    }
    let fixture = world.resource_mut::<Fixture>().ok_or("fixture")?;
    fixture.asked = ids;
    fixture.results.append(&mut results);
    fixture.log.append(&mut log);
    if coins > 0 {
        world.resource_mut::<Coins>().ok_or("coins")?.coins += coins;
    }
    Ok(())
}

// --------------------------------------------------------------------- rig

pub fn engine(gather_on_launch: bool) -> Engine {
    fixture_builder(gather_on_launch)
        .build(scene(), 1)
        .expect("fixture engine")
}

pub fn app_info() -> AppInfo {
    AppInfo {
        app_version: "1.2.3".into(),
        build: 42,
        os: "17.0".into(),
        device_class: DeviceClass::Phone,
        locale: "en-US".into(),
        test_mode: false,
    }
}

pub fn config(platform: Platform) -> HostConfig {
    HostConfig {
        mode: HostMode::Live,
        platform,
        channel: Channel::Lab,
        profile: Profile::Dev,
        budget_messages: 8,
        bindings: fixture_bindings(),
        app: app_info(),
        entropy: ENTROPY,
    }
}

pub fn launch() -> LaunchInfo {
    LaunchInfo {
        cold: true,
        from_notification: None,
        previous_exit: PreviousExit::Clean,
        adopted_cloud: false,
    }
}

pub fn clock(utc_ms: u64, monotonic_ms: u64) -> ClockSample {
    ClockSample {
        utc_ms,
        utc_offset_min: 0,
        monotonic_ms,
        boot: Some(Uuid::from_u128(0xb007)),
        trust: Trust::Device,
    }
}

/// An engine, a driver around it and the script that plays its provider.
pub struct Rig {
    pub engine: Engine,
    pub host: PlatformHost,
    pub script: ScriptHandle,
    /// The host clock, advanced 16 ms per step.
    pub ms: u64,
    /// The platform messages the host appended to the last step's lane.
    pub lane: Vec<InputMessage>,
    /// The journal bytes of the last write the rig persisted.
    pub saved_journal: Option<Vec<u8>>,
    pub steps_ok: u64,
    /// The version of a write taken with `journal_json` and not yet confirmed.
    pub pending_write: Option<u64>,
    /// Every platform message any step carried, in order.
    pub carried: Vec<Decoded>,
}

impl Rig {
    pub fn new(platform: Platform) -> Rig {
        Rig::with(config(platform), None, engine(false))
    }
    /// A rig whose host has had its launch set reported (empty): the compaction gate opens
    /// at `attach`.
    pub fn with(cfg: HostConfig, journal: Option<Vec<u8>>, engine: Engine) -> Rig {
        let mut rig = Rig::without_launch_set(cfg, journal, engine);
        rig.host.restorable_slots(&[]).expect("restorable_slots");
        rig
    }
    /// A rig that has not called `restorable_slots`: nothing compacts until it does.
    pub fn without_launch_set(cfg: HostConfig, journal: Option<Vec<u8>>, engine: Engine) -> Rig {
        let (provider, script) = ScriptProvider::new();
        let host = PlatformHost::new(cfg, journal.clone(), Box::new(provider)).expect("host");
        Rig {
            engine,
            host,
            script,
            ms: 1_000,
            lane: Vec::new(),
            saved_journal: journal,
            steps_ok: 0,
            pending_write: None,
            carried: Vec::new(),
        }
    }
    /// A host with a clock sample and environment already reported, attached.
    pub fn attached(platform: Platform) -> Rig {
        let mut rig = Rig::new(platform);
        rig.start();
        rig
    }
    /// Report the host-core facts, answer the consent update, attach, then step until the
    /// queue drains.
    pub fn start(&mut self) {
        self.start_with(ev::consent_info(ConsentState::NotRequired, true));
    }
    /// [`Rig::start`] with `info` as the answer to the attach's consent update.
    pub fn start_with(&mut self, info: engine_platform_host::port::ConsentInfo) {
        self.begin_with(info);
        self.settle();
    }
    /// [`Rig::start`] without the settle: facts, the consent answer and `attach`.
    pub fn begin(&mut self) {
        self.begin_with(ev::consent_info(ConsentState::NotRequired, true));
    }
    fn begin_with(&mut self, info: engine_platform_host::port::ConsentInfo) {
        self.script
            .queue(ProviderEvent::ConsentInfo(Box::new(info)));
        self.host
            .host_fact(HostFact::Clock(clock(1_790_000_000_000, 5_000)));
        self.host.host_fact(HostFact::Environment(HostEnvironment {
            reduce_motion: false,
            text_scale_percent: 100,
            low_power: false,
        }));
        self.attach();
    }
    pub fn attach(&mut self) {
        self.host
            .attach(self.engine.world(), launch())
            .expect("attach");
    }
    /// One host frame: `before_step`, the engine step, then `after_step` (or
    /// `step_failed` when the engine refused the step).
    pub fn step(&mut self, actions: &[&str]) -> Result<(), String> {
        self.ms += 16;
        let mut input = InputState {
            actions: actions.iter().map(|a| ((*a).to_owned(), 1.)).collect(),
            messages: Vec::new(),
        };
        self.host
            .before_step(self.engine.world(), &mut input, self.ms)
            .map_err(|e| e.to_string())?;
        self.lane = input.messages.clone();
        let lane_decoded = self.lane_messages();
        match self.engine.step(input) {
            Ok(()) => {
                self.steps_ok += 1;
                self.carried.extend(lane_decoded);
                self.host
                    .after_step(self.engine.world(), self.ms)
                    .map_err(|e| e.to_string())
            }
            Err(error) => {
                self.host.step_failed();
                Err(error)
            }
        }
    }
    pub fn tick(&mut self) {
        self.step(&[]).expect("step");
    }
    pub fn ticks(&mut self, n: usize) {
        for _ in 0..n {
            self.tick();
        }
    }
    /// Advance the host clock without stepping.
    pub fn wait(&mut self, ms: u64) {
        self.ms += ms;
    }
    /// `pump` at the current clock plus 16 ms.
    pub fn pump(&mut self) {
        self.ms += 16;
        self.host.pump(self.engine.world(), self.ms).expect("pump");
    }
    /// The journal image the driver would write now, decoded.
    pub fn journal_json(&mut self) -> Option<Value> {
        let write = self.host.take_journal_write()?;
        let value = serde_json::from_slice(&write.bytes).expect("journal json");
        self.pending_write = Some(write.version);
        Some(value)
    }
    /// Step until two consecutive steps carry no platform message.
    pub fn settle(&mut self) {
        let mut quiet = 0;
        for _ in 0..64 {
            self.persist();
            self.tick();
            quiet = if self.lane.is_empty() { quiet + 1 } else { 0 };
            if quiet >= 2 {
                return;
            }
        }
        panic!("the driver never went quiet: {:?}", self.lane_kinds());
    }
    /// Take the pending journal write, write it and confirm it. `true` when one existed.
    pub fn persist(&mut self) -> bool {
        match self.host.take_journal_write() {
            Some(write) => {
                self.saved_journal = Some(write.bytes);
                self.host.journal_persisted(write.version);
                true
            }
            None => false,
        }
    }
    /// The kinds of the platform messages in the last step's lane.
    pub fn lane_kinds(&self) -> Vec<String> {
        self.lane
            .iter()
            .filter_map(|m| {
                m.payload
                    .get("kind")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
            .collect()
    }
    /// The decoded platform messages of the last lane.
    pub fn lane_messages(&self) -> Vec<Decoded> {
        self.lane
            .iter()
            .map(|m| engine_platform::wire::decode(m).expect("lane decodes"))
            .collect()
    }
    /// The seqs of every ad reward any successful step carried.
    pub fn carried_rewards(&self) -> Vec<u64> {
        self.carried
            .iter()
            .filter(|m| m.message.kind() == HostKind::AdsReward)
            .filter_map(|m| m.seq)
            .collect()
    }
    pub fn fixture(&self) -> &Fixture {
        self.engine.world().resource::<Fixture>().expect("fixture")
    }
    pub fn coins(&self) -> u64 {
        self.engine
            .world()
            .resource::<Coins>()
            .expect("coins")
            .coins
    }
    pub fn view(&self) -> engine_platform::PlatformView<'_> {
        engine_platform::view(self.engine.world()).expect("platform view")
    }
    pub fn durable(&self) -> DurableView {
        durable_view(self.engine.world()).expect("durable view")
    }
    /// A durable progress save of the current world: capture it (proving the commit barrier
    /// can fire) and report its view.
    pub fn commit(&mut self, slot: u8) {
        self.engine
            .capture_progress("fixture")
            .expect("progress capture");
        let view = self.durable();
        self.host.committed(&[(slot, &view)]).expect("committed");
    }
}

/// One complete rewarded show: asked, presented, rewarded, dismissed; the reward is
/// persisted and granted, and the game drains it. Returns the show's request id.
pub fn earn_reward(rig: &mut Rig) -> u64 {
    rig.step(&["ask_feast"]).unwrap();
    let id = rig.script.dispatches().last().expect("dispatch").id;
    let unit = rig.script.dispatches().last().unwrap().params["unit_id"]
        .as_str()
        .unwrap()
        .to_owned();
    rig.script.queue(ev::presented(id));
    rig.script.queue(ev::reward(id, &unit));
    rig.script.queue(ev::dismissed(id));
    rig.tick();
    rig.persist();
    rig.tick();
    rig.step(&["drain"]).unwrap();
    rig.tick();
    id
}

/// The fixture engine restored from `save` (the restore path of `DeviceLife`: prepare, then
/// build with the prepared resources).
pub fn engine_from_progress(save: &ProgressSave) -> Engine {
    let builder = fixture_builder(false);
    let prepared = builder.prepare_progress(save).expect("prepare progress");
    builder
        .build_with_resources(scene(), u64::from(save.seed), prepared.resource_seeds)
        .expect("restore from progress")
}

/// A fresh fixture engine whose ledger holds a mark of `mark` for `instance`, made the way
/// a restored save would carry it: a session start, then a floor.
pub fn engine_with_mark(instance: Uuid, mark: u64) -> Engine {
    let mut engine = engine(false);
    let session = Uuid::from_u128(0xfeed);
    let input = |m: Vec<InputMessage>| InputState {
        actions: BTreeMap::new(),
        messages: m,
    };
    let info = SessionInfo {
        instance,
        platform: Platform::Mock,
        app_version: "1".into(),
        build: 1,
        os: "os".into(),
        device_class: DeviceClass::Phone,
        locale: "en".into(),
        test_mode: false,
        capabilities: BTreeMap::new(),
        launch: Launch {
            cold: true,
            from_notification: None,
            previous_exit: PreviousExit::Clean,
            adopted_cloud: None,
        },
    };
    engine
        .step(input(vec![
            HostMessage::Session(info).to_input_message(session, None),
        ]))
        .expect("session");
    engine
        .step(input(vec![
            HostMessage::JournalFloor(JournalFloor {
                instance,
                seq: mark,
            })
            .to_input_message(session, None),
        ]))
        .expect("floor");
    engine
}
