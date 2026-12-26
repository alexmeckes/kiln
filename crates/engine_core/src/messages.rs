//! Bounded typed next-boundary messages. Channels retain data until every live
//! subscriber acknowledges it; the diagnostic GameEvent ring is unrelated.
use super::*;
use crate::deferred_commands::EntityLifetime;

pub const MAX_CHANNELS: usize = 16;
pub const MAX_MESSAGES: usize = 128;
pub const MAX_SUBSCRIPTIONS: usize = 64;
pub const MAX_PAYLOAD_BYTES: usize = 4096;
const MAX_CHANNEL_BYTES: usize = 512 * 1024;

/// Version NAME whenever payload semantics change. Payload entity IDs are
/// provenance; only explicit subscription owners participate in lifetime cleanup.
pub trait Message: Clone + Serialize + DeserializeOwned + Send + Sync + 'static {
    const NAME: &'static str;
    fn validate(&self) -> Result<(), String>;
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SubscriptionId(u64);
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Delivery<T> {
    pub sequence: u64,
    pub payload: T,
    boundary: u64,
    #[serde(skip)]
    validated: std::sync::OnceLock<()>,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Subscription {
    owner: Option<EntityLifetime>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    scope: Option<crate::scopes::ScopeId>,
    cursor: u64,
    paused: bool,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Channel<T> {
    boundary: u64,
    serial: u64,
    subscription_serial: u64,
    messages: Vec<Delivery<T>>,
    subscriptions: BTreeMap<SubscriptionId, Subscription>,
}
impl<T> Default for Channel<T> {
    fn default() -> Self {
        Self {
            boundary: 0,
            serial: 0,
            subscription_serial: 0,
            messages: vec![],
            subscriptions: BTreeMap::new(),
        }
    }
}
fn payload<T: Message>(value: &T) -> Result<T, String> {
    value.validate()?;
    let wire = serde_json::to_value(value).map_err(|e| e.to_string())?;
    validate_wire_numbers(&wire)?;
    if crate::canonical_hash::json_byte_len(&wire)? > MAX_PAYLOAD_BYTES {
        return Err("Message payload exceeds 4 KiB".into());
    }
    let normalized = T::deserialize(&wire).map_err(|e| e.to_string())?;
    normalized.validate()?;
    Ok(normalized)
}
// Build a complete detached channel using the same admission checks as ordinary
// publication. Atomic commands stage this before publishing any of their effects.
fn prepare_publication<T: Message>(
    c: &Channel<T>,
    values: &[T],
) -> Result<(Channel<T>, Vec<u64>), String> {
    if values.is_empty() {
        return Ok((c.clone(), vec![]));
    }
    if c.subscriptions.is_empty() {
        return Err("Message has no subscribers".into());
    }
    let mut candidate = c.clone();
    prune(&mut candidate);
    if values.len() > MAX_MESSAGES - candidate.messages.len() {
        return Err("Message channel full; acknowledge or unsubscribe".into());
    }
    let serial = c
        .serial
        .checked_add(values.len() as u64)
        .filter(|n| *n <= MAX_TICK)
        .ok_or("Message sequence exhausted")?;
    let due = c
        .boundary
        .checked_add(1)
        .filter(|n| *n <= MAX_TICK)
        .ok_or("Message boundary exhausted")?;
    let mut sequences = Vec::with_capacity(values.len());
    for (offset, value) in values.iter().enumerate() {
        let sequence = c.serial + offset as u64 + 1;
        candidate.messages.push(Delivery {
            sequence,
            payload: payload(value)?,
            boundary: due,
            validated: std::sync::OnceLock::from(()),
        });
        sequences.push(sequence);
    }
    candidate.serial = serial;
    validate(&candidate)?;
    Ok((candidate, sequences))
}

pub(crate) fn atomic_adapter<T: Message>() -> crate::atomic_commands::AtomicMessageAdapter {
    crate::atomic_commands::AtomicMessageAdapter {
        ty: TypeId::of::<Channel<T>>(),
        payload_ty: TypeId::of::<T>(),
        normalize: |wire| {
            let value: T = serde_json::from_value(wire).map_err(|e| e.to_string())?;
            serde_json::to_value(payload(&value)?).map_err(|e| e.to_string())
        },
        prepare: |world, wires| {
            let channel = world
                .resource::<Channel<T>>()
                .ok_or("Unregistered message type")?;
            let values = wires
                .iter()
                .cloned()
                .map(|wire| serde_json::from_value::<T>(wire).map_err(|e| e.to_string()))
                .collect::<Result<Vec<_>, _>>()?;
            let (candidate, _) = prepare_publication(channel, &values)?;
            Ok(Box::new(candidate))
        },
    }
}

fn validate<T: Message>(c: &Channel<T>) -> Result<(), String> {
    if c.boundary > MAX_TICK
        || c.serial > MAX_TICK
        || c.subscription_serial > MAX_TICK
        || c.messages.len() > MAX_MESSAGES
        || c.subscriptions.len() > MAX_SUBSCRIPTIONS
        || crate::canonical_hash::json_byte_len(c)? > MAX_CHANNEL_BYTES
    {
        return Err("Message channel exceeds bounds".into());
    }
    let mut previous = 0;
    let mut previous_boundary = 0;
    for m in &c.messages {
        if m.sequence == 0
            || m.sequence <= previous
            || m.sequence > c.serial
            || m.boundary == 0
            || m.boundary > MAX_TICK
            || m.boundary > c.boundary.saturating_add(1)
            || m.boundary < previous_boundary
        {
            return Err("Invalid message sequence or delivery boundary".into());
        }
        if m.validated.get().is_none() {
            payload(&m.payload)?;
            let _ = m.validated.set(());
        }
        previous = m.sequence;
        previous_boundary = m.boundary;
    }
    for (id, s) in &c.subscriptions {
        if id.0 == 0
            || id.0 > c.subscription_serial
            || s.cursor > c.serial
            || (s.scope.is_some() && s.owner.is_none())
            || s.owner.as_ref().is_some_and(|o| {
                o.generation > MAX_TICK || !engine_model::is_canonical_uuid(&o.entity_id)
            })
        {
            return Err("Invalid message subscription".into());
        }
    }
    let first = c
        .subscriptions
        .values()
        .map(|s| s.cursor)
        .min()
        .unwrap_or(c.serial);
    // Retention is an exact suffix, including pending messages. Forged saves
    // cannot silently erase an unread delivery or invent a hole in its sequence.
    if c.messages.len() as u64 != c.serial - first
        || c.messages
            .iter()
            .enumerate()
            .any(|(i, m)| m.sequence != first + 1 + i as u64)
    {
        return Err("Message retention does not match subscriber cursors".into());
    }
    Ok(())
}
fn validate_world<T: Message>(w: &EngineWorld) -> Result<(), String> {
    let c = w
        .resource::<Channel<T>>()
        .ok_or("Missing message channel")?;
    validate(c)?;
    let generation = w
        .resource::<entity_lifecycle::EntityLifecycle>()
        .unwrap()
        .serial;
    if c.subscriptions
        .values()
        .any(|s| s.owner.as_ref().is_some_and(|o| o.generation > generation))
    {
        return Err("Subscription owner exceeds lifetime history".into());
    }
    for subscription in c.subscriptions.values() {
        if let Some(scope) = &subscription.scope {
            crate::scopes::validate_scope_binding(
                w,
                scope,
                subscription
                    .owner
                    .as_ref()
                    .ok_or("Scoped subscription needs an owner")?,
            )?;
            if !crate::scopes::scope_is_active(w, scope) {
                return Err("Message subscription belongs to a closed ownership scope".into());
            }
        }
    }
    Ok(())
}
/// Producer-specific restore invariants may inspect retained payloads without
/// exposing channel cursors or allowing mutation of pending deliveries.
pub(crate) fn validate_retained_payloads<T: Message>(
    world: &EngineWorld,
    check: impl Fn(&T) -> Result<(), String>,
) -> Result<(), String> {
    let channel = world
        .resource::<Channel<T>>()
        .ok_or("Unregistered message type")?;
    for delivery in &channel.messages {
        check(&delivery.payload)?;
    }
    Ok(())
}
fn prune<T>(c: &mut Channel<T>) {
    let consumed = c
        .subscriptions
        .values()
        .map(|s| s.cursor)
        .min()
        .unwrap_or(c.serial);
    c.messages.retain(|m| m.sequence > consumed);
}
fn boundary<T: Message>(w: &mut EngineWorld) -> Result<(), String> {
    validate_world::<T>(w)?;
    let expired: Vec<_> = w
        .resource::<Channel<T>>()
        .unwrap()
        .subscriptions
        .iter()
        .filter(|(_, s)| {
            s.owner
                .as_ref()
                .is_some_and(|o| w.entity_lifetime(&o.entity_id).as_ref() != Some(o))
        })
        .map(|(id, _)| *id)
        .collect();
    let c = w.resource_mut::<Channel<T>>().unwrap();
    let next = c
        .boundary
        .checked_add(1)
        .filter(|n| *n <= MAX_TICK)
        .ok_or("Message boundary exhausted")?;
    c.boundary = next;
    for id in expired {
        c.subscriptions.remove(&id);
    }
    prune(c);
    Ok(())
}
impl EngineBuilder {
    pub fn register_message<T: Message>(&mut self) -> Result<&mut Self, String> {
        if self.registry.message_boundaries.len() >= MAX_CHANNELS
            || T::NAME.is_empty()
            || T::NAME.len() > 96
        {
            return Err("Invalid message channel registration".into());
        }
        self.register_resource(T::NAME, Channel::<T>::default(), validate::<T>)?;
        self.registry.message_boundaries.push(boundary::<T>);
        self.registry
            .scope_message_cancellations
            .push(cancel_scoped::<T>);
        self.registry
            .scope_message_references
            .push(has_scope_references::<T>);
        self.add_resource_gated_restore_validator::<Channel<T>>(validate_world::<T>);
        // Delivery semantics participate in catalog identity alongside the type.
        self.registry.resources.get_mut(T::NAME).unwrap().descriptor["message_contract"] = json!({
            "version": 1,
            "delivery": "next_step_boundary",
            "max_messages": MAX_MESSAGES,
            "max_subscriptions": MAX_SUBSCRIPTIONS,
            "payload_bytes": MAX_PAYLOAD_BYTES,
        });
        Ok(self)
    }
}
impl EngineWorld {
    pub fn subscribe_messages<T: Message>(
        &mut self,
        owner: Option<&EntityLifetime>,
    ) -> Result<SubscriptionId, String> {
        self.subscribe_messages_with_scope::<T>(owner, None)
    }
    /// Subscribe under a live scope without changing publication ownership or
    /// retention for other readers of this channel.
    pub fn subscribe_scoped_messages<T: Message>(
        &mut self,
        scope: &crate::scopes::ScopeId,
    ) -> Result<SubscriptionId, String> {
        let owner = crate::scopes::require_live_scope(self, scope)?;
        self.subscribe_messages_with_scope::<T>(Some(&owner), Some(scope))
    }
    fn subscribe_messages_with_scope<T: Message>(
        &mut self,
        owner: Option<&EntityLifetime>,
        scope: Option<&crate::scopes::ScopeId>,
    ) -> Result<SubscriptionId, String> {
        if owner.is_some_and(|o| self.entity_lifetime(&o.entity_id).as_ref() != Some(o)) {
            return Err("Subscription owner expired".into());
        }
        let c = self
            .resource::<Channel<T>>()
            .ok_or("Unregistered message type")?;
        if c.subscriptions.len() >= MAX_SUBSCRIPTIONS {
            return Err("Subscription capacity reached".into());
        }
        let next = c
            .subscription_serial
            .checked_add(1)
            .filter(|n| *n <= MAX_TICK)
            .ok_or("Subscription serial exhausted")?;
        let id = SubscriptionId(next);
        let mut candidate = c.clone();
        candidate.subscriptions.insert(
            id,
            Subscription {
                owner: owner.cloned(),
                scope: scope.cloned(),
                cursor: c.serial,
                paused: false,
            },
        );
        candidate.subscription_serial = next;
        validate(&candidate)?;
        *self.resource_mut::<Channel<T>>().unwrap() = candidate;
        Ok(id)
    }
    pub fn publish_message<T: Message>(&mut self, value: T) -> Result<u64, String> {
        Ok(self.publish_message_batch(&[value])?[0])
    }
    /// Publish a complete next-boundary batch or leave the channel unchanged.
    /// An empty batch does not require a subscriber. A nonempty batch obeys the
    /// same retention, payload and subscriber bounds as `publish_message`.
    pub fn publish_message_batch<T: Message>(&mut self, values: &[T]) -> Result<Vec<u64>, String> {
        let c = self
            .resource::<Channel<T>>()
            .ok_or("Unregistered message type")?;
        if values.is_empty() {
            return Ok(vec![]);
        }
        let (candidate, sequences) = prepare_publication(c, values)?;
        *self.resource_mut::<Channel<T>>().unwrap() = candidate;
        if let Some(rec) = &mut self.causal_recorder {
            rec.messages_emitted
                .push(causal_trace::CausalMessageActivity {
                    channel: T::NAME.to_owned(),
                    kind: "published".into(),
                    count: sequences.len(),
                    sequences: sequences.clone(),
                });
        }
        Ok(sequences)
    }
    pub fn read_messages<T: Message>(
        &self,
        id: SubscriptionId,
        limit: usize,
    ) -> Result<Vec<Delivery<T>>, String> {
        if limit == 0 || limit > MAX_MESSAGES {
            return Err("Message read limit must be 1..128".into());
        }
        let c = self
            .resource::<Channel<T>>()
            .ok_or("Unregistered message type")?;
        let s = c.subscriptions.get(&id).ok_or("Unknown subscription")?;
        if s.owner
            .as_ref()
            .is_some_and(|o| self.entity_lifetime(&o.entity_id).as_ref() != Some(o))
        {
            return Err("Subscription owner expired".into());
        }
        if let Some(scope) = &s.scope
            && !crate::scopes::scope_is_live(self, scope)
        {
            return Err("Subscription ownership scope is no longer live".into());
        }
        if s.paused {
            return Ok(vec![]);
        }
        Ok(c.messages
            .iter()
            .filter(|m| m.sequence > s.cursor && m.boundary <= c.boundary)
            .take(limit)
            .cloned()
            .collect())
    }
    pub fn acknowledge_messages<T: Message>(
        &mut self,
        id: SubscriptionId,
        through: u64,
    ) -> Result<(), String> {
        let available = self.read_messages::<T>(id, MAX_MESSAGES)?;
        let recording = self.causal_recorder.is_some();
        let c = self.resource_mut::<Channel<T>>().unwrap();
        let s = c.subscriptions.get_mut(&id).unwrap();
        if through <= s.cursor {
            return Ok(());
        }
        if !available.iter().any(|m| m.sequence == through) {
            return Err("Cannot acknowledge an undelivered message".into());
        }
        let acked_seqs: Vec<u64> = if recording {
            available
                .iter()
                .filter(|m| m.sequence <= through)
                .map(|m| m.sequence)
                .collect()
        } else {
            Vec::new()
        };
        s.cursor = through;
        prune(c);
        if let Some(rec) = &mut self.causal_recorder
            && !acked_seqs.is_empty()
        {
            rec.messages_consumed
                .push(causal_trace::CausalMessageActivity {
                    channel: T::NAME.to_owned(),
                    kind: "acknowledged".into(),
                    count: acked_seqs.len(),
                    sequences: acked_seqs,
                });
        }
        Ok(())
    }
    pub fn pause_subscription<T: Message>(
        &mut self,
        id: SubscriptionId,
        paused: bool,
    ) -> Result<(), String> {
        self.resource_mut::<Channel<T>>()
            .and_then(|c| c.subscriptions.get_mut(&id))
            .ok_or("Unknown subscription")?
            .paused = paused;
        Ok(())
    }
    pub fn unsubscribe_messages<T: Message>(&mut self, id: SubscriptionId) -> bool {
        let Some(c) = self.resource_mut::<Channel<T>>() else {
            return false;
        };
        let removed = c.subscriptions.remove(&id).is_some();
        prune(c);
        removed
    }
}

/// Remove scoped readers only; publications retained for unrelated readers stay.
pub(crate) fn cancel_scoped<T: Message>(
    world: &mut EngineWorld,
    scopes: &BTreeSet<crate::scopes::ScopeId>,
    _reason: &crate::scopes::ScopeCancellation,
) {
    let Some(channel) = world.resource_mut::<Channel<T>>() else {
        return;
    };
    channel.subscriptions.retain(|_, subscription| {
        !subscription
            .scope
            .as_ref()
            .is_some_and(|scope| scopes.contains(scope))
    });
    prune(channel);
}
pub(crate) fn has_scope_references<T: Message>(
    world: &EngineWorld,
    scopes: &BTreeSet<crate::scopes::ScopeId>,
) -> bool {
    world.resource::<Channel<T>>().is_some_and(|channel| {
        channel.subscriptions.values().any(|subscription| {
            subscription
                .scope
                .as_ref()
                .is_some_and(|scope| scopes.contains(scope))
        })
    })
}
