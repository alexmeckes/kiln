# Typed entity relationships

`engine_core::relationships` provides bounded, scene-local directed edges between
live entity incarnations. Use a distinct Rust type implementing `Relationship`
with a versioned `NAME`, then call
`builder.register_relationship::<Follows>(RelationshipConfig { ... })`.
Registration is opt-in, executes no startup and adds no scheduled system. Its
policies and bounds appear in the resource's `relationship_contract` and the
kind's extension descriptor, and participate in runtime catalog identity.

```rust,ignore
use engine_core::relationships::{Relationship, RelationshipConfig};
struct Follows;
impl Relationship for Follows {
    const NAME: &'static str = "game.follows@1";
}
builder.register_relationship::<Follows>(RelationshipConfig::default())?;
// Inside a system or edited_candidate closure:
let source = world.entity_lifetime(source_uuid).ok_or("Missing source")?;
let target = world.entity_lifetime(target_uuid).ok_or("Missing target")?;
world.add_relationship::<Follows>(&source, &target)?;
let targets = world.relationship_targets::<Follows>(&source)?;
let sources = world.relationship_sources::<Follows>(&target)?;
world.remove_relationship::<Follows>(&source, &target)?;
```

Capture `EntityLifetime` when starting work. Add, remove and indexed queries
reject expired endpoint tickets. A later entity with the same UUID never revives
an old edge or makes an old ticket usable. Adding an existing pair returns
`false`; removing a missing live pair returns `false`. These no-ops do not mutate
the resource. `relationships::<T>()` returns a complete edge observation, ordered
by source UUID and then target UUID. Forward and reverse queries use derived
indexes and return target/source lifetimes in UUID order. Self edges and cycles
are permitted. Relationships imply no hierarchy, transform inheritance, activation,
physics authority or game-specific ownership.

`RelationshipConfig` bounds total edges, targets per source and sources per target
for each kind. Each bound is positive, and a cardinality cannot exceed its kind's
edge capacity. Limits are 16 kinds, 1024 edges per kind, 4096 edges across kinds,
and 512 KiB of serialized relationship state. Capacity failure leaves all edges
and indexes unchanged; results are never truncated. Every kind has independent
cardinality and endpoint deletion policies.

`on_source_delete` and `on_target_delete` explicitly choose `Drop` or `Reject`.
Drop removes incident edges on committed deletion. Reject prevents deletion while
an incident edge exists, including when both endpoints would be removed. Remove
those edges explicitly to release the restriction. There is no automatic entity
cascade. Policies apply to the complete original subtree for direct `despawn`,
atomic entity batches and deferred structural commands. Every kind is preflighted
before any entity or relationship mutation, so one rejecting kind preserves drop
edges in all other kinds. A failed component decode or scene validation also
preserves the graph. Deferred admission checks current policies, and execution
rechecks them: newly added edges can reject an already queued removal.

The private scene resource `engine.relationships@1` checkpoints canonical edges
and registered configurations. It does not transfer between worlds as a session
resource, and entity-only transfers do not copy edges. Restore rebuilds indexes
from the canonical edge list. It rejects duplicate or unsorted edges, unknown
index fields, invalid bounds, changed kind/configuration inventory, missing live
endpoints and mismatched generations. It never reconnects saved UUIDs to current
incarnations. Ordinary full-world checkpoints retain the graph and exact future
continuation. Game plugins own any desired cross-scene rebinding or historical
relationship records; historical UUID provenance is separate from these live
edges.

Run `cargo test -p engine_core --test relationships --locked` for indexed queries,
cardinality/size policies, atomic direct/batch deletion, stale incarnations,
checkpoint/index restoration, malformed resources and deferred policy conflicts.
