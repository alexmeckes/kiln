use crate::{
    ActionDescriptor, ClockFields, Material, Mesh, MessageBoundary, ResourceValidator, Shape,
    Sprite, Surface, SystemDescriptor, Transform, atomic_commands, canonical_hash, extensions,
    host_channels, jobs, on_demand_presentation, progress, scopes, system_access,
    validate_wire_numbers, value_modifiers,
};
use bevy_ecs::prelude::{Entity, World as EcsWorld};
use engine_model::ComponentRegistry;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    any::{Any, TypeId},
    collections::BTreeMap,
    sync::Arc,
};

pub(crate) type SnapshotColumnIntoFn = fn(
    &EcsWorld,
    &[Entity],
    Option<Arc<dyn Any + Send + Sync>>,
) -> Option<Arc<dyn Any + Send + Sync>>;
pub(crate) type SnapshotColumnDeltaFn = fn(
    &Arc<dyn Any + Send + Sync>,
    &EcsWorld,
    &[Entity],
    &[u32],
    Option<Arc<dyn Any + Send + Sync>>,
) -> Option<Arc<dyn Any + Send + Sync>>;
pub(crate) type RestoreColumnInPlaceDeltaFn = fn(
    &Arc<dyn Any + Send + Sync>,
    Option<&Arc<dyn Any + Send + Sync>>,
    Option<&[u32]>,
    &mut EcsWorld,
    &[Entity],
    &mut Vec<u32>,
) -> bool;
pub(crate) type ValidateTypedStreamingFn =
    fn(
        &EcsWorld,
        Entity,
        &ComponentRegistry,
        &str,
    ) -> Result<Option<Vec<engine_model::Diagnostic>>, String>;
pub(crate) type CheckWireTypedFn =
    fn(&EcsWorld, Entity, &str) -> Result<canonical_hash::InsertWireStatus, String>;
pub(crate) type ValidateTypedOnlyFn =
    fn(&EcsWorld, Entity, &ComponentRegistry, &str) -> Option<Vec<engine_model::Diagnostic>>;
pub(crate) type ResourceReadPointersFn =
    fn(&dyn Any, &[&str]) -> Result<Vec<Option<Value>>, String>;

#[derive(Clone)]
pub(crate) struct ComponentBinding {
    pub(crate) ty: TypeId,
    pub(crate) normalize: fn(Value) -> Result<Value, String>,
    pub(crate) insert: fn(&mut EcsWorld, Entity, Value) -> Result<(), String>,
    pub(crate) copy: fn(&EcsWorld, Entity, &mut EcsWorld, Entity),
    pub(crate) snapshot_column_into: SnapshotColumnIntoFn,
    pub(crate) snapshot_column_delta: SnapshotColumnDeltaFn,
    pub(crate) restore_column_in_place_delta: RestoreColumnInPlaceDeltaFn,
    pub(crate) restore_column_insert: fn(&dyn Any, &mut EcsWorld, &[Entity]),
    pub(crate) encode: fn(&EcsWorld, Entity) -> Result<Option<Value>, String>,
    pub(crate) encode_checked: fn(&EcsWorld, Entity, &str) -> Result<Option<Value>, String>,
    pub(crate) check_wire: fn(&EcsWorld, Entity, &str) -> Result<(), String>,
    pub(crate) check_wire_typed: CheckWireTypedFn,
    pub(crate) can_validate_typed: fn(&ComponentRegistry, &str) -> bool,
    pub(crate) validate_typed_only: ValidateTypedOnlyFn,
    pub(crate) validate_typed_streaming: ValidateTypedStreamingFn,
    pub(crate) read: for<'world> fn(&'world EcsWorld, Entity) -> Option<&'world (dyn Any + Sync)>,
    pub(crate) read_ref:
        for<'world> fn(bevy_ecs::world::EntityRef<'world>) -> Option<&'world (dyn Any + Sync)>,
    pub(crate) runtime_eligible: Option<RuntimeComponentBinding>,
    pub(crate) stream_hash: Option<canonical_hash::state::ComponentWriter>,
    pub(crate) trusted_decode: bool,
}

