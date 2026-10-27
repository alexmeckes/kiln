# Platform services (design)

Status: **design, not implemented** (drafted 2026-10-26 on branch
`platform-services-spec`). Nothing in this guide exists in the tree yet.
[Implementation status](implementation-status.md) stays authoritative, and no
contract here may be cited as current behavior until its package lands with
evidence. Companion designs: [big numbers](big-numbers.md),
[mobile hosts](mobile-hosts.md), [release pipeline](release-pipeline.md) and
[device lab](device-lab.md).

Motivating example: a free-to-play portrait idle game needs rewarded ads under
consent/ATT, non-consumable purchases, local notifications, offline earnings from
the wall clock, analytics and staged remote config. Every one of those is a
platform effect whose result must reach deterministic simulation state exactly
once and replay identically in native and Wasm. This guide defines that layer as
generic engine code. Game rules (what a reward is worth, when an offer may
appear) stay in the game.

## Decisions

| # | Decision | Reason |
| --- | --- | --- |
| D1 | Two new crates. `crates/engine_platform` holds the simulation plugin, typed game API, wire, state, admission and durable section; it is the only one a game factory links. `crates/engine_platform_host` holds **one shared Rust host driver**, the port types, bindings and a **deterministic mock provider**; only `engine_desktop`, `engine_web` and `engine_cli` depend on it. | One implementation of the exactly-once rules for every host: native mobile shells, native desktop, Wasm/Studio, a WebView wrapper, the scenario runner and engine-linked simulators. Build identities classify by crate dependencies and unknown code stays simulation input ([build identities](build-identities.md)), so host-only driver or mock edits must not change `identities.simulation` or reject exact checkpoints. |
| D2 | Host→simulation data rides `InputState.messages` (`crates/engine_core/src/lib.rs:306-366`) on a reserved channel `engine.platform@1` addressed to the nil entity UUID. | The lane is already bounded, recorded and replayed by scenarios, playtest tapes, mobile input frames, `Engine::advance` and the web `action_step`. A new `InputState` field would touch every struct literal and tape format. |
| D3 | Simulation→host traffic is **state, not callbacks**: a checkpointed request table fenced by `(session, id)`, a fire-and-forget effect log read by cursor (the `RumbleIntents` pattern, `crates/engine_features/src/input/controllers.rs`), and declarative desired state reconciled idempotently. | Device callbacks never change simulation state; replay supplies results and suppresses live side effects (`docs/design.md`, host-request rules). |
| D4 | Grants are exactly-once: at-least-once delivery from a two-phase host journal, idempotent admission (per-install sequence high-water mark plus a transaction-id ledger), a held inbox the game drains, and a **commit barrier** (stores are acknowledged only after a durable save contains the grant). | The standard store pattern (unfinished transactions are redelivered), made deterministic and replayable. |
| D5 | Ledger, entitlements, inbox, finish queue, consent, active/staged remote config and the clock baseline persist in an **engine durable section** of a version-2 progress envelope. | Durable progress survives game updates; exact checkpoints do not ([durable progress](progress-saves.md)). |
| D6 | Wall time enters only as recorded facts (`clock.sample`, `host.session`, `lifecycle.resumed`). | No authoritative system may read a clock; time domains remain step clocks ([time domains](time-domains.md)). |
| D7 | Large economy values use the engine leaf type `engine_numeric::BigNum` ([big numbers](big-numbers.md)). | `validate_wire_numbers` faults any magnitude above 2^53 (`crates/engine_core/src/lib.rs`, numeric transport). |
| D8 | Store product ids and ad unit ids are **host bindings** (`platform.toml`), not simulation identity. The game's **manifest** of keys (products, placements, config keys, analytics schema) is registered in Rust and is part of the catalog. | Rotating an ad unit id must not invalidate exact checkpoints. |

## Invariants

Each invariant names the test that will prove it.

- **I1 Determinism.** Platform state after a step is a pure function of prior state, the input lane and the manifest: BTreeMap/Vec only, integer clock math, no float arithmetic on admission paths, no I/O. Test: twice-run admission on cloned worlds.
- **I2 Single entry.** Host data enters only through host-channel messages; the kernel strips them from `TickContext.input`, so systems never see raw platform messages. Test: kernel routing tests.
- **I3 One terminal outcome.** Every request ends in exactly one of `completed|closed|purchased|pending|cancelled|failed|unsupported|interrupted|rejected|committed|abandoned`, or is dropped with its owner incarnation. Test: property harness.
- **I4 Grants are not session-fenced.** They dedupe only by `(instance, seq)` and transaction id; request *results* are session-fenced. Test: session-race cases.
- **I5 No double grant, no skipped grant within one timeline.** No `(instance, seq)` and no transaction id is granted twice in one state history, and admission per instance is a strict contiguous prefix, so a deferred grant is never overtaken and lost. Rolling back to an older save may re-grant journaled events; that is intended, because the player earned or paid for them. Test: property harness with rollbacks, mixed-kind full-inbox schedules and gaps.
- **I6 Finish after commit.** A host acknowledges a store transaction only after a durable save whose platform view lists it in `finish_queue`. Test: journal/barrier harness with kills between every phase.
- **I7 No replay side effects.** Replay never dispatches; a recorded and a live result cannot both satisfy one request. Test: replay-mode driver tests.
- **I8 Atomic sections.** The durable section is captured from the same world as the game's progress data. Test: capture/prepare roundtrip.
- **I9 Bounded, fault-free admission.** Malformed, oversized, stale or unknown host data produces a receipt, never a fault; only internal invariant violations fault. Test: fuzzed admission.
- **I10 Opt-in.** With no host channel or durable section registered, kernel behavior, checkpoint bytes and version-1 progress bytes are unchanged, and the kernel's own nil-entity messages (today `engine.input_capture_reset@1`, `crates/engine_core/src/input_contexts.rs`) pass through untouched in every case. Test: byte-identity fixtures against existing evidence plus the input-context and core-primitive proofs (verification item 4).

## Kernel changes (opt-in)

### Host channels on the message lane

```rust
pub const HOST_ENTITY: &str = "00000000-0000-0000-0000-000000000000";
pub struct HostBoundary { pub tick: u64, pub gameplay_admitted: bool }
pub type HostChannelHandler =
    fn(&mut EngineWorld, &HostBoundary, &[InputMessage]) -> Result<(), String>;
impl EngineBuilder {
    /// At most 4 channels named "engine.<...>@N" (<= 96 bytes). Registration is part of
    /// catalog identity ("host_channels"). Handlers are trusted, deterministic and I/O-free.
    pub fn register_host_channel(&mut self, channel: &str, handler: HostChannelHandler)
        -> Result<&mut Self, String>;
}
```

`Engine::step_inner` changes in three places:

1. Input admission (`InputState::validate` and the admission phase of `step_inner`, `crates/engine_core/src/lib.rs:325-366` and `2236-2263`) rejects, before any mutation: a nil-entity message whose channel matches the host-channel pattern `engine.<...>@N`, is not registered and is not a **reserved kernel channel**; a non-nil entity on a registered host channel; and more than **16** registered-host-channel messages in one step. Reserved kernel channels are a fixed list in `engine_core` (version 1: `engine.input_capture_reset@1`); `register_host_channel` refuses their names. Nil-entity messages on channels outside the `engine.` pattern keep today's behavior. Rejection is an `Err` like an unknown action; the world is untouched.
2. Immediately after player-input admission and before scope expiry, messages on registered host channels are partitioned out in lane order, grouped per channel, and passed to their handler with a `HostBoundary`. The partition never removes or reorders any other message, so the capture reset still reaches `input_contexts::advance` exactly as today. A handler `Err` quarantines the runtime like a system error.
3. The partition runs on **every** step call, including paused calls where gameplay is not admitted and the tick does not advance. The platform state keeps its own boundary counter.

`Engine::advance`, `engine_web` multi-tick stepping and scenario holds already deliver messages on the first tick only, so no other stepping code changes.

### Engine durable sections and progress envelope version 2

```rust
pub struct DurableSection {
    pub name: String,      // "engine.<...>@N", <= 64 bytes
    pub resource: String,  // engine-owned registered resource it seeds ("engine." prefix)
    pub version: u32,      // 1..=32
    pub max_bytes: usize,  // <= 256 KiB
    pub capture: fn(&EngineWorld) -> Result<Value, String>,
    pub validate: fn(u32, &Value) -> Result<(), String>,
    pub migrations: BTreeMap<u32, fn(Value) -> Result<Value, String>>, // adjacent steps
    pub seed: fn(&Value) -> Result<Value, String>,                     // full initial resource
}
impl EngineBuilder {
    pub fn register_durable_section(&mut self, s: DurableSection) -> Result<&mut Self, String>; // <= 4
}
impl ProgressContract {
    pub fn with_summary(self, f: fn(&EngineWorld) -> Result<ProgressSummary, String>) -> Self;
}
pub struct ProgressSummary { pub progress_key: engine_numeric::BigNum, pub caption: String /* <= 64 */ }
```

Version 2 adds `engine` and an optional `summary` to the version-1 envelope:

```json
{"format":"engine-progress-save","version":2,"game_id":"games.example","schema_version":3,
 "label":"Autosave","data":{},
 "engine":{"engine.platform@1":{"version":1,"data":{}}},
 "summary":{"progress_key":"1.5e42","caption":"Chapter 12"},
 "provenance":{"application_identity":"…","catalog_hash":"…"},"seed":1,"checksum":"…"}
```

- **Writers** emit byte-identical version 1 when no section and no summary hook is registered. The version-2 digest extends the version-1 tuple with `engine` and `summary`.
- **Readers** accept versions 1 and 2. A missing section leaves the resource at its registered default. A section the build does not register fails `progress_section_unsupported`; a newer section version fails `progress_section_future_version`.
- Section migrations run twice and must agree, like game migrations. Each step joins `steps` and the `preparation_hash`.
- Section seeds join the resource seeds. They bypass the rule that game progress cannot seed `engine.*` resources only for the section's own registered resource.
- **Sections carry no tick or boundary values.** Progress reconstruction restarts the simulation clock ([durable progress](progress-saves.md)) and the platform boundary counter is transient, so any ordering a section needs uses its own persisted monotonic serial. `seed()` rebuilds every transient field (clock baseline, boundary, request table) as of boundary 0 of the new runtime.
- `capture_progress` fails `progress_unsupported` without a registered `ProgressContract` (`crates/engine_core/src/progress.rs`), which would leave the commit barrier unable to fire. The platform plugin therefore fails at build time when the manifest declares products or rewarded placements and no `ProgressContract` is registered.
- Cloud progress, browser progress storage and `engine progress inspect/prepare` accept version 2.

## Crate layout

```text
crates/engine_numeric/        leaf (serde + pinned libm): BigNum
crates/engine_platform/       simulation side; deps: engine_core, engine_numeric, serde, serde_json, uuid
  src/manifest.rs             PlatformManifest (simulation identity) and validation
  src/wire.rs                 envelope, kinds, outcomes, facts, effects (deny_unknown_fields)
  src/state.rs                resources "engine.platform@1" and "engine.platform_owners@1" and their validators
  src/admission.rs            host-channel handler
  src/api.rs                  game-facing functions
  src/ledger.rs               grants, ledger, inbox, entitlements, finish queue
  src/clock.rs                wall stamps, elapsed time, local day
  src/durable.rs              durable section "engine.platform@1" version 1
  src/contract.rs             catalog extensions and JSON Schemas
crates/engine_platform_host/  host side; deps: engine_platform, engine_core, serde, serde_json, uuid
  src/bindings.rs             platform.toml model (host configuration), validated against the manifest
  src/port.rs                 host<->provider JSON protocol "engine.platform.port@1"
  src/host/                   PlatformHost driver, PlatformProvider trait, two-phase journal, budgets
  src/mock.rs                 MockProvider, MockPolicy and the DeviceLife fault simulator
```

Neither crate depends on `engine_runtime`. Game factories link only `engine_platform`; `engine_desktop`, `engine_web` and `engine_cli` link `engine_platform_host`.

