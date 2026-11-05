//! The deterministic stand-in for the device (PS-4b).
//!
//! * [`MockProvider`] implements [`PlatformProvider`] from a seeded [`MockPolicy`] and speaks
//!   only `engine.platform.port@1` events. Every event it emits is serialized and read back
//!   through [`port::validate`], the check a shell's event gets, so the driver's mapping,
//!   consent derivation and journal run unchanged under it. It has no way into the driver
//!   other than `poll` and no way into a world at all.
//! * [`MockHandle`] is the test side of the provider (the trait is frozen, and the driver
//!   owns the provider): it reads the calls the driver made, advances the mock's clock and
//!   queues events.
//! * [`MockStore`] is the app store. It outlives a process, so an unfinished transaction is
//!   redelivered after a kill, and a finish reaches it only at the provider's next poll. An
//!   ask-to-buy approval waits in it too, and becomes a transaction only when it is due.
//! * [`MockHost`] runs the real [`PlatformHost`](crate::PlatformHost) in `Mock` mode around an
//!   engine with in-memory journal and progress storage; [`drive`] steps it. [`DeviceLife`]
//!   adds process kills, rollbacks, app updates, redeliveries and save cadence.
//!
//! **Time.** The mock lives on a host timeline of 60 ticks per second: `host_ms` is
//! `tick * 1000 / 60` plus the time spent away. Away jumps move the mock's wall clock and
//! produce `clock.sample` and `lifecycle.resumed`, so a scenario compresses days without
//! stepping them.
mod host;
mod life;
mod policy;

pub use host::{
    BoundaryHistory, Device, DriveReport, Frame, Lineage, MockHost, Prepared, SavedExact,
    SavedProgress, Storage, drive, host_ms_of_tick,
};
pub use life::{
    Carried, DeviceLife, GAME_ACTIONS, LifeEvent, LifeReport, Restore, seeded_schedule,
};
pub use policy::*;

use crate::host::provider::{Capabilities, PlatformProvider};
use crate::port::{self, ProviderEvent};
use engine_core::random::RandomStream;
use engine_platform::wire::{
    AdFormat, AttStatus, ConfigSource, ConsentState, FailReason, NotifAuth, Outcome, Precision,
    RequestKind, Service, TxEnvironment, Verification,
};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroU32;
use std::rc::Rc;

/// Why a mock operation failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MockError {
    /// The policy does not parse or is out of bounds.
    Policy(String),
    /// A scripted event is not a valid port event.
    Script {
        index: usize,
        error: port::PortError,
    },
    /// The driver refused a call.
    Host(crate::HostError),
    /// The engine refused a build, restore or capture.
    Engine(String),
    /// A step returned `Err` (the run ends, as on mobile).
    Step { tick: u64, error: String },
    /// An away jump would take the mock's clock out of the port's integer range.
    Clock(String),
}
impl std::fmt::Display for MockError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            MockError::Policy(why) => write!(f, "invalid mock policy: {why}"),
            MockError::Script { index, error } => {
                write!(f, "scripted event {index} is not a port event: {error}")
            }
            MockError::Host(error) => write!(f, "{error}"),
            MockError::Engine(why) => write!(f, "engine: {why}"),
            MockError::Step { tick, error } => write!(f, "step failed at tick {tick}: {error}"),
            MockError::Clock(why) => write!(f, "mock clock: {why}"),
        }
    }
}
impl std::error::Error for MockError {}
impl From<crate::HostError> for MockError {
    fn from(error: crate::HostError) -> Self {
        MockError::Host(error)
    }
}

// ------------------------------------------------------------------- the store

/// One transaction the store has not seen finished.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoreTx {
    pub store_product: String,
    pub quantity: u8,
    pub purchased_utc_ms: u64,
}

#[derive(Debug, Default)]
struct StoreState {
    next_tx: u64,
    unfinished: BTreeMap<String, StoreTx>,
    /// Store ids finished, in order.
    finished: Vec<String>,
    /// Non-consumables the player owns: store product to the original transaction id.
    owned: BTreeMap<String, String>,
    /// Indexes of `deliver_unsolicited` the store has recorded.
    fired: BTreeSet<usize>,
    /// Ask-to-buy purchases waiting for approval, oldest first. Nothing is charged yet:
    /// the transaction exists only once the approval tick is reached.
    approvals: Vec<PendingApproval>,
}

/// An ask-to-buy purchase the store holds until it is approved (`BuyOutcome::Pending`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingApproval {
    /// The first host tick at which the approval is granted.
    pub approve_at: u64,
    pub store_product: String,
    pub quantity: u8,
}