#[inline]
pub(crate) fn is_valid_builtin_transform(t: &Transform) -> bool {
    let [tx, ty, tz] = [
        f64::from(t.translation[0]),
        f64::from(t.translation[1]),
        f64::from(t.translation[2]),
    ];
    let [sx, sy, sz] = [
        f64::from(t.scale[0]),
        f64::from(t.scale[1]),
        f64::from(t.scale[2]),
    ];
    let [rx, ry, rz, rw] = [
        f64::from(t.rotation[0]),
        f64::from(t.rotation[1]),
        f64::from(t.rotation[2]),
        f64::from(t.rotation[3]),
    ];
    let norm_sq = ((rx * rx + ry * ry) + rz * rz) + rw * rw;
    (-100_000.0..=100_000.0).contains(&tx)
        && (-100_000.0..=100_000.0).contains(&ty)
        && (-100_000.0..=100_000.0).contains(&tz)
        && (0.001..=1000.0).contains(&sx)
        && (0.001..=1000.0).contains(&sy)
        && (0.001..=1000.0).contains(&sz)
        && (norm_sq - 1.0).abs() <= 0.001
}

#[inline]
pub(crate) fn is_valid_builtin_sprite<'a>(
    s: &'a Sprite,
    last_valid_texture: &mut Option<&'a str>,
) -> bool {
    let [r, g, b, a] = s.tint;
    let [w, h] = s.size;
    let [ax, ay] = s.anchor;
    let [u0, v0, u1, v1] = s.uv_rect;
    let tex_str = s.texture.as_str();
    let tex_ok = last_valid_texture.is_some_and(|prev| prev == tex_str)
        || engine_model::is_lowercase_sha256(tex_str);
    if tex_ok
        && (0.0..=engine_model::MAX_SPRITE_TINT_RGB).contains(&r)
        && (0.0..=engine_model::MAX_SPRITE_TINT_RGB).contains(&g)
        && (0.0..=engine_model::MAX_SPRITE_TINT_RGB).contains(&b)
        && (0.0..=1.0).contains(&a)
        && (-32768..=32767).contains(&s.layer)
        && (s.filter == "nearest" || (!s.pixel_scale && s.filter == "linear"))
        && (0.001..=1000.0).contains(&w)
        && (0.001..=1000.0).contains(&h)
        && (0.0..=1.0).contains(&ax)
        && (0.0..=1.0).contains(&ay)
        && (0.0..=1.0).contains(&u0)
        && (0.0..=1.0).contains(&v0)
        && (0.0..=1.0).contains(&u1)
        && (0.0..=1.0).contains(&v1)
        && u0 < u1
        && v0 < v1
    {
        *last_valid_texture = Some(tex_str);
        true
    } else {
        false
    }
}

#[inline]
pub(crate) fn is_valid_builtin_shape(s: &Shape) -> bool {
    let [r, g, b] = s.color;
    matches!(
        s.kind.as_str(),
        "box" | "sphere" | "capsule" | "cylinder" | "ring"
    ) && (0.0..=1.0).contains(&r)
        && (0.0..=1.0).contains(&g)
        && (0.0..=1.0).contains(&b)
}

#[inline]
pub(crate) fn is_valid_builtin_surface<'a>(
    s: &'a Surface,
    last_valid_program: &mut Option<&'a str>,
) -> bool {
    let program = s.0.program.as_str();
    let program_ok = last_valid_program.is_some_and(|prev| prev == program)
        || engine_model::is_lowercase_sha256(program);
    if !program_ok || s.0.parameters.len() > engine_model::MAX_SURFACE_PARAMETERS {
        return false;
    }
    let valid_scalar = |v: &serde_json::Value| {
        v.as_f64()
            .is_some_and(|f| f.is_finite() && f.abs() <= 10_000.0)
    };
    for (name, value) in &s.0.parameters {
        let bytes = name.as_bytes();
        if bytes.is_empty()
            || bytes.len() > 32
            || !bytes[0].is_ascii_alphabetic()
            || !bytes
                .iter()
                .all(|b| b.is_ascii_alphanumeric() || *b == b'_')
        {
            return false;
        }
        let value_ok = valid_scalar(value)
            || value
                .as_array()
                .is_some_and(|a| (2..=4).contains(&a.len()) && a.iter().all(valid_scalar));
        if !value_ok {
            return false;
        }
    }
    *last_valid_program = Some(program);
    true
}

#[inline]
pub(crate) fn is_valid_builtin_mesh<'a>(
    m: &'a Mesh,
    last_valid_mesh: &mut Option<&'a str>,
) -> bool {
    if !m.node_index.is_none_or(|index| index < 2048) {
        return false;
    }
    let asset = m.asset.as_str();
    let asset_ok = last_valid_mesh.is_some_and(|prev| prev == asset)
        || engine_model::is_lowercase_sha256(asset);
    if asset_ok {
        *last_valid_mesh = Some(asset);
        true
    } else {
        false
    }
}

