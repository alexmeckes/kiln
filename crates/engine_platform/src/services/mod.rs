//! STUB, handed to PS-2b: per-service semantics for the non-monetization services.
//!
//! The foundation (PS-2a) dispatches to exactly these functions and nothing else in this
//! module; PS-2b replaces the bodies and may add files under `services/`, but must keep
//! every signature. Stub bodies are total and never panic. Whatever a stub stores must
//! keep [`crate::state::PlatformState::validate`] and [`crate::state::validate_world`]
//! passing for any decodable message, so a stub that stores a fact drops what the manifest
//! does not declare.
//!
//! Function list (all take the [`Ctx`] bundle first unless noted):
//!
//! * facts: [`apply_host_update`], [`apply_host_environment`], [`apply_consent_status`],
//!   [`apply_notifications_status`], [`apply_notifications_opened`],
//!   [`apply_remote_config_snapshot`], [`apply_cloud_status`]
//! * request parameter checks: [`check_request`] (for `consent.gather`,
//!   `consent.privacy_options`, `tracking.authorize`, `notifications.authorize`,
//!   `remote_config.fetch`, `review.request`, `share.image`, `persistence.flush`,
//!   `system.open_store_page`, `cloud.*`)
//! * effects: [`check_effect`] (`haptics.play`, `analytics.event`, `system.open_url`) and
//!   [`on_receipt`] (the `engine_platform_receipt` event, called after every receipt push)
//! * desired state: [`check_plan`], [`check_user_properties`]
//! * reads and config: [`config`], [`activate_staged_config`], [`experiment`]
use crate::manifest::PlatformManifest;
use crate::state::{Ctx, OpenedNotification, PlatformError, PlatformState, Receipt};
use crate::wire::{
    CloudStatus, ConsentStatus, Effect, HostEnvironment, HostUpdate, NotificationsOpened,
    NotificationsStatus, PlanEntry, PlatformRequest, ReceiptCode, RemoteConfigSnapshot,
    config_text_fits,
};
use std::collections::BTreeMap;

/// `host.update`: stored as the latest fact.
pub fn apply_host_update(ctx: &mut Ctx, data: HostUpdate) {
    ctx.state.facts.update = Some(data);
}
/// `host.environment`: stored as the latest fact.
pub fn apply_host_environment(ctx: &mut Ctx, data: HostEnvironment) {
    ctx.state.facts.environment = Some(data);
}
/// `consent.status`: stored as the latest fact.
pub fn apply_consent_status(ctx: &mut Ctx, data: ConsentStatus) {
    ctx.state.facts.consent = Some(data);
}
/// `notifications.status`: stored as the latest fact.
pub fn apply_notifications_status(ctx: &mut Ctx, data: NotificationsStatus) {
    ctx.state.facts.notifications.authorization = Some(data.authorization);
}
/// `notifications.opened`: stored with a running serial.
pub fn apply_notifications_opened(ctx: &mut Ctx, data: NotificationsOpened) {
    let notifications = &mut ctx.state.facts.notifications;
    let serial = notifications.opened.as_ref().map_or(0, |o| o.serial) + 1;
    notifications.opened = Some(OpenedNotification {
        key: data.key,
        plan_revision: data.plan_revision,
        serial,
    });
}
/// `remote_config.snapshot`: stored as the staged snapshot. The stub drops values and
/// experiments the manifest does not declare, and string values over
/// [`MAX_CONFIG_TEXT_CHARS`](crate::wire::MAX_CONFIG_TEXT_CHARS) characters (no declared
/// key can hold one), each with receipt `config_invalid`. It validates no types: PS-2b validates each value against its key,
/// keeps defaults for invalid ones and decides between staging and activation.
pub fn apply_remote_config_snapshot(ctx: &mut Ctx, mut data: RemoteConfigSnapshot) {
    let manifest = ctx.manifest;
    let before = data.values.len() + data.experiments.len();
    data.values
        .retain(|key, _| manifest.remote_config.iter().any(|k| &k.key == key));
    data.experiments
        .retain(|key, _| manifest.experiments.iter().any(|e| &e.key == key));
    if data.values.len() + data.experiments.len() != before {
        ctx.push_receipt(
            "remote_config.snapshot",
            ReceiptCode::ConfigInvalid,
            "undeclared keys dropped",
        );
    }
    let before = data.values.len();
    data.values
        .retain(|_, value| value.as_str().is_none_or(config_text_fits));
    if data.values.len() != before {
        ctx.push_receipt(
            "remote_config.snapshot",
            ReceiptCode::ConfigInvalid,
            "text values over 256 characters dropped",
        );
    }
    ctx.state.facts.remote_config.staged = Some(data);
}
/// `cloud.status`: stored as the latest fact.
pub fn apply_cloud_status(ctx: &mut Ctx, data: CloudStatus) {
    ctx.state.facts.cloud = Some(data);
}

