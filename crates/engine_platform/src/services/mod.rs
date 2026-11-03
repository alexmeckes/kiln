//! Per-service semantics for the non-monetization services (PS-2b).
//!
//! The foundation (PS-2a) dispatches to exactly these functions. Everything a function
//! stores keeps [`crate::state::PlatformState::validate`] and
//! [`crate::state::validate_world`] passing for any decodable message.
//!
//! * facts (here): [`apply_host_update`], [`apply_host_environment`],
//!   [`apply_consent_status`], [`apply_notifications_status`],
//!   [`apply_notifications_opened`], [`apply_cloud_status`]; and in `remote_config`:
//!   [`apply_remote_config_snapshot`]
//! * request parameter checks (here): [`check_request`]
//! * effects: [`check_effect`] (`analytics`) and [`on_receipt`] (`receipts`)
//! * desired state: [`check_plan`] (`notifications`), [`check_user_properties`]
//!   (`analytics`)
//! * reads and config (`remote_config`): [`config`], [`activate_staged_config`],
//!   [`experiment`]
//!
//! Wire shapes, bounds and key membership are enforced before these functions run
//! (`wire::decode` for facts, `PlatformRequest::validate_shape` and `api::check_keys` for
//! requests, `api::emit` for effect names and URL keys), so a fact that reaches an `apply_*`
//! function is already well formed and a host can never make one of them fault (I9).
mod analytics;
mod notifications;
mod receipts;
mod remote_config;

pub use analytics::{check_effect, check_user_properties};
pub use notifications::check_plan;
pub use receipts::on_receipt;
pub use remote_config::{
    ConfigView, activate_staged_config, apply_remote_config_snapshot, config, experiment,
    value_fits,
};

use crate::state::{Ctx, OpenedNotification, PlatformError};
use crate::wire::{
    CloudStatus, ConsentStatus, HostEnvironment, HostUpdate, NotificationsOpened,
    NotificationsStatus, PlatformRequest,
};

/// `host.update`: replaces the snapshot. The host computes `required` from the live-ops
/// minimum build; the game shows its own blocking card and the save is never touched.
pub fn apply_host_update(ctx: &mut Ctx, data: HostUpdate) {
    ctx.state.facts.update = Some(data);
}
/// `host.environment`: replaces the snapshot (`text_scale_percent` 50..=400 was checked at
/// decode).
pub fn apply_host_environment(ctx: &mut Ctx, data: HostEnvironment) {
    ctx.state.facts.environment = Some(data);
}
/// `consent.status`: replaces the snapshot. Durable.
pub fn apply_consent_status(ctx: &mut Ctx, data: ConsentStatus) {
    ctx.state.facts.consent = Some(data);
}
/// `notifications.status`: replaces the stored OS authorization. Durable.
pub fn apply_notifications_status(ctx: &mut Ctx, data: NotificationsStatus) {
    ctx.state.facts.notifications.authorization = Some(data.authorization);
}
/// `notifications.opened`: recorded with a running serial so a repeat of the same key is
/// visible. An undeclared key is recorded too; the game decides what it means.
pub fn apply_notifications_opened(ctx: &mut Ctx, data: NotificationsOpened) {
    let notifications = &mut ctx.state.facts.notifications;
    let serial = notifications.opened.as_ref().map_or(0, |o| o.serial) + 1;
    notifications.opened = Some(OpenedNotification {
        key: data.key,
        plan_revision: data.plan_revision,
        serial,
    });
}
/// `cloud.status`: replaces the snapshot (every host reports `cloud` unsupported in
/// version 1, so the fact is informational).
pub fn apply_cloud_status(ctx: &mut Ctx, data: CloudStatus) {
    ctx.state.facts.cloud = Some(data);
}

/// Parameter check for the services' request kinds, after the foundation's own shape and
/// key checks. There is nothing left to refuse: the parameter bounds of every kind
/// (`share.image` sizes and text, `persistence.flush` reason, the `cloud.*` strings) are
/// `PlatformRequest::validate_shape`, the declared `share.image` URL key is checked beside
/// it, and `api::request` refuses a `share.image` without an owner entity before this
/// runs. A request the host cannot serve is not refused here either: step 3 of admission
/// resolves it `unsupported{reason}` (every host reports `cloud` unsupported in version 1).
pub fn check_request(_ctx: &Ctx, _request: &PlatformRequest) -> Result<(), PlatformError> {
    Ok(())
}
