//! Provider events into journal entries and facts (the inbound half of the driver).
//!
//! Everything here runs from `pump` and `before_step`: it may journal, queue facts and
//! change driver bookkeeping, and never calls a provider method other than `poll`.
use super::journal::Body;
use super::timing::{self, AdSlot};
use super::{LaunchGather, MAX_SHOWS, PlatformHost, Show, ShowPhase, Tag};
use crate::port::{self, ProviderEvent};
use engine_numeric::BigNum;
use engine_platform::PlatformView;
use engine_platform::durable::durable_view;
use engine_platform::manifest::ConfigType;
use engine_platform::wire::{
    AdFormat, AdsRevenue, CatalogProduct, ConfigSource, EntitlementItem, FailReason, FinishStatus,
    HostMessage, Outcome, PurchasesCatalog, PurchasesEntitlements, PurchasesFinished,
    PurchasesRevoked, RemoteConfigSnapshot, RequestKind, Service, Transaction, TxState,
    outcome_legal,
};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

const LIVE_OPS_MIN_BUILD: &str = "engine_min_build";
const LIVE_OPS_RECOMMENDED_BUILD: &str = "engine_recommended_build";
const EXPERIMENT_PREFIX: &str = "engine_exp_";

fn push_hex(out: &mut String, bytes: &[u8]) {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    for &byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
}

/// D10: the store's id when it is at most 128 bytes of `[A-Za-z0-9._:-]`, otherwise `h:`
/// plus the lowercase hex SHA-256 of the store id.
pub fn transaction_id(store_id: &str) -> String {
    if engine_platform::wire::id_ok(store_id) {
        return store_id.to_owned();
    }
    let digest = Sha256::digest(store_id.as_bytes());
    let mut id = String::with_capacity(66);
    id.push_str("h:");
    push_hex(&mut id, &digest);
    id
}