/// The app store: it keeps what the player bought across the app's deaths.
#[derive(Clone, Debug, Default)]
pub struct MockStore(Rc<RefCell<StoreState>>);
impl MockStore {
    pub fn new() -> Self {
        Self::default()
    }
    /// Store ids of the transactions not yet finished, oldest first.
    pub fn unfinished(&self) -> Vec<String> {
        self.0.borrow().unfinished.keys().cloned().collect()
    }
    /// Store ids finished so far, in order.
    pub fn finished(&self) -> Vec<String> {
        self.0.borrow().finished.clone()
    }
    /// Store products owned (non-consumables and subscriptions whose finish was `consume: false`).
    pub fn owned(&self) -> Vec<String> {
        self.0.borrow().owned.keys().cloned().collect()
    }
    fn create(&self, store_product: &str, quantity: u8, purchased_utc_ms: u64) -> String {
        let mut state = self.0.borrow_mut();
        state.next_tx += 1;
        let id = format!("mock-tx-{}", state.next_tx);
        state.unfinished.insert(
            id.clone(),
            StoreTx {
                store_product: store_product.to_owned(),
                quantity,
                purchased_utc_ms,
            },
        );
        id
    }
    fn get(&self, id: &str) -> Option<StoreTx> {
        self.0.borrow().unfinished.get(id).cloned()
    }
    fn all_unfinished(&self) -> Vec<(String, StoreTx)> {
        self.0
            .borrow()
            .unfinished
            .iter()
            .map(|(id, tx)| (id.clone(), tx.clone()))
            .collect()
    }
    /// Finish `id`: `Ok` once, `UnknownTransaction` when the store already finished it.
    fn finish(&self, id: &str, consume: bool) -> engine_platform::wire::FinishStatus {
        let mut state = self.0.borrow_mut();
        match state.unfinished.remove(id) {
            Some(tx) => {
                if !consume {
                    state.owned.insert(tx.store_product, id.to_owned());
                }
                state.finished.push(id.to_owned());
                engine_platform::wire::FinishStatus::Ok
            }
            None => engine_platform::wire::FinishStatus::UnknownTransaction,
        }
    }
    fn owned_items(&self) -> Vec<(String, String)> {
        self.0
            .borrow()
            .owned
            .iter()
            .map(|(product, tx)| (product.clone(), tx.clone()))
            .collect()
    }
    fn mark_fired(&self, index: usize) -> bool {
        self.0.borrow_mut().fired.insert(index)
    }
    /// Ask-to-buy purchases not yet approved.
    pub fn approvals(&self) -> Vec<PendingApproval> {
        self.0.borrow().approvals.clone()
    }
    fn hold_for_approval(&self, approval: PendingApproval) {
        self.0.borrow_mut().approvals.push(approval);
    }
    /// The approvals due at `tick`, removed from the store, oldest first.
    fn take_approved(&self, tick: u64) -> Vec<PendingApproval> {
        let mut state = self.0.borrow_mut();
        let (due, waiting) = std::mem::take(&mut state.approvals)
            .into_iter()
            .partition(|approval| approval.approve_at <= tick);
        state.approvals = waiting;
        due
    }
}

// ----------------------------------------------------------------- the provider

/// A call the driver made to the provider.
#[derive(Clone, Debug, PartialEq)]
pub enum MockCall {
    BeginSession(port::BeginSession),
    Dispatch(port::OutboundRequest),
    Reconcile(port::Desired),
    Effect(port::Effect),
    Refresh(port::Refresh),
    Finish(port::Finish),
}

/// Ticks a purchase takes to reach the app after the player confirms.
const PURCHASE_LATENCY_TICKS: u64 = 20;
/// Ticks until an ask-to-buy purchase is approved.
const APPROVAL_TICKS: u64 = 300;
/// A reward after dismissal that still lands inside the 2 s hold (30 ticks = 500 ms).
const REWARD_AFTER_DISMISS_TICKS: u64 = 30;
/// A reward after the hold (180 ticks = 3 s): `late_reward`.
const REWARD_LATE_TICKS: u64 = 180;

struct Core {
    policy: MockPolicy,
    store: MockStore,
    rng: RandomStream,
    tick: u64,
    utc_ms: u64,
    order: u64,
    due: BTreeMap<(u64, u64), ProviderEvent>,
    /// Placement to unit id, from `begin_session`.
    units: BTreeMap<String, String>,
    /// Product key to store product id, from `begin_session`.
    products: BTreeMap<String, String>,
    /// Scripted events not yet delivered, by tick.
    script: Vec<(u64, ProviderEvent)>,
    script_next: usize,
    /// Finishes the driver asked for; the store applies them at the next poll.
    pending_finish: Vec<port::Finish>,
    calls: Vec<MockCall>,
    rejected: Vec<String>,
    reorder_next: bool,
    redeliver: bool,
}

