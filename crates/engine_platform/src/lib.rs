//! `engine_platform`: the simulation side of the platform services layer.
//!
//! The frozen contract is `docs/platform-services.md` (version 1). This crate is the only
//! platform crate a game factory links: the version-1 wire, the manifest, the platform
//! state and its validators, the host-channel handler with the generic admission
//! pipeline, session/clock/lifecycle facts and the game-facing API. It performs no I/O,
//! reads no clock and uses no floating-point arithmetic on admission paths (I1).
//!
//! [`install`] registers, in order: the manifest check; the session resource
//! `engine.platform@1` ([`state::PlatformState`]); the scene resource
//! `engine.platform_owners@1` ([`state::PlatformOwners`]); the host channel
//! `engine.platform@1` handled by [`admission::handle`]; the extensions
//! `engine.platform_services_contract@1` ([`contract::PlatformContract`]) and
//! `engine.platform_manifest@1` ([`manifest::PlatformManifest`]); the world validator
//! [`state::validate_world`]; the validation watermark `engine.platform@1` (PX-18b); and
//! [`durable::register`] (PS-3).
//!
//! # Brief decisions
//!
//! The PS-2a brief fixes these points; the gate confirms or reverses them.
//!
//! * **Context bundle.** `admission::handle` and every `api` call take the two platform
//!   resources out of the world (`std::mem::take`, no copy of heap data) for the call, so
//!   the manifest extension and entity lifetimes can be read while state is mutated. The
//!   stubs receive a [`state::Ctx`] bundling `&mut PlatformState`, `&mut PlatformOwners`,
//!   the manifest, read-only world access, the tick and the boundary's per-instance
//!   deferral set. Name lists of every stub function sit at the top of `services/mod.rs`,
//!   `monetization/mod.rs`, `ledger.rs` and `durable.rs`.
//! * **Validators.** The typed validators (`PlatformState::validate`,
//!   `PlatformOwners::validate`) check counts, orderings, serial rules and string
//!   lengths without scanning text. Manifest key membership and the owner cross-check
//!   run in `validate_world`, as sorted merges against the index carried by the contract
//!   extension. Membership is checked for transient state (request parameters, ads
//!   availability, plan channels, user properties) only; durable data (entitlements,
//!   inbox, ledger and both remote-config snapshots) is not, so a build that drops a
//!   product, config key or experiment still loads saves (its entries stay inert: `seed`
//!   has no manifest, EI-365, and config reads look up declared keys only, EI-369).
//! * **`synced_boundary`.** `PlatformOwners.synced_boundary` is the boundary at which step 1
//!   last ran against the companion; admission sets it to `PlatformState.boundary` at
//!   every boundary. A companion whose value differs is unsynced: it was created by world
//!   travel (empty) or restored from an `engine.world_archive@1` archive (stale), while
//!   the session resource moved on. The world validator tolerates missing and stale
//!   entries only then. At the world's first boundary step 1 discards entries whose record
//!   is gone or no longer `owned`, pending owned records without an entry resolve
//!   `abandoned` with receipt `owner_left_scene`, and every such record stops being
//!   `owned` (a finished one stays takeable).
//! * **Owner entries** live as long as their record. `take_result` removes a finished
//!   record (and its entry), so games must take every result. `abandon` resolves a pending
//!   record `abandoned` locally; it stays until taken. An owner that expired drops the
//!   record at step 1, so a late result becomes an `orphan` receipt. For `share.image` the
//!   request's owner entity is the camera or UI root.
//! * **Wire.** One type per kind and data object, `deny_unknown_fields`, every integer at
//!   most 2^53 - 1, `seq >= 1`, envelope at most 16 KiB. Wire text has no control
//!   characters, so the worst JSON escape of a text byte is two bytes and of a character
//!   four. `completed` and `committed` outcomes carry the union of their kinds' fields;
//!   `wire::outcome_legal` checks that exactly the kind's fields are present. The reserved
//!   deferred kind names decode as `malformed`.
//! * **Decode strictness.** serde accepts a positional array wherever a struct is expected
//!   and `null` for an absent optional field. `wire::decode` therefore requires the typed
//!   value to serialize back to exactly the received JSON, so only objects with absent
//!   optionals decode; anything else is `malformed`.
//! * **Receipts and effects.** `Receipts.emitted` and `EffectLog.appended` are state fields
//!   PS-2b uses for the `engine_platform_receipt` rate limit (one per code, 16 per
//!   session) and the 32-effects-per-boundary budget; `appended` resets at step 1.
//! * **Clock.** `WallStamp` and `WallNow` serialize with stable field names. `now` and
//!   `stamp` extrapolate the latest sample by `(tick - at_tick) * 1000 / 60` in integer
//!   math. A new session or a resume remembers `last_seen` as the baseline, drops the
//!   sample and measures `last_away` at the next `clock.sample`. `Elapsed.trust` is the
//!   lesser trust of the two stamps. Only `trust: network` raises
//!   `trusted_high_water_utc_ms`. `facts.lifecycle` counts sessions and resumes. Legacy
//!   (non-shared-clock) world travel restarts the destination tick at 0, so at a world's
//!   first boundary (the unsynced companion above) the sample is extrapolated to the last
//!   tick observed (`clock.last_tick`) and `at_tick` becomes the new world's tick:
//!   `now` never steps back across travel. Until that boundary the API reads extrapolate to
//!   `last_tick` as well (`clock::read_tick`: the companion is unsynced), so destination
//!   startup systems and a host reading the view see the same time.
//! * **Capabilities.** A service the session does not list is unavailable with reason
//!   `platform`; an unavailable one without a reason reports `platform`.
//! * **Session start** also clears the session-scoped facts the next attach delivers again
//!   (ads availability and revenue, catalog, environment, update, cloud) and the receipt
//!   event rate-limit set. Durable facts (consent, notification authorization, remote
//!   config, entitlements) stay.
//! * **Manifest.** The worst-case encodings of `remote_config.snapshot`,
//!   `purchases.catalog` and `purchases.entitlements` are built from maximal values and
//!   serialized with the real envelope. A `Number` config value counts as 24 bytes (the
//!   longest `f64` spelling), a `Big` value as 37 characters, `Text` as `max_len` four-byte
//!   characters (or the longest allowed value). Failure names the fact and its size.
//! * **Entitlement ownership.** `Entitlement` also stores `ownership`, which the
//!   contract's snapshot item carries but its state list omitted.
pub mod admission;
pub mod api;
pub mod clock;
pub mod contract;
pub mod durable;
pub mod ledger;
pub mod manifest;
pub mod monetization;
pub mod services;
pub mod state;
pub mod view;
pub mod wire;