impl PlatformHost {
    pub(super) fn handle_event(&mut self, view: &PlatformView<'_>, event: ProviderEvent, now: u64) {
        match event {
            ProviderEvent::Capabilities(capabilities) => {
                // The session's capabilities were fixed at attach; the answer applies to
                // the next one.
                self.caps_overlay = Some(capabilities);
            }
            ProviderEvent::Result(result) => self.on_result(view, result),
            ProviderEvent::AdsLoaded(unit) => self.on_ad_loaded(unit, now),
            ProviderEvent::AdsLoadFailed(failed) => {
                self.ad_slot(failed.format, &failed.unit_id).failed(now);
                self.set_availability(failed.format, &failed.unit_id, false);
            }
            ProviderEvent::AdsExpired(unit) => {
                self.ad_slot(unit.format, &unit.unit_id).expired();
                self.set_availability(unit.format, &unit.unit_id, false);
                self.preload_resend = true;
            }
            ProviderEvent::AdsPresented(event) => {
                self.touch(event.id);
                if let Some(show) = self.shows.get_mut(&event.id) {
                    show.on_screen = true;
                } else {
                    self.note(format!("ads.presented for unknown show {}", event.id));
                }
            }
            ProviderEvent::AdsShowFailed(failed) => {
                if self.shows.contains_key(&failed.id) {
                    self.note(format!("ads.show_failed {}: {}", failed.id, failed.code));
                    self.finish_request(
                        failed.id,
                        Outcome::Failed {
                            reason: FailReason::ShowFailed,
                        },
                        None,
                    );
                } else {
                    self.note(format!("ads.show_failed for unknown show {}", failed.id));
                }
            }
            ProviderEvent::AdsImpression(event) | ProviderEvent::AdsClicked(event) => {
                self.touch(event.id);
            }
            ProviderEvent::AdsReward(reward) => self.on_reward(reward),
            ProviderEvent::AdsDismissed(event) => {
                self.touch(event.id);
                match self.shows.get_mut(&event.id) {
                    Some(show) if show.dismissed_ms.is_none() => {
                        show.dismissed_ms = Some(now);
                        show.on_screen = false;
                    }
                    Some(_) => self.note(format!("repeated or late ads.dismissed {}", event.id)),
                    None => self.note(format!("ads.dismissed for unknown show {}", event.id)),
                }
            }
            ProviderEvent::AdsSurfaceCleared(event) => {
                self.touch(event.id);
                match self.shows.get_mut(&event.id) {
                    Some(show) => {
                        show.on_screen = false;
                        show.cleared_ms.get_or_insert(now);
                    }
                    None => self.note(format!("ads.surface_cleared for unknown show {}", event.id)),
                }
            }
            ProviderEvent::AdsPaid(paid) => self.on_paid(paid),
            ProviderEvent::ConsentInfo(info) => {
                if info.trigger == port::ConsentTrigger::Update {
                    self.consent_update_done = true;
                    if self.launch_gather == LaunchGather::WaitingForUpdate {
                        self.launch_gather = LaunchGather::Due;
                    }
                } else if self.launch_gather == LaunchGather::Running {
                    self.launch_gather = LaunchGather::Done;
                }
                self.journal.consent = Some((*info).clone());
                self.journal.mark_dirty();
                self.consent_info = Some(*info);
                self.status_dirty = true;
            }
            ProviderEvent::ConsentFormDismissed(dismissed) => {
                self.touch(dismissed.id);
                if self.gather_id == Some(dismissed.id)
                    && self.launch_gather == LaunchGather::Running
                {
                    self.launch_gather = LaunchGather::Done;
                }
            }
            ProviderEvent::TrackingStatus(status) => {
                self.att = status.att;
                self.journal.att = Some(status.att);
                self.journal.mark_dirty();
                self.status_dirty = true;
            }
            ProviderEvent::PurchasesTransaction(transaction) => {
                self.on_transaction(view, transaction);
            }
            ProviderEvent::PurchasesEntitlements(snapshot) => self.on_entitlements(view, snapshot),
            ProviderEvent::PurchasesCatalog(catalog) => self.on_catalog(view, catalog),
            ProviderEvent::PurchasesFinished(finished) => self.on_finished(finished),
            ProviderEvent::PurchasesFinishFailed(failed) => {
                if let Some(index) = self.journal.find_store(&failed.store_transaction_id) {
                    let entry = &mut self.journal.entries[index];
                    entry.finish_inflight = false;
                    entry.finish_retry_at = Some(now + timing::FINISH_RETRY_MS);
                    self.note(format!(
                        "finish of {} failed: {}",
                        failed.store_transaction_id, failed.code
                    ));
                }
            }
            ProviderEvent::RemoteConfigValues(values) => self.on_remote_values(view, values),
            ProviderEvent::NotificationsStatus(status) => {
                self.queue_fact(HostMessage::NotificationsStatus(status));
            }
            ProviderEvent::NotificationsOpened(opened) => {
                self.queue_fact(HostMessage::NotificationsOpened(opened));
            }
        }
    }

    /// A provider event for a request: its watchdog starts over.
    fn touch(&mut self, id: u64) {
        if let Some(request) = self.dispatched.get_mut(&id) {
            request.active_ms = 0;
        }
    }

    /// Resolve a dispatched request with `outcome` (a `request.result` fact).
    pub(super) fn finish_request(&mut self, id: u64, outcome: Outcome, after_seq: Option<u64>) {
        self.dispatched.remove(&id);
        let session = self.session;
        let tag = if let Some(show) = self.shows.get_mut(&id) {
            if show.phase == ShowPhase::ResultQueued {
                return;
            }
            show.phase = ShowPhase::ResultQueued;
            if Some(show.session) != session {
                // The previous session's request was interrupted at the attach (cw09);
                // results are session-fenced, so this one travels nowhere.
                self.note(format!(
                    "show {id} of a previous session ended; its result is not delivered"
                ));
                return;
            }
            Tag::ShowResult(id)
        } else {
            Tag::Plain
        };
        self.queue(
            HostMessage::RequestResult {
                request: id,
                outcome,
            },
            after_seq,
            tag,
        );
    }

