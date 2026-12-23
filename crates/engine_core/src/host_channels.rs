//! Opt-in host channels on the input message lane.
//!
//! A trusted host plugin registers up to [`MAX_HOST_CHANNELS`] channels. Each step call
//! admits their nil-entity messages, removes them from the lane before scope expiry and
//! hands them to the channel's handler, so systems never see them in `TickContext.input`.
//! With no channel registered every function here is inert: the catalog, the checkpoint
//! bytes and the lane behave exactly as before.
use super::*;

/// The entity every host-channel message addresses.
pub const HOST_ENTITY: &str = "00000000-0000-0000-0000-000000000000";
/// Kernel-owned nil-entity channels. They always pass through untouched and cannot be
/// registered as host channels.
pub const RESERVED_KERNEL_CHANNELS: &[&str] = &[crate::input_contexts::CAPTURE_RESET];
pub const MAX_HOST_CHANNELS: usize = 4;
pub const MAX_HOST_MESSAGES_PER_STEP: usize = 16;
const MAX_NAME_BYTES: usize = 96;
const NAME_RULE: &str = "^engine\\.[a-z][a-z0-9_.]*@[1-9][0-9]{0,3}$ and at most 96 bytes";

/// Where the step stands when the partition runs. `tick` is the world tick before any
/// increment, so a paused call repeats the previous call's tick.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HostBoundary {
    pub tick: u64,
    pub gameplay_admitted: bool,
}
/// A trusted, deterministic, I/O-free handler. An `Err` quarantines the runtime.
pub type HostChannelHandler =
    fn(&mut EngineWorld, &HostBoundary, &[InputMessage]) -> Result<(), String>;

/// Registered channels in channel-name order, which is also handler order.
#[derive(Clone, Default)]
pub(crate) struct HostChannels(pub(crate) BTreeMap<String, HostChannelHandler>);

/// `^engine\.[a-z][a-z0-9_.]*@[1-9][0-9]{0,3}$`, at most 96 bytes.
pub fn is_host_channel_name(name: &str) -> bool {
    let Some((body, version)) = name
        .strip_prefix("engine.")
        .and_then(|rest| rest.split_once('@'))
    else {
        return false;
    };
    name.len() <= MAX_NAME_BYTES
        && body.starts_with(|c: char| c.is_ascii_lowercase())
        && body
            .bytes()
            .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'.'))
        && (1..=4).contains(&version.len())
        && version.starts_with(|c: char| ('1'..='9').contains(&c))
        && version.bytes().all(|b| b.is_ascii_digit())
}

impl EngineBuilder {
    /// Register a host channel and its handler. Registration is part of catalog identity.
    pub fn register_host_channel(
        &mut self,
        channel: &str,
        handler: HostChannelHandler,
    ) -> Result<&mut Self, String> {
        let channels = &mut self.registry.host_channels.0;
        if !is_host_channel_name(channel) {
            return Err(format!("Host channel names match {NAME_RULE}: {channel}"));
        }
        if RESERVED_KERNEL_CHANNELS.contains(&channel) {
            return Err(format!(
                "Host channel name is a reserved kernel channel: {channel}"
            ));
        }
        if channels.contains_key(channel) {
            return Err(format!("Duplicate host channel: {channel}"));
        }
        if channels.len() >= MAX_HOST_CHANNELS {
            return Err(format!(
                "At most {MAX_HOST_CHANNELS} host channels can be registered"
            ));
        }
        channels.insert(channel.into(), handler);
        Ok(self)
    }
    /// Registered host channels in name order.
    pub fn host_channels(&self) -> Vec<&str> {
        self.registry.host_channels.names()
    }
}
impl Engine {
    /// Registered host channels in name order.
    pub fn host_channels(&self) -> Vec<&str> {
        self.registry.host_channels.names()
    }
}
impl HostChannels {
    fn names(&self) -> Vec<&str> {
        self.0.keys().map(String::as_str).collect()
    }
    #[inline]
    pub(crate) fn contains(&self, channel: &str) -> bool {
        self.0.contains_key(channel)
    }
}

/// K1. Runs before any mutation of the step, and only when a channel is registered.
pub(crate) fn check_admission(channels: &HostChannels, input: &InputState) -> Result<(), String> {
    if channels.0.is_empty() {
        return Ok(());
    }
    let mut registered = 0;
    for message in &input.messages {
        if channels.0.contains_key(&message.channel) {
            if message.entity != HOST_ENTITY {
                return Err(format!(
                    "Host channel {} messages must address the nil entity",
                    message.channel
                ));
            }
            registered += 1;
        } else if message.entity == HOST_ENTITY
            && is_host_channel_name(&message.channel)
            && !RESERVED_KERNEL_CHANNELS.contains(&message.channel.as_str())
        {
            return Err(format!(
                "Host channel {} is not registered",
                message.channel
            ));
        }
    }
    if registered > MAX_HOST_MESSAGES_PER_STEP {
        return Err(format!(
            "Input admits at most {MAX_HOST_MESSAGES_PER_STEP} host channel messages per step"
        ));
    }
    Ok(())
}

/// K2 and K3. Removes registered-channel messages from the lane in lane order, leaves every
/// other message where it was, then calls every handler once in channel-name order with its
/// own messages, possibly none, on this and every step call.
pub(crate) fn partition_and_dispatch(
    world: &mut EngineWorld,
    channels: &HostChannels,
    input: &mut InputState,
    gameplay_admitted: bool,
) -> Result<(), String> {
    if channels.0.is_empty() {
        return Ok(());
    }
    let boundary = HostBoundary {
        tick: world.tick(),
        gameplay_admitted,
    };
    if input.messages.is_empty() {
        for (channel, handler) in &channels.0 {
            handler(world, &boundary, &[]).map_err(|error| format!("{channel}: {error}"))?;
        }
        return Ok(());
    }
    let mut lanes: BTreeMap<&str, Vec<InputMessage>> = channels
        .0
        .keys()
        .map(|channel| (channel.as_str(), Vec::new()))
        .collect();
    let mut kept = Vec::with_capacity(input.messages.len());
    for message in std::mem::take(&mut input.messages) {
        match lanes.get_mut(message.channel.as_str()) {
            Some(lane) => lane.push(message),
            None => kept.push(message),
        }
    }
    input.messages = kept;
    for (channel, handler) in &channels.0 {
        handler(world, &boundary, &lanes[channel.as_str()])
            .map_err(|error| format!("{channel}: {error}"))?;
    }
    Ok(())
}

/// Added only when a channel is registered, so an unregistered catalog is unchanged (I10).
pub(crate) fn include_catalog(registry: &Registry, value: &mut Value) {
    if registry.host_channels.0.is_empty() {
        return;
    }
    value["host_channels"] = json!({
        "version": 1,
        "entity": HOST_ENTITY,
        "channels": registry.host_channels.names(),
        "reserved": RESERVED_KERNEL_CHANNELS,
        "max_messages_per_step": MAX_HOST_MESSAGES_PER_STEP,
        "admission": "after_player_input_before_scope_expiry",
        "every_step_call": true,
    });
}
