//! Shared slide planning over admitted dimensional geometry. No live writes.
use engine_core::{
    EngineWorld,
    deferred_commands::EntityLifetime,
    recovery_test::RecoveryTest,
    slide_test::{SlideSegment, SlideTest, SlideTestResult},
};
/// Test bounded fixed-orientation sliding without movement authority or recovery.
pub fn test_slide(
    world: &EngineWorld,
    target: &EntityLifetime,
    request: &SlideTest,
) -> Result<SlideTestResult, String> {
    engine_core::slide_test::resolve::<2>(target, request, |motion| {
        let result = crate::test_motion(world, target, motion)?;
        let penetrating = if result.hit.as_ref().is_some_and(|h| h.fraction == 0.) {
            crate::test_recovery(
                world,
                target,
                &RecoveryTest {
                    from: motion.from.clone(),
                    clearance: 0.,
                    max_distance: 0.,
                    max_iterations: 1,
                },
            )?
            .initial_contacts
            .iter()
            .any(|c| c.separation < 0.)
        } else {
            false
        };
        Ok(SlideSegment {
            motion: result,
            penetrating,
        })
    })
}
