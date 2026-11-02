//! Canonical integer render time. Alpha one is the next exact tick, including
//! discontinuous births/expiry; it must not remain a fraction of the prior tick.
pub(super) fn normalize(tick: u64, fraction: f32) -> Result<(u64, f32), String> {
    if tick > engine_core::MAX_TICK || !fraction.is_finite() || !(0. ..=1.).contains(&fraction) {
        return Err("Presentation tick/fraction exceeds the exact engine clock bounds".into());
    }
    if fraction == 1. {
        let tick = tick
            .checked_add(1)
            .filter(|tick| *tick <= engine_core::MAX_TICK)
            .ok_or("Presentation tick endpoint exceeds the exact engine clock bound")?;
        Ok((tick, 0.))
    } else {
        Ok((tick, fraction))
    }
}
#[cfg(test)]
mod tests {
    use super::normalize;
    #[test]
    fn endpoint_birth_matches_the_completed_tick() {
        let source: engine_model::instances::InstanceBurst =
            serde_json::from_str(include_str!("../../../test-assets/instances/burst.json"))
                .unwrap();
        let burst = &source.bursts[0];
        let (tick, fraction) = normalize(burst.start_tick - 1, 1.).unwrap();
        assert_eq!((tick, fraction), (burst.start_tick, 0.));
        let age = tick.checked_sub(burst.start_tick).unwrap();
        assert_eq!(
            engine_model::instances::burst_transform(burst, &source.surface, 0, age, fraction),
            engine_model::instances::burst_transform(burst, &source.surface, 0, 0, 0.)
        );
        assert_eq!(normalize(19, 0.5).unwrap(), (19, 0.5));
    }
    #[test]
    fn exact_clock_limit_and_invalid_fractions_are_checked_before_mutation() {
        assert_eq!(
            normalize(engine_core::MAX_TICK - 1, 1.).unwrap(),
            (engine_core::MAX_TICK, 0.)
        );
        assert!(normalize(engine_core::MAX_TICK, 1.).is_err());
        assert!(normalize(u64::MAX, 1.).is_err());
        for fraction in [f32::NAN, f32::INFINITY, -0.1, 1.01] {
            assert!(normalize(0, fraction).is_err());
        }
    }
}