use contract::PlatformContract;
use engine_core::EngineBuilder;
use manifest::PlatformManifest;
use state::{PlatformOwners, PlatformState};

/// The host channel and the contract's protocol name.
pub const PLATFORM_CHANNEL: &str = "engine.platform@1";
/// The session resource (it survives world travel).
pub const STATE_RESOURCE: &str = "engine.platform@1";
/// The scene-scoped companion resource holding request owners.
pub const OWNERS_RESOURCE: &str = "engine.platform_owners@1";
pub const CONTRACT_EXTENSION: &str = "engine.platform_services_contract@1";
pub const MANIFEST_EXTENSION: &str = "engine.platform_manifest@1";

pub use api::capability;
pub use state::PlatformError;
/// The UUID type of the wire, re-exported for hosts and tests.
pub use uuid::Uuid;
pub use view::{PlatformView, view};

/// Validate the manifest, then register the platform plugin on `builder`.
pub fn install(builder: &mut EngineBuilder, manifest: PlatformManifest) -> Result<(), String> {
    manifest.validate()?;
    let contract = PlatformContract::new(&manifest);
    builder.register_session_resource(
        STATE_RESOURCE,
        PlatformState::default(),
        PlatformState::validate,
    )?;
    builder.register_resource(
        OWNERS_RESOURCE,
        PlatformOwners::default(),
        PlatformOwners::validate,
    )?;
    builder.register_host_channel(PLATFORM_CHANNEL, admission::handle)?;
    builder.register_extension(
        CONTRACT_EXTENSION,
        contract::contract_descriptor(),
        contract,
    )?;
    builder.register_extension(
        MANIFEST_EXTENSION,
        contract::manifest_descriptor(&manifest)?,
        manifest.clone(),
    )?;
    builder.add_restore_validator(state::validate_world);
    // J8 under a periodic validation policy: a step that issues a request, emits an
    // effect or changes desired state runs complete-world validation before it returns.
    builder.register_validation_watermark(PLATFORM_CHANNEL, outbound_watermark)?;
    durable::register(builder, &manifest)
}

/// `[requests.serial, effects.serial, desired.revision]` of `engine.platform@1`.
fn outbound_watermark(world: &engine_core::EngineWorld) -> [u64; 3] {
    world
        .resource::<PlatformState>()
        .map_or([0; 3], |state| {
            [
                state.requests.serial,
                state.effects.serial,
                state.desired.revision,
            ]
        })
}
