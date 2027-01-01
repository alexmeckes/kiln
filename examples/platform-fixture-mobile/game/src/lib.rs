//! The mobile platform fixture game (MH-09a): one rewarded placement `feast`, a progress
//! contract over `fixture.coins@1` and three buttons that request `ads.show`,
//! `consent.gather` and `tracking.authorize`. Each granted reward adds 10 coins. Two more
//! buttons ask for `notifications.authorize` and plan one reminder in 180 seconds.
//!
//! It is the game MobileCore's bridge, the embed driver's `services-mock` tape and the Kotlin
//! APK smoke run; MH-09b, MH-11, MH-13 and MH-14 extend it. The desktop embed driver includes
//! this file through `#[path]` (`--factory platform-mobile`).
use engine_core::progress::{ProgressContract, ProgressResources};
use engine_core::{EngineBuilder, EngineWorld, SystemDescriptor, TickContext};
use engine_platform::api;
use engine_platform::manifest::{Channel, ConsentPolicy, Importance, Placement, PlatformManifest};
use engine_platform::state::{Grant, InboxItem, RequestId};
use engine_platform::wire::{AdFormat, Fire, NotifAuth, PlanEntry, PlatformRequest};
use serde_json::json;
use std::collections::BTreeMap;

pub const PLACEMENT: &str = "feast";
pub const COINS: &str = "fixture.coins@1";
pub const STATE: &str = "fixture.requests@1";
pub const GAME_ID: &str = "fixture.platform-mobile";
pub const COIN_LABEL: &str = "70000000-0000-4000-8000-000000000020";
pub const OUTCOME_LABEL: &str = "70000000-0000-4000-8000-000000000021";
pub const OPENED_LABEL: &str = "70000000-0000-4000-8000-000000000022";
/// `plan_at` (UTC ms of the planned reminder), `opened` (taps seen), `opened_serial` (the last
/// tap's serial) and `auth` (`NotifAuth` in declaration order, absent until the host reports).
pub const ALERTS: &str = "fixture.alerts@1";
const CHANNEL: &str = "reminders";
const REMINDER_DELAY_MS: u64 = 180_000;
/// How long after its time the reminder stays in the plan.
const STATED_AFTER_MS: u64 = 600_000;
const COINS_PER_REWARD: u64 = 10;
const MAX_COINS: u64 = 1_000_000_000;

/// The buttons' previous values (`held.<action>`, 0 or 1) and the requests in flight
/// (`pending.<n>`). Resource types are standard types so the catalog's `rust_type` is the same
/// in every build that includes this file (the embed driver includes it through `#[path]`).
pub type Requests = BTreeMap<String, u64>;
/// [`ALERTS`]. Resources are found by type, so its key type differs from [`Requests`]'.
pub type Alerts = BTreeMap<Box<str>, u64>;

const ACTIONS: [&str; 5] = [
    "watch_ad",
    "consent",
    "track",
    "allow_alerts",
    "notify_soon",
];

pub fn manifest() -> PlatformManifest {
    PlatformManifest {
        placements: vec![Placement {
            key: PLACEMENT.into(),
            format: AdFormat::Rewarded,
        }],
        consent: ConsentPolicy {
            gather_on_launch: false,
        },
        notification_channels: vec![Channel {
            key: CHANNEL.into(),
            importance: Importance::Default,
        }],
        ..PlatformManifest::default()
    }
}

fn validate_coins(value: &u64) -> Result<(), String> {
    if *value <= MAX_COINS {
        Ok(())
    } else {
        Err("coins exceed their bound".into())
    }
}

pub fn build() -> Result<EngineBuilder, String> {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(engine_features::FeaturesPlugin)?;
    builder.register_action("watch_ad", "Watch a rewarded ad", 0., 1.)?;
    builder.register_action("consent", "Gather consent", 0., 1.)?;
    builder.register_action("track", "Ask for tracking", 0., 1.)?;
    builder.register_action("allow_alerts", "Ask to show reminders", 0., 1.)?;
    builder.register_action("notify_soon", "Plan a reminder in 180 seconds", 0., 1.)?;
    builder.register_resource(COINS, 0u64, validate_coins)?;
    builder.register_resource(ALERTS, Alerts::default(), |alerts: &Alerts| {
        if alerts.len() <= 4 {
            Ok(())
        } else {
            Err("invalid alert state".into())
        }
    })?;
    builder.register_resource(STATE, Requests::new(), |state: &Requests| {
        if state.len() <= 8 {
            Ok(())
        } else {
            Err("invalid request state".into())
        }
    })?;
    builder.register_progress(ProgressContract::new::<u64>(
        GAME_ID,
        1,
        json!({"type": "integer", "version": 1}),
        validate_coins,
        |world| {
            world
                .resource::<u64>()
                .copied()
                .ok_or_else(|| "missing coins".into())
        },
        |value| {
            let mut resources = ProgressResources::new();
            resources.insert(COINS, *value)?;
            Ok(resources)
        },
    )?)?;
    engine_platform::install(&mut builder, manifest())?;
    builder.add_system(
        SystemDescriptor::new("platform_mobile.play")
            .writes("engine.platform@1")
            .before("features.ui"),
        play,
    )?;
    Ok(builder)
}

