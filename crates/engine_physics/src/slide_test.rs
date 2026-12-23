//! Shared slide planning over admitted dimensional geometry. No live writes.
use engine_core::{
    EngineWorld,
    deferred_commands::EntityLifetime,
    slide_test::{SlideTest, SlideTestResult},
};
/// Test bounded fixed-orientation sliding without movement authority or recovery.
pub fn test_slide(
    world: &EngineWorld,
    target: &EntityLifetime,
    request: &SlideTest,
) -> Result<SlideTestResult, String> {
    engine_core::slide_test::test_slide::<3>(
        target,
        request,
        |motion| crate::test_motion(world, target, motion),
        |recovery| crate::test_recovery(world, target, recovery),
    )
}
