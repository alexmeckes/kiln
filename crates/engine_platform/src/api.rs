//! The game-facing API: every function of the contract's `engine_platform::api`.
//!
//! Functions take `&EngineWorld` or `&mut EngineWorld` and serve trusted legacy systems;
//! systems that request or read results while the game is paused use
//! `ProcessMode::Always` (the platform boundary itself always runs). A call on a world
//! without the plugin fails with `InvalidParameters` (or returns `None`/empty): the
//! contract's error set is closed.
//!
//! The foundation guards what the validators rely on (counts, shapes, manifest keys,
//! concurrency, the table bound, the effect budget and the revision rule) before
//! delegating the per-service semantics to the stubs. Per-value checks that need the
//! manifest schema (analytics params, user property values) are the stubs' job.
use crate::clock::{self, Elapsed, WallNow, WallStamp};
use crate::manifest::PlatformManifest;
use crate::state::{
    Ctx, Facts, InboxItem, MAX_PLAN, MAX_REQUESTS, MAX_USER_PROPERTIES, PlatformError,
    PlatformOwners, PlatformState, RequestId, RequestRecord, RequestState,
};
use crate::wire::{
    AdFormat, AdsRequestConfiguration, Effect, Outcome, PlanEntry, PlatformRequest, Service,
    UnsupportedReason, key_ok, text_ok_chars,
};
use crate::{ledger, monetization, services};
use engine_core::{EngineWorld, deferred_commands::EntityLifetime};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;
use uuid::Uuid;

pub use crate::services::ConfigView;

/// A service's availability in the current session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Capability {
    pub available: bool,
    /// Set when unavailable: `no_host` without a session, otherwise the host's reason
    /// (`platform` when the host named none or did not list the service).
    pub reason: Option<UnsupportedReason>,
}

/// The capability of `service` in the state's session.
pub fn capability(state: &PlatformState, service: Service) -> Capability {
    let Some(session) = &state.session else {
        return Capability {
            available: false,
            reason: Some(UnsupportedReason::NoHost),
        };
    };
    match session.info.capabilities.get(&service) {
        Some(info) if info.available => Capability {
            available: true,
            reason: None,
        },
        Some(info) => Capability {
            available: false,
            reason: Some(info.reason.unwrap_or(UnsupportedReason::Platform)),
        },
        None => Capability {
            available: false,
            reason: Some(UnsupportedReason::Platform),
        },
    }
}

/// Run `f` with the platform resources taken out of the world.
fn with_ctx<R>(world: &mut EngineWorld, f: impl FnOnce(&mut Ctx) -> R) -> Result<R, PlatformError> {
    let tick = world.tick();
    let mut state = world
        .resource_mut::<PlatformState>()
        .map(std::mem::take)
        .ok_or(PlatformError::InvalidParameters)?;
    let Some(mut owners) = world.resource_mut::<PlatformOwners>().map(std::mem::take) else {
        if let Some(slot) = world.resource_mut::<PlatformState>() {
            *slot = state;
        }
        return Err(PlatformError::InvalidParameters);
    };
    let result = match world.extension::<PlatformManifest>() {
        Some(manifest) => {
            let mut ctx = Ctx {
                state: &mut state,
                owners: &mut owners,
                manifest,
                world,
                tick,
                deferred: BTreeSet::new(),
            };
            Ok(f(&mut ctx))
        }
        None => Err(PlatformError::InvalidParameters),
    };
    if let Some(slot) = world.resource_mut::<PlatformState>() {
        *slot = state;
    }
    if let Some(slot) = world.resource_mut::<PlatformOwners>() {
        *slot = owners;
    }
    result
}

fn state_of(world: &EngineWorld) -> Option<&PlatformState> {
    world.resource::<PlatformState>()
}

// ------------------------------------------------------------------ requests

