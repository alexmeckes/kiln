//! The outbound half of the driver: `after_step` dispatches new requests, effects and
//! desired state once, schedules refreshes and finishes, and maps simulation ids to the
//! provider's ids. Nothing here runs from `pump` or `before_step`, and nothing runs after
//! a failed step (J8).
use super::journal::Body;
use super::timing;
use super::{
    Dispatched, HostError, INTERNAL_REQUEST_BASE, LaunchGather, Lifecycle, LoggedRequest,
    MAX_REQUEST_LOG, PlatformHost, Resume,
};
use crate::bindings;
use crate::port::{self, EffectBody, RefreshWhat};
use engine_core::EngineWorld;
use engine_numeric::BigNum;
use engine_platform::PlatformView;
use engine_platform::manifest::ParamType;
use engine_platform::state::RequestRecord;
use engine_platform::wire::{
    AgeTreatment, AllowDeny, Effect, FailReason, Outcome, PlatformRequest, RejectReason,
    RequestKind, Service, UnsupportedReason,
};
use serde_json::{Map, Value};
use std::collections::BTreeSet;

enum Disposition {
    Handled,
    Deferred,
}

impl PlatformHost {
    /// Dispatch what the step just run added, once: new requests, effects, desired state;
    /// then the scheduled refreshes, finishes and ad loads. Nothing after a failed step.
    pub fn after_step(&mut self, w: &EngineWorld, host_ms: u64) -> Result<(), HostError> {
        let view = self.view(w)?;
        self.world_mark = view.mark(&self.instance);
        self.tick_time(host_ms);
        self.settle_inflight(view.boundary());
        if self.replay() || self.faulted || self.session.is_none() {
            return Ok(());
        }
        self.dispatch_requests(&view, host_ms);
        self.dispatch_effects(&view);
        self.refresh_status(&view);
        self.reconcile_changes(&view, host_ms);
        self.lifecycle_refreshes(&view, host_ms);
        self.launch_gather_tick();
        self.finish_tick(host_ms);
        self.update_hint(&view);
        Ok(())
    }

    // -------------------------------------------------------------- requests

    fn dispatch_requests(&mut self, view: &PlatformView<'_>, host_ms: u64) {
        let Some(session) = self.session else { return };
        if view.requests().next().is_none() {
            self.handled.clear();
            return;
        }
        let mut records: Option<Vec<&RequestRecord>> = None;
        for r in view.requests() {
            if r.pending() && r.session == session && !self.handled.contains(&r.id) {
                records.get_or_insert_with(Vec::new).push(r);
            }
        }
        if let Some(records) = records {
            for record in records {
                if let Disposition::Handled = self.dispatch_request(view, record, host_ms) {
                    self.handled.insert(record.id);
                }
            }
        }
        if !self.handled.is_empty() {
            let live: BTreeSet<u64> = view.requests().map(|r| r.id).collect();
            self.handled.retain(|id| live.contains(id));
        }
    }