    fn on_result(&mut self, view: &PlatformView<'_>, result: port::ResultEvent) {
        if self.gather_id == Some(result.id) {
            if self.launch_gather == LaunchGather::Running {
                self.launch_gather = LaunchGather::Done;
            }
            return;
        }
        let Some(request) = self.dispatched.get(&result.id) else {
            self.note(format!("result for unknown request {}", result.id));
            return;
        };
        let kind: RequestKind = request.kind;
        let mut outcome = result.outcome;
        let mut after_seq = None;
        if let Outcome::Purchased { transaction_id } = &outcome {
            // The provider names the store's id; the simulation sees the D10 id, after the
            // grant that carries it, or `already_owned` when the ledger holds the id.
            let id = transaction_id_of(transaction_id);
            if matches!(
                view.transaction_state(&id),
                Some(TxState::Granted | TxState::Finished | TxState::Revoked)
            ) {
                outcome = Outcome::AlreadyOwned;
            } else {
                after_seq = self
                    .journal
                    .find_store(transaction_id)
                    .and_then(|i| self.journal.entries[i].seq);
                outcome = Outcome::Purchased { transaction_id: id };
            }
        }
        if matches!(outcome, Outcome::Closed { .. }) || !outcome_legal(kind, &outcome) {
            self.note(format!(
                "dropped an illegal {} outcome for request {}",
                kind.name(),
                result.id
            ));
            return;
        }
        self.finish_request(result.id, outcome, after_seq);
    }

    // ------------------------------------------------------------------- ads

    fn ad_slot(&mut self, format: AdFormat, unit: &str) -> &mut AdSlot {
        self.ad_slots.entry((format, unit.to_owned())).or_default()
    }

    fn on_ad_loaded(&mut self, unit: port::AdUnit, now: u64) {
        self.ad_slot(unit.format, &unit.unit_id).loaded(now);
        self.set_availability(unit.format, &unit.unit_id, true);
    }

    /// `ads.availability` for every manifest placement of `format` that resolves to `unit`.
    fn set_availability(&mut self, format: AdFormat, unit: &str, ready: bool) {
        let b = &self.cfg.bindings;
        let placements =
            b.placements_for_unit(unit, self.cfg.platform, self.cfg.profile, self.cfg.channel);
        for placement in placements {
            if self.availability.get(&placement) == Some(&ready) {
                continue;
            }
            self.availability.insert(placement.clone(), ready);
            self.queue_fact(HostMessage::AdsAvailability(
                engine_platform::wire::AdsAvailability {
                    format,
                    placement,
                    ready,
                },
            ));
        }
    }

    /// J1: at most one journaled reward per dispatched `ads.show` id.
    fn on_reward(&mut self, reward: port::AdsRewardEvent) {
        self.touch(reward.id);
        let Some(show) = self.shows.get_mut(&reward.id) else {
            self.note(format!(
                "dropped an ads.reward for show {} this process never dispatched",
                reward.id
            ));
            return;
        };
        if show.reward_seq.is_some() {
            self.note(format!(
                "dropped a repeated ads.reward for show {}",
                reward.id
            ));
            return;
        }
        let (placement, session) = (show.placement.clone(), show.session);
        let index = self.journal.add_grant(Body::AdReward { placement });
        let entry = &mut self.journal.entries[index];
        entry.session = Some(session);
        entry.request = Some(reward.id);
        let seq = entry.seq;
        if let Some(show) = self.shows.get_mut(&reward.id) {
            show.reward_seq = seq;
        }
    }