impl Core {
    fn emit_at(&mut self, tick: u64, event: ProviderEvent) {
        // The same bytes a shell sends and the same check the driver's `port::validate` makes.
        match port::validate(&event.to_bytes()) {
            Ok(event) => {
                self.order += 1;
                self.due.insert((tick, self.order), event);
            }
            Err(error) => self.rejected.push(format!("{}: {error}", event.kind())),
        }
    }
    fn emit(&mut self, delta: u64, event: ProviderEvent) {
        self.emit_at(self.tick + delta, event);
    }
    fn result(&mut self, delta: u64, id: u64, outcome: Outcome) {
        self.emit(
            delta,
            ProviderEvent::Result(port::ResultEvent { id, outcome }),
        );
    }
    fn fills(&mut self, fill: Fill) -> bool {
        match fill {
            Fill::Always => true,
            Fill::Never => false,
            Fill::Percent(percent) => {
                let hundred = NonZeroU32::new(100).unwrap_or(NonZeroU32::MIN);
                self.rng.below(hundred) < u32::from(percent)
            }
        }
    }
    fn store_product(&self, key: &str) -> String {
        self.products
            .get(key)
            .cloned()
            .unwrap_or_else(|| format!("mock.{key}"))
    }
    // ------------------------------------------------------------------- ads

    fn ad_policy(&self, format: AdFormat) -> AdPolicy {
        self.policy.ads.get(&format).cloned().unwrap_or_default()
    }

    fn preload(&mut self, formats: &[AdFormat]) {
        for format in formats {
            let ad = self.ad_policy(*format);
            let mut seen = BTreeSet::new();
            let units: Vec<String> = self
                .units
                .values()
                .filter(|unit| ad.units.is_empty() || ad.units.contains(unit))
                .filter(|unit| seen.insert((*unit).clone()))
                .cloned()
                .collect();
            for unit_id in units {
                if self.fills(ad.fill) {
                    self.emit(
                        1,
                        ProviderEvent::AdsLoaded(port::AdUnit {
                            format: *format,
                            unit_id,
                        }),
                    );
                } else {
                    self.emit(
                        1,
                        ProviderEvent::AdsLoadFailed(port::AdsLoadFailed {
                            format: *format,
                            unit_id,
                            code: port::LoadError::NoFill,
                        }),
                    );
                }
            }
        }
    }

    fn show(&mut self, request: &port::OutboundRequest) {
        let id = request.id;
        let format = request
            .params
            .get("format")
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or(AdFormat::Rewarded);
        let unit_id = request
            .params
            .get("unit_id")
            .and_then(|v| v.as_str())
            .unwrap_or("mock/unknown")
            .to_owned();
        let ad = self.ad_policy(format);
        if !self.fills(ad.fill) {
            self.emit(
                1,
                ProviderEvent::AdsShowFailed(port::AdsShowFailed {
                    id,
                    code: "no_fill".to_owned(),
                }),
            );
            return;
        }
        if ad.outcome == AdOutcome::ShowFailed {
            // The SDK fails to present: it never reports `presented`.
            self.emit(
                1 + u64::from(ad.latency_ticks),
                ProviderEvent::AdsShowFailed(port::AdsShowFailed {
                    id,
                    code: "mock_show_failed".to_owned(),
                }),
            );
            return;
        }
        self.emit(1, ProviderEvent::AdsPresented(port::ShowId { id }));
        self.emit(1, ProviderEvent::AdsImpression(port::ShowId { id }));
        let value_micros = 1_000 + u64::from(self.rng.next_u32() % 9_000);
        self.emit(
            1,
            ProviderEvent::AdsPaid(port::AdsPaid {
                id: Some(id),
                format,
                unit_id: unit_id.clone(),
                value_micros,
                currency: "USD".to_owned(),
                precision: Precision::Estimated,
            }),
        );
        let at = 1 + u64::from(ad.latency_ticks);
        let reward = |unit: &str| {
            ProviderEvent::AdsReward(port::AdsRewardEvent {
                id,
                unit_id: unit.to_owned(),
            })
        };
        let dismissed = ProviderEvent::AdsDismissed(port::ShowId { id });
        match ad.outcome {
            AdOutcome::Reward => {
                self.emit(at, reward(&unit_id));
                self.emit(at, dismissed);
            }
            AdOutcome::Dismiss => self.emit(at, dismissed),
            AdOutcome::ShowFailed => {}
            AdOutcome::RewardAfterDismiss => {
                self.emit(at, dismissed);
                self.emit(at + REWARD_AFTER_DISMISS_TICKS, reward(&unit_id));
            }
            AdOutcome::RewardLate => {
                self.emit(at, dismissed);
                self.emit(at + REWARD_LATE_TICKS, reward(&unit_id));
            }
            AdOutcome::DoubleReward => {
                self.emit(at, reward(&unit_id));
                self.emit(at, reward(&unit_id));
                self.emit(at, dismissed);
            }
        }
    }

