//! The durable section `engine.platform@1` version 1 and the progress-contract build check.
//!
//! The section is captured from the same world, at the same tick, as the game's progress
//! data (I8): the engine calls [`capture`] inside `capture_progress`. It holds the ledger
//! (with `admission_serial` and the instance marks), entitlements, the inbox, consent,
//! both remote-config snapshots, `clock{last_seen, trusted_high_water_utc_ms}`, the
//! notification authorization and the session count, at most 256 KiB (the computed worst
//! case is about 190 KiB; `tests/durable.rs::worst_case_section_fits_256_kib` measures it).
//!
//! **No tick or boundary values.** Progress reconstruction restarts the simulation clock
//! and the platform boundary counter is transient, so every ordering the section needs
//! uses `admission_serial` (marks, ledger entries, provisional entitlements) or the inbox
//! serial. `last_seen` is a wall-clock stamp materialized at capture with
//! [`clock::last_seen`] (the sample extrapolated to the capture tick, or the durable
//! baseline). [`seed`] rebuilds every transient field (requests, owners' `synced`,
//! effects, desired state, catalog, availability, clock sample, session, boundary) as of
//! boundary 0.
//!
//! **No request ids.** Request ids are runtime-scoped (a new process numbers them from 1
//! again), so a held grant is captured with its `request` reference cleared: a grant from a
//! previous process reaches the inbox with no `request` reference.
//!
//! The seeded resource must not hide a manifest change: `seed` has no manifest, and the
//! world validator deliberately skips durable collections, so a build that drops a product
//! still loads the entitlements, inbox items and ledger entries saved for it. They stay
//! inert (`entitled` and `product` are only asked about declared keys).
//!
//! Function list: [`register`], [`durable_view`], [`capture`], [`validate`], [`seed`].
use crate::STATE_RESOURCE;
use crate::clock::{self, WallStamp};
use crate::manifest::PlatformManifest;
use crate::state::{
    Entitlements, Grant, Inbox, InboxItem, Ledger, PlatformOwners, PlatformState, RemoteConfigFacts,
};
use crate::wire::{AdFormat, ConsentStatus, NotifAuth, TxState};
use engine_core::progress::{DurableSection, MAX_SECTION_BYTES};
use engine_core::{EngineBuilder, EngineWorld};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

/// The section's name: the same string as the session resource it seeds.
pub const SECTION_NAME: &str = "engine.platform@1";
/// The section's current version.
pub const SECTION_VERSION: u32 = 1;
/// The failure a build with monetization and no `ProgressContract` reports.
pub const PROGRESS_CONTRACT_REQUIRED: &str = "platform_progress_contract_required";

/// The wall-clock part of the section: the time the simulation last ran and the trusted
/// high-water mark. Wall values only.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClockSection {
    pub last_seen: Option<WallStamp>,
    pub trusted_high_water_utc_ms: u64,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NotificationsSection {
    pub authorization: Option<NotifAuth>,
}

/// The version-1 section data. Field names are stable.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Section {
    pub ledger: Ledger,
    pub entitlements: Entitlements,
    pub inbox: Inbox,
    pub consent: Option<ConsentStatus>,
    pub remote_config: RemoteConfigFacts,
    pub clock: ClockSection,
    pub notifications: NotificationsSection,
    /// `facts.lifecycle.sessions`: how many sessions this timeline has started.
    pub sessions: u64,
}

/// Register the durable section and the progress-contract build check.
pub fn register(builder: &mut EngineBuilder, _manifest: &PlatformManifest) -> Result<(), String> {
    builder.register_durable_section(DurableSection {
        name: SECTION_NAME.into(),
        resource: STATE_RESOURCE.into(),
        version: SECTION_VERSION,
        max_bytes: MAX_SECTION_BYTES,
        capture,
        validate,
        migrations: BTreeMap::new(),
        seed,
    })?;
    // `capture_progress` fails `progress_unsupported` without a ProgressContract, which
    // would leave the commit barrier unable to fire. `build()` runs world validators
    // after startup, so a monetized game without one fails to build (EI-038).
    builder.add_restore_validator(require_progress_contract);
    Ok(())
}

fn require_progress_contract(world: &EngineWorld) -> Result<(), String> {
    let manifest = world
        .extension::<PlatformManifest>()
        .ok_or("engine.platform_manifest@1 is not registered")?;
    let monetized = !manifest.products.is_empty()
        || manifest
            .placements
            .iter()
            .any(|placement| placement.format == AdFormat::Rewarded);
    if monetized && !world.has_progress_contract() {
        return Err(format!(
            "{PROGRESS_CONTRACT_REQUIRED}: the manifest declares a product or a rewarded \
             placement, so the game must register a ProgressContract"
        ));
    }
    Ok(())
}