    fn dispatch_request(
        &mut self,
        view: &PlatformView<'_>,
        record: &RequestRecord,
        host_ms: u64,
    ) -> Disposition {
        let kind = record.kind();
        let id = record.id;
        self.retire_previous_show(id);
        // A service the session reports unavailable is resolved by the world at its next
        // boundary; the provider never sees the request.
        if let Some(service) = kind.service() {
            let available = view
                .session()
                .and_then(|s| s.info.capabilities.get(&service))
                .is_some_and(|c| c.available);
            if !available {
                return Disposition::Handled;
            }
        }
        // Modal system UI starts only in ACTIVE (and ATT after this attach's consent update).
        let modal = matches!(
            kind,
            RequestKind::PurchasesBuy | RequestKind::TrackingAuthorize
        );
        if modal && self.effective_state() != Lifecycle::Active {
            return Disposition::Deferred;
        }
        if kind == RequestKind::TrackingAuthorize {
            if !self.consent_update_done {
                return Disposition::Deferred;
            }
            let treatment = self
                .status
                .map_or(AgeTreatment::Unspecified, |s| s.ads_policy.age_treatment);
            if treatment != AgeTreatment::Unspecified {
                self.finish_request(id, Outcome::unsupported(UnsupportedReason::Policy), None);
                return Disposition::Handled;
            }
        }
        if matches!(kind, RequestKind::AdsShow | RequestKind::PurchasesBuy)
            && self.journal.over_soft_bound()
        {
            self.note(format!(
                "journal backlog: request {id} fails without dispatch"
            ));
            self.finish_request(
                id,
                Outcome::Failed {
                    reason: FailReason::Backlog,
                },
                None,
            );
            return Disposition::Handled;
        }

        let mut params = match serde_json::to_value(&record.request) {
            Ok(Value::Object(mut fields)) => {
                fields.remove("kind");
                fields
            }
            _ => Map::new(),
        };
        let (platform, profile, channel) = (self.cfg.platform, self.cfg.profile, self.cfg.channel);
        let mut placement = None;
        let mut unit_id = None;
        match &record.request {
            PlatformRequest::AdsShow { placement: key, .. } => {
                let Some(unit) = self
                    .cfg
                    .bindings
                    .resolve_unit(key, platform, profile, channel)
                else {
                    return self.reject(id);
                };
                params.insert("unit_id".into(), Value::String(unit.clone()));
                placement = Some(key.clone());
                unit_id = Some(unit);
            }
            PlatformRequest::PurchasesBuy { product, .. } => {
                let Some(store) = self.cfg.bindings.resolve_product(product, platform) else {
                    return self.reject(id);
                };
                params.insert("store_product".into(), Value::String(store.clone()));
                if let Some(option) = self
                    .cfg
                    .bindings
                    .products
                    .get(product)
                    .and_then(|b| b.purchase_option_id.clone())
                {
                    params.insert("purchase_option_id".into(), Value::String(option));
                }
                let _ = store;
            }
            PlatformRequest::ShareImage { url: Some(key), .. } => {
                let Some(url) = self.cfg.bindings.urls.get(key) else {
                    return self.reject(id);
                };
                params.insert("url".into(), Value::String(url.clone()));
            }
            _ => {}
        }

        self.provider.dispatch(&port::OutboundRequest {
            id,
            kind: kind.name().to_owned(),
            params: Value::Object(params),
        });
        let test_unit = unit_id.as_deref().is_some_and(bindings::is_test_unit);
        self.request_log.push(LoggedRequest {
            id,
            kind: kind.name().to_owned(),
            placement: placement.clone(),
            unit_id: unit_id.clone(),
            test_unit,
            host_ms,
        });
        if self.request_log.len() > MAX_REQUEST_LOG {
            self.request_log.remove(0);
        }
        self.dispatched
            .insert(id, Dispatched { kind, active_ms: 0 });
        if let (Some(placement), Some(_)) = (placement, unit_id) {
            self.register_show(id, placement);
        }
        Disposition::Handled
    }

    fn reject(&mut self, id: u64) -> Disposition {
        self.finish_request(
            id,
            Outcome::Rejected {
                reason: RejectReason::UnmappedBinding,
            },
            None,
        );
        Disposition::Handled
    }

    // --------------------------------------------------------------- effects

    fn dispatch_effects(&mut self, view: &PlatformView<'_>) {
        let (lost, entries) = view.effects_after(self.effect_cursor);
        if lost {
            self.note("effect cursor lost: skipped to the oldest retained effect".to_owned());
        }
        if entries.is_empty() && self.pending_paid.is_empty() {
            return;
        }
        let entries: Vec<_> = if entries.is_empty() {
            Vec::new()
        } else {
            entries.to_vec()
        };
        let analytics_allowed = self
            .status
            .is_none_or(|s| s.analytics == AllowDeny::Allowed);
        for entry in entries {
            self.effect_cursor = entry.serial;
            let body = match &entry.effect {
                Effect::HapticsPlay { .. } => Some(entry.effect.clone()),
                Effect::SystemOpenUrl { url } => match self.cfg.bindings.urls.get(url) {
                    Some(resolved) => Some(Effect::SystemOpenUrl {
                        url: resolved.clone(),
                    }),
                    None => {
                        self.note(format!("system.open_url: url key {url} is not mapped"));
                        None
                    }
                },
                Effect::AnalyticsEvent { name, params } => {
                    if self.analytics_gated() && !analytics_allowed {
                        None
                    } else {
                        Some(Effect::AnalyticsEvent {
                            name: name.clone(),
                            params: self.analytics_params(view, name, params),
                        })
                    }
                }
                Effect::PlatformReceipt { .. } => {
                    if self.analytics_gated() && !analytics_allowed {
                        None
                    } else {
                        Some(entry.effect.clone())
                    }
                }
            };
            if let Some(effect) = body {
                self.provider.effect(&port::Effect {
                    serial: entry.serial,
                    effect: EffectBody::World(effect),
                });
            }
        }
        for paid in std::mem::take(&mut self.pending_paid) {
            self.provider.effect(&port::Effect {
                serial: 0,
                effect: EffectBody::ads_paid(paid),
            });
        }
    }

