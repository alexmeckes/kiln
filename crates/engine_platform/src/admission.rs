//! The host-channel handler: the contract's boundary steps 1-3 and per-kind dispatch.
//!
//! [`handle`] runs on every step call, including paused ones (K3). It takes the platform
//! resources out of the world for the call (so the manifest extension and entity lifetimes
//! can be read while state is mutated), runs [`run`], and puts them back. Only an internal
//! invariant violation returns `Err`, which quarantines the runtime; every malformed,
//! oversize, stale or unknown message becomes a receipt (I9).
//!
//! Kinds owned here: `host.session`, `host.ready`, `clock.sample`, `lifecycle.resumed`,
//! `request.result`, stale-session receipts and step 3. Every other kind goes to exactly
//! one stub function (see `services`, `monetization` and `ledger`).
use crate::api::capability;
use crate::manifest::{Activation, PlatformManifest};
use crate::state::{Ctx, HostSession, PlatformOwners, PlatformState};
use crate::wire::{
    self, HostKind, HostMessage, Outcome, ReceiptCode, UnsupportedReason, outcome_legal,
};
use crate::{clock, ledger, monetization, services};
use engine_core::{EngineWorld, InputMessage, host_channels::HostBoundary};
use std::collections::BTreeSet;

/// The registered handler of channel `engine.platform@1`.
pub fn handle(
    world: &mut EngineWorld,
    boundary: &HostBoundary,
    messages: &[InputMessage],
) -> Result<(), String> {
    let mut state = world
        .resource_mut::<PlatformState>()
        .map(std::mem::take)
        .ok_or("engine.platform@1 is not registered")?;
    let Some(mut owners) = world.resource_mut::<PlatformOwners>().map(std::mem::take) else {
        *world
            .resource_mut::<PlatformState>()
            .ok_or("engine.platform@1 vanished")? = state;
        return Err("engine.platform_owners@1 is not registered".into());
    };
    let result = match world.extension::<PlatformManifest>() {
        Some(manifest) => {
            let mut ctx = Ctx {
                state: &mut state,
                owners: &mut owners,
                manifest,
                world,
                tick: boundary.tick,
                deferred: BTreeSet::new(),
            };
            run(&mut ctx, messages);
            Ok(())
        }
        None => Err("engine.platform_manifest@1 is not registered".to_string()),
    };
    *world
        .resource_mut::<PlatformState>()
        .ok_or("engine.platform@1 vanished")? = state;
    *world
        .resource_mut::<PlatformOwners>()
        .ok_or("engine.platform_owners@1 vanished")? = owners;
    result
}

/// One platform boundary: steps 1, 2 and 3.
pub fn run(ctx: &mut Ctx, messages: &[InputMessage]) {
    begin_boundary(ctx);
    for message in messages {
        dispatch(ctx, message);
    }
    resolve_unserved(ctx);
}

/// Step 1: count the boundary, reconcile the owners companion, drop records whose owner
/// expired, resolve owned records that came through world travel without an owner entry.
///
/// A companion whose `synced_boundary` is not the previous boundary belongs to a world that
/// has not run a boundary since it was created (travel) or restored (world archive). At
/// such a world's first boundary the wall clock is rebased to the world's tick and entries
/// for records that were abandoned, taken or dropped elsewhere are discarded.
fn begin_boundary(ctx: &mut Ctx) {
    if !ctx.owners.synced_with(ctx.state.boundary) {
        clock::rebase(ctx);
        let records = &ctx.state.requests.records;
        ctx.owners
            .owners
            .retain(|id, _| records.get(id).is_some_and(|record| record.owned));
    }
    ctx.state.boundary += 1;
    ctx.state.effects.appended = 0;
    ctx.state.facts.clock.last_tick = ctx.tick;
    let owned: Vec<u64> = ctx
        .state
        .requests
        .records
        .iter()
        .filter(|(_, record)| record.owned)
        .map(|(id, _)| *id)
        .collect();
    for id in owned {
        match ctx.owners.owners.get(&id) {
            Some(owner) => {
                if !ctx.owner_live(owner) {
                    // A late result for the dropped record becomes an `orphan` receipt.
                    ctx.drop_record(id);
                }
            }
            None => {
                // The record crossed a world transition: its owner is not in this scene.
                let kind = match ctx.state.requests.records.get(&id) {
                    Some(record) => record.kind().name(),
                    None => continue,
                };
                if ctx.resolve(id, Outcome::Abandoned) {
                    ctx.push_receipt(kind, ReceiptCode::OwnerLeftScene, &format!("request {id}"));
                }
                if let Some(record) = ctx.state.requests.records.get_mut(&id) {
                    record.owned = false;
                }
            }
        }
    }
    ctx.owners.synced_boundary = ctx.state.boundary;
}

