//! Reload status polling, project/network serving, and dev watch loop.
use super::*;

pub fn reload_status(root: &Path) -> Result<Value, CliError> {
    with_content_revision(root, status(root)?)
}

/// Reuse parsed dependencies locally. Every observation rechecks source bytes,
/// lookup paths, build settings and the current environment for each profile.
#[derive(Default)]
pub(super) struct BuildObservations {
    resolved: Option<(identity::SourceReadSet, identity::SourceObservation)>,
}

impl BuildObservations {
    pub(super) fn status(&mut self, root: &Path, manifest: &Manifest) -> Result<Value, CliError> {
        let sources = match &self.resolved {
            Some((reads, sources)) if reads.matches(root, manifest, sources) => sources,
            _ => {
                &self
                    .resolved
                    .insert(identity::SourceReadSet::resolve(root, manifest)?)
                    .1
            }
        };
        status_from_sources(root, sources)
    }
}

/// A service owns one resolved dependency graph. Publication records and authored
/// revisions are always read fresh, including immediately after external writes.
#[derive(Default)]
pub(crate) struct ReloadStatus {
    sources: std::sync::Mutex<BuildObservations>,
}

impl ReloadStatus {
    pub(crate) fn poll(&self, path: &Path) -> Result<Value, CliError> {
        let (root, manifest) = manifest(path)?;
        let status = self
            .sources
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .status(&root, &manifest)?;
        with_content_revision(&root, status)
    }
}

fn with_content_revision(root: &Path, mut result: Value) -> Result<Value, CliError> {
    let project = Project::open(root)?;
    // The supervisor may not contain the project's registry. Polling observes
    // a coherent group or reports pending recovery; it never republishes data.
    let _guard = project.observation_guard()?;
    let mut files = BTreeMap::new();
    source_files(root, root, &mut files, "content", true)?;
    result["content_revision"] = json!(digest(&serde_json::to_vec(&files).unwrap()));
    Ok(result)
}

pub fn serve_network_project(
    root: &Path,
    scene: &str,
    port: u16,
    tickets: &Path,
    view: Option<&Path>,
    proxy: Option<&Path>,
    public_web: &Path,
) -> Result<Value, CliError> {
    serve_network_project_with_native(root, scene, port, tickets, view, proxy, public_web, None)
}