    // --------------------------------------------------------------- consent

    fn consent_info(&self, trigger: port::ConsentTrigger) -> port::ConsentInfo {
        use engine_platform::wire::Regime;
        let c = &self.policy.consent;
        let consented = c.outcome == ConsentOutcome::Obtained;
        let mut tcf = port::Tcf::default();
        let mut gpp = port::Gpp::default();
        match c.regime {
            Regime::Gdpr => {
                tcf.gdpr_applies = Some(1);
                let mut purposes = vec![b'0'; 24];
                let mut vendors = vec![b'0'; 800];
                if consented {
                    for purpose in &c.purposes {
                        purposes[usize::from(*purpose) - 1] = b'1';
                    }
                    if c.google_vendor {
                        vendors[crate::consent::GOOGLE_VENDOR_POSITION - 1] = b'1';
                    }
                }
                tcf.purpose_consents = String::from_utf8(purposes).ok();
                tcf.vendor_consents = String::from_utf8(vendors).ok();
            }
            Regime::UsState => {
                gpp.sid = Some(crate::consent::GPP_USNAT.to_string());
                gpp.string = Some("DBABL~BVQqAAAAAgA.QA".to_owned());
            }
            Regime::None | Regime::Unknown => tcf.gdpr_applies = Some(0),
        }
        let regulated = matches!(c.regime, Regime::Gdpr | Regime::UsState);
        port::ConsentInfo {
            trigger,
            error: (c.outcome == ConsentOutcome::Error).then(|| "mock consent error".to_owned()),
            can_request_ads: c.outcome != ConsentOutcome::Error,
            status: match c.outcome {
                ConsentOutcome::Obtained | ConsentOutcome::Denied => ConsentState::Obtained,
                ConsentOutcome::NotRequired => ConsentState::NotRequired,
                ConsentOutcome::Error => ConsentState::Required,
            },
            privacy_options_required: regulated,
            form_available: regulated,
            tcf,
            gpp,
        }
    }

    // ------------------------------------------------------------- purchases

    fn transaction_event(
        &self,
        request_id: Option<u64>,
        store_id: &str,
        tx: &StoreTx,
    ) -> ProviderEvent {
        ProviderEvent::PurchasesTransaction(port::StoreTransaction {
            request_id,
            store_transaction_id: store_id.to_owned(),
            original_store_transaction_id: None,
            store_product: tx.store_product.clone(),
            quantity: tx.quantity,
            purchased_utc_ms: tx.purchased_utc_ms,
            environment: TxEnvironment::Mock,
            verification: Verification::StoreVerified,
            ownership: engine_platform::wire::Ownership::Purchased,
            revoked_utc_ms: None,
            revocation: None,
            revoked_percent_milli: None,
        })
    }

    fn buy(&mut self, request: &port::OutboundRequest) {
        let id = request.id;
        let key = request
            .params
            .get("product")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_owned();
        let store_product = request
            .params
            .get("store_product")
            .and_then(|v| v.as_str())
            .map_or_else(|| self.store_product(&key), str::to_owned);
        let quantity = request
            .params
            .get("quantity")
            .and_then(|v| v.as_u64())
            .and_then(|q| u8::try_from(q).ok())
            .unwrap_or(1);
        let outcome = self
            .policy
            .purchases
            .outcomes
            .get(&key)
            .copied()
            .unwrap_or(BuyOutcome::Purchased);
        let at = 1 + PURCHASE_LATENCY_TICKS;
        match outcome {
            BuyOutcome::Purchased => {
                // The store charges and records the transaction now; the app hears of it
                // after the latency, if it is still running.
                let store_id = self.store.create(&store_product, quantity, self.utc_ms);
                if let Some(tx) = self.store.get(&store_id) {
                    let event = self.transaction_event(Some(id), &store_id, &tx);
                    self.emit(at, event);
                }
                self.result(
                    at,
                    id,
                    Outcome::Purchased {
                        transaction_id: store_id,
                    },
                );
            }
            BuyOutcome::Cancelled => self.result(at, id, Outcome::Cancelled),
            BuyOutcome::Pending => {
                // Ask to buy: nothing is charged and no transaction exists until the approval,
                // so no redelivery (attach `refresh{unfinished}`, `Redeliver`, `restore`) can
                // report it early. The store holds the approval across kills; the poll whose
                // tick reaches it creates the transaction and reports it as
                // `Transaction.updates` would (docs/platform-services.md, StoreKit 2 `.pending`).
                self.result(at, id, Outcome::Pending);
                self.store.hold_for_approval(PendingApproval {
                    approve_at: self.tick + at + APPROVAL_TICKS,
                    store_product,
                    quantity,
                });
            }
            BuyOutcome::PaymentDeclined => self.result(
                at,
                id,
                Outcome::Failed {
                    reason: FailReason::PaymentDeclined,
                },
            ),
            BuyOutcome::StoreUnavailable => self.result(
                at,
                id,
                Outcome::Failed {
                    reason: FailReason::StoreUnavailable,
                },
            ),
        }
    }

