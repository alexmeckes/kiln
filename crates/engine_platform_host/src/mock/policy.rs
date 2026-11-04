//! `MockPolicy`: the seeded, deterministic description of a device and its services.
//!
//! Exactly the contract's JSON (`docs/platform-services.md`, "Mock provider, scenarios and
//! simulators"). Every section is optional; an absent section is the default device: a
//! mock platform, no consent regime, an ad format that always fills and rewards, a store
//! that completes every purchase.
use super::MockError;
use crate::port;
use engine_platform::wire::{
    AdFormat, AttStatus, EntState, MAX_INT, NotifAuth, Platform, Regime, Trust,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use uuid::Uuid;

const MAX_POLICY_BYTES: usize = 1024 * 1024;
const MAX_LATENCY_TICKS: u32 = 1_000_000;
/// The device has been up this long when the host timeline starts (`monotonic_ms` at tick 0).
pub const BOOT_UPTIME_MS: u64 = 5_000;
/// The most the start of the wall clock, the boot uptime and the time away may add up to.
pub const MAX_CLOCK_MS: u64 = MAX_INT / 2;

/// The mock device. `deny_unknown_fields` everywhere, so a misspelled key is an error.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct MockPolicy {
    /// Always `"mock"`.
    pub provider: String,
    pub host: HostPolicy,
    pub clock: ClockPolicy,
    /// Away jumps: the app leaves at tick `at`, returns `away_ms` later.
    pub lifecycle: Vec<LifecycleStep>,
    pub consent: ConsentPolicy,
    /// Per ad format; a format that is absent behaves as [`AdPolicy::default`].
    pub ads: BTreeMap<AdFormat, AdPolicy>,
    pub purchases: PurchasePolicy,
    pub notifications: NotificationPolicy,
    pub remote_config: RemoteConfigPolicy,
    /// Raw port events delivered at a tick, validated with [`port::validate`].
    pub script: Vec<ScriptedEvent>,
}
impl Default for MockPolicy {
    fn default() -> Self {
        Self {
            provider: "mock".to_owned(),
            host: HostPolicy::default(),
            clock: ClockPolicy::default(),
            lifecycle: Vec::new(),
            consent: ConsentPolicy::default(),
            ads: BTreeMap::new(),
            purchases: PurchasePolicy::default(),
            notifications: NotificationPolicy::default(),
            remote_config: RemoteConfigPolicy::default(),
            script: Vec::new(),
        }
    }
}

impl MockPolicy {
    /// Parse a policy (duplicate keys are an error) and check it.
    pub fn from_json(bytes: &[u8]) -> Result<Self, MockError> {
        let text = std::str::from_utf8(bytes)
            .map_err(|_| MockError::Policy("the policy is not UTF-8".to_owned()))?;
        let value =
            engine_model::parse_unique_json(text, MAX_POLICY_BYTES).map_err(MockError::Policy)?;
        let policy: MockPolicy =
            serde_json::from_value(value).map_err(|error| MockError::Policy(error.to_string()))?;
        policy.validate()?;
        Ok(policy)
    }

    /// The policy as the contract's JSON.
    pub fn to_json(&self) -> Vec<u8> {
        serde_json::to_vec(self).unwrap_or_default()
    }

