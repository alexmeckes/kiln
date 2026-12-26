//! Explicit typed scalar values and scope-owned reversible contributions.
//! Consumers choose when and how to use resolved numbers; this module never
//! writes components, physical intent, animations or other gameplay systems.
use super::*;
use crate::{
    deferred_commands::EntityLifetime,
    scopes::{ScopeCancellation, ScopeId},
};
use std::{fmt, marker::PhantomData};

pub const VALUE_MODIFIERS: &str = "engine.value_modifiers@1";
pub const MAX_SCALAR_KINDS: usize = 32;
pub const MAX_SCALAR_VALUES: usize = 256;
pub const MAX_VALUE_MODIFIERS: usize = 1024;
pub const MAX_MODIFIERS_PER_VALUE: usize = 64;
pub const MAX_VALUE_MODIFIER_BYTES: usize = 1024 * 1024;
/// The common numeric universe is also the engine's JSON transport bound.
/// Saturating every arithmetic operation makes arbitrary removal infallible.
pub const MAX_SCALAR_MAGNITUDE: f64 = MAX_TICK as f64;

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ScalarValueSpec {
    pub base_min: f64,
    pub base_max: f64,
    pub resolved_min: f64,
    pub resolved_max: f64,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ScalarModifier {
    Add { amount: f64 },
    Multiply { factor: f64 },
    Override { value: f64, priority: i32 },
}

/// Scene-local typed instance identity. Removing a value and recreating it,
/// including on the same entity incarnation, always produces a different ID.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields, bound = "")]
pub struct ScalarValueId<K> {
    scene_id: String,
    serial: u64,
    kind: String,
    owner: EntityLifetime,
    #[serde(skip)]
    marker: PhantomData<fn() -> K>,
}
impl<K> Clone for ScalarValueId<K> {
    fn clone(&self) -> Self {
        Self {
            scene_id: self.scene_id.clone(),
            serial: self.serial,
            kind: self.kind.clone(),
            owner: self.owner.clone(),
            marker: PhantomData,
        }
    }
}
impl<K> fmt::Debug for ScalarValueId<K> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ScalarValueId")
            .field("scene_id", &self.scene_id)
            .field("serial", &self.serial)
            .field("kind", &self.kind)
            .field("owner", &self.owner)
            .finish()
    }
}
impl<K> PartialEq for ScalarValueId<K> {
    fn eq(&self, other: &Self) -> bool {
        self.scene_id == other.scene_id
            && self.serial == other.serial
            && self.kind == other.kind
            && self.owner == other.owner
    }
}
impl<K> Eq for ScalarValueId<K> {}
impl<K> ScalarValueId<K> {
    pub fn scene_id(&self) -> &str {
        &self.scene_id
    }
    pub fn serial(&self) -> u64 {
        self.serial
    }
    pub fn kind(&self) -> &str {
        &self.kind
    }
    pub fn owner(&self) -> &EntityLifetime {
        &self.owner
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(deny_unknown_fields)]
pub struct ValueModifierId {
    scene_id: String,
    serial: u64,
}
impl ValueModifierId {
    pub fn scene_id(&self) -> &str {
        &self.scene_id
    }
    pub fn serial(&self) -> u64 {
        self.serial
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ValueModifierObservation {
    pub id: ValueModifierId,
    pub scope: ScopeId,
    pub scope_owner: EntityLifetime,
    pub modifier: ScalarModifier,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ScalarValueObservation {
    pub owner: EntityLifetime,
    pub kind: String,
    pub base: f64,
    pub resolved: f64,
    /// Ascending modifier ID, including contributions hidden by an override.
    pub contributions: Vec<ValueModifierObservation>,
    pub winning_override: Option<ValueModifierId>,
}

#[derive(Clone)]
struct Kind {
    ty: TypeId,
    spec: ScalarValueSpec,
}
#[derive(Clone, Default)]
pub(crate) struct ValueRegistry {
    kinds: BTreeMap<String, Kind>,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ScalarRecord {
    kind: String,
    owner: EntityLifetime,
    base: f64,
    resolved: f64,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ModifierRecord {
    value: u64,
    scope: ScopeId,
    scope_owner: EntityLifetime,
    modifier: ScalarModifier,
}
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Values {
    value_serial: u64,
    modifier_serial: u64,
    values: BTreeMap<u64, ScalarRecord>,
    modifiers: BTreeMap<u64, ModifierRecord>,
}

pub struct ValueModifiersPlugin;
impl Plugin for ValueModifiersPlugin {
    fn build(&self, builder: &mut EngineBuilder) -> Result<(), String> {
        if !builder
            .registry
            .resources
            .contains_key(scopes::OWNERSHIP_SCOPES)
        {
            return Err("ValueModifiersPlugin requires OwnershipScopesPlugin first".into());
        }
        if installed(&builder.registry) {
            return Err("ValueModifiersPlugin is already installed".into());
        }
        builder.register_resource(VALUE_MODIFIERS, Values::default(), validate)?;
        builder.registry.value_modifiers = Some(ValueRegistry::default());
        refresh_descriptor(builder);
        builder.add_resource_gated_restore_validator::<Values>(validate_world);
        Ok(())
    }
}
impl EngineBuilder {
    /// Register immutable numeric semantics for a Rust marker. Names must be
    /// bounded versioned identifiers, for example `game.movement_speed@1`.
    pub fn register_scalar_value<K: Send + Sync + 'static>(
        &mut self,
        name: &str,
        spec: ScalarValueSpec,
    ) -> Result<&mut Self, String> {
        validate_name(name)?;
        let spec = normalize_spec(spec)?;
        let registry = self
            .registry
            .value_modifiers
            .as_mut()
            .ok_or("Install ValueModifiersPlugin first")?;
        if registry.kinds.len() >= MAX_SCALAR_KINDS {
            return Err("Scalar kind capacity exceeded".into());
        }
        if registry.kinds.contains_key(name)
            || registry
                .kinds
                .values()
                .any(|kind| kind.ty == TypeId::of::<K>())
        {
            return Err("Duplicate scalar kind name or Rust marker type".into());
        }
        registry.kinds.insert(
            name.into(),
            Kind {
                ty: TypeId::of::<K>(),
                spec,
            },
        );
        refresh_descriptor(self);
        Ok(self)
    }
}

pub(crate) fn installed(registry: &Registry) -> bool {
    registry.value_modifiers.is_some()
}
fn validate_name(name: &str) -> Result<(), String> {
    let valid = name.len() <= 128
        && name.rsplit_once('@').is_some_and(|(prefix, version)| {
            !prefix.is_empty()
                && prefix
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._:-".contains(&b))
                && !version.is_empty()
                && !version.starts_with('0')
                && version.bytes().all(|b| b.is_ascii_digit())
                && version.parse::<u32>().is_ok_and(|n| n > 0)
        });
    if valid {
        Ok(())
    } else {
        Err(
            "Scalar kind requires a 1..128-byte identifier with a positive canonical @version"
                .into(),
        )
    }
}
fn number(value: f64) -> Result<f64, String> {
    if !value.is_finite() || value.abs() > MAX_SCALAR_MAGNITUDE {
        return Err(
            "Scalar numbers must be finite and within the shared transport magnitude".into(),
        );
    }
    Ok(if value == 0. { 0. } else { value })
}
fn canonical(value: f64) -> bool {
    number(value).is_ok() && value.to_bits() != (-0.0_f64).to_bits()
}
fn normalize_spec(spec: ScalarValueSpec) -> Result<ScalarValueSpec, String> {
    let spec = ScalarValueSpec {
        base_min: number(spec.base_min)?,
        base_max: number(spec.base_max)?,
        resolved_min: number(spec.resolved_min)?,
        resolved_max: number(spec.resolved_max)?,
    };
    if spec.base_min > spec.base_max || spec.resolved_min > spec.resolved_max {
        return Err("Scalar base and resolved bounds must be ordered".into());
    }
    Ok(spec)
}
fn normalize_modifier(modifier: ScalarModifier) -> Result<ScalarModifier, String> {
    Ok(match modifier {
        ScalarModifier::Add { amount } => ScalarModifier::Add {
            amount: number(amount)?,
        },
        ScalarModifier::Multiply { factor } => ScalarModifier::Multiply {
            factor: number(factor)?,
        },
        ScalarModifier::Override { value, priority } => ScalarModifier::Override {
            value: number(value)?,
            priority,
        },
    })
}
fn modifier_is_canonical(modifier: ScalarModifier) -> bool {
    canonical(match modifier {
        ScalarModifier::Add { amount } => amount,
        ScalarModifier::Multiply { factor } => factor,
        ScalarModifier::Override { value, .. } => value,
    })
}
fn valid_owner(owner: &EntityLifetime) -> bool {
    owner.generation <= MAX_TICK && engine_model::is_canonical_uuid(&owner.entity_id)
}
fn validate(values: &Values) -> Result<(), String> {
    if values.value_serial > MAX_TICK
        || values.modifier_serial > MAX_TICK
        || values.values.len() > MAX_SCALAR_VALUES
        || values.modifiers.len() > MAX_VALUE_MODIFIERS
    {
        return Err("Scalar value or modifier capacity/counter exceeded".into());
    }
    if values.values.is_empty() && values.modifiers.is_empty() {
        return Ok(());
    }
    for (id, value) in &values.values {
        if *id == 0
            || *id > values.value_serial
            || !valid_owner(&value.owner)
            || !canonical(value.base)
            || !canonical(value.resolved)
        {
            return Err("Invalid scalar identity, owner or canonical number".into());
        }
        validate_name(&value.kind)?;
    }
    if !values.modifiers.is_empty() {
        let mut counts = std::collections::HashMap::<u64, usize>::new();
        for (id, modifier) in &values.modifiers {
            if *id == 0
                || *id > values.modifier_serial
                || !values.values.contains_key(&modifier.value)
                || !valid_owner(&modifier.scope_owner)
                || !modifier_is_canonical(modifier.modifier)
            {
                return Err("Invalid scalar modifier identity, target or canonical operand".into());
            }
            let count = counts.entry(modifier.value).or_default();
            *count += 1;
            if *count > MAX_MODIFIERS_PER_VALUE {
                return Err("Per-value modifier capacity exceeded".into());
            }
        }
    }
    struct Bounded(usize);
    impl std::io::Write for Bounded {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0 = self
                .0
                .checked_add(bytes.len())
                .filter(|n| *n <= MAX_VALUE_MODIFIER_BYTES)
                .ok_or_else(|| {
                    std::io::Error::other("Scalar value ledger exceeds byte capacity")
                })?;
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    serde_json::to_writer(Bounded(0), values).map_err(|e| e.to_string())
}
fn kind<K: Send + Sync + 'static>(registry: &Registry) -> Result<(&str, &Kind), String> {
    registry
        .value_modifiers
        .as_ref()
        .ok_or("ValueModifiersPlugin is not installed")?
        .kinds
        .iter()
        .find(|(_, kind)| kind.ty == TypeId::of::<K>())
        .map(|(name, kind)| (name.as_str(), kind))
        .ok_or("Unregistered scalar Rust marker type".into())
}
fn saturate(value: f64) -> f64 {
    let value = value.clamp(-MAX_SCALAR_MAGNITUDE, MAX_SCALAR_MAGNITUDE);
    if value == 0. { 0. } else { value }
}
#[inline]
fn clamp_resolved(value: f64, spec: ScalarValueSpec) -> f64 {
    let result = value.clamp(spec.resolved_min, spec.resolved_max);
    if result == 0. { 0. } else { result }
}
/// Stable ordered arithmetic, independent of insertion/removal history. Saturated
/// intermediates are finite: each operand is <=MAX_SCALAR_MAGNITUDE, so even the
/// largest pre-clamp product is far below f64 overflow.
fn resolve(
    value: u64,
    base: f64,
    spec: ScalarValueSpec,
    modifiers: &BTreeMap<u64, ModifierRecord>,
) -> (f64, Option<u64>) {
    if modifiers.is_empty() {
        return (clamp_resolved(base, spec), None);
    }
    let mut result = base;
    let mut multiplies: Vec<f64> = Vec::new();
    let mut winner: Option<(u64, i32, f64)> = None;
    for (&id, modifier) in modifiers {
        if modifier.value != value {
            continue;
        }
        match modifier.modifier {
            ScalarModifier::Add { amount } => {
                result = saturate(result + amount);
            }
            ScalarModifier::Multiply { factor } => {
                multiplies.push(factor);
            }
            ScalarModifier::Override { value, priority } => {
                if winner.is_none_or(|(_, old_priority, _)| priority > old_priority) {
                    winner = Some((id, priority, value));
                }
            }
        }
    }
    if let Some((id, _, override_value)) = winner {
        (clamp_resolved(override_value, spec), Some(id))
    } else {
        for factor in multiplies {
            result = saturate(result * factor);
        }
        (clamp_resolved(result, spec), None)
    }
}
fn resolve_ordered(
    base: f64,
    spec: ScalarValueSpec,
    modifiers: &[(u64, &ModifierRecord)],
) -> (f64, Option<u64>) {
    if modifiers.is_empty() {
        return (clamp_resolved(base, spec), None);
    }
    let mut result = base;
    for (_, modifier) in modifiers {
        if let ScalarModifier::Add { amount } = modifier.modifier {
            result = saturate(result + amount);
        }
    }
    for (_, modifier) in modifiers {
        if let ScalarModifier::Multiply { factor } = modifier.modifier {
            result = saturate(result * factor);
        }
    }
    let mut winner: Option<(u64, i32)> = None;
    for (id, modifier) in modifiers {
        if let ScalarModifier::Override { value, priority } = modifier.modifier
            && winner.is_none_or(|(_, old_priority)| priority > old_priority)
        {
            result = value;
            winner = Some((*id, priority));
        }
    }
    (clamp_resolved(result, spec), winner.map(|(id, _)| id))
}
fn grouped(
    modifiers: &BTreeMap<u64, ModifierRecord>,
) -> std::collections::HashMap<u64, Vec<(u64, &ModifierRecord)>> {
    let mut groups = std::collections::HashMap::<u64, Vec<_>>::new();
    // BTreeMap iteration keeps each target's contributions in global ID order.
    for (id, modifier) in modifiers {
        groups
            .entry(modifier.value)
            .or_default()
            .push((*id, modifier));
    }
    groups
}
fn recompute_one(values: &mut Values, registry: &ValueRegistry, id: u64) {
    if let Some(value) = values.values.get_mut(&id)
        && let Some(kind) = registry.kinds.get(&value.kind)
    {
        value.resolved = resolve(id, value.base, kind.spec, &values.modifiers).0;
    }
}
fn recompute_affected(values: &mut Values, registry: &ValueRegistry, affected: &BTreeSet<u64>) {
    let groups = if values.modifiers.is_empty() {
        std::collections::HashMap::new()
    } else {
        grouped(&values.modifiers)
    };
    for id in affected {
        if let Some(value) = values.values.get_mut(id)
            && let Some(kind) = registry.kinds.get(&value.kind)
        {
            value.resolved = resolve_ordered(
                value.base,
                kind.spec,
                groups.get(id).map(Vec::as_slice).unwrap_or(&[]),
            )
            .0;
        }
    }
}
fn validate_world(world: &EngineWorld) -> Result<(), String> {
    let registry = world
        .registry
        .value_modifiers
        .as_ref()
        .ok_or("Missing scalar registry")?;
    let values = world
        .resource::<Values>()
        .ok_or("Missing scalar value ledger")?;
    validate(values)?;
    if values.values.is_empty() && values.modifiers.is_empty() {
        return Ok(());
    }
    let generation = world
        .resource::<entity_lifecycle::EntityLifecycle>()
        .unwrap()
        .serial;
    let groups = if values.modifiers.is_empty() {
        std::collections::HashMap::new()
    } else {
        grouped(&values.modifiers)
    };
    for (id, value) in &values.values {
        let kind = registry
            .kinds
            .get(&value.kind)
            .ok_or("Saved scalar kind is not registered")?;
        if value.owner.generation > generation
            || value.base < kind.spec.base_min
            || value.base > kind.spec.base_max
            || value.resolved.to_bits()
                != resolve_ordered(
                    value.base,
                    kind.spec,
                    groups.get(id).map(Vec::as_slice).unwrap_or(&[]),
                )
                .0
                .to_bits()
        {
            return Err(
                "Saved scalar base, owner or resolved result differs from its registered contract"
                    .into(),
            );
        }
    }
    for modifier in values.modifiers.values() {
        if modifier.scope_owner.generation > generation {
            return Err("Scalar modifier owner exceeds entity history".into());
        }
        scopes::validate_scope_binding(world, &modifier.scope, &modifier.scope_owner)?;
        if !scopes::scope_is_active(world, &modifier.scope) {
            return Err("Scalar modifier belongs to a closed scope".into());
        }
    }
    // Expired target/scope owners remain exact historical state until a real
    // accepted boundary. Restore never drops contributions or recomputes saves.
    Ok(())
}

impl EngineWorld {
    pub fn create_scalar_value<K: Send + Sync + 'static>(
        &mut self,
        owner: &EntityLifetime,
        base: f64,
    ) -> Result<ScalarValueId<K>, String> {
        let (name, registered) = kind::<K>(&self.registry)?;
        let base = number(base)?;
        if base < registered.spec.base_min || base > registered.spec.base_max {
            return Err("Scalar base is outside its registered bounds".into());
        }
        if self.entity_lifetime(&owner.entity_id).as_ref() != Some(owner) {
            return Err("Scalar target incarnation is not live".into());
        }
        let mut candidate = self.resource::<Values>().unwrap().clone();
        if candidate.values.len() >= MAX_SCALAR_VALUES {
            return Err("Scalar value capacity exceeded".into());
        }
        let serial = candidate
            .value_serial
            .checked_add(1)
            .filter(|n| *n <= MAX_TICK)
            .ok_or("Scalar value serial exhausted")?;
        let id = ScalarValueId {
            scene_id: self.scene_id.clone(),
            serial,
            kind: name.into(),
            owner: owner.clone(),
            marker: PhantomData,
        };
        candidate.value_serial = serial;
        let resolved = clamp_resolved(base, registered.spec);
        candidate.values.insert(
            serial,
            ScalarRecord {
                kind: name.into(),
                owner: owner.clone(),
                base,
                resolved,
            },
        );
        validate(&candidate)?;
        *self.resource_mut::<Values>().unwrap() = candidate;
        Ok(id)
    }
    fn scalar_record<K: Send + Sync + 'static>(
        &self,
        id: &ScalarValueId<K>,
    ) -> Result<Option<&ScalarRecord>, String> {
        let (name, _) = kind::<K>(&self.registry)?;
        if id.scene_id != self.scene_id
            || id.serial == 0
            || id.serial > MAX_TICK
            || !valid_owner(&id.owner)
        {
            return Err("Scalar value ID is malformed or belongs to another scene".into());
        }
        if id.kind != name {
            return Err("Scalar value ID has a different registered Rust marker kind".into());
        }
        let Some(value) = self.resource::<Values>().unwrap().values.get(&id.serial) else {
            return Ok(None);
        };
        if value.kind != name || value.owner != id.owner {
            return Err("Scalar value ID binding differs from its target or kind".into());
        }
        Ok(Some(value))
    }
    /// Reads the cached resolved scalar without cloning its contribution observations.
    pub fn resolved_scalar_value<K: Send + Sync + 'static>(
        &self,
        id: &ScalarValueId<K>,
    ) -> Result<Option<f64>, String> {
        Ok(self.scalar_record(id)?.map(|value| value.resolved))
    }
    pub fn scalar_value<K: Send + Sync + 'static>(
        &self,
        id: &ScalarValueId<K>,
    ) -> Result<Option<ScalarValueObservation>, String> {
        let Some(value) = self.scalar_record(id)? else {
            return Ok(None);
        };
        let values = self.resource::<Values>().unwrap();
        let mut contributions = Vec::new();
        let mut winner: Option<(u64, i32)> = None;
        for (&serial, m) in &values.modifiers {
            if m.value != id.serial {
                continue;
            }
            if let ScalarModifier::Override { priority, .. } = m.modifier
                && winner.is_none_or(|(_, old_priority)| priority > old_priority)
            {
                winner = Some((serial, priority));
            }
            contributions.push(ValueModifierObservation {
                id: ValueModifierId {
                    scene_id: self.scene_id.clone(),
                    serial,
                },
                scope: m.scope.clone(),
                scope_owner: m.scope_owner.clone(),
                modifier: m.modifier,
            });
        }
        Ok(Some(ScalarValueObservation {
            owner: value.owner.clone(),
            kind: value.kind.clone(),
            base: value.base,
            resolved: value.resolved,
            contributions,
            winning_override: winner.map(|(serial, _)| ValueModifierId {
                scene_id: self.scene_id.clone(),
                serial,
            }),
        }))
    }
    pub fn set_scalar_base<K: Send + Sync + 'static>(
        &mut self,
        id: &ScalarValueId<K>,
        base: f64,
    ) -> Result<(), String> {
        let value = self.scalar_record(id)?.ok_or("Scalar value ID is stale")?;
        if self.entity_lifetime(&value.owner.entity_id).as_ref() != Some(&value.owner) {
            return Err("Scalar target incarnation is not live".into());
        }
        let (_, registered) = kind::<K>(&self.registry)?;
        let base = number(base)?;
        if base < registered.spec.base_min || base > registered.spec.base_max {
            return Err("Scalar base is outside its registered bounds".into());
        }
        let mut candidate = self.resource::<Values>().unwrap().clone();
        let value = candidate.values.get_mut(&id.serial).unwrap();
        value.base = base;
        value.resolved = resolve(id.serial, base, registered.spec, &candidate.modifiers).0;
        validate(&candidate)?;
        *self.resource_mut::<Values>().unwrap() = candidate;
        Ok(())
    }
    pub fn remove_scalar_value<K: Send + Sync + 'static>(
        &mut self,
        id: &ScalarValueId<K>,
    ) -> Result<bool, String> {
        if self.scalar_record(id)?.is_none() {
            return Ok(false);
        }
        let values = self.resource_mut::<Values>().unwrap();
        values.values.remove(&id.serial);
        values.modifiers.retain(|_, m| m.value != id.serial);
        Ok(true)
    }
    pub fn add_scoped_value_modifier<K: Send + Sync + 'static>(
        &mut self,
        id: &ScalarValueId<K>,
        scope: &ScopeId,
        modifier: ScalarModifier,
    ) -> Result<ValueModifierId, String> {
        let scope_owner = scopes::require_live_scope(self, scope)?;
        let value = self.scalar_record(id)?.ok_or("Scalar value ID is stale")?;
        if self.entity_lifetime(&value.owner.entity_id).as_ref() != Some(&value.owner) {
            return Err("Scalar target incarnation is not live".into());
        }
        let modifier = normalize_modifier(modifier)?;
        let mut candidate = self.resource::<Values>().unwrap().clone();
        if candidate.modifiers.len() >= MAX_VALUE_MODIFIERS
            || candidate
                .modifiers
                .values()
                .filter(|m| m.value == id.serial)
                .count()
                >= MAX_MODIFIERS_PER_VALUE
        {
            return Err("Scalar modifier capacity exceeded".into());
        }
        let serial = candidate
            .modifier_serial
            .checked_add(1)
            .filter(|n| *n <= MAX_TICK)
            .ok_or("Scalar modifier serial exhausted")?;
        candidate.modifier_serial = serial;
        candidate.modifiers.insert(
            serial,
            ModifierRecord {
                value: id.serial,
                scope: scope.clone(),
                scope_owner,
                modifier,
            },
        );
        recompute_one(
            &mut candidate,
            self.registry.value_modifiers.as_ref().unwrap(),
            id.serial,
        );
        validate(&candidate)?;
        *self.resource_mut::<Values>().unwrap() = candidate;
        Ok(ValueModifierId {
            scene_id: self.scene_id.clone(),
            serial,
        })
    }
    pub fn remove_value_modifier(&mut self, id: &ValueModifierId) -> Result<bool, String> {
        if id.scene_id != self.scene_id || id.serial == 0 || id.serial > MAX_TICK {
            return Err("Scalar modifier ID is malformed or belongs to another scene".into());
        }
        if !installed(&self.registry) {
            return Err("ValueModifiersPlugin is not installed".into());
        }
        if !self
            .resource::<Values>()
            .unwrap()
            .modifiers
            .contains_key(&id.serial)
        {
            return Ok(false);
        }
        let registry = self.registry.value_modifiers.as_ref().unwrap().clone();
        let values = self.resource_mut::<Values>().unwrap();
        let modifier = values.modifiers.remove(&id.serial).unwrap();
        recompute_one(values, &registry, modifier.value);
        Ok(true)
    }
}

