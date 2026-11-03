//! Shared fixture and seeded lanes for tests and the native/Wasm admission parity example.
//!
//! * [`shaped_manifest`] builds a generic idle-game-shaped manifest of any size, with
//!   generic names.
//! * [`builder`] / [`engine`] build a minimal game: the platform plugin plus a driver
//!   system that turns actions into `api` calls and logs the results.
//! * [`generate`] makes a seeded lane that mixes valid envelopes of **every** host kind
//!   with garbage; [`garbage`] makes one garbage case with the receipt code it must yield.
//! * [`document`] runs lanes and renders the parity document: per-step canonical hash of
//!   `engine.platform@1` plus the canonical hash of the final checkpoint's tick, seed and
//!   resources.
//!
//! Everything here is integer-only and driven by `RandomStream`, so native and Wasm
//! generate the same lanes.
#![allow(dead_code)]
use engine_core::progress::{ProgressContract, ProgressResources};
use engine_core::{
    Engine, EngineBuilder, EngineWorld, InputMessage, InputState, SystemDescriptor, canonical_hash,
    host_channels::HOST_ENTITY, random::RandomStream,
};
use engine_model::{EntityDef, Scene};
use engine_numeric::BigNum;
use engine_platform::api;
use engine_platform::manifest::*;
use engine_platform::state::PlatformState;
use engine_platform::wire::*;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use uuid::Uuid;

pub const OWNER: &str = "ca000000-0000-4000-8000-000000000001";
pub const SCENE: &str = "ca000000-0000-4000-8000-0000000000ff";
pub const PARITY_SEEDS: [u64; 3] = [11, 22, 33];
pub const PARITY_STEPS: usize = 600;

/// Actions the driver system understands.
pub const ACTIONS: [&str; 13] = [
    "ask_ad",
    "ask_ad_owned",
    "ask_buy",
    "ask_restore",
    "ask_flush",
    "abandon",
    "take",
    "haptic",
    "event",
    "inbox",
    "plan",
    "props",
    "despawn_owner",
];

// ------------------------------------------------------------------ manifests

/// Counts for [`shaped_manifest`].
#[derive(Clone, Copy, Debug)]
pub struct Shape {
    pub products: usize,
    pub placements: usize,
    pub config_keys: usize,
    pub experiments: usize,
    pub events: usize,
    pub params: usize,
    pub properties: usize,
    pub channels: usize,
    pub urls: usize,
}

/// A generic manifest of the given shape: non-consumable products, rewarded placements,
/// config keys cycling through every type, experiments of three variants, events with
/// mixed parameter types, enum user properties, channels and URL keys.
pub fn shaped_manifest(shape: Shape) -> PlatformManifest {
    let name = |prefix: &str, n: usize| format!("{prefix}_{n:02}");
    let one_to = BigNum::from_u64(1);
    let big_max = BigNum::parse_lenient("1e30").expect("literal");
    PlatformManifest {
        products: (0..shape.products)
            .map(|n| Product {
                key: name("product", n),
                kind: ProductKind::NonConsumable,
                max_quantity: 1,
            })
            .collect(),
        placements: (0..shape.placements)
            .map(|n| Placement {
                key: name("place", n),
                format: AdFormat::Rewarded,
            })
            .collect(),
        remote_config: (0..shape.config_keys)
            .map(|n| {
                let (ty, default) = match n % 5 {
                    0 => (ConfigType::Bool, ConfigValue::Bool(false)),
                    1 => (ConfigType::Int { min: 0, max: 1000 }, ConfigValue::Int(10)),
                    2 => (
                        ConfigType::Number { min: 0., max: 100. },
                        ConfigValue::Number(1.5),
                    ),
                    3 => (
                        ConfigType::Text {
                            max_len: 16,
                            allowed: Some(vec!["alpha".into(), "beta".into()]),
                        },
                        ConfigValue::Text("alpha".into()),
                    ),
                    _ => (
                        ConfigType::Big {
                            min: one_to,
                            max: big_max,
                        },
                        ConfigValue::Big(BigNum::from_u64(1_000_000)),
                    ),
                };
                ConfigKey {
                    key: name("cfg", n),
                    ty,
                    default,
                }
            })
            .collect(),
        config_activation: Activation::Explicit,
        experiments: (0..shape.experiments)
            .map(|n| Experiment {
                key: name("exp", n),
                variants: vec!["control".into(), "left".into(), "right".into()],
                default: "control".into(),
            })
            .collect(),
        analytics: (0..shape.events)
            .map(|n| AnalyticsEvent {
                name: name("event", n),
                params: (0..shape.params)
                    .map(|p| AnalyticsParam {
                        name: name("param", p),
                        ty: match p % 6 {
                            0 => ParamType::Bool,
                            1 => ParamType::Int,
                            2 => ParamType::Number,
                            3 => ParamType::Enum(vec!["one".into(), "two".into()]),
                            4 => ParamType::Text { max: 16 },
                            _ => ParamType::Big,
                        },
                    })
                    .collect(),
            })
            .collect(),
        user_properties: (0..shape.properties)
            .map(|n| PropertyDecl {
                name: name("prop", n),
                ty: PropertyType::Enum(vec!["free".into(), "paid".into()]),
            })
            .collect(),
        notification_channels: (0..shape.channels)
            .map(|n| Channel {
                key: name("chan", n),
                importance: Importance::Default,
            })
            .collect(),
        urls: (0..shape.urls).map(|n| UrlKey(name("url", n))).collect(),
        purchases_require_verification: false,
        consent: ConsentPolicy {
            gather_on_launch: true,
        },
    }
}