/// Fast zero-alloc check for valid non-toon/non-outline/default-UV-transform `Material`.
/// Returns `Some((asset_visits, asset_references))` matching `validate_live_material_assets`
/// identically when valid, or `None` to fall through to `validate_live_material`.
#[inline]
pub(crate) fn is_valid_builtin_material<'a>(
    m: &'a Material,
    last_valid_texture: &mut Option<&'a str>,
) -> Option<(usize, usize)> {
    if m.shading == engine_model::MaterialShading::Toon
        || m.toon.is_some()
        || m.outline.is_some()
        || m.texture_transforms != engine_model::MaterialTextureTransforms::default()
    {
        return None;
    }
    let [r, g, b] = m.color;
    let [er, eg, eb] = m.emissive;
    let [u, v] = m.uv_scroll;
    if !(0.0..=1.0).contains(&r)
        || !(0.0..=1.0).contains(&g)
        || !(0.0..=1.0).contains(&b)
        || !(0.0..=100.0).contains(&er)
        || !(0.0..=100.0).contains(&eg)
        || !(0.0..=100.0).contains(&eb)
        || !(0.0..=1.0).contains(&m.roughness)
        || !(0.0..=1.0).contains(&m.metallic)
        || !(0.0..=1.0).contains(&m.opacity)
        || !(0.0..=1.0).contains(&m.alpha_cutoff)
        || !(0.0..=16.0).contains(&m.normal_scale)
        || !(0.0..=1.0).contains(&m.occlusion_strength)
        || !(0.0..=1.0).contains(&m.clearcoat)
        || !(0.0..=1.0).contains(&m.clearcoat_roughness)
        || !(0.0..=1.0).contains(&m.sheen)
        || !(0.0..=1.0).contains(&m.sheen_roughness)
        || !(0.0..=4.0).contains(&m.rim)
        || !(0.0..=1.0).contains(&m.translucency)
        || !(0.0..=1.0).contains(&m.transmission)
        || !(1.0..=2.5).contains(&m.ior)
        || !(-100.0..=100.0).contains(&u)
        || !(-100.0..=100.0).contains(&v)
    {
        return None;
    }
    let mut refs = 0usize;
    for tex in [
        &m.color_texture,
        &m.emissive_texture,
        &m.metallic_roughness_texture,
        &m.normal_texture,
        &m.occlusion_texture,
    ] {
        if let Some(id) = tex.as_deref() {
            let ok = last_valid_texture.is_some_and(|prev| prev == id)
                || engine_model::is_lowercase_sha256(id);
            if !ok {
                return None;
            }
            *last_valid_texture = Some(id);
            refs += 1;
        }
    }
    // 6 asset reference declarations: 5 optional texture fields + optional toon.palette (absent).
    // Each absent optional field consumes 1 visit; each present texture consumes 2 visits + 1 ref.
    Some((6 + refs, refs))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum FastLiveKind {
    Generic,
    BuiltinTransform,
    BuiltinShape,
    BuiltinSprite,
    BuiltinSurface,
    BuiltinPresentation,
    BuiltinMaterial,
    BuiltinMesh,
}

#[derive(Clone)]
pub(crate) struct RuntimeComponentBinding {
    pub(crate) registration: engine_model::RuntimeComponentRegistration,
    pub(crate) eligible: RuntimeComponentEligibility,
    pub(crate) hash: Option<canonical_hash::state::ComponentWriter>,
    pub(crate) fast_kind: FastLiveKind,
}
pub(crate) type RuntimeComponentEligibility = Arc<dyn Fn(&dyn Any) -> bool + Send + Sync>;

/// Scene resources are rebuilt on entry. Session resources explicitly opt into
/// carrying portable, typed domain state between independently constructed worlds.
/// Session scope does not make scene-local entity IDs or backend handles portable.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ResourceScope {
    #[default]
    Scene,
    Session,
}

#[derive(Clone)]
pub(crate) struct RuntimeResourceHash {
    pub(crate) eligible: RuntimeComponentEligibility,
    pub(crate) writer: canonical_hash::state::ResourceWriter,
}

pub(crate) type ResourceCheckedEncoder = fn(&dyn Any, &str) -> Result<Value, String>;

