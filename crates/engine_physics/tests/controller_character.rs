#[path = "../examples/support/controller_character.rs"]
mod controller;
#[path = "../examples/support/root_motion_character.rs"]
mod fixture;

#[test]
fn controller_motion_crosses_state_changes_through_one_physical_authority() {
    controller::exercise().unwrap();
}