/// The small fixture manifest the lanes use: two products, two placements, five config
/// keys (one of each type), one experiment, two events, one property, two channels, two
/// urls.
pub fn fixture_manifest() -> PlatformManifest {
    PlatformManifest {
        products: vec![
            Product {
                key: "remove_wait".into(),
                kind: ProductKind::NonConsumable,
                max_quantity: 1,
            },
            Product {
                key: "coin_pack".into(),
                kind: ProductKind::Consumable,
                max_quantity: 10,
            },
        ],
        placements: vec![
            Placement {
                key: "feast".into(),
                format: AdFormat::Rewarded,
            },
            Placement {
                key: "bonus".into(),
                format: AdFormat::Interstitial,
            },
        ],
        remote_config: vec![
            ConfigKey {
                key: "reward_mult".into(),
                ty: ConfigType::Int { min: 1, max: 10 },
                default: ConfigValue::Int(2),
            },
            ConfigKey {
                key: "show_tips".into(),
                ty: ConfigType::Bool,
                default: ConfigValue::Bool(true),
            },
            ConfigKey {
                key: "ad_cooldown".into(),
                ty: ConfigType::Number { min: 0., max: 100. },
                default: ConfigValue::Number(30.),
            },
            ConfigKey {
                key: "theme".into(),
                ty: ConfigType::Text {
                    max_len: 16,
                    allowed: Some(vec!["light".into(), "dark".into()]),
                },
                default: ConfigValue::Text("light".into()),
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
            variants: vec!["a".into(), "b".into(), "c".into()],
            default: "a".into(),
        }],
        analytics: vec![
            AnalyticsEvent {
                name: "level_up".into(),
                params: vec![
                    AnalyticsParam {
                        name: "level".into(),
                        ty: ParamType::Int,
                    },
                    AnalyticsParam {
                        name: "source".into(),
                        ty: ParamType::Enum(vec!["ad".into(), "gift".into()]),
                    },
                ],
            },
            AnalyticsEvent {
                name: "ad_shown".into(),
                params: vec![AnalyticsParam {
                    name: "placement".into(),
                    ty: ParamType::Enum(vec!["feast".into(), "bonus".into()]),
                }],
            },
        ],
        user_properties: vec![PropertyDecl {
            name: "tier".into(),
            ty: PropertyType::Enum(vec!["free".into(), "paid".into()]),
        }],
        notification_channels: vec![
            Channel {
                key: "reminders".into(),
                importance: Importance::Default,
            },
            Channel {
                key: "offers".into(),
                importance: Importance::High,
            },
        ],
        urls: vec![UrlKey("privacy_policy".into()), UrlKey("terms".into())],
        purchases_require_verification: false,
        consent: ConsentPolicy {
            gather_on_launch: false,
        },
    }
}

// ------------------------------------------------------------------- fixture

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Driver {
    /// The id of the most recent successful request.
    pub last: u64,
    pub log: Vec<String>,
}

/// The game's own durable progress in the fixture: a monetized game must register a
/// `ProgressContract` (`platform_progress_contract_required`), and its capture is what
/// carries the platform section.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FixtureProgress {
    pub coins: u32,
}
pub const PROGRESS_RESOURCE: &str = "fixture.progress@1";