    fn on_paid(&mut self, paid: port::AdsPaid) {
        let placement = paid
            .id
            .and_then(|id| self.shows.get(&id))
            .map(|show| show.placement.clone())
            .or_else(|| {
                self.cfg
                    .bindings
                    .placements_for_unit(
                        &paid.unit_id,
                        self.cfg.platform,
                        self.cfg.profile,
                        self.cfg.channel,
                    )
                    .into_iter()
                    .next()
            });
        let Some(placement) = placement else {
            self.note(format!("ads.paid for unmapped unit {}", paid.unit_id));
            return;
        };
        self.queue_fact(HostMessage::AdsRevenue(AdsRevenue {
            format: paid.format,
            placement: placement.clone(),
            value_micros: paid.value_micros,
            currency: paid.currency.clone(),
            precision: paid.precision,
        }));
        if self.cfg.bindings.analytics.provider == crate::bindings::AnalyticsProvider::Gameanalytics
        {
            self.pending_paid.push(port::AdsPaidEffect {
                format: paid.format,
                placement,
                unit_id: paid.unit_id,
                value_micros: paid.value_micros,
                currency: paid.currency,
                precision: paid.precision,
            });
        }
    }

    /// Missing dismiss (5,000 ms after `ads.surface_cleared`) and the reward hold (J7).
    pub(super) fn drive_shows(&mut self, now: u64) {
        if self.shows.is_empty() {
            return;
        }
        let mut results = Vec::new();
        for (id, show) in &mut self.shows {
            if show.phase != ShowPhase::Active {
                continue;
            }
            if show.dismissed_ms.is_none()
                && let Some(cleared) = show.cleared_ms
                && now.saturating_sub(cleared) >= timing::MISSING_DISMISS_MS
            {
                show.dismissed_ms = Some(now);
                super::push_log(
                    &mut self.log,
                    format!(
                        "synthesized ads.dismissed {id}: none arrived {} ms after surface_cleared",
                        timing::MISSING_DISMISS_MS
                    ),
                );
            }
            let Some(dismissed) = show.dismissed_ms else {
                continue;
            };
            if let Some(seq) = show.reward_seq {
                results.push((*id, true, Some(seq)));
            } else if now.saturating_sub(dismissed) >= timing::REWARD_HOLD_MS {
                results.push((*id, false, None));
            }
        }
        for (id, rewarded, after_seq) in results {
            self.finish_request(id, Outcome::Closed { rewarded }, after_seq);
        }
        // Old finished shows only matter for repeated reward callbacks.
        while self.shows.len() > MAX_SHOWS {
            let Some(oldest) = self
                .shows
                .iter()
                .find(|(_, show)| show.phase == ShowPhase::ResultQueued)
                .map(|(id, _)| *id)
            else {
                break;
            };
            self.shows.remove(&oldest);
        }
        // A previous session's show that never ends has no watchdog; drop the excess.
        while self.shows.len() > MAX_SHOWS {
            let session = self.session;
            let Some(stale) = self
                .shows
                .iter()
                .find(|(_, show)| Some(show.session) != session)
                .map(|(id, _)| *id)
            else {
                break;
            };
            self.shows.remove(&stale);
            self.note(format!("forgot show {stale} of a previous session"));
        }
    }

    /// Request ids come from the world's checkpointed serial, so a new or restored world
    /// can reuse the id of a previous session's show: the new request wins, and a later
    /// provider event for that id belongs to it.
    pub(super) fn retire_previous_show(&mut self, id: u64) {
        let session = self.session;
        if self
            .shows
            .get(&id)
            .is_some_and(|show| Some(show.session) != session)
        {
            self.shows.remove(&id);
            self.note(format!(
                "retired show {id} of a previous session: this session's request {id} reuses its id"
            ));
        }
    }