/// Make a request. `owner` ties the request to an entity of the running world: the record
/// is dropped when that entity is destroyed, and abandoned (`owner_left_scene`) when the
/// world is left. For `share.image` the owner entity is the camera or UI root to capture,
/// so the foundation refuses a `share.image` without one (`InvalidParameters`): the frozen
/// `services::check_request` stub never sees the owner, and PS-2b needs no edit here.
///
/// Checks, in order: parameter shape, the `share.image` owner and manifest keys
/// (`InvalidParameters`, `UnknownKey`), the per-service stub check, concurrency, then the 32-record bound.
pub fn request(
    world: &mut EngineWorld,
    request: PlatformRequest,
    owner: Option<&EntityLifetime>,
) -> Result<RequestId, PlatformError> {
    with_ctx(world, |ctx| {
        request
            .validate_shape()
            .map_err(|_| PlatformError::InvalidParameters)?;
        if matches!(request, PlatformRequest::ShareImage { .. }) && owner.is_none() {
            return Err(PlatformError::InvalidParameters);
        }
        check_keys(ctx, &request)?;
        match request.kind().service() {
            Some(Service::Ads | Service::Purchases) => monetization::check_request(ctx, &request)?,
            _ => services::check_request(ctx, &request)?,
        }
        let group = request.kind().concurrency();
        if ctx
            .state
            .requests
            .records
            .values()
            .any(|record| record.pending() && record.kind().concurrency() == group)
        {
            return Err(PlatformError::Concurrency);
        }
        if ctx.state.requests.records.len() >= MAX_REQUESTS {
            return Err(PlatformError::TableFull);
        }
        if owner.is_some_and(|owner| !ctx.owner_live(owner)) {
            return Err(PlatformError::InvalidParameters);
        }
        let id = ctx.state.requests.serial + 1;
        ctx.state.requests.serial = id;
        ctx.state.requests.records.insert(
            id,
            RequestRecord {
                id,
                session: ctx
                    .state
                    .session
                    .as_ref()
                    .map_or_else(Uuid::nil, |session| session.session),
                request,
                owned: owner.is_some(),
                issued_tick: ctx.tick,
                issued_boundary: ctx.state.boundary,
                state: RequestState::Pending,
            },
        );
        if let Some(owner) = owner {
            ctx.owners.owners.insert(id, owner.clone());
        }
        Ok(RequestId(id))
    })?
}

/// Manifest membership of the keys a request names.
fn check_keys(ctx: &Ctx, request: &PlatformRequest) -> Result<(), PlatformError> {
    let manifest = ctx.manifest;
    let declared = match request {
        PlatformRequest::AdsShow { placement, .. } => {
            manifest.placements.iter().any(|p| &p.key == placement)
        }
        PlatformRequest::PurchasesBuy { product, .. } => {
            manifest.products.iter().any(|p| &p.key == product)
        }
        PlatformRequest::ShareImage { url: Some(url), .. } => {
            manifest.urls.iter().any(|u| &u.0 == url)
        }
        _ => true,
    };
    if declared {
        Ok(())
    } else {
        Err(PlatformError::UnknownKey)
    }
}

/// The record of a request: pending, or finished and not yet taken.
pub fn request_state(world: &EngineWorld, id: RequestId) -> Option<&RequestRecord> {
    state_of(world)?.requests.records.get(&id.0)
}

/// Take a finished request's outcome. **Brief decision:** this removes the record, so
/// games must take every result; a pending record stays.
pub fn take_result(world: &mut EngineWorld, id: RequestId) -> Option<Outcome> {
    with_ctx(world, |ctx| {
        let done = matches!(
            ctx.state.requests.records.get(&id.0)?.state,
            RequestState::Done { .. }
        );
        if !done {
            return None;
        }
        match ctx.drop_record(id.0)?.state {
            RequestState::Done { outcome } => Some(outcome),
            RequestState::Pending => None,
        }
    })
    .ok()
    .flatten()
}

/// Give a pending request up: it resolves locally as `abandoned` and the record stays
/// until taken. Grants are still honored. False when the request is not pending.
pub fn abandon(world: &mut EngineWorld, id: RequestId) -> bool {
    with_ctx(world, |ctx| ctx.resolve(id.0, Outcome::Abandoned)).unwrap_or(false)
}