fn validate_progress(value: &FixtureProgress) -> Result<(), String> {
    if value.coins <= 1_000_000 {
        Ok(())
    } else {
        Err("coins out of range".into())
    }
}
fn capture_progress(world: &EngineWorld) -> Result<FixtureProgress, String> {
    world
        .resource::<FixtureProgress>()
        .cloned()
        .ok_or_else(|| "fixture progress is not registered".into())
}
fn resume_progress(value: &FixtureProgress) -> Result<ProgressResources, String> {
    let mut resources = ProgressResources::new();
    resources.insert(PROGRESS_RESOURCE, value.clone())?;
    Ok(resources)
}
/// The fixture's progress contract.
pub fn progress_contract() -> ProgressContract {
    ProgressContract::new::<FixtureProgress>(
        "games.platform-fixture",
        1,
        json!({"type": "object", "version": 1}),
        validate_progress,
        capture_progress,
        resume_progress,
    )
    .expect("fixture progress contract")
}

pub fn scene() -> Scene {
    Scene {
        schema_version: 1,
        id: SCENE.into(),
        label: "Platform fixture".into(),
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

fn note(driver: &mut Driver, entry: String) {
    driver.log.push(entry);
    if driver.log.len() > 16 {
        driver.log.remove(0);
    }
}

/// The platform plugin on a minimal game whose driver system turns [`ACTIONS`] into API
/// calls.
pub fn builder(manifest: PlatformManifest) -> EngineBuilder {
    let mut builder = EngineBuilder::new();
    for action in ACTIONS {
        builder
            .register_action(action, "Platform fixture action", 0., 1.)
            .expect("action");
    }
    builder
        .register_resource("fixture.platform_driver@1", Driver::default(), |_| Ok(()))
        .expect("driver resource");
    builder
        .register_resource(
            PROGRESS_RESOURCE,
            FixtureProgress::default(),
            validate_progress,
        )
        .expect("progress resource");
    builder
        .register_progress(progress_contract())
        .expect("progress contract");
    engine_platform::install(&mut builder, manifest).expect("install");
    builder
        .add_system(
            SystemDescriptor::new("fixture.platform_driver"),
            |world, tick| {
                let pressed = |name: &str| tick.input.action(name) > 0.;
                let mut entries = Vec::new();
                let mut last = None;
                let ask = |world: &mut engine_core::EngineWorld,
                       request: PlatformRequest,
                       owner: Option<&engine_core::deferred_commands::EntityLifetime>| {
                api::request(world, request, owner)
            };
                let ad = || PlatformRequest::AdsShow {
                    format: AdFormat::Rewarded,
                    placement: "feast".into(),
                };
                let mut record = |result: Result<engine_platform::state::RequestId, _>| match result
                {
                    Ok(id) => last = Some(id.0),
                    Err(error) => entries.push(format!("request {error:?}")),
                };
                if pressed("ask_ad") {
                    record(ask(world, ad(), None));
                }
                if pressed("ask_ad_owned") {
                    let owner = world.entity_lifetime(OWNER);
                    record(ask(world, ad(), owner.as_ref()));
                }
                if pressed("ask_buy") {
                    record(ask(
                        world,
                        PlatformRequest::PurchasesBuy {
                            product: "remove_wait".into(),
                            quantity: 1,
                        },
                        None,
                    ));
                }
                if pressed("ask_restore") {
                    record(ask(world, PlatformRequest::PurchasesRestore {}, None));
                }
                if pressed("ask_flush") {
                    record(ask(
                        world,
                        PlatformRequest::PersistenceFlush {
                            reason: "lane".into(),
                        },
                        None,
                    ));
                }
                let previous = world.resource::<Driver>().map_or(0, |driver| driver.last);
                if let Some(id) = last {
                    world.resource_mut::<Driver>().ok_or("driver")?.last = id;
                }
                let target = api_id(last.unwrap_or(previous));
                if pressed("abandon") {
                    entries.push(format!("abandon {}", api::abandon(world, target)));
                }
                if pressed("take") {
                    let outcome = api::take_result(world, target);
                    entries.push(format!(
                        "take {}",
                        serde_json::to_string(&outcome).unwrap_or_default()
                    ));
                }
                if pressed("despawn_owner") {
                    entries.push(format!(
                        "despawn {:?}",
                        world.despawn(OWNER).map(|gone| gone.len())
                    ));
                }
                if pressed("haptic") {
                    let result = api::emit(
                        world,
                        Effect::HapticsPlay {
                            pattern: HapticPattern::Selection,
                        },
                    );
                    entries.push(format!("haptic {result:?}"));
                }
                if pressed("event") {
                    let result = api::emit(
                        world,
                        Effect::AnalyticsEvent {
                            name: "ad_shown".into(),
                            params: BTreeMap::from([("placement".into(), json!("feast"))]),
                        },
                    );
                    entries.push(format!("event {result:?}"));
                }
                if pressed("inbox") {
                    entries.push(format!("inbox {}", api::take_inbox(world).len()));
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
                    entries.push(format!(
                        "plan {:?}",
                        api::set_notification_plan(world, plan)
                    ));
                }
                if pressed("props") {
                    let values = BTreeMap::from([("tier".to_string(), "free".to_string())]);
                    entries.push(format!(
                        "props {:?}",
                        api::set_user_properties(world, values)
                    ));
                }
                if !entries.is_empty() {
                    let driver = world.resource_mut::<Driver>().ok_or("driver")?;
                    for entry in entries {
                        note(driver, entry);
                    }
                }
                Ok(())
            },
        )
        .expect("driver system");
    builder
}

fn api_id(id: u64) -> engine_platform::state::RequestId {
    engine_platform::state::RequestId(id)
}

pub fn engine(manifest: PlatformManifest) -> Engine {
    builder(manifest).build(scene(), 1).expect("engine")
}

pub fn state(engine: &Engine) -> &PlatformState {
    engine
        .world()
        .resource::<PlatformState>()
        .expect("platform state")
}

pub fn state_hash(engine: &Engine) -> String {
    canonical_hash(state(engine)).expect("hash")
}

// ---------------------------------------------------------------- lane helpers

pub fn uuid_from(rng: &mut RandomStream) -> Uuid {
    let mut value = 0u128;
    for _ in 0..4 {
        value = (value << 32) | u128::from(rng.next_u32());
    }
    Uuid::from_u128(value)
}

fn below(rng: &mut RandomStream, upper: u32) -> u32 {
    rng.next_u32() % upper.max(1)
}

pub fn input(messages: Vec<InputMessage>, actions: &[&str]) -> InputState {
    InputState {
        actions: actions
            .iter()
            .map(|name| ((*name).to_owned(), 1.))
            .collect(),
        messages,
    }
}

pub fn session_info(instance: Uuid, unavailable: &[Service]) -> SessionInfo {
    SessionInfo {
        instance,
        platform: Platform::Mock,
        app_version: "1.0.0".into(),
        build: 7,
        os: "test 1".into(),
        device_class: DeviceClass::Phone,
        locale: "en-US".into(),
        test_mode: true,
        capabilities: Service::ALL
            .iter()
            .map(|service| {
                let down = unavailable.contains(service);
                (
                    *service,
                    CapabilityInfo {
                        available: !down,
                        reason: down.then_some(UnsupportedReason::TestLab),
                    },
                )
            })
            .collect(),
        launch: Launch {
            cold: true,
            from_notification: None,
            previous_exit: PreviousExit::Clean,
            adopted_cloud: None,
        },
    }
}

pub fn clock_sample(utc_ms: u64, monotonic_ms: u64, trust: Trust) -> ClockSample {
    ClockSample {
        utc_ms,
        utc_offset_min: -420,
        monotonic_ms,
        boot: Some(Uuid::from_u128(0xb007)),
        trust,
    }
}

/// A whole lane message for `message` in `session`.
pub fn message(
    message: &HostMessage,
    session: Uuid,
    granting: Option<(Uuid, u64)>,
) -> InputMessage {
    message.to_input_message(session, granting)
}

// ------------------------------------------------------------------- garbage

fn envelope(kind: &str, session: Uuid, data: Value) -> Value {
    json!({"v": 1, "session": session, "kind": kind, "data": data})
}

/// One garbage case and the receipt code it must yield. `current` is the session the
/// stale case must differ from.
pub fn garbage(rng: &mut RandomStream, current: Uuid) -> (InputMessage, ReceiptCode) {
    let session = uuid_from(rng);
    let stale = uuid_from(rng);
    let stale = if stale == current {
        Uuid::from_u128(1)
    } else {
        stale
    };
    let malformed = ReceiptCode::Malformed;
    let (payload, code) = match below(rng, 31) {
        0 => (Value::Null, malformed),
        1 => (json!([1, 2, 3]), malformed),
        2 => (json!("{\"v\":1,\"kind\":\"host.ready\""), malformed),
        3 => (json!(12345), malformed),
        4 => (json!({}), malformed),
        5 => (
            json!({"v": 1, "session": session, "kind": "host.ready"}),
            malformed,
        ),
        6 => (json!({"v": 1, "session": session, "data": {}}), malformed),
        7 => (
            json!({"v": 2, "session": session, "kind": "host.ready", "data": {}}),
            malformed,
        ),
        8 => (
            json!({"v": "1", "session": session, "kind": "host.ready", "data": {}}),
            malformed,
        ),
        9 => (
            json!({"v": 1, "session": 7, "kind": "host.ready", "data": {}}),
            malformed,
        ),
        10 => (
            json!({"v": 1, "session": "not-a-uuid", "kind": "host.ready", "data": {}}),
            malformed,
        ),
        11 => (
            json!({"v": 1, "session": session, "kind": "host.ready", "data": {}, "extra": 1}),
            malformed,
        ),
        12 => (envelope("nope.kind", session, json!({})), malformed),
        13 => (
            envelope("host.deeplink", session, json!({"url": "x"})),
            malformed,
        ),
        14 => (
            json!({"v": 1, "session": session, "kind": 5, "data": {}}),
            malformed,
        ),
        15 => (envelope("host.ready", session, json!("data")), malformed),
        16 => (envelope("host.ready", session, json!([])), malformed),
        17 => (envelope("host.ready", session, json!({"x": 1})), malformed),
        18 => (
            envelope(
                "host.update",
                session,
                json!({"required": "yes", "recommended": false, "min_build": 1, "recommended_build": 1}),
            ),
            malformed,
        ),
        19 => (
            envelope(
                "clock.sample",
                session,
                json!({"utc_ms": -5, "utc_offset_min": 0, "monotonic_ms": 1, "trust": "device"}),
            ),
            malformed,
        ),
        20 => (
            envelope(
                "clock.sample",
                session,
                json!({"utc_ms": 1.5, "utc_offset_min": 0, "monotonic_ms": 1, "trust": "device"}),
            ),
            malformed,
        ),
        21 => (
            envelope(
                "host.environment",
                session,
                json!({"reduce_motion": false, "text_scale_percent": 100, "low_power": false, "pad": "x".repeat(17 * 1024)}),
            ),
            ReceiptCode::Oversize,
        ),
        22 => (
            json!({"v": 1, "session": session, "kind": "clock.sample", "instance": session, "data":
                {"utc_ms": 1, "utc_offset_min": 0, "monotonic_ms": 1, "trust": "device"}}),
            malformed,
        ),
        23 => (
            envelope("ads.reward", session, json!({"placement": "feast"})),
            malformed,
        ),
        24 => (
            json!({"v": 1, "session": session, "kind": "ads.reward", "instance": session, "seq": 0,
                "data": {"placement": "feast"}}),
            malformed,
        ),
        25 => (
            json!({"v": 1, "session": session, "kind": "ads.reward", "instance": session, "seq": 1.5,
                "data": {"placement": "feast"}}),
            malformed,
        ),
        26 => (
            envelope("host.ready", stale, json!({})),
            ReceiptCode::StaleSession,
        ),
        27 => (
            envelope(
                "host.environment",
                session,
                json!({"reduce_motion": false, "text_scale_percent": 10, "low_power": false}),
            ),
            malformed,
        ),
        28 => (
            envelope(
                "request.result",
                session,
                json!({"request": 1, "outcome": {"status": "nope"}}),
            ),
            malformed,
        ),
        29 => (
            envelope(
                "clock.sample",
                stale,
                json!({"utc_ms": 1, "utc_offset_min": 0, "monotonic_ms": 1, "trust": "device"}),
            ),
            ReceiptCode::StaleSession,
        ),
        _ => (
            envelope(
                "request.result",
                stale,
                json!({"request": 1, "outcome": {"status": "abandoned"}}),
            ),
            ReceiptCode::StaleSession,
        ),
    };
    (
        InputMessage {
            channel: engine_platform::PLATFORM_CHANNEL.to_owned(),
            entity: HOST_ENTITY.to_owned(),
            payload,
        },
        code,
    )
}

// --------------------------------------------------------------------- lanes

struct Generator {
    rng: RandomStream,
    session: Uuid,
    instance: Uuid,
    boot_ms: u64,
    /// The instance's grant seq: ads rewards and transactions count up from one shared,
    /// contiguous counter, so both kinds are admitted in order (an out-of-order seq would
    /// defer every later grant of the instance).
    grant_seq: u64,
    /// Transactions sent so far; ids are `tx-1..=tx-{tx_count}`.
    tx_count: u64,
    next_request: u64,
    /// Results scheduled for later steps: (due step, request id, outcome).
    results: Vec<(usize, u64, Outcome)>,
}

impl Generator {
    fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        let at = below(&mut self.rng, items.len() as u32) as usize;
        &items[at]
    }

    /// The id of a transaction sent earlier (`tx-1` before any was sent).
    fn sent_tx(&mut self) -> String {
        format!(
            "tx-{}",
            1 + below(&mut self.rng, self.tx_count.max(1) as u32)
        )
    }

    fn valid(&mut self, step: usize) -> (HostMessage, Option<(Uuid, u64)>, Uuid) {
        let session = self.session;
        let rng_flag = below(&mut self.rng, 100) < 5;
        let placements = ["feast", "bonus", "unknown_place"];
        let products = ["remove_wait", "coin_pack", "unknown_prod"];
        let choice = below(&mut self.rng, 21);
        let message = match choice {
            0 => {
                if rng_flag {
                    self.session = uuid_from(&mut self.rng);
                }
                HostMessage::Session(session_info(
                    self.instance,
                    if below(&mut self.rng, 4) == 0 {
                        &[Service::Ads]
                    } else {
                        &[]
                    },
                ))
            }
            1 => HostMessage::Ready(Empty {}),
            2 | 3 => {
                self.boot_ms += 1000 + u64::from(below(&mut self.rng, 5000));
                let trust = if choice == 2 {
                    Trust::Device
                } else {
                    Trust::Network
                };
                HostMessage::ClockSample(clock_sample(
                    1_790_000_000_000 + self.boot_ms + step as u64,
                    self.boot_ms,
                    trust,
                ))
            }
            4 => HostMessage::Resumed(LifecycleResumed {
                from_notification: None,
            }),
            5 => HostMessage::Update(HostUpdate {
                required: below(&mut self.rng, 2) == 0,
                recommended: true,
                min_build: u64::from(below(&mut self.rng, 100)),
                recommended_build: 100,
            }),
            6 => HostMessage::Environment(HostEnvironment {
                reduce_motion: below(&mut self.rng, 2) == 0,
                text_scale_percent: 50 + below(&mut self.rng, 351) as u16,
                low_power: false,
            }),
            7 => HostMessage::ConsentStatus(ConsentStatus {
                regime: *self.pick(Regime::ALL),
                consent: *self.pick(ConsentState::ALL),
                can_request_ads: below(&mut self.rng, 2) == 0,
                personalized_ads: *self.pick(Personalized::ALL),
                analytics: *self.pick(AllowDeny::ALL),
                crash: *self.pick(AllowDeny::ALL),
                privacy_options_required: false,
                att: *self.pick(AttStatus::ALL),
                ads_policy: AdsPolicy {
                    max_ad_content_rating: *self.pick(Rating::ALL),
                    age_treatment: *self.pick(AgeTreatment::ALL),
                },
            }),
            8 => HostMessage::NotificationsStatus(NotificationsStatus {
                authorization: *self.pick(NotifAuth::ALL),
            }),
            9 => HostMessage::NotificationsOpened(NotificationsOpened {
                key: "daily".into(),
                plan_revision: Some(u64::from(below(&mut self.rng, 5))),
            }),
            10 => HostMessage::AdsAvailability(AdsAvailability {
                format: *self.pick(AdFormat::ALL),
                placement: (*self.pick(&placements)).into(),
                ready: below(&mut self.rng, 2) == 0,
            }),
            11 => HostMessage::AdsRevenue(AdsRevenue {
                format: AdFormat::Rewarded,
                placement: "feast".into(),
                value_micros: u64::from(below(&mut self.rng, 100_000)),
                currency: "USD".into(),
                precision: *self.pick(Precision::ALL),
            }),
            12 => HostMessage::PurchasesCatalog(PurchasesCatalog {
                products: (0..below(&mut self.rng, 4))
                    .map(|n| CatalogProduct {
                        product: (*self.pick(&products)).into(),
                        available: n % 2 == 0,
                        display_price: "$4.99".into(),
                        currency: "USD".into(),
                        price_micros: 4_990_000,
                        title: None,
                    })
                    .collect(),
            }),
            13 => HostMessage::PurchasesEntitlements(PurchasesEntitlements {
                complete: below(&mut self.rng, 2) == 0,
                basis_serial: 0,
                as_of_utc_ms: 1_790_000_000_000,
                items: (0..below(&mut self.rng, 3))
                    .map(|_| EntitlementItem {
                        product: (*self.pick(&products)).into(),
                        state: *self.pick(EntState::ALL),
                        original_transaction_id: "tx-1".into(),
                        expires_utc_ms: None,
                        ownership: Ownership::Purchased,
                    })
                    .collect(),
            }),
            14 => {
                let mut values = BTreeMap::new();
                if below(&mut self.rng, 2) == 0 {
                    values.insert("reward_mult".to_string(), json!(3));
                }
                if below(&mut self.rng, 2) == 0 {
                    values.insert("show_tips".to_string(), json!(false));
                }
                if below(&mut self.rng, 4) == 0 {
                    values.insert("not_declared".to_string(), json!(1));
                }
                HostMessage::RemoteConfigSnapshot(RemoteConfigSnapshot {
                    revision: format!("rev{step}"),
                    fetched_utc_ms: 1_790_000_000_000,
                    source: ConfigSource::Network,
                    values,
                    experiments: BTreeMap::from([("offer_layout".to_string(), "b".to_string())]),
                })
            }
            15 => HostMessage::CloudStatus(CloudStatus {
                available: false,
                signed_in: false,
                remote: None,
            }),
            16 => {
                self.grant_seq += 1;
                return (
                    HostMessage::AdsReward(AdsReward {
                        request: None,
                        placement: (*self.pick(&placements)).into(),
                    }),
                    Some((self.instance, self.grant_seq)),
                    session,
                );
            }
            17 => {
                self.grant_seq += 1;
                self.tx_count += 1;
                let n = self.tx_count;
                return (
                    HostMessage::PurchasesTransaction(PurchasesTransaction {
                        request: None,
                        transaction: Transaction {
                            id: format!("tx-{n}"),
                            original_id: format!("tx-{n}"),
                            product: Some((*self.pick(&products)).into()),
                            store_product: "store.product".into(),
                            quantity: 1,
                            purchased_utc_ms: 1_790_000_000_000,
                            environment: TxEnvironment::Mock,
                            verification: Verification::StoreVerified,
                            ownership: Ownership::Purchased,
                            revoked_utc_ms: None,
                            revocation: None,
                            revoked_percent_milli: None,
                        },
                    }),
                    Some((self.instance, self.grant_seq)),
                    session,
                );
            }
            18 => HostMessage::PurchasesFinished(PurchasesFinished {
                transaction_id: self.sent_tx(),
                status: *self.pick(FinishStatus::ALL),
            }),
            19 => HostMessage::PurchasesRevoked(PurchasesRevoked {
                transaction_id: self.sent_tx(),
                revoked_utc_ms: 1_790_000_000_000,
                revocation: Some(Revocation::Refund),
                revoked_percent_milli: None,
            }),
            _ => HostMessage::JournalFloor(JournalFloor {
                instance: self.instance,
                seq: u64::from(below(&mut self.rng, 5)),
            }),
        };
        (message, None, session)
    }
}

/// A seeded lane of `steps` input frames mixing valid envelopes of every host kind,
/// request results for the requests its actions make, and garbage.
pub fn generate(seed: u64, steps: usize) -> Vec<InputState> {
    let mut rng = RandomStream::seeded(seed);
    let session = uuid_from(&mut rng);
    let instance = uuid_from(&mut rng);
    let mut generator = Generator {
        rng,
        session,
        instance,
        boot_ms: 0,
        grant_seq: 0,
        tx_count: 0,
        next_request: 1,
        results: Vec::new(),
    };
    let mut lane = Vec::with_capacity(steps);
    for step in 0..steps {
        let mut messages = Vec::new();
        let mut actions: Vec<&str> = Vec::new();
        if step == 0 {
            messages.push(message(
                &HostMessage::Session(session_info(instance, &[])),
                session,
                None,
            ));
        }
        // Requests: ask, then deliver a result, then take it, one cycle at a time.
        let due: Vec<_> = generator
            .results
            .iter()
            .filter(|(at, _, _)| *at <= step)
            .cloned()
            .collect();
        generator.results.retain(|(at, _, _)| *at > step);
        for (_, id, outcome) in due {
            if id == u64::MAX {
                actions.push("take");
            } else {
                messages.push(message(
                    &HostMessage::RequestResult {
                        request: id,
                        outcome,
                    },
                    generator.session,
                    None,
                ));
            }
        }
        if below(&mut generator.rng, 8) == 0 && generator.results.is_empty() {
            let (action, outcome) = match below(&mut generator.rng, 4) {
                0 => (
                    "ask_ad",
                    Outcome::Closed {
                        rewarded: below(&mut generator.rng, 2) == 0,
                    },
                ),
                1 => (
                    "ask_restore",
                    Outcome::Completed {
                        restored: Some(1),
                        consent: None,
                        att: None,
                        authorization: None,
                        changed: None,
                        shared: None,
                        preparation_hash: None,
                    },
                ),
                2 => (
                    "ask_flush",
                    Outcome::Committed {
                        tick: Some(step as u64),
                        remote_revision: None,
                    },
                ),
                _ => ("ask_buy", Outcome::Cancelled),
            };
            actions.push(action);
            let id = generator.next_request;
            generator.next_request += 1;
            generator.results.push((step + 1, id, outcome));
            generator
                .results
                .push((step + 3, u64::MAX, Outcome::Abandoned));
        }
        if below(&mut generator.rng, 12) == 0 {
            actions.push(
                [
                    "haptic",
                    "event",
                    "inbox",
                    "plan",
                    "props",
                    "ask_ad_owned",
                    "abandon",
                ][below(&mut generator.rng, 7) as usize],
            );
        }
        let count = below(&mut generator.rng, 4);
        let mut oversize_used = false;
        for _ in 0..count {
            if below(&mut generator.rng, 3) == 0 {
                let current = generator.session;
                let (garbage, code) = garbage(&mut generator.rng, current);
                if code == ReceiptCode::Oversize {
                    if oversize_used {
                        continue;
                    }
                    oversize_used = true;
                }
                messages.push(garbage);
            } else {
                let (valid, granting, session) = generator.valid(step);
                messages.push(message(&valid, session, granting));
            }
        }
        // The kernel admits 16 host messages per step.
        messages.truncate(8);
        actions.sort_unstable();
        actions.dedup();
        lane.push(input(messages, &actions));
    }
    lane
}

/// One lane run: the per-step state hashes, step errors, the final checkpoint checksum,
/// the digest of the engine sections of a final `capture_progress` and the final ledger's
/// coverage counts.
pub struct Run {
    pub hashes: Vec<String>,
    pub errors: Vec<String>,
    pub checkpoint: String,
    pub progress: String,
    pub ledger: Value,
}

/// What the final ledger holds, so the parity check can require that the lanes admitted
/// transactions (the durable digest then covers ledger records and the finish queue).
fn ledger_coverage(state: &PlatformState) -> Value {
    let ledger = &state.ledger;
    let count = |wanted: TxState| {
        ledger
            .transactions
            .values()
            .filter(|record| record.state == wanted)
            .count()
    };
    json!({
        "admission_serial": ledger.admission_serial,
        "transactions": ledger.transactions.len(),
        "granted": count(TxState::Granted),
        "finished": count(TxState::Finished),
        "revoked": count(TxState::Revoked),
        "withheld": count(TxState::Withheld),
        "unknown": count(TxState::Unknown),
        "finish_queue": ledger.finish_queue.len(),
        "entitlements": state.entitlements.items.len(),
    })
}

pub fn run(seed: u64, steps: usize) -> Run {
    let mut engine = engine(fixture_manifest());
    let mut hashes = Vec::with_capacity(steps);
    let mut errors = Vec::new();
    for (index, frame) in generate(seed, steps).into_iter().enumerate() {
        if let Err(error) = engine.step(frame) {
            errors.push(format!("step {index}: {error}"));
            break;
        }
        hashes.push(state_hash(&engine));
    }
    // The checkpoint's own checksum covers the catalog, whose resource descriptors carry
    // the defining crate's name (`type_name`), and the native and Wasm examples are
    // different crates. Hash what is simulation state: tick, seed and every resource.
    let checkpoint = engine
        .checkpoint()
        .ok()
        .and_then(|checkpoint| {
            canonical_hash(&(checkpoint.tick, checkpoint.seed, checkpoint.resources)).ok()
        })
        .unwrap_or_default();
    // The durable section bytes must agree between native and Wasm too: hash the engine
    // sections of a progress capture taken at the lane's last tick.
    let progress = match engine.capture_progress("parity") {
        Ok(save) => canonical_hash(&save.engine).unwrap_or_default(),
        Err(error) => {
            errors.push(format!("capture_progress: {}", error.code));
            String::new()
        }
    };
    Run {
        hashes,
        errors,
        checkpoint,
        progress,
        ledger: ledger_coverage(state(&engine)),
    }
}

/// The parity document for [`PARITY_SEEDS`].
pub fn document(steps: usize) -> String {
    let lanes: Vec<Value> = PARITY_SEEDS
        .iter()
        .map(|seed| {
            let run = run(*seed, steps);
            json!({
                "seed": seed,
                "steps": run.hashes.len(),
                "errors": run.errors,
                "hashes": run.hashes,
                "checkpoint": run.checkpoint,
                "progress": run.progress,
                "ledger": run.ledger,
            })
        })
        .collect();
    serde_json::to_string(&json!({"lanes": lanes})).unwrap_or_default()
}