    fn entitlements(&mut self, refresh_id: Option<u64>) {
        let mut items = Vec::new();
        for entry in &self.policy.purchases.entitlements {
            items.push(port::StoreEntitlement {
                store_product: self.store_product(&entry.product),
                state: entry.state,
                original_store_transaction_id: format!("mock-ent-{}", entry.product),
                expires_utc_ms: entry.expires_utc_ms,
                ownership: engine_platform::wire::Ownership::Purchased,
            });
        }
        for (store_product, tx) in self.store.owned_items() {
            items.push(port::StoreEntitlement {
                store_product,
                state: engine_platform::wire::EntState::Active,
                original_store_transaction_id: tx,
                expires_utc_ms: None,
                ownership: engine_platform::wire::Ownership::Purchased,
            });
        }
        items.truncate(64);
        let as_of_utc_ms = self.utc_ms;
        self.emit(
            1,
            ProviderEvent::PurchasesEntitlements(port::StoreEntitlements {
                refresh_id,
                complete: true,
                as_of_utc_ms,
                items,
            }),
        );
    }

    fn catalog(&mut self) {
        let products: Vec<port::StoreCatalogProduct> = self
            .policy
            .purchases
            .catalog
            .iter()
            .map(|entry| port::StoreCatalogProduct {
                store_product: self.store_product(&entry.product),
                available: true,
                display_price: entry.display_price.clone(),
                currency: entry.currency.clone(),
                price_micros: entry.price_micros,
                title: None,
            })
            .collect();
        self.emit(
            1,
            ProviderEvent::PurchasesCatalog(port::StoreCatalog { products }),
        );
    }

    fn redeliver_unfinished(&mut self, delta: u64) {
        for (store_id, tx) in self.store.all_unfinished() {
            let event = self.transaction_event(None, &store_id, &tx);
            self.emit(delta, event);
        }
    }

    // --------------------------------------------------------- remote config

    fn remote_values(&mut self, refresh_id: Option<u64>) {
        let rc = &self.policy.remote_config;
        let mut values = rc.values.clone();
        for (key, variant) in &rc.experiments {
            values.insert(
                format!("engine_exp_{key}"),
                serde_json::Value::String(variant.clone()),
            );
        }
        let delta = rc.deliver_at.saturating_sub(self.tick).max(1);
        let fetched_utc_ms = self.utc_ms;
        self.emit(
            delta,
            ProviderEvent::RemoteConfigValues(port::RemoteValues {
                refresh_id,
                source: ConfigSource::Network,
                fetched_utc_ms,
                values,
            }),
        );
    }

    // ---------------------------------------------------------------- requests

