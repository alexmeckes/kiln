//! Backwards-compatible re-export facade over [`engine_cli_network::network`] plus
//! the `Project`-scoped multiplayer hosting entrypoints.

pub use engine_cli_network::network::{
    ProxyTransport, ReplicationViewConfig, failure, serve_ws_host,
};

use crate::{CliError, project::Project};
use engine_runtime::{Simulation, network::*};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

pub struct NetworkHttpService(engine_cli_network::network::NetworkHttpService);

impl NetworkHttpService {
    pub fn bind(
        network: NetworkServer,
        source: engine_model::Scene,
        web: &Path,
        project: Option<Project>,
        port: u16,
    ) -> Result<Self, CliError> {
        let assets = project.map(|project| {
            Arc::new(move |id: &str| {
                project
                    .asset_bytes_with_format(id)
                    .map(|(bytes, _, mime)| (bytes, mime))
            }) as engine_cli_network::network::NetworkAssetLoader
        });
        Ok(Self(
            engine_cli_network::network::NetworkHttpService::bind_with_assets(
                network, source, web, assets, port,
            )?,
        ))
    }

    pub fn with_proxy(self, proxy: ProxyTransport) -> Result<Self, CliError> {
        Ok(Self(self.0.with_proxy(proxy)?))
    }

    pub fn port(&self) -> u16 {
        self.0.port()
    }

    pub fn run(self, stop: Arc<AtomicBool>, max_ticks: Option<u64>) -> Result<Value, CliError> {
        self.0.run(stop, max_ticks)
    }
}

/// Configuration for serving a multiplayer project over HTTP plus optional native transports.
#[derive(Clone, Copy, Debug)]
pub struct NetworkServeConfig<'a> {
    pub root: &'a Path,
    pub scene: &'a str,
    pub web: &'a Path,
    pub port: u16,
    pub tickets: &'a Path,
    pub view: Option<&'a Path>,
    pub proxy: Option<&'a Path>,
    pub native_bind: Option<&'a str>,
    pub udp_bind: Option<&'a str>,
    pub ws_bind: Option<&'a str>,
    pub hot_reload: bool,
    pub hot_reload_poll_ms: u64,
}

pub fn serve_project(
    root: &Path,
    scene: &str,
    web: &Path,
    port: u16,
    tickets: &Path,
    view: Option<&Path>,
    proxy: Option<&Path>,
) -> Result<Value, CliError> {
    serve_project_with_all_transports(NetworkServeConfig {
        root,
        scene,
        web,
        port,
        tickets,
        view,
        proxy,
        native_bind: None,
        udp_bind: None,
        ws_bind: None,
        hot_reload: false,
        hot_reload_poll_ms: 250,
    })
}