fn dispatch(ctx: &mut Ctx, message: &InputMessage) {
    let decoded = match wire::decode_detailed(message) {
        Ok(decoded) => decoded,
        Err(failure) => {
            let kind = failure.kind.map_or("unknown", HostKind::name);
            ctx.push_receipt(kind, failure.code, failure.detail);
            return;
        }
    };
    let kind = decoded.message.kind();
    let current = ctx.state.session.as_ref().map(|s| s.session);
    if kind.session_bound() && current != Some(decoded.session) {
        ctx.push_receipt(
            kind.name(),
            ReceiptCode::StaleSession,
            "session is not current",
        );
        return;
    }
    match decoded.message {
        HostMessage::Session(info) => start_session(ctx, decoded.session, info),
        HostMessage::Ready(_) => ctx.state.ready = true,
        HostMessage::ClockSample(sample) => clock::apply_sample(ctx, sample),
        HostMessage::Resumed(_) => {
            ctx.state.facts.lifecycle.resumes += 1;
            clock::begin_away(ctx);
        }
        HostMessage::RequestResult { request, outcome } => {
            apply_result(ctx, request, outcome);
        }
        HostMessage::Update(data) => services::apply_host_update(ctx, data),
        HostMessage::Environment(data) => services::apply_host_environment(ctx, data),
        HostMessage::ConsentStatus(data) => services::apply_consent_status(ctx, data),
        HostMessage::NotificationsStatus(data) => services::apply_notifications_status(ctx, data),
        HostMessage::NotificationsOpened(data) => services::apply_notifications_opened(ctx, data),
        HostMessage::RemoteConfigSnapshot(data) => {
            services::apply_remote_config_snapshot(ctx, data);
        }
        HostMessage::CloudStatus(data) => services::apply_cloud_status(ctx, data),
        HostMessage::AdsAvailability(data) => monetization::apply_ads_availability(ctx, data),
        HostMessage::AdsRevenue(data) => monetization::apply_ads_revenue(ctx, data),
        HostMessage::PurchasesCatalog(data) => monetization::apply_purchases_catalog(ctx, data),
        HostMessage::PurchasesEntitlements(data) => {
            monetization::apply_purchases_entitlements(ctx, data);
        }
        HostMessage::AdsReward(data) => {
            if let (Some(instance), Some(seq)) = (decoded.instance, decoded.seq) {
                ledger::admit_ad_reward(ctx, instance, seq, data);
            }
        }
        HostMessage::PurchasesTransaction(data) => {
            if let (Some(instance), Some(seq)) = (decoded.instance, decoded.seq) {
                ledger::admit_transaction(ctx, instance, seq, data);
            }
        }
        HostMessage::PurchasesFinished(data) => ledger::purchases_finished(ctx, data),
        HostMessage::PurchasesRevoked(data) => ledger::purchases_revoked(ctx, data),
        HostMessage::JournalFloor(data) => ledger::journal_floor(ctx, data),
    }
}

/// `host.session`: interrupt other-session requests, install, clear `ready`, count it,
/// activate staged config when the manifest says `NextSession`, upsert the instance mark.
/// A session equal to the current one is a no-op.
fn start_session(ctx: &mut Ctx, session: uuid::Uuid, info: wire::SessionInfo) {
    if ctx.state.session.as_ref().map(|s| s.session) == Some(session) {
        return;
    }
    let other: Vec<u64> = ctx
        .state
        .requests
        .records
        .values()
        .filter(|record| record.pending() && record.session != session)
        .map(|record| record.id)
        .collect();
    for id in other {
        ctx.resolve(id, Outcome::Interrupted);
    }
    let instance = info.instance;
    ctx.state.session = Some(HostSession { session, info });
    ctx.state.ready = false;
    ctx.state.facts.lifecycle.sessions += 1;
    // Session-scoped facts the new attach delivers again; durable facts stay.
    let facts = &mut ctx.state.facts;
    facts.ads_availability.clear();
    facts.ads_revenue = None;
    facts.catalog = None;
    facts.environment = None;
    facts.update = None;
    facts.cloud = None;
    ctx.state.receipts.emitted.clear();
    clock::begin_away(ctx);
    if ctx.manifest.config_activation == Activation::NextSession {
        services::activate_staged_config(ctx);
    }
    ledger::upsert_mark(ctx, instance);
}

/// `request.result`: resolve a pending record when the outcome is legal for its kind.
fn apply_result(ctx: &mut Ctx, request: u64, outcome: Outcome) {
    let Some(record) = ctx.state.requests.records.get(&request) else {
        ctx.push_receipt(
            "request.result",
            ReceiptCode::Orphan,
            &format!("request {request}"),
        );
        return;
    };
    let kind = record.kind();
    if !record.pending() {
        ctx.push_receipt(
            kind.name(),
            ReceiptCode::Orphan,
            &format!("request {request} is done"),
        );
    } else if !outcome_legal(kind, &outcome) {
        ctx.push_receipt(
            kind.name(),
            ReceiptCode::IllegalOutcome,
            &format!("request {request}"),
        );
    } else {
        ctx.resolve(request, outcome);
    }
}

/// Step 3: requests issued at an earlier boundary and still pending resolve
/// `unsupported{no_host}` without a session, or `unsupported{reason}` when the session's
/// capability for the kind's service is unavailable. `persistence.flush` maps to no
/// service and resolves only `no_host`.
fn resolve_unserved(ctx: &mut Ctx) {
    let boundary = ctx.state.boundary;
    let has_session = ctx.state.session.is_some();
    let mut resolutions = Vec::new();
    for record in ctx.state.requests.records.values() {
        if !record.pending() || record.issued_boundary >= boundary {
            continue;
        }
        let reason = if !has_session {
            Some(UnsupportedReason::NoHost)
        } else {
            record.kind().service().and_then(|service| {
                let capability = capability(ctx.state, service);
                (!capability.available)
                    .then_some(capability.reason.unwrap_or(UnsupportedReason::Platform))
            })
        };
        if let Some(reason) = reason {
            resolutions.push((record.id, reason));
        }
    }
    for (id, reason) in resolutions {
        ctx.resolve(id, Outcome::unsupported(reason));
    }
}
