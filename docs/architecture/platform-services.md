# Platform services

<a id="platform-services-design"></a>

The v1 design was approved on October 27, 2026. The engine implements the
simulation contract and host driver,
a mock provider, and the [agent operations](#agent-discovery) for inspecting a
game's bindings. Web shipping includes [first-party consent and analytics](../guides/web-shipping.md#platform).
Use the selected game's `platform` catalog to check availability on its target.

The [SDK bridge](#sdk-bridge) describes provider contracts and the vendor API
names reviewed for v1. For implementation and device evidence, follow the
implementation inventory, [mobile hosts](mobile-hosts.md),
[release pipeline](release-pipeline.md) and [device lab](device-lab.md).

Motivating example: a free-to-play portrait idle game needs rewarded ads under
consent/ATT, non-consumable purchases, local notifications, offline earnings from
the wall clock, analytics and staged remote config. Every one of those is a
platform effect whose result must reach deterministic simulation state exactly
once and replay identically in native and Wasm. This guide defines that layer as
generic engine code. Game rules (what a reward is worth, when an offer may
appear) stay in the game.

## Freeze rules

- Frozen means the kinds, field names, outcome and reason sets, bounds, invariants and the [test registry](#test-registry) are the contract that every PS, MH, WEB, REL and LAB package builds against. A package that finds the contract wrong stops and files a change; it never diverges silently.
- After sign-off every change is a contract change and waits for the developer's approval. Until the first implementing package merges, an approved change edits this version in place. After that, a wire change (a field, kind, outcome, reason or bound loosening) needs a new channel version (`engine.platform@2`) and a durable-section change needs section version 2 with a migration. Because every `data` object uses `deny_unknown_fields`, adding an optional field is also a wire change.
- Tightening a bound, adding a test or clarifying text that changes no behavior needs only the Opus gate.

## Decisions

| # | Decision | Reason |
| --- | --- | --- |
| D1 | Two new crates. `crates/engine_platform` holds the simulation plugin, typed game API, wire, state, admission and durable section; it is the only one a game factory links. `crates/engine_platform_host` holds **one shared Rust host driver**, the port types, bindings and a **deterministic mock provider**; only `engine_desktop`, `engine_web` and `engine_cli` depend on it. | One implementation of the exactly-once rules for every host: native mobile shells, native desktop, Wasm/Studio, a WebView wrapper, the scenario runner and engine-linked simulators. Build identities classify by crate dependencies and unknown code stays simulation input ([build identities](build-identities.md)), so host-only driver or mock edits must not change `identities.simulation` or reject exact checkpoints. |
| D2 | Host→simulation data rides `InputState.messages` (`crates/engine_core/src/lib.rs:306-366`) on a reserved channel `engine.platform@1` addressed to the nil entity UUID. | The lane is already bounded, recorded and replayed by scenarios, playtest tapes, mobile input frames, `Engine::advance` and the web `action_step`. A new `InputState` field would touch every struct literal and tape format. |
| D3 | Simulation→host traffic is **state, not callbacks**: a checkpointed request table fenced by `(session, id)`, a fire-and-forget effect log read by cursor (the `RumbleIntents` pattern, `crates/engine_features/src/input/controllers.rs`), and declarative desired state reconciled idempotently. | Device callbacks never change simulation state; replay supplies results and suppresses live side effects (`docs/architecture/design.md`, host-request rules). |
| D4 | Grants are exactly-once: at-least-once delivery from a two-phase host journal, idempotent admission (per-install sequence high-water mark plus a transaction-id ledger), a held inbox the game drains, and a **commit barrier** (stores are acknowledged only after a durable progress save contains the grant). | The standard store pattern (unfinished transactions are redelivered), made deterministic and replayable. |
| D5 | Ledger, entitlements, inbox, finish queue, consent, active/staged remote config and the clock baseline persist in an **engine durable section** of a version-2 progress envelope. | Durable progress survives game updates; exact checkpoints do not ([durable progress](progress-saves.md)). |
| D6 | Wall time enters only as recorded facts (`clock.sample`, `host.session`, `lifecycle.resumed`). | No authoritative system may read a clock; time domains remain step clocks ([time domains](time-domains.md)). |
| D7 | Large economy values use the engine leaf type `engine_numeric::BigNum` ([big numbers](../reference/big-numbers.md)). | `validate_wire_numbers` faults any magnitude above 2^53 (`crates/engine_core/src/lib.rs`, numeric transport). |
| D8 | Store product ids and ad unit ids are **host bindings** (`platform.toml`), not simulation identity. The game's **manifest** of keys (products, placements, config keys, analytics schema) is registered in Rust and is part of the catalog. | Rotating an ad unit id must not invalidate exact checkpoints. |
| D9 | Each step's input lane is composed in a fixed order: logical actions, kernel channel messages (the capture reset), the platform batch from `PlatformHost::before_step`, then UI adapter messages into whatever capacity remains. | The platform reservation is then always available: the worst-case action map (128 registered names of at most 96 bytes, about 14.6 KiB), the capture reset and a full platform batch use under 32 KiB of the 64 KiB envelope. UI adapters already measure remaining capacity (`crates/engine_desktop/src/native_ui.rs:1504`, `web/game-host-widgets.js` `messages(limit, byteLimit)`). |
| D10 | A simulation transaction id is the store's own id when it is at most 128 bytes of `[A-Za-z0-9._:-]` (StoreKit's decimal `Transaction.id`), and otherwise `"h:"` plus the lowercase hex SHA-256 of the store id (Play's `purchaseToken`, 66 bytes). The driver derives it; the store id stays host-side. | Play purchase tokens exceed 128 bytes and `orderId` can be absent; one derivation in Rust (`sha2` is already in `Cargo.lock`). |
| D11 | Consent facets and every provider's consent-mode settings are computed by the Rust driver from the raw UMP, TCF, GPP and ATT values the shell forwards. Shells never map purposes. | Principle of one implementation: the mapping is table-tested on desktop and identical on iOS, Android and the WebView host. |
| D12 | The engine live-ops values (minimum build, kill switches) persist inside the journal file, which every host reads through `PlatformHost::new` before it starts any SDK. | The journal is already a host-owned file with two-phase atomic writes beside the saves, so a crashing SDK can never block its own kill switch. |

## Invariants

Each invariant names the test that will prove it, as `file::function (package that creates it)`. The [test registry](#test-registry) lists the remaining rule tests.

- **I1 Determinism.** Platform state after a step is a pure function of prior state, the input lane and the manifest: BTreeMap/Vec only, integer clock math, no float arithmetic on admission paths, no I/O. Tests: `crates/engine_platform/tests/admission.rs::twice_run_admission_is_identical`; `crates/engine_cli/tests/platform_scenarios.rs::resolved_tape_matches_mock_run_native_and_wasm`.
- **I2 Single entry.** Host data enters only through host-channel messages; the kernel strips them from `TickContext.input`, so systems never see raw platform messages. Test: `crates/engine_core/tests/host_channels.rs::host_messages_never_reach_tick_input`.
- **I3 One terminal outcome.** Every request ends in exactly one outcome from its kind's closed set ([requests](#requests-simulation--host)) or is dropped when its owner expires (a later result becomes an `orphan` receipt). Tests: `crates/engine_platform/tests/requests.rs::outcome_legality_per_kind`; `crates/engine_platform_host/tests/exactly_once.rs::every_request_terminates_once`.
- **I4 Grants are not session-fenced.** They dedupe only by `(instance, seq)` and transaction id; request *results* are session-fenced. Test: `crates/engine_platform/tests/ledger.rs::grants_cross_sessions_results_do_not`.
- **I5 No double grant, no skipped grant within one timeline.** No `(instance, seq)` and no transaction id is granted twice in one state history, and admission per instance is a strict contiguous prefix, so a deferred grant is never overtaken and lost. Rolling back to an older save may re-grant journaled events; that is intended, because the player earned or paid for them. Tests: `crates/engine_platform/tests/ledger.rs::contiguous_prefix_never_overtaken`; `crates/engine_platform_host/tests/exactly_once.rs::no_double_no_skip_with_rollbacks`; `crates/engine_platform_host/tests/exactly_once.rs::restorable_slots_bound_compaction` (the implementation).
- **I6 Finish after durable progress.** A host finishes (iOS) or acknowledges/consumes (Play) a store transaction only after a [durable progress save](#commit-barrier) whose platform view lists it in `finish_queue`. Tests: `crates/engine_platform_host/tests/journal.rs::j03_commit_on_progress_write_only`; `crates/engine_platform_host/tests/exactly_once.rs::finish_after_commit_under_kills`; on devices, StoreKit Test case `testFinishOnlyAfterProgressRename` and `killBeforeAcknowledgeRedeliversOnce`.
- **I7 No replay side effects.** Replay never dispatches; a recorded and a live result cannot both satisfy one request. Test: `crates/engine_platform_host/tests/driver.rs::replay_mode_never_dispatches`.
- **I8 Atomic sections.** The durable section is captured from the same world, at the same tick, as the game's progress data. Test: `crates/engine_platform/tests/durable.rs::section_captured_from_same_world`.
- **I9 Bounded, fault-free admission.** Malformed, oversized, stale or unknown host data produces a receipt, never a fault; only internal invariant violations fault. Tests: `crates/engine_platform/tests/admission_fuzz.rs::seeded_garbage_yields_receipts_only` (10,000 seeded cases from the engine RNG); `crates/engine_platform_host/tests/port_fuzz.rs::port_validate_never_panics`.
- **I10 Opt-in.** With no host channel or durable section registered, kernel behavior, checkpoint bytes and version-1 progress bytes are unchanged, and the kernel's own nil-entity messages (today `engine.input_capture_reset@1`, `crates/engine_core/src/input_contexts.rs`) pass through untouched in every case. Tests: `crates/engine_core/tests/host_channels.rs::unregistered_kernel_is_byte_identical` and `::capture_reset_passes_through_with_channel_registered`; `crates/engine_core/tests/progress_sections.rs::v1_bytes_unchanged_without_sections`; the existing proofs in [verification](#verification-plan) item 4.
- **I11 The lane never overflows.** No combination of actions, kernel messages, platform batch and UI messages composed under D9 makes `InputState::validate` fail. Test: `crates/engine_platform_host/tests/budget.rs::maximal_actions_reset_platform_and_ui_validate`.
- **I12 Host code is not simulation identity.** Editing only `engine_platform_host` (driver, port, bindings, mock) leaves a game factory's `identities.simulation` unchanged and its exact checkpoints valid. Test: `crates/engine_cli/tests/platform_identity.rs::driver_only_edit_keeps_simulation_identity`.
- **I13 Bounded state.** Every count and length bound in [bounds](#bounds) is enforced by the per-tick validator, and the validator stays within its budget. Tests: `crates/engine_platform/tests/state_bounds.rs::every_bound_enforced`; `cargo run -p engine_platform --release --example validator_budget`, which fails above a 25 µs median.

## Kernel changes (opt-in)

### Host channels on the message lane

```rust
pub const HOST_ENTITY: &str = "00000000-0000-0000-0000-000000000000";
pub struct HostBoundary { pub tick: u64, pub gameplay_admitted: bool }
pub type HostChannelHandler =
    fn(&mut EngineWorld, &HostBoundary, &[InputMessage]) -> Result<(), String>;
impl EngineBuilder {
    /// At most 4 channels matching ^engine\.[a-z][a-z0-9_.]*@[1-9][0-9]{0,3}$ (<= 96 bytes).
    /// Registration is part of catalog identity ("host_channels"). Handlers are trusted,
    /// deterministic and I/O-free.
    pub fn register_host_channel(&mut self, channel: &str, handler: HostChannelHandler)
        -> Result<&mut Self, String>;
}
```

`Engine::step_inner` changes in three places, all inert while no host channel is registered (I10):

1. **K1 Admission checks.** Input admission (`InputState::validate` and the admission phase of `step_inner`, `crates/engine_core/src/lib.rs:325-366` and `2236-2263`) rejects, before any mutation and only when at least one host channel is registered: a nil-entity message whose channel matches the host-channel pattern, is not registered and is not a **reserved kernel channel**; a registered-channel message on any entity other than nil; and more than **16** registered-channel messages in one step. Reserved kernel channels are a fixed list in `engine_core` (version 1: `engine.input_capture_reset@1`); `register_host_channel` refuses their names, a fifth channel, a duplicate and a name outside the pattern. Nil-entity messages on channels outside the pattern keep today's behavior. Rejection is an `Err` like an unknown action; the world is untouched.
2. **K2 Partition.** Immediately after player-input admission and before scope expiry, messages on registered host channels are partitioned out in lane order, grouped per channel, and passed to their handler with a `HostBoundary`. The partition never removes or reorders any other message, so the capture reset still reaches `input_contexts::advance` exactly as today. A handler `Err` quarantines the runtime like a system error.
3. **K3 Every step call.** The partition runs on **every** step call, including paused calls where gameplay is not admitted and the tick does not advance (`gameplay_admitted: false`). The platform state keeps its own boundary counter.

`Engine::advance`, `engine_web` multi-tick stepping and scenario holds already deliver messages on the first tick only, so no other stepping code changes.

### Engine durable sections and progress envelope version 2

```rust
pub struct DurableSection {
    pub name: String,      // same pattern as host channels, <= 64 bytes
    pub resource: String,  // engine-owned registered resource it seeds ("engine." prefix)
    pub version: u32,      // 1..=32
    pub max_bytes: usize,  // <= 256 KiB; the sum over all registered sections is also <= 256 KiB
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
pub struct ProgressSummary { pub progress_key: engine_numeric::BigNum, pub caption: String /* <= 64 bytes */ }
```

Version 2 adds `engine` and an optional `summary` to the version-1 envelope:

```json
{"format":"engine-progress-save","version":2,"game_id":"games.example","schema_version":3,
 "label":"Autosave","data":{},
 "engine":{"engine.platform@1":{"version":1,"data":{}}},
 "summary":{"progress_key":"1.5e42","caption":"Chapter 12"},
 "provenance":{"application_identity":"…","catalog_hash":"…"},"seed":1,"checksum":"…"}
```

- **Writers** emit byte-identical version 1 when no section and no summary hook is registered. The version-2 digest extends the version-1 tuple with `engine` and `summary`. The whole envelope stays within `MAX_PROGRESS_BYTES` (1 MiB, `crates/engine_core/src/progress.rs`); the aggregate section bound leaves at least 768 KiB for game data.
- **Readers** accept versions 1 and 2. A missing section leaves the resource at its registered default. A section the build does not register fails `progress_section_unsupported`; a newer section version fails `progress_section_future_version`; a captured section above its `max_bytes` fails the capture with `progress_section_oversize` (field bounds make this an internal error; the host keeps the previous slot and the commit barrier does not fire).
- Section migrations run twice and must agree, like game migrations. Each step joins `steps` and the `preparation_hash`.
- Section seeds join the resource seeds. They bypass the rule that game progress cannot seed `engine.*` resources only for the section's own registered resource.
- **Sections carry no tick or boundary values.** Progress reconstruction restarts the simulation clock ([durable progress](progress-saves.md)) and the platform boundary counter is transient, so any ordering a section needs uses its own persisted monotonic serial. `seed()` rebuilds every transient field (clock baseline, boundary, request table) as of boundary 0 of the new runtime.
- `capture_progress` fails `progress_unsupported` without a registered `ProgressContract` (`crates/engine_core/src/progress.rs`), which would leave the commit barrier unable to fire. The platform plugin therefore fails the engine build with `platform_progress_contract_required` when the manifest declares any product or rewarded placement and no `ProgressContract` is registered.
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
crates/engine_platform_host/  host side; deps: engine_platform, engine_core, serde, serde_json, uuid, sha2, base64
  src/bindings.rs             platform.toml model (host configuration), validated against the manifest
  src/port.rs                 host<->provider JSON protocol "engine.platform.port@1"
  src/consent.rs              UMP/TCF/GPP/ATT -> facets and provider consent-mode settings (D11)
  src/host/                   PlatformHost driver, PlatformProvider trait, two-phase journal, budgets
  src/mock.rs                 MockProvider, MockPolicy and the DeviceLife fault simulator
```

Neither crate depends on `engine_runtime`. Game factories link only `engine_platform`; `engine_desktop`, `engine_web` and `engine_cli` link `engine_platform_host`.

The plugin registers a session resource `engine.platform@1` (it survives world travel), a scene-scoped companion resource `engine.platform_owners@1`, the host channel, the durable section and two catalog extensions: `engine.platform_services_contract@1` (protocol, kinds, bounds) and `engine.platform_manifest@1` (the game's keys). Two extensions are needed because each extension descriptor is limited to 64 KiB. Both resources are engine-owned: atomic commands already refuse `engine.*` replacement and only the platform plugin mutates them.

**Entity references stay scene-local.** `EntityLifetime` generations are counted per world (`crates/engine_core/src/deferred_commands.rs`) and session resources must not carry scene-local identities ([worlds](worlds.md)). Request owners and the `share.image` camera or UI-root references therefore live in `engine.platform_owners@1`, keyed by request id, never in the session resource. After a world transition carries the session resource into a destination world, the destination's companion resource starts empty; at the destination's first platform boundary, which precedes its first system tick, every pending request marked `owned` resolves `abandoned` with receipt `owner_left_scene`. Unowned requests (for example a purchase) carry over. Grants are unaffected because they are never session- or scene-fenced. The validator accepts an `owned` record without an owner entry only until that boundary.

## Manifest and bindings

Manifest keys match `^[a-z][a-z0-9_]{0,47}$`, except that analytics event and parameter names match `^[a-z][a-z0-9_]{0,39}$` and user property names `^[a-z][a-z0-9_]{0,23}$` (the Firebase limits of 40 and 24 characters). Keys starting `engine_` are reserved for the engine and refused in game manifests.

```rust
pub struct PlatformManifest {
  pub products: Vec<Product>,               // <= 64 {key, kind: Consumable|NonConsumable|AutoRenewable|NonRenewing, max_quantity 1..=10}
  pub placements: Vec<Placement>,           // <= 32 {key, format: Rewarded|Interstitial|AppOpen}
  pub remote_config: Vec<ConfigKey>,        // <= 128 {key, ty: Bool|Int{min,max}|Number{min,max}|Text{max_len<=256 characters, allowed? <=16 values of <=64 B}|Big{min,max}, default}
  pub config_activation: Activation,        // Explicit (default) | NextSession
  pub experiments: Vec<Experiment>,         // <= 16 {key, variants 2..=8 of <=48 B, default}
  pub analytics: Vec<AnalyticsEvent>,       // <= 64 {name, params <= 25 {name, ty: Bool|Int|Number|Enum[<=16 values of <=36 B]|Text{max<=64}|Big}}
  pub user_properties: Vec<PropertyDecl>,   // <= 16 {name, ty: Enum[<=16 values of <=36 B]|Text{max<=36}}
  pub notification_channels: Vec<Channel>,  // <= 8 {key, importance: low|default|high}
  pub urls: Vec<UrlKey>,                    // <= 8 (privacy_policy, terms, support, …)
  pub purchases_require_verification: bool, // withhold `unverified` transactions
  pub consent: ConsentPolicy,               // { gather_on_launch: bool }: whether the consent form may show at launch
                                            //   (UMP's consent-information update runs at every attach regardless)
}
```

Registration also checks that the **worst-case encoding** of `remote_config.snapshot`, `purchases.catalog` and `purchases.entitlements` for this manifest each fits one 16 KiB envelope; a manifest that could produce an undeliverable fact fails to register with the offending fact and its computed size.

`platform.toml` lives in the game project. `engine platform`, `engine doctor` and export validate it against the manifest and copy it into packages. It maps:

- each product key to per-store product ids (at most 128 bytes each);
- each placement to ad unit ids per profile **and channel**. Channels are `lab`, `panel`, `internal` and `store`. The `dev` profile and the `lab` and `panel` channels always use the provider's published test units: export refuses real ids for them, and refuses test ids for `internal` and `store`. Lab builds run tap soaks, Test Lab game loops and pre-launch robots, and `panel` builds are played by paid testers; automated or compensated traffic on live units is invalid traffic that can close an ad account;
- `test_device_ids` per channel (`internal`, `store`; at most 32 ids of at most 64 bytes): the developer's and testers' devices, passed to the ads SDK's request configuration and UMP's debug settings so live units serve test ads to them. Registered test devices get test ads only from Google demand: mediated ads are not labelled as test ads, and the published test units serve only Google demand. The first builds therefore ship Google demand only, with no third-party mediation adapters. The packages that add adapters must turn on each network's own test mode for the `internal` channel and add a doctor check that refuses an adapter without it; `lab` and `panel` stay on test units;
- `ads_policy {max_ad_content_rating: G|PG|T|MA, age_treatment: unspecified|child|teen}`: the launch default for every ad request (the ads SDK's age-restricted treatment) and for UMP's under-age flag, which is set when `age_treatment` is `child`. Whether a game ever uses `teen` is a legal choice for that game;
- consent mapping inputs ([consent mapping](#consent-mapping-and-firebase-consent-mode)): `consent.analytics_purposes` (TCF purposes that must be consented before analytics is `allowed` under GDPR; default `[1, 8, 9, 10]`), `consent.debug_geography = eea|regulated_us_state|other|disabled` (honored only by the `dev` profile and the `lab` channel; default `disabled`), `analytics.consent_mode = advanced|basic` (default `advanced`) and `crash.consent = legitimate_interest|consent` (default `legitimate_interest`);
- for the browser host's first-party consent sheet ([consent and ATT](#per-service-semantics)): `consent.sheet_text` (the sheet's text, already localized, at most 4 KiB) and `consent.sheet_regime = gdpr|us_state|none` (the regime the host reports with the answer);
- `remote_config.minimum_fetch_interval_s` (default 43,200; at least 3,600 on `panel`, `internal` and `store`; 0 is allowed for `dev` and `lab`);
- an optional `app_store_id` (the app's numeric App Store id, digits only, at most 16 bytes), passed to the iOS store-page module in `begin_session.services.store_page.config`; without it iOS reports `store_page` as `unsupported{not_configured}`;
- url keys to HTTPS URLs (at most 512 bytes), an optional `time_url` (absent by default, so network time is off at launch; see [wall clock](#wall-clock-lifecycle-and-time-away)), the ATT usage string (`att.usage`, exported as `NSUserTrackingUsageDescription`) and an optional `att.markdown_usage` (exported as `NSUserTrackingMarkdownUsageDescription`, the text of the full-page ATT sheet that iOS shows in some EU countries; doctor warns when it is absent for iOS), notification channel display names, the analytics/remote-config provider choice (`firebase` default, `gameanalytics` alternative, and for the browser host only `first_party`, which sends analytics events to `analytics.endpoint`, an HTTPS URL of at most 512 bytes), `play_license_key` (the base64 RSA public key from Play Console, at most 1 KiB) for local Play purchase-signature checks, and an optional Play `purchase_option_id` per product (at most 128 bytes; see [Play Billing](#sdk-bridge)).

A missing mapping is a doctor error for that target only. Bindings participate in `source_hash`, never in `identities.simulation` ([build identities](build-identities.md)). `engine doctor` also rejects analytics event, parameter and user-property names the selected provider reserves: for Firebase, the `firebase_`, `google_` and `ga_` prefixes and its published reserved event and user-property names (for example `session_start`, `first_open`, `app_update`, `ad_reward`, `user_id`), pinned as a list in `engine_platform_host::bindings`.

## Wire model

### Envelope

```json
{"v":1,"session":"<uuid>","kind":"ads.reward","instance":"<uuid>","seq":18,
 "data":{"request":5,"placement":"feast"}}
```

`session` is always present. `instance` (a per-install UUID kept in the journal) and `seq` (1 ≤ seq ≤ 2^53−1) appear only on granting kinds. `data` is kind-specific with `deny_unknown_fields`. An envelope is at most 16 KiB, and platform traffic per step is at most 8 messages and 16 KiB of payload: the **platform reservation** in the shared input lane ([bounds](#bounds)). Every integer on the wire and in platform state is at most 2^53−1; larger values travel as canonical BigNum strings.

### Requests (simulation → host)

Every request has an id (a u64 serial, unique within one runtime) and exactly one terminal outcome. Besides the outcomes listed per kind, **every** kind allows `unsupported{reason}`, `interrupted` (a new session started), `rejected{reason}`, `abandoned` (the game or world travel gave it up) and `failed{timeout}` (the driver's [watchdog](#driver-timing)).

| Kind | Parameters | Outcomes | Concurrency |
| --- | --- | --- | --- |
| `ads.show` | `{format: rewarded\|interstitial\|app_open, placement}` | `closed{rewarded: bool}`, `failed{no_fill\|not_ready\|consent_required\|network\|invalid_request\|show_failed\|internal\|backlog}` | 1 pending across formats |
| `purchases.buy` | `{product, quantity: 1..=max_quantity}` | `purchased{transaction_id}`, `pending`, `cancelled`, `already_owned`, `failed{network\|store_unavailable\|product_unavailable\|not_allowed\|payment_declined\|ineligible\|invalid_request\|internal\|backlog}` | 1 across `buy` and `restore` |
| `purchases.restore` | `{}` | `completed{restored: u32}`, `cancelled`, `failed{network\|store_unavailable\|internal}` | 1 across `buy` and `restore` |
| `purchases.refresh_catalog` | `{}` | `completed`, `failed{network\|store_unavailable\|internal}` | 1 |
| `consent.gather` | `{}` | `completed{consent: unknown\|required\|not_required\|obtained}`, `failed{network\|form_unavailable\|internal}` | 1 across `consent.*` |
| `consent.privacy_options` | `{}` | `completed`, `failed{form_unavailable\|internal}` | 1 across `consent.*` |
| `tracking.authorize` (ATT) | `{}` | `completed{att: not_determined\|restricted\|denied\|authorized}` | 1 |
| `notifications.authorize` | `{provisional: bool}` | `completed{authorization: not_determined\|denied\|authorized\|provisional}` | 1 |
| `remote_config.fetch` | `{}` | `completed{changed: bool}`, `failed{network\|throttled\|internal}` | 1 |
| `review.request` | `{}` | `completed` (whether a prompt was shown is unknowable) | 1 |
| `share.image` | `{target: camera\|ui_root, width_px: 64..=2048, height_px: 64..=2048, text?: <= 280 B already localized, url?: UrlKey}` | `completed{shared?: bool}` (absent where the OS does not report it), `failed{capture_failed\|internal}` | 1 |
| `persistence.flush` | `{reason: <= 32 B}` | `committed{tick}`, `failed{io\|busy}` | 1 |
| `system.open_store_page` | `{}` | `completed`, `failed{internal}` | 1 |
| `cloud.upload` | `{local_slot_revision: <= 64 B}` | `committed{remote_revision: <= 64 B}`, `conflict`, `failed{network\|signed_out\|internal}` | 1 across `cloud.*` |
| `cloud.download` | `{remote_revision, local_slot_revision}` | `completed{preparation_hash}`, `conflict`, `failed{network\|signed_out\|internal}` | 1 across `cloud.*` |
| `cloud.adopt` | `{preparation_hash}` | `completed`, `failed{internal}` | 1 across `cloud.*` |

Reason sets are closed:

- `unsupported{reason}`: `no_host` (no session) or the service's capability reason: `platform` (not on this host), `not_configured` (bindings missing), `remote_disabled` (live-ops kill switch), `test_lab` (Firebase Test Lab or a pre-launch robot), `no_play_services`, `billing_unavailable`, `payments_not_allowed` (parental controls), `consent_required` (ads before UMP allows requests), `policy` (ATT under `child` or `teen` age treatment) or `provider_error`.
- `rejected{reason}`: `invalid_parameters` or `unmapped_binding`, raised by the driver before any SDK call.

Kinds that raise system UI (`purchases.*`, `tracking.authorize`, `notifications.authorize`, `consent.*`, `review.request`, `share.image`, `system.open_store_page`) carry `modal_system_ui: true` in the contract descriptor. Hosts use it to treat resign-active during the request as an *inactive* state rather than a suspension ([mobile hosts](mobile-hosts.md#lifecycle)). `share.image` is rendered by the host from presentation state at the request boundary; the simulation never receives pixels. `persistence.flush` is served by the host core (MobileCore, the desktop player, the web host), never by an SDK module.

The cloud kinds follow [cloud progress](cloud-progress.md) rather than amending it: `cloud.download` writes a reviewed remote envelope into the local progress slot under the original local slot revision guard and reports its preparation hash; it never starts or replaces the running game. `cloud.adopt` is a separate, explicit player-confirmed request naming that preparation hash; its success is a host-level runtime replacement through the progress load path, and the new runtime sees `host.session{launch.adopted_cloud}`. There are no background writes and no automatic conflict resolution; `summary.progress_key` is only a hint shown in the review. Cloud providers are deferred; every host reports `cloud` as `unsupported{platform}` in version 1.

### Effects (simulation → host, no result)

A log of the newest **128** entries with a serial and a host cursor, baselined after restore and never replayed. A step may append at most **32** effects (`emit` returns `EffectBudget` beyond that), so a host that dispatches after every step never loses one; a host cursor older than the oldest retained serial skips to it and logs `cursor_lost` host-side.

- `haptics.play{pattern: selection|impact_light|impact_medium|impact_heavy|notify_success|notify_warning|notify_error}`
- `analytics.event{name, params}`, checked against the manifest schema at emit time: `Int` within ±(2^53−1), `Number` finite, `Text` within its declared maximum (at most 64 characters), `Enum` a declared value, and `Big` a canonical BigNum that the driver sends to the provider as `log10` rounded to 3 decimals.
- `system.open_url{url: UrlKey}`
- `engine_platform_receipt{kind, code}`: an **engine-reserved** analytics event the plugin itself emits when admission records an exactly-once anomaly (`duplicate`, `late_reward`, `orphan`, `deferred_capacity`, `deferred_order`, `unverified`, `already_granted`, `unknown_product`, `floor_raised`, `instance_evicted`). It is rate-limited to one per code per session and 16 per session, consent-gated like every analytics event, and forwarded by the host driver to the analytics provider, so shipped games get field visibility of the receipts ring.

### Desired state (simulation → host, revisioned)

Hosts reconcile on revision change and on every exit from the active lifecycle state. Setting an equal value never bumps the revision.

- `notifications.plan`: up to 16 entries `{key, fire: At{utc_ms} | Local{local_day, hour: 0..=23, minute: 0..=59}, window_min: 0..=240, channel, title <= 128 B, body <= 384 B, thread? <= 64 B}`. `local_day` is the absolute day number from `local_day()` (below) in the device's current offset at reconciliation, and the API refuses one more than 30 days after the current local day. Hosts drop entries whose fire time has passed. Text is **already localized** by the game, because the OS displays it while the app is not running. There is no suspension tick, so games keep this plan continuously current while active ([wall clock](#wall-clock-lifecycle-and-time-away)). `window_min` is how late the host may still show the entry; the Android host treats less than 90 as 90, and a later entry is dropped. A plan at desired revision 0 means "not stated yet", and hosts keep the one they stored. Two consequences for games: the revision counts changes of **any** desired value, so the plan is stated no later than any other desired value of a process (otherwise the next exit from ACTIVE sends the still empty plan as if it were meant); and an empty plan as the first statement of a process changes nothing and is not sent, so a plan is emptied in the process that stops wanting it, and a game with nothing to add states its plan again at each start.
- `analytics.user_properties`: up to 16 values of at most 36 characters, keyed by declared property names.
- `ads.preload`: a set of formats.
- `ads.request_configuration`: `{max_ad_content_rating?, age_treatment?}` overriding the bindings' `ads_policy` (for example after an in-game age screen). Hosts apply the resulting policy in full (never as a partial update) to the ads SDK's request configuration and UMP's under-age flag before the next ad request; a change discards preloaded ads, because a configuration change applies only to later ad requests.

### Facts (host → simulation, session-bound snapshots)

- `host.session{instance, platform: ios|android|desktop|web|mock, app_version <= 32 B, build <= 2^53−1, os <= 32 B, device_class: phone|tablet|desktop|browser|unknown, locale <= 35 B (BCP 47), test_mode, capabilities{service → {available, reason?}}, launch{cold, from_notification? <= 48 B, previous_exit: clean|unknown, adopted_cloud?}}`. Services are `ads`, `consent`, `tracking`, `purchases`, `notifications`, `analytics`, `remote_config`, `crash`, `haptics`, `share`, `review`, `open_url`, `store_page`, `cloud` and `network_time`; reasons are the capability reasons above. A `host.session` whose `session` equals the current one is a no-op.
- `host.ready{}`: every initial fact has been delivered ([attach order](#attach-order)).
- `host.update{required, recommended, min_build, recommended_build}`: from the engine live-ops keys below, at attach (from the journal) and after any fetch that changes them; a game shows its own blocking "update required" card and offers `system.open_store_page`. The save is never touched.
- `host.environment{reduce_motion, text_scale_percent: 50..=400, low_power}`: presentation-relevant device preferences. Thermal state and GPU class stay host-only; they drive presentation quality, never simulation.
- `clock.sample{utc_ms, utc_offset_min, monotonic_ms, boot?, trust: device|network}`
- `lifecycle.resumed{from_notification? <= 48 B}`
- `consent.status{regime: gdpr|us_state|none|unknown, consent: unknown|required|not_required|obtained, can_request_ads, personalized_ads: allowed|denied|unknown, analytics: allowed|denied, crash: allowed|denied, privacy_options_required, att: not_determined|restricted|denied|authorized|unsupported, ads_policy{max_ad_content_rating, age_treatment}}` (the active ads policy after bindings and any desired override), derived by the driver ([consent mapping](#consent-mapping-and-firebase-consent-mode))
- `notifications.status{authorization}` and `notifications.opened{key, plan_revision?}`
- `ads.availability{format, placement, ready}`
- `ads.revenue{format, placement, value_micros, currency (ISO 4217), precision: unknown|estimated|publisher_provided|precise}`: non-granting; grants must never depend on it.
- `purchases.catalog{products <= 64 [{product, available, display_price <= 32 B, currency, price_micros, title? <= 96 B}]}`
- `purchases.entitlements{complete, basis_serial, as_of_utc_ms, items <= 64 [{product, state: active|grace|billing_retry|expired|revoked, original_transaction_id, expires_utc_ms?, ownership: purchased|family_shared}]}`. `basis_serial` is the world's `admission_serial` when the driver issued the store query that produced the snapshot.
- `remote_config.snapshot{revision <= 64 B, fetched_utc_ms, source: network|cache, values <= 128, experiments <= 16}`. The driver computes `revision` as the first 32 hex digits of the SHA-256 of the canonical values, and normalizes `Big` values to canonical BigNum text before injection.
- `cloud.status{available, signed_in, remote?{revision, saved_utc_ms, progress_key}}`

### Granting and idempotent kinds

- Granting (journaled, carry `instance` and `seq`, not session-fenced): `ads.reward{request?, placement}` and `purchases.transaction{request?, transaction{id <= 128, original_id <= 128, product (key or null), store_product <= 128, quantity 1..=10, purchased_utc_ms, environment: production|sandbox|xcode|mock|unknown, verification: store_verified|server_verified|unverified, ownership: purchased|family_shared, revoked_utc_ms?, revocation?, revoked_percent_milli?}}`. The driver includes `request` only when the journal entry was produced for a request of the current session; admission also drops a `request` that names no record of the matching kind in the current session.
- Session-independent and idempotent: `purchases.finished{transaction_id, status: ok|unknown_transaction}`, `purchases.revoked{transaction_id, revoked_utc_ms, revocation?, revoked_percent_milli?}` and `journal.floor{instance, seq}` (the driver will inject no journal entry at or below `seq` into this world: a world with no mark starts at the journal head, and a floored gap holds no retained entry, J9).
- `revocation: refund|prorated|family_sharing` and `revoked_percent_milli: 0..=100000` (the refunded share in thousandths of a percent; refunding 1 of 3 consumables gives about 33,333) appear only when the store reports them (StoreKit from iOS 26.4). Absent means a full revocation.
- Result: `request.result{request, outcome}`, session-fenced.

### Receipts

The receipts ring holds the newest 32 `{boundary, kind, code, detail <= 128 B}`. Codes form a closed set: `oversize`, `malformed`, `stale_session`, `orphan`, `illegal_outcome`, `duplicate`, `deferred_order`, `deferred_capacity`, `unknown_placement`, `unknown_product`, `already_granted`, `unverified`, `floor_raised`, `late_reward`, `owner_left_scene`, `config_invalid`, `request_reference_dropped` and `instance_evicted`.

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
  entitlements: Entitlements,    // <= 64 {state, provisional_serial?, as_of_utc_ms, original_transaction_id, expires_utc_ms?}
  inbox: Inbox,                  // serial + <= 64 items: Grant | EntitlementChanged | TransactionRevoked
  ledger: Ledger,                // admission_serial: u64 (persisted, monotonic; +1 per admitted granting message);
                                 //   hwm: BTreeMap<Instance, {seq, last_serial}> (<= 8, LRU by last_serial);
                                 //   transactions <= 256 {id, product?, kind?, quantity, granted_serial,
                                 //     state: Granted|Finished|Revoked|Withheld|Unknown};
                                 //   finish_queue <= 64
  receipts: Receipts,            // ring of 32 {boundary, kind, code, detail <= 128}
}
```

The per-tick validator checks counts, orderings, serial rules, string lengths and manifest key membership. It never serializes; size bounds follow from field bounds. Budget: **median ≤ 25 µs per tick at full capacity** on a desktop release build (I13), because the validator runs on every Full step, which includes every platform step ([validation policy](validation-policy.md)), and phone cost is still unmeasured ([device lab](device-lab.md)).

The durable section (version 1, at most 256 KiB; the computed worst case for the bounds below is about 190 KiB) contains the ledger (with `admission_serial` and the instance marks), entitlements, inbox, consent, both remote-config snapshots, `clock{last_seen, trusted_high_water_utc_ms}` (wall-clock values only), notification authorization and the session count. It contains **no tick or boundary values**: ordering uses `admission_serial`, which survives reconstruction. Requests, owners, effects, desired state, catalog, availability, the clock sample and the session are transient: `seed()` rebuilds them at boundary 0, and a reconstructed runtime starts a new session in which earlier pending requests are interrupted. Tests: `crates/engine_platform/tests/durable.rs::reconstruct_at_tick_1e6_then_admit_once_more` (capture at tick 10^6, `prepare_progress`, seed, fresh startup validates, one more admission succeeds), `::section_has_no_tick_values` and `::worst_case_section_fits_256_kib`.

## Admission at one platform boundary

1. Increment `boundary`. Drop request records whose owner (in `engine.platform_owners@1`) has expired; late results for them become `orphan` receipts. Resolve `owned` records with no owner entry `abandoned` (`owner_left_scene`, after world travel).
2. For each platform message in lane order:
   - Decode the envelope. Size or shape failure yields an `oversize` or `malformed` receipt and the message is skipped.
   - `host.session` marks every pending request from another session `interrupted`, installs the session, clears `ready`, increments the session count, activates staged config if activation is `NextSession`, and upserts the instance mark `hwm[instance]` (seq 0 when new, `last_serial` set to the current `admission_serial`), so every later save of this timeline carries a mark for this install.
   - Session-bound kinds from a non-current session yield `stale_session`. Facts replace their snapshot. `clock.sample` updates the sample; after a session start or `lifecycle.resumed` it also computes `last_away` from the durable `last_seen` stamp. A remote-config value that fails its key's type yields `config_invalid` and keeps that key's default. `request.result` resolves a pending record if the outcome is legal for its kind, otherwise `orphan` (no such pending record) or `illegal_outcome`.
   - Granting and idempotent kinds follow the [ledger path](#simulation-ledger-path).
3. Requests issued at an earlier boundary that are still pending resolve to `unsupported{no_host}` with no session, or `unsupported{<capability reason>}` when the session reports the service unavailable. Headless runs therefore stay deterministic and never hang.

`last_seen` is the clock sample extrapolated by `(tick − at_tick) · 1000 / 60` (integer division), computed lazily and materialized at durable capture, so no per-tick write is needed.

## Game-facing API

`engine_platform::api` takes `&EngineWorld` / `&mut EngineWorld`:

```rust
request(world, PlatformRequest, owner: Option<&EntityLifetime>) -> Result<RequestId, PlatformError>;
request_state(world, RequestId) -> Option<&RequestRecord>;  take_result(world, RequestId) -> Option<Outcome>;
abandon(world, RequestId) -> bool;                    // local terminal `abandoned`; grants are still honored
take_inbox(world) -> Vec<InboxItem>;                  // grants and entitlement changes in serial order
emit(world, Effect) -> Result<u64, PlatformError>;    // haptics, schema-checked analytics, open_url
set_notification_plan(world, Plan) -> Result<(), PlatformError>; set_user_properties(..); set_ad_preload(..);
set_ads_request_configuration(..);                    // equal value => no revision bump
facts(world) -> &Facts;  session_ready(world) -> bool;  capabilities(world, Service) -> Capability;
now(world) -> Option<WallNow>;  stamp(world) -> Option<WallStamp>;
elapsed_since(world, &WallStamp) -> Option<Elapsed{ms, basis: Monotonic|Wall, backwards_ms, trust}>;
local_day(utc_ms, offset_min) -> i64;                 // (utc_ms + offset_min·60_000).div_euclid(86_400_000)
config(world) -> ConfigView;  activate_staged_config(world) -> bool;
experiment(world, key) -> &str;  entitled(world, product) -> bool /* active|grace */;  product(world, key) -> Option<&CatalogProduct>;
```

`PlatformError` is a closed set: `UnknownKey`, `InvalidParameters`, `Concurrency` (the kind's concurrency is used), `TableFull` (32 records), `InboxFull` (`ads.show` and `purchases.buy` are refused while fewer than 2 inbox slots are free), `EffectBudget`, `SchemaViolation` and `InvalidPlan`.

Version 1 serves trusted legacy systems; a typed checked-access capability is not part of version 1 and can be added later without a wire change. Systems that request or read results while the game is paused use `ProcessMode::Always`; the platform boundary itself always runs.

Games keep their own domain bookkeeping (which placement a request was for, per-day caps, offer cooldowns). They must treat a pending request as lost when a new `host.session` arrives: the engine reports it `interrupted`, and a pending `ads.show` from a previous process never resolves `closed`. A reward that the previous process already journaled still arrives in the inbox (with no `request` reference) and must be honored. Purchases do not need that bookkeeping, because transactions arrive unsolicited in the inbox. Games must apply a non-consumable or subscription grant idempotently (as an entitlement), because a re-purchase or a family-sharing change can deliver the same product under a new transaction id.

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
4. `T.id` in the ledger as `Granted`, `Finished` or `Revoked` → `already_granted`; re-queue a finish if its state is `Granted`; `hwm = s`. An entry in state `Withheld` or `Unknown` is re-evaluated by the steps below and updated in place, so a later build that declares the product or no longer requires verification grants it.
5. Null or undeclared product → `unknown_product`; record `Unknown`; `hwm = s`; never finish, so a future build can still grant it.
6. `revoked_utc_ms` present → record `Revoked`, queue a finish, `hwm = s`.
7. Unverified while the manifest requires verification → `unverified`, record `Withheld`, never finish, `hwm = s`.
8. Otherwise record `Granted`, push the id to `finish_queue`, push `Grant::Purchase{product, kind, quantity, transaction_id, request}`, upsert a **provisional** entitlement for non-consumables and subscriptions (recording its `granted_serial`, pushing `EntitlementChanged` on effective change), and set `hwm[I] = s`.

Every admitted granting message increments `admission_serial`, which also orders the LRU of instance marks; evicting a mark records `instance_evicted`, and the current session's instance is never evicted because it holds the newest serial. `journal.floor{instance, seq}` raises `hwm[I]` to `seq` when lower (receipt `floor_raised`) and is otherwise a no-op. `purchases.finished` marks the entry `Finished` and pops it from the finish queue; `purchases.revoked` marks it `Revoked` and pushes `TransactionRevoked{transaction_id, revocation?, revoked_percent_milli?}`, so a game can claw back only the refunded share. All three are idempotent. A `complete` entitlement snapshot replaces the table, keeping a provisional item only if its `granted_serial` is above the snapshot's `basis_serial` (the query predates the grant); a partial snapshot upserts. A full ledger evicts its oldest `Finished` entry or defers.

### Host journal rules (shared driver)

- **J1 Journal before injection.** Each granting provider event (an ad reward, a store transaction that J11 admits) receives `seq = next_seq++` for this install's `instance` and is stored `pending` in the journal. The driver journals at most one `ads.reward` per dispatched `ads.show` id (each show presents one loaded ad object, and the shell tags that object's callbacks with the show id): a later reward callback for the same id, as from a mediation adapter that forwards it twice, or one naming no `ads.show` this process dispatched, is dropped with a host log line and never journaled. It is injectable only after a journal version containing it is persisted. Writes are two-phase: `take_journal_write() → (version, bytes)`, the host writes atomically (native: temp file, fsync, rename and directory fsync beside the save store; web: an IndexedDB transaction with `durability: "strict"` that completed), then `journal_persisted(version)`. The journal holds `instance`, `next_seq`, the entries, the per-slot committed marks and the live-ops values (J12). A missing or unreadable journal starts a new instance (a fresh UUID); the previous instance's marks stay in saves and age out by LRU.
- **J2 Injection.** At `attach` and in every `before_step`, persisted entries of this instance with `seq` above both `world.hwm[I]` and any floor the driver has queued (pending, committed or finished) are appended in seq order, within the per-step budget and the world's free inbox slots, until the world's mark passes them. A gap in the retained seqs is floored first (J9).
- **J3 Commit.** When a save job's atomic replaces of [durable progress saves](#commit-barrier) have completed, the host calls `committed(writes)` once for that job, listing each progress slot the job wrote with the view of the bytes now in that slot: `durable_view(world_at_capture)` (instance marks, finish queue, ledger ids and states) from the same capture for a slot written from a fresh capture, and, for a slot that received a copy of earlier bytes (such as a rotating `previous`), the view of those earlier bytes, kept from their own capture or decoded with `durable_view_of_progress`. It never reports the current capture's view for copied bytes. The host makes the call once none of the job's progress writes is still pending (each completed or failed; a failed write is left out), and before any other `committed`, `restorable_slots` or `slot_retired` call. Exact-checkpoint writes never call it, because an app update makes the exact slot incompatible and every restore path can fall back to progress. Entries at or below each listed view's mark become `committed`, and every transaction in each listed view's finish queue becomes finishable (J4). A later view never withdraws that.
- **J4 Finish.** The driver calls `finish` for each id that a reported view listed in its finish queue (J3, J5), that the journal does not already mark finished and that has no finish in flight, at most 8 in flight, retrying a failed or unanswered finish no sooner than 60 s later and again in every later session. The port `finish` carries the store id and `consume: true` for consumables (Play consumes them; iOS finishes every kind). A successful finish marks the entry `finished` and injects `purchases.finished`; `unknown_transaction` (the store already finished it) is treated as success. On Play, a finish that returns `ITEM_NOT_OWNED` is reported `unknown_transaction` only when a fresh `queryPurchasesAsync` no longer lists the token (a stale Play cache also produces that code); otherwise it is a failed finish and is retried. The one exception to finishing each id once: whenever `queryPurchasesAsync` returns a `PURCHASED` purchase that is unacknowledged, or a consumable that is still unconsumed, whose id the journal or the world's ledger already marks finished, the driver issues its finish again, at most once per id per session. `purchases.finished` is re-sent at every `attach` and step until the world's ledger shows the id `Finished` or no longer holds it.
- **J5 Compaction.** The journal keeps one mark per **retained restorable progress slot** (at most 4): this instance's mark in the view most recently applied for that slot through `committed` or `restorable_slots`, or 0 when that view has none. A committed ad reward is compacted only once its seq is at or below every retained slot's mark **and** at or below the mark of the running world, as the driver last read it at `attach`, `pump`, `before_step`, `after_step` or `suspend` (a world with no mark for this instance sets no bound, because J9 gives it the head floor). The driver compacts only after both `restorable_slots` and `attach` have run in this process, and then at `attach` (before J9's comparison), `restorable_slots`, `committed` and `slot_retired`. Hosts keep the slot marks from ever exceeding what the slots hold, and keep every slot a restore could read retained:
  - **(a) At launch.** After `PlatformHost::new` and before the first `committed` or `slot_retired` of the process, before or after `attach`, the host calls `restorable_slots` with every progress slot on the device whose envelope parses and yields a view through `durable_view_of_progress`, whether or not this build's restore path prepares it: current, previous and ring entries. It never lists the exact slot, or superseded, foreign, quarantined, exported or backup copies. Each slot carries the view decoded from its own bytes. The host reads the set while no progress write is queued, running or unreported, and reports it before any later job's `committed`. It may call again (a restart or a new game in the same process) under the same condition; the latest set replaces the earlier one. The call covers a write that landed but whose `committed` the process never reported (killed in between), a journal write lost after a report, and a slot whose content a rollback replaced.
  - **(b) While running.** J3 reports each job's completed writes in one call, before any other call that can compact.
  - **(c) Exact checkpoints.** A host writes an exact checkpoint only in a job that, earlier in the same job and from the same capture, completed a progress write; a job whose progress write failed writes no exact checkpoint. The progress slot from that capture (or its rotated copy) then holds the exact slot's mark until a later job rewrites both.
  - **(d) Retirement.** `slot_retired(slot)` is called only after that slot's deletion, quarantine or move has completed. A slot removed before the launch call needs no `slot_retired`: it is absent from the set.

  `restorable_slots` replaces the retained set: a slot it does not list is retired, and every listed view gets J3's committed and finishable effects. `committed` and `restorable_slots` validate every slot id (0 to 3, no duplicates) before applying anything, apply the views in ascending order of this instance's mark, and compact once, after every view is applied.

  Committed and finished transactions are retained (at most 256, oldest finished first out) for redelivery after a rollback. `Withheld` and `Unknown` transactions are compacted like rewards, because the store redelivers them.
- **J6 Backlog.** The journal's soft bound is 512 entries or 512 KiB. At or above it, the driver resolves new `ads.show` and `purchases.buy` as `failed{backlog}` without dispatching. Its hard bound is 640 entries or 640 KiB: a store callback beyond it is dropped unjournaled (the store redelivers unfinished transactions at the next launch) and logged host-side; an ad reward is always journaled, which the soft bound and the one-pending `ads.show` rule keep within the hard bound.
- **J7 Reward hold.** For rewarded ads the driver holds the terminal `closed` for up to 2,000 ms of host monotonic time after dismissal if no reward has arrived, because mediation adapters can reward after dismissal. It never delivers `closed{rewarded: true}` in a step before the one that carries the matching `ads.reward`; when both are ready they travel in one step, the grant first. A reward after the terminal result is still granted with receipt `late_reward`. A dismissal the driver synthesizes ([missing dismiss](#driver-timing)) starts the hold like a real one.
- **J8 Faulted steps.** Requests and effects from a step that faulted are never dispatched, and `after_step` dispatches only after a fully validated boundary (see the release validation policy in [device lab](device-lab.md#decision-rules)). A fully validated boundary is a step that ran complete-world validation. Under `ValidationPolicy::Periodic`, steps that append requests or effects or change desired state (the `engine.platform@1` validation watermark) and steps carrying host-channel messages always run it, so the driver rule needs no change; entries created at a Full step may be dispatched after any later `Ok` step ([validation policy](validation-policy.md)).
- **J9 Floors.** Before any other granting message, `attach` compares the world's mark for this instance, read before the session message is admitted, with the journal. A world with **no mark** for this instance (a new game, or a recovery restart from no save) receives `journal.floor{instance, next_seq − 1}`, so it starts at the journal head and nothing from an unsaved or foreign timeline is granted into it; unfinished store transactions still reach it through J11 redelivery. A world whose mark is below `L − 1`, where `L` is the lowest seq the journal still retains, receives `journal.floor{instance, L − 1}`, so the gap left by compaction is explicit and recorded instead of stalling admission. The same rule applies inside a session. In `before_step`, when the lowest injectable entry's seq `s` is above `m + 1`, where `m` is the higher of the world's mark and any floor the driver has queued, the driver sends `journal.floor{instance, s − 1}` immediately ahead of that entry. It does so only while no journal entry has yet been offered in that step's lane. A gap above an entry offered earlier in the same step waits for a later step, because that entry can still defer (`deferred_capacity`) and a floor would pass over it. Persisted entries form a seq prefix of the retained ones, so a seq skipped this way is one the journal no longer retains: an older entry a J11 redelivery superseded, or a finished transaction evicted by J5's 256-transaction cap. A world restored below such an eviction therefore never receives that transaction. This is the J5 retention limit, and the floor makes it explicit instead of stalling admission.
- **J10 Delivery confirmation.** A non-granting message (facts, `request.result`, idempotent kinds) counts as delivered only once `PlatformState.boundary` has advanced past the step that carried it; otherwise the driver re-queues it. A step can return `Err` before admission, and world runtimes do not step while a world transition is in progress (`crates/engine_web/src/lib.rs`, World runtime), so messages are held during transition freezes and re-sent after them.
- **J11 Store dedupe.** A store callback for store id X creates a journal entry only when the journal holds no entry for X above the world's mark and the world's ledger holds X in no state other than `Withheld` or `Unknown`, and at most once per id per session. Otherwise it updates the existing entry's host-only fields (the finish token, a revocation) and is not re-injected. A revocation for an id the ledger holds as `Granted` or `Finished` injects `purchases.revoked` instead of a granting message.
- **J12 Live-ops values.** After each successful remote-config fetch the driver stores the values of `engine_min_build`, `engine_recommended_build` and `engine_service_<service>_enabled` in the journal (one more two-phase write). `PlatformHost::new` parses them first, so the host learns which services are disabled before it starts any SDK.

### Commit barrier

A **durable progress save** is a version-2 progress envelope written to a restorable progress slot by an atomic replace whose completion the storage reported: on native hosts the temp file is fsynced, renamed over the slot and the directory fsynced; on the web the IndexedDB transaction completed with `durability: "strict"`; in the mock, `DeviceLife` records the commit event. Its world is captured at a step boundary at or after the boundary that admitted the grant, and its `durable_view` comes from that same capture. Exact checkpoints, cloud uploads, backups the restore path cannot select, in-memory snapshots and failed or partial writes never count. Such saves are reported through `PlatformHost::committed`, one call per save job, when their writes complete (J3). `restorable_slots` reports every such save still on the device before anything can compact (J5), so the journal knows about a save even if the process never reported its completion. Only ids in a reported view's `finish_queue` are ever finished (I6). A runtime that faulted is quarantined and never saved, so a grant it took is redelivered at the next launch.

### Crash and replay windows

Each row is a named test, written twice: in `crates/engine_platform/tests/crash_windows.rs` with hand-built lanes, and in `crates/engine_platform_host/tests/crash_windows.rs` with `DeviceLife` around the real driver. cw18 and cw19 are host-only (the simulation sees no difference), so each is written once, in `crates/engine_platform_host/tests/crash_windows.rs`.

| Window | Outcome | Test |
| --- | --- | --- |
| Ad reward callback, crash before the journal persists | Reward lost; SDKs never redeliver. A milliseconds-wide window, documented as a limit. | `cw01_reward_lost_before_journal_persist` |
| Journal persisted, crash before injection | `attach` re-injects; granted once. | `cw02_journaled_reward_reinjected_at_attach` |
| Granted in simulation, crash before a durable save | The last save has a lower mark; re-injected; granted once. | `cw03_granted_unsaved_reinjected_once` |
| Saved, crash before the journal marks committed | The restored world's mark already covers the entry, so J2 does not re-inject it; a re-injection anyway is `duplicate`. Nothing is granted twice. The next launch reports the slot through `restorable_slots` (J5), so later saves cannot compact past its mark. | `cw04_saved_before_commit_not_regranted` |
| Store callback, crash before the journal | The store redelivers the unfinished transaction under a new seq; id not in the ledger; granted once. | `cw05_store_callback_before_journal_redelivered` |
| Granted and saved, crash before finish | Redelivered; `already_granted`; finish re-queued and done. | `cw06_saved_before_finish_already_granted` |
| Finished at the store, crash before `finished` is injected | The journal says finished; injected at `attach`. | `cw07_finished_injected_at_attach` |
| Player loads an older save after a consumable finished | Retained journal entry above the old mark is re-granted (it was paid for). Non-consumables return through entitlements. | `cw08_older_save_regrants_retained_consumable` |
| Exact checkpoint restored with pending requests | New session; requests `interrupted`; grants unaffected. | `cw09_exact_restore_interrupts_requests` |
| Replay, scenario or tape | Same events and grants; no provider or store side effects. | `cw10_replay_has_no_side_effects` |
| App update makes the exact slot incompatible; restore takes the progress slot (or the previous one) | Commits happen only on progress writes and ad rewards compact only below every retained slot's mark, including a slot whose write was never reported (J5), so anything the restored slot lacks re-injects; granted once. | `cw11_update_falls_back_to_progress_slot` |
| Cloud save adopted on another device (providers deferred; mock only) | Only this device's entries above the adopted mark re-inject; a gap gets `journal.floor` (J9), and a save with no mark for this install is treated as a new world (J9); redelivered transactions dedupe by id. | `cw12_cloud_adopt_gap_floor` |
| App data cleared or reinstalled | Journal and saves gone; restore and entitlements recover non-consumables; consumables are lost without a server. Documented limit. | `cw13_reinstall_restores_non_consumables` |
| Step faults after the game took a grant | Runtime quarantined and never saved; redelivered at next launch. | `cw14_fault_after_take_redelivered` |
| No save exists (a new game or a recovery restart) | J9 floor at the journal head; journaled rewards are not carried into the new game; unfinished store transactions are redelivered and granted once. | `cw15_fresh_world_starts_at_journal_head` |
| Purchase of a product this build does not declare, then an update that declares it | `Unknown` first, never finished; the redelivery in the updated build grants it once. | `cw16_unknown_product_granted_after_update` |
| Reward journaled by a process that died before `closed` | The new session interrupts the old request; the reward is granted once with no `request` reference. | `cw17_previous_process_reward_granted_without_request` |
| Progress and exact written in one job, crash before `committed`; the launch takes the exact slot; a later update falls back to that progress slot | The launch's `restorable_slots` reports the slot from its own envelope (J5), so no compaction passes its mark; the fallback re-injects everything above it; granted once. | `cw18_unreported_slot_behind_exact_keeps_grants` |
| World restored below `auto`; a save job captured before re-injection rotates `auto` into `previous`; re-injection runs before the poll | The job is reported in one `committed` call with `previous` at the copied bytes' mark and `auto` at the capture's, and compaction never passes the running world's mark, so `auto`, the exact slot and the running world keep every reward above their marks; granted once. | `cw19_rotated_copy_above_the_world_keeps_grants` |

## Wall clock, lifecycle and time away

```rust
pub struct WallStamp { utc_ms: u64, monotonic_ms: u64, boot: Option<Uuid>, trust: Trust }
```

`elapsed_since(s)` uses the monotonic delta when both stamps share a boot id (tamper-resistant within a boot). Otherwise it uses `max(0, cur.utc − s.utc)` and reports `backwards_ms` when the delta is negative or when the current time is more than 10 minutes (600,000 ms) below the trusted high-water mark. Only `trust: network` samples raise the high-water mark. Games apply their own caps.

Hosts send a sample at session start and resume, at least every 60 s while stepping, and after any discontinuity (iOS `significantTimeChangeNotification`, Android `ACTION_TIME_CHANGED` and `ACTION_TIMEZONE_CHANGED`, a web `visibilitychange` back to visible). Monotonic sources: iOS `mach_continuous_time` with the kernel boot time; Android `CLOCK_BOOTTIME` with the boot id; web `performance.timeOrigin + performance.now()` with a fresh `boot` UUID per page load. `utc_ms` is the platform wall clock (`Date.now()` on the web), which can jump. Clock, lifecycle and environment facts come from the host core (MobileCore, the desktop player, the web host), never from SDK modules.

Analytics and remote-config SDKs fetch internally and expose no response headers, so no SDK request can supply network time. A host produces `trust: network` samples only when bindings set `time_url`: an HTTPS `HEAD` to that URL (for example the game's own domain) at session start and resume, gated by the network capability and listed in the module disclosures, reading the `Date` header. `time_url` is absent by default, so version 1 ships trusting only device clocks plus `last_seen`, and the trusted high-water mark never rises.

There is **no suspension tick**: hosts freeze without stepping, and simulation code cannot run at suspend. Notifications are therefore declarative: a game keeps `notifications.plan` continuously current while active (recomputing on relevant state changes and at most every 60 s, with fire times from `now(world)`), and the host reconciles whatever plan exists at each exit from ACTIVE. An equal plan does not bump the revision. `last_seen` extrapolation makes away-time accurate to about a frame. Clock tampering across reboots is limited, not prevented.

## Per-service semantics

- **Consent and ATT.** At every attach the host runs Google UMP's consent-information update, which shows no UI. Google requires it at every launch: until it has run in the current process, `canRequestAds` stays false and the consent status stays unknown, so ads could not start and the privacy-options form could not open. With `gather_on_launch` the host then shows the consent form if one is required and reports `consent.status` before `host.ready`; without it, the form shows only for `consent.gather`. ATT is requested through `tracking.authorize`, so the game chooses the moment; the host dispatches it only in ACTIVE and after this attach's consent-information update has completed or failed. The exception is UMP's IDFA explainer message: if it is published in AdMob, UMP's consent form shows it and then the ATT alert, which moves the ATT prompt into `consent.gather` (or the launch gather). The host therefore re-reads the ATT status after every UMP form, and the release checklist records which path a build uses. A game may issue `tracking.authorize` again later; unless iOS allows a new prompt (in the EU, a year after an answer), it returns the stored status. The driver derives every facet ([consent mapping](#consent-mapping-and-firebase-consent-mode)); the host enforces ad and personalization flags and gates analytics, and the simulation sees the same facts so games avoid emitting. The active `ads_policy` is applied to every ad request and to UMP's under-age flag; `child` or `teen` age treatment skips ATT (`tracking.authorize` resolves `unsupported{policy}`). When `privacy_options_required` is true, games must offer an always-reachable entry that issues `consent.privacy_options`. The browser host has no UMP: it serves `consent.gather` and `consent.privacy_options` itself with a first-party consent sheet showing `consent.sheet_text`, stores the answer in IndexedDB beside the journal, and reports it as `consent.info` with the regime from `consent.sheet_regime`, so the driver's [mapping](#consent-mapping-and-firebase-consent-mode) is unchanged.
- **Notifications.** At most 16 planned entries (iOS allows 64 pending). Android uses inexact scheduling only: never exact alarms or battery-optimization exemptions. Hosts suppress foreground presentation and map keys to OS identifiers `engine.<app_id>.<key>`. The provider reports the OS authorization as the port kind `notifications.status{authorization}` and a tapped notification as `notifications.opened{key, plan_revision?}` ([the port](#the-port)); the driver turns them into the facts of the same names. On Android 12 (API 31) and later an entry may be delivered up to about an hour late, and later still in a restricted standby bucket. On Android 8 to 11 it is delivered within 30 minutes while the phone is in use, and a phone in Doze holds it until it wakes. An entry that is due while the game is in front is dropped. `not_determined` on Android 12 and older lasts until the first `notifications.authorize`.
- **Analytics.** Events are schema-checked at `emit`; parameters allow no free text beyond declared `Text` of at most 64 characters; big values are sent as `log10` numbers. Impression-level ad revenue reaches the simulation as the `ads.revenue` fact. The Firebase provider never logs `ad_impression` or any other revenue event for AdMob-served impressions, because Analytics logs a linked AdMob app's impressions itself and a second log would count each one twice; the release checklist records that AdMob is linked to Firebase. When GameAnalytics is the selected provider, the driver forwards each paid event to it. With `analytics.consent_mode = advanced` (Firebase only) every event reaches the SDK, which applies consent mode; with `basic`, or a provider without consent mode (GameAnalytics, `first_party`), the driver forwards events only while the `analytics` facet is `allowed`.
- **Remote config.** Snapshots are validated per key; invalid keys fall back to defaults with a `config_invalid` receipt. Snapshots stage; `Explicit` activation (default) lets the game activate at a safe moment. Active and staged snapshots are durable so balance stays stable offline. Experiment `K` reads its variant from the engine-reserved remote-config key `engine_exp_<K>`; an absent or undeclared variant yields the experiment's default.
- **Haptics.** Hosts rate-limit to 20 Hz and honor the OS setting; a game's own toggle is game state.
- **Share.** `share.image` captures the requested camera or UI root at the request boundary from presentation state, encodes a PNG off the frame path, and opens the system share sheet with the optional text and URL. The request's parameters stay as listed; hosts add `image_path`, the path of that PNG, to the outbound `share.image` params, and the share module deletes the file when the sheet closes ([mobile hosts](mobile-hosts.md#service-bridge) B9).
- **Review.** `review.request` is a hint; the OS decides whether to show a prompt.
- **Persistence.** `persistence.flush` asks the host to write exact and progress saves now and then run the commit barrier on the progress write.
- **Live-ops safety.** Engine-reserved remote-config keys `engine_min_build`, `engine_recommended_build` and `engine_service_<service>_enabled` are not part of game manifests. They persist in the journal (J12), which the host reads **before starting any SDK**: a disabled service is never initialized (the session reports it `unsupported{remote_disabled}`), and a build below `engine_min_build` produces `host.update{required: true}`. This works even when the analytics or remote-config SDK itself crashes at start.
- **Cloud.** The contract and facts are defined; providers are deferred. Downloads are reviewed and adoption is explicit ([requests](#requests-simulation--host)); `summary.progress_key` is only a review hint.

## Host driver and providers

```rust
pub trait PlatformProvider {
  fn capabilities(&self) -> Capabilities;
  fn begin_session(&mut self, s: &port::BeginSession); // initial facts are then reported through poll
  fn dispatch(&mut self, r: &port::OutboundRequest);   // non-blocking; store/ad ids already mapped
  fn reconcile(&mut self, d: &port::Desired);  fn effect(&mut self, e: &port::Effect);
  fn refresh(&mut self, r: &port::Refresh);            // store, consent and config queries the driver schedules
  fn finish(&mut self, f: &port::Finish);              // only from the commit barrier (J4)
  fn poll(&mut self, sink: &mut Vec<port::ProviderEvent>);
}
impl PlatformHost {
  fn new(cfg: HostConfig /* Live|Replay|Mock, budget <= 8 msgs/step, bindings */, journal: Option<Vec<u8>>,
         provider: Box<dyn PlatformProvider>) -> Result<Self>;           // parses live-ops values first (J12)
  fn live_ops(&self) -> &LiveOps;                                          // disabled services, min build
  fn attach(&mut self, w: &EngineWorld, launch: LaunchInfo) -> Result<()>; // session, cursor baseline, facts, J9, J2
  fn host_fact(&mut self, f: HostFact);                                    // clock, lifecycle, environment from the host core
  fn before_step(&mut self, w: &EngineWorld, input: &mut InputState, host_ms: u64) -> Result<()>; // poll, J1, J9 gap floor, J2 append (D9)
  fn after_step(&mut self, w: &EngineWorld, host_ms: u64) -> Result<()>;  // dispatch new requests/effects/desired once; nothing on fault
  fn suspend(&mut self, w: &EngineWorld) -> Result<()>;                   // force reconcile
  fn committed(&mut self, writes: &[(u8, &DurableView)]) -> Result<()>;        // J3: one job's completed progress writes; slots 0..=3
  fn restorable_slots(&mut self, slots: &[(u8, &DurableView)]) -> Result<()>; // J5: the complete set, before the first committed/slot_retired
  fn slot_retired(&mut self, slot: u8);                                        // J5: after the slot is gone
  fn take_journal_write(&mut self) -> Option<JournalWrite>;  fn journal_persisted(&mut self, version: u64);
  fn request_log(&self) -> &[LoggedRequest];                               // newest 256 dispatches, for lab reports
}
```

`engine_platform_host::durable_view_of_progress(&ProgressSave) -> Option<DurableView>` validates and decodes a save's own `engine.platform@1` section into the view that `durable_view` gives a world restored from it. Hosts use it for `restorable_slots` and for a copied slot in `committed`; `None` means the slot is not listed.

`host_ms` is the host's monotonic clock in milliseconds; in mock and replay modes it is derived from the tick. Replay mode never dispatches. If the world is paused and the host is not otherwise stepping, the driver issues at most one neutral step per host frame carrying the queued platform messages, only while ACTIVE.

`before_step` appends after the actions and kernel messages and before any UI adapter (D9), at most 8 messages and 16 KiB of payload, measured with the same serialization as `InputState::validate`, and defers the rest to the next step. It must never cause `InputState::validate` to fail: on mobile a failed step ends the run (I11).

`request_log` records, for every dispatched ad request, its kind, placement, resolved unit id and whether that id is a published test unit, so a lab report can prove zero live-unit requests ([device lab](device-lab.md)). Release builds keep the log in memory only.

### Attach order

`attach` queues, in this order and across as many steps as the budget needs: `host.session`; any `journal.floor` (J9); pending `purchases.finished` re-sends (J4); the initial facts (`clock.sample`, `host.environment`, `notifications.status`, cached `remote_config.snapshot`, `purchases.entitlements` and `purchases.catalog` when the provider has them, `host.update` when the live-ops values require it, and `consent.status` from this attach's UMP consent-information update, or with `gather_on_launch` from the launch gather that follows it); `host.ready`; then granting re-injections (J2). An update or gather that has not finished 10 s after attach reports UMP's cached status (the previous session's) as the initial `consent.status`, and its later result arrives as an ordinary update.

### Driver timing

All of these run on `host_ms` and become recorded messages, so replay stays exact:

- **Watchdog.** A dispatched request with no provider event for 120 s of ACTIVE time (INACTIVE and OBSCURED time do not count) resolves `failed{timeout}`. Because OBSCURED time does not count, an ad whose dismiss callback is lost (an SDK or adapter bug) would otherwise hold the host in OBSCURED for good; the next rule bounds that.
- **Missing dismiss.** Once the engine is in the foreground again with no ad on screen, the ads module sends `ads.surface_cleared{id}` ([AdMob rows](#sdk-bridge)), and the host leaves OBSCURED on that event or on `ads.dismissed{id}`, whichever comes first. If `ads.dismissed{id}` has not arrived 5,000 ms after `ads.surface_cleared{id}`, the driver synthesizes it, logs a host-side line and applies J7, so `closed{rewarded: true}` still follows only a journaled reward. A real dismissal that arrives later is dropped.
- **Reward hold.** 2,000 ms after dismissal (J7).
- **Finish retry.** No sooner than 60 s after a failed or unanswered finish; at most 8 in flight (J4).
- **Store and consent refreshes.** At attach and at each resume after at least 60 s in BACKGROUND: entitlements, unfinished transactions and the catalog. On Android the unfinished and entitlements refresh (`queryPurchasesAsync`) also runs at every return to ACTIVE from BACKGROUND or INACTIVE, whatever the time away, as Play advises for `onResume`: a purchase can complete while the player is in a bank or payment app, and since Billing 8.3 a player who leaves for an external payment app and does not return gets `USER_CANCELED`. The catalog keeps the 60 s threshold. UMP's consent-information update runs at every attach and on every `consent.gather`; its stored values and the ATT status are re-read at each resume.
- **Ad loading.** For each format in `ads.preload`, one loaded ad per distinct unit id of that format; after a load failure retry after 10, 30, 60 and 120 s, then every 300 s; discard and reload an ad 55 minutes after it loaded (rewarded ads expire after an hour).

### The port

Provider code outside Rust speaks `engine.platform.port@1`: UTF-8 JSON messages of at most 64 KiB, parsed with duplicate-key rejection.

- Outbound: `{"port":1,"type":T, …}` with store and ad-unit ids already resolved from bindings. `T` is `begin_session{session, instance, platform, channel, launch, services{<service>: {enabled, config}}}` (each module's bindings subset for this channel), `request{id, kind, params}`, `reconcile{revision, notifications?, user_properties?, ads_preload?, ads_request_configuration?, consent_mode?, crash_collection?{enabled, delete_unsent}}`, `effect{serial, effect}`, `refresh{id, what: catalog|entitlements|unfinished|consent_info|remote_config}` or `finish{store_transaction_id, consume}`. The `notifications` entry of `begin_session` has the config `{"channels":{"<key>":{"name":"…","importance":"low|default|high"}}}`: every manifest channel that has a display name in the bindings.
- Inbound: `{"port":1,"type":"event","kind":K,"data":D}` using store ids, where `K` is one of the kinds in the [SDK bridge](#sdk-bridge) tables, the notification kinds `notifications.status{authorization}` and `notifications.opened{key, plan_revision?}` (mirroring the facts of the same names), or the generic `capabilities{services}` and `result{id, outcome}`. An opened notification that arrives before `host.session` was delivered is delivered in the same step, directly after it.

Raw host `store_transaction_id` values are bounded to 4,096 UTF-8 bytes.
Validate that host bound before D10 hashing; only the resulting simulation ID
uses the 128-byte identity bound. Store product IDs remain limited to 128 bytes.
The raw token stays in the host journal/finish port and never enters simulation.

The Rust driver maps ids to keys, assigns `instance` and `seq`, journals, validates with `port::validate` (display strings longer than their bound are truncated at a character boundary; an identity string over its bound rejects the event with a host-side log line; a `complete` entitlements snapshot without the `refresh_id` of a driver-issued refresh is downgraded to partial, so its `basis_serial` is always known) and wraps events into simulation envelopes. Native code only calls SDKs, reads the SDKs' own storage keys and forwards callbacks, on the engine thread. There is one exception: GMA Next-Gen requires `MobileAds.initialize` to run on a background thread (on the main thread it can cause an ANR), so the Android ads module calls it on a background executor (`Dispatchers.IO`) and passes its completion back to the engine thread before it emits `capabilities{ads}`. Every other SDK call stays on the engine thread. Transports:

| Host | Transport |
| --- | --- |
| iOS / Android shells | The [mobile embedding ABI](mobile-hosts.md#engine-embedding-abi): `service_request` callback outbound, `engine_host_service_event` inbound, on the engine thread |
| Native desktop | In-process Rust provider |
| Browser, Studio, WebView wrapper | `WasmPlatformHost` in `engine_web` and `web/platform-host.js` (IndexedDB journal) |
| Scenarios, bot simulators | In-process `MockProvider` |

### SDK bridge

These tables are the complete set of SDK calls and callbacks the version-1 providers use, and the port event each becomes. A callback not listed is not observed. iOS names follow the current Swift APIs and Android names the Kotlin APIs, as the bridge review confirmed against the vendors' documentation on 2026-10-26. Every SDK callback is marshalled to the engine thread before it reaches the port. Module fragments pin at least GMA iOS 13.0, GMA Next-Gen 1.6.0 (earlier Next-Gen releases could deliver `onUserEarnedReward` after `onAdDismissedFullScreenContent`, and before 1.1.1 a rewarded pod could freeze so the player could not close it), UMP iOS 3.0 and Play Billing Library 8.3.

**AdMob rewarded: Google Mobile Ads (iOS) and GMA Next-Gen (Android).** The first builds serve Google demand only ([bindings](#manifest-and-bindings)). J7's 2,000 ms hold and its `late_reward` path stay for the mediated demand that and add, because the order of reward and dismissal for mediated ads depends on the third-party network.

| SDK call or callback | Port | Simulation |
| --- | --- | --- |
| `MobileAds.shared.start` / `MobileAds.initialize(context, InitializationConfig)` (Android: on a background executor, [the port](#the-port)): once per process, only after the live-ops check, once `can_request_ads` is true, never on Test Lab (`Settings.System` `firebase.test.lab`), and only after the full request configuration is set (Android: `InitializationConfig.Builder.setRequestConfiguration`) | `capabilities{ads}` on completion; `unsupported{test_lab}` or `{consent_required}` otherwise | `host.session` capabilities |
| Request configuration: `maxAdContentRating`, `ageRestrictedTreatment` (`child`, `teen` or `unspecified`, from `age_treatment`) and `testDeviceIdentifiers` (the channel's `test_device_ids`); the deprecated `tagForChildDirectedTreatment` and `tagForUnderAgeOfConsent` are never set. Set in full before the SDK starts, from `begin_session` and any `reconcile.ads_request_configuration`, and set again in full on every change, because Next-Gen's `setRequestConfiguration` replaces the whole configuration rather than merging | — | `consent.status.ads_policy` |
| `RewardedAd.load(with:request:)` / `RewardedAd.load(AdRequest, AdLoadCallback)` success | `ads.loaded{format, unit_id}` | `ads.availability{ready: true}` |
| Load failure (`LoadAdError`) | `ads.load_failed{format, unit_id, code}`. iOS `GADErrorCode`: `noFill` → `no_fill`; `networkError`, `timeout` → `network`; `invalidRequest`, `invalidArgument`, `applicationIdentifierMissing` → `invalid_request`; every other code (`serverError`, `mediationDataError`, `mediationAdapterError`, `mediationInvalidAdSize`, `internalError`, `adAlreadyUsed`, `receivedInvalidAdString`, unknown codes) → `internal`. Next-Gen `LoadAdError.ErrorCode`: `NO_FILL` → `no_fill`; `NETWORK_ERROR`, `TIMEOUT` → `network`; `INVALID_REQUEST`, `APP_ID_MISSING` → `invalid_request`; every other code (`CANCELLED`, `INTERNAL_ERROR`, `NOT_FOUND`, `INVALID_AD_RESPONSE`, `REQUEST_ID_MISMATCH`, `AD_RESPONSE_ALREADY_USED`, unknown codes) → `internal` | `ads.availability{ready: false}` |
| Loaded ad older than 55 minutes | `ads.expired{format, unit_id}` | `ads.availability{ready: false}` |
| `ads.show` with `can_request_ads` false, or with no loaded ad | `result{id, failed{consent_required}}`; with no loaded ad, the last load failure's code if the latest load failed, otherwise `not_ready` | `request.result` |
| `present(from:userDidEarnRewardHandler:)` / `show(activity, OnUserEarnedRewardListener)` | — | — |
| `adWillPresentFullScreenContent` / `onAdShowedFullScreenContent` | `ads.presented{id}` (the host enters OBSCURED) | — |
| `ad(_:didFailToPresentFullScreenContentWithError:)` / `onAdFailedToShowFullScreenContent` | `ads.show_failed{id, code}` | `request.result failed{show_failed}` |
| `adDidRecordImpression` / `onAdImpression`; `adDidRecordClick` / `onAdClicked` | `ads.impression{id}`, `ads.clicked{id}` | none (request log only) |
| `userDidEarnRewardHandler` / `onUserEarnedReward` | `ads.reward{id, unit_id}` (the SDK's reward type and amount are ignored) | journaled `ads.reward` grant (J1: at most one per show id) |
| `adDidDismissFullScreenContent` / `onAdDismissedFullScreenContent` | `ads.dismissed{id}` (the host leaves OBSCURED); a second dismissal for the same id, or one after the driver synthesized it, is dropped | `request.result closed{rewarded}` after J7 |
| No dismiss callback yet, but the engine is in the foreground with no ad on screen. iOS: the scene is foreground-active and `rootViewController.presentedViewController == nil`, checked at `sceneDidBecomeActive` and every 1 s while OBSCURED. Android: the engine Activity is resumed and has window focus (`onResume`, `onWindowFocusChanged(true)`). Sent at most once per show, after `ads.presented` and before `ads.dismissed` | `ads.surface_cleared{id}` (the host leaves OBSCURED); 5,000 ms later without `ads.dismissed{id}`, the driver synthesizes it ([missing dismiss](#driver-timing)) | `request.result closed{rewarded}` after J7 |
| `paidEventHandler` / `onAdPaid` (`AdValue`) | `ads.paid{id?, format, unit_id, value_micros, currency, precision}`. Android uses `getValueMicros()` as is. iOS `AdValue.value` is a decimal currency amount, not micros, so `value_micros` is `value × 1,000,000` rounded half-even in `NSDecimalNumber` arithmetic, never through `Double` | `ads.revenue`, plus a forward to GameAnalytics when it is the selected provider; never a Firebase event ([analytics](#per-service-semantics)) |
| `MobileAds.shared.presentAdInspector` / `MobileAds.openAdInspector` | `dev` and `lab` builds only, through the lab driver | — |

**UMP (both OSes).**

| SDK call or callback | Port | Simulation |
| --- | --- | --- |
| `ConsentInformation.shared.requestConsentInfoUpdate(with:)` / `requestConsentInfoUpdate(activity, params, …)`, which shows no UI, with the under-age tag (`tagForUnderAgeOfConsent`) set when `age_treatment` is `child` and debug settings only on `dev`/`lab`: at every attach, whatever `gather_on_launch` says, and at the start of every `consent.gather`; 10 s timeout, after which the previous session's stored status applies | `consent.info{trigger: update, error?, …}` | `consent.status` |
| `ConsentForm.loadAndPresentIfRequired(from:)` / `UserMessagingPlatform.loadAndShowConsentFormIfRequired`, after the attach update when `gather_on_launch` is set and after the update of every `consent.gather`; completion | `consent.form_dismissed{id, error?}` then `consent.info{trigger: form}` | `request.result` of `consent.gather` |
| `ConsentForm.presentPrivacyOptionsForm(from:)` / `UserMessagingPlatform.showPrivacyOptionsForm` completion | `consent.form_dismissed{id, error?}` then `consent.info{trigger: privacy_options}` | `request.result` of `consent.privacy_options` |
| After each of the above: `canRequestAds`, `consentStatus`, `privacyOptionsRequirementStatus`, and whether a form is available (iOS `formStatus == .available`; Android `isConsentFormAvailable()`) | fields of `consent.info` | `consent.status` |
| After each of the above, from the SDK's standard storage (`UserDefaults.standard` / default `SharedPreferences`): `IABTCF_gdprApplies`, read as an integer (absent when unset) and forwarded as a number; and as strings of at most 8 KiB each, `IABTCF_PurposeConsents`, `IABTCF_PurposeLegitimateInterests`, `IABTCF_VendorConsents`, `IABTCF_VendorLegitimateInterests`, `IABGPP_GppSID` and `IABGPP_HDR_GppString` | `consent.info.tcf`, `consent.info.gpp` (raw values) | facets derived by the driver |
| `ConsentInformation.shared.reset()` | `dev` and `lab` builds only, through the lab driver; never in `internal`, `panel` or `store` | — |

**ATT (iOS 14.5 and later; every other host reports `tracking` as `unsupported{platform}`).**

| SDK call or callback | Port | Simulation |
| --- | --- | --- |
| `ATTrackingManager.trackingAuthorizationStatus` at attach, at each resume and after every UMP form completion (with UMP's IDFA explainer message published, the consent form raises the ATT alert itself) | `tracking.status{att}` | `consent.status.att` |
| `ATTrackingManager.requestTrackingAuthorization()` for `tracking.authorize`, only in ACTIVE, after this attach's UMP update, never under `child` or `teen` age treatment; a repeated request returns the stored status unless iOS allows a new prompt | `result{id, completed{att}}` and `tracking.status` | `request.result`, `consent.status` |
| The request returns `notDetermined` without a prompt (the scene was not active) | one retry at the next ACTIVE, then `completed{att: not_determined}` | — |

**StoreKit 2 (iOS 16 and later).**

| SDK call or callback | Port | Simulation |
| --- | --- | --- |
| `Transaction.updates` listener, started at launch as soon as the driver exists and before the first attach; each `VerificationResult<Transaction>` | `purchases.transaction{…}` (J11 decides journal or update) | granting `purchases.transaction` or `purchases.revoked` |
| `Transaction.unfinished` at attach | `purchases.transaction{…}` per transaction | as above |
| `Transaction.currentEntitlements` at attach, resume and restore | `purchases.entitlements{refresh_id, complete: true, items}` | `purchases.entitlements` |
| `Product.products(for:)` at attach, on `purchases.refresh_catalog` and on `Storefront.updates` | `purchases.catalog{products}` (`displayPrice`, `price` as micros, `priceFormatStyle.currencyCode`, `displayName`); missing ids are `available: false` | `purchases.catalog` |
| `AppStore.canMakePayments` false | `capabilities{purchases: payments_not_allowed}` | capability |
| `product.purchase(confirmIn:options:)` with the foreground-active `UIScene` (`purchase(options:)` before iOS 17), with `.appAccountToken(instance)` and `.quantity(n)`; dispatched only in ACTIVE | — | — |
| → `.success(.verified(t))` / `.success(.unverified(t, _))` | `purchases.transaction{request_id, …, verification: store_verified\|unverified}` and `result{purchased}`, or `already_owned` when the world's ledger already holds the id | grant and `request.result` |
| → `.pending` (Ask to Buy, SCA) | `result{pending}`; the transaction later arrives through `Transaction.updates` | `request.result` |
| → `.userCancelled` | `result{cancelled}` | `request.result` |
| → throws `Product.PurchaseError` / `StoreKitError` | `cancelled` or `failed{…}`: `StoreKitError.userCancelled` → `cancelled`; `productUnavailable` and `notAvailableInStorefront` → `product_unavailable`; `purchaseNotAllowed` → `not_allowed`; `notEntitled` (the app lacks the entitlement) → `store_unavailable`; offer errors → `ineligible`; `invalidQuantity` and `unsupported` (the operation does not support this product) → `invalid_request`; `paymentMethodBindingConfigurationRequired` → `payment_declined`; `networkError` → `network`; `invalidPresentationContext` and every other error → `internal` | `request.result` |
| `AppStore.sync()` for `purchases.restore`, then `currentEntitlements` | `purchases.entitlements{complete}` then `result{completed{restored}}`; `StoreKitError.userCancelled` (a cancelled sign-in) → `cancelled`; `networkError` → `network`; other errors → `internal` | `request.result` |
| `transaction.finish()` for port `finish` (the transaction from this session, else found in `Transaction.unfinished`) | `purchases.finished{store_transaction_id, status: ok\|unknown_transaction}` | `purchases.finished` (J4) |
| Transaction fields: `id`, `originalID`, `productID`, `purchasedQuantity`, `purchaseDate`, `revocationDate`, `environment`, `ownershipType`, and from iOS 26.4 `revocationType` (full refund → `refund`, prorated refund → `prorated`, Family Sharing removal → `family_sharing`) and `revocationPercentage` (`revoked_percent_milli` = the percentage × 1,000, rounded half-even) | `purchases.transaction` data | `transaction{…}` (D10: `id` used as is) |

Version 1 does not listen for `PurchaseIntent`, and Apple requires it when in-app purchases are promoted on the App Store, or when Streamlined Purchasing is off and win-back offers or contingent pricing are used. A version-1 game therefore promotes no in-app purchases, keeps Streamlined Purchasing on, and uses no win-back offers or contingent pricing; the release checklist records all three. Offer codes and StoreKit `Message` handling are not used either (the deferred kinds below); `Message.messages` keeps the system's default presentation.

**Play Billing Library 8 and later.**

| SDK call or callback | Port | Simulation |
| --- | --- | --- |
| `BillingClient.newBuilder(context).setListener(…).enablePendingPurchases(PendingPurchasesParams.newBuilder().enableOneTimeProducts().build()).enableAutoServiceReconnection().build()`; `startConnection` | — | — |
| `onBillingSetupFinished(OK)` / `BILLING_UNAVAILABLE` / `onBillingServiceDisconnected` | `capabilities{purchases}` (`billing_unavailable`, `no_play_services`) | capability |
| `queryProductDetailsAsync(INAPP ids)` → `onProductDetailsResponse(result, QueryProductDetailsResult)`, at attach, on `purchases.refresh_catalog` and fresh before every `launchBillingFlow` (a purchase never uses cached `ProductDetails`) | `purchases.catalog{products}` from each product's base purchase option: the entry of `getOneTimePurchaseOfferDetailsList()` (only offers the player is eligible for) that has no `offerId` and whose purchase option id matches the bindings' `purchase_option_id` when one is set, falling back to `getOneTimePurchaseOfferDetails()` when the list is null (`formattedPrice`, `priceAmountMicros`, `priceCurrencyCode`; `name`); unfetched ids are `available: false` | `purchases.catalog` |
| `launchBillingFlow(activity, BillingFlowParams)` with the fresh `ProductDetails`, the chosen entry's offer token (`ProductDetailsParams.setOfferToken`) and `setObfuscatedAccountId(instance hex)`; a non-OK immediate result | `result{id, failed{…}}` per the code row below | `request.result` |
| `onPurchasesUpdated(OK, purchases)`: `PURCHASED` | signature checked against `play_license_key` (`getOriginalJson`, `getSignature`, SHA1withRSA) → `purchases.transaction{request_id?, store_transaction_id: purchaseToken, …, verification}` and `result{purchased}` | grant and `request.result` |
| `onPurchasesUpdated(OK, purchases)`: `PENDING` | `result{pending}`; never journaled until `PURCHASED` | `request.result` |
| `onPurchasesUpdated` codes: `USER_CANCELED` → `cancelled`; `ITEM_ALREADY_OWNED` → `already_owned` plus a `queryPurchasesAsync` refresh; `ITEM_UNAVAILABLE` → `product_unavailable`; `SERVICE_UNAVAILABLE`, `NETWORK_ERROR`, `SERVICE_DISCONNECTED` → `network`; `BILLING_UNAVAILABLE`, `FEATURE_NOT_SUPPORTED` → `store_unavailable`; `DEVELOPER_ERROR` → `invalid_request`; `ERROR` → `internal`; sub-response `PAYMENT_DECLINED_DUE_TO_INSUFFICIENT_FUNDS` → `payment_declined`, `USER_INELIGIBLE` → `ineligible` | `result{id, …}` | `request.result` |
| Unsolicited `onPurchasesUpdated` (a pending purchase completed, a promo code) | `purchases.transaction{…}` without `request_id` | grant |
| `queryPurchasesAsync(INAPP)` at attach, at every return to ACTIVE from BACKGROUND or INACTIVE ([driver timing](#driver-timing)), on restore, and after `ITEM_ALREADY_OWNED` or a finish's `ITEM_NOT_OWNED` | each unacknowledged `PURCHASED` → `purchases.transaction` (J11; an id already finished gets its finish again, J4); all `PURCHASED` → `purchases.entitlements{complete: result is OK}`; restore → `result{completed{restored}}` | grants and `purchases.entitlements` |
| Port `finish{consume: false}` → `acknowledgePurchase`; `{consume: true}` → `consumeAsync` | `OK` → `purchases.finished{status: ok}`; `ITEM_NOT_OWNED` → a `queryPurchasesAsync` refresh first, then `{status: unknown_transaction}` only when the fresh result no longer lists the token, otherwise `purchases.finish_failed{code}`; other codes → `purchases.finish_failed{code}` (retried per J4) | `purchases.finished` |
| Purchase fields: `getPurchaseToken`, `getOrderId` (may be null), `getProducts`, `getQuantity`, `getPurchaseTime`, `isAcknowledged` | `purchases.transaction` data; `original_id` is `orderId` or the derived id; `environment: unknown` | `transaction{…}` (D10: `h:` + SHA-256 of the token) |

Play does no on-device verification, so the Android module verifies each signature with the platform's `java.security` API and reports `unverified` when it fails or `play_license_key` is missing. Google now documents only server verification (the Play Developer API's `Purchases.products:get`) and names no digest for `getSignature`, so the local `SHA1withRSA` check is an acceptance item: case `licenceTesterPurchaseVerifies` must pass with a real licence-tester purchase on a physical phone before any Android build with `purchases_require_verification = true` ships, and `engine doctor --target android` warns while the manifest sets it, naming that case. If the check failed against real purchases, every purchase would be withheld, never acknowledged and refunded after 3 days. A purchase left unacknowledged for 3 days is refunded by Play; that is the intended fate of `Withheld` and `Unknown` transactions on Android ([accepted limits](#accepted-limits)).

Since Billing 8 a one-time product can have several purchase options and offers. Version 1 sells each Play product through one purchase option with no discount offers; the release checklist records it and `engine doctor --target android` lists it as a manual check.

**Firebase (Analytics, Remote Config, Crashlytics).**

| SDK call or setting | Source | When |
| --- | --- | --- |
| Info.plist `GOOGLE_ANALYTICS_DEFAULT_ALLOW_ANALYTICS_STORAGE`, `…_AD_STORAGE`, `…_AD_USER_DATA`, `…_AD_PERSONALIZATION_SIGNALS` = false; Android manifest `google_analytics_default_allow_analytics_storage`, `…_ad_storage`, `…_ad_user_data`, `…_ad_personalization_signals` = false; `FirebaseCrashlyticsCollectionEnabled` / `firebase_crashlytics_collection_enabled` = false. The TCF-data flags (`GOOGLE_ANALYTICS_TCF_DATA_ENABLED` / `google_analytics_tcf_data_enabled`) are left unset, so Analytics also reads the TCF data by default ([consent mapping](#consent-mapping-and-firebase-consent-mode)) | export module fragment | before the SDK starts |
| `FirebaseApp.configure()` / `FirebaseApp.initializeApp(context)`, with Android's automatic `FirebaseInitProvider` removed from the merged manifest so nothing initializes before the live-ops check | only when the live-ops values leave the service enabled | launch |
| `Analytics.setConsent([...])` / `Firebase.analytics.setConsent { … }` | `reconcile.consent_mode` from the driver | after every `consent.status` change. A call that denies `analytics_storage` or `ad_storage` makes Analytics delete every user property, so the driver then marks the user properties and `ad_personalization` dirty and sends both again with the first call that grants the denied type again |
| `Crashlytics.crashlytics().setCrashlyticsCollectionEnabled(_)` | `reconcile.crash_collection` | when the `crash` facet changes. Turning collection off takes effect only at the next launch, and reports captured while it is off are kept on the device and sent once it is on; so with `crash.consent = consent` the driver sets `delete_unsent` on every reconcile that turns it off, including the first one at attach while the facet is denied, and the shell then also calls `deleteUnsentReports()`; a report captured without consent is never sent after a later grant |
| `Analytics.logEvent(name, parameters:)` | `effect analytics.event` and `engine_platform_receipt`; never `ad_impression` or another revenue event | per the analytics consent-mode rule |
| `Analytics.setUserProperty(_:forName:)` | `reconcile.user_properties` | on revision change, and again after a consent re-grant (`setConsent` row) |
| `RemoteConfig.remoteConfig().configSettings.minimumFetchInterval` | bindings | before the first fetch |
| `fetch()` then `activate()` for `remote_config.fetch` and at attach when the last fetch is older than the interval | `remote_config.values{refresh_id?, source: network, fetched_utc_ms, values}` and `result{completed{changed}}`; a throttled fetch → `failed{throttled}`, others → `network`/`internal` | `remote_config.snapshot` (staged), J12 |
| Activated values at attach (`configValue(forKey:)` for manifest keys, `engine_exp_*` and the live-ops keys) | `remote_config.values{source: cache, …}` | initial `remote_config.snapshot` |

`setUserID`, real-time Remote Config listeners and default event parameters are not used.

**Local notifications (Android, `notifications.local`).** No SDK and no Maven artifact.

| System call or callback | Port | Simulation |
| --- | --- | --- |
| `NotificationManager.areNotificationsEnabled`, at `begin_session`, after `notifications.authorize` and at a return to ACTIVE where it changed | `notifications.status{authorization}` | `notifications.authorization` |
| `ActivityResultContracts.RequestPermission` for `POST_NOTIFICATIONS` (API 33+, only when not enabled; otherwise answered at once) | `result{id, completed{authorization}}` and `notifications.status` | `request.result` |
| `NotificationManager.createNotificationChannel`, one per configured channel at `begin_session` | — | — |
| `AlarmManager.setAndAllowWhileIdle` (API 31+) or `setWindow` with 30 minutes (API 26 to 30), and `cancel`: one alarm, for the next entry of the stored plan | — | — |
| `NotificationManager.notify` with tag `engine.<app_id>.<key>`, when the alarm fires and the entry is within its window | — | — |
| `BOOT_COMPLETED`, `MY_PACKAGE_REPLACED`, `TIME_SET`, `TIMEZONE_CHANGED`: the plan is read again and the alarm armed | — | — |
| The tap's activity intent, in `onCreate` (a fresh launch, not one from Recents) or `onNewIntent`; a tap delivered before is not delivered again | `notifications.opened{key, plan_revision}` | `notifications.opened` |

A force-stop removes the alarm and no broadcast reaches the app until the player opens it; the next launch arms the stored plan again.

### Consent mapping and Firebase consent mode

The driver's `consent.rs` derives the facets and the Firebase consent types from the latest `consent.info`, `tracking.status` and the active `ads_policy`. Tests: `crates/engine_platform_host/tests/consent.rs::tcf_purpose_mapping_table`, one case per row, regime and age treatment, plus one row per regime asserting that no driver value is more permissive than Google's own TCF inference (below); `::gpp_us_sections` for `usnat` versions 1 and 2, `usfl`, an undecoded US section, a section that fails to decode and a section id outside the table. Purpose `p` is consented when character `p` (1-based) of `IABTCF_PurposeConsents` is `1`; Google's vendor consent is character 755 of `IABTCF_VendorConsents`. Legitimate-interest bits are recorded but never grant a facet.

**US opt-outs.** The version-1 US section table is GPP section ids 6 to 27 (6 `uspv1`, 7 `usnat`, 8 to 27 the state sections). The driver decodes section 7 (`usnat`, versions 1 and 2: `SaleOptOut`, `SharingOptOut`, `TargetedAdvertisingOptOut`) and section 13 (`usfl`, which Google's US-states message uses for Florida: its sale and targeted-advertising opt-outs). Any other listed section in the table, and any listed section that fails to decode, counts as every opt-out set.

| Output | Rule |
| --- | --- |
| `regime` | `gdpr` when `IABTCF_gdprApplies` is `1`; otherwise `us_state` when `IABGPP_GppSID` lists a section from the US table (6 to 27); a section id outside the table never makes the regime `us_state`; otherwise `none` when UMP reports `not_required`; otherwise `unknown` |
| `analytics` | `gdpr`: `allowed` only when every purpose in `consent.analytics_purposes` (default 1, 8, 9, 10: store and access, measure content, audience statistics, develop and improve) is consented. `us_state` and `none`: `allowed`. `unknown`: `denied` |
| `crash` | `legitimate_interest`: `allowed`. `consent`: equal to `analytics` |
| `personalized_ads` | `denied` under `child` or `teen` age treatment. `gdpr`: `allowed` only with purposes 1, 3 and 4 and Google's vendor consent. `us_state`: `denied` when a listed US section records a sale, sharing or targeted-advertising opt-out (US opt-outs above), otherwise `allowed`. `none`: `allowed`. `unknown`: `unknown` |
| `analytics_storage` | `granted` iff `analytics` is `allowed` |
| `ad_storage` | `gdpr`: purpose 1 and Google's vendor consent. `us_state`, `none`: granted. `unknown`: denied. Denied under `child` age treatment |
| `ad_user_data` | `gdpr`: purposes 1 and 7 and Google's vendor consent. `us_state`: granted unless a listed US section records a sale or sharing opt-out. `none`: granted. `unknown`: denied. Denied under `child` or `teen` age treatment |
| `ad_personalization` | `granted` iff `personalized_ads` is `allowed` |
| Before the first `consent.info` | every consent type denied (the export defaults above), `analytics` and `crash` as for `unknown` unless `crash.consent` is `legitimate_interest` |

The ads SDK reads the TC and GPP strings itself; the facets above only mirror its decision for the simulation and drive the analytics provider. Google Analytics for Firebase also reads the TCF data itself and infers `ad_storage`, `ad_user_data` and `ad_personalization` from it: purpose 1 denied makes `ad_storage` and `ad_user_data` denied, purpose 7 denied makes `ad_user_data` denied, and purpose 3 or 4 denied makes `ad_personalization` denied. The export fragment leaves that inference on (the default). Google does not document whether its inference or an explicit `setConsent` wins, so no driver value is ever more permissive than the inference (true for every row above, and asserted per regime by the mapping test), and `analytics_storage`, which Google does not infer, comes only from the driver.

### Provider matrix

| Service | iOS / Android shells | Native desktop | Browser | Studio | Scenario / simulator |
| --- | --- | --- | --- | --- | --- |
| Clock, lifecycle, environment | Host core | Rust | JS | JS or mock | Mock |
| Ads, consent/ATT | Google Mobile Ads + UMP (+ ATT on iOS) | Unsupported (mock flag) | Ads and ATT unsupported; consent from the host's first-party sheet | Mock panel | Mock |
| Purchases | StoreKit 2 / Play Billing 8+; RevenueCat as an alternative provider | Unsupported (mock flag) | Unsupported | Mock panel | Mock |
| Notifications | UserNotifications / AlarmManager (inexact) | Unsupported | Unsupported | Mock panel | Mock |
| Haptics | Feedback generators / `performHapticFeedback` | None | `navigator.vibrate` where present | Log | Log |
| Analytics, remote config | Selected provider (Firebase or GameAnalytics) | Local file log / defaults | `first_party` analytics; defaults or fetch | Panel log | Captured |
| Share, review, open URL | Share sheet / in-app review / browser views | open URL only | open URL only | Log | Log |
| Cloud | Deferred | Deferred | Deferred | Mock | Mock |

The simulation is identical on every host; capability differences are themselves recorded facts. A WebView wrapper (for example Capacitor) reuses the browser port with plugins behind it ([mobile hosts](mobile-hosts.md#webview-host)).

## Mock provider, scenarios and simulators

`MockPolicy` is serde data, seeded and deterministic:

```json
{"provider":"mock","host":{"platform":"ios","instance":"…","seed":7},
 "clock":{"start_utc_ms":1793000000000,"utc_offset_min":-420,"sample_every_ticks":3600,"trust":"network"},
 "lifecycle":[{"at":600,"away_ms":28800000,"opened_notification":null}],
 "consent":{"regime":"gdpr","outcome":"obtained","purposes":[1,7,8,9,10],"google_vendor":true,"att":"denied"},
 "ads":{"rewarded":{"fill":"always","outcome":"reward","latency_ticks":30}},
 "purchases":{"catalog":[{"product":"remove_wait","display_price":"$4.99","currency":"USD","price_micros":4990000}],
              "outcomes":{"remove_wait":"purchased"},"entitlements":[],"deliver_unsolicited":[]},
 "notifications":{"authorization":"authorized"},"remote_config":{"values":{},"experiments":{},"deliver_at":1},
 "script":[{"at":120,"event":{"kind":"ads.loaded","data":{"format":"rewarded","unit_id":"mock/feast"}}}]}
```

The mock speaks the same port events as the real providers, so the driver's mapping, consent derivation and journal run unchanged under it.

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
  - `validate_event`: normalizes or rejects a provider port event, for bridge implementers;
  - `bindings_template`: a `platform.toml` skeleton covering every key;
  - `journal`: decodes a device journal and compares it with a save's marks and ledger;
  - `simulate`: a bounded `DeviceLife` run with a fault schedule, reporting grants per transaction and duplicates prevented.
- `engine doctor --target ios|android|web|desktop` reports unmapped keys, missing usage strings, channels or URLs, reserved analytics names, real unit ids on `lab` or `panel`, test unit ids on `internal` or `store`, and services the target cannot serve (products and placements on `web` and `desktop` are an error, notification channels a warning). It warns (without failing) when `att.markdown_usage` is absent for iOS and when `purchases_require_verification` is set for Android ([Play Billing](#sdk-bridge)), and lists the manual release checks that bindings cannot prove: one Play purchase option with no discount offers per product, no promoted App Store purchases, Streamlined Purchasing on with no win-back offers or contingent pricing, AdMob linked to Firebase, and which ATT path the build uses.
- Scenario assertions gain `"numeric":"big"` comparisons ([big numbers](../reference/big-numbers.md)).

## Bounds

| Item | Bound |
| --- | --- |
| Host channels / durable sections | 4 channels (names ≤ 96 B) / 4 sections (names ≤ 64 B, versions 1..=32, each and all together ≤ 256 KiB) |
| Host messages per step | 16 in the kernel; hosts and driver at most 8 |
| Input-lane allocation (when a host channel is registered) | Composed in the D9 order. Platform reservation 8 messages and 16 KiB of payload; UI adapters cap at 23 messages and 40 KiB (native `native_ui.rs` widget call and web `game-host-widgets.js` limits) and take only what remains; the capture reset keeps its one slot; the kernel's 32-message / 64 KiB envelope is unchanged |
| Envelope / platform payload per step / port message | 16 KiB / 16 KiB / 64 KiB |
| Requests table | 32, with per-kind concurrency above |
| Effect log / new effects per step | Newest 128 / 32 |
| Inbox / finish queue / ledger / instance marks | 64 / 64 / 256 / 8; `ads.show` and `purchases.buy` refused below 2 free inbox slots |
| Entitlements / catalog products | 64 / 64 |
| Notification plan / user properties | 16 / 16 |
| Receipts ring / receipt analytics events | 32 / 1 per code and 16 per session |
| Manifest | 64 products (quantity ≤ 10), 32 placements, 128 config keys (worst-case snapshot ≤ 16 KiB), 16 experiments × 2..=8 variants, 64 analytics events × 25 params, 16 user properties, 8 channels, 8 urls |
| Strings | key 48 (analytics names 40, user properties 24), simulation transaction ids and store product ids 128, raw host store transaction ids 4,096, display price 32, title 96/128, body 384, share text 280, config text 256 characters, reason and receipt detail 128, `persistence.flush` reason 32, version strings 32, locale 35, URLs 512 |
| Bindings | 32 test device ids per channel (≤ 64 B), `play_license_key` ≤ 1 KiB, `purchase_option_id` ≤ 128 B, `att.usage` and `att.markdown_usage` ≤ 1 KiB each, `consent.sheet_text` ≤ 4 KiB, `app_store_id` ≤ 16 B of digits, minimum fetch interval ≥ 3,600 s on `panel`/`internal`/`store` (default 43,200 s) |
| Integers | Every wire and state integer ≤ 2^53−1; `utc_offset_min` ±840; `seq` ≥ 1 |
| Clock | Samples at session start, resume, discontinuities and at least every 60 s while stepping; backwards detection at 10 minutes below the trusted high-water mark |
| Driver timing | Watchdog 120 s of ACTIVE time; missing dismiss synthesized 5,000 ms after `ads.surface_cleared` (iOS surface check every 1 s while OBSCURED); reward hold 2,000 ms; at most 1 journaled reward per show; finish retry ≥ 60 s with ≤ 8 in flight, and at most 1 Play re-finish per id per session; consent update at every attach, timeout 10 s; ad load retries 10/30/60/120 s then every 300 s; ad reload at 55 min; store refresh after ≥ 60 s in BACKGROUND (Android purchases: every return to ACTIVE); haptics ≤ 20 Hz |
| Durable section / journal | 256 KiB / soft 512 entries or 512 KiB, hard 640 entries or 640 KiB; retained transactions ≤ 256; restorable slots ≤ 4 |
| Request log | Newest 256 dispatches |
| Validator | Median ≤ 25 µs per tick at full capacity (desktop release build) |

## Verification plan

1. Unit tests per module: bounds, malformed and oversize input, stale sessions, illegal outcomes, owner expiry, capacity deferral, entitlement merge, eviction and revision rules ([test registry](#test-registry)).
2. Exactly-once property harness (`crates/engine_platform_host/tests/exactly_once.rs`) with seeded schedules from the engine RNG interleaving provider callbacks, steps, durable commits (exact and progress writes separately), process kills, rollbacks to the current and previous progress slot, app updates that invalidate the exact slot, redeliveries, out-of-order callbacks, mixed-kind boundaries with a full inbox, seq gaps and journal floors; it checks I3–I6 and replay hashes. 1,000 cases by default, 10,000 per merge on a runner and 100,000 in the audit, selected with `ENGINE_PLATFORM_CASES`.
3. Determinism: twice-run admission, native/Wasm parity on resolved tapes of a generic fixture, the durable section added to `crates/engine_core/examples/verify_progress.mjs`, and BigNum vectors.
4. No regressions (kernel and progress changes are simulation/checkpoint changes): `cargo test -p engine_core --locked` (including `--test input_contexts --test player_controls --test core_primitives`), `node scripts/check-entity-lifecycle.mjs NEW_DIR --input-contexts` and `--core-primitives`, `node scripts/check-input-contexts-browser.mjs NEW_DIR`, `node crates/engine_core/examples/verify_motion.mjs`, `cargo test -p engine_runtime --test it --locked -- sessions::` (with a world-travel case for owned requests), `node crates/engine_core/examples/verify_progress.mjs`, `node scripts/check-progress-storage.mjs`, `node scripts/check-progress-admission.mjs`, `python3 scripts/check-progress-upgrade.py` for both bundled games, `cargo test -p engine_cli --test it --locked -- progress:: cloud_progress:: playtest_scenarios::`, `node scripts/check-playtest-host.mjs`, `node scripts/check-entity-lifecycle.mjs NEW_DIR --time-domains` and `node scripts/check-conformance.mjs` byte-identical with no channel registered.
5. Hosts: native desktop with the mock provider; Simulator and emulator exports with an in-process mock provider plus `scripts/check-mobile-replay.mjs`; a Chromium platform check for the browser port.
6. Performance: `cargo run -p engine_platform --release --example validator_budget` and an `engine profile` scenario with platform state at full capacity against the 25 µs budget; phone numbers come from the device lab.
7. Device acceptance (on physical phones, executed by the mobile hosts work): a rewarded test ad grants once and a cancel grants nothing; killing mid-ad and relaunching gives the right count; a sandbox purchase killed before finish grants once and then finishes; restore after reinstall; a scheduled notification opens the app and delivers `notifications.opened`; the consent form appears in the EEA debug geography and the ATT prompt appears; every device report replays bit-exact in Wasm.

A generic conformance fixture (rewarded ad gives coins, an entitlement removes a wait, offline earnings from the clock, a notification plan, a config-driven reward, a BigNum balance) carries the retained evidence in a future `docs/platform-services-acceptance.json`.

### Test registry

Rule tests beyond the invariants and crash windows above. Each package creates the files it is listed against; a later package adds cases to an existing file rather than renaming it.

| Rule | Test |
| --- | --- |
| K1 unregistered host-pattern channel, non-nil entity, more than 16 messages | `crates/engine_core/tests/host_channels.rs::unregistered_host_pattern_rejected`, `::host_channel_requires_nil_entity`, `::more_than_16_host_messages_rejected` |
| K1 registration limits (5th channel, reserved name, duplicate, bad pattern) | `host_channels.rs::registration_bounds` |
| K2 partition keeps other messages in order; handler error quarantines | `host_channels.rs::partition_keeps_other_messages_in_order`, `::handler_error_quarantines` |
| K3 partition on paused steps | `host_channels.rs::partition_runs_on_paused_steps` |
| Envelope v2, sections, migrations, aggregate bound, seed scope, oversize | `crates/engine_core/tests/progress_sections.rs::v2_roundtrip_with_section`, `::unsupported_section_fails`, `::future_section_version_fails`, `::section_migrations_run_twice_and_agree`, `::aggregate_section_bound_enforced`, `::section_seeds_only_own_resource`, `::oversize_section_fails_capture` |
| Manifest: worst-case facts fit, `engine_` refused, name patterns and counts | `crates/engine_platform/tests/manifest.rs::worst_case_facts_fit_envelope`, `::engine_prefix_refused`, `::name_patterns_and_counts` |
| Session install, mark upsert, staged activation, stale sessions | `crates/engine_platform/tests/admission.rs::session_installs_and_upserts_mark`, `::stale_session_results_are_receipts` |
| Pending requests resolve without a host | `admission.rs::pending_without_session_is_unsupported_no_host` |
| World travel abandons owned requests | `crates/engine_runtime/tests/sessions.rs::platform_owned_requests_abandoned_on_travel` |
| Per-service malformed, oversize, stale-session and illegal-outcome cases; `share.image`, `host.update`, `host.environment` | `crates/engine_platform/tests/services.rs::per_service_rejections` and one test per kind |
| Effect budget, receipt event rate limit, schema-checked analytics, `Big` params | `crates/engine_platform/tests/effects.rs::effect_budget_32_per_step`, `::receipt_event_rate_limited`, `::analytics_schema_enforced` |
| Desired state revisions and notification plan bounds | `crates/engine_platform/tests/desired.rs::equal_value_keeps_revision`, `::plan_rejects_past_30_days` |
| Ledger paths for every step of both granting kinds; entitlement merge by `basis_serial`; LRU eviction; revocation type and share reach the inbox | `crates/engine_platform/tests/ledger.rs::ad_reward_paths`, `::transaction_paths`, `::withheld_and_unknown_reevaluated`, `::complete_snapshot_keeps_newer_provisional`, `::instance_lru_never_evicts_current`, `::revocation_share_reaches_inbox` |
| Inbox-full API refusal and mixed-kind full-inbox deferral | `ledger.rs::inbox_full_refuses_show_and_buy`, `::mixed_kind_full_inbox_defers_in_order` |
| ProgressContract build check | `crates/engine_platform/tests/durable.rs::progress_contract_required_for_monetization` |
| J1–J12 | `crates/engine_platform_host/tests/journal.rs::j01_inject_only_after_persist`, `::j01_second_reward_for_same_show_dropped`, `::j02_inject_above_mark_in_order`, `::j03_commit_on_progress_write_only`, `::j04_finish_retry_and_reinject` (including Play's `ITEM_NOT_OWNED` refresh and the re-finish of an id the store still lists unacknowledged), `::j05_compact_below_every_slot`, `::j06_backlog_soft_and_hard_bounds`, `::j07_reward_hold_and_late_reward`, `::j07_missing_dismiss_resolves_after_foreground`, `::j08_faulted_step_dispatches_nothing`, `::j09_fresh_world_and_gap_floors`, `::j10_requeue_until_boundary_advances`, `::j11_store_dedupe_by_id`, `::j12_live_ops_read_before_sdk`, `::j03_one_job_compacts_once`, `::j05_restorable_slots_replace_the_set`, `::j05_compaction_bounded_by_the_running_world`, `::j05_no_compaction_before_restorable_slots_and_attach` and `::j05_view_of_progress_matches_restored_world` |
| J9 inside a session: a mid-journal gap (a superseded redelivery, or J5's cap eviction) is floored ahead of the entry above it, never past a grant offered earlier in the same step | `crates/engine_platform_host/tests/audit.rs::ei425_superseded_redelivery_gap_is_floored`, `::ei425_gap_floor_never_passes_a_deferred_grant` |
| Attach order, watchdog, neutral paused step, D10 id derivation, BigNum config normalization, consent update at every attach, Android purchase refresh at every resume | `crates/engine_platform_host/tests/driver.rs::attach_order`, `::watchdog_times_out_after_120s_active`, `::neutral_step_when_paused`, `::transaction_id_derivation`, `::remote_config_big_values_canonicalized`, `::consent_update_runs_at_every_attach`, `::android_resume_refreshes_purchases` |
| Consent mapping, GPP US sections, user properties after a consent re-grant, unsent crash reports deleted while denied | `crates/engine_platform_host/tests/consent.rs::tcf_purpose_mapping_table`, `::gpp_us_sections`, `::user_properties_reapplied_after_consent_regrant`, `::crash_denied_sets_delete_unsent` |
| Lab request log marks test units | `driver.rs::request_log_flags_live_units` |
| Notification port kinds become their facts; `port::validate` accepts both and rejects malformed ones | `driver.rs::notifications_status_port_kind`, `::notifications_opened_port_kind` |
| A tap travels with its session and survives a re-attach; channel importance in the config; the Android module's messages pass `port::validate` | `driver.rs::opened_follows_the_session`, `::opened_survives_a_reattach_before_the_first_step`, `::notification_channels_carry_importance`, `::notifications_local_port_goldens` |
| Android reminder rules (past entries, DST, window, authorization, messages) | `hosts/modules/notifications.local/android/jvm-test/NotificationPlannerTest.kt` |
| Android reminder delivery on an emulator | `scripts/check-android-notifications.py` |
| Doctor: reserved names, unit ids per channel, bindings, warnings | `crates/engine_cli/tests/platform.rs::doctor_rejects_reserved_analytics_name`, `::doctor_rejects_real_unit_on_lab_and_panel`, `::doctor_rejects_test_unit_on_store`, `::doctor_warns_missing_att_markdown`, `::doctor_warns_android_verification`, `::doctor_warns_notifications_off_device` |
| Shell-side bridge mappings: load-error and purchase-error tables, iOS `AdValue` to micros, `ageRestrictedTreatment` set before the SDK starts, Android background initialize, ATT re-read after UMP forms, base purchase option and offer token | One unit-test case per mapped code or field in each provider module (ads iOS, ads Android, StoreKit, Play Billing, Firebase) |
| Device cases: a suppressed dismiss callback resolves after the grace; a real licence-tester purchase verifies on the device | `missingDismissResolvesAfterForeground` (ads iOS/Android); `licenceTesterPurchaseVerifies` (Play Billing), both run on physical phones |

## Accepted limits

- No server receipt validation at launch; client-trusted rewarded ads without server-side verification; consumables lost on a data clear. A receipt-validation provider (RevenueCat or a game backend) can tighten this later. On Play the documented path is server verification through the Play Developer API (`Purchases.products:get`); version 1 uses the local signature check instead, gated by a device case before verification is required ([Play Billing](#sdk-bridge)).
- Withdrawing crash consent takes effect at the next launch (`setCrashlyticsCollectionEnabled(false)` applies then); reports captured without consent are deleted, never sent.
- A transaction first seen already revoked is recorded `Revoked` and never granted, even when the revocation is partial.
- Version 1 sells each Play product through one purchase option with no discount offers, and on the App Store promotes no in-app purchases and uses no win-back offers or contingent pricing, with Streamlined Purchasing on.
- Clock tampering across reboots is limited by caps and backwards detection, not prevented. Without a bindings `time_url`, no sample is network-trusted and the trusted high-water mark stays at its initial value.
- Platform facts (install instance, locale, transaction ids) appear in checkpoints, tapes and reports. Schemas stay free of personal data and release builds disable diagnostic reports ([mobile hosts](mobile-hosts.md#diagnostics)). The install instance is also sent to the stores as `appAccountToken` / obfuscated account id, as a fraud hint only; it is never used for dedupe or grants.
- On Play, `Withheld` (unverified) and `Unknown` transactions are never acknowledged, so Play refunds them after 3 days; a later build that would grant an `Unknown` product must ship within that window.
- A save whose mark for this install was evicted from the 8-entry LRU (only possible through deferred cloud adoption across many devices) re-admits this install's retained entries above the journal floor.
- A lost or corrupt journal starts a new install instance; rewards journaled but not yet granted are lost, and store transactions are redelivered.
- Interstitial, app-open, subscription and cloud providers are defined in the contract but deferred.
- A progress save whose `engine.platform@1` section this build cannot decode or validate is not listed at launch (in version 1 only a section-version downgrade can cause that). If a later build restores it, J9's gap floor makes any compacted rewards an explicit, recorded skip.
- A progress save whose section validates but whose game data this build cannot prepare is still listed, so its finish queue becomes finishable. Its transactions stay in the journal (committed and finished entries are retained, J5) and J2 re-injects them into whichever world is restored; a loss needs the journal gone as well, the same limit as cw13.
- **Deferred kinds** (names reserved so the frozen version 1 does not collide later; none is implemented): `ads.show{format: banner|native}`, `host.deeplink{url}` (inbound universal/app links), `achievements.unlock` and `achievements.progress` (Game Center / Play Games), `purchases.promoted_intent` (StoreKit promoted purchases) and `purchases.redeem_offer_code`.

## Resolved questions

The draft's open questions are settled for version 1:

1. Checked system-access callbacks get no typed `engine.platform@1` capability in version 1; one can be added later without a wire change.
2. A full grant inbox both blocks new `ads.show` and `purchases.buy` (below 2 free slots) and defers admission.
3. `ads.revenue` reaches the simulation as a non-granting fact.
4. BigNum UI tokens keep the `.` separator in version 1, as [big numbers](../reference/big-numbers.md) already fixes.
5. There is no suspension tick, opt-in or otherwise.
6. The cloud provider order is decided with the deferred cloud work; the version-1 cloud kinds are reserved and every host reports `cloud` unsupported.
7. Network time (`time_url`) is off at launch.

## Amendments (v1, approved Oct 29, Nov 2, Nov 9 and Nov 12)

In-place edits to version 1 under the [freeze rules](#freeze-rules), made before the first implementing package merged, and later in-place edits the developer approved as version 1 amendments:

-, developer-approved Oct 29, 2026: the inbound port kinds `notifications.status{authorization}` and `notifications.opened{key, plan_revision?}` ([the port](#the-port), notifications semantics, test registry); implements them.
-, developer-approved Oct 29, 2026: the browser host's first-party consent sheet (`consent.sheet_text`, `consent.sheet_regime`) and the browser-only `first_party` analytics provider with `analytics.endpoint` ([bindings](#manifest-and-bindings), consent and analytics semantics, provider matrix, bounds); implements them.
-, developer-approved Oct 29, 2026: hosts add `image_path` to the outbound `share.image` params (share semantics); implements it.
-, developer-approved Oct 29, 2026: the optional `app_store_id` bindings key for the iOS store page, which reports `unsupported{not_configured}` without it ([bindings](#manifest-and-bindings), bounds); implements it.
-, developer-approved Nov 2, 2026: config `Text` `max_len` counts characters, not bytes (the `ConfigType` line in [the manifest](#manifest-and-bindings) and the bounds row "config text 256 characters"), as the manifest and the analytics `Text` rule already do; implements it.
-, approved Nov 9, 2026 under the developer's Nov 9 delegation: J3, J4's finish wording, J5 and the commit barrier. Each launch reports every progress slot on the device through `restorable_slots`, with views from `durable_view_of_progress`. `committed` takes one save job's writes, each with the view of the bytes in that slot. Compaction is bounded by the running world's mark and waits for `restorable_slots` and `attach`. `slot_retired` is called only after the slot is gone ([host journal rules](#host-journal-rules-shared-driver), [host driver](#host-driver-and-providers), cw18, cw19, test registry, accepted limits). The package implements the driver, the helper and the mock. with, and implement the host calls.
-, approved Nov 12, 2026 under the developer's Nov 9 delegation: J9's gap floor also applies inside a session, from `before_step`, and only for the first journal entry offered in a step (J2, J9, the `journal.floor` kind line, test registry). No wire, state or schema change. implements it.
- Proposed with `notifications.local` (approval recorded at merge): the meaning of `window_min`, its Android floor of 90 minutes and of a plan at desired revision 0 ([desired state](#desired-state-simulation--host-revisioned)); Android delivery bounds and `not_determined` on Android 12 and older (notifications semantics); the notifications config with channel importance, and `notifications.opened` directly after `host.session` ([the port](#the-port)); local notifications in the [SDK bridge](#sdk-bridge); `AlarmManager` instead of WorkManager ([provider matrix](#provider-matrix), [mobile hosts](mobile-hosts.md)); and a doctor warning instead of an error for notification channels on `web` and `desktop`.
