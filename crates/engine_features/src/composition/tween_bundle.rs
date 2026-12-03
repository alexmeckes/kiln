//! Focused composition over the same property adapters and tween ledger as the
//! full bundle. Target registration does not install target component owners.
use crate::{PropertyTargetsPlugin, TweenPlugin, runtime_tweens, sequence_targets};
use engine_core::{EngineBuilder, Plugin};
use serde_json::json;

pub(super) struct TweenSelection;

impl Plugin for PropertyTargetsPlugin {
    fn build(&self, builder: &mut EngineBuilder) -> Result<(), String> {
        sequence_targets::register_sequence_targets(builder)
    }
}

impl Plugin for TweenPlugin {
    fn build(&self, builder: &mut EngineBuilder) -> Result<(), String> {
        if builder
            .extension::<sequence_targets::SequenceTargetRegistry>()
            .is_none()
        {
            return Err("TweenPlugin requires PropertyTargetsPlugin or a custom SequenceTargetRegistry installed first".into());
        }
        if runtime_tweens::is_registered(builder) {
            return Err("Runtime tweens already provided; install either TweenPlugin or the full feature bundle once".into());
        }
        runtime_tweens::register(builder)?;
        runtime_tweens::install(builder)?;
        // The core invokes this pure invariant checker at startup, completed
        // ticks, candidate edits and restore, without sampling or writing targets.
        builder.add_named_restore_validator("features.tweens", runtime_tweens::validate_world)?;
        builder.register_extension(
            "engine.tween.composition@1",
            json!({
                "requires": ["engine.sequence_targets@1"],
                "provides": ["engine.runtime_tweens@1", "features.tweens"],
                "optional": "Target component owners, TimePlugin/TweenDomainsPlugin and OwnershipScopesPlugin are selected explicitly",
            }),
            TweenSelection,
        )?;
        Ok(())
    }
}
