# Engine domain contracts

These are contributor instructions extracted from [AGENTS.md](../../AGENTS.md).
Read the section relevant to your change together with the domain guide named
there. Paths in backticks are relative to the repository root. Use the
[code map](../../ARCHITECTURE.md) to find owners and checks;
implementation status distinguishes current support
from design goals.

- [Core state, input and data](#core-state-input-and-data)
- [Assets and characters](#assets-and-characters)
- [Movement, animation and rendering](#movement-animation-and-rendering)
- [Effects, sprites, maps and audio](#effects-sprites-maps-and-audio)
- [Networking, streaming and additional systems](#networking-streaming-and-additional-systems)

## Core state, input and data

Live validation may omit an internal JSON payload only through a trusted typed
adapter bound to the exact component registration. Its pure eligibility check
must prove deterministic, side-effect-free serde roundtrip equivalence and numeric
transport safety. Every scene callback must explicitly declare its payload reads;
unknown raw/context callbacks and dynamic full-scene consumers retain the original
projection. A context validator that borrows a component supplied by another
plugin must declare the expected type with
`declare_builtin_scene_validator_borrow::<T>` after declaring its reads. A
different Rust type under the same component name needs the JSON payload.
Resolve that choice against the current registry so installation order and
replacement cannot hide an invalid edit. Preserve the order of codecs, errors
and callbacks, metadata, membership and the original semantic validator.
Added asset selectors, replaced registrations and
JSON-validator overrides disable omission. Public scenes, snapshots and saves
remain complete. Within one scene pass, `validated_runtime_component` can
reuse a live component check only after an error-free component pass and
with the exact captured registration. Keep checking scene bindings and
sampled state. No validation result is cached across calls. See the
live-validation contract and evidence.

An application may call `EngineBuilder::enable_restore_overlay_reuse()` after
installing its plugins if all component values and codecs stay stable and
side-effect-free throughout read-only validation. Adding a component binding
resets this opt-in. A full step can then pass its projected scene to the first
`validate_scene_overlay` call during restore validation. Rebind only the exact
withheld slots on surviving entities. If incoming definitions introduce a
reader that needs any withheld payload, project the survivors again. Always
run the complete candidate scene checks. Drop the projection when the restore
callbacks finish or fail. Standalone checks and checkpoint loads start fresh.

Discard-only component projection admission has no scene consumer. It preserves
ordinary/custom codec calls and wire-error order while omitting only payloads
covered by the same pure, exact-registration adapter and eligibility proof. It
does not run semantic, asset-reference, resource or complete-world validation;
never substitute its success for those checks.

An exact replay digest may stream a live component only after a separate
`enable_runtime_component_hash` opt-in on the same live adapter. For every
eligible value, canonical serialization of the typed value must succeed and
equal canonical serialization of its checked JSON. Ensure the value stays
stable throughout the read. Replaced adapters and checked encoders revoke
the opt-in. Keep `scene_projection::SceneCodecs` shared by document,
validation and digest reads. Preserve sorted UUIDs, registered names,
field names, field counts and wire errors when changing the
digest writer. Keep the
complete snapshot path independent and verify [every replay digest](../reference/benchmarks.md)
against it. World sessions still include session and archive identity.

`docs/reference/input-contexts.md` defines scene-local stack routing, shared action edges,
release barriers and bounded buffered presses. Sample routes once before systems;
stack changes apply on the next boundary. Keep raw/routed history and buffers in
saves, cancel expired owners by incarnation, and record browser capture resets as
input messages. Contexts do not change global pause or route DOM widget edits.

Host channels (`engine_core::host_channels`) are opt-in: with none registered the catalog,
checkpoints and lane are byte-identical. Admission checks (nil entity, registered
name, 16 messages) run before player-input admission mutates anything; the partition
runs after it and before scope expiry on every step call, paused ones included, and a
handler error quarantines. Never move either point, reorder other messages or let a
registered-channel message reach `TickContext.input`; the capture reset always passes.

`engine_platform` (the `engine.platform@1` host channel) keeps admission fault-free: a
malformed, oversize, stale or unknown message becomes a receipt, never an `Err`, and
only an internal invariant violation quarantines. Admission is integer-only and
I/O-free, the request table and effect log are bounded and checkpointed, request owners
live only in the scene-scoped `engine.platform_owners@1`, and the per-tick validators
stay within their 25 microsecond median. Per-service semantics belong in its stub
modules, never in the foundation files; see [platform services](platform-services.md).

The [release validation policy](validation-policy.md) is host configuration: `Full`
stays the default of every engine and tool, and only MobileCore sets
`ValidationPolicy::for_build()`. Under `Periodic { every }` complete-world validation
still runs at every forced point (schedule, step-call bound, host-channel messages,
validation watermarks, startup, restore and candidates, checkpoints, saves and
progress captures); every other step runs component-local checks through Full's own
per-value functions. Never make the policy, a watermark or a receipt part of the
catalog, a checkpoint or a hash; every engine candidate inherits the policy. New
mutable paths must stamp bevy change ticks (`Mut<T>` or insert) or mark the
`tick_dirty` touched-resource set, or component-local checks cannot see their writes.

`docs/architecture/core-primitives.md` defines typed next-boundary messages, domain-aware
processing, inherited activation, world-preserving reparenting and runtime query
observations. Keep subscriber cursors and incarnation owners in saves; never use
the diagnostic event ring for delivery. Paused domain callbacks receive neutral
input and do not rescale physics. Custom systems explicitly adopt activation;
visibility remains separate. Reparent through atomic candidate reconciliation,
reject unrepresentable shear, and keep query baselines distinct from publication
guards. `docs/architecture/time-domains.md` defines the independent clocks and owned timers.

`docs/reference/prefab-composition.md` defines nested sources, single-parent variants and typed
instance parameters. Source semantic revisions pin dependency content; exact file
revisions guard observations. Never silently repin a changed dependency. Preserve
source-local, flattened-local and expanded entity identities separately, and keep
named arguments distinct from explicit overrides. Preparation is read-only; use
its original complete source/scene guards for publication, including absence guards
for dependencies resolved from history. Source updates and scene rollouts remain
separate decisions. Opt-in UI subtree capture follows both UI and transform
descendants, detaches only explicitly selected external UI roots, and rejects
other external entity references before source publication.

`docs/reference/behaviors.md` defines bounded gameplay state machines and typed registered
commands/conditions. UUID references belong in explicit binding tables. Preserve
signal delivery, input edges, timers and transition decisions on restore; failed
trusted callbacks quarantine the runtime. Authoring preparation never executes
commands. Entity capability arguments resolve binding names, never UUID text.
Keep movement and animation writes behind their subsystem adapters. Interaction
and animation conditions read producer-owned prior-tick observations, never the
lossy diagnostic event ring; preserve pending requests and deliveries on restore.
Independent region groups reuse the same FSM executor and validators. Preserve
authored serial order, per-region clocks/parameters/input histories, aggregate
bounds and next-tick targeted signals. Pause/control writes must preserve other
regions; restore never repeats callbacks, and dormancy rebases every entry clock.

`docs/reference/perception.md` defines bounded sight/hearing, completed-physics visibility and
producer-owned awareness memory. Install PerceptionPlugin after features and physics.
Behaviors read the prior completed frame; pending hearing is explicit next-tick
state, never the diagnostic ring or device audio. Remembered UUIDs are provenance,
not live references. Preserve sampled frames across zero-time edits and replay them
on restore; physics query results remain immutable observations.

[Focused UI/input composition](feature-bundles.md) shares the full bundle’s
registration and runtime wiring. Preserve full-bundle catalog/schedule order;
focused plugins must own their startup, entity reconciliation and restore checks.
Do not infer action declarations or silently enable omitted domains from a scene.

`docs/reference/ui.md` defines intrinsic child measurement and explicit sizing-cycle
rejection. Keep measurement caches local to one immutable observation; hidden
children retain space and resolved sizes never become authored or saved state. Scenario
[live UI observations](../guides/scenario-feedback.md#observe-live-ui-at-input-boundaries)
query that same solver after boundary controls/restoration and before the next
input frame. Keep input boundaries distinct from paused simulation ticks; repeat
and compare all requested post-checkpoint observations without mutating state.
Missing observations and bounded-evidence failures cannot become passing results.
[Native feedback captures](../guides/native-feedback-capture.md) observe these same original
input boundaries through the shared renderer/UI painter. Keep GPU dependencies
opt-in, pin source assets and verify complete state/save hashes around capture.
Images from a failed source recheck or incomplete worker are not passing evidence;
ordinary feedback and profiling must remain CPU-only.

`docs/reference/ui-controls.md` defines widgets, localization and ordered input messages.
Browser edits carry the observed value revision and commit only at a fixed tick.
Multi-tick advance repeats held actions but delivers messages only on its first
tick. Locale selection is explicit checkpoint state; DOM focus and composition
remain device observations. Keep fallback reports and unsupported shaping limits
visible to authors.

`docs/reference/ui-collections.md` defines bounded pooled cells with stable item identities.
Keep geometry and measured cell presentation in Rust; pool slots never identify
items. Structural hashes exclude labels and paint; presentation-only updates keep
captures and drafts. Button activations pin owner lifetime, structure and item/button
IDs and recheck current eligibility at `features.ui_widgets`; they never perform
purchase rules. Keep the admitted `UiCollectionEvents` frame on restore without
replaying effects. Admit/export all item and button images, including hidden/offscreen
ones, against the complete shared UI budget.
Load discards transient gestures and drafts; restore never repins source hashes.

`docs/reference/lighting2d.md` defines opt-in sprite/tile illumination, normal atlases, bounded soft shadows, masks and polygon
occluders. Physics-derived silhouettes are read-only presentation and share the complete polygon budget. Rendering remains read-only and preserves geometric picking. Validate
complete lighting capacity and planar composed transforms before GPU admission.
Legacy sprites and particles remain unlit unless their contract opts in.

`docs/architecture/change-tracking.md`, `docs/architecture/entity-relationships.md`, `docs/reference/spatial-queries.md`
and `docs/architecture/system-access.md` define opt-in data primitives. Journal mutable access
conservatively; preserve independent cursors and explicit overflow resynchronization.
Relation endpoints pin incarnations, deletion policies preflight atomically, and
derived indexes rebuild from validated edge state. Spatial point indexes borrow an
immutable world; retained hits are observations, not live references. Checked
callbacks receive only the restricted typed view, latch ignored access errors,
and remain serial; legacy callbacks stay trusted and advisory.
Shared hierarchy caches preserve exact root-to-leaf arithmetic and invalidate
matrix/activation lanes separately. Retained spatial sampling borrows its cache
and world, refreshes complete journal suffixes, and rebuilds on source/reset/history
loss. Derived caches never enter saves; private journal/incarnation replacement
must invalidate external baselines after successful publication.

`docs/architecture/typed-queries.md` defines sealed component tuples, stable UUID iteration,
optional/excluded membership and explicit changed-only cursors. Retain transient
query plans outside checkpoints; bind compiled state to both runtime identity and
ECS WorldId. Journal every present mutable row before exposing it. Checked queries
preflight all term permissions, including absent optional components and exclusions.
The checked `$commands` capability authorizes broad deferred structural effects;
it never grants immediate live component references or bypasses incarnation guards.

`docs/architecture/ownership-scopes.md` defines bounded nested action lifetimes over timers,
subscriptions, jobs and deferred commands. Descendants share one entity incarnation.
Cancel pending work synchronously while retaining prior firings and terminal receipts;
never retract publications from other message readers. Expire owners before deferred
work and again before job/message/timer delivery, including paused calls. Restore
validates bindings without executing cleanup. Release closed subtrees only after
retained timer/job references are acknowledged; IDs never recycle. Scope metadata
must participate in adapter byte admission and checked access remains explicit.

`docs/architecture/entity-pools.md` defines bounded scene-local reset fragments and exact leases.
Keep idle slots outside the live ECS; acquire validates the current complete scene
and publishes fresh generations. Cached decoded resets are transient and immutable;
restore rebuilds them without gameplay callbacks. Return only original incarnations,
reject foreign descendants and require explicit incoming-reference repairs. Expired
leases remain saved history until explicit return. Preserve normal lifetime/physics
boundaries; pool slots are not device allocations or session-transfer authority.

`docs/architecture/reservations.md` defines fixed-capacity incarnation-owned pools and scoped
FIFO requests. Grant all-or-nothing in request order only after deferred work and
scope expiry at accepted boundaries, including paused calls. Release/cancel frees
capacity immediately but never grants synchronously. Live checks must reject stale
owners before cleanup. Preserve historical queue/grants on restore, detach terminal
scope bindings, retain receipts until acknowledged, and never bypass an older waiter.

`docs/architecture/atomic-commands.md` defines opt-in mixed deferred entity/resource/message
batches. Stage complete candidates before publication, keep exact value and entity
preimages distinct from incarnation guards, and reject stale work at its boundary.
Restore validates without executing or refreshing observations. Generic resource
replacement must never expose engine-owned authority or channel internals; checked
access requires each component/resource/channel write in addition to structural
permission. Component operations guard only typed presence/value and target
incarnation; build transient replacements from current entity definitions. Preserve
unrelated edits and distinguish present-null components from absence in saves.
Validate the complete candidate and reject overlapping whole-entity/component edits.
Read-only guards compare prebatch values without publishing writes or dirty entries;
static restore must preserve stale observations. Recheck named read permissions at
submission, distinguish absence from null, and share guard/write capacity bounds.
Opt-in reservation guards recheck exact live grants at capture, admission and
precommit; never consume or renew them. Restore validates serial history without
requiring retained receipts or live grants. Earlier deferred destruction invalidates
a grant before reservation cleanup; all guarded effects publish together or none do.

`docs/architecture/value-modifiers.md` defines typed scalar bases and scoped additive,
multiplicative and priority-override contributions. Consumers explicitly read
resolved values; never write subsystem-owned components implicitly. Pin target
and source incarnations separately, remove scoped contributions synchronously,
and settle expired targets only at accepted boundaries. Restore validates without
cleanup. Preserve stable operation ordering, finite saturating arithmetic, catalog
bounds and atomic failed admission; cancellation must not fail on numeric overflow.

`docs/architecture/runtime-jobs.md` defines opt-in typed captured computations with deterministic
work quotas and next-boundary receipts. Callbacks are pure bounded units, not
preemptible threads. Preserve cursor, progress, revisions and incarnation owners;
reserve terminal metadata capacity and acknowledge receipts explicitly. Producers
replace changed inputs; never silently resample live dependencies on restore.
Opt-in native parallel steps use captured data only, join at the boundary and
admit results in deterministic order. Worker counts are transient; Wasm retains
the serial algorithm. Never dispatch ordinary systems using this capability.
`docs/reference/spatial-volumes.md` defines collider-free sphere/affine-box overlaps and
retained transient indexes. Reject ill-conditioned composed geometry, use AABBs
only for broadphase, and keep historical hits separate from live references.

`docs/reference/spatial-overlaps.md` defines incarnation-owned volume watches, sampled
membership and typed next-boundary enter/exit delivery. Order sampling after the
application's movement; preserve historical membership and pending messages on
restore. Stage complete membership and publication together; overflow must not
advance a partial baseline. Cancelled/expired watches emit final exits at the next
successful gameplay sample. Global pause freezes sampling, not already queued
message delivery at accepted boundaries.

`docs/reference/swept-triggers.md` defines bounded relative-translation sphere/capsule
crossings against sampled volumes. Keep interval observations separate from
tracked membership; stage complete event batches and histories atomically. Save
source/target samples and explicit teleport resets; restore never resamples live
geometry. Changed frames use endpoint observations, and presentation resets do
not invalidate authoritative sweep history.

## Assets and characters

`docs/reference/asset-pipeline.md` defines stable source recipes, complete dependency observations and reviewed reimport. Runtime content hashes stay immutable. Keep generated baselines separate from authored overlays; arrays and ambiguous topology changes require explicit conflicts. Publish recipes and scenes through one mixed project transaction, using the original preparation hash.

`docs/reference/asset-dependencies.md` defines typed plugin asset declarations. Register authored component references after their component through `EngineBuilder::register_component_asset_references`; keep game field knowledge in plugins. Validation, reimport and export share the bounded registry resolver and catalog identity. Do not infer references from arbitrary strings or runtime/resource defaults; reimport still requires explicit bindings.

`docs/guides/characters.md` describes character inspect/prepare/apply. Preparation returns a fragment without writing a scene; persist it through guarded scene operations. Keep imported source node indices, joint UUIDs and skin palette order distinct. Export carries a project's bounded `CREDITS.md` attribution file.

`docs/reference/retargeting.md` defines explicit local-rest transfer: inspect both assets,
provide a node map and translation policy, optionally reviewed anatomical axes/poles and local length ratios, then apply the returned target fragment
with the destination's original guards. Retarget preparation requires a current
compiled project and never rebuilds it. `docs/reference/ik.md` defines two-bone pose modifiers;
sampled targets are checkpoint state, and restore reconstructs animation plus IK.
Keep the base pose separate from solved poses when changing playback or crossfades.

## Movement, animation and rendering

Follow [Article X](../../CONSTITUTION.md#article-x--verify-what-players-see)
and the [visual verification guide](../guides/visual-verification.md).
A visual observer renders a completed state without changing its snapshot
or save. Keep pixels out of deterministic simulation hashes. Compare only
matching input boundaries and renderer conditions. Treat missing images,
mismatched tapes and unreviewed player-facing repairs as incomplete proof.
Always distinguish offscreen results from the target player's own output.

`docs/reference/damping.md` defines pure scalar/vector critical damping, wrapped angle and
quaternion response, and opt-in position/rotation constraint adapters. Preserve
world velocity and captured duration
in saves; reset explicitly after teleports or source/lifetime changes. Restore
replays saved samples without resampling, and stage momentum with the complete
constraint graph. Core math never claims subsystem ownership or writes physics.
Angular samples store world-space radians/second; quaternion error damping is a
per-sample tangent approximation with canonical half-turn/sign rules. Degenerate
aim holds rotation and momentum. Restore replays captured angular inputs, while
explicit reset clears both linear and angular velocity without moving the owner.

`docs/reference/transform-constraints.md` defines ordinary nonphysical aim and world-space
position/rotation copying. Stage the complete dependency graph before publishing;
keep channel ownership exclusive even when disabled. Pin owner/target incarnations
and source configuration; changed sources and expired targets require explicit
reset. Restore validates captured frames without resampling live transforms or
rewriting later edits. Physical movement and skeletal joints retain their own
subsystem authority.

`docs/reference/kinematic-commands.md` defines one-step target motion versus teleport for
ordinary kinematic bodies. Resolve from the reconciled pose; the last valid target
wins without intermediate movement. Preserve pins, pending work and historical
receipts on restore. Stage before mutation, sample solved motion before holding,
and restore temporary solver body types before publication. Character/platform
ownership stays exclusive. `MoveAndCollide` sweeps admitted convex/compound geometry
against reconciled stationary blocker samples; source masks, exceptions and activity
apply. Initial penetration stops without recovery; tangential/separating touch can
escape. Preserve endpoint-derived travel, remainder and historical hit incarnations.
Do not query live obstacles on restore, predict other queued motion or silently add
sliding/rotational sweeps. Narrow-phase failures reject without partial movement.
`docs/reference/motion-tests.md` exposes the same resolution read-only from a hypothetical
body pose. Preserve admitted scale/offsets and sampled filters; never reconcile live
edits, consume commands or grant movement authority during a query. Validate the
source incarnation against both the world and admitted backend. Historical results
do not become reservations or live references and are not refreshed on restore.
`docs/reference/rotation-moves.md` defines opt-in collision-aware kinematic turns. Plan
bounded COM segments against one reconciled stationary snapshot, then execute the
same short signed turns. Preserve winding; endpoint quaternions alone are not paths.
Reject incomplete plans before movement. Subdivision must preserve other kinematic
targets over the full tick, accumulate joint peak loads and restore the fixed dt.
Keep pending intent and historical segments/hits on saves; never resample on restore.
`docs/reference/platform-moves.md` bridges explicit marked-platform commands to resolved
carry and swept pushes. Require resting authored velocity and a centered box/COM;
explicit 3D `tilting:true` instead admits a box or compound with any derived COM,
keeps its support solid to an obstructed rider and moves its riders in one frame;
retain a single clipped path over the full tick even when other commands subdivide.
Exclude capsule controllers from platform planning, then sweep their carry/push
against obstacles. A blocked rider produces receipts, not automatic platform stop
or game damage. Never infer carry from teleports or requery receipts on restore.
Heading, momentum and deck-relative pose are the opt-in `engine.character_ride@1`;
its attachment is lifetime-pinned and names an airborne rider's shared frame, but never
sets carry.
`docs/reference/kinematic-batches.md` defines all-or-none coordinated ordinary movers. Capture
member paths at one boundary, test member-relative trajectories and truncate every
member at the shared earliest impact. Preflight complete work and endpoints before
publishing bodies. Pending batch reservations conflict with individual commands in
both directions; validate them on restore. External movers remain stationary samples.
Retain common fractions, historical pins and aggregate budgets without resampling.
`docs/reference/rotation-sweeps.md` defines explicit translating pivots and signed world-axis
turns. Preserve full winding and admitted convex children; bound the complete arc,
not only endpoint shapes. Count complete child pairs and all contact samples;
exhaustion or lost numerical progress fails without a partial result. Proximity
candidates expose signed separation and tolerance. Initial contact stops, including
separating motion. Saved paths/poses validate historically without resampling.
`docs/reference/relative-motion.md` defines two explicit fixed-orientation body paths over
a common normalized interval. Validate both live/admitted incarnation pins before
symmetric filtering. Preserve admitted geometry and transform both witnesses at
impact. Count complete child-pair work even after an early hit; overflow is an
error, never a partial earliest result. Saved observations validate historical
identities without resampling or repinning. The query never applies a response.
`docs/reference/slide-tests.md` defines bounded retained-plane sweep-and-slide queries and
queued kinematic endpoint execution. Keep original remainder distinct from projected
remaining motion, preserve ordered segment/history observations, and distinguish touch
from penetration without implicit recovery. Restore decisions from retained samples,
never live geometry. Recheck redirected local/velocity bounds before publication;
solver endpoint motion does not imply piecewise impulses along the planned path.
`docs/reference/recovery-tests.md` adds explicit bounded translation suggestions with complete
initial/final contact samples. Preserve compound children and stable ordering;
resample the final pose before claiming clearance. Contact/work overflow is an
error, not partial success. Bound actual cumulative correction length, retain
unresolved outcomes, and never apply suggestions implicitly or promise a swept path.

`docs/reference/body-controls.md` defines shared queued 2D/3D dynamic-body intent. Apply
commands after reconciliation and before integration; pins, pending commands,
receipts and persistent forces survive saves. Force setters replace rather than
accumulate. Stage body mutations before publication, preserve rejected commands'
preimages, and clear backend accumulators after each step. Inactive/global-paused
bodies defer intent. Restore validates historical pins without executing cleanup.

`docs/reference/body-influences.md` defines independent source/target-pinned force and
priority gravity contributions. Sample at positive solver boundaries, sum in stable
ID order and stage with legacy commands before publication. Preserve requested vs
sampled state through pause and restore. Inactivity suspends; expiry removes at the
next sample. Restore authored backend gravity scale and clear transient forces
before saves; constant contributions must allow sleep.

`docs/reference/physics-materials.md` defines optional collider-wide friction/restitution
and combination rules. Preserve independent legacy fallback and fixed precedence.
Material-only edits retain allocations; invalidate cached/recycled contacts only on
effective change. No-op and masked legacy edits preserve solver/sleep history.
Restore validates authored/cache/backend values without setters or contact sampling.
Character motor policy and per-part materials remain separate.

`docs/reference/body-mass-properties.md` defines optional body-local centers and principal
inertia. Derive omitted values from the complete scaled collider and total mass;
custom physical units do not scale with visuals. Keep geometry centered, reconcile
in place before integration, preserve pose/velocities, and retain exact no-op sleep
history. Restore verifies authored/cache/backend agreement without setters. Point
impulses and forces share these properties; locks remain solver authority.

`docs/reference/body-motion-settings.md` defines optional dynamic-body damping, world-axis
locks, sleep policy and CCD. Preserve legacy defaults and union the 2D rotation
lock. Reconcile effective edits in place, project locked motion and retain tiny
solver roundoff on unchanged settings. No-op edits must not reset sleeping history.
Restore compares authored/cached/backend settings without executing setters.

`docs/reference/collision-exceptions.md` defines bounded incarnation-pinned physical pairs.
Keep requested and reconciled policy separate through saves; restore never applies
pending changes. Reconcile before character/solver motion, invalidate changed
filtering and wake affected bodies. Filter CCD, sensors, character support and
scratch tile surfaces consistently; generic geometry queries remain explicit.
Never repin an expired endpoint or let an old removal affect a new incarnation.

`docs/reference/physics-contacts.md` defines opt-in completed 2D/3D solver contact frames.
Keep historical witnesses and incarnations through zero-time edits and restore.
Read solved cluster manifolds for impulses; mark merged subshape provenance and
sleeping impulses unavailable. Stage complete frames and typed notice batches
together; never use diagnostic events or truncate a capacity overflow.

`docs/reference/physics2d.md` defines swept capsule motors and fixed tile collision. Motor
inputs belong before `physics2d.step`; button edges belong in the game plugin.
`docs/reference/platforms2d.md` defines translating and opt-in solid rotating carry, earliest
relative-contact pushes, one-way tops and per-run tile support/drop identity.
One-way tops remain upright; swept receipts, rather than sensor history, own
carrier/crush observations. `docs/reference/joints2d.md` defines stable
2D joint endpoints, local frames, motors, hard ropes and break/repair latches.
Peak-substep joint load is a diagnostic solver observation; never substitute
anchor error or last-substep impulse for it. Preserve complete solver restoration.
`docs/reference/mechanics2d.md` connects polygons, compound colliders, shape queries and tile
surfaces to a playable game example. One-way filtering affects motor sweeps, not
dynamic bodies, rays or geometric collision events; inspect motor support and
movement receipts.
`docs/reference/animation-blending.md` defines explicit 1D/2D blend spaces and override/additive pose layers.
`docs/reference/sequences.md` defines registered typed property targets, captured blend bases
and ordered cues. Sequence owners remain exclusive while paused or finished.
Register custom adapters before FeaturesPlugin; descriptors and declared write paths
participate in identity. Controls belong before `features.sequence`; cues run before
audio/CPU-particle/GPU-particle/trail consumers. GPU controls share the behavior/Rust
transport; preflight ordered queue mutations across all owners before track writes.
Only the real GPU consumer captures the final birth pose; seek never fabricates
intermediate births. Preview advances selected GPU targets only. Trail cues control flags/history but never sample
points; forward seeks sample only on the next real trail update. Preflight restart
capacity across the complete cue batch before property writes. Preview replaces
game callbacks with an isolated schedule and binds its selected owner on restore;
its fresh clock rejects retained nonzero trail clocks rather than clearing them.
`docs/reference/spatial-paths.md` defines bounded world-space XY/XYZ curves and saved
follower intent. Keep baked tables transient, preserve source/incarnation pins
and historical samples on restore, and require explicit reset after source
change/expiry. Followers never move physics directly; the opt-in root nonphysical
translation adapter rejects physical descendants and competing animation/sequence
writers, and preflights authority and bounds before writes.
`docs/reference/transform-constraints.md` defines ordinary nonphysical aim/copy ownership.
Stage the complete hierarchy-aware dependency graph after movement and before
camera/trail consumers. Preserve unowned channels and reject competing writers;
constraints cannot move physical descendants. Bind owner and target incarnations,
retain declared target references on deletion through the explicit descriptor
policy without bypassing candidate validators or new-work guards,
require explicit reset after source change/target expiry, and replay captured
frames only for save validation. Zero-time edits never resample existing history.

`docs/reference/root-motion.md` defines translation, optional Y-axis turn and opt-in full quaternion extraction. Full rotation requires a centered pivot and all/no translation axes; planar consumers reject it. Root-motion deltas are
read-only intent: one scheduled consumer converts/applies them to its movement
system. The extractor never writes the rig owner's physical transform.
`docs/reference/advanced-animation.md` defines bounded motion warping, shared-tree full-body IK and moving-surface foot anchors. Preserve raw extraction; consumers use resolved intent after `features.motion_warp`. Shared-body and two-bone solvers cannot own one rig. Restore sampled frames/targets and replay poses; do not infer contacts or physical balance.
`docs/reference/character-environment.md` defines prior-physics ground probes, tracked foot
anchors, normal alignment and exclusive capped capsule balance. Probe before
animation; never resample consumed root intent after physics. Preserve sampled
surface frames and support hulls; balance cannot share navigation/root-motion
authority. This is kinematic support correction, not ragdoll dynamics.
`docs/reference/physical-characters.md` defines explicit standalone-rig ragdoll authority and
ray/swept-volume suspension vehicles with explicit geared torque and differential state. Keep skeletal joints separate from physical bodies, retain
pending handoffs, publish solved poses before trails/cameras, and preserve actual
wheel impulses and full solver state. Game code owns recovery and driver policy.

`docs/reference/camera-composition.md` defines owned follow-camera overrides, interruptible
blends and additive impulses. Pin requester/provider incarnations separately,
blend from the retained unshaken view, and preserve sampled offsets and cut
generations through saves. Restore never resamples providers.
`docs/reference/camera-obstruction.md` defines the opt-in final physics bridge. Keep requested
composition separate from corrected output; preserve historical query receipts
without resampling on restore. Render completed protected camera views without
interpolating through untested geometry. Unresolved placements remain explicit.

`docs/reference/character-root-motion.md` defines the optional physics bridge and per-tick
displacement authority. Bound rigs follow their capsule ancestor; never consume
their motion a second time by directly moving the rig. Inspect requested and actual
motion in the physics receipt, and preserve the recorded pre-turn frame on restore.

`docs/architecture/resource-loading.md` defines host-only immutable resource owners, byte reservations and worker tickets. Cancelled producers retain reservations until settlement; stale completions cannot publish. Preserve active/candidate pins, reconstruct owners from restored runtime state, and never checkpoint I/O jobs. GPU publication remains on the device thread; native teardown joins workers.

`docs/architecture/worlds.md` defines additive layer namespaces, persistent closed entity groups and
region hysteresis. Composed worlds retain a continuous simulation clock across travel.
Prepare candidates against the observed epoch; reconcile plugin membership at zero delta
time without rerunning gameplay startup. Never author `engine.scene_origin@1`, merge
ambiguous persistent UUIDs or bypass source/clock guards on restore.
`docs/reference/animation-modifiers.md`, `docs/reference/physics3d-geometry.md`, `docs/architecture/render-capabilities.md`
and `docs/reference/ui.md` define expanded animation, collider preparation, local shadows/LOD/morphs
and measured rich text. Browser text uses the same embedded hash-bound font bytes as Rust;
font readiness is part of candidate admission. `docs/reference/text-shaping.md` defines opt-in authored font packets, Rust shaping/bidi and browser outline painting; never reshape those glyphs in JavaScript or infer a device locale.

`docs/reference/physics2d.md`, `docs/reference/animation-blending.md` and `docs/reference/materials-lighting.md` define the lab systems and their bounds. Standalone blend graphs exclusively own their rig and emit no clip markers. Unified animation controllers instead own embedded graphs, explicit phase synchronization and an authored event source. Frozen transition poses are root-stripped and pre-IK; destination graphs alone supply root motion. Texture roles determine linear/sRGB interpretation; picking remains geometric for alpha materials.

`docs/reference/environment-lighting.md` defines explicit equirectangular image lighting, static owner-selected probes and baked irradiance maps. Keep dormant texture dependencies, original scene guards and complete candidate image/UV admission. GPU receipts are presentation observations, never gameplay authority.

`docs/reference/terrain3d.md` defines bounded heightfields, optional XZ/triplanar layer textures,
edge-preserving geometric LOD morphs, atomic brushes and immutable terrain pages.
Physics and rendering share one source; collision stays full resolution and holes
remove both cell triangles. Never change collision with camera detail or substitute
box picking. Page admission uses the original simulation plan and complete candidate;
generated chunks are owner-controlled, and saved edits survive eviction. Retain
complete original document guards for authored source edits.

`docs/reference/navigation.md` defines static world-space navigation surfaces, bounded planar
recipe preparation and capsule followers. Preparation is read-only; persist the
candidate through guarded scene operations. Route clearance includes physics skin.
Prepared search indexes are derived from admitted immutable geometry, never save
authority. Preserve UUID/cost tie order, visited counts and budget outcomes when
changing the frontier or adjacency layout; restoration rebuilds the index.
`docs/reference/navigation-budgeted.md` defines opt-in captured 3D search jobs. Preserve
exact synchronous costs/ties and saved partial expansions; share runtime-job
quotas and separate scene-wide admission/completion caps. Pending followers emit
zero intent. Certify restored captures against admitted source and sampled obstacles;
validate a completed report canonically before acceptance. Keep saved fairness
cursors and pre-physics start provenance; reconciliation never steps work.
`docs/reference/navigation-shared.md` defines the alternative shared destination planner.
Bind fields to mesh incarnations and exact profile/goal/effective geometry; bind
subscribers to their own lifetimes. Preserve reverse-distance/hop/UUID ties and
separate extraction-budget semantics. Keep eight fields, bounded admissions,
completion certification and extraction, saved fairness and idle eviction.
Certify complete Bellman labels once; evicted served routes retain provenance and
reconstruct compatible fields only during cold restore, never by advancing jobs.
`docs/reference/navigation-smoothing.md` defines opt-in bounded same-corridor shortcuts.
Keep the canonical route separate from the derived physical gates and display
corners; preserve region indexing, traversal anchors and surface elevations.
Use the existing capsule-center clearance, bounded candidate work and conservative
fallback. Restore the exact path from sampled geometry/policy, never current
obstacle edits or serialized transient certificates. Physics consumes every gate.
`docs/reference/navigation-passages.md` defines explicit X/Z walking passage admission.
Reuse core scope-owned FIFO tickets; never equate a released grant with an empty
physical passage. Capture owner incarnations and geometry, sample occupancy before
following, and release after physical exit clearance. Cancellation inside clears
the exit; blocked exits retain capacity. Preserve gate/waypoint bindings on restore
without issuing new movement. Game policy runs before `navigation.passages.prepare`
when using the bridge, otherwise before `navigation.follow`; only `physics.step` moves capsules.
`docs/reference/navigation-route-passages.md` adds explicit two-portal bindings. Protect the
first planned tick before ticket admission; keep logical request identity separate
from internal staging revisions. Reuse accepted routes and existing reservation
ownership. Defer changed goals while clearing, acknowledge only owned receipts,
and reject orphaned managed samples or tickets on restore. Derived binding lookup
is a cache, never save authority.
`docs/reference/navigation-targets.md` defines opt-in entity-targeted walking. Capture target
incarnations only on explicit follow; never rebind a reused UUID. Preserve separate
stop/resume distances, per-actor intervals and the rotating eight-update budget.
Sample before passage admission; coalesce while owned and withdraw stale goals
before another passage can be selected. Target loss cancels with physical clearing;
restore validates captured samples/ownership without issuing commands.
Inspect `navigation.complete` receipts for actual motion. Navigation and root motion
cannot share displacement authority; physical blockers do not silently edit a mesh. Explicit carving subtracts sampled AABBs from immutable surfaces per capsule profile; restore uses saved samples, not pending live obstacle edits. Ride links require explicit carrier/station bindings; physics alone owns support carry, while navigation retains replayable dock/board/ride/leave decisions.

`docs/reference/navigation2d.md`, `docs/reference/navigation2d-following.md` and
`docs/guides/navigation2d-authoring.md` define explicit world-XY weighted grids, conservative
clearance, physical circle followers and guarded preparation. Grid rows advance +Y
from the minimum corner; never silently reinterpret LevelMap's -Y frame. Followers
derive clearance from composed physical radius and skin. One-shot motor intent is
consumed inside physics before backend publication; completion reads its matching
receipt and never writes motor intent. Preserve request identity, scene-scoped
ownership and exact zero-delta history. Use explicit release for a manual handoff;
historical route and hit UUIDs are provenance, while an agent's grid is a live
entity reference. No implicit collider bake. `docs/reference/navigation-expansion.md` defines explicit sampled
2D carving, local crowd steering, tile-run platformer stations and bounded rotating
2D/3D carriers. Preserve recorded obstacle/neighbor frames through receipts and
restore; never resample post-physics or synthesize proxy tile colliders.

## Effects, sprites, maps and audio

`docs/reference/particles.md` defines bounded pooled effects and isolated previews. Game
triggers run before `features.particles`; the private particle sampler must never
consume gameplay RNG. Preserve source/counter/birth-clock validation on saves.
World-space births capture their frame; local births follow the current hierarchy.
Candidate previews require original scene/catalog guards. Rendering and preview
inspection never step the live game, and dormant atlas assets still ship in exports.

`docs/reference/vfx-expansion.md` defines shaped births and fixed-tick burst schedules.
Validate newly admitted emitters before sampling. The emission clock advances
only while emitting; preserve its relation to the age clock and legacy sampler
lanes. Preview burst overrides affect startup births, not authored schedules.

`docs/reference/effects-expansion.md` defines point-swept visual collisions, delayed acyclic
sub-emitter delivery, mesh particles, opaque-depth fading and clipped decals.
Save historical particle motion and pending deliveries; never apply particle
impulses or recurse into child updates in the same tick. Decal scratch
must preserve clipping arithmetic/order, first-match receiver selection and validation
errors; retain only requested receiver IDs and keep scratch local to the view. Typed dormant mesh/decal
assets remain dependencies. Renderer projections never alter receiver geometry.

`docs/reference/particle-trails.md` defines CPU per-birth histories in particle state. Sample completed motion, retain birth identities through slot reuse, share the 4,096-point reservation with standalone trails, and drop only new trails on saturation. Pause freezes age, stop drains, restart/destruction clear histories. Keep saved clocks, parent/death consistency and drop/retirement accounting valid without resampling.

`docs/reference/effect-materials.md` binds existing owner surfaces to CPU quads and standalone/attached trails. Preserve dormant asset closure, typed overrides and fixed-tick shader time. Never regroup transparent draws by material; retain zero-alpha geometry for custom fragments, apply soft fade afterward and keep geometry/history unchanged. Effect bindings reject vertex hooks, mesh/compute particles and misleading detached previews.

Stable draw sorting skips temporary sorting storage for ordered
streams and sorts sprites once after appending XY particles. Preserve comparator
fields, total floating-point order and stable ties, including across appended
streams. Unordered data retains the standard stable algorithm; no material regrouping
or scene-reference cache may substitute for painter order.

Particle expansion scratch lends billboard storage to
one view at a time. Clear all live borrowed records before returning empty storage;
release capacity above 2 MiB on return, including errors. Preserve geometry budgets,
validation and transparent ordering. In-place collection reuse is pinned by an
allocation test; never extend a live reference lifetime to reuse capacity.

Environment diagnostics own last-view IDs as typed records
and construct JSON only for readers. Preserve field names, explicit nulls, order
and the existing report-reset/rejected-draw boundary. Drop prior-view strings at
reset and retire empty backing capacity above 2 MiB; do not truncate live reports.

Draw-list selection borrows unchanged projections and
owns only active mesh-LOD replacements until draw encoding finishes. Preserve
source iteration order, original identities, resident fallback and complementary
fades; never retain borrowed scene data between views.

CPU upload staging retains only owned upload values, shared
across sequential views. Clear all logical lengths on every normal success/error;
drop capacity above 2 MiB per lane after each view. Larger valid draws remain
allowed. Never retain scene references or use these diagnostics as save state.

Mesh groups and batches share one interned key per distinct material, and a
group key carries its view-local id. The interner is emptied at recycle once it
holds more than 2 MiB of keys; ids never survive a recycle. Batch growth stops
at the same per-buffer limit. Interning must not change grouping or sort order.

For material-slot reuse, admit the complete view set
before updates; exact live keys keep distinct uniforms and only retired keys with
identical program/texture/encoding identities can donate bindings. Submit each
view before rewriting reused buffers, retain asset/view-texture invalidation and
drop unused retired slots. Borrow entity projections only when no mesh particles
need appending. Work counters describe renderer-local traffic, not FPS or memory.


`docs/reference/soft-trails.md` adds billboard-only opaque intersection fading to standalone and particle-attached ribbons. Preserve zero defaults/source pins, reuse view-local depth and shared alpha/weighted/additive fragments, and request depth only for surviving soft geometry. Never change histories or physics during rendering.

`docs/reference/trails.md` defines bounded fixed-tick point histories and read-only ribbon
presentation. Sample after solved rig and physical movement; controls run before
`features.trails`. World points retain birth positions; local points follow the
owner and need relative target motion. Pausing freezes age; stopping drains;
resuming starts a new strip. Only explicit restart binds changed live sources.
Keep clocks, retained serial suffixes and strip breaks valid on restore. Candidate
previews preserve original guards and validate the complete selected application
before isolation; preview motion never becomes authored component data.

`docs/reference/skeletal2d.md` defines bounded image-driven single-chain preparation and explicit planar bone bindings and weighted Sprite
triangles. Prepare inverse binds from observed authored transforms, never silently
rebind after source edits. Interpolate bone poses before skinning; renderer and
picking share deformed triangles. Sprite retains texture/UV/tint ownership, while
mesh-local meters replace quad size/anchor. Colliders never deform implicitly.
`docs/reference/sprites.md` defines named rectangular frames and fixed-tick sprite clips.
Playback projects into presentation; never overwrite authored Sprite UVs/pivots
with sampled frames. Game clip decisions run before `features.sprite_animation`.
`docs/reference/tilesets.md` defines named level maps, semantic tags and room stamps. The
map owns its generated tilemap and fixed collision components. Prepare the complete
source/projection edit through `engine tiles`; partial projection edits are rejected.
Sprite and map previews retain the original document/catalog guards and run no
game startup. New map ownership requires an otherwise unowned destination entity.
Terrain rules select frames from the same semantic source grid; they do not change
solid flags or tags. Keep rule validation, neighbor resolution and projection in
Rust, shared by runtime and authoring.

`docs/reference/animated-tiles.md` defines shared integer map clocks and one frame
substitution after terrain resolution. Sampled tile frames never overwrite the
authored visual/collision projection. Detached previews omit ownership and
physics; publish the separate complete candidate operations with original guards.

`docs/reference/audio.md` defines deterministic cues, quantized pitch/fractional source phase, bus envelopes, ducking and synchronized
music. Explicit listeners, acoustic boxes and versioned completed-physics queries project occlusion read-only; bounded device DSP never supplies simulation state. Game requests run before `features.audio_mixer`; Web Audio only renders
resolved intent. Voice admission, private variation counters and pending fades
are checkpoint state. Device completion never drives gameplay. Isolated audio
previews retain original guards and never run game startup. Focused `AudioPlugin`
must share source/mixer lifecycle and validation with the full bundle; preserve
full registration order and keep optional physics/device dependencies explicit. Dormant cue assets
remain export dependencies. Game event readers must filter the current tick,
because the engine retains a bounded history rather than clearing events each tick.

`docs/reference/render-resolution.md` defines opt-in primary world sizing and letterbox placement. Keep UI and named-view composition in surface coordinates. Use one resolved viewport for drawing, picking, rays and projection; bars never address world geometry. Preserve the default full-resolution output, candidate admission and recovery policy. Target dimensions are device observations, not simulation state. Optional camera snapping derives an orthographic view-plane grid from the admitted internal height; all primary drawing/pointer queries use that effective camera, while authored camera/physics state stays unchanged. Optional subpixel compensation crops a padded primary target using the snap residual; keep visible dimensions separate from padded allocation dimensions and make public queries agree with the composed image. Camera movement cannot allocate targets. Perspective retains its visible projection with a fixed centered crop; secondary cameras keep their own unsnapped projection.

`docs/reference/unlit-materials.md` defines independent unlit 3D shading and ACES bypass. Preserve default PBR/ACES serialization and pixels. Material factors remain linear; textures retain their declared color spaces. Unlit bypasses received lighting, not alpha/depth/picking or fog/post. Tone bypass does not change accumulation formats, disable exposure/bloom, or claim palette exactness.

`docs/reference/material-outlines.md` defines bounded opaque/cutout outer silhouettes. Validate every style and the admitted owner budget before publication; keep derived IDs and masks out of saves. Use shared alpha/LOD/vertex deformation for the depth/identity prepass, account for optional targets in allocation/recovery, and preserve the no-outline path. Visible nearer opaque geometry occludes edges; blended surfaces render afterward. Width is measured in each view's internal pixels. Outlines never expand geometry or picking.

`docs/architecture/renderer-extensibility.md` defines named camera targets, HDR/post-processing and portable fragment programs. Programs are immutable assets with explicit texture dependencies; component parameter overrides must validate against the program. GPU candidates retain prior resources until successful admission. Prepare target configurations before drawing; never hold a mutable Wasm renderer borrow across an asynchronous device check. Material clocks follow fixed ticks. Fragment/post output cannot change geometry, picking or simulation; bounded vertex programs change presentation geometry only, under their explicit displacement contract. `docs/reference/material-programs.md` defines the shared inspect/prepare/preview operations and original publication guards.

`docs/reference/screen-effects.md` defines ordered read-only color/depth post programs. Keep domains explicit, validate shader bindings before candidate publication, and include post program IDs in declared asset closure. Every pass reads previous color and original normalized opaque depth, never its own output; retain two bounded targets per view across live edits. Effect output remains presentation-only and precedes tone/UI. Preserve the omitted-effects path and exact native/Wasm save semantics.

`docs/reference/particle-billboards.md` defines shared CPU/GPU quad aspect, velocity alignment and capped stretch. Keep camera-dependent orientation out of saved state. Derive instantaneous velocity from the existing trajectory or completed CPU collision motion; moving the owner frame does not add velocity. Respect world-birth versus current-local frames and existing acceleration spaces. Apply authored rotation after alignment, retain it for zero/projected-parallel velocity, and include maximum width/length in conservative bounds. Omission preserves legacy source serialization; mesh particles reject billboard geometry.

`docs/reference/gpu-particles.md` defines compute-only visual particles, with legacy local loops and optional finite local/world-space emission. Keep source pins, integer phases, bounded birth batches and pending requests in saved state, and GPU output transient. World births capture the completed owner transform on the accepted tick; destruction cancels owner batches. Validate serial/drop/retirement accounting on restoration. Texture atlases and bounded lifetime curves derive from particle age; declare texture ownership and reject missing/incompatible images before admission. Reuse imported texture bindings and prepared owner/count buffers. Soft intersections reuse per-view opaque depth; weighted GPU draws join shared accumulation/revealage, count two live triangles per particle against the shared bound, and dispatch compute only once per view. Keep additive effects after resolve. Per-view culling includes lifetime motion, maximum billboard size, composed local transforms and saved world birth frames; uncertain bounds remain visible. Skip only GPU work, never simulation clocks or complete source/asset admission. Count only potentially visible GPU quads toward each view’s weighted bound and preserve buffer residency across camera changes. Birth distributions reuse shared CPU disk/sphere and cone validation; omit default box fields to preserve legacy source pins and random lanes. Bounds include shaped radius and maximum cone speed. WebGL rejects this primitive explicitly.

`docs/reference/instance-rendering.md` defines immutable EINS instance tables and analytic bursts. Keep tables content-addressed and their complete scene counts/ranges checked at content admission, including dormant sets. Prefix reveals change only GPU draw ranges; repeated immutable imports allocate nothing. Burst lists are checkpoint state; transforms, quality caps and buffers are device state. Evaluate integer tick offsets with the shared scalar function, never the float material clock, and never feed presentation samples back to simulation. Palette rows select the atlas row of `docs/reference/toon-materials.md`; outline policies select exact instance/entity identity or exclude the set from silhouette sources. Toon bands and atlas dependencies are validated even while dormant. Palette selection never changes simulation or splits per-instance material batches.

## Networking, streaming and additional systems

`docs/architecture/multiplayer.md` defines authoritative peer input, ownership epochs and predictive reconciliation. Keep tickets outside scenes/checkpoints, reject obsolete generations and simulation identities, and use host transfer for ownership changes. Missing input is neutral; only the server advances authority. Connected Wasm clients cannot also use ordinary local stepping.

`docs/reference/atlas-packing.md` defines read-only generated atlas preparation. Preserve original scene/catalog guards through immutable PNG import and scene apply. Keep frame names, source image bounds, trim/pivot offsets and packed pixel/UV rectangles distinct. Do not rotate, resize, repin recipes or silently create extra pages.

`docs/reference/rig-mapping.md` defines conservative selected-skin mapping proposals. Keep source node indices distinct from palette slots and UUIDs, reject greedy ambiguity resolution, and preserve left/right and mapped-parent consistency. Proposals do not transfer animation or publish scenes; use explicit reviewed retarget and original destination guards.

Private multiplayer uses explicit `ReplicationViewPolicy` and server-selected
interest. Never ship full checkpoints/source to a private-view client. Default
entities remain server-only; reviewed presentation and public asset allowlists are
explicit disclosures. Keep the public client bundle free of server-linked game
defaults. `ViewClient` consumes observations and never restores server authority.

Network world travel uses private views and the composed continuous clock. Keep
prepared projections separate from live client acknowledgement, retain original
world epochs, and activate only after all connected peers admit the destination.
Lease clocks continue while simulation is frozen. Preserve source authority on
failed admission; campaign saves never include tickets or readiness state.

`docs/reference/mesh-lod.md` defines bounded static simplification and streamed immutable
mesh levels. Preserve source frames/materials and explicit reduction receipts.
The base mesh is the always-resident final level; background detail never pauses
or steps simulation. Dither/picking use resident representations, while physics
remains independent. Validate all dormant levels and preserve original scene guards.

`docs/reference/background-regions.md` defines pure typed reduced offscreen models. WorldSession
pins the root policy; only unloaded regions advance on real simulation ticks.
Flush pending time inside candidate entry, preserve session state across archives,
and use explicit revision-guarded loaded handoffs. Never step dormant physics or
perform I/O in model callbacks.

Physical-character expansion uses explicit `engine.character_frame@1` gravity
frames and bounded virtual-mass pushing. Existing world-Y displacement adapters
reject nonidentity frames. Ragdoll balance samples completed external contacts
before physics and applies capped external assistance; it is not joint-muscle
control. Automatic recovery selects authored clips from a saved body orientation;
game policy owns the trigger and root relocation. Preserve pending choices,
sampled inputs and solver continuation. Read-only ragdoll fitting returns a complete
closed group; publish it with original guards, never partial generated entities.

`docs/reference/area-transparency.md` defines four-sample rectangular lighting and weighted transparency. Preserve complete shadow/target capacity checks and prior targets on failed admission. Weighted passes require float blending, bound total submitted transparent triangles and fragment radiance, and never change depth/picking/simulation authority. Additive and XY passes retain their documented order.

`docs/architecture/cloud-progress.md` defines authenticated per-account/game progress CAS and explicit two-sided review. Keep credentials outside saves/scenes, preserve original local and remote guards, retain exact pending request IDs after uncertain outcomes, and never load a runtime as a synchronization side effect.

`docs/reference/runtime-tweens.md` defines bounded runtime property tickets over registered
sequence targets. Preserve captured endpoints, clock progress and incarnation
owners; enforce shared property authority and release on completion/cancellation.
Focused `PropertyTargetsPlugin` registers adapters without their component owners;
`TweenPlugin` reuses the full bundle's ledger, execution and validation. Omit
sequence ordering edges only when sequence playback is absent. Keep custom target
registries immutable before scheduling and preserve full-bundle identity.
`docs/reference/procedural-geometry.md` defines bounded component-owned triangle meshes.
GPU caches are derived; complete candidate geometry validates before publication.
`docs/reference/vertex-programs.md` defines presentation-only local displacement with an
enforced radius. Color/depth/shadows share the hook; picking/collision retain
original geometry and unsupported animation combinations reject explicitly.
`docs/reference/render-textures.md` defines one-way secondary-camera material textures and
bounded UI viewports. Reuse admitted GPU targets; UI mask geometry and view-local
picking share resolved coordinates. Host surfaces belong to their current runtime
and never enter snapshots. `docs/reference/ui-visuals.md` defines inherited geometric masks:
painting and pointer observations share shapes, while layout/focus remain rectangular.
Exclude consumers from producer views and release draw bindings before retiring
target allocations. `docs/reference/gpu-particles.md` defines compute-only visual effects:
saved source/phase inputs are authoritative, GPU buffers never enter saves and
unsupported devices reject rather than choosing a silent fallback.

`docs/reference/contact-motion.md` defines certified separating contact for turns, platforms
and batches, with raw sweeps conservative by default. A complete support-plane
interval certificate is required before skipping contact; retain later re-entry
checks and charge support extrema to the shared budget. Strict penetration never
auto-recovers. Explicit `Recover` uses current boundary geometry, publishes only a
satisfied zero-velocity placement, and retains unresolved results without movement.
Restore validates historical contacts and outcomes without rerunning recovery.

UI focus scopes share Rust routing and navigation across adapters. Scope admission
reads current visibility intent before widget commit; device focus/history remain
transient, and retained controls/scopes pin entity generations. See
[focus scopes](../reference/ui-focus.md).

`docs/reference/ui-drag.md` defines shared single-pointer drag recognition and ordered fixed-tick
semantic input. Keep physical capture transient; source revisions and incarnation
guards reject stale/repeated deliveries. Plugins read producer-owned current-tick
events and own all drop effects. Sample clipping/hits in shared layout; commit
rechecks live declaration, visibility and modal eligibility. Hard load/session
replacement discards old queued device input; it never replays physical capture.

`docs/reference/ui-popups.md` defines anchored UI subtrees and transient delayed tooltips.
Keep logical visibility/modal ownership separate from detached geometry. Rust owns
placement, point-hit eligibility and delay decisions; hosts supply pointer/focus
and monotonic elapsed time. Tooltips never capture input or enter saves. Reset
activation on blur/load, clock reversal and anchor/popup generation or declaration
changes. Manual controls inherit the anchor scope; popup subtrees cannot own focus
scopes or anchor another popup.

## Standalone play launch

`engine play` is a CLI launch adapter over existing export admission. Select the
manifest entry scene unless explicitly overridden. Preserve the selected dev
preview, complete world/asset admission and the player allowlist. `--target web`
defaults to `Project::export` with release publication checks. For a manifest game,
`--profile dev` obtains a verified dev publication without selecting it, pins its
build ID at worker dispatch and verifies the executing worker. It shares export's
world, scene and asset admission. The game worker returns the exact generated
documents and credits, allowed web-file hashes and content-addressed asset IDs.
The launcher verifies the bytes it retains before publishing the URL. Both asset
URLs count toward the existing bounds and share the same in-memory bytes.
SDK workers supporting only the directory operation keep the staged handoff. Native play
admits the same content, bounds and application bindings through the export
worker's staging body against the native factory it just built for `--profile
release` (the default) or `dev`; it builds no Wasm or bindgen output and neither
publishes nor selects a build. The launcher does not watch edits, weaken
verification or add a second simulation.

Native is the default; this launcher currently supports macOS. Reuse the desktop
packager and native player without an authoring bridge. Compile the worker and
player in the profile's own caches (`.engine/target/<profile>` and
`.engine/desktop-target/<host>/<profile>`) with the Cargo invocation of `engine
build` and `engine export --backend native`, so unchanged relaunches compile
nothing. A dev default app ID differs from the release one; an explicit app ID is
used as given. Replace only the recognized owned package at
`.engine/play/native/package`, under a per-project lease held through player exit.
On Unix the player inherits that lease so a terminated launcher cannot expose a
live package to replacement. Refuse unrecognized cache ownership and symlinks;
cleanup failures are errors. Retain only one play package, reuse existing compiler
caches and keep saves outside the package. A default development app ID derives
from the canonical project path; explicit app IDs preserve identity across moves.
Emit `play_started` after spawning; it is not evidence of device readiness.

For `--target web`, reserve the loopback port before building. Only the immutable
export is served, without project APIs or Studio. Remove owned temporary staging
before advertising readiness; cleanup errors are failures. Runtime requests read
bounded retained bytes, never live project files. Browser opening is optional and
its failure leaves a usable URL. Saves use the existing browser origin and scene
identity; changing ports does not migrate them.

## Presentation

Presentation is a step product maintained by dirty rows
(`crates/engine_core/src/on_demand_presentation.rs`): each step recomputes only the
rows whose inputs changed since the previous step (their entity's components, a
spawn, despawn, reparent or recycle, an own or ancestor `Transform`, a matrix-dirty
skin joint or sprite bone, a referenced parent, joint or bone that went bad, a
modifier scope) and publishes every other row unchanged. `presentation_ref()` is
free to read every drawn frame; hosts never cache or rebuild it. A row is a pure
function of those inputs (`EngineWorld::presentation_row`, shared with the full
build), so new row inputs must be registered components or be added to the dirty
rules. All rows and modifiers of a step run into scratch and commit only on
success: a presentation error quarantines its tick with the full build's message
and leaves the last good list. Base rows (before modifiers) are cached apart from
published rows because modifiers are not idempotent; declare a modifier's
`PresentationModifierScope` (`RowLocal`, `Rows { reads }`, gated `World`) at
registration, and remember a `World` modifier re-derives every row whenever it
runs. Scopes, the mode and the receipt never enter the catalog, a checkpoint or a
hash. Debug builds compare every step against the full build and fault with
`presentation cache divergence: <id>`; `PresentationMode::PerTick` is the full
per-tick build, a reference and kill switch.

`platform.toml` bindings are read at export and doctor time, never compiled: they change
`source_hash` and `identities.presentation`, not `identities.simulation`. `platform.json` has one
shape on every host (the `Bindings` fields plus `profile` and `channel`), written by
`engine_cli::export::platform`; see [project doctor](../guides/project-doctor.md#platform) and
[mobile exports](../guides/mobile-exports.md#platform-bindings-playerplatformjson).

`engine platform` (CLI, MCP `engine_platform`, `POST /api/platform`) is read-only over the selected
application: it dispatches to the current worker before any lock (a stale build is `build_not_fresh`,
never rebuilt), refuses `platform_unregistered` unless the installed factory registers the
`engine.platform@1` channel and manifest, and never reads the bundled registry. Only `simulate` steps
the game; the other actions build and restore it. All run in memory and write nothing. Answers are at most 1 MiB, lists 256 rows and schema pages
64 KiB; see [platform services](platform-services.md#agent-discovery).
