#[path = "../examples/support/physics_contacts.rs"]
mod fixture;
#[test]
fn native_contact_geometry_lifetimes_delivery_and_saved_continuation() {
    assert_eq!(fixture::run().unwrap()["passed"], true);
}