#[derive(Clone)]
pub(crate) struct ResourceBinding {
    pub(crate) ty: TypeId,
    pub(crate) scope: ResourceScope,
    pub(crate) descriptor: Value,
    pub(crate) initial: Arc<dyn Fn() -> Box<dyn Any + Send + Sync> + Send + Sync>,
    pub(crate) clone: fn(&dyn Any) -> Box<dyn Any + Send + Sync>,
    pub(crate) clone_arc: fn(&dyn Any) -> Arc<dyn Any + Send + Sync>,
    pub(crate) clone_into: fn(&dyn Any, &mut dyn Any),
    pub(crate) decode: fn(&Value) -> Result<Box<dyn Any + Send + Sync>, String>,
    pub(crate) encode: fn(&dyn Any) -> Result<Value, String>,
    pub(crate) encode_checked: Option<ResourceCheckedEncoder>,
    pub(crate) read_pointers: ResourceReadPointersFn,
    pub(crate) validate: ResourceValidator,
    pub(crate) hash: Option<RuntimeResourceHash>,
    pub(crate) stream_hash: Option<canonical_hash::state::ResourceWriter>,
    pub(crate) stream_hash_matches_checked: bool,
}

impl ResourceBinding {
    pub(crate) fn encode_checked(&self, name: &str, resource: &dyn Any) -> Result<Value, String> {
        if let Some(fast) = self.encode_checked {
            return fast(resource, name);
        }
        let value = (self.encode)(resource)?;
        validate_wire_numbers(&value).map_err(|error| format!("Resource {name}: {error}"))?;
        // Reject non-roundtrippable serde output, such as an unguarded NaN
        // encoded as null for a required floating-point field.
        (self.decode)(&value)?;
        Ok(value)
    }
}

pub(crate) type SceneValidatorDirtyCheck =
    Arc<dyn Fn(&crate::EngineWorld, crate::EntityHandle) -> bool + Send + Sync>;

/// Trusted O(dirty) live guard paired with a watched scene validator's registration identity.
///
/// When topology is unchanged and ONLY components in `covered_components` mutated on dirty
/// entities, `WorldValidationCache` invokes `check_dirty_entity(world, handle)` for each dirty
/// entity instead of running an O(N) full scene validator scan. Returning `false` falls back
/// to the scene validator / full validation so diagnostics remain 100% bit-identical.
#[derive(Clone)]
pub(crate) struct SceneValidatorLiveGuard {
    pub(crate) identity: Arc<()>,
    pub(crate) covered_components: Vec<String>,
    pub(crate) check_dirty_entity: SceneValidatorDirtyCheck,
}

pub(crate) mod epoch_flags {
    pub(crate) const ASSET_REF: u8 = 1 << 0;
    pub(crate) const UI: u8 = 1 << 1;
    pub(crate) const AUDIO: u8 = 1 << 2;
    pub(crate) const INPUT_MAP: u8 = 1 << 3;
    pub(crate) const PERSISTENT: u8 = 1 << 4;
    pub(crate) const PARTICLE_TRAIL: u8 = 1 << 5;
    pub(crate) const PHYSICS3D: u8 = 1 << 6;
    pub(crate) const PHYSICS2D: u8 = 1 << 7;
}

/// Optional O(1) epoch gate attached to a pure restore validator.
/// When `(world_instance_id, world_swap_epoch, read_epoch(world))` matches the
/// stamp from the previous successful run of that validator, the callback is
/// skipped in O(1) during steady-state full validation steps.
pub(crate) type RestoreValidatorGate = Arc<dyn Fn(&crate::EngineWorld) -> u64 + Send + Sync>;