    /// 120 s of ACTIVE time without a provider event resolves `failed{timeout}`.
    pub(super) fn drive_watchdog(&mut self) {
        if self.dispatched.is_empty() {
            return;
        }
        let mut expired: Option<Vec<u64>> = None;
        for (id, request) in &self.dispatched {
            if request.active_ms >= timing::WATCHDOG_ACTIVE_MS {
                expired.get_or_insert_with(Vec::new).push(*id);
            }
        }
        if let Some(expired) = expired {
            for id in expired {
                self.note(format!("request {id} timed out"));
                self.finish_request(
                    id,
                    Outcome::Failed {
                        reason: FailReason::Timeout,
                    },
                    None,
                );
            }
        }
    }

    pub(super) fn register_show(&mut self, id: u64, placement: String) {
        let Some(session) = self.session else { return };
        self.shows.insert(
            id,
            Show {
                placement,
                session,
                on_screen: false,
                reward_seq: None,
                cleared_ms: None,
                dismissed_ms: None,
                phase: ShowPhase::Active,
            },
        );
    }

    // ------------------------------------------------------------- purchases

    /// J11 and the mapping of a store transaction to a journal entry, a revocation or a
    /// host-only update.
    fn on_transaction(&mut self, view: &PlatformView<'_>, event: port::StoreTransaction) {
        self.touch(event.request_id.unwrap_or(u64::MAX));
        let store_id = event.store_transaction_id.clone();
        let tx_id = transaction_id(&store_id);
        let platform = self.cfg.platform;
        let product = self
            .cfg
            .bindings
            .product_for_store(&event.store_product, platform);
        let consume = product.as_deref().is_some_and(|key| {
            view.manifest().products.iter().any(|p| {
                p.key == key && p.kind == engine_platform::manifest::ProductKind::Consumable
            })
        });
        let first = self.seen_stores.insert(store_id.clone());
        // J2's threshold: above the world's mark and any floor the driver has queued.
        let mark = view
            .mark(&self.instance)
            .unwrap_or(0)
            .max(self.pending_floor.unwrap_or(0));
        let world = view.transaction_state(&tx_id);
        let existing = self.journal.find_store(&store_id);
        let finished = world == Some(TxState::Finished)
            || existing.is_some_and(|i| self.journal.entries[i].finished);

        // The store still lists something the journal or the ledger marks finished: finish
        // it again, once per id per session (Play's stale acknowledgement cache).
        if finished && event.revoked_utc_ms.is_none() && self.refinished.insert(store_id.clone()) {
            self.refinish.insert(store_id.clone());
        }
        // A revocation updates the entry's host-only fields; for an id the ledger holds as
        // Granted or Finished it also injects `purchases.revoked` instead of a granting
        // message, and keeps doing so until the ledger shows Revoked (EI-363: a full inbox
        // changes nothing, so the redelivery must continue).
        if let Some(revoked_utc_ms) = event.revoked_utc_ms {
            if let Some(index) = existing
                && let Body::Purchase { transaction, .. } = &mut self.journal.entries[index].body
                && transaction.revoked_utc_ms.is_none()
            {
                transaction.revoked_utc_ms = event.revoked_utc_ms;
                transaction.revocation = event.revocation;
                transaction.revoked_percent_milli = event.revoked_percent_milli;
                self.journal.mark_dirty();
            }
            if matches!(world, Some(TxState::Granted | TxState::Finished)) {
                self.revocations.insert(
                    tx_id.clone(),
                    PurchasesRevoked {
                        transaction_id: tx_id,
                        revoked_utc_ms,
                        revocation: event.revocation,
                        revoked_percent_milli: event.revoked_percent_milli,
                    },
                );
                return;
            }
            if world == Some(TxState::Revoked) {
                return;
            }
        }
        if !first {
            // At most one journal entry per id per session.
            return;
        }

        // The world already holds it: nothing to inject. Keep the store token so a durable
        // save that lists it can finish it.
        if matches!(
            world,
            Some(TxState::Granted | TxState::Finished | TxState::Revoked)
        ) {
            if existing.is_none() {
                let transaction = self.wire_transaction(&event, &tx_id, product);
                let index = self.journal.add_ticket(Body::Purchase {
                    store_id: store_id.clone(),
                    transaction,
                    consume,
                });
                self.journal.entries[index].ledger = world;
            }
            return;
        }
        // The journal holds it above the world's mark: update host-only fields.
        if let Some(index) = existing
            && self.journal.entries[index]
                .seq
                .is_some_and(|seq| seq > mark)
        {
            let entry = &mut self.journal.entries[index];
            if let Body::Purchase { transaction, .. } = &mut entry.body
                && event.revoked_utc_ms.is_some()
                && transaction.revoked_utc_ms.is_none()
            {
                transaction.revoked_utc_ms = event.revoked_utc_ms;
                transaction.revocation = event.revocation;
                transaction.revoked_percent_milli = event.revoked_percent_milli;
                self.journal.mark_dirty();
            }
            return;
        }
        // A new entry (or a re-evaluation of a Withheld or Unknown one).
        if self.journal.over_hard_bound() {
            self.note(format!(
                "journal over its hard bound: dropped store transaction {store_id} (the store redelivers)"
            ));
            return;
        }
        let transaction = self.wire_transaction(&event, &tx_id, product);
        if let Some(older) = existing {
            // A redelivery after a floor or a re-evaluation supersedes the older entry.
            self.journal.entries.remove(older);
        }
        let index = self.journal.add_grant(Body::Purchase {
            store_id,
            transaction,
            consume,
        });
        let request = event
            .request_id
            .filter(|id| self.dispatched.contains_key(id));
        let entry = &mut self.journal.entries[index];
        entry.session = self.session;
        entry.request = request;
    }

