//! Scene-local action routing. Device mapping stays in feature/host adapters;
//! one kernel boundary owns edges, release barriers and bounded press queues.
use super::*;
use crate::deferred_commands::EntityLifetime;

pub const INPUT_CONTEXTS: &str = "engine.input_contexts@1";
pub const CAPTURE_RESET: &str = "engine.input_capture_reset@1";
const RESET_ENTITY: &str = "00000000-0000-0000-0000-000000000000";
pub const MAX_CONTEXTS: usize = 16;
pub const MAX_BINDINGS: usize = 128;
pub const MAX_BUFFERED_PRESSES: usize = 8;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InputContext {
    pub name: String,
    pub actions: BTreeSet<String>,
    /// A modal blocks every lower context, including actions it does not bind.
    pub modal: bool,
    /// Zero disables buffering. A press is eligible for this many active samples.
    pub buffer_samples: u16,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InputContextsPlugin {
    pub default_context: String,
    pub contexts: Vec<InputContext>,
}
#[derive(Clone)]
struct Definitions(InputContextsPlugin);
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(transparent)]
pub struct ContextId(u64);
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ActiveContext {
    id: ContextId,
    name: String,
    owner: Option<EntityLifetime>,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ActionState {
    pub value: f32,
    pub held: bool,
    pub just_pressed: bool,
    pub just_released: bool,
    pub held_samples: u64,
    /// Routing/capture changed while the physical action was held.
    pub awaiting_release: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct BufferedPress {
    pub sample: u64,
    pub value: f32,
}
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ActionSlot {
    state: ActionState,
    buffer: Vec<BufferedPress>,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ContextState {
    sample: u64,
    serial: u64,
    stack: Vec<ActiveContext>,
    slots: BTreeMap<String, BTreeMap<String, ActionSlot>>,
    raw: BTreeMap<String, f32>,
    routes: BTreeMap<String, ContextId>,
    rearm: bool,
}
fn definition<'a>(defs: &'a Definitions, name: &str) -> Option<&'a InputContext> {
    defs.0.contexts.iter().find(|c| c.name == name)
}
impl Plugin for InputContextsPlugin {
    fn build(&self, b: &mut EngineBuilder) -> Result<(), String> {
        if self.contexts.is_empty() || self.contexts.len() > MAX_CONTEXTS {
            return Err("Input requires 1..16 context declarations".into());
        }
        let mut slots = BTreeMap::new();
        let mut total = 0;
        for c in &self.contexts {
            total += c.actions.len();
            if c.name.is_empty()
                || c.name.len() > 64
                || !c
                    .name
                    .bytes()
                    .all(|v| v.is_ascii_alphanumeric() || b"._-".contains(&v))
                || c.actions.is_empty()
                || c.buffer_samples > 600
                || c.actions
                    .iter()
                    .any(|a| !b.registry.actions.contains_key(a))
                || slots
                    .insert(
                        c.name.clone(),
                        c.actions
                            .iter()
                            .map(|a| (a.clone(), ActionSlot::default()))
                            .collect(),
                    )
                    .is_some()
            {
                return Err(
                    "Invalid input context name, actions, buffer duration or duplicate".into(),
                );
            }
        }
        if total > MAX_BINDINGS || !slots.contains_key(&self.default_context) {
            return Err(
                "Input requires a declared default and at most 128 total action bindings".into(),
            );
        }
        b.register_extension(
            INPUT_CONTEXTS,
            json!({
                "version": 1, "declarations": self,
                "max_buffered_presses": MAX_BUFFERED_PRESSES,
                "capture_reset_channel": CAPTURE_RESET,
            }),
            Definitions(self.clone()),
        )?;
        b.register_resource(
            INPUT_CONTEXTS,
            ContextState {
                sample: 0,
                serial: 1,
                stack: vec![ActiveContext {
                    id: ContextId(1),
                    name: self.default_context.clone(),
                    owner: None,
                }],
                slots,
                raw: BTreeMap::new(),
                routes: BTreeMap::new(),
                rearm: false,
            },
            validate_state,
        )?;
        b.add_epoch_gated_restore_validator(
            |w| {
                w.topology_epoch().wrapping_mul(0x9e37_79b9_7f4a_7c15)
                    ^ w.input_map_epoch().rotate_left(11)
                    ^ w.resource_mutation_version::<ContextState>()
                        .rotate_left(23)
                    ^ w.resource_mutation_version::<entity_lifecycle::EntityLifecycle>()
                        .rotate_left(41)
            },
            validate_world,
        );
        Ok(())
    }
}
fn validate_state(s: &ContextState) -> Result<(), String> {
    if s.sample > MAX_TICK
        || s.serial == 0
        || s.serial > MAX_TICK
        || s.stack.is_empty()
        || s.stack.len() > MAX_CONTEXTS
        || s.slots.len() > MAX_CONTEXTS
        || s.slots.values().map(BTreeMap::len).sum::<usize>() > MAX_BINDINGS
        || s.raw.len() > MAX_BINDINGS
        || s.routes.len() > MAX_BINDINGS
        || crate::canonical_hash::json_byte_len(s)? > 256 * 1024
    {
        return Err("Input context state exceeds bounds".into());
    }
    let mut names = BTreeSet::new();
    let mut previous = 0;
    for c in &s.stack {
        if c.id.0 <= previous
            || c.id.0 > s.serial
            || !names.insert(&c.name)
            || !s.slots.contains_key(&c.name)
            || c.owner.as_ref().is_some_and(|o| {
                o.generation > MAX_TICK || !engine_model::is_canonical_uuid(&o.entity_id)
            })
        {
            return Err("Invalid input context stack or owner".into());
        }
        previous = c.id.0;
    }
    for actions in s.slots.values() {
        for slot in actions.values() {
            let a = &slot.state;
            if !a.value.is_finite()
                || a.value.abs() > 1.
                || a.held != (a.value != 0.)
                || a.held != (a.held_samples > 0)
                || a.held_samples > s.sample
                || (a.just_pressed && (!a.held || a.held_samples != 1 || a.just_released))
                || (a.just_released && a.held)
                || (a.awaiting_release && a.held)
                || slot.buffer.len() > MAX_BUFFERED_PRESSES
            {
                return Err("Invalid shared action state".into());
            }
            let mut previous = 0;
            for p in &slot.buffer {
                if p.sample == 0
                    || p.sample <= previous
                    || p.sample > s.sample
                    || !p.value.is_finite()
                    || p.value == 0.
                    || p.value.abs() > 1.
                {
                    return Err("Invalid buffered input history".into());
                }
                previous = p.sample;
            }
        }
    }
    if s.raw.values().any(|v| !v.is_finite() || v.abs() > 1.)
        || s.routes.values().any(|id| id.0 == 0 || id.0 > s.serial)
    {
        return Err("Invalid previous input sample or route".into());
    }
    Ok(())
}
fn validate_world(w: &EngineWorld) -> Result<(), String> {
    let s = w
        .resource::<ContextState>()
        .ok_or("Missing input context state")?;
    validate_state(s)?;
    let defs = w
        .extension::<Definitions>()
        .ok_or("Missing input context declarations")?;
    if s.stack[0].name != defs.0.default_context
        || s.stack[0].id != ContextId(1)
        || s.stack[0].owner.is_some()
        || s.slots.len() != defs.0.contexts.len()
    {
        return Err("Input state does not match declarations".into());
    }
    let generation = w
        .resource::<entity_lifecycle::EntityLifecycle>()
        .unwrap()
        .serial;
    for c in &s.stack {
        if c.owner.as_ref().is_some_and(|o| o.generation > generation) {
            return Err("Future context owner".into());
        }
    }
    let mut known = BTreeSet::new();
    for d in &defs.0.contexts {
        let slots = s.slots.get(&d.name).ok_or("Missing input context")?;
        if slots.keys().cloned().collect::<BTreeSet<_>>() != d.actions {
            return Err("Input action declaration mismatch".into());
        }
        for (name, slot) in slots {
            known.insert(name);
            let action = &w.registry.actions[name];
            if slot.state.value < action.minimum
                || slot.state.value > action.maximum
                || slot.buffer.iter().any(|p| {
                    d.buffer_samples == 0
                        || s.sample - p.sample >= u64::from(d.buffer_samples)
                        || p.value < action.minimum
                        || p.value > action.maximum
                })
            {
                return Err("Buffered action range or expiry mismatch".into());
            }
        }
    }
    if s.raw
        .keys()
        .chain(s.routes.keys())
        .any(|k| !known.contains(k))
    {
        return Err("Unknown saved input action".into());
    }
    for (name, value) in &s.raw {
        let action = &w.registry.actions[name];
        if *value < action.minimum || *value > action.maximum {
            return Err("Saved raw input exceeds registered range".into());
        }
    }
    Ok(())
}

impl EngineWorld {
    pub fn has_input_contexts(&self) -> bool {
        self.resource::<ContextState>().is_some()
    }
    pub fn push_input_context(
        &mut self,
        name: &str,
        owner: Option<&EntityLifetime>,
    ) -> Result<ContextId, String> {
        let defs = self
            .extension::<Definitions>()
            .ok_or("Input contexts are not installed")?;
        definition(defs, name).ok_or("Unknown input context")?;
        if owner.is_some_and(|o| self.entity_lifetime(&o.entity_id).as_ref() != Some(o)) {
            return Err("Input context owner expired".into());
        }
        let s = self.resource_mut::<ContextState>().unwrap();
        if s.stack.len() >= MAX_CONTEXTS || s.stack.iter().any(|c| c.name == name) {
            return Err("Input context already active or stack full".into());
        }
        let id = ContextId(
            s.serial
                .checked_add(1)
                .filter(|v| *v <= MAX_TICK)
                .ok_or("Input context serial exhausted")?,
        );
        s.stack.push(ActiveContext {
            id,
            name: name.into(),
            owner: owner.cloned(),
        });
        s.serial = id.0;
        Ok(id)
    }
    /// Removing any non-default entry cancels its retained presses. Routing is
    /// resampled next boundary, never halfway through the current system order.
    pub fn remove_input_context(&mut self, id: ContextId) -> bool {
        let Some(s) = self.resource_mut::<ContextState>() else {
            return false;
        };
        let Some(index) = s.stack.iter().position(|c| c.id == id).filter(|i| *i > 0) else {
            return false;
        };
        let removed = s.stack.remove(index);
        for slot in s.slots.get_mut(&removed.name).unwrap().values_mut() {
            slot.buffer.clear();
        }
        true
    }
    pub fn action_state(&self, context: &str, action: &str) -> Option<&ActionState> {
        Some(
            &self
                .resource::<ContextState>()?
                .slots
                .get(context)?
                .get(action)?
                .state,
        )
    }
    /// Whether any context holds `action` at zero until its input is released. A host that
    /// reports a lasting state as an action must release it for one sample to be heard again.
    pub fn action_awaits_release(&self, action: &str) -> bool {
        self.resource::<ContextState>().is_some_and(|s| {
            s.slots
                .values()
                .any(|slots| slots.get(action).is_some_and(|v| v.state.awaiting_release))
        })
    }
    pub fn buffered_presses(
        &self,
        context: &str,
        action: &str,
    ) -> Result<&[BufferedPress], String> {
        Ok(&self
            .resource::<ContextState>()
            .and_then(|s| s.slots.get(context)?.get(action))
            .ok_or("Unknown context action")?
            .buffer)
    }
    /// A single explicit consumer owns each queued press; observations/edges are
    /// shared and remain readable by every system for the complete sample.
    pub fn take_buffered_press(
        &mut self,
        context: &str,
        action: &str,
    ) -> Result<Option<BufferedPress>, String> {
        let slot = self
            .resource_mut::<ContextState>()
            .and_then(|s| s.slots.get_mut(context)?.get_mut(action))
            .ok_or("Unknown context action")?;
        Ok((!slot.buffer.is_empty()).then(|| slot.buffer.remove(0)))
    }
    pub fn cancel_buffered_presses(
        &mut self,
        context: &str,
        action: &str,
    ) -> Result<usize, String> {
        let slot = self
            .resource_mut::<ContextState>()
            .and_then(|s| s.slots.get_mut(context)?.get_mut(action))
            .ok_or("Unknown context action")?;
        let count = slot.buffer.len();
        slot.buffer.clear();
        Ok(count)
    }
}
impl SystemDescriptor {
    pub fn in_input_context(mut self, name: impl Into<String>) -> Self {
        self.input_context = Some(name.into());
        self
    }
}
pub fn capture_reset_message() -> InputMessage {
    InputMessage {
        channel: CAPTURE_RESET.into(),
        entity: RESET_ENTITY.into(),
        payload: json!({}),
    }
}
pub(crate) fn validate_system(w: &EngineWorld, s: &SystemDescriptor) -> Result<(), String> {
    if let Some(name) = &s.input_context {
        let defs = w
            .extension::<Definitions>()
            .ok_or("Context system requires InputContextsPlugin")?;
        definition(defs, name).ok_or("System uses unknown input context")?;
    }
    Ok(())
}
/// Actions for the sampled frame, independent of stack edits made by callbacks.
pub(crate) fn routed_input(
    w: &EngineWorld,
    context: Option<&str>,
    original: &InputState,
) -> Option<InputState> {
    let defs = w.extension::<Definitions>()?;
    let name = context.unwrap_or(&defs.0.default_context);
    let s = w.resource::<ContextState>()?;
    Some(InputState {
        actions: s
            .slots
            .get(name)?
            .iter()
            .map(|(a, v)| (a.clone(), v.state.value))
            .collect(),
        messages: if name == defs.0.default_context {
            original.messages.clone()
        } else {
            vec![]
        },
    })
}
pub(crate) fn advance(
    w: &mut EngineWorld,
    input: &mut InputState,
    admitted: bool,
) -> Result<(), String> {
    if w.resource::<ContextState>().is_none() {
        return Ok(());
    }
    validate_world(w)?;
    let reset: Vec<_> = input
        .messages
        .iter()
        .filter(|m| m.channel == CAPTURE_RESET)
        .collect();
    if reset.len() > 1
        || reset
            .iter()
            .any(|m| m.entity != RESET_ENTITY || m.payload != json!({}))
    {
        return Err("Invalid capture-reset message".into());
    }
    let reset = !reset.is_empty();
    input.messages.retain(|m| m.channel != CAPTURE_RESET);
    let defs = w.extension::<Definitions>().unwrap().clone();
    let mut next = w.resource::<ContextState>().unwrap().clone();
    next.rearm |= reset || !admitted;
    next.stack.retain(|c| {
        c.owner
            .as_ref()
            .is_none_or(|o| w.entity_lifetime(&o.entity_id).as_ref() == Some(o))
    });
    for (name, slots) in &mut next.slots {
        if !next.stack.iter().any(|c| {
            &c.name == name
                && c.owner
                    .as_ref()
                    .is_none_or(|o| w.is_entity_active(&o.entity_id))
        }) {
            for slot in slots.values_mut() {
                slot.buffer.clear();
            }
        }
    }
    if !admitted {
        // Paused neutral host frames are not evidence of a physical release.
        for slots in next.slots.values_mut() {
            for slot in slots.values_mut() {
                slot.state.just_pressed = false;
                slot.state.just_released = false;
            }
        }
        *w.resource_mut::<ContextState>().unwrap() = next;
        return Ok(());
    }
    next.sample = next
        .sample
        .checked_add(1)
        .filter(|s| *s <= MAX_TICK)
        .ok_or("Input sample clock exhausted")?;
    let mut routes = BTreeMap::new();
    for active in next.stack.iter().rev() {
        if active
            .owner
            .as_ref()
            .is_some_and(|o| !w.is_entity_active(&o.entity_id))
        {
            continue;
        }
        let d = definition(&defs, &active.name).unwrap();
        for action in &d.actions {
            routes.entry(action.clone()).or_insert(active.id);
        }
        if d.modal {
            break;
        }
    }
    let raw: BTreeMap<_, _> = defs
        .0
        .contexts
        .iter()
        .flat_map(|d| d.actions.iter())
        .map(|a| (a.clone(), input.action(a)))
        .collect();
    for d in &defs.0.contexts {
        let id = next.stack.iter().find(|c| c.name == d.name).map(|c| c.id);
        for (action, slot) in next.slots.get_mut(&d.name).unwrap() {
            let routed = id.is_some() && routes.get(action).copied() == id;
            let value = raw[action];
            let was_held = slot.state.held;
            let changed = next.routes.get(action) != routes.get(action);
            let barrier = next.rearm || (changed && next.raw.get(action).is_some_and(|v| *v != 0.));
            let blocked = routed && value != 0. && (slot.state.awaiting_release || barrier);
            let value = if routed && !blocked { value } else { 0. };
            let held = value != 0.;
            slot.state = ActionState {
                value,
                held,
                just_pressed: held && !was_held,
                just_released: !held && was_held && !next.rearm,
                held_samples: if held {
                    if was_held {
                        slot.state.held_samples + 1
                    } else {
                        1
                    }
                } else {
                    0
                },
                awaiting_release: blocked,
            };
            if !routed {
                slot.buffer.clear();
            }
            slot.buffer.retain(|p| {
                d.buffer_samples > 0 && next.sample - p.sample < u64::from(d.buffer_samples)
            });
            if slot.state.just_pressed && d.buffer_samples > 0 {
                if slot.buffer.len() == MAX_BUFFERED_PRESSES {
                    return Err("Input press buffer full; consume or cancel before publishing another press".into());
                }
                slot.buffer.push(BufferedPress {
                    sample: next.sample,
                    value,
                });
            }
        }
    }
    next.routes = routes;
    next.raw = raw;
    next.rearm = false;
    validate_state(&next)?;
    *w.resource_mut::<ContextState>().unwrap() = next;
    Ok(())
}
