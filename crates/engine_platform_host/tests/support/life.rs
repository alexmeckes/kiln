//! `DeviceLife` helpers for the property harness and the crash windows: the fixture game as
//! two installed builds, seeded mock policies and small schedule builders.
//!
//! Declared by each test file as `#[path = "support/life.rs"] mod life;` beside
//! `mod support;` (PS-4a's `support/mod.rs` is not edited).
#![allow(dead_code)]
use crate::support::{self, Coins, Fixture};
use engine_core::EngineBuilder;
use engine_core::random::RandomStream;
use engine_platform_host::mock::{
    AdOutcome, AdPolicy, BuyOutcome, DeviceLife, Fill, LifeEvent, MockPolicy, Unsolicited,
};
use serde_json::json;
use std::num::NonZeroU32;

/// The installed build: the PS-4a fixture game.
pub fn build_v1() -> EngineBuilder {
    support::fixture_builder(false)
}
/// The updated build: the same game with one more registered action, so its catalog (and
/// therefore every exact checkpoint of build 1) is different while the progress contract is
/// the same.
pub fn build_v2() -> EngineBuilder {
    let mut builder = support::fixture_builder(false);
    builder
        .register_action("v2_probe", "Added by the update", 0., 1.)
        .expect("v2 action");
    builder
}

/// Both builds with `consent.gather_on_launch`: every attach dispatches the driver's own
/// gather (an id from `INTERNAL_REQUEST_BASE`), which the mock answers with its consent
/// section alone (EI-436).
pub fn build_v1_gathering() -> EngineBuilder {
    support::fixture_builder(true)
}
pub fn build_v2_gathering() -> EngineBuilder {
    let mut builder = support::fixture_builder(true);
    builder
        .register_action("v2_probe", "Added by the update", 0., 1.)
        .expect("v2 action");
    builder
}

pub fn life(policy: MockPolicy) -> DeviceLife {
    DeviceLife::new(vec![build_v1, build_v2], support::scene(), policy).expect("device")
}
/// A device whose game gathers consent at every launch.
pub fn life_gathering(policy: MockPolicy) -> DeviceLife {
    DeviceLife::new(
        vec![build_v1_gathering, build_v2_gathering],
        support::scene(),
        policy,
    )
    .expect("device")
}
/// The property's device for `seed`: `policy_for(seed)`, and a game that gathers consent at
/// launch in a quarter of the seeds.
pub fn life_for(seed: u64) -> DeviceLife {
    if seed % 4 == 1 {
        life_gathering(policy_for(seed))
    } else {
        life(policy_for(seed))
    }
}

pub fn press(tick: u64, action: &str) -> (u64, LifeEvent) {
    (tick, LifeEvent::Press(action.to_owned()))
}
pub fn at(tick: u64, event: LifeEvent) -> (u64, LifeEvent) {
    (tick, event)
}

/// The default device: rewarded ads that always fill and reward 5 ticks after presenting.
pub fn policy() -> MockPolicy {
    let mut policy = MockPolicy::default();
    policy.ads.insert(
        engine_platform::wire::AdFormat::Rewarded,
        AdPolicy {
            latency_ticks: 5,
            ..AdPolicy::default()
        },
    );
    policy
}

pub fn coins(life: &DeviceLife) -> u64 {
    life.engine()
        .and_then(|e| e.world().resource::<Coins>())
        .map_or(0, |c| c.coins)
}
pub fn fixture(life: &DeviceLife) -> Fixture {
    life.engine()
        .and_then(|e| e.world().resource::<Fixture>())
        .cloned()
        .unwrap_or_default()
}

struct Dice(RandomStream);
impl Dice {
    fn below(&mut self, n: u32) -> u32 {
        NonZeroU32::new(n).map_or(0, |n| self.0.below(n))
    }
}

/// A device for `seed`: ad fill and outcome, latency, purchase outcomes, unsolicited
/// transaction bursts (they fill the inbox), consent and remote-config values, one of them
/// outside +-(2^53 - 1) in a quarter of the seeds (EI-414).
pub fn policy_for(seed: u64) -> MockPolicy {
    let mut dice = Dice(RandomStream::seeded(seed ^ 0xfeed_beef));
    let mut policy = MockPolicy::default();
    policy.host.seed = seed;
    let fill = match dice.below(6) {
        0 => Fill::Percent(60),
        1 => Fill::Percent(90),
        _ => Fill::Always,
    };
    let outcome = match dice.below(10) {
        0 => AdOutcome::Dismiss,
        1 => AdOutcome::ShowFailed,
        2 => AdOutcome::RewardAfterDismiss,
        3 => AdOutcome::RewardLate,
        4 => AdOutcome::DoubleReward,
        _ => AdOutcome::Reward,
    };
    policy.ads.insert(
        engine_platform::wire::AdFormat::Rewarded,
        AdPolicy {
            fill,
            outcome,
            latency_ticks: 2 + dice.below(60),
            units: Vec::new(),
        },
    );
    for product in ["coin_pack", "remove_wait"] {
        let outcome = match dice.below(8) {
            0 => BuyOutcome::Cancelled,
            1 => BuyOutcome::Pending,
            2 => BuyOutcome::PaymentDeclined,
            _ => BuyOutcome::Purchased,
        };
        policy
            .purchases
            .outcomes
            .insert(product.to_owned(), outcome);
    }
    if dice.below(4) == 0 {
        let burst = 3 + dice.below(80);
        for n in 0..burst {
            policy.purchases.deliver_unsolicited.push(Unsolicited {
                at: 40 + u64::from(n) / 4,
                product: "coin_pack".to_owned(),
                quantity: 1,
            });
        }
    }
    if dice.below(4) == 0 {
        policy
            .remote_config
            .values
            .insert("reward_mult".to_owned(), json!(1e300));
    } else if dice.below(2) == 0 {
        policy
            .remote_config
            .values
            .insert("reward_mult".to_owned(), json!(3));
    }
    if dice.below(3) == 0 {
        policy.consent.regime = engine_platform::wire::Regime::Gdpr;
        policy.consent.outcome = engine_platform_host::mock::ConsentOutcome::Obtained;
        policy.consent.purposes = vec![1, 3, 4, 7, 9, 10];
        policy.consent.google_vendor = true;
    }
    policy
}