    /// `Big` parameters are sent as `log10` rounded to 3 decimals.
    fn analytics_params(
        &self,
        view: &PlatformView<'_>,
        name: &str,
        params: &std::collections::BTreeMap<String, Value>,
    ) -> std::collections::BTreeMap<String, Value> {
        let declared = view.manifest().analytics.iter().find(|e| e.name == name);
        params
            .iter()
            .map(|(key, value)| {
                let is_big = declared
                    .and_then(|e| e.params.iter().find(|p| &p.name == key))
                    .is_some_and(|p| p.ty == ParamType::Big);
                let value = match (is_big, value) {
                    (true, Value::String(text)) => {
                        let log = BigNum::parse_lenient(text)
                            .ok()
                            .and_then(BigNum::log10)
                            .unwrap_or(0.0);
                        serde_json::Number::from_f64((log * 1000.0).round() / 1000.0)
                            .map_or_else(|| value.clone(), Value::Number)
                    }
                    _ => value.clone(),
                };
                (key.clone(), value)
            })
            .collect()
    }

    // ----------------------------------------------------------- desired state

    /// Reconcile when the world's desired state, the consent types or the crash setting
    /// changed, or an ad load is due again.
    fn reconcile_changes(&mut self, view: &PlatformView<'_>, host_ms: u64) {
        let force = std::mem::take(&mut self.force_reconcile);
        // Ad loads: a failed load retries, a stale one reloads (the provider drops an ad
        // older than 55 minutes before it loads another).
        let mut due = std::mem::take(&mut self.preload_resend);
        for slot in self.ad_slots.values_mut() {
            if slot.retry_due(host_ms) {
                slot.retry_at = None;
                due = true;
            }
            if slot.stale(host_ms) {
                slot.expired();
                due = true;
            }
        }
        if due {
            self.sent.ad_preload = None;
            self.sent.desired_revision = None;
        }
        self.reconcile(view, force);
    }

    /// Send a reconcile carrying what changed since the last one (`force`: everything).
    pub(super) fn reconcile(&mut self, view: &PlatformView<'_>, force: bool) {
        if self.replay() || self.session.is_none() {
            return;
        }
        let desired = view.desired();
        let policy = self.active_policy(view);
        let mode = self.mode;
        // A call that denies analytics_storage or ad_storage makes Analytics delete every
        // user property; the first call that grants a denied type again sends them (and
        // the consent types, so ad_personalization too) again.
        let previous = self
            .sent
            .mode
            .unwrap_or(crate::consent::ConsentMode::DENIED);
        let regrant = self.sent.properties_dirty
            && ((mode.analytics_storage.granted() && !previous.analytics_storage.granted())
                || (mode.ad_storage.granted() && !previous.ad_storage.granted()));
        let enabled = self.status.is_none_or(|s| s.crash == AllowDeny::Allowed);
        let crash = port::CrashCollection {
            enabled,
            delete_unsent: !enabled
                && self.cfg.bindings.crash.consent == bindings::CrashConsent::Consent,
        };
        if !force
            && !regrant
            && self.sent.desired_revision == Some(desired.revision)
            && self.sent.policy == Some(policy)
            && self.sent.mode == Some(mode)
            && self.sent.crash == Some(crash)
        {
            return;
        }

        let plan =
            (force || self.sent.plan.as_ref() != Some(&desired.plan)).then(|| desired.plan.clone());
        let properties = (force
            || regrant
            || self.sent.user_properties.as_ref() != Some(&desired.user_properties))
        .then(|| desired.user_properties.clone());
        let preload = (force || self.sent.ad_preload.as_ref() != Some(&desired.ad_preload))
            .then(|| desired.ad_preload.clone());
        let policy_change = (force || self.sent.policy != Some(policy)).then_some(policy);
        let mode_change = (force || regrant || self.sent.mode != Some(mode)).then_some(mode);
        let crash_change = (force || self.sent.crash != Some(crash)).then_some(crash);
        if plan.is_none()
            && properties.is_none()
            && preload.is_none()
            && policy_change.is_none()
            && mode_change.is_none()
            && crash_change.is_none()
        {
            self.sent.desired_revision = Some(desired.revision);
            return;
        }
        if let Some(plan) = &plan {
            self.sent.plan = Some(plan.clone());
        }
        if let Some(properties) = &properties {
            self.sent.user_properties = Some(properties.clone());
        }
        if let Some(preload) = &preload {
            self.sent.ad_preload = Some(preload.clone());
        }
        self.sent.policy = policy_change.or(self.sent.policy);
        if mode_change.is_some() {
            self.sent.properties_dirty =
                !mode.analytics_storage.granted() || !mode.ad_storage.granted();
            self.sent.mode = mode_change;
        }
        self.sent.crash = crash_change.or(self.sent.crash);
        self.sent.desired_revision = Some(desired.revision);
        self.provider.reconcile(&port::Desired {
            revision: desired.revision,
            notifications: plan,
            user_properties: properties,
            ads_preload: preload,
            ads_request_configuration: policy_change,
            consent_mode: mode_change,
            crash_collection: crash_change,
        });
    }