    fn wire_transaction(
        &self,
        event: &port::StoreTransaction,
        tx_id: &str,
        product: Option<String>,
    ) -> Transaction {
        Transaction {
            id: tx_id.to_owned(),
            original_id: event
                .original_store_transaction_id
                .as_deref()
                .map_or_else(|| tx_id.to_owned(), transaction_id),
            product,
            store_product: event.store_product.clone(),
            quantity: event.quantity,
            purchased_utc_ms: event.purchased_utc_ms,
            environment: event.environment,
            verification: event.verification,
            ownership: event.ownership,
            revoked_utc_ms: event.revoked_utc_ms,
            revocation: event.revocation,
            revoked_percent_milli: event.revoked_percent_milli,
        }
    }

    fn on_finished(&mut self, finished: port::StoreFinished) {
        let Some(index) = self.journal.find_store(&finished.store_transaction_id) else {
            self.note(format!(
                "finish answer for unknown transaction {}",
                finished.store_transaction_id
            ));
            return;
        };
        let entry = &mut self.journal.entries[index];
        entry.finish_inflight = false;
        entry.finish_retry_at = None;
        if !entry.finished {
            entry.finished = true;
            entry.finish_status = match finished.status {
                FinishStatus::Ok => FinishStatus::Ok,
                FinishStatus::UnknownTransaction => FinishStatus::UnknownTransaction,
            };
            self.journal.mark_dirty();
        }
    }