    fn dispatch(&mut self, request: &port::OutboundRequest) {
        use Outcome::Completed;
        let id = request.id;
        let completed = Outcome::completed();
        match RequestKind::from_name(&request.kind) {
            Some(RequestKind::AdsShow) => self.show(request),
            Some(RequestKind::PurchasesBuy) => self.buy(request),
            Some(RequestKind::PurchasesRestore) => {
                let restored = self.policy.purchases.entitlements.len() + self.store.owned().len();
                self.entitlements(None);
                self.redeliver_unfinished(1);
                self.result(
                    2,
                    id,
                    Completed {
                        restored: Some(u32::try_from(restored).unwrap_or(u32::MAX)),
                        consent: None,
                        att: None,
                        authorization: None,
                        changed: None,
                        shared: None,
                        preparation_hash: None,
                    },
                );
            }
            Some(RequestKind::PurchasesRefreshCatalog) => {
                self.catalog();
                self.result(2, id, completed);
            }
            Some(RequestKind::ConsentGather) => {
                let info = self.consent_info(port::ConsentTrigger::Form);
                if id > engine_platform::wire::MAX_INT {
                    // The driver's own launch gather (`INTERNAL_REQUEST_BASE`): its id is not
                    // a port integer, so no `request.result` can carry it (EI-421). The answer
                    // is the consent section alone, `error` set when the form failed; the
                    // driver ends the gather on `consent.info{trigger: form}`.
                    self.emit(1, ProviderEvent::ConsentInfo(Box::new(info)));
                } else if self.policy.consent.outcome == ConsentOutcome::Error {
                    self.result(
                        1,
                        id,
                        Outcome::Failed {
                            reason: FailReason::FormUnavailable,
                        },
                    );
                } else {
                    let state = info.status;
                    self.emit(1, ProviderEvent::ConsentInfo(Box::new(info)));
                    self.result(
                        1,
                        id,
                        Completed {
                            restored: None,
                            consent: Some(state),
                            att: None,
                            authorization: None,
                            changed: None,
                            shared: None,
                            preparation_hash: None,
                        },
                    );
                }
            }
            Some(RequestKind::ConsentPrivacyOptions) => {
                let info = self.consent_info(port::ConsentTrigger::PrivacyOptions);
                self.emit(1, ProviderEvent::ConsentInfo(Box::new(info)));
                self.result(1, id, completed);
            }
            Some(RequestKind::TrackingAuthorize) => {
                let att = match self.policy.consent.att {
                    AttStatus::NotDetermined => AttStatus::Denied,
                    other => other,
                };
                if att == AttStatus::Unsupported {
                    self.result(
                        1,
                        id,
                        Outcome::unsupported(engine_platform::wire::UnsupportedReason::Platform),
                    );
                } else {
                    self.emit(
                        1,
                        ProviderEvent::TrackingStatus(port::TrackingStatus { att }),
                    );
                    self.result(
                        1,
                        id,
                        Completed {
                            restored: None,
                            consent: None,
                            att: Some(att),
                            authorization: None,
                            changed: None,
                            shared: None,
                            preparation_hash: None,
                        },
                    );
                }
            }
            Some(RequestKind::NotificationsAuthorize) => {
                let authorization = match self.policy.notifications.authorization {
                    NotifAuth::NotDetermined => NotifAuth::Denied,
                    other => other,
                };
                self.emit(
                    1,
                    ProviderEvent::NotificationsStatus(
                        engine_platform::wire::NotificationsStatus { authorization },
                    ),
                );
                self.result(
                    1,
                    id,
                    Completed {
                        restored: None,
                        consent: None,
                        att: None,
                        authorization: Some(authorization),
                        changed: None,
                        shared: None,
                        preparation_hash: None,
                    },
                );
            }
            Some(RequestKind::RemoteConfigFetch) => {
                self.remote_values(None);
                self.result(
                    2,
                    id,
                    Completed {
                        restored: None,
                        consent: None,
                        att: None,
                        authorization: None,
                        changed: Some(true),
                        shared: None,
                        preparation_hash: None,
                    },
                );
            }
            Some(RequestKind::ShareImage) => self.result(
                1,
                id,
                Completed {
                    restored: None,
                    consent: None,
                    att: None,
                    authorization: None,
                    changed: None,
                    shared: Some(true),
                    preparation_hash: None,
                },
            ),
            Some(RequestKind::PersistenceFlush) => self.result(
                1,
                id,
                Outcome::Committed {
                    tick: Some(self.tick),
                    remote_revision: None,
                },
            ),
            Some(RequestKind::ReviewRequest | RequestKind::SystemOpenStorePage) => {
                self.result(1, id, completed);
            }
            Some(
                RequestKind::CloudUpload | RequestKind::CloudDownload | RequestKind::CloudAdopt,
            )
            | None => self.result(
                1,
                id,
                Outcome::unsupported(engine_platform::wire::UnsupportedReason::Platform),
            ),
        }
    }

    // -------------------------------------------------------------- the poll