/// Parameter check for the services' request kinds, after the foundation's own shape and
/// key checks. The stub accepts. It does not see the request's owner: `api::request` itself
/// refuses `share.image` without an owner entity (the camera or UI root to capture), so
/// PS-2b's `share.image` check covers `target` and sizes only.
pub fn check_request(_ctx: &Ctx, _request: &PlatformRequest) -> Result<(), PlatformError> {
    Ok(())
}
/// Schema check of an effect before it is logged (analytics against the manifest schema,
/// `Big` canonical, `Text` limits). The stub accepts.
pub fn check_effect(_ctx: &Ctx, _effect: &Effect) -> Result<(), PlatformError> {
    Ok(())
}
/// Called after every receipt push. PS-2b emits the rate-limited
/// `engine_platform_receipt` effect through `ctx.append_effect`. The stub does nothing.
pub fn on_receipt(_ctx: &mut Ctx, _receipt: &Receipt) {}
/// Semantic checks of a notification plan beyond the foundation's bounds (for example no
/// fire date more than 30 days ahead). The stub accepts.
pub fn check_plan(_ctx: &Ctx, _plan: &[PlanEntry]) -> Result<(), PlatformError> {
    Ok(())
}
/// Per-declaration checks of user property values (`Enum` membership, `Text` maximum).
/// The stub accepts.
pub fn check_user_properties(
    _ctx: &Ctx,
    _values: &BTreeMap<String, String>,
) -> Result<(), PlatformError> {
    Ok(())
}

/// Read-only typed access to the active remote-config snapshot. PS-2b adds the typed
/// getters (`bool`, `int`, `number`, `text`, `big`) that fall back to manifest defaults.
pub struct ConfigView<'a> {
    pub state: &'a PlatformState,
    pub manifest: &'a PlatformManifest,
}
impl ConfigView<'_> {
    /// The active snapshot's revision, if one is active.
    pub fn revision(&self) -> Option<&str> {
        self.state
            .facts
            .remote_config
            .active
            .as_ref()
            .map(|snapshot| snapshot.revision.as_str())
    }
}
pub fn config<'a>(state: &'a PlatformState, manifest: &'a PlatformManifest) -> ConfigView<'a> {
    ConfigView { state, manifest }
}
/// Promote the staged snapshot to active. True when something was activated. The stub
/// moves the staged snapshot without further checks.
pub fn activate_staged_config(ctx: &mut Ctx) -> bool {
    let facts = &mut ctx.state.facts.remote_config;
    match facts.staged.take() {
        Some(snapshot) => {
            facts.active = Some(snapshot);
            true
        }
        None => false,
    }
}
/// The variant of an experiment: the active snapshot's value for a declared experiment,
/// else its default; `""` for an undeclared key.
pub fn experiment<'a>(
    state: &'a PlatformState,
    manifest: &'a PlatformManifest,
    key: &str,
) -> &'a str {
    let Some(declared) = manifest.experiments.iter().find(|e| e.key == key) else {
        return "";
    };
    state
        .facts
        .remote_config
        .active
        .as_ref()
        .and_then(|snapshot| snapshot.experiments.get(key))
        .filter(|variant| declared.variants.contains(variant))
        .map_or(declared.default.as_str(), String::as_str)
}