The plugin registers a session resource `engine.platform@1` (it survives world travel), a scene-scoped companion resource `engine.platform_owners@1`, the host channel, the durable section and two catalog extensions: `engine.platform_services_contract@1` (protocol, kinds, bounds) and `engine.platform_manifest@1` (the game's keys). Two extensions are needed because each extension descriptor is limited to 64 KiB. Both resources are engine-owned: atomic commands already refuse `engine.*` replacement and only the platform plugin mutates them.

**Entity references stay scene-local.** `EntityLifetime` generations are counted per world (`crates/engine_core/src/deferred_commands.rs`) and session resources must not carry scene-local identities ([worlds](worlds.md)). Request owners and the `share.image` camera or UI-root references therefore live in `engine.platform_owners@1`, keyed by request id, never in the session resource. When a world transition carries the session resource into a destination world, every pending request that has an owner or an entity reference resolves `abandoned` with receipt `owner_left_scene` before the destination's startup; unowned requests (for example a purchase) carry over. Grants are unaffected because they are never session- or scene-fenced.

## Manifest and bindings

Manifest keys match `^[a-z][a-z0-9_]{0,47}$`.

```rust
pub struct PlatformManifest {
  pub products: Vec<Product>,               // <= 64 {key, kind: Consumable|NonConsumable|AutoRenewable|NonRenewing, max_quantity <= 10}
  pub placements: Vec<Placement>,           // <= 32 {key, format: Rewarded|Interstitial|AppOpen}
  pub remote_config: Vec<ConfigKey>,        // <= 128 {key, ty: Bool|Int{min,max}|Number{min,max}|Text{max_len<=256, allowed? <=16 values of <=64 B}|Big{min,max}, default}
  pub config_activation: Activation,        // Explicit (default) | NextSession
  pub experiments: Vec<Experiment>,         // <= 16 {key, variants <= 8 of <=48 B, default}
  pub analytics: Vec<AnalyticsEvent>,       // <= 64 {name, params <= 25 {name, ty: Bool|Int|Number|Enum[<=16 values of <=36 B]|Text{max<=64}}}
  pub user_properties: Vec<PropertyDecl>,   // <= 16
  pub notification_channels: Vec<Channel>,  // <= 8 {key, importance}
  pub urls: Vec<UrlKey>,                    // <= 8 (privacy_policy, terms, support, …)
  pub purchases_require_verification: bool, // withhold `unverified` transactions
  pub consent: ConsentPolicy,               // { gather_on_launch: bool }
}
```

Registration also checks that the **worst-case encoding** of `remote_config.snapshot`, `purchases.catalog` and `purchases.entitlements` for this manifest each fits one 16 KiB envelope; a manifest that could produce an undeliverable fact fails to register with the offending fact and its computed size. Keys starting `engine_` are reserved for the engine (live-ops keys below) and refused in game manifests.

`platform.toml` lives in the game project. `engine platform`, `engine doctor` and export validate it against the manifest and copy it into packages. It maps:

- each product key to per-store product ids;
- each placement to ad unit ids per profile **and channel**. The `dev` profile and the `lab` channel always use the provider's published test units: export refuses real ids for them, and refuses test ids for `internal` and `store`. Lab builds run tap soaks, Test Lab game loops and pre-launch robots, and automated traffic on live units is invalid traffic that can close an ad account;
- `test_device_ids` per channel (`internal`, `store`): the developer's and testers' devices, passed to the ads SDK's request configuration so live units serve test ads to them;
- `ads_policy {max_ad_content_rating: G|PG|T|MA, child_directed: unspecified|true|false, under_age_of_consent: unspecified|true|false}`: the launch default for every ad request and the consent SDK's under-age flag;
- consent mapping inputs: `consent.analytics_purposes` (TCF purposes that must be granted before analytics is `allowed` under GDPR; default `[1, 8, 9]`, confirmed in the contract-freeze bridge review) and `crash.consent = legitimate_interest|consent`;
- url keys to URLs, an optional `time_url` (see [wall clock](#wall-clock-lifecycle-and-time-away)), the ATT usage string, notification channel display names, the analytics/remote-config provider choice, and `play_license_key` for local Play purchase-signature checks.

A missing mapping is a doctor error for that target only. Bindings participate in `source_hash`, never in `identities.simulation` ([build identities](build-identities.md)). `engine doctor` also rejects analytics event and parameter names the selected provider reserves (for Firebase: the `firebase_`, `google_` and `ga_` prefixes and its reserved event names such as `session_start`, `first_open` and `app_update`).

## Wire model

### Envelope

```json
{"v":1,"session":"<uuid>","kind":"ads.reward","instance":"<uuid>","seq":18,
 "data":{"request":5,"placement":"feast"}}
```

`session` is always present. `instance` (a per-install UUID) and `seq` (u64 ≥ 1) appear only on granting kinds. `data` is kind-specific with `deny_unknown_fields`. An envelope is at most 16 KiB, and platform traffic per step is at most 8 messages and 16 KiB of payload: the **platform reservation** in the shared input lane ([bounds](#bounds)).

### Requests (simulation → host)

Every request has an id and exactly one terminal outcome. `unsupported{reason}`, `interrupted`, `rejected{reason}` and `abandoned` are allowed for every kind.

| Kind | Parameters | Outcomes | Concurrency |
| --- | --- | --- | --- |
| `ads.show` | `{format, placement}` | `closed{rewarded}`, `failed{no_fill\|not_ready\|consent_required\|frequency_capped\|network\|internal\|backlog}` | 1 pending |
| `purchases.buy` | `{product, quantity}` | `purchased{transaction_id}`, `pending`, `cancelled`, `already_owned`, `failed{code}` | 1 |
| `purchases.restore` | `{}` | `completed{restored}`, `failed{code}` | 1 |
| `purchases.refresh_catalog` | `{}` | `completed`, `failed` | 1 |
| `consent.gather` / `consent.privacy_options` | `{}` | `completed{consent}` / `completed`, `failed` | 1 |
| `tracking.authorize` (ATT) | `{}` | `completed{att}` | 1 |
| `notifications.authorize` | `{provisional}` | `completed{authorization}` | 1 |
| `remote_config.fetch` | `{}` | `completed{changed}`, `failed` | 1 |
| `review.request` | `{}` | `completed` (whether a prompt was shown is unknowable) | 1 |
| `share.image` | `{capture: {camera\|ui_root, size}, text_key?}` | `completed{shared?}`, `failed` | 1 |
| `persistence.flush` | `{reason <= 32}` | `committed{tick}`, `failed` | 1 |
| `system.open_store_page` | `{}` | `completed`, `failed` | 1 |
| `cloud.upload` | `{local_slot_revision}` | `committed{remote_revision}`, `conflict`, `failed` | 1 |
| `cloud.download` | `{remote_revision, local_slot_revision}` | `completed{preparation_hash}`, `conflict`, `failed` | 1 |
| `cloud.adopt` | `{preparation_hash}` | `completed`, `failed` | 1 |

Kinds that raise system UI (`purchases.*`, `tracking.authorize`, `notifications.authorize`, `consent.*`, `review.request`, `share.image`, `system.open_store_page`) carry `modal_system_ui: true` in the contract descriptor. Hosts use it to treat resign-active during the request as an *inactive* state rather than a suspension ([mobile hosts](mobile-hosts.md#lifecycle)). `share.image` is rendered by the host from presentation state at the request boundary; the simulation never receives pixels.

The cloud kinds follow [cloud progress](cloud-progress.md) rather than amending it: `cloud.download` writes a reviewed remote envelope into the local progress slot under the original local slot revision guard and reports its preparation hash; it never starts or replaces the running game. `cloud.adopt` is a separate, explicit player-confirmed request naming that preparation hash; its success is a host-level runtime replacement through the progress load path, and the new runtime sees `host.session{launch.adopted_cloud}`. There are no background writes and no automatic conflict resolution; `summary.progress_key` is only a hint shown in the review.

### Effects (simulation → host, no result)

A log of the newest **128** entries with a serial and a host cursor, baselined after restore and never replayed:

- `haptics.play{pattern: selection|impact_light|impact_medium|impact_heavy|notify_success|notify_warning|notify_error}`
- `analytics.event{name, params}`, checked against the manifest schema at emit time
- `system.open_url{url: UrlKey}`
- `engine_platform_receipt{kind, code}`: an **engine-reserved** analytics event the plugin itself emits when admission records an exactly-once anomaly (`duplicate` after a grant, `late_reward`, `orphan`, `deferred_capacity`, `deferred_order`, `unverified`, `already_granted`, `floor_raised`). It is rate-limited to one per code per session and 16 per session, consent-gated like every analytics event, and forwarded by the host driver to the analytics provider, so shipped games get field visibility of the receipts ring.

### Desired state (simulation → host, revisioned)

Hosts reconcile on revision change and on every exit from the active lifecycle state:

- `notifications.plan`: up to 16 entries `{key, fire: At{utc_ms} | Local{days_ahead<=30, hour, minute}, window_min<=240, channel, title<=128B, body<=384B, thread?}`. Text is **already localized** by the game, because the OS displays it while the app is not running. There is no suspension tick, so games keep this plan continuously current while active ([wall clock](#wall-clock-lifecycle-and-time-away)).
- `analytics.user_properties`: up to 16 values of at most 36 characters.
- `ads.preload`: a set of formats.
- `ads.request_configuration`: `{max_ad_content_rating?, child_directed?, under_age_of_consent?}` overriding the bindings' `ads_policy` (for example after an in-game age screen). Hosts apply it to the ads SDK's request configuration and the consent SDK's under-age flag before the next ad request; a change discards preloaded ads.

### Facts (host → simulation, session-bound snapshots)

- `host.session{instance, platform: ios|android|desktop|web|mock, app_version, build, os, device_class, locale, test_mode, capabilities{service→{available, reason?}}, launch{cold, from_notification?, previous_exit: clean|unknown, adopted_cloud?}}`
- `host.ready{}`: every initial fact has been delivered.
- `host.update{required, recommended, store_url_key}`: from the engine live-ops keys below; a game shows its own blocking "update required" card and offers `system.open_store_page`. The save is never touched.
- `host.environment{reduce_motion, text_scale_percent, low_power}`: presentation-relevant device preferences. Thermal state and GPU class stay host-only; they drive presentation quality, never simulation.
- `clock.sample{utc_ms, utc_offset_min, monotonic_ms, boot?, trust: device|network}`
- `lifecycle.resumed{from_notification?}`
- `consent.status{regime: gdpr|us_state|none|unknown, consent: unknown|required|not_required|obtained, can_request_ads, personalized_ads: allowed|denied|unknown, analytics: allowed|denied, crash: allowed|denied, privacy_options_required, att: not_determined|restricted|denied|authorized|unsupported, ads_policy{max_ad_content_rating, child_directed, under_age_of_consent}}` (the active ads policy after bindings and any desired override)
- `notifications.status{authorization}` and `notifications.opened{key, plan_revision?}`
- `ads.availability{format, ready}`
- `ads.revenue{format, placement, value_micros, currency, precision}`: non-granting; grants must never depend on it.
- `purchases.catalog{products<=64 [{product, available, display_price<=32B, currency, price_micros, title<=96B?}]}`
- `purchases.entitlements{complete, as_of_utc_ms, items<=64 [{product, state: active|grace|billing_retry|expired|revoked, original_transaction_id, expires_utc_ms?, ownership: purchased|family_shared}]}`
- `remote_config.snapshot{revision<=64B, fetched_utc_ms, source: network|cache, values, experiments}`
- `cloud.status{available, signed_in, remote?{revision, saved_utc_ms, progress_key}}`

### Granting and idempotent kinds

- Granting (journaled, carry `instance` and `seq`, not session-fenced): `ads.reward{request?, placement}` and `purchases.transaction{request?, transaction{id<=128, original_id, product (key or null), store_product, quantity, purchased_utc_ms, environment: production|sandbox|xcode|mock, verification: store_verified|server_verified|unverified, ownership, revoked_utc_ms?}}`.
- Session-independent and idempotent: `purchases.finished{transaction_id, status: ok|unknown_transaction}`, `purchases.revoked{transaction_id, revoked_utc_ms}` and `journal.floor{instance, seq}` (J9: the journal no longer holds entries at or below `seq`).
- Result: `request.result{request, outcome}`, session-fenced.

## State and durable projection

```rust
pub struct PlatformState {
  boundary: u64,                 // platform boundaries admitted (every step call); transient
  session: Option<HostSession>, ready: bool,
  requests: Requests,            // serial + BTreeMap<u64, RequestRecord{id, session, kind+params, owned: bool,
                                 //   issued_tick, issued_boundary, state: Pending|Done(Outcome)}> (<= 32);
                                 //   owners and entity references live in engine.platform_owners@1
  effects: EffectLog,            // serial + newest 128 {serial, tick, effect}
  desired: Desired,              // revision + plan + user_properties + ad_preload + ads_request_configuration
  facts: Facts,                  // clock{sample, at_tick, at_boundary}, trusted_high_water_utc_ms, last_away, consent,
                                 //   notifications, environment, ads_availability, catalog, remote_config{active, staged}, cloud,
                                 //   update, lifecycle{sessions, resumes}
  entitlements: Entitlements,    // <= 64 {state, provisional, as_of_utc_ms, original_transaction_id, expires_utc_ms?}
  inbox: Inbox,                  // serial + <= 64 items: Grant | EntitlementChanged | TransactionRevoked
  ledger: Ledger,                // admission_serial: u64 (persisted, monotonic; +1 per admitted granting message);
                                 //   hwm: BTreeMap<Instance, {seq, last_serial}> (<= 8, LRU by last_serial);
                                 //   transactions <= 256 {id, product, kind, quantity, granted_serial, state: Granted|Finished|Revoked|Withheld};
                                 //   finish_queue <= 64
  receipts: Receipts,            // ring of 32 {boundary, kind, code, detail <= 128}
}
```

The per-tick validator checks counts, orderings, serial rules, string lengths and manifest key membership. It never serializes; size bounds follow from field bounds. Budget: **≤ 25 µs per tick at full capacity** on a desktop release build, because complete world validation runs every tick and phone cost is still unmeasured ([device lab](device-lab.md)).

The durable section (version 1, at most 256 KiB, leaving at least 768 KiB of the 1 MiB envelope for game data) contains the ledger (with `admission_serial`), entitlements, inbox, consent, both remote-config snapshots, `clock{last_seen, trusted_high_water_utc_ms}` (wall-clock values only), notification authorization and the session count. It contains **no tick or boundary values**: ordering uses `admission_serial`, which survives reconstruction. Requests, owners, effects, desired state, catalog, availability, the clock sample and the session are transient: `seed()` rebuilds them at boundary 0, and a reconstructed runtime starts a new session in which earlier pending requests are interrupted. Test: capture at tick 10^6, `prepare_progress`, seed, fresh startup validates, then one more admission succeeds.

## Admission at one platform boundary

1. Increment `boundary`. Drop request records whose owner (in `engine.platform_owners@1`) has expired; late results for them become `orphan` receipts.
2. For each platform message in lane order:
   - Decode the envelope. Size or shape failure yields an `oversize` or `malformed` receipt and the message is skipped.
   - `host.session` marks every pending request from another session `interrupted`, installs the session, clears `ready`, increments the session count and activates staged config if activation is `NextSession`.
   - Session-bound kinds from a non-current session yield `stale_session`. Facts replace their snapshot. `clock.sample` updates the sample; after a session start or `lifecycle.resumed` it also computes `last_away` from the durable `last_seen` stamp. `request.result` resolves a pending record if the outcome is legal for its kind, otherwise `orphan` or `illegal_outcome`.
   - Granting kinds follow the ledger path below.
3. Requests issued at an earlier boundary that are still pending resolve to `unsupported{no_host}` with no session, or `unsupported{service}` when the session reports the service unavailable. Headless runs therefore stay deterministic and never hang.

`last_seen` is the clock sample extrapolated by `(tick − at_tick) · 1000 / 60`, computed lazily and materialized at durable capture, so no per-tick write is needed.

## Game-facing API

`engine_platform::api` takes `&EngineWorld` / `&mut EngineWorld`:

```rust
request(world, PlatformRequest, owner: Option<&EntityLifetime>) -> Result<RequestId, PlatformError>; // unknown key, concurrency, table full
request_state(world, RequestId) -> Option<&RequestRecord>;  take_result(world, RequestId) -> Option<Outcome>;
abandon(world, RequestId) -> bool;                    // local terminal `abandoned`; grants are still honored
take_inbox(world) -> Vec<InboxItem>;                  // grants and entitlement changes in serial order
emit(world, Effect) -> Result<u64, PlatformError>;    // haptics, schema-checked analytics, open_url
set_notification_plan(world, Plan); set_user_properties(..); set_ad_preload(..); set_ads_request_configuration(..); // equal value => no revision bump
facts(world) -> &Facts;  session_ready(world) -> bool;  capabilities(world, Service) -> Capability;
now(world) -> Option<WallNow>;  stamp(world) -> Option<WallStamp>;
elapsed_since(world, &WallStamp) -> Option<Elapsed{ms, basis: Monotonic|Wall, backwards_ms, trust}>;
local_day(utc_ms, offset_min) -> i64;                 // floor((utc + offset·60000) / 86_400_000)
config(world) -> ConfigView;  activate_staged_config(world) -> bool;
experiment(world, key) -> &str;  entitled(world, product) -> bool /* active|grace */;  product(world, key) -> Option<&CatalogProduct>;
```

Version 1 serves trusted legacy systems; a typed checked-access capability is an open question. Systems that request or read results while the game is paused use `ProcessMode::Always`; the platform boundary itself always runs.

Games keep their own domain bookkeeping (which placement a request was for, per-day caps, offer cooldowns). They must treat a pending request as lost when a new `host.session` arrives: the engine reports it `interrupted`, and rewarded ads from a previous process are never granted. Purchases do not need that bookkeeping, because transactions arrive unsolicited in the inbox.

## Exactly-once grants

### Simulation ledger path

Admission per instance `I` is a **strict contiguous prefix**: within one boundary, granting messages of `I` are considered in lane order, and the first one that defers stops admission of every later seq of `I` at that boundary. Every capacity check comes before any outcome that advances `hwm[I]`, so a deferred grant can never be overtaken by a later seq and then dropped as a duplicate.

**`ads.reward(I, s)`:**

1. `s ≤ hwm[I]` → `duplicate`.
2. `s > hwm[I] + 1`, or an earlier seq of `I` deferred at this boundary → `deferred_order`; `hwm` unchanged.
3. Full inbox → `deferred_capacity`; `hwm` unchanged so the driver re-injects later.
4. Unknown placement → `unknown_placement`, `hwm[I] = s`.
5. Otherwise push `Grant::AdReward{placement, request}` and set `hwm[I] = s`.

**`purchases.transaction(I, s, T)`:**

1. `s ≤ hwm[I]` → `duplicate`.
2. `s > hwm[I] + 1`, or an earlier seq of `I` deferred at this boundary → `deferred_order`; `hwm` unchanged.
3. Inbox, finish queue or unfinished ledger full (the worst case of every outcome below) → `deferred_capacity`; `hwm` unchanged.
4. `T.id` already in the ledger → `already_granted`; re-queue a finish if its state is `Granted`; `hwm = s`.
5. Null or undeclared product → `unknown_product`; `hwm = s`; never finish, so a future build can still grant it.
6. `revoked_utc_ms` present → record `Revoked`, queue a finish, `hwm = s`.
7. Unverified while the manifest requires verification → `unverified`, record `Withheld`, never finish, `hwm = s`.
8. Otherwise record `Granted`, push the id to `finish_queue`, push `Grant::Purchase{product, kind, quantity, transaction_id, request}`, upsert a **provisional** entitlement for non-consumables and subscriptions (pushing `EntitlementChanged` on effective change), and set `hwm[I] = s`.

Every admitted granting message increments `admission_serial`, which also orders the LRU of instance marks. `journal.floor{instance, seq}` raises `hwm[I]` to `seq` when lower (receipt `floor_raised`) and is otherwise a no-op. `purchases.finished` marks the entry `Finished` and pops it from the finish queue; `purchases.revoked` marks it `Revoked` and pushes `TransactionRevoked`. All three are idempotent. A `complete` entitlement snapshot replaces the table, keeping a provisional item only if its purchase is newer than `as_of_utc_ms`; a partial snapshot upserts. A full ledger evicts its oldest `Finished` entry or defers.

### Host journal rules (shared driver)

- **J1** Each granting provider callback receives `seq = next_seq++` and is stored `pending` in the journal, which must be **persisted before injection**. Writes are two-phase: `take_journal_write() → (version, bytes)`, the host writes atomically (native: temp file, fsync, rename beside the save store; web: IndexedDB), then `journal_persisted(version)`.
- **J2** Pending and committed entries with `seq > world.hwm[I]` are injected in sequence order, within the per-step budget and the inbox capacity read from the world, at `attach()` (launch, restore, runtime replacement) and until the world's high-water mark passes them.
- **J3** Only a successful write of the **progress envelope** calls `committed(view)`, with `durable_view(world_at_capture)` (high-water marks, finish queue, ledger ids) taken from that same capture. Exact-checkpoint writes never call it, because an app update makes the exact slot incompatible and every restore path can fall back to progress. Entries at or below the view's mark become `committed`; each id in the view's finish queue is finished once per session.
- **J4** A successful finish marks the entry `finished` and injects `purchases.finished`.
- **J5** A committed ad reward is compacted only once its seq is at or below the mark in **every retained restorable progress slot** (current and previous), so a fallback to the previous slot still re-injects it. Committed and finished transactions are retained (≤ 256) for redelivery after a rollback.
- **J6** The journal is bounded to 512 entries or 512 KiB. Under backlog the driver resolves new `ads.show` and `purchases.buy` as `failed{backlog}`.
- **J7** For rewarded ads the driver holds the terminal `closed` for up to 2,000 ms after dismissal if no reward has arrived, because mediation adapters can reward after dismissal. A reward after the terminal result is still granted with receipt `late_reward`.
- **J8** Requests and effects from a step that faulted are never dispatched, and `after_step` dispatches only after a fully validated boundary (see the release validation policy in [device lab](device-lab.md#decision-rules)).
- **J9** When the world's mark for this device's instance is below the journal's lowest retained entry (entries were compacted, or an older or cloud save was adopted), the driver first injects `journal.floor{instance, seq}` so the gap is explicit and recorded instead of stalling admission.
- **J10** A non-granting message (facts, `request.result`) counts as delivered only once `PlatformState.boundary` has advanced past the step that carried it; otherwise the driver re-queues it. A step can return `Err` before admission, and world runtimes do not step while a world transition is in progress (`crates/engine_web/src/lib.rs`, World runtime), so messages are held during transition freezes and re-sent after them.

### Crash and replay windows

| Window | Outcome |
| --- | --- |
| Ad reward callback, crash before the journal persists | Reward lost; SDKs never redeliver. A milliseconds-wide window, documented as a limit. |
| Journal persisted, crash before injection | `attach` re-injects; granted once. |
| Granted in simulation, crash before a durable save | The last save has a lower mark; re-injected; granted once. |
| Saved, crash before the journal marks committed | Re-injection is `duplicate`; nothing granted twice. |
| Store callback, crash before the journal | The store redelivers the unfinished transaction under a new seq; id not in the ledger; granted once. |
| Granted and saved, crash before finish | Redelivered; `already_granted`; finish re-queued and done. |
| Finished at the store, crash before `finished` is injected | The journal says finished; injected at `attach`. |
| Player loads an older save after a consumable finished | Retained journal entry above the old mark is re-granted (it was paid for). Non-consumables return through entitlements. |
| Exact checkpoint restored with pending requests | New session; requests `interrupted`; grants unaffected. |
| Replay, scenario or tape | Same events and grants; no provider or store side effects. |
| App update makes the exact slot incompatible; restore takes the progress slot (or the previous one) | Commits happen only on progress writes and ad rewards compact only below every retained slot's mark, so anything the restored slot lacks re-injects; granted once. |
| Cloud save adopted on another device | Only this device's entries above the adopted mark re-inject; if the journal no longer holds entries down to that mark, `journal.floor` (J9) records the gap; redelivered transactions dedupe by id. |
| App data cleared or reinstalled | Journal and saves gone; restore and entitlements recover non-consumables; consumables are lost without a server. Documented limit. |
| Step faults after the game took a grant | Runtime quarantined and never saved; redelivered at next launch. |

## Wall clock, lifecycle and time away

```rust
pub struct WallStamp { utc_ms: u64, monotonic_ms: u64, boot: Option<Uuid>, trust: Trust }
```

`elapsed_since(s)` uses the monotonic delta when both stamps share a boot id (tamper-resistant within a boot). Otherwise it uses `max(0, cur.utc − s.utc)` and reports `backwards_ms` when the delta is negative or when the current time is more than 10 minutes below the trusted high-water mark. Only `trust: network` samples raise the high-water mark. Games apply their own caps.

Hosts send a sample at session start and resume, at least every 60 s while stepping, and after any discontinuity. Monotonic sources: iOS `mach_continuous_time` with the kernel boot time; Android `CLOCK_BOOTTIME` with the boot id; web `performance.timeOrigin + performance.now()` with a fresh `boot` UUID per page load. `utc_ms` is the platform wall clock (`Date.now()` on the web), which can jump.

Analytics and remote-config SDKs fetch internally and expose no response headers, so no SDK request can supply network time. A host produces `trust: network` samples only when bindings set `time_url`: an HTTPS `HEAD` to that URL (for example the game's own domain) at session start and resume, gated by the network capability and listed in the module disclosures, reading the `Date` header. Without `time_url`, version 1 trusts only device clocks plus `last_seen`, and the trusted high-water mark never rises.

There is **no suspension tick**: hosts freeze without stepping, and simulation code cannot run at suspend. Notifications are therefore declarative: a game keeps `notifications.plan` continuously current while active (recomputing on relevant state changes and at most every 60 s, with fire times from `now(world)`), and the host reconciles whatever plan exists at each exit from ACTIVE. An equal plan does not bump the revision. `last_seen` extrapolation makes away-time accurate to about a frame. Clock tampering across reboots is limited, not prevented.

## Per-service semantics

- **Consent and ATT.** With `gather_on_launch`, the host runs the consent gather (Google UMP) at launch and reports `consent.status` before `host.ready`. ATT is requested only through `tracking.authorize`, so the game chooses the moment. The host enforces ad and personalization flags and drops analytics when consent denies it; the simulation sees the same facts so games avoid emitting. The facet mapping is fixed in the host driver, not in each shell:
  - `personalized_ads` comes from the ads SDK's own TCF handling (the IAB TC string UMP writes), and from the US-state opt-out signal outside GDPR.
  - `analytics` is `allowed` when the regime is not GDPR, or when the TC string grants every purpose in `consent.analytics_purposes`. Under a US-state opt-out, analytics stays allowed and ad personalization is denied.
  - Hosts set the analytics provider's consent-mode defaults before the SDK starts (for Firebase: `analytics_storage` and `ad_storage` denied in the EEA/UK until consent), so only cookieless consent-mode pings leave the device before consent.
  - `crash` follows `crash.consent`: `legitimate_interest` (collect, disclosed) or `consent` (collect only after the analytics facet is allowed). Crash collection is disabled at SDK start until this is decided.
  - The active `ads_policy` (bindings plus any `ads.request_configuration`) is applied to every ad request and to UMP's under-age-of-consent flag; under-age or child-directed treatment also skips ATT (`tracking.authorize` resolves `unsupported{policy}`).
  - When `privacy_options_required` is true, games must offer an always-reachable entry that issues `consent.privacy_options`.
- **Notifications.** At most 16 planned entries (iOS allows 64 pending). Android uses inexact scheduling only: never exact alarms or battery-optimization exemptions. Hosts suppress foreground presentation and map keys to OS identifiers `engine.<app_id>.<key>`.
- **Analytics.** Events are schema-checked at `emit`; parameters allow no free text beyond declared `Text` of 64 characters; big values are sent as `log10` numbers. Impression-level ad revenue goes host-side directly to the analytics provider and is also delivered as the `ads.revenue` fact.
- **Remote config.** Snapshots are validated per key; invalid keys fall back to defaults with a receipt. Snapshots stage; `Explicit` activation (default) lets the game activate at a safe moment. Active and staged snapshots are durable so balance stays stable offline.
- **Haptics.** Hosts rate-limit to 20 Hz and honor the OS setting; a game's own toggle is game state.
- **Share.** `share.image` captures the requested camera or UI root at the request boundary from presentation state, encodes off the frame path, and opens the system share sheet.
- **Review.** `review.request` is a hint; the OS decides whether to show a prompt.
- **Persistence.** `persistence.flush` asks the host to write exact and progress saves now and then run the commit barrier on the progress write.
- **Live-ops safety.** Engine-reserved remote-config keys `engine_min_build`, `engine_recommended_build` and `engine_service_<service>_enabled` are not part of game manifests. After each successful fetch the host persists their values to a small host file beside the saves, and at launch it reads that file **before starting any SDK**: a disabled service is never initialized (the session reports it `unavailable{remote_disabled}`), and a build below `engine_min_build` produces `host.update{required: true}`. This works even when the analytics or remote-config SDK itself crashes at start.
- **Cloud.** The contract and facts are defined; providers are deferred. Downloads are reviewed and adoption is explicit ([requests](#requests-simulation--host)); `summary.progress_key` is only a review hint.

## Host driver and providers

```rust
pub trait PlatformProvider {
  fn capabilities(&self) -> Capabilities;
  fn begin_session(&mut self, s: &SessionStart);       // initial facts are then reported through poll
  fn dispatch(&mut self, r: &port::OutboundRequest);   // non-blocking; store/ad ids already mapped
  fn reconcile(&mut self, d: &port::Desired);  fn effect(&mut self, e: &port::Effect);
  fn finish(&mut self, transaction_id: &str);          // only from the commit barrier
  fn poll(&mut self, sink: &mut Vec<port::ProviderEvent>);
}
impl PlatformHost {
  fn new(cfg: HostConfig /* Live|Replay|Mock, budget <= 8 msgs/step, bindings */, journal: Option<Vec<u8>>,
         provider: Box<dyn PlatformProvider>) -> Result<Self>;
  fn attach(&mut self, w: &EngineWorld, launch: LaunchInfo) -> Result<()>;        // session, cursor baseline, facts, J2
  fn before_step(&mut self, w: &EngineWorld, input: &mut InputState) -> Result<()>; // poll, J1, append within budget and remaining capacity
  fn after_step(&mut self, w: &EngineWorld) -> Result<()>;   // dispatch new requests/effects/desired once; nothing on fault
  fn suspend(&mut self, w: &EngineWorld) -> Result<()>;      // force reconcile
  fn committed(&mut self, v: &DurableView) -> Result<()>;    // J3
  fn take_journal_write(&mut self) -> Option<JournalWrite>;  fn journal_persisted(&mut self, version: u64);
}
```

Replay mode never dispatches. If the world is paused and the host is not otherwise stepping, the driver issues one neutral step carrying the queued platform messages.

`before_step` appends only into the capacity that remains in the actual `InputState` (message count, payload bytes and whole-envelope bytes, measured with the same serialization as `InputState::validate`), up to the platform reservation, and defers the rest to the next step. It must never cause `InputState::validate` to fail: on mobile a failed step ends the run. A unit test builds a maximal UI drag frame, the capture reset and a maximal platform batch and asserts the result validates.

### The port

Provider code outside Rust speaks `engine.platform.port@1`: UTF-8 JSON messages, at most 64 KiB.

- Outbound: `{"port":1,"type":"begin_session"|"request"|"reconcile"|"effect"|"finish", …}` with store and ad-unit ids already resolved from bindings.
- Inbound: `{"port":1,"type":"event","kind":…,"data":…}` using store ids.

The Rust driver maps ids to keys, assigns `instance` and `seq`, journals, validates with `port::validate` and wraps events into simulation envelopes. Native code only calls SDKs and forwards callbacks. Transports:

| Host | Transport |
| --- | --- |
| iOS / Android shells | The [mobile embedding ABI](mobile-hosts.md#engine-embedding-abi): `service_request` callback outbound, `engine_host_service_event` inbound, on the engine thread |
| Native desktop | In-process Rust provider |
| Browser, Studio, WebView wrapper | `WasmPlatformHost` in `engine_web` and `web/platform-host.js` (IndexedDB journal) |
| Scenarios, bot simulators | In-process `MockProvider` |

### Provider matrix

| Service | iOS / Android shells | Native desktop | Browser | Studio | Scenario / simulator |
| --- | --- | --- | --- | --- | --- |
| Clock, lifecycle, environment | Shell adapter | Rust | JS | JS or mock | Mock |
| Ads, consent/ATT | Google Mobile Ads + UMP (+ ATT on iOS) | Unsupported (mock flag) | Unsupported | Mock panel | Mock |
| Purchases | StoreKit 2 / Play Billing 8+; RevenueCat as an alternative provider | Unsupported (mock flag) | Unsupported | Mock panel | Mock |
| Notifications | UserNotifications / WorkManager (inexact) | Unsupported | Unsupported | Mock panel | Mock |
| Haptics | Feedback generators / `performHapticFeedback` | None | `navigator.vibrate` where present | Log | Log |
| Analytics, remote config | Selected provider (Firebase or GameAnalytics) | Local file log / defaults | Defaults or fetch | Panel log | Captured |
| Share, review, open URL | Share sheet / in-app review / browser views | open URL only | open URL only | Log | Log |
| Cloud | Deferred | Deferred | Deferred | Mock | Mock |

The simulation is identical on every host; capability differences are themselves recorded facts. A WebView wrapper (for example Capacitor) reuses the browser port with plugins behind it ([mobile hosts](mobile-hosts.md#webview-host)).

## Mock provider, scenarios and simulators

`MockPolicy` is serde data, seeded and deterministic:

```json
{"provider":"mock","host":{"platform":"ios","instance":"…","seed":7},
 "clock":{"start_utc_ms":1793000000000,"utc_offset_min":-420,"sample_every_ticks":3600,"trust":"network"},
 "lifecycle":[{"at":600,"away_ms":28800000,"opened_notification":null}],
 "consent":{"regime":"gdpr","outcome":"obtained","personalized":false,"att":"denied"},
 "ads":{"rewarded":{"fill":"always","outcome":"reward","latency_ticks":30}},
 "purchases":{"catalog":[{"product":"remove_wait","display_price":"$4.99","currency":"USD","price_micros":4990000}],
              "outcomes":{"remove_wait":"purchased"},"entitlements":[],"deliver_unsolicited":[]},
 "notifications":{"authorization":"authorized"},"remote_config":{"values":{},"experiments":{},"deliver_at":1},
 "script":[{"at":120,"event":{"kind":"ads.availability","data":{"format":"rewarded","ready":false}}}]}
```

- `ScenarioRequest.platform` runs `PlatformHost` in mock mode around each frame. Away jumps produce `clock.sample` and `lifecycle.resumed`, so a scenario compresses days without stepping them.
- `response.platform` returns, bounded, the requests with outcomes, effects, desired state, receipts and inbox history.
- `response.resolved_request` returns the same scenario with the mock removed and its messages merged into `actions` frames. Native/Wasm parity and `checkpoint_at` continuation run the **resolved tape**, and the native mock run must hash equal to the native resolved run, which proves the mock is only a tape generator.
- Playtest promotion and mobile input frames keep platform messages, so tapes recorded on a device replay in Wasm.
- Engine-linked simulators and harnesses call `engine_platform_host::mock::drive(&mut engine_core::Engine, &mut MockHost, ticks, frames)` in process. Pure game-rule simulators that do not link the engine model platform outcomes through their own policy inputs instead; the engine plus mock then runs the same game through its scenario suite (`ScenarioRequest.platform`) and parity tapes.
- `DeviceLife` adds process kills, rollbacks, store redeliveries and save cadence on top of the mock to prove I5 and I6 against a real game factory.

## Agent discovery

- `engine discover` lists resources `engine.platform@1` and `engine.platform_owners@1`, catalog entry `host_channels` (with the reserved kernel channels) and both extensions.
- `engine platform --project ROOT --request R.json` (MCP `engine_platform`, HTTP `POST /api/platform`; logic in `Project::platform`) is read-only except the isolated `simulate`:
  - `catalog`: contract, manifest, bindings status, per-target support matrix and `packaging_requirements` (for example `NSUserTrackingUsageDescription`, `GADApplicationIdentifier`, `POST_NOTIFICATIONS`), plus example requests;
  - `schema`: exact JSON Schema for one kind, paged;
  - `inspect`: decodes a checkpoint, snapshot, progress save or mobile report into requests, ledger, entitlements, inbox, config, clock, consent and effect tail;
  - `validate_event`: normalizes or rejects a provider event, for bridge implementers;
  - `bindings_template`: a `platform.toml` skeleton covering every key;
  - `journal`: decodes a device journal and compares it with a save's marks and ledger;
  - `simulate`: a bounded `DeviceLife` run with a fault schedule, reporting grants per transaction and duplicates prevented.
- `engine doctor --target ios|android|web|desktop` reports unmapped keys, missing usage strings, channels or URLs, and services the target cannot serve.
- Scenario assertions gain `"numeric":"big"` comparisons ([big numbers](big-numbers.md)).

## Bounds

| Item | Bound |
| --- | --- |
| Host messages per step | 16 in the kernel; hosts and driver at most 8 |
| Input-lane allocation (when a host channel is registered) | Platform reservation 8 messages and 16 KiB of payload; UI adapters cap at 23 messages and 40 KiB (native `native_ui.rs` widget call and web `game-host-widgets.js` limits); the capture reset keeps its one slot; the kernel's 32-message / 64 KiB envelope is unchanged |
| Envelope / platform payload per step | 16 KiB / 16 KiB |
| Requests table | 32, with per-kind concurrency above |
| Effect log | Newest 128 (suffix rules plus `cursor_lost`) |
| Inbox / finish queue / ledger / instance marks | 64 / 64 / 256 / 8 |
| Entitlements / catalog products | 64 / 64 |
| Notification plan / user properties | 16 / 16 |
| Manifest | 64 products, 32 placements, 128 config keys (worst-case snapshot ≤ 16 KiB), 16×8 experiments, 64 analytics events × 25 params, 8 channels, 8 urls |
| Strings | key 48, transaction id 128, display price 32, title 96/128, body 384, config text 256, reason 128 |
| Clock | `utc_ms` and `monotonic_ms` ≤ 2^53−1; offset ±840 min |
| Durable section / journal | 256 KiB / 512 entries or 512 KiB |

## Verification plan

1. Unit tests per module: bounds, malformed and oversize input, stale sessions, illegal outcomes, owner expiry, capacity deferral, entitlement merge, eviction and revision rules.
2. Exactly-once property harness with seeded schedules from the engine RNG interleaving provider callbacks, steps, durable commits (exact and progress writes separately), process kills, rollbacks to the current and previous progress slot, app updates that invalidate the exact slot, redeliveries, out-of-order callbacks, mixed-kind boundaries with a full inbox, seq gaps and journal floors; it checks I3–I6 and replay hashes. 1,000 cases by default, 10,000 per merge on a runner, 100,000 in the adversarial audit.
3. Determinism: twice-run admission, native/Wasm parity on resolved tapes of a generic fixture, the durable section added to `crates/engine_core/examples/verify_progress.mjs`, and BigNum vectors.
4. No regressions (kernel and progress changes are simulation/checkpoint changes): `cargo test -p engine_core --locked` (including `--test input_contexts --test player_controls --test core_primitives`), `node scripts/check-entity-lifecycle.mjs NEW_DIR --input-contexts` and `--core-primitives`, `node scripts/check-input-contexts-browser.mjs NEW_DIR`, `node crates/engine_core/examples/verify_motion.mjs`, `cargo test -p engine_runtime --test sessions --locked` (with a world-travel case for owned requests), `node crates/engine_core/examples/verify_progress.mjs`, `node scripts/check-progress-storage.mjs`, `node scripts/check-progress-admission.mjs`, `python3 scripts/check-progress-upgrade.py` for both bundled games, `cargo test -p engine_cli --test progress --test cloud_progress --test playtest_scenarios --locked`, `node scripts/check-playtest-host.mjs` and `node scripts/check-entity-lifecycle.mjs NEW_DIR --time-domains`.
5. Hosts: native desktop with the mock provider; Simulator and emulator exports with an in-process mock provider plus `scripts/check-mobile-replay.mjs`; a Chromium platform check for the browser port.
6. Performance: an `engine profile` scenario with platform state at full capacity against the 25 µs budget; phone numbers come from the device lab.
7. Device acceptance (on physical phones, executed by the mobile hosts work): a rewarded test ad grants once and a cancel grants nothing; killing mid-ad and relaunching gives the right count; a sandbox purchase killed before finish grants once and then finishes; restore after reinstall; a scheduled notification opens the app and delivers `notifications.opened`; the consent form appears in the EEA debug geography and the ATT prompt appears; every device report replays bit-exact in Wasm.

A generic conformance fixture (rewarded ad gives coins, an entitlement removes a wait, offline earnings from the clock, a notification plan, a config-driven reward, a BigNum balance) carries the retained evidence in a future `docs/platform-services-acceptance.json`.

## Accepted limits

- No server receipt validation at launch; client-trusted rewarded ads without server-side verification; consumables lost on a data clear. A receipt-validation provider (RevenueCat or a game backend) can tighten this later.
- Clock tampering across reboots is limited by caps and backwards detection, not prevented. Without a bindings `time_url`, no sample is network-trusted and the trusted high-water mark stays at its initial value.
- Platform facts (install instance, locale, transaction ids) appear in checkpoints, tapes and reports. Schemas stay free of personal data and release builds disable diagnostic reports ([mobile hosts](mobile-hosts.md#diagnostics)).
- Interstitial, app-open, subscription and cloud providers are defined in the contract but deferred.
- **Deferred kinds** (names reserved so the frozen version 1 does not collide later; none is implemented): `ads.show{format: banner|native}`, `host.deeplink{url}` (inbound universal/app links), `achievements.unlock` and `achievements.progress` (Game Center / Play Games), `purchases.promoted_intent` (StoreKit promoted purchases) and `purchases.redeem_offer_code`.

## Open questions

1. Should checked system-access callbacks get a typed `engine.platform@1` capability in version 1?
2. Should a full grant inbox block new `ads.show` and `purchases.buy` (current answer) or only defer admission?
3. Should `ads.revenue` reach the simulation (current answer: yes, non-granting) or stay host-only?
4. Locale-aware grouping and decimal separators for BigNum UI tokens: version 1 or later?
5. An opt-in suspension tick for games whose notification policy cannot be declarative (current answer: no).
6. Cloud provider order: the engine cloud-progress service with a native HTTPS client, or Game Center / Play Games saved games.