    fn poll(&mut self, sink: &mut Vec<ProviderEvent>) {
        // A finish reaches the store only now: a process that dies between the call and
        // the next poll leaves the transaction unfinished.
        for finish in std::mem::take(&mut self.pending_finish) {
            let status = self
                .store
                .finish(&finish.store_transaction_id, finish.consume);
            self.emit(
                0,
                ProviderEvent::PurchasesFinished(port::StoreFinished {
                    store_transaction_id: finish.store_transaction_id,
                    status,
                }),
            );
        }
        while let Some((at, event)) = self.script.get(self.script_next).cloned() {
            if at > self.tick {
                break;
            }
            self.script_next += 1;
            self.emit_at(self.tick, event);
        }
        let unsolicited: Vec<(usize, Unsolicited)> = self
            .policy
            .purchases
            .deliver_unsolicited
            .iter()
            .cloned()
            .enumerate()
            .filter(|(_, u)| u.at <= self.tick)
            .collect();
        for (index, unsolicited) in unsolicited {
            if !self.store.mark_fired(index) {
                continue;
            }
            let store_product = self.store_product(&unsolicited.product);
            let store_id = self
                .store
                .create(&store_product, unsolicited.quantity, self.utc_ms);
            if let Some(tx) = self.store.get(&store_id) {
                let event = self.transaction_event(None, &store_id, &tx);
                self.emit(0, event);
            }
        }
        for approval in self.store.take_approved(self.tick) {
            let store_id =
                self.store
                    .create(&approval.store_product, approval.quantity, self.utc_ms);
            if let Some(tx) = self.store.get(&store_id) {
                let event = self.transaction_event(None, &store_id, &tx);
                self.emit(0, event);
            }
        }
        if std::mem::take(&mut self.redeliver) {
            self.redeliver_unfinished(0);
        }
        let keys: Vec<(u64, u64)> = self
            .due
            .range(..=(self.tick, u64::MAX))
            .map(|(key, _)| *key)
            .collect();
        let mut batch: Vec<ProviderEvent> =
            keys.iter().filter_map(|key| self.due.remove(key)).collect();
        if std::mem::take(&mut self.reorder_next) {
            batch.reverse();
        }
        sink.append(&mut batch);
    }
}

/// The provider the driver owns. Keep the [`MockHandle`] [`MockProvider::new`] returns.
pub struct MockProvider(Rc<RefCell<Core>>);

/// The test side of a [`MockProvider`].
#[derive(Clone)]
pub struct MockHandle(Rc<RefCell<Core>>);

impl MockProvider {
    /// A provider with its own empty store. The policy is validated first.
    pub fn new(policy: MockPolicy) -> Result<(MockProvider, MockHandle), MockError> {
        Self::with_store(policy, MockStore::new(), 0)
    }

    /// A provider around an existing store, born at `launch_tick`: scripted events of an
    /// earlier tick belong to a process that is gone. The policy is validated first, so the
    /// provider never builds an event from an out-of-range value (EI-439).
    pub fn with_store(
        policy: MockPolicy,
        store: MockStore,
        launch_tick: u64,
    ) -> Result<(MockProvider, MockHandle), MockError> {
        policy.validate()?;
        let mut script: Vec<(u64, ProviderEvent)> = policy
            .script
            .iter()
            .filter(|scripted| scripted.at >= launch_tick)
            .filter_map(|scripted| Some((scripted.at, scripted.parse().ok()?)))
            .collect();
        script.sort_by_key(|(at, _)| *at);
        let core = Rc::new(RefCell::new(Core {
            rng: RandomStream::seeded(policy.host.seed ^ 0x6d6f_636b),
            utc_ms: policy.clock.start_utc_ms,
            policy,
            store,
            tick: launch_tick,
            order: 0,
            due: BTreeMap::new(),
            units: BTreeMap::new(),
            products: BTreeMap::new(),
            script,
            script_next: 0,
            pending_finish: Vec::new(),
            calls: Vec::new(),
            rejected: Vec::new(),
            reorder_next: false,
            redeliver: false,
        }));
        Ok((MockProvider(Rc::clone(&core)), MockHandle(core)))
    }
}