    /// Queue `purchases.finished` for every finished entry the world's ledger has not
    /// confirmed, until it shows the id `Finished` or no longer holds it (J4).
    pub(super) fn queue_finished_resends(&mut self, w: &engine_core::EngineWorld) {
        if self.session.is_none() || self.replay() {
            return;
        }
        let has_finished = self.journal.entries.iter().any(|entry| entry.finished);
        if self.revocations.is_empty() && !has_finished {
            return;
        }
        let Some(view) = engine_platform::view(w) else {
            return;
        };
        self.queue_revocations(&view);
        if !has_finished {
            return;
        }
        let candidates: Vec<(String, FinishStatus)> = self
            .journal
            .entries
            .iter()
            .filter(|entry| entry.finished)
            .filter_map(|entry| Some((entry.tx_id()?.to_owned(), entry.finish_status)))
            .collect();
        if candidates.is_empty() {
            return;
        }
        let durable = durable_view(w);
        for (tx_id, status) in candidates {
            let confirmed = match view.transaction_state(&tx_id) {
                None | Some(TxState::Finished | TxState::Withheld | TxState::Unknown) => true,
                Some(TxState::Revoked) => durable
                    .as_ref()
                    .is_none_or(|v| !v.finish_queue.contains(&tx_id)),
                Some(TxState::Granted) => false,
            };
            let queued = self.outbox.iter().any(|queued| {
                matches!(&queued.msg, HostMessage::PurchasesFinished(f) if f.transaction_id == tx_id)
            });
            if !confirmed && !queued {
                self.queue_fact(HostMessage::PurchasesFinished(PurchasesFinished {
                    transaction_id: tx_id,
                    status,
                }));
            }
        }
    }

    /// Revocations the ledger has not applied yet travel again until it shows `Revoked`.
    fn queue_revocations(&mut self, view: &PlatformView<'_>) {
        if self.revocations.is_empty() {
            return;
        }
        let pending: Vec<PurchasesRevoked> = self.revocations.values().cloned().collect();
        for revocation in pending {
            let id = revocation.transaction_id.clone();
            if !matches!(
                view.transaction_state(&id),
                Some(TxState::Granted | TxState::Finished)
            ) {
                self.revocations.remove(&id);
                continue;
            }
            let queued = self.outbox.iter().any(|queued| {
                matches!(&queued.msg, HostMessage::PurchasesRevoked(r) if r.transaction_id == id)
            });
            if !queued {
                self.queue_fact(HostMessage::PurchasesRevoked(revocation));
            }
        }
    }

    fn on_entitlements(&mut self, view: &PlatformView<'_>, snapshot: port::StoreEntitlements) {
        let platform = self.cfg.platform;
        let mut complete = snapshot.complete;
        let basis = snapshot
            .refresh_id
            .and_then(|id| self.refresh_basis.get(&id).copied());
        if complete && basis.is_none() {
            // Without a driver-issued refresh the snapshot's basis is unknown.
            complete = false;
        }
        let items: Vec<EntitlementItem> = snapshot
            .items
            .iter()
            .filter_map(|item| {
                let product = self
                    .cfg
                    .bindings
                    .product_for_store(&item.store_product, platform)?;
                view.manifest()
                    .products
                    .iter()
                    .any(|p| p.key == product)
                    .then_some(EntitlementItem {
                        product,
                        state: item.state,
                        original_transaction_id: transaction_id(
                            &item.original_store_transaction_id,
                        ),
                        expires_utc_ms: item.expires_utc_ms,
                        ownership: item.ownership,
                    })
            })
            .collect();
        self.queue_fact(HostMessage::PurchasesEntitlements(PurchasesEntitlements {
            complete,
            basis_serial: basis.unwrap_or_else(|| view.admission_serial()),
            as_of_utc_ms: snapshot.as_of_utc_ms,
            items,
        }));
    }

    fn on_catalog(&mut self, view: &PlatformView<'_>, catalog: port::StoreCatalog) {
        let platform = self.cfg.platform;
        let products: Vec<CatalogProduct> = catalog
            .products
            .into_iter()
            .filter_map(|item| {
                let product = self
                    .cfg
                    .bindings
                    .product_for_store(&item.store_product, platform)?;
                view.manifest()
                    .products
                    .iter()
                    .any(|p| p.key == product)
                    .then_some(CatalogProduct {
                        product,
                        available: item.available,
                        display_price: item.display_price,
                        currency: item.currency,
                        price_micros: item.price_micros,
                        title: item.title,
                    })
            })
            .collect();
        self.queue_fact(HostMessage::PurchasesCatalog(PurchasesCatalog { products }));
    }

    // ---------------------------------------------------------- remote config