#[derive(Clone)]
pub(crate) struct Registry {
    pub(crate) atomic_commands: Option<atomic_commands::AtomicRegistry>,
    pub(crate) runtime_jobs: Option<jobs::JobRegistry>,
    pub(crate) value_modifiers: Option<value_modifiers::ValueRegistry>,
    pub(crate) message_boundaries: Vec<MessageBoundary>,
    pub(crate) scope_message_cancellations: Vec<scopes::MessageCancellation>,
    pub(crate) scope_message_references: Vec<scopes::MessageReferences>,
    pub(crate) application_identity: Option<String>,
    pub(crate) model: ComponentRegistry,
    pub(crate) scene_validator_guards: BTreeMap<String, SceneValidatorLiveGuard>,
    pub(crate) components: BTreeMap<String, ComponentBinding>,
    pub(crate) reuse_restore_projection: bool,
    pub(crate) resources: BTreeMap<String, ResourceBinding>,
    // Derived lookup indexes only. Catalogs, snapshots and callbacks retain the
    // ordered name maps; a Rust type can have exactly one registered name.
    pub(crate) component_names_by_type: BTreeMap<TypeId, String>,
    pub(crate) resource_names_by_type: BTreeMap<TypeId, String>,
    /// O(1) dense slot indices parallel to `resources` (populated in `EngineBuilder::prepare_engine`).
    pub(crate) resource_indices_by_type: FastMap<TypeId, usize>,
    pub(crate) resource_indices_by_name: FastMap<String, usize>,
    /// O(1) precomputed fine-grained dirty-epoch masks (populated in `EngineBuilder::prepare_engine`).
    pub(crate) component_epoch_flags_by_type: FastMap<TypeId, u8>,
    pub(crate) resource_epoch_flags_by_slot: Vec<u8>,
    pub(crate) actions: BTreeMap<String, ActionDescriptor>,
    pub(crate) presentation_modifiers: BTreeMap<String, on_demand_presentation::ScopedModifier>,
    pub(crate) progress: Option<progress::ProgressContract>,
    pub(crate) durable_sections: Vec<progress::DurableSection>,
    pub(crate) component_clocks: BTreeMap<String, ClockFields>,
    pub(crate) resource_clocks: BTreeMap<String, ClockFields>,
    pub(crate) extensions: BTreeMap<String, extensions::ExtensionBinding>,
    pub(crate) internal_hooks: BTreeMap<TypeId, Arc<dyn Any + Send + Sync>>,
    pub(crate) big_numbers: bool,
    pub(crate) host_channels: host_channels::HostChannels,
}
#[derive(Clone)]
pub(crate) struct RegisteredSystem {
    pub(crate) descriptor: SystemDescriptor,
    pub(crate) run: system_access::SystemRunner,
    pub(crate) access: Option<Arc<system_access::AccessIndex>>,
}

pub(crate) struct EntityMeta {
    pub(crate) label: String,
    pub(crate) parent: Option<String>,
    pub(crate) entity: Entity,
    pub(crate) canonical_uuid: bool,
    pub(crate) label_valid: bool,
}

pub(crate) fn is_valid_label(label: &str) -> bool {
    let mut diagnostics = Vec::new();
    engine_model::validate_label(label, "", &mut diagnostics);
    diagnostics.is_empty()
}

/// Fast deterministic 64-bit hasher for internal O(1) point-lookup maps (`entity_index`,
/// `presentation_entity_versions`, hierarchy caches). Never iterated for deterministic output.
#[derive(Clone, Copy, Default)]
pub(crate) struct FastStrBuildHasher;

pub(crate) struct FastStrHasher(u64);

impl std::hash::BuildHasher for FastStrBuildHasher {
    type Hasher = FastStrHasher;
    #[inline]
    fn build_hasher(&self) -> Self::Hasher {
        FastStrHasher(0)
    }
}

impl std::hash::Hasher for FastStrHasher {
    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }
    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        const K: u64 = 0x517c_c1b7_2722_0a95;
        let mut hash = self.0;
        let (chunks, remainder) = bytes.as_chunks::<8>();
        for &chunk in chunks {
            let word = u64::from_le_bytes(chunk);
            hash = (hash.rotate_left(5) ^ word).wrapping_mul(K);
        }
        for &b in remainder {
            hash = (hash.rotate_left(5) ^ u64::from(b)).wrapping_mul(K);
        }
        self.0 = hash;
    }
    #[inline]
    fn write_u8(&mut self, i: u8) {
        const K: u64 = 0x517c_c1b7_2722_0a95;
        self.0 = (self.0.rotate_left(5) ^ u64::from(i)).wrapping_mul(K);
    }
    #[inline]
    fn write_u32(&mut self, i: u32) {
        const K: u64 = 0x517c_c1b7_2722_0a95;
        self.0 = (self.0.rotate_left(5) ^ u64::from(i)).wrapping_mul(K);
    }
    #[inline]
    fn write_u64(&mut self, i: u64) {
        const K: u64 = 0x517c_c1b7_2722_0a95;
        self.0 = (self.0.rotate_left(5) ^ i).wrapping_mul(K);
    }
    #[inline]
    fn write_u128(&mut self, i: u128) {
        const K: u64 = 0x517c_c1b7_2722_0a95;
        let lo = i as u64;
        let hi = (i >> 64) as u64;
        let h = (self.0.rotate_left(5) ^ lo).wrapping_mul(K);
        self.0 = (h.rotate_left(5) ^ hi).wrapping_mul(K);
    }
    #[inline]
    fn write_usize(&mut self, i: usize) {
        self.write_u64(i as u64);
    }
}

pub(crate) type FastMap<K, V> = std::collections::HashMap<K, V, FastStrBuildHasher>;
pub(crate) type FastSet<K> = std::collections::HashSet<K, FastStrBuildHasher>;