    /// Bounds and the scripted events; `MockHost::new` runs it too.
    pub fn validate(&self) -> Result<(), MockError> {
        let bad = |why: String| Err(MockError::Policy(why));
        if self.provider != "mock" {
            return bad(format!(
                "provider must be \"mock\", not {:?}",
                self.provider
            ));
        }
        if self.clock.utc_offset_min.unsigned_abs() > 840 {
            return bad("clock.utc_offset_min is outside +-840".to_owned());
        }
        // Every clock value the mock emits (`utc_ms`, `monotonic_ms`, `purchased_utc_ms`,
        // `fetched_utc_ms`, `as_of_utc_ms`) is the start, the 5 s of uptime and the time away
        // plus the run's ticks. Bounding the first three at half the port's integer range
        // leaves the other half for the ticks, so no sample leaves +-(2^53 - 1) (EI-439).
        let mut clock = self.clock.start_utc_ms.checked_add(BOOT_UPTIME_MS);
        for step in &self.lifecycle {
            clock = clock.and_then(|ms| ms.checked_add(step.away_ms));
        }
        if clock.is_none_or(|ms| ms > MAX_CLOCK_MS) {
            return bad(format!(
                "clock.start_utc_ms + {BOOT_UPTIME_MS} + the sum of lifecycle[].away_ms is above {MAX_CLOCK_MS}"
            ));
        }
        for entry in &self.purchases.catalog {
            if entry.price_micros > MAX_INT {
                return bad(format!(
                    "purchases.catalog {:?} price_micros is above 2^53 - 1",
                    entry.product
                ));
            }
        }
        for entry in &self.purchases.entitlements {
            if entry.expires_utc_ms.is_some_and(|ms| ms > MAX_INT) {
                return bad(format!(
                    "purchases.entitlements {:?} expires_utc_ms is above 2^53 - 1",
                    entry.product
                ));
            }
        }
        for (format, ad) in &self.ads {
            if ad.latency_ticks > MAX_LATENCY_TICKS {
                return bad(format!(
                    "ads.{format:?}.latency_ticks is above {MAX_LATENCY_TICKS}"
                ));
            }
            if let Fill::Percent(percent) = ad.fill
                && percent > 100
            {
                return bad(format!("ads.{format:?}.fill percent is above 100"));
            }
        }
        for purpose in &self.consent.purposes {
            if !(1..=24).contains(purpose) {
                return bad(format!("consent.purposes holds {purpose}, outside 1..=24"));
            }
        }
        for (index, scripted) in self.script.iter().enumerate() {
            if let Err(error) = scripted.parse() {
                return Err(MockError::Script { index, error });
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct HostPolicy {
    pub platform: Platform,
    /// The install instance of the first launch on a fresh device (a v4 UUID); absent, it
    /// derives from the seed.
    pub instance: Option<Uuid>,
    /// The seed of every random choice the mock makes (`RandomStream`).
    pub seed: u64,
}
impl Default for HostPolicy {
    fn default() -> Self {
        Self {
            platform: Platform::Mock,
            instance: None,
            seed: 1,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct ClockPolicy {
    pub start_utc_ms: u64,
    pub utc_offset_min: i32,
    /// A `clock.sample` every this many ticks (0: only at attach and resume).
    pub sample_every_ticks: u32,
    pub trust: Trust,
}
impl Default for ClockPolicy {
    fn default() -> Self {
        Self {
            start_utc_ms: 1_793_000_000_000,
            utc_offset_min: 0,
            sample_every_ticks: 3600,
            trust: Trust::Device,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LifecycleStep {
    pub at: u64,
    pub away_ms: u64,
    #[serde(default)]
    pub opened_notification: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConsentOutcome {
    /// The player consented.
    Obtained,
    /// The form was shown and the player declined (UMP still reports `obtained`; the TCF
    /// strings carry the denial).
    Denied,
    NotRequired,
    /// The gather fails (`failed{form_unavailable}`).
    Error,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct ConsentPolicy {
    pub regime: Regime,
    pub outcome: ConsentOutcome,
    /// TCF purposes (1-based) the player consented to under `gdpr`.
    pub purposes: Vec<u8>,
    pub google_vendor: bool,
    pub att: AttStatus,
}
impl Default for ConsentPolicy {
    fn default() -> Self {
        Self {
            regime: Regime::None,
            outcome: ConsentOutcome::NotRequired,
            purposes: Vec::new(),
            google_vendor: false,
            att: AttStatus::Unsupported,
        }
    }
}

/// Whether a load or a show finds an ad.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Fill {
    Always,
    Never,
    /// Fills this percent of the time (0..=100), drawn from the seeded stream.
    Percent(u8),
}

/// What the player and the SDK do with a shown ad.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AdOutcome {
    /// `reward` then `dismissed`.
    Reward,
    /// `dismissed` with no reward (the player closed it early).
    Dismiss,
    /// `show_failed`.
    ShowFailed,
    /// `dismissed`, then `reward` half a second later (a mediation adapter, inside the hold).
    RewardAfterDismiss,
    /// `dismissed`, then `reward` three seconds later (after the hold: a late reward).
    RewardLate,
    /// `reward` twice (an adapter that forwards it twice), then `dismissed`.
    DoubleReward,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct AdPolicy {
    pub fill: Fill,
    pub outcome: AdOutcome,
    /// Ticks from `presented` to the player's action.
    pub latency_ticks: u32,
    /// The unit ids this format serves; empty: every unit the session maps.
    pub units: Vec<String>,
}
impl Default for AdPolicy {
    fn default() -> Self {
        Self {
            fill: Fill::Always,
            outcome: AdOutcome::Reward,
            latency_ticks: 30,
            units: Vec::new(),
        }
    }
}

/// How a `purchases.buy` ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BuyOutcome {
    Purchased,
    Cancelled,
    /// `pending` now (ask to buy); the transaction arrives later, unsolicited.
    Pending,
    PaymentDeclined,
    StoreUnavailable,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CatalogEntry {
    pub product: String,
    pub display_price: String,
    pub currency: String,
    pub price_micros: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EntitlementEntry {
    pub product: String,
    #[serde(default = "active")]
    pub state: EntState,
    #[serde(default)]
    pub expires_utc_ms: Option<u64>,
}
fn active() -> EntState {
    EntState::Active
}

/// A transaction the store reports without a `purchases.buy` (a promotion, an approved ask
/// to buy, another device). The store records it at tick `at` whether or not the app runs.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Unsolicited {
    pub at: u64,
    pub product: String,
    #[serde(default = "one")]
    pub quantity: u8,
}
fn one() -> u8 {
    1
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct PurchasePolicy {
    pub catalog: Vec<CatalogEntry>,
    /// Per product key; an absent product completes (`purchased`).
    pub outcomes: BTreeMap<String, BuyOutcome>,
    pub entitlements: Vec<EntitlementEntry>,
    pub deliver_unsolicited: Vec<Unsolicited>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct NotificationPolicy {
    pub authorization: NotifAuth,
}
impl Default for NotificationPolicy {
    fn default() -> Self {
        Self {
            authorization: NotifAuth::Authorized,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct RemoteConfigPolicy {
    /// The SDK's values by manifest key, plus the live-ops keys. A number outside
    /// +-(2^53 - 1) is allowed here on purpose: the driver drops it at the port.
    pub values: BTreeMap<String, Value>,
    /// Experiment variants by experiment key (delivered as `engine_exp_<key>`).
    pub experiments: BTreeMap<String, String>,
    /// The earliest tick a refresh answers.
    pub deliver_at: u64,
}
impl Default for RemoteConfigPolicy {
    fn default() -> Self {
        Self {
            values: BTreeMap::new(),
            experiments: BTreeMap::new(),
            deliver_at: 1,
        }
    }
}

/// `{"kind": "ads.loaded", "data": {...}}`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RawEvent {
    pub kind: String,
    pub data: Value,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptedEvent {
    pub at: u64,
    pub event: RawEvent,
}
impl ScriptedEvent {
    /// The port event this entry delivers, through the same validation a shell's event gets.
    pub fn parse(&self) -> Result<port::ProviderEvent, port::PortError> {
        let message = serde_json::json!({
            "port": port::PORT_VERSION,
            "type": "event",
            "kind": self.event.kind,
            "data": self.event.data,
        });
        port::validate(&serde_json::to_vec(&message).unwrap_or_default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The contract's example, with a real instance id.
    const CONTRACT: &str = r#"{"provider":"mock","host":{"platform":"ios","instance":"6f1b8f0e-7a3e-4c6e-9d8a-3b0b1a2c4d5e","seed":7},
     "clock":{"start_utc_ms":1793000000000,"utc_offset_min":-420,"sample_every_ticks":3600,"trust":"network"},
     "lifecycle":[{"at":600,"away_ms":28800000,"opened_notification":null}],
     "consent":{"regime":"gdpr","outcome":"obtained","purposes":[1,7,8,9,10],"google_vendor":true,"att":"denied"},
     "ads":{"rewarded":{"fill":"always","outcome":"reward","latency_ticks":30}},
     "purchases":{"catalog":[{"product":"remove_wait","display_price":"$4.99","currency":"USD","price_micros":4990000}],
                  "outcomes":{"remove_wait":"purchased"},"entitlements":[],"deliver_unsolicited":[]},
     "notifications":{"authorization":"authorized"},"remote_config":{"values":{},"experiments":{},"deliver_at":1},
     "script":[{"at":120,"event":{"kind":"ads.loaded","data":{"format":"rewarded","unit_id":"mock/feast"}}}]}"#;

    #[test]
    fn the_contract_example_parses_and_round_trips() {
        let policy = MockPolicy::from_json(CONTRACT.as_bytes()).expect("contract policy");
        assert_eq!(policy.host.platform, Platform::Ios);
        assert_eq!(policy.host.seed, 7);
        assert_eq!(policy.consent.purposes, [1, 7, 8, 9, 10]);
        assert_eq!(policy.script.len(), 1);
        assert_eq!(
            MockPolicy::from_json(&policy.to_json()).expect("round trip"),
            policy
        );
        assert_eq!(
            MockPolicy::from_json(b"{}").expect("empty"),
            MockPolicy::default()
        );
    }

    #[test]
    fn unknown_fields_duplicate_keys_and_bad_scripts_are_errors() {
        for bad in [
            r#"{"nope":1}"#,
            r#"{"host":{"seed":1,"seed":2}}"#,
            r#"{"provider":"real"}"#,
            r#"{"ads":{"rewarded":{"fill":{"percent":101}}}}"#,
            r#"{"consent":{"purposes":[25]}}"#,
            r#"{"script":[{"at":1,"event":{"kind":"ads.nope","data":{}}}]}"#,
            r#"{"script":[{"at":1,"event":{"kind":"ads.loaded","data":{"format":"rewarded"}}}]}"#,
        ] {
            assert!(MockPolicy::from_json(bad.as_bytes()).is_err(), "{bad}");
        }
    }

    /// EI-439: each away jump is in range, but their sum is not; nor is a price above the
    /// port's integer range.
    #[test]
    fn a_policy_whose_clock_or_prices_leave_the_port_range_is_refused() {
        let step = |at: u64, away_ms: u64| LifecycleStep {
            at,
            away_ms,
            opened_notification: None,
        };
        let mut policy = MockPolicy::default();
        let room = MAX_CLOCK_MS - policy.clock.start_utc_ms - BOOT_UPTIME_MS;
        policy.lifecycle = vec![step(10, room / 2), step(20, room - room / 2)];
        policy.validate().expect("exactly at the bound");
        policy.lifecycle.push(step(30, 1));
        assert!(matches!(policy.validate(), Err(MockError::Policy(_))));
        // Five steps of a quarter of the range each: none is large, the sum overflows the
        // clock past 2^53; u64::MAX steps overflow the sum itself.
        policy.lifecycle = (0..5).map(|at| step(at, MAX_INT / 4)).collect();
        assert!(policy.validate().is_err());
        policy.lifecycle = vec![step(1, u64::MAX), step(2, u64::MAX)];
        assert!(policy.validate().is_err());
        let json = format!(
            r#"{{"lifecycle":[{{"at":1,"away_ms":{}}},{{"at":2,"away_ms":{}}}]}}"#,
            MAX_INT / 3,
            MAX_INT / 3
        );
        assert!(MockPolicy::from_json(json.as_bytes()).is_err());
        let price = format!(
            r#"{{"purchases":{{"catalog":[{{"product":"p","display_price":"x","currency":"USD","price_micros":{}}}]}}}}"#,
            MAX_INT + 1
        );
        assert!(MockPolicy::from_json(price.as_bytes()).is_err());
        // An unvalidated policy cannot reach the provider either.
        let mut purposes = MockPolicy::default();
        purposes.consent.purposes = vec![0];
        assert!(super::super::MockProvider::new(purposes).is_err());
    }
}