    fn on_remote_values(&mut self, view: &PlatformView<'_>, event: port::RemoteValues) {
        self.touch(event.refresh_id.unwrap_or(u64::MAX));
        let manifest = view.manifest();
        // J12: the engine live-ops keys persist in the journal; a build above 2^53 - 1
        // could never travel in `host.update`.
        let mut ops = super::LiveOps {
            min_build: event.values.get(LIVE_OPS_MIN_BUILD).and_then(Value::as_u64),
            recommended_build: event
                .values
                .get(LIVE_OPS_RECOMMENDED_BUILD)
                .and_then(Value::as_u64),
            ..super::LiveOps::default()
        };
        for key in super::journal::bound_live_ops(&mut ops) {
            self.note(format!("dropped remote config {key}: above 2^53 - 1"));
        }
        for service in Service::ALL {
            let key = super::journal::service_key(*service);
            let disabled = match event.values.get(&key) {
                Some(Value::Bool(enabled)) => !enabled,
                Some(Value::String(text)) => text == "false",
                Some(Value::Number(n)) => n.as_u64() == Some(0),
                _ => false,
            };
            if disabled {
                ops.disabled.insert(*service);
            }
        }
        let fetched = (event.source == ConfigSource::Network).then_some(event.fetched_utc_ms);
        let changed = self.journal.set_live_ops(ops, fetched);
        if changed {
            self.queue_host_update();
        }

        let mut values: BTreeMap<String, Value> = BTreeMap::new();
        let mut experiments: BTreeMap<String, String> = BTreeMap::new();
        for (key, value) in &event.values {
            if let Some(name) = key.strip_prefix(EXPERIMENT_PREFIX) {
                if let Value::String(variant) = value
                    && manifest.experiments.iter().any(|e| e.key == name)
                {
                    experiments.insert(name.to_owned(), variant.clone());
                }
                continue;
            }
            let Some(declared) = manifest.remote_config.iter().find(|k| &k.key == key) else {
                continue;
            };
            let value = match (&declared.ty, value) {
                (ConfigType::Big { .. }, Value::String(text)) => BigNum::parse_lenient(text)
                    .map_or_else(|_| value.clone(), |n| Value::String(n.to_canonical())),
                (ConfigType::Big { .. }, Value::Number(number)) => number
                    .as_u64()
                    .map(|n| Value::String(BigNum::from_u64(n).to_canonical()))
                    .or_else(|| {
                        let f = number.as_f64()?;
                        BigNum::from_f64(f)
                            .ok()
                            .map(|n| Value::String(n.to_canonical()))
                    })
                    .unwrap_or_else(|| value.clone()),
                _ => value.clone(),
            };
            // A number outside the JS-safe range makes the snapshot invalid input.
            if !port::wire_safe(&value) {
                self.note(format!(
                    "dropped remote config {key}: a number outside +-(2^53 - 1)"
                ));
                continue;
            }
            values.insert(key.clone(), value);
        }
        let revision = config_revision(&values);
        self.queue_fact(HostMessage::RemoteConfigSnapshot(RemoteConfigSnapshot {
            revision,
            fetched_utc_ms: event.fetched_utc_ms,
            source: event.source,
            values,
            experiments,
        }));
    }
}

fn transaction_id_of(store_id: &str) -> String {
    transaction_id(store_id)
}

/// The first 32 hex digits of the SHA-256 of the canonical values.
pub fn config_revision(values: &BTreeMap<String, Value>) -> String {
    struct HashWriter<'a>(&'a mut Sha256);
    impl std::io::Write for HashWriter<'_> {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.update(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut hasher = Sha256::new();
    let digest = if serde_json::to_writer(&mut HashWriter(&mut hasher), values).is_ok() {
        hasher.finalize()
    } else {
        Sha256::digest([])
    };
    let mut revision = String::with_capacity(32);
    push_hex(&mut revision, &digest[..16]);
    revision
}
