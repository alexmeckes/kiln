#[path = "../examples/support/network_view_fixture.rs"]
mod fixture;
use engine_runtime::network::*;
#[test]
fn private_fields_interest_entry_exit_and_owned_input() {
    fixture::run().unwrap();
}
#[test]
fn view_policy_and_frames_fail_closed_without_advancing_client() {
    let mut server = fixture::server().unwrap();
    let identity = server.view_identity().unwrap();
    let welcome = server
        .connect_view("alice", &fixture::ticket("alice"), &identity)
        .unwrap();
    let mut client = ViewClient::new(server.session().into(), identity.clone()).unwrap();
    client.connect(welcome.clone(), 2).unwrap();
    let mut corrupt = welcome.clone();
    corrupt.tick += 1;
    assert!(client.receive(corrupt).is_err());
    assert_eq!(client.frame().unwrap(), &welcome);
    assert!(server.configure_view(fixture::policy()).is_err());
    assert!(
        server
            .set_peer_interest(
                "alice",
                PeerInterest {
                    anchor: fixture::BOB_ENTITY.into(),
                    radius: 10.,
                    groups: 1
                }
            )
            .is_err()
    );
    assert!(
        server
            .authorize_view_asset(
                "alice",
                &fixture::ticket("alice"),
                welcome.generation,
                &"0".repeat(64)
            )
            .is_err()
    );
    let reconnect = server
        .connect_view("alice", &fixture::ticket("alice"), &identity)
        .unwrap();
    assert!(client.receive(reconnect).is_err());
    let mut invalid = fixture::policy();
    invalid.components.get_mut(fixture::DATA).unwrap().public = vec!["/bad~3escape".into()];
    let sim =
        engine_runtime::Simulation::from_builder(fixture::builder().unwrap(), fixture::scene(), 99)
            .unwrap();
    assert!(invalid.validate(&sim).is_err());
}

#[test]
fn reordered_views_input_window_and_group_filter_are_explicit() {
    let mut server = fixture::server().unwrap();
    let identity = server.view_identity().unwrap();
    let first = server
        .connect_view("alice", &fixture::ticket("alice"), &identity)
        .unwrap();
    let mut client = ViewClient::new(server.session().into(), identity).unwrap();
    client.connect(first.clone(), 2).unwrap();
    for _ in 0..7 {
        client.input(Actions::new()).unwrap();
    }
    assert!(client.input(Actions::new()).is_err());
    let mut conflict = first.clone();
    conflict.resources.clear();
    conflict.checksum = conflict.digest().unwrap();
    assert!(client.receive(conflict).is_err());
    assert_eq!(client.frame().unwrap(), &first);
    let mut zero = first.clone();
    zero.revision = 0;
    zero.checksum = zero.digest().unwrap();
    assert!(client.receive(zero).is_err());
    server
        .set_peer_interest(
            "alice",
            PeerInterest {
                anchor: fixture::ALICE_ENTITY.into(),
                radius: 20.,
                groups: 2,
            },
        )
        .unwrap();
    let filtered = server
        .poll_view("alice", &fixture::ticket("alice"), first.generation)
        .unwrap();
    assert!(
        filtered.entities.is_empty(),
        "Groups also filter owned and always-relevant entities"
    );
    client.receive(filtered.clone()).unwrap();
    assert!(client.receive(first).unwrap().ignored);
    assert_eq!(client.frame().unwrap(), &filtered);
}
#[test]
fn every_optional_mesh_level_requires_reviewed_asset_permission() {
    let mut server = fixture::server().unwrap();
    let identity = server.view_identity().unwrap();
    let mut frame = server
        .connect_view("alice", &fixture::ticket("alice"), &identity)
        .unwrap();
    let low = "1".repeat(64);
    let high = "2".repeat(64);
    let render = frame
        .entities
        .get_mut(fixture::ALICE_ENTITY)
        .unwrap()
        .presentation
        .as_mut()
        .unwrap();
    render.mesh_id = Some(low.clone());
    render.mesh_node = Some(0);
    render.mesh_lod = Some(Box::new(engine_model::MeshLodDefinition {
        levels: vec![
            engine_model::MeshLevel {
                asset: high.clone(),
                node_index: Some(0),
                min_distance: 0.,
            },
            engine_model::MeshLevel {
                asset: low.clone(),
                node_index: Some(0),
                min_distance: 20.,
            },
        ],
        transition: 0.25,
    }));
    frame.assets.insert(low);
    frame.checksum = frame.digest().unwrap();
    assert!(frame.validate().is_err());
    frame.assets.insert(high);
    frame.checksum = frame.digest().unwrap();
    frame.validate().unwrap();
}
