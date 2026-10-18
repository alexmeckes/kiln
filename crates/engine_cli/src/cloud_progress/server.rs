use super::*;
use crate::network_proxy::{ProxyTransport, unique};
use std::{
    io::Read,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tiny_http::{Header, Request, Response, Server};
pub struct CloudServer {
    http: Server,
    store: CloudStore,
    proxy: Option<ProxyTransport>,
    port: u16,
}
impl CloudServer {
    pub fn bind(
        store: CloudStore,
        port: u16,
        proxy: Option<ProxyTransport>,
    ) -> Result<Self, CliError> {
        if let Some(proxy) = &proxy {
            proxy.validate()?;
        }
        let http =
            Server::http(("127.0.0.1", port)).map_err(|e| fail("cloud_bind", e.to_string()))?;
        let port = http
            .server_addr()
            .to_ip()
            .ok_or_else(|| fail("cloud_bind", "No local address"))?
            .port();
        Ok(Self {
            http,
            store,
            proxy,
            port,
        })
    }
    pub fn port(&self) -> u16 {
        self.port
    }
    fn handle(&mut self, request: &mut Request) -> Result<Value, CliError> {
        if request.method().as_str() != "POST" || request.url() != "/cloud-progress" {
            return Err(fail("cloud_route", "Use POST /cloud-progress"));
        }
        if let Some(proxy) = &self.proxy {
            proxy.check(request)?;
        } else {
            let authority = format!("127.0.0.1:{}", self.port);
            let origin = format!("http://{authority}");
            if !request.remote_addr().is_some_and(|v| v.ip().is_loopback())
                || unique(request, "Host")? != Some(authority.as_str())
                || unique(request, "Origin")? != Some(origin.as_str())
            {
                return Err(fail("cloud_origin", "Unexpected loopback origin"));
            }
        }
        let token = unique(request, "Authorization")?
            .and_then(|v| v.strip_prefix("Bearer "))
            .ok_or_else(|| fail("cloud_auth", "Bearer credential required"))?
            .to_owned();
        self.store.config.authenticate(&token)?;
        if unique(request, "Content-Type")? != Some("application/json")
            || request.body_length().is_some_and(|n| n > MAX_REQUEST)
        {
            return Err(fail("cloud_request", "Require bounded application/json"));
        }
        let mut bytes = Vec::new();
        request
            .as_reader()
            .take(MAX_REQUEST as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| fail("cloud_io", e.to_string()))?;
        let text =
            std::str::from_utf8(&bytes).map_err(|_| fail("cloud_request", "Invalid UTF-8"))?;
        let value = engine_model::parse_unique_json(text, MAX_REQUEST)
            .map_err(|e| fail("cloud_request", e))?;
        let operation =
            serde_json::from_value(value).map_err(|e| fail("cloud_request", e.to_string()))?;
        self.store.execute(&token, operation)
    }
    pub fn run(mut self, stop: Arc<AtomicBool>) -> Result<(), CliError> {
        while !stop.load(Ordering::Relaxed) {
            if let Some(mut request) = self
                .http
                .recv_timeout(Duration::from_millis(100))
                .map_err(|e| fail("cloud_io", e.to_string()))?
            {
                let (status, value) = match self.handle(&mut request) {
                    Ok(result) => (200, json!({"ok":true,"result":result})),
                    Err(error) => {
                        let status = match error.code.as_str() {
                            "cloud_auth" => 401,
                            "cloud_conflict" | "cloud_request_reuse" => 409,
                            "cloud_io" | "io" => 503,
                            _ => 400,
                        };
                        (
                            status,
                            json!({"ok":false,"error":{"code":error.code,"message":error.message}}),
                        )
                    }
                };
                let response = Response::from_data(serde_json::to_vec(&value).unwrap())
                    .with_status_code(status)
                    .with_header(Header::from_bytes("Content-Type", "application/json").unwrap())
                    .with_header(Header::from_bytes("Cache-Control", "no-store").unwrap())
                    .with_header(Header::from_bytes("X-Content-Type-Options", "nosniff").unwrap());
                // A disconnected client may have lost a committed receipt. The
                // server keeps serving; its durable retry record resolves ambiguity.
                let _ = request.respond(response);
            }
        }
        Ok(())
    }
}
pub fn serve(
    root: &Path,
    config_path: &Path,
    port: u16,
    proxy_path: Option<&Path>,
) -> Result<Value, CliError> {
    let config = serde_json::from_slice(&read_bounded(config_path, 256 * 1024)?)
        .map_err(|e| fail("cloud_config", e.to_string()))?;
    let proxy = proxy_path
        .map(|p| -> Result<ProxyTransport, CliError> {
            serde_json::from_slice(&read_bounded(p, 4096)?)
                .map_err(|e| fail("cloud_config", e.to_string()))
        })
        .transpose()?;
    let server = CloudServer::bind(CloudStore::open(root, config)?, port, proxy)?;
    eprintln!("Progress sync listening on loopback port {}", server.port());
    server.run(Arc::new(AtomicBool::new(false)))?;
    Ok(Value::Null)
}
