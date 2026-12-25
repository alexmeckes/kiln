//! `engine_platform_host`: the host side of the platform services layer.
#![forbid(unsafe_code)]
//!
//! The frozen contract is `docs/platform-services.md` (version 1). This crate is the one
//! Rust implementation of the exactly-once host rules that every host runs (D1): mobile
//! shells through MobileCore, native desktop, Wasm/Studio and the web shell, and the
//! scenario runner. It reads the world only through `engine_platform::view`, composes the
//! platform batch into the input lane (D9), journals grants two-phase (J1-J12), fires the
//! commit barrier only on durable progress writes, speaks `engine.platform.port@1` to
//! providers, maps bindings, derives consent and keeps host-only edits out of
//! `identities.simulation` (I12).
//!
//! * [`port`]: the provider protocol types, encoding and validation.
//! * [`bindings`]: the `platform.toml` model, validated against the manifest.
//! * [`consent`]: UMP/TCF/GPP/ATT to consent facets and Firebase consent types.
//! * [`host`]: [`PlatformHost`], [`PlatformProvider`], the journal, the lane budget and
//!   the driver timing.
//! * [`mock`]: the deterministic stand-in for the device: `MockProvider`, `MockHost`,
//!   `mock::drive` and `DeviceLife`.
//!
//! A game factory never links this crate; only `engine_desktop`, `engine_web` and
//! `engine_cli` do.
pub mod bindings;
pub mod consent;
pub mod host;
pub mod mock;
pub mod port;
pub mod steam;

pub use host::provider::{Capabilities, PlatformProvider};
pub use host::{
    AppInfo, HostConfig, HostError, HostFact, HostMode, JournalWrite, LaunchInfo, Lifecycle,
    LiveOps, LoggedRequest, PlatformHost, config_revision, durable_view_of_progress, peek_live_ops,
    transaction_id,
};
pub use steam::{
    MockSteamBackend, MockSteamFailureOp, SteamAppConfig, SteamAppManifest, SteamBackend,
    SteamBackendError, SteamCloudBridge, SteamEvent, SteamLobbyId, SteamLobbyInvite,
    SteamLobbyState, SteamLobbyType, SteamOverlayDialog, SteamPlatformProvider, SteamSessionDriver,
    SteamSessionFrame, SteamworksRuntimePlan,
};