/// Drain the inbox: grants and entitlement changes in serial order.
pub fn take_inbox(world: &mut EngineWorld) -> Vec<InboxItem> {
    with_ctx(world, |ctx| ledger::take_inbox(ctx.state)).unwrap_or_default()
}

// ------------------------------------------------------------------- effects

/// Append an effect (haptics, schema-checked analytics, `system.open_url`) and return its
/// serial. At most 32 per boundary: `EffectBudget` beyond that.
pub fn emit(world: &mut EngineWorld, effect: Effect) -> Result<u64, PlatformError> {
    with_ctx(world, |ctx| {
        match &effect {
            Effect::AnalyticsEvent { name, params } => {
                if !key_ok(name, 40) || params.len() > 25 {
                    return Err(PlatformError::SchemaViolation);
                }
            }
            Effect::SystemOpenUrl { url } => {
                if !ctx.manifest.urls.iter().any(|u| &u.0 == url) {
                    return Err(PlatformError::UnknownKey);
                }
            }
            Effect::PlatformReceipt { .. } => return Err(PlatformError::SchemaViolation),
            Effect::HapticsPlay { .. } => {}
        }
        services::check_effect(ctx, &effect)?;
        ctx.append_effect(effect)
    })?
}

// ------------------------------------------------------------ desired state

fn bump(ctx: &mut Ctx) {
    ctx.state.desired.revision += 1;
}

/// Replace the notification plan. An equal plan never bumps the revision.
pub fn set_notification_plan(
    world: &mut EngineWorld,
    plan: Vec<PlanEntry>,
) -> Result<(), PlatformError> {
    with_ctx(world, |ctx| {
        if plan.len() > MAX_PLAN {
            return Err(PlatformError::InvalidPlan);
        }
        let mut keys = BTreeSet::new();
        for entry in &plan {
            entry
                .validate_shape()
                .map_err(|_| PlatformError::InvalidPlan)?;
            if !keys.insert(entry.key.as_str()) {
                return Err(PlatformError::InvalidPlan);
            }
            if !ctx
                .manifest
                .notification_channels
                .iter()
                .any(|c| c.key == entry.channel)
            {
                return Err(PlatformError::UnknownKey);
            }
        }
        services::check_plan(ctx, &plan)?;
        if ctx.state.desired.plan != plan {
            ctx.state.desired.plan = plan;
            bump(ctx);
        }
        Ok(())
    })?
}

/// Replace the analytics user properties. An equal value never bumps the revision.
pub fn set_user_properties(
    world: &mut EngineWorld,
    values: BTreeMap<String, String>,
) -> Result<(), PlatformError> {
    with_ctx(world, |ctx| {
        if values.len() > MAX_USER_PROPERTIES {
            return Err(PlatformError::SchemaViolation);
        }
        for (name, value) in &values {
            if !ctx.manifest.user_properties.iter().any(|p| &p.name == name) {
                return Err(PlatformError::UnknownKey);
            }
            if !text_ok_chars(value, 36) {
                return Err(PlatformError::SchemaViolation);
            }
        }
        services::check_user_properties(ctx, &values)?;
        if ctx.state.desired.user_properties != values {
            ctx.state.desired.user_properties = values;
            bump(ctx);
        }
        Ok(())
    })?
}

/// Set the formats to preload (a set). An equal set never bumps the revision.
pub fn set_ad_preload(
    world: &mut EngineWorld,
    formats: impl IntoIterator<Item = AdFormat>,
) -> Result<(), PlatformError> {
    let formats: Vec<AdFormat> = formats
        .into_iter()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    with_ctx(world, |ctx| {
        monetization::check_ad_preload(ctx, &formats)?;
        if ctx.state.desired.ad_preload != formats {
            ctx.state.desired.ad_preload = formats;
            bump(ctx);
        }
        Ok(())
    })?
}