impl PlatformProvider for MockProvider {
    fn capabilities(&self) -> Capabilities {
        Capabilities::available(Service::ALL)
    }
    fn begin_session(&mut self, s: &port::BeginSession) {
        let mut core = self.0.borrow_mut();
        core.calls.push(MockCall::BeginSession(s.clone()));
        core.units.clear();
        core.products.clear();
        if let Some(ads) = s.services.get(&Service::Ads)
            && let Some(units) = ads.config.get("units").and_then(|v| v.as_object())
        {
            for (placement, unit) in units {
                if let Some(unit) = unit.as_str() {
                    core.units.insert(placement.clone(), unit.to_owned());
                }
            }
        }
        if let Some(purchases) = s.services.get(&Service::Purchases)
            && let Some(products) = purchases.config.get("products").and_then(|v| v.as_array())
        {
            for product in products {
                if let (Some(key), Some(store)) = (
                    product.get("product").and_then(|v| v.as_str()),
                    product.get("store_product").and_then(|v| v.as_str()),
                ) {
                    core.products.insert(key.to_owned(), store.to_owned());
                }
            }
        }
        // Preload loads only the units `begin_session` bound: without bindings it answers
        // nothing (no `ads.loaded`, no `ads.load_failed`). A show answers for the unit id its
        // request carries.
        let att = core.policy.consent.att;
        if att != AttStatus::Unsupported {
            core.emit(
                1,
                ProviderEvent::TrackingStatus(port::TrackingStatus { att }),
            );
        }
        let authorization = core.policy.notifications.authorization;
        core.emit(
            1,
            ProviderEvent::NotificationsStatus(engine_platform::wire::NotificationsStatus {
                authorization,
            }),
        );
    }
    fn dispatch(&mut self, r: &port::OutboundRequest) {
        let mut core = self.0.borrow_mut();
        core.calls.push(MockCall::Dispatch(r.clone()));
        core.dispatch(r);
    }
    fn reconcile(&mut self, d: &port::Desired) {
        let mut core = self.0.borrow_mut();
        core.calls.push(MockCall::Reconcile(d.clone()));
        if let Some(formats) = &d.ads_preload {
            core.preload(formats);
        }
    }
    fn effect(&mut self, e: &port::Effect) {
        self.0.borrow_mut().calls.push(MockCall::Effect(e.clone()));
    }
    fn refresh(&mut self, r: &port::Refresh) {
        let mut core = self.0.borrow_mut();
        core.calls.push(MockCall::Refresh(*r));
        match r.what {
            port::RefreshWhat::ConsentInfo => {
                let info = core.consent_info(port::ConsentTrigger::Update);
                core.emit(1, ProviderEvent::ConsentInfo(Box::new(info)));
            }
            port::RefreshWhat::Entitlements => core.entitlements(Some(r.id)),
            port::RefreshWhat::Unfinished => core.redeliver_unfinished(1),
            port::RefreshWhat::Catalog => core.catalog(),
            port::RefreshWhat::RemoteConfig => core.remote_values(Some(r.id)),
        }
    }
    fn finish(&mut self, f: &port::Finish) {
        let mut core = self.0.borrow_mut();
        core.calls.push(MockCall::Finish(f.clone()));
        core.pending_finish.push(f.clone());
    }
    fn poll(&mut self, sink: &mut Vec<ProviderEvent>) {
        self.0.borrow_mut().poll(sink);
    }
}

impl MockHandle {
    /// Move the mock's clock: the host tick and the wall clock in UTC milliseconds.
    pub fn set_clock(&self, tick: u64, utc_ms: u64) {
        let mut core = self.0.borrow_mut();
        core.tick = tick;
        core.utc_ms = utc_ms;
    }
    pub fn tick(&self) -> u64 {
        self.0.borrow().tick
    }
    /// Reseed the random stream (a relaunch is a new process).
    pub fn reseed(&self, seed: u64) {
        self.0.borrow_mut().rng = RandomStream::seeded(seed);
    }
    /// Deliver `event` at the next poll, after it passes `port::validate`.
    pub fn queue(&self, event: ProviderEvent) {
        let mut core = self.0.borrow_mut();
        let tick = core.tick;
        core.emit_at(tick, event);
    }
    /// Re-report every unfinished transaction at the next poll (the store's redelivery).
    pub fn redeliver(&self) {
        self.0.borrow_mut().redeliver = true;
    }
    /// Reverse the order of the events the next poll delivers (callbacks out of order).
    pub fn reorder_next_poll(&self) {
        self.0.borrow_mut().reorder_next = true;
    }
    /// Every call so far.
    pub fn calls(&self) -> Vec<MockCall> {
        self.0.borrow().calls.clone()
    }
    /// Every call so far, forgotten.
    pub fn take_calls(&self) -> Vec<MockCall> {
        std::mem::take(&mut self.0.borrow_mut().calls)
    }
    pub fn dispatches(&self) -> Vec<port::OutboundRequest> {
        self.calls()
            .into_iter()
            .filter_map(|call| match call {
                MockCall::Dispatch(r) => Some(r),
                _ => None,
            })
            .collect()
    }
    pub fn finishes(&self) -> Vec<port::Finish> {
        self.calls()
            .into_iter()
            .filter_map(|call| match call {
                MockCall::Finish(f) => Some(f),
                _ => None,
            })
            .collect()
    }
    pub fn effects(&self) -> Vec<port::Effect> {
        self.calls()
            .into_iter()
            .filter_map(|call| match call {
                MockCall::Effect(e) => Some(e),
                _ => None,
            })
            .collect()
    }
    /// Events the mock built that its own `port::validate` refused (a mock bug if any).
    pub fn rejected(&self) -> Vec<String> {
        self.0.borrow().rejected.clone()
    }
    pub fn store(&self) -> MockStore {
        self.0.borrow().store.clone()
    }
    /// Events not yet delivered.
    pub fn undelivered(&self) -> usize {
        self.0.borrow().due.len()
    }
}