fn play(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    for item in api::take_inbox(world) {
        if let InboxItem::Grant(Grant::AdReward { .. }) = item {
            let coins = world.resource_mut::<u64>().ok_or("missing coins")?;
            *coins = (*coins + COINS_PER_REWARD).min(MAX_COINS);
        }
    }
    let state = world.resource::<Requests>().cloned().unwrap_or_default();
    // Finished requests: take each result once and show its outcome.
    let mut outcome = None;
    let mut pending = Vec::new();
    for id in state
        .iter()
        .filter(|(key, _)| key.starts_with("pending."))
        .map(|(_, id)| *id)
    {
        match api::take_result(world, RequestId(id)) {
            Some(done) => {
                outcome = serde_json::to_value(&done)
                    .ok()
                    .and_then(|v| v["status"].as_str().map(str::to_owned));
            }
            None if api::request_state(world, RequestId(id)).is_some() => pending.push(id),
            None => {}
        }
    }
    let mut next = Requests::new();
    let mut alerts = world.resource::<Alerts>().cloned().unwrap_or_default();
    let now = api::now(world).map(|now| now.utc_ms);
    for action in ACTIONS {
        let held = context.input.action(action) > 0.5;
        let rising = held && state.get(&format!("held.{action}")) != Some(&1);
        next.insert(format!("held.{action}"), u64::from(held));
        if rising
            && action == "notify_soon"
            && let Some(now) = now
        {
            alerts.insert("plan_at".into(), now + REMINDER_DELAY_MS);
        }
        if !rising || action == "notify_soon" || pending.len() >= 3 {
            continue;
        }
        let request = match action {
            "watch_ad" => PlatformRequest::AdsShow {
                format: AdFormat::Rewarded,
                placement: PLACEMENT.into(),
            },
            "consent" => PlatformRequest::ConsentGather {},
            "allow_alerts" => PlatformRequest::NotificationsAuthorize { provisional: false },
            _ => PlatformRequest::TrackingAuthorize {},
        };
        // A request whose group is busy (a show still pending) is simply not made.
        if let Ok(id) = api::request(world, request, None) {
            pending.push(id.0);
        }
    }
    for (n, id) in pending.into_iter().enumerate() {
        next.insert(format!("pending.{n}"), id);
    }
    *world
        .resource_mut::<Requests>()
        .ok_or("missing request state")? = next;
    let facts = &api::facts(world).notifications;
    if let Some(auth) = facts.authorization {
        let auth = match auth {
            NotifAuth::NotDetermined => 0,
            NotifAuth::Denied => 1,
            NotifAuth::Authorized => 2,
            NotifAuth::Provisional => 3,
        };
        alerts.insert("auth".into(), auth);
    }
    if let Some(opened) = &facts.opened
        && alerts.get("opened_serial") != Some(&opened.serial)
    {
        alerts.insert("opened_serial".into(), opened.serial);
        *alerts.entry("opened".into()).or_default() += 1;
    }
    // The plan is stated on every tick (an equal value costs nothing), and before any other
    // desired value. The entry stays well past its time: a game that emptied the plan when it
    // fell due would cancel the host's inexact alarm before the host could drop the entry in
    // front. `plan_at` is not saved, so a new process states an empty plan, which replaces the
    // stored one once the host sends it (at the latest when the game leaves the front). A real
    // game rebuilds its plan from saved state at every start.
    let plan = alerts
        .get("plan_at")
        .filter(|at| now.is_some_and(|now| now < **at + STATED_AFTER_MS))
        .map(|at| PlanEntry {
            key: "fixture_reminder".into(),
            fire: Fire::At { utc_ms: *at },
            window_min: 60,
            channel: CHANNEL.into(),
            title: "Fixture reminder".into(),
            body: "The reminder you asked for".into(),
            thread: None,
        });
    let _ = api::set_notification_plan(world, plan.into_iter().collect());
    let opened = alerts.get("opened").copied().unwrap_or_default();
    *world
        .resource_mut::<Alerts>()
        .ok_or("missing alert state")? = alerts;
    if api::session_ready(world) {
        let _ = api::set_ad_preload(world, [AdFormat::Rewarded]);
    }
    let coins = world.resource::<u64>().copied().unwrap_or_default();
    if let Some(label) = world.get_mut::<engine_features::UiElement>(COIN_LABEL) {
        label.text = format!("Coins {coins}");
    }
    if let Some(label) = world.get_mut::<engine_features::UiElement>(OPENED_LABEL) {
        label.text = format!("Opened {opened}");
    }
    if let Some(outcome) = outcome
        && let Some(label) = world.get_mut::<engine_features::UiElement>(OUTCOME_LABEL)
    {
        label.text = outcome;
    }
    Ok(())
}

/// Build identity is shared by native and Wasm and participates in checkpoint compatibility.
pub fn application() -> Result<EngineBuilder, String> {
    let mut builder = build()?;
    let local_identity = engine_core::canonical_hash(&"platform-fixture-mobile-local-v1")?;
    let local_authoring = engine_core::canonical_hash(&"platform-fixture-mobile-authoring-v1")?;
    builder.set_application_identity(
        option_env!("ENGINE_PROJECT_BUILD_ID").unwrap_or(&local_identity),
    )?;
    builder.set_authoring_identity(
        option_env!("ENGINE_PROJECT_AUTHORING_ID").unwrap_or(&local_authoring),
    )?;
    Ok(builder)
}