/// The section of a platform state as of `tick` (for `last_seen`). Held grants lose their
/// `request` reference, which names a record of this runtime only.
pub fn section_of(state: &PlatformState, tick: u64) -> Section {
    let mut inbox = state.inbox.clone();
    for entry in &mut inbox.items {
        if let InboxItem::Grant(Grant::AdReward { request, .. } | Grant::Purchase { request, .. }) =
            &mut entry.item
        {
            *request = None;
        }
    }
    Section {
        ledger: state.ledger.clone(),
        entitlements: state.entitlements.clone(),
        inbox,
        consent: state.facts.consent,
        remote_config: state.facts.remote_config.clone(),
        clock: ClockSection {
            last_seen: clock::last_seen(state, tick),
            trusted_high_water_utc_ms: state.facts.trusted_high_water_utc_ms,
        },
        notifications: NotificationsSection {
            authorization: state.facts.notifications.authorization,
        },
        sessions: state.facts.lifecycle.sessions,
    }
}

/// The registered `capture` callback: the section of this world.
pub fn capture(world: &EngineWorld) -> Result<Value, String> {
    let state = world
        .resource::<PlatformState>()
        .ok_or("engine.platform@1 is not registered")?;
    let tick = clock::read_tick(state, world.resource::<PlatformOwners>(), world.tick());
    serde_json::to_value(section_of(state, tick)).map_err(|error| error.to_string())
}

fn decode(version: u32, data: &Value) -> Result<Section, String> {
    if version != SECTION_VERSION {
        return Err(format!("engine.platform@1 has no version {version}"));
    }
    serde_json::from_value(data.clone()).map_err(|error| error.to_string())
}

/// The platform state a section seeds: the durable parts, everything else at its initial
/// value (boundary 0, no session, no requests, effects, desired state, catalog,
/// availability or clock sample). The wall stamp `last_seen` becomes the clock baseline,
/// where the next session measures time away from.
fn state_of(section: Section) -> PlatformState {
    let mut state = PlatformState {
        entitlements: section.entitlements,
        inbox: section.inbox,
        ledger: section.ledger,
        ..PlatformState::default()
    };
    let facts = &mut state.facts;
    facts.consent = section.consent;
    facts.remote_config = section.remote_config;
    facts.trusted_high_water_utc_ms = section.clock.trusted_high_water_utc_ms;
    facts.clock.baseline = section.clock.last_seen;
    facts.notifications.authorization = section.notifications.authorization;
    facts.lifecycle.sessions = section.sessions;
    state
}

/// The registered `validate` callback: the shape, every count, length and serial rule of
/// the platform validator, and the cross-references the section itself must keep.
pub fn validate(version: u32, data: &Value) -> Result<(), String> {
    let section = decode(version, data)?;
    for instance in section.ledger.hwm.keys() {
        let canonical = instance
            .parse::<Uuid>()
            .map(|uuid| uuid.to_string())
            .map_err(|error| format!("instance mark {instance}: {error}"))?;
        if canonical != *instance {
            return Err(format!("instance mark {instance} is not canonical"));
        }
    }
    let queue = &section.ledger.finish_queue;
    if queue.iter().collect::<BTreeSet<_>>().len() != queue.len() {
        return Err("finish queue holds an id twice".into());
    }
    for id in queue {
        let queued = section
            .ledger
            .transactions
            .get(id)
            .is_some_and(|record| matches!(record.state, TxState::Granted | TxState::Revoked));
        if !queued {
            return Err(format!(
                "finish queue id {id} is not a granted or revoked entry"
            ));
        }
    }
    state_of(section).validate()
}

/// The registered `seed` callback: the full initial `engine.platform@1` resource.
pub fn seed(data: &Value) -> Result<Value, String> {
    let section = decode(SECTION_VERSION, data)?;
    serde_json::to_value(state_of(section)).map_err(|error| error.to_string())
}

/// What the host's commit barrier needs from the same capture as a progress save:
/// the instance marks, the finish queue and the ledger ids with their states. Serde with
/// stable names, so a host may persist it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DurableView {
    pub instance_marks: BTreeMap<Uuid, u64>,
    pub finish_queue: Vec<String>,
    pub transactions: BTreeMap<String, TxState>,
}

/// The durable view of a world's platform state; `None` without the plugin. Take it from
/// the same world as the progress capture.
pub fn durable_view(world: &EngineWorld) -> Option<DurableView> {
    let state = world.resource::<PlatformState>()?;
    Some(DurableView {
        instance_marks: state
            .ledger
            .hwm
            .iter()
            .filter_map(|(instance, mark)| Some((instance.parse().ok()?, mark.seq)))
            .collect(),
        finish_queue: state.ledger.finish_queue.clone(),
        transactions: state
            .ledger
            .transactions
            .iter()
            .map(|(id, record)| (id.clone(), record.state))
            .collect(),
    })
}