// ------------------------------------------------------------------ inspection

use engine_platform::state::PlatformState;
use engine_platform::wire::TxState;

pub fn state(life: &DeviceLife) -> &PlatformState {
    life.engine()
        .and_then(|e| e.world().resource::<PlatformState>())
        .expect("platform state")
}
pub fn tx_state(life: &DeviceLife, id: &str) -> Option<TxState> {
    state(life).ledger.transactions.get(id).map(|t| t.state)
}
pub fn mark(life: &DeviceLife) -> Option<u64> {
    let instance = life.instance()?;
    state(life)
        .ledger
        .hwm
        .get(&instance.to_string())
        .map(|m| m.seq)
}

// ---------------------------------------------------------------- cw16 builds

use engine_core::progress::{ProgressContract, ProgressResources};
use engine_core::{EngineWorld, InputState, SystemDescriptor};
use engine_platform::api;
use engine_platform::manifest::{Product, ProductKind};
use engine_platform::state::{Grant, InboxItem};

fn coin_limit(value: &Coins) -> Result<(), String> {
    if value.coins <= 1_000_000_000 {
        Ok(())
    } else {
        Err("coins out of range".into())
    }
}
fn coin_capture(world: &EngineWorld) -> Result<Coins, String> {
    world
        .resource::<Coins>()
        .cloned()
        .ok_or_else(|| "coins are not registered".into())
}
fn coin_resume(value: &Coins) -> Result<ProgressResources, String> {
    let mut resources = ProgressResources::new();
    resources.insert(support::COINS, value.clone())?;
    Ok(resources)
}

/// Credits the inbox when the game presses `drain`: a small game for the builds whose
/// manifest differs from the PS-4a fixture's.
fn drain_system(world: &mut EngineWorld, input: &InputState) -> Result<(), String> {
    if input.action("drain") <= 0. {
        return Ok(());
    }
    let mut gained = 0;
    for item in api::take_inbox(world) {
        match item {
            InboxItem::Grant(Grant::AdReward { .. }) => gained += 10,
            InboxItem::Grant(Grant::Purchase {
                product_kind: ProductKind::Consumable,
                quantity,
                ..
            }) => gained += 100 * u64::from(quantity),
            _ => {}
        }
    }
    world.resource_mut::<Coins>().ok_or("coins")?.coins += gained;
    Ok(())
}

/// A game whose manifest declares `future_pack` only when `declare` is set: the build before
/// and the build after an update that adds a product.
fn pack_builder(declare: bool) -> EngineBuilder {
    let mut builder = EngineBuilder::new();
    builder
        .register_action("drain", "Drain the inbox", 0., 1.)
        .expect("action");
    builder.enable_player_controls("pause").expect("pause");
    builder
        .register_resource(support::FIXTURE, Fixture::default(), |_| Ok(()))
        .expect("fixture resource");
    builder
        .register_resource(support::COINS, Coins::default(), coin_limit)
        .expect("coins resource");
    builder
        .register_progress(
            ProgressContract::new::<Coins>(
                "games.host-fixture",
                1,
                json!({"type": "object", "version": 1}),
                coin_limit,
                coin_capture,
                coin_resume,
            )
            .expect("contract"),
        )
        .expect("progress contract");
    let mut manifest = support::fixture_manifest(false);
    if declare {
        manifest.products.push(Product {
            key: "future_pack".into(),
            kind: ProductKind::Consumable,
            max_quantity: 10,
        });
    }
    engine_platform::install(&mut builder, manifest).expect("install");
    builder
        .add_system(SystemDescriptor::new("fixture.pack_game"), |world, tick| {
            drain_system(world, &tick.input)
        })
        .expect("game system");
    builder
}
pub fn build_without_pack() -> EngineBuilder {
    pack_builder(false)
}
pub fn build_with_pack() -> EngineBuilder {
    pack_builder(true)
}
pub fn pack_life(policy: MockPolicy) -> DeviceLife {
    DeviceLife::new(
        vec![build_without_pack, build_with_pack],
        support::scene(),
        policy,
    )
    .expect("device")
}