pub fn serve_project_with_all_transports(
    config: NetworkServeConfig<'_>,
) -> Result<Value, CliError> {
    let NetworkServeConfig {
        root,
        scene,
        web,
        port,
        tickets,
        view,
        proxy,
        native_bind,
        udp_bind,
        ws_bind,
        hot_reload,
        hot_reload_poll_ms,
    } = config;
    let selected_transports = usize::from(native_bind.is_some())
        + usize::from(udp_bind.is_some())
        + usize::from(ws_bind.is_some());
    if selected_transports > 1 {
        return Err(failure(
            "--native-bind, --udp-bind, and --ws-bind cannot be combined in a single network-serve listener",
        ));
    }
    if hot_reload {
        if native_bind.is_none() {
            return Err(failure(
                "--hot-reload on network-serve requires --native-bind (authoritative native TCP co-op)",
            ));
        }
        if !(1..=60_000).contains(&hot_reload_poll_ms) {
            return Err(failure(
                "--hot-reload-poll-ms must be between 1 and 60000 milliseconds",
            ));
        }
    }
    if let Some(bind) = native_bind {
        crate::network_native::NativeCoopHostSpec::parse(bind, tickets.to_path_buf(), None)?;
    }
    if let Some(bind) = udp_bind {
        crate::network_native::NativeUdpHostSpec::parse(bind, tickets.to_path_buf(), None)?;
    }
    if let Some(bind) = ws_bind {
        crate::network_native::NativeWsHostSpec::parse(bind, tickets.to_path_buf(), None, None)?;
    }
    if crate::toolchain::has_manifest(root) && !engine_runtime::has_application() {
        return crate::toolchain::serve_network_project_with_all_transports(config);
    }
    let web = fs::canonicalize(web).map_err(|e| CliError::io(web, e))?;
    let tickets_path = fs::canonicalize(tickets).map_err(|e| CliError::io(tickets, e))?;
    if tickets_path.starts_with(&web) {
        return Err(failure(
            "Invitation file must be outside the static web root",
        ));
    }
    let native_host = native_bind
        .map(|bind| crate::network_native::prepare_native_host(bind, &tickets_path, &web, None))
        .transpose()?;
    let udp_host = udp_bind
        .map(|bind| crate::network_native::prepare_udp_host(bind, &tickets_path, &web, None))
        .transpose()?;
    let ws_host = ws_bind
        .map(|bind| crate::network_native::prepare_ws_host(bind, &tickets_path, &web, None, None))
        .transpose()?;
    let tickets: BTreeMap<String, String> = if let Some(host) = &native_host {
        host.tickets().clone()
    } else if let Some(host) = &udp_host {
        host.tickets().clone()
    } else if let Some(host) = &ws_host {
        host.tickets().clone()
    } else {
        let bytes = crate::store::read_bounded(&tickets_path, 4096)?;
        let value =
            engine_model::parse_unique_json(std::str::from_utf8(&bytes).map_err(failure)?, 4096)
                .map_err(failure)?;
        serde_json::from_value(value).map_err(crate::serialization_error)?
    };
    let project = Project::open(root)?;
    let path = project.scene_path(scene)?;
    let text = crate::store::read_bounded(&path, crate::store::MAX_DOCUMENT_BYTES)?;
    let source = engine_runtime::parse_scene(std::str::from_utf8(&text).map_err(failure)?)
        .map_err(|e| failure(serde_json::to_string(&e).unwrap()))?;
    project.validate_assets(&source)?;
    let session_id = uuid::Uuid::new_v4().to_string();
    let mut server = if source
        .entities
        .values()
        .any(|e| e.components.contains_key(engine_features::WORLD))
    {
        if view.is_none() {
            return Err(failure(
                "Network world hosting requires --view and a reviewed public client",
            ));
        }
        let mut resolved = project.resolve_world(scene)?;
        project.hydrate_world_rigs(&mut resolved.bundle)?;
        let world =
            engine_runtime::session::WorldSession::new(resolved.bundle, 1).map_err(failure)?;
        NetworkServer::from_world(world, session_id, tickets).map_err(failure)?
    } else {
        let mut hydrated = source.clone();
        project.hydrate_scene_rigs(&mut hydrated)?;
        let sim = Simulation::new(hydrated, 1).map_err(failure)?;
        NetworkServer::new(sim, session_id, tickets).map_err(failure)?
    };
    if let Some(path) = view {
        let path = fs::canonicalize(path).map_err(|e| CliError::io(path, e))?;
        if path.starts_with(&web) {
            return Err(failure(
                "Replication policy must be outside static web root",
            ));
        }
        let bytes = crate::store::read_bounded(&path, 256 * 1024)?;
        let value = engine_model::parse_unique_json(
            std::str::from_utf8(&bytes).map_err(failure)?,
            256 * 1024,
        )
        .map_err(failure)?;
        let config: ReplicationViewConfig =
            serde_json::from_value(value).map_err(crate::serialization_error)?;
        server.configure_view(config.policy).map_err(failure)?;
        for (peer, interest) in config.interests {
            server.set_peer_interest(&peer, interest).map_err(failure)?;
        }
    }
    if let Some(host) = native_host {
        if proxy.is_some() {
            return Err(failure(
                "--proxy applies only to the HTTP transport and cannot be combined with --native-bind",
            ));
        }
        let mut native_server = host.bind(server, source, 1)?;
        if hot_reload {
            native_server
                .set_hot_reload_scene(path.clone(), Duration::from_millis(hot_reload_poll_ms))
                .map_err(failure)?;
        }
        let local_addr = native_server.local_addr();
        eprintln!(
            "Multiplayer native co-op server: {} (max_connections={}, hot_reload={})",
            local_addr, host.spec.max_connections, hot_reload
        );
        native_server
            .serve_until(Arc::new(AtomicBool::new(false)))
            .map_err(failure)?;
        let mut receipt = json!({
            "transport": "native_tcp",
            "addr": local_addr.to_string(),
            "max_connections": host.spec.max_connections,
            "hot_reload": hot_reload,
        });
        if hot_reload {
            receipt["hot_reload_scene"] = json!(path);
            receipt["hot_reload_poll_ms"] = json!(hot_reload_poll_ms);
        }
        return Ok(receipt);
    }
    if let Some(host) = udp_host {
        if proxy.is_some() {
            return Err(failure(
                "--proxy applies only to the HTTP transport and cannot be combined with --udp-bind",
            ));
        }
        let mut udp_server = host.bind(server.session().to_owned())?;
        let local_addr = udp_server.local_addr();
        eprintln!(
            "Multiplayer native UDP server: {} (max_peers={})",
            local_addr, host.spec.max_peers
        );
        let dt = Duration::from_nanos(1_000_000_000 / 60);
        let mut next = Instant::now() + dt;
        let stop = Arc::new(AtomicBool::new(false));
        while !stop.load(Ordering::Relaxed) {
            let now = Instant::now();
            udp_server.pump_once(now).map_err(failure)?;
            let _ = udp_server.poll_inputs();
            let _ = udp_server.poll_controls();
            if now >= next {
                server.tick().map_err(failure)?;
                let cp = server.simulation().try_checkpoint().map_err(failure)?;
                let snapshot = engine_runtime::network::udp::UdpSnapshotDatagram {
                    tick: cp.tick,
                    state_hash: cp.checksum,
                    payload: Vec::new(),
                };
                let _ = udp_server.broadcast_snapshot(&snapshot);
                next += dt;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        return Ok(json!({
            "transport": "native_udp",
            "addr": local_addr.to_string(),
            "max_peers": host.spec.max_peers,
        }));
    }
    if let Some(host) = ws_host {
        if proxy.is_some() {
            return Err(failure(
                "--proxy applies only to the HTTP transport and cannot be combined with --ws-bind",
            ));
        }
        return serve_ws_host(&mut server, &host, Arc::new(AtomicBool::new(false)));
    }
    let mut service = NetworkHttpService::bind(server, source, &web, Some(project), port)?;
    if let Some(path) = proxy {
        let path = fs::canonicalize(path).map_err(|e| CliError::io(path, e))?;
        if path.starts_with(&web) {
            return Err(failure("Proxy credentials must be outside static web root"));
        }
        let bytes = crate::store::read_bounded(&path, 4096)?;
        let value =
            engine_model::parse_unique_json(std::str::from_utf8(&bytes).map_err(failure)?, 4096)
                .map_err(failure)?;
        service = service
            .with_proxy(serde_json::from_value(value).map_err(crate::serialization_error)?)?;
    }
    eprintln!(
        "Multiplayer loopback server: http://127.0.0.1:{}/net/bootstrap",
        service.port()
    );
    service.run(Arc::new(AtomicBool::new(false)), None)
}
