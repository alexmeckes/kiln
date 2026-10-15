#[allow(dead_code)]
#[path = "../../engine_runtime/examples/support/network_pages_fixture.rs"]
mod fixture;
#[allow(dead_code)]
#[path = "../../engine_assets/examples/support/simplification.rs"]
mod mesh;
use serde_json::json;
fn main() {
    let args: Vec<_> = std::env::args().collect();
    let port = args[1].parse().unwrap();
    let web = std::path::Path::new(&args[2]);
    let root = std::path::Path::new(&args[3]);
    std::fs::create_dir_all(root).unwrap();
    let project = engine_cli::project::Project::open(root).unwrap();
    let high_bytes = mesh::grid();
    let low_bytes = engine_assets::simplify::prepare(
        &high_bytes,
        0,
        0,
        &engine_assets::simplify::SimplifyOptions {
            target_triangles: 64,
            max_error: 2.,
        },
    )
    .unwrap()
    .glb;
    let high = project.import_asset(&high_bytes).unwrap()["asset_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let low = project.import_asset(&low_bytes).unwrap()["asset_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let (mut bundle, pages) = fixture::bundle();
    for bytes in pages.values() {
        project.import_asset(bytes.as_bytes()).unwrap();
    }
    let id = "e7800000-0000-4000-8000-000000000040";
    for scene in bundle.scenes.values_mut() {
        scene.entities.insert(id.into(),serde_json::from_value(json!({"label":"Reviewed mesh detail","components":{"engine.transform3d@1":{"translation":[-4,1,-4],"rotation":[0,0,0,1],"scale":[1,1,1]},"engine.mesh@1":{"asset":low,"node_index":0},"engine.mesh_lod@1":{"levels":[{"asset":high,"node_index":0,"min_distance":0},{"asset":low,"node_index":0,"min_distance":20}],"transition":0.25},"engine.network_visibility@1":{"audience":"public","presentation":true,"always_relevant":true}}})).unwrap());
    }
    let source = bundle.scenes[fixture::base::ROOT].clone();
    let world =
        engine_runtime::session::WorldSession::from_builder(bundle, 7, fixture::builder().unwrap())
            .unwrap();
    let mut network = fixture::base::server_from_world(world).unwrap();
    let mut policy = fixture::base::view_fixture::policy();
    policy.public_assets.extend([high, low]);
    network.configure_view(policy).unwrap();
    let server =
        engine_cli::network::NetworkHttpService::bind(network, source, web, Some(project), port)
            .unwrap();
    eprintln!("Network assets fixture ready on127.0.0.1:{}", server.port());
    server
        .run(
            std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            Some(72000),
        )
        .unwrap();
}
