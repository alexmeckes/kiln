//! Opt-in system clocks and processing modes. Ordinary systems retain fixed dt.
use super::*;
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProcessMode {
    Gameplay,
    Always,
    WhenPaused,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SystemProcessing {
    pub domain: String,
    pub mode: ProcessMode,
}
impl SystemDescriptor {
    pub fn in_domain(mut self, domain: impl Into<String>, mode: ProcessMode) -> Self {
        self.processing = Some(SystemProcessing {
            domain: domain.into(),
            mode,
        });
        self
    }
    pub fn owned_by(mut self, owner: impl Into<String>) -> Self {
        self.owner = Some(owner.into());
        self
    }
}
impl Engine {
    /// Hosts may pump neutral fixed-rate samples while registered gameplay is
    /// paused. This is false for legacy games and domains frozen by local policy.
    pub fn needs_paused_steps(&self) -> bool {
        self.player_controls().is_some_and(|s| s.paused) && time::has_independent_clock(&self.world)
    }
}
pub(crate) fn validate_system(w: &EngineWorld, s: &SystemDescriptor) -> Result<(), String> {
    input_contexts::validate_system(w, s)?;
    if let Some(p) = &s.processing
        && w.domain_clock(&p.domain).is_none()
    {
        return Err(format!(
            "System {} uses unknown domain {}",
            s.name, p.domain
        ));
    }
    if s.owner
        .as_deref()
        .is_some_and(|id| !engine_model::is_canonical_uuid(id))
    {
        return Err("System processing owner must be a canonical UUID".into());
    }
    Ok(())
}
pub(crate) fn sample<'a>(
    s: &SystemDescriptor,
    w: &EngineWorld,
    admitted: bool,
    before: &[(String, u64)],
    gameplay_context: &'a TickContext,
) -> Option<std::borrow::Cow<'a, TickContext>> {
    if s.owner.as_ref().is_some_and(|id| !w.is_entity_active(id)) {
        return None;
    }
    let Some(p) = &s.processing else {
        // Ordinary schedules share one input frame; do not clone a potentially
        // large UI message batch once per system.
        return admitted.then(|| {
            input_contexts::routed_input(w, s.input_context.as_deref(), &gameplay_context.input)
                .map(|input| {
                    std::borrow::Cow::Owned(TickContext {
                        tick: gameplay_context.tick,
                        dt: gameplay_context.dt,
                        input,
                    })
                })
                .unwrap_or(std::borrow::Cow::Borrowed(gameplay_context))
        });
    };
    if (p.mode == ProcessMode::Gameplay && !admitted)
        || (p.mode == ProcessMode::WhenPaused && admitted)
    {
        return None;
    }
    let clock = w.domain_clock(&p.domain)?;
    let before_subticks = before
        .iter()
        .find_map(|(name, subticks)| (name == &p.domain).then_some(*subticks))?;
    let delta = clock.elapsed_subticks.checked_sub(before_subticks)?;
    if delta == 0 {
        return None;
    }
    Some(std::borrow::Cow::Owned(TickContext {
        tick: w.tick(),
        dt: delta as f32 / (time::SUBTICKS_PER_TICK as f32 * TICK_HZ as f32),
        input: if admitted {
            input_contexts::routed_input(w, s.input_context.as_deref(), &gameplay_context.input)
                .unwrap_or_else(|| gameplay_context.input.clone())
        } else {
            InputState::default()
        },
    }))
}
