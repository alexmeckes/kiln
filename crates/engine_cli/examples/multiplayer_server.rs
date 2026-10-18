#[allow(dead_code)]
#[path = "../../engine_runtime/examples/support/network_world_fixture.rs"]
mod world_fixture;
use private_fixture::base as fixture;
use world_fixture::view_fixture as private_fixture;
fn main() {
    let args: Vec<_> = std::env::args().collect();
    let port = args.get(1).expect("port").parse().unwrap();
    let web = std::path::Path::new(args.get(2).expect("web directory"));
    let private = args.get(3).is_some_and(|v| v == "view");
    let (network, scene) = if args.get(3).is_some_and(|v| v == "world") {
        (world_fixture::server().unwrap(), world_fixture::source())
    } else if private {
        (private_fixture::server().unwrap(), private_fixture::scene())
    } else {
        (fixture::server().unwrap(), fixture::scene())
    };
    let mut server =
        engine_cli::network::NetworkHttpService::bind(network, scene, web, None, port).unwrap();
    if let Some(path) = args.get(4) {
        let config = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        server = server.with_proxy(config).unwrap();
    }
    eprintln!("Network fixture ready on127.0.0.1:{}", server.port());
    let report = server
        .run(
            std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            Some(72000),
        )
        .unwrap();
    println!("{}", report);
}