#[allow(clippy::too_many_arguments)]
pub fn serve_network_project_with_native(
    root: &Path,
    scene: &str,
    port: u16,
    tickets: &Path,
    view: Option<&Path>,
    proxy: Option<&Path>,
    public_web: &Path,
    native_bind: Option<&str>,
) -> Result<Value, CliError> {
    serve_network_project_with_transports(
        root,
        scene,
        port,
        tickets,
        view,
        proxy,
        public_web,
        native_bind,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn serve_network_project_with_transports(
    root: &Path,
    scene: &str,
    port: u16,
    tickets: &Path,
    view: Option<&Path>,
    proxy: Option<&Path>,
    public_web: &Path,
    native_bind: Option<&str>,
    udp_bind: Option<&str>,
) -> Result<Value, CliError> {
    serve_network_project_with_all_transports(
        root,
        scene,
        port,
        tickets,
        view,
        proxy,
        public_web,
        native_bind,
        udp_bind,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn serve_network_project_with_all_transports(
    root: &Path,
    scene: &str,
    port: u16,
    tickets: &Path,
    view: Option<&Path>,
    proxy: Option<&Path>,
    public_web: &Path,
    native_bind: Option<&str>,
    udp_bind: Option<&str>,
    ws_bind: Option<&str>,
) -> Result<Value, CliError> {
    let tickets = fs::canonicalize(tickets).map_err(|error| CliError::io(tickets, error))?;
    let view = view
        .map(|p| fs::canonicalize(p).map_err(|e| CliError::io(p, e)))
        .transpose()?;
    let proxy = proxy
        .map(|p| fs::canonicalize(p).map_err(|e| CliError::io(p, e)))
        .transpose()?;
    let build = ensure_current_build(root)?;
    // Private views must not silently serve the game-linked Wasm publication:
    // it can contain private game resource defaults and source constants.
    let web = if view.is_some() {
        let public = fs::canonicalize(public_web).map_err(|e| CliError::io(public_web, e))?;
        let selected = fs::canonicalize(build["web"].as_str().unwrap())
            .map_err(|e| CliError::io(public_web, e))?;
        if public == selected {
            return Err(CliError::new(
                "network_private_web",
                "Private views require a separate reviewed public client bundle, not the game-linked Wasm publication",
                json!({}),
            ));
        }
        public
    } else {
        PathBuf::from(build["web"].as_str().unwrap())
    };
    let mut child = ServiceChild::spawn_network(
        ServiceRequest {
            native: Path::new(build["native"].as_str().unwrap()),
            project: root,
            web: &web,
            port,
        },
        scene,
        &tickets,
        view.as_deref(),
        proxy.as_deref(),
        native_bind,
        udp_bind,
        ws_bind,
    )?;
    let exit = child.wait()?;
    if exit.success() {
        Ok(Value::Null)
    } else {
        Err(exit.error(ServiceMode::Serve))
    }
}

pub fn serve_project(root: &Path, port: u16) -> Result<Value, CliError> {
    let build = ensure_current_build(root)?;
    let mut child = ServiceChild::spawn(
        ServiceRequest {
            native: Path::new(build["native"].as_str().unwrap()),
            project: root,
            web: Path::new(build["web"].as_str().unwrap()),
            port,
        },
        ServiceMode::Serve,
    )?;
    let exit = child.wait()?;
    if exit.success() {
        Ok(Value::Null)
    } else {
        Err(exit.error(ServiceMode::Serve))
    }
}

pub fn dev(root: &Path, port: u16) -> Result<Value, CliError> {
    let (root, _) = manifest(root)?;
    let initial = build_with_profile(&root, BuildProfile::Dev)?;
    let mut active = initial["build_id"].as_str().unwrap().to_owned();
    let start = |value: &Value| {
        ServiceChild::spawn(
            ServiceRequest {
                native: Path::new(value["native"].as_str().unwrap()),
                project: &root,
                web: Path::new(value["web"].as_str().unwrap()),
                port,
            },
            ServiceMode::Dev,
        )
    };
    let mut child = start(&initial)?;
    let mut attempted = initial["source_hash"].as_str().unwrap().to_owned();
    let mut observation: Option<identity::NativeObservation> = None;
    loop {
        std::thread::sleep(Duration::from_millis(750));
        // Check the owned service before fallible manifest reads. An invalid
        // edit must not hide an already-exited child behind an endless retry.
        if let Some(exit) = child.try_wait()? {
            return Err(exit.error(ServiceMode::Dev));
        }
        let current = match manifest(&root).and_then(|(_, manifest)| {
            // An idle watcher still reads the input bytes. Only resolve their
            // dependency paths again when an input or the selected SDK changes.
            if let Some(sources) = &observation
                && sources.same_sdk(&manifest)
                && sources.verify().is_ok()
            {
                return Ok(sources.inputs.source_hash.clone());
            }
            let sources = identity::NativeObservation::resolve(&root, &manifest)?;
            let current = sources.inputs.source_hash.clone();
            observation = Some(sources);
            Ok(current)
        }) {
            Ok(current) => current,
            Err(error) => {
                eprintln!(
                    "{}",
                    json!({"event":"manifest_invalid","error":error,"preview":"last_successful_build"})
                );
                continue;
            }
        };
        if current != attempted {
            attempted = current;
            match build_with_profile(&root, BuildProfile::Dev) {
                Ok(next) => {
                    if next["build_id"] != active {
                        // Reap the previous direct child before binding its port.
                        child.terminate()?;
                        child = start(&next)?;
                        active = next["build_id"].as_str().unwrap().into();
                    }
                    attempted = next["source_hash"].as_str().unwrap().into();
                }
                Err(error) => eprintln!(
                    "{}",
                    json!({"event":"build_failed","error":error,"preview":"last_successful_build"})
                ),
            }
        }
    }
}
