#[path = "../examples/support/motion.rs"]
mod motion;
use engine_core::{EngineBuilder, InputState, SystemDescriptor};

#[test]
fn restored_candidates_are_independent_and_never_execute_startup() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static STARTUPS: AtomicUsize = AtomicUsize::new(0);
    let mut builder = EngineBuilder::new();
    builder.add_plugin(motion::MotionPlugin).unwrap();
    builder
        .add_startup_system(SystemDescriptor::new("count.startup"), |_, _| {
            STARTUPS.fetch_add(1, Ordering::SeqCst);
            Ok(())
        })
        .unwrap();
    let scene = motion::scene(&builder).unwrap();
    let mut original = builder.build(scene, 17).unwrap();
    original.advance(5, InputState::default()).unwrap();
    let checkpoint = original.checkpoint().unwrap();
    let saved = original.snapshot().unwrap();
    original.advance(5, InputState::default()).unwrap();
    let before = original.snapshot().unwrap();
    assert_eq!(original.state_hash().unwrap(), before.state_hash);
    assert_ne!(before.state_hash, saved.state_hash);
    let mut restored = original.restored_candidate(checkpoint.clone()).unwrap();
    assert_eq!(STARTUPS.load(Ordering::SeqCst), 1);
    assert_eq!(restored.snapshot().unwrap(), saved);
    assert_eq!(restored.state_hash().unwrap(), saved.state_hash);
    assert_eq!(original.snapshot().unwrap(), before);
    restored.advance(20, InputState::default()).unwrap();
    assert_eq!(original.snapshot().unwrap(), before);
    let mut corrupt = checkpoint;
    corrupt.tick += 1;
    assert!(original.restored_candidate(corrupt).is_err());
    assert_eq!(original.snapshot().unwrap(), before);
}