    // ------------------------------------------------------------- refreshes

    pub(super) fn send_refresh(&mut self, view: &PlatformView<'_>, what: RefreshWhat) {
        if self.replay() {
            return;
        }
        self.refresh_serial += 1;
        let id = self.refresh_serial;
        if what == RefreshWhat::Entitlements {
            // The basis of a complete snapshot: the world's serial when the query was issued.
            self.refresh_basis.insert(id, view.admission_serial());
            while self.refresh_basis.len() > 16 {
                self.refresh_basis.pop_first();
            }
        }
        self.provider.refresh(&port::Refresh { id, what });
    }

    /// Store and consent refreshes at a return to ACTIVE.
    fn lifecycle_refreshes(&mut self, view: &PlatformView<'_>, host_ms: u64) {
        if self.lifecycle != Lifecycle::Active {
            return;
        }
        let Some(Resume {
            from,
            was_background,
            since_ms,
        }) = self.resume.take()
        else {
            return;
        };
        if matches!(from, Lifecycle::Obscured | Lifecycle::Active) {
            return;
        }
        let away = host_ms.saturating_sub(since_ms);
        let caps = |service| {
            view.session()
                .and_then(|s| s.info.capabilities.get(&service))
                .is_some_and(|c| c.available)
        };
        // UMP's stored values and the ATT status are re-read at each resume.
        if caps(Service::Consent) {
            self.send_refresh(view, RefreshWhat::ConsentInfo);
        }
        if caps(Service::Purchases) {
            let long = was_background && away >= timing::BACKGROUND_REFRESH_MS;
            let android = self.cfg.platform == engine_platform::wire::Platform::Android;
            if long || android {
                self.send_refresh(view, RefreshWhat::Entitlements);
                self.send_refresh(view, RefreshWhat::Unfinished);
            }
            if long {
                self.send_refresh(view, RefreshWhat::Catalog);
            }
        }
    }

    /// The launch consent gather: dispatched once this attach's update has answered.
    fn launch_gather_tick(&mut self) {
        if self.launch_gather == LaunchGather::Due {
            self.launch_gather = LaunchGather::Running;
            self.internal_serial += 1;
            let id = INTERNAL_REQUEST_BASE + self.internal_serial - 1;
            self.gather_id = Some(id);
            self.provider.dispatch(&port::OutboundRequest {
                id,
                kind: RequestKind::ConsentGather.name().to_owned(),
                params: Value::Object(Map::new()),
            });
        }
    }

    // --------------------------------------------------------------- finishes

    /// J4: finish what a durable save listed, at most 8 in flight, a failed or unanswered
    /// finish no sooner than 60 s later, and the Play re-finish of an id the store still
    /// lists (once per id per session).
    pub(super) fn finish_tick(&mut self, host_ms: u64) {
        if self.replay() || self.session.is_none() {
            return;
        }
        let in_flight = self
            .journal
            .entries
            .iter()
            .filter(|e| e.finish_inflight && e.finish_retry_at.is_some_and(|at| host_ms < at))
            .count();
        let mut room = timing::MAX_FINISH_IN_FLIGHT.saturating_sub(in_flight);
        let mut sends = Vec::new();
        for entry in &mut self.journal.entries {
            if room == 0 {
                break;
            }
            let Body::Purchase {
                store_id, consume, ..
            } = &entry.body
            else {
                continue;
            };
            let due = entry.finish_retry_at.is_none_or(|at| host_ms >= at);
            let refinish = self.refinish.contains(store_id);
            // `refinish` is only set for an id the journal or the world's ledger already
            // marks finished, so it needs no journal entry to say so (J4).
            if refinish || (entry.finish_allowed && !entry.finished && due) {
                if !refinish {
                    entry.finish_inflight = true;
                    entry.finish_retry_at = Some(host_ms + timing::FINISH_RETRY_MS);
                }
                sends.push((store_id.clone(), *consume));
                room -= 1;
            }
        }
        for (store_id, consume) in sends {
            self.refinish.remove(&store_id);
            self.provider.finish(&port::Finish {
                store_transaction_id: store_id,
                consume,
            });
        }
    }
}