/// Override the bindings' `ads_policy` for later ad requests. An equal value never bumps
/// the revision.
pub fn set_ads_request_configuration(
    world: &mut EngineWorld,
    configuration: AdsRequestConfiguration,
) -> Result<(), PlatformError> {
    with_ctx(world, |ctx| {
        monetization::check_ads_request_configuration(ctx, &configuration)?;
        if ctx.state.desired.ads_request_configuration != configuration {
            ctx.state.desired.ads_request_configuration = configuration;
            bump(ctx);
        }
        Ok(())
    })?
}

// -------------------------------------------------------------------- facts

/// The facts of a world without the plugin: all defaults.
fn no_facts() -> &'static Facts {
    static EMPTY: OnceLock<Facts> = OnceLock::new();
    EMPTY.get_or_init(Facts::default)
}

pub fn facts(world: &EngineWorld) -> &Facts {
    match state_of(world) {
        Some(state) => &state.facts,
        None => no_facts(),
    }
}
/// Whether a session exists and `host.ready` arrived in it.
pub fn session_ready(world: &EngineWorld) -> bool {
    state_of(world).is_some_and(|state| state.session.is_some() && state.ready)
}
pub fn capabilities(world: &EngineWorld, service: Service) -> Capability {
    state_of(world).map_or(
        Capability {
            available: false,
            reason: Some(UnsupportedReason::NoHost),
        },
        |state| capability(state, service),
    )
}

// -------------------------------------------------------------------- clock

/// The tick clock reads extrapolate to: the world's tick, or before the first platform
/// boundary of a world reached by travel, the last tick of the previous world.
fn clock_tick(world: &EngineWorld) -> Option<u64> {
    Some(clock::read_tick(
        state_of(world)?,
        world.resource::<PlatformOwners>(),
        world.tick(),
    ))
}

/// The latest clock sample extrapolated to the world's tick; `None` without a sample.
pub fn now(world: &EngineWorld) -> Option<WallNow> {
    clock::now(state_of(world)?, clock_tick(world)?)
}
pub fn stamp(world: &EngineWorld) -> Option<WallStamp> {
    clock::stamp(state_of(world)?, clock_tick(world)?)
}
/// Time since `since`, by the contract's monotonic/wall rules.
pub fn elapsed_since(world: &EngineWorld, since: &WallStamp) -> Option<Elapsed> {
    clock::elapsed_since(state_of(world)?, clock_tick(world)?, since)
}
/// `(utc_ms + offset_min * 60_000).div_euclid(86_400_000)`.
pub fn local_day(utc_ms: u64, offset_min: i32) -> i64 {
    clock::local_day(utc_ms, offset_min)
}

// -------------------------------------------------------- config, monetization

/// Typed read access to the active remote config (`None` without the plugin).
pub fn config(world: &EngineWorld) -> Option<ConfigView<'_>> {
    Some(services::config(
        state_of(world)?,
        world.extension::<PlatformManifest>()?,
    ))
}
/// Promote the staged remote-config snapshot. True when something was activated.
pub fn activate_staged_config(world: &mut EngineWorld) -> bool {
    with_ctx(world, services::activate_staged_config).unwrap_or(false)
}
/// The experiment's variant (its default until a snapshot assigns one; `""` if undeclared).
pub fn experiment<'a>(world: &'a EngineWorld, key: &str) -> &'a str {
    match (state_of(world), world.extension::<PlatformManifest>()) {
        (Some(state), Some(manifest)) => services::experiment(state, manifest, key),
        _ => "",
    }
}
/// Whether the product's entitlement is `active` or `grace`.
pub fn entitled(world: &EngineWorld, product: &str) -> bool {
    state_of(world).is_some_and(|state| monetization::entitled(state, product))
}
pub fn product<'a>(world: &'a EngineWorld, key: &str) -> Option<&'a crate::wire::CatalogProduct> {
    monetization::product(state_of(world)?, key)
}