pub(crate) fn cancel_scoped(
    world: &mut EngineWorld,
    scopes: &BTreeSet<ScopeId>,
    _: &ScopeCancellation,
) {
    if scopes.is_empty() || !installed(&world.registry) {
        return;
    }
    let affected: BTreeSet<_> = {
        let Some(values) = world.resource::<Values>() else {
            return;
        };
        if values.modifiers.is_empty() {
            return;
        }
        values
            .modifiers
            .values()
            .filter(|m| scopes.contains(&m.scope))
            .map(|m| m.value)
            .collect()
    };
    if affected.is_empty() {
        return;
    }
    let registry = world.registry.value_modifiers.clone().unwrap();
    let values = world.resource_mut::<Values>().unwrap();
    values.modifiers.retain(|_, m| !scopes.contains(&m.scope));
    recompute_affected(values, &registry, &affected);
}
pub(crate) fn has_scope_references(world: &EngineWorld, scopes: &BTreeSet<ScopeId>) -> bool {
    world
        .resource::<Values>()
        .is_some_and(|values| values.modifiers.values().any(|m| scopes.contains(&m.scope)))
}
pub(crate) fn expire(world: &mut EngineWorld) {
    if !installed(&world.registry) {
        return;
    }
    let Some(values) = world.resource::<Values>() else {
        return;
    };
    if values.values.is_empty() {
        return;
    }
    let mut expired: Option<std::collections::HashSet<u64>> = None;
    for (&serial, value) in &values.values {
        if world.entity_lifetime(&value.owner.entity_id).as_ref() != Some(&value.owner) {
            expired
                .get_or_insert_with(std::collections::HashSet::new)
                .insert(serial);
        }
    }
    let Some(expired) = expired else {
        return;
    };
    let values = world.resource_mut::<Values>().unwrap();
    values.values.retain(|serial, _| !expired.contains(serial));
    values
        .modifiers
        .retain(|_, modifier| !expired.contains(&modifier.value));
}
fn contract_descriptor(values: &ValueRegistry) -> Value {
    json!({
        "version":1,"scope":"scene","owner":"target_and_source_scope_incarnations",
        "arithmetic":"ascending_id_adds_to_base_then_ascending_id_multiplies_then_highest_priority_override",
        "override_tie":"lowest_modifier_id","saturation":"each_add_and_multiply_then_registered_final_clamp",
        "max_magnitude":MAX_SCALAR_MAGNITUDE,"zero":"canonical_positive_zero",
        "expiry":"accepted_boundaries_including_pause_before_and_after_deferred_commands",
        "limits":{"kinds":MAX_SCALAR_KINDS,"values":MAX_SCALAR_VALUES,"modifiers":MAX_VALUE_MODIFIERS,
            "per_value":MAX_MODIFIERS_PER_VALUE,"ledger_bytes":MAX_VALUE_MODIFIER_BYTES},
        "kinds":values.kinds.iter().map(|(name, kind)|(name.clone(),kind.spec)).collect::<BTreeMap<_,_>>()
    })
}
fn refresh_descriptor(builder: &mut EngineBuilder) {
    let contract = contract_descriptor(builder.registry.value_modifiers.as_ref().unwrap());
    builder
        .registry
        .resources
        .get_mut(VALUE_MODIFIERS)
        .unwrap()
        .descriptor["value_modifier_contract"] = contract;
}
pub(crate) fn include_catalog(registry: &Registry, catalog: &mut Value) {
    if let Some(values) = &registry.value_modifiers {
        catalog["value_modifiers"] = contract_descriptor(values);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OWNER: &str = "fa610000-0000-4000-8000-000000000001";
    fn owner() -> EntityLifetime {
        EntityLifetime {
            entity_id: OWNER.into(),
            generation: 0,
        }
    }
    fn scope() -> ScopeId {
        serde_json::from_value(
            json!({"scene_id":"fa610000-0000-4000-8000-000000000000","serial":1}),
        )
        .unwrap()
    }
    fn spec() -> ScalarValueSpec {
        ScalarValueSpec {
            base_min: -MAX_SCALAR_MAGNITUDE,
            base_max: MAX_SCALAR_MAGNITUDE,
            resolved_min: -MAX_SCALAR_MAGNITUDE,
            resolved_max: MAX_SCALAR_MAGNITUDE,
        }
    }
    fn modifier(operation: ScalarModifier) -> ModifierRecord {
        ModifierRecord {
            value: 1,
            scope: scope(),
            scope_owner: owner(),
            modifier: operation,
        }
    }
    fn ledger() -> Values {
        Values {
            value_serial: 1,
            modifier_serial: 0,
            values: BTreeMap::from([(
                1,
                ScalarRecord {
                    kind: "fixture.scalar@1".into(),
                    owner: owner(),
                    base: 0.,
                    resolved: 0.,
                },
            )]),
            modifiers: BTreeMap::new(),
        }
    }

    #[test]
    fn operation_stages_and_priority_ties_use_stable_modifier_ids() {
        let mut modifiers = BTreeMap::from([
            (1, modifier(ScalarModifier::Multiply { factor: 2. })),
            (2, modifier(ScalarModifier::Add { amount: 5. })),
            (3, modifier(ScalarModifier::Add { amount: -2. })),
        ]);
        assert_eq!(resolve(1, 10., spec(), &modifiers), (26., None));
        modifiers.insert(
            4,
            modifier(ScalarModifier::Override {
                value: 41.,
                priority: 7,
            }),
        );
        modifiers.insert(
            5,
            modifier(ScalarModifier::Override {
                value: 43.,
                priority: 7,
            }),
        );
        assert_eq!(resolve(1, 10., spec(), &modifiers), (41., Some(4)));
        modifiers.insert(
            6,
            modifier(ScalarModifier::Override {
                value: 99.,
                priority: 8,
            }),
        );
        assert_eq!(resolve(1, 10., spec(), &modifiers), (99., Some(6)));
        modifiers.remove(&6);
        modifiers.remove(&4);
        assert_eq!(resolve(1, 10., spec(), &modifiers), (43., Some(5)));
        modifiers.remove(&5);
        let clamp = ScalarValueSpec {
            resolved_min: 0.,
            resolved_max: 20.,
            ..spec()
        };
        assert_eq!(resolve(1, 10., clamp, &modifiers), (20., None));
    }

    #[test]
    fn every_removal_subset_has_finite_canonical_saturated_resolution() {
        let modifiers = BTreeMap::from([
            (
                1,
                modifier(ScalarModifier::Add {
                    amount: MAX_SCALAR_MAGNITUDE,
                }),
            ),
            (
                2,
                modifier(ScalarModifier::Add {
                    amount: -MAX_SCALAR_MAGNITUDE,
                }),
            ),
            (
                3,
                modifier(ScalarModifier::Multiply {
                    factor: MAX_SCALAR_MAGNITUDE,
                }),
            ),
            (
                4,
                modifier(ScalarModifier::Multiply {
                    factor: -MAX_SCALAR_MAGNITUDE,
                }),
            ),
            (
                5,
                modifier(ScalarModifier::Override {
                    value: 42.,
                    priority: 0,
                }),
            ),
            (6, modifier(ScalarModifier::Multiply { factor: 0. })),
        ]);
        assert_eq!(resolve(1, MAX_SCALAR_MAGNITUDE, spec(), &modifiers).0, 42.);
        for mask in 0..64u64 {
            let selected: BTreeMap<_, _> = modifiers
                .iter()
                .filter(|(id, _)| mask & (1 << (**id - 1)) != 0)
                .map(|(id, modifier)| (*id, modifier.clone()))
                .collect();
            let (resolved, _) = resolve(1, MAX_SCALAR_MAGNITUDE, spec(), &selected);
            assert!(canonical(resolved));
            assert!(resolved.abs() <= MAX_SCALAR_MAGNITUDE);
            let mut forward = modifiers.clone();
            for id in 1..=6 {
                if mask & (1 << (id - 1)) == 0 {
                    forward.remove(&id);
                }
            }
            let mut reverse = modifiers.clone();
            for id in (1..=6).rev() {
                if mask & (1 << (id - 1)) == 0 {
                    reverse.remove(&id);
                }
            }
            assert_eq!(
                resolve(1, MAX_SCALAR_MAGNITUDE, spec(), &forward),
                resolve(1, MAX_SCALAR_MAGNITUDE, spec(), &reverse)
            );
        }
        assert_eq!(saturate(-0.).to_bits(), 0.0_f64.to_bits());
        assert_eq!(
            saturate(MAX_SCALAR_MAGNITUDE * MAX_SCALAR_MAGNITUDE),
            MAX_SCALAR_MAGNITUDE
        );
    }

    #[test]
    fn admission_normalizes_zero_and_saved_negative_zero_is_rejected() {
        let normalized = normalize_spec(ScalarValueSpec {
            base_min: -0.,
            base_max: 1.,
            resolved_min: -0.,
            resolved_max: 1.,
        })
        .unwrap();
        assert_eq!(normalized.base_min.to_bits(), 0.0_f64.to_bits());
        assert_eq!(normalized.resolved_min.to_bits(), 0.0_f64.to_bits());
        for operation in [
            ScalarModifier::Add { amount: -0. },
            ScalarModifier::Multiply { factor: -0. },
            ScalarModifier::Override {
                value: -0.,
                priority: 0,
            },
        ] {
            assert!(modifier_is_canonical(
                normalize_modifier(operation).unwrap()
            ));
            assert!(!modifier_is_canonical(operation));
        }
        assert!(valid_owner(&owner())); // Authored entities start at generation zero.
        let mut values = ledger();
        validate(&values).unwrap();
        values.values.get_mut(&1).unwrap().base = -0.;
        assert!(validate(&values).is_err());
        values.values.get_mut(&1).unwrap().base = 0.;
        values.values.get_mut(&1).unwrap().resolved = -0.;
        assert!(validate(&values).is_err());
        values.values.get_mut(&1).unwrap().resolved = 0.;
        values.modifier_serial = 1;
        values
            .modifiers
            .insert(1, modifier(ScalarModifier::Add { amount: -0. }));
        assert!(validate(&values).is_err());
        for invalid in [
            f64::NAN,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::MAX,
            MAX_SCALAR_MAGNITUDE + 1.,
        ] {
            assert!(number(invalid).is_err());
        }
    }

    #[test]
    fn registration_is_atomic_and_focused_descriptor_shares_the_full_contract() {
        struct First;
        struct Second;
        let mut builder = EngineBuilder::new();
        let before = builder.catalog();
        assert!(ValueModifiersPlugin.build(&mut builder).is_err());
        assert_eq!(builder.catalog(), before);
        scopes::OwnershipScopesPlugin.build(&mut builder).unwrap();
        ValueModifiersPlugin.build(&mut builder).unwrap();
        builder
            .register_scalar_value::<First>("fixture.first@1", spec())
            .unwrap();
        let before = builder.catalog();
        for name in [
            "",
            "unversioned",
            "fixture.first@01",
            "fixture.bad/name@1",
            "fixture.first@0",
        ] {
            assert!(
                builder
                    .register_scalar_value::<Second>(name, spec())
                    .is_err()
            );
            assert_eq!(builder.catalog(), before);
        }
        assert!(
            builder
                .register_scalar_value::<First>("fixture.second@1", spec())
                .is_err()
        );
        assert!(
            builder
                .register_scalar_value::<Second>("fixture.first@1", spec())
                .is_err()
        );
        assert!(
            builder
                .register_scalar_value::<Second>(
                    "fixture.second@1",
                    ScalarValueSpec {
                        base_min: 2.,
                        base_max: 1.,
                        ..spec()
                    }
                )
                .is_err()
        );
        assert_eq!(builder.catalog(), before);
        builder
            .register_scalar_value::<Second>("fixture.second@1", spec())
            .unwrap();
        let catalog = builder.catalog();
        assert_eq!(
            catalog["value_modifiers"],
            catalog["resources"][VALUE_MODIFIERS]["value_modifier_contract"]
        );
        assert_eq!(
            catalog["value_modifiers"]["kinds"]
                .as_object()
                .unwrap()
                .len(),
            2
        );
    }

    #[test]
    fn grouped_and_single_target_resolution_preserve_other_values() {
        struct Marker;
        let mut values = ledger();
        values.value_serial = 2;
        values.values.insert(
            2,
            ScalarRecord {
                kind: "fixture.scalar@1".into(),
                owner: owner(),
                base: 3.,
                resolved: 777.,
            },
        );
        values.modifier_serial = 2;
        values
            .modifiers
            .insert(1, modifier(ScalarModifier::Add { amount: 5. }));
        let mut second = modifier(ScalarModifier::Multiply { factor: 2. });
        second.value = 2;
        values.modifiers.insert(2, second);
        let registry = ValueRegistry {
            kinds: BTreeMap::from([(
                "fixture.scalar@1".into(),
                Kind {
                    ty: TypeId::of::<Marker>(),
                    spec: spec(),
                },
            )]),
        };
        recompute_one(&mut values, &registry, 1);
        assert_eq!(values.values[&1].resolved, 5.);
        assert_eq!(values.values[&2].resolved, 777.);
        recompute_affected(&mut values, &registry, &BTreeSet::from([2]));
        assert_eq!(values.values[&1].resolved, 5.);
        assert_eq!(values.values[&2].resolved, 6.);
        let groups = if values.modifiers.is_empty() {
            std::collections::HashMap::new()
        } else {
            grouped(&values.modifiers)
        };
        for (id, value) in &values.values {
            assert_eq!(
                resolve(*id, value.base, spec(), &values.modifiers),
                resolve_ordered(value.base, spec(), groups.get(id).unwrap())
            );
        }
    }
}
