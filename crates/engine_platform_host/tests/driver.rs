mod support;
use support::*;

#[test]
fn fixture_builds() {
    let rig = Rig::new(engine_platform::wire::Platform::Ios);
    assert_eq!(rig.coins(), 0);
}
