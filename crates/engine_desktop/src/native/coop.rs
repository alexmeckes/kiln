//! Native desktop co-op client session over transport-agnostic authoritative RPC.
//!
//! Credentials stay strictly host-side: `CoopJoinConfig` redacts tickets in `Debug`
//! and error paths, and tickets never enter simulation checkpoints or stats.
use crate::Result;
use engine_core::FastSnapshotRing;
use engine_runtime::{
    Simulation,
    network::{
        Actions, FrameUpdate, InputAdmission, InputPacket, MAX_FUTURE_TICKS, NetworkIdentity,
        PredictedClient, PredictionReport, ServerFrame,
        transport::{NativeClientConfig, NativeNetworkClient},
        valid_peer,
    },
    presentation::PresentationHistory,
};
use serde::Serialize;
use std::{
    collections::BTreeMap,
    fmt, fs,
    io::Read,
    net::SocketAddr,
    path::Path,
    sync::mpsc,
    thread::{self, JoinHandle},
};

pub const MAX_TICKET_FILE_BYTES: usize = 64 * 1024;
pub const MIN_TICKET_BYTES: usize = 32;
pub const MAX_TICKET_BYTES: usize = 256;
pub const MIN_COOP_LEAD: u8 = 1;
pub const MAX_COOP_LEAD: u8 = (MAX_FUTURE_TICKS - 1) as u8;
pub const DEFAULT_COOP_LEAD: u8 = 2;

/// Validated join parameters for a native desktop co-op client.
///
/// `Debug` always redacts `ticket` so private invitations never leak into logs.
#[derive(Clone, PartialEq, Eq)]
pub struct CoopJoinConfig {
    pub addr: SocketAddr,
    pub peer: String,
    pub ticket: String,
    pub lead: u8,
}

impl fmt::Debug for CoopJoinConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CoopJoinConfig")
            .field("addr", &self.addr)
            .field("peer", &self.peer)
            .field("ticket", &"[REDACTED]")
            .field("lead", &self.lead)
            .finish()
    }
}

impl CoopJoinConfig {
    pub fn new(addr: SocketAddr, peer: String, ticket: String, lead: u8) -> Result<Self> {
        let config = Self {
            addr,
            peer,
            ticket,
            lead,
        };
        config.validate()?;
        Ok(config)
    }

    pub fn validate(&self) -> Result<()> {
        validate_addr(self.addr)?;
        validate_peer(&self.peer)?;
        validate_ticket(&self.ticket)?;
        validate_lead(self.lead)?;
        Ok(())
    }

    /// Load a private peer invitation ticket from either a JSON peer-to-ticket map
    /// (`{"alice": "<32..256 ASCII>"}`) or a single-line ticket file, enforcing a
    /// strict 64 KiB read bound and never echoing secret bytes in error messages.
    pub fn from_ticket_file(
        addr: SocketAddr,
        peer: String,
        ticket_file: &Path,
        lead: u8,
    ) -> Result<Self> {
        validate_addr(addr)?;
        validate_peer(&peer)?;
        validate_lead(lead)?;

        let meta = fs::symlink_metadata(ticket_file).map_err(|error| {
            format!(
                "Failed to inspect co-op ticket file '{}': {error}",
                ticket_file.display()
            )
        })?;
        if !meta.is_file() || meta.file_type().is_symlink() {
            return Err(format!(
                "Co-op ticket file '{}' must be an ordinary regular file",
                ticket_file.display()
            ));
        }
        if meta.len() > MAX_TICKET_FILE_BYTES as u64 {
            return Err(format!(
                "Co-op ticket file exceeds {MAX_TICKET_FILE_BYTES} byte limit"
            ));
        }

        let file = fs::File::open(ticket_file).map_err(|error| {
            format!(
                "Failed to open co-op ticket file '{}': {error}",
                ticket_file.display()
            )
        })?;
        let mut bytes = Vec::with_capacity((meta.len() as usize).min(MAX_TICKET_FILE_BYTES));
        file.take((MAX_TICKET_FILE_BYTES + 1) as u64)
            .read_to_end(&mut bytes)
            .map_err(|error| {
                format!(
                    "Failed to read co-op ticket file '{}': {error}",
                    ticket_file.display()
                )
            })?;
        if bytes.len() > MAX_TICKET_FILE_BYTES {
            return Err(format!(
                "Co-op ticket file exceeds {MAX_TICKET_FILE_BYTES} byte limit"
            ));
        }

        let text = std::str::from_utf8(&bytes)
            .map_err(|_| "Co-op ticket file must be valid UTF-8".to_owned())?;
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Err("Co-op ticket file is empty".into());
        }

        let ticket = if trimmed.starts_with('{') {
            let value = engine_model::parse_unique_json(trimmed, MAX_TICKET_FILE_BYTES)
                .map_err(|_| "Invalid co-op ticket file JSON map".to_owned())?;
            let map: BTreeMap<String, String> = serde_json::from_value(value).map_err(|_| {
                "Co-op ticket file JSON must be a string-to-string peer ticket map".to_owned()
            })?;
            map.get(&peer).cloned().ok_or_else(|| {
                format!("Co-op ticket file does not contain an entry for peer '{peer}'")
            })?
        } else {
            let mut lines = trimmed.lines();
            let first = lines.next().unwrap_or_default().trim();
            if lines.next().is_some() {
                return Err(
                    "Raw co-op ticket file must contain a single line or a JSON peer map".into(),
                );
            }
            first.to_owned()
        };

        Self::new(addr, peer, ticket, lead)
    }
}

fn validate_addr(addr: SocketAddr) -> Result<()> {
    if addr.port() == 0 {
        return Err("Co-op server address requires a non-zero port".into());
    }
    if addr.ip().is_unspecified() {
        return Err("Co-op server address cannot use an unspecified host IP".into());
    }
    Ok(())
}

fn validate_peer(peer: &str) -> Result<()> {
    if !valid_peer(peer) {
        return Err("Co-op peer must be 1..=32 ASCII characters ([A-Za-z0-9_-])".into());
    }
    Ok(())
}

fn validate_ticket(ticket: &str) -> Result<()> {
    if !(MIN_TICKET_BYTES..=MAX_TICKET_BYTES).contains(&ticket.len())
        || !ticket.bytes().all(|b| b.is_ascii_graphic())
    {
        return Err(format!(
            "Co-op invitation ticket must be {MIN_TICKET_BYTES}..={MAX_TICKET_BYTES} printable ASCII bytes"
        ));
    }
    Ok(())
}

fn validate_lead(lead: u8) -> Result<()> {
    if !(MIN_COOP_LEAD..=MAX_COOP_LEAD).contains(&lead) {
        return Err(format!(
            "Co-op prediction lead must be within {MIN_COOP_LEAD}..={MAX_COOP_LEAD} ticks"
        ));
    }
    Ok(())
}

/// Inbound asynchronous event delivered from a non-blocking [`CoopTransport`] worker.
pub enum CoopAsyncEvent {
    InputReceipt(InputAdmission),
    Update(Box<FrameUpdate>),
    Frame(Box<ServerFrame>),
    Error(String),
}

/// Transport boundary for native co-op client RPCs.
///
/// Matches the exact authoritative contract in `engine_runtime::network` so
/// concrete transports (such as [`NonBlockingTcpTransport`], synchronous
/// [`NativeNetworkClient`], or deterministic in-memory loopback servers) plug in
/// without protocol glue.
pub trait CoopTransport {
    fn join(&mut self, peer: &str, ticket: &str, identity: NetworkIdentity) -> Result<ServerFrame>;

    fn send_input(&mut self, ticket: &str, packet: InputPacket) -> Result<InputAdmission>;

    fn poll_update(
        &mut self,
        peer: &str,
        ticket: &str,
        generation: u64,
        acknowledged: Option<String>,
    ) -> Result<FrameUpdate>;

    fn poll(&mut self, peer: &str, ticket: &str, generation: u64) -> Result<ServerFrame>;

    fn disconnect(&mut self, peer: &str, ticket: &str, generation: u64) -> Result<()>;

    /// Returns `true` when this transport performs socket I/O off the render/window
    /// thread so `step_actions` and `poll_authoritative` never block waiting on replies.
    fn is_nonblocking(&self) -> bool {
        false
    }

    /// Enqueues an input packet on a non-blocking transport without waiting for the reply.
    fn enqueue_input(&mut self, ticket: &str, packet: InputPacket) -> Result<()> {
        self.send_input(ticket, packet).map(|_| ())
    }

    /// Requests an asynchronous delta `PollUpdate` on a non-blocking transport.
    fn request_poll(
        &mut self,
        _peer: &str,
        _ticket: &str,
        _generation: u64,
        _acknowledged: Option<String>,
    ) -> Result<()> {
        Ok(())
    }

    /// Requests an asynchronous full `ServerFrame` fallback poll on a non-blocking transport.
    fn request_full_poll(&mut self, _peer: &str, _ticket: &str, _generation: u64) -> Result<()> {
        Ok(())
    }

    /// Drains all already-completed asynchronous events without blocking.
    fn drain_events(&mut self) -> Vec<CoopAsyncEvent> {
        Vec::new()
    }
}

impl CoopTransport for NativeNetworkClient {
    fn join(&mut self, peer: &str, ticket: &str, identity: NetworkIdentity) -> Result<ServerFrame> {
        NativeNetworkClient::join(self, peer, ticket, identity)
    }

    fn send_input(&mut self, ticket: &str, packet: InputPacket) -> Result<InputAdmission> {
        NativeNetworkClient::send_input(self, ticket, packet).map(|receipt| receipt.admission)
    }

    fn poll_update(
        &mut self,
        peer: &str,
        ticket: &str,
        generation: u64,
        acknowledged: Option<String>,
    ) -> Result<FrameUpdate> {
        NativeNetworkClient::poll_update(self, peer, ticket, generation, acknowledged)
    }

    fn poll(&mut self, peer: &str, ticket: &str, generation: u64) -> Result<ServerFrame> {
        NativeNetworkClient::poll(self, peer, ticket, generation)
    }

    fn disconnect(&mut self, peer: &str, ticket: &str, generation: u64) -> Result<()> {
        NativeNetworkClient::disconnect(self, peer, ticket, generation)
    }
}

enum TcpIoCommand {
    SendInput(InputPacket),
    RequestPoll {
        generation: u64,
        acknowledged: Option<String>,
    },
    RequestFullPoll {
        generation: u64,
    },
    Disconnect {
        generation: u64,
    },
}

enum TcpTransportState {
    PreJoin(Option<NativeNetworkClient>),
    Running {
        cmd_tx: Option<mpsc::Sender<TcpIoCommand>>,
        event_rx: mpsc::Receiver<CoopAsyncEvent>,
        worker: Option<JoinHandle<()>>,
        poll_in_flight: bool,
    },
}

/// Non-blocking TCP co-op transport wrapping [`NativeNetworkClient`] on a dedicated
/// background I/O thread communicating over `mpsc` channels so the window/render loop
/// never blocks waiting on network replies.
pub struct NonBlockingTcpTransport {
    state: TcpTransportState,
}

impl fmt::Debug for NonBlockingTcpTransport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let phase = match &self.state {
            TcpTransportState::PreJoin(_) => "pre_join",
            TcpTransportState::Running { poll_in_flight, .. } => {
                if *poll_in_flight {
                    "running(poll_in_flight)"
                } else {
                    "running(idle)"
                }
            }
        };
        f.debug_struct("NonBlockingTcpTransport")
            .field("phase", &phase)
            .finish()
    }
}

impl NonBlockingTcpTransport {
    pub fn connect(addr: SocketAddr) -> Result<Self> {
        Self::connect_with_config(addr, NativeClientConfig::default())
    }

    pub fn connect_with_config(addr: SocketAddr, config: NativeClientConfig) -> Result<Self> {
        let client = NativeNetworkClient::connect(addr, config)?;
        Ok(Self {
            state: TcpTransportState::PreJoin(Some(client)),
        })
    }
}

fn run_tcp_coop_worker(
    mut client: NativeNetworkClient,
    peer: String,
    ticket: String,
    cmd_rx: mpsc::Receiver<TcpIoCommand>,
    event_tx: mpsc::Sender<CoopAsyncEvent>,
) {
    while let Ok(first) = cmd_rx.recv() {
        let mut inputs: Vec<InputPacket> = Vec::new();
        let mut latest_poll: Option<(u64, Option<String>)> = None;
        let mut full_poll_gen: Option<u64> = None;
        let mut disconnect_gen: Option<u64> = None;

        let mut push_cmd = |cmd: TcpIoCommand| match cmd {
            TcpIoCommand::SendInput(packet) => inputs.push(packet),
            TcpIoCommand::RequestPoll {
                generation,
                acknowledged,
            } => {
                latest_poll = Some((generation, acknowledged));
            }
            TcpIoCommand::RequestFullPoll { generation } => {
                full_poll_gen = Some(generation);
            }
            TcpIoCommand::Disconnect { generation } => {
                disconnect_gen = Some(generation);
            }
        };
        push_cmd(first);
        while let Ok(next) = cmd_rx.try_recv() {
            push_cmd(next);
        }

        if let Some(generation) = disconnect_gen {
            let _ = client.disconnect(&peer, &ticket, generation);
            break;
        }

        for packet in inputs {
            let generation = packet.generation;
            match client.send_input(&ticket, packet) {
                Ok(receipt) => {
                    if event_tx
                        .send(CoopAsyncEvent::InputReceipt(receipt.admission))
                        .is_err()
                    {
                        return;
                    }
                }
                Err(error) if error == "Stale session or ownership epoch" => {
                    match client.poll(&peer, &ticket, generation) {
                        Ok(frame) => {
                            if event_tx
                                .send(CoopAsyncEvent::Frame(Box::new(frame)))
                                .is_err()
                            {
                                return;
                            }
                        }
                        Err(poll_err) => {
                            let _ = event_tx.send(CoopAsyncEvent::Error(poll_err));
                        }
                    }
                }
                Err(error) => {
                    if event_tx.send(CoopAsyncEvent::Error(error)).is_err() {
                        return;
                    }
                }
            }
        }

        if let Some(generation) = full_poll_gen {
            match client.poll(&peer, &ticket, generation) {
                Ok(frame) => {
                    if event_tx
                        .send(CoopAsyncEvent::Frame(Box::new(frame)))
                        .is_err()
                    {
                        return;
                    }
                }
                Err(error) => {
                    if event_tx.send(CoopAsyncEvent::Error(error)).is_err() {
                        return;
                    }
                }
            }
        } else if let Some((generation, acknowledged)) = latest_poll {
            match client.poll_update(&peer, &ticket, generation, acknowledged) {
                Ok(update) => {
                    if event_tx
                        .send(CoopAsyncEvent::Update(Box::new(update)))
                        .is_err()
                    {
                        return;
                    }
                }
                Err(_) => match client.poll(&peer, &ticket, generation) {
                    Ok(frame) => {
                        if event_tx
                            .send(CoopAsyncEvent::Frame(Box::new(frame)))
                            .is_err()
                        {
                            return;
                        }
                    }
                    Err(error) => {
                        if event_tx.send(CoopAsyncEvent::Error(error)).is_err() {
                            return;
                        }
                    }
                },
            }
        }
    }
}

impl CoopTransport for NonBlockingTcpTransport {
    fn join(&mut self, peer: &str, ticket: &str, identity: NetworkIdentity) -> Result<ServerFrame> {
        let mut client = match &mut self.state {
            TcpTransportState::PreJoin(slot) => slot
                .take()
                .ok_or_else(|| "Non-blocking TCP transport already joined".to_owned())?,
            TcpTransportState::Running { .. } => {
                return Err("Non-blocking TCP transport already joined".into());
            }
        };
        let frame = client.join(peer, ticket, identity)?;
        let (cmd_tx, cmd_rx) = mpsc::channel();
        let (event_tx, event_rx) = mpsc::channel();
        let worker_peer = peer.to_owned();
        let worker_ticket = ticket.to_owned();
        let worker = thread::Builder::new()
            .name("kiln-coop-tcp-io".into())
            .spawn(move || {
                run_tcp_coop_worker(client, worker_peer, worker_ticket, cmd_rx, event_tx);
            })
            .map_err(|error| format!("Failed to spawn co-op I/O thread: {error}"))?;
        self.state = TcpTransportState::Running {
            cmd_tx: Some(cmd_tx),
            event_rx,
            worker: Some(worker),
            poll_in_flight: false,
        };
        Ok(frame)
    }

    fn send_input(&mut self, ticket: &str, packet: InputPacket) -> Result<InputAdmission> {
        self.enqueue_input(ticket, packet)?;
        Ok(InputAdmission::Queued)
    }

    fn poll_update(
        &mut self,
        _peer: &str,
        _ticket: &str,
        _generation: u64,
        _acknowledged: Option<String>,
    ) -> Result<FrameUpdate> {
        Err("Use non-blocking request_poll/drain_events on NonBlockingTcpTransport".into())
    }

    fn poll(&mut self, _peer: &str, _ticket: &str, _generation: u64) -> Result<ServerFrame> {
        Err("Use non-blocking request_full_poll/drain_events on NonBlockingTcpTransport".into())
    }

    fn disconnect(&mut self, _peer: &str, _ticket: &str, generation: u64) -> Result<()> {
        if let TcpTransportState::Running { cmd_tx, worker, .. } = &mut self.state {
            if let Some(tx) = cmd_tx.take() {
                let _ = tx.send(TcpIoCommand::Disconnect { generation });
            }
            if let Some(handle) = worker.take() {
                let _ = handle.join();
            }
        }
        Ok(())
    }

    fn is_nonblocking(&self) -> bool {
        matches!(self.state, TcpTransportState::Running { .. })
    }

    fn enqueue_input(&mut self, _ticket: &str, packet: InputPacket) -> Result<()> {
        let TcpTransportState::Running {
            cmd_tx: Some(tx), ..
        } = &self.state
        else {
            return Err("Non-blocking TCP co-op transport is not connected".into());
        };
        tx.send(TcpIoCommand::SendInput(packet))
            .map_err(|_| "Co-op background I/O thread terminated".to_owned())
    }

    fn request_poll(
        &mut self,
        _peer: &str,
        _ticket: &str,
        generation: u64,
        acknowledged: Option<String>,
    ) -> Result<()> {
        let TcpTransportState::Running {
            cmd_tx: Some(tx),
            poll_in_flight,
            ..
        } = &mut self.state
        else {
            return Err("Non-blocking TCP co-op transport is not connected".into());
        };
        if *poll_in_flight {
            return Ok(());
        }
        tx.send(TcpIoCommand::RequestPoll {
            generation,
            acknowledged,
        })
        .map_err(|_| "Co-op background I/O thread terminated".to_owned())?;
        *poll_in_flight = true;
        Ok(())
    }

    fn request_full_poll(&mut self, _peer: &str, _ticket: &str, generation: u64) -> Result<()> {
        let TcpTransportState::Running {
            cmd_tx: Some(tx),
            poll_in_flight,
            ..
        } = &mut self.state
        else {
            return Err("Non-blocking TCP co-op transport is not connected".into());
        };
        tx.send(TcpIoCommand::RequestFullPoll { generation })
            .map_err(|_| "Co-op background I/O thread terminated".to_owned())?;
        *poll_in_flight = true;
        Ok(())
    }

    fn drain_events(&mut self) -> Vec<CoopAsyncEvent> {
        let TcpTransportState::Running {
            event_rx,
            poll_in_flight,
            ..
        } = &mut self.state
        else {
            return Vec::new();
        };
        let mut events = Vec::new();
        while let Ok(event) = event_rx.try_recv() {
            if matches!(
                event,
                CoopAsyncEvent::Update(_) | CoopAsyncEvent::Frame(_) | CoopAsyncEvent::Error(_)
            ) {
                *poll_in_flight = false;
            }
            events.push(event);
        }
        events
    }
}

impl NativeCoopSession<NonBlockingTcpTransport> {
    /// Connect over persistent `TCP_NODELAY` framing to a live `NativeNetworkHost`
    /// backed by a non-blocking background I/O thread so the desktop window loop
    /// never blocks waiting on synchronous network replies.
    pub fn connect_tcp(config: CoopJoinConfig, simulation: Simulation) -> Result<Self> {
        config.validate()?;
        let transport = NonBlockingTcpTransport::connect(config.addr)?;
        Self::connect(transport, config, simulation)
    }

    /// Connects over persistent `TCP_NODELAY` with explicit [`NativeClientConfig`]
    /// timeouts on a non-blocking background I/O thread.
    pub fn connect_tcp_with_config(
        config: CoopJoinConfig,
        simulation: Simulation,
        client_config: NativeClientConfig,
    ) -> Result<Self> {
        config.validate()?;
        let transport = NonBlockingTcpTransport::connect_with_config(config.addr, client_config)?;
        Self::connect(transport, config, simulation)
    }
}

/// Host-only telemetry for an active or disconnected native co-op session.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct CoopStats {
    pub connected: bool,
    pub peer: String,
    pub generation: u64,
    pub server_tick: u64,
    pub predicted_tick: u64,
    pub reconciliations: u64,
    pub late_inputs: u64,
    pub scene_reloads: u64,
    pub last_error: Option<String>,
}

/// Client-side authoritative co-op session driving `PredictedClient` and
/// `PresentationHistory` over any `CoopTransport`.
pub struct NativeCoopSession<T: CoopTransport> {
    transport: T,
    config: CoopJoinConfig,
    simulation: Simulation,
    client: PredictedClient,
    presentation: PresentationHistory,
    snapshots: FastSnapshotRing,
    acknowledged: Option<String>,
    sequence: u64,
    stats: CoopStats,
    disconnected: bool,
}

impl<T: CoopTransport> fmt::Debug for NativeCoopSession<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NativeCoopSession")
            .field("config", &self.config)
            .field("sequence", &self.sequence)
            .field("stats", &self.stats)
            .field("disconnected", &self.disconnected)
            .finish()
    }
}

impl<T: CoopTransport> NativeCoopSession<T> {
    /// Join an authoritative co-op session, bind `PredictedClient`, and initialize
    /// `PresentationHistory` from the welcome frame.
    pub fn connect(
        mut transport: T,
        config: CoopJoinConfig,
        mut simulation: Simulation,
    ) -> Result<Self> {
        config.validate()?;
        let identity = NetworkIdentity::of(&simulation);
        let frame = transport.join(&config.peer, &config.ticket, identity)?;
        let generation = frame.generation;
        let presentation_epoch = frame.presentation_epoch;
        let server_tick = frame.checkpoint.tick;
        let late_inputs = frame.late_inputs;
        let sequence = frame.received_sequence;

        let client = match PredictedClient::connect(&mut simulation, frame, u64::from(config.lead))
        {
            Ok(client) => client,
            Err(error) => {
                let _ = transport.disconnect(&config.peer, &config.ticket, generation);
                return Err(error);
            }
        };

        let acknowledged = client.acknowledged_frame().ok();
        let mut presentation = PresentationHistory::default();
        presentation.set_enabled(true, simulation.engine());
        presentation.network_connect(
            simulation.engine(),
            client.peer().to_owned(),
            presentation_epoch,
        );
        presentation.snap(simulation.engine());

        let stats = CoopStats {
            connected: true,
            peer: config.peer.clone(),
            generation: client.generation(),
            server_tick,
            predicted_tick: simulation.engine().tick(),
            reconciliations: 0,
            late_inputs,
            scene_reloads: 0,
            last_error: None,
        };

        let mut snapshots = FastSnapshotRing::new((MAX_FUTURE_TICKS as usize).saturating_add(2));
        let _ = snapshots.capture(simulation.engine());

        Ok(Self {
            transport,
            config,
            simulation,
            client,
            presentation,
            snapshots,
            acknowledged,
            sequence,
            stats,
            disconnected: false,
        })
    }

    /// Predict one local input tick, transmit the resulting `InputPacket`, poll for a
    /// delta `FrameUpdate` (falling back to full `ServerFrame` if needed),
    /// reconcile `PredictedClient`, and advance `PresentationHistory`.
    ///
    /// When backed by a non-blocking transport (such as [`NonBlockingTcpTransport`]),
    /// this returns immediately without blocking the window/render loop on network I/O.
    pub fn step_actions(&mut self, actions: Actions) -> Result<PredictionReport> {
        if self.disconnected || !self.stats.connected {
            return Err("Co-op session is disconnected".into());
        }

        if self.transport.is_nonblocking() {
            return self.step_actions_nonblocking(actions);
        }

        let packet = match self.client.predict(&mut self.simulation, actions) {
            Ok(packet) => packet,
            Err(error) => {
                self.stats.last_error = Some(error.clone());
                return Err(error);
            }
        };
        self.sequence = packet.sequence;
        self.stats.predicted_tick = self.simulation.engine().tick();
        let _ = self.snapshots.capture(self.simulation.engine());
        self.presentation.observe(self.simulation.engine());

        let epoch_before = self.client.authoritative_frame().ownership_epoch;
        let admission = match self.transport.send_input(&self.config.ticket, packet) {
            Ok(admission) => Some(admission),
            Err(error) if error == "Stale session or ownership epoch" => {
                // Host may have advanced ownership_epoch (transfer or live scene hot-reload);
                // poll the authoritative frame to reconcile before deciding whether this failed.
                let report = self.poll_authoritative()?;
                if report.reloaded_scene
                    || self.client.authoritative_frame().ownership_epoch > epoch_before
                {
                    return Ok(report);
                }
                self.stats.last_error = Some(error.clone());
                return Err(error);
            }
            Err(error) => {
                self.stats.last_error = Some(error.clone());
                return Err(error);
            }
        };
        if admission == Some(InputAdmission::Late) {
            self.stats.late_inputs = self.stats.late_inputs.saturating_add(1);
        }

        self.poll_authoritative()
    }

    fn step_actions_nonblocking(&mut self, actions: Actions) -> Result<PredictionReport> {
        let mut latest_report = self.drain_nonblocking_events()?;

        match self.client.predict(&mut self.simulation, actions) {
            Ok(packet) => {
                self.sequence = packet.sequence;
                self.stats.predicted_tick = self.simulation.engine().tick();
                let _ = self.snapshots.capture(self.simulation.engine());
                self.presentation.observe(self.simulation.engine());
                if let Err(error) = self.transport.enqueue_input(&self.config.ticket, packet) {
                    self.stats.last_error = Some(error.clone());
                    return Err(error);
                }
            }
            Err(error) if error.starts_with("Prediction window full") => {
                // Server replies have not caught up yet: hold local prediction tick without
                // blocking or killing the render loop, and request a poll immediately.
                self.stats.last_error = Some(error);
            }
            Err(error) => {
                self.stats.last_error = Some(error.clone());
                return Err(error);
            }
        }

        let _ = self.transport.request_poll(
            &self.config.peer,
            &self.config.ticket,
            self.client.generation(),
            self.acknowledged.clone(),
        );

        let post = self.drain_nonblocking_events()?;
        if !post.ignored {
            latest_report = post;
        }
        Ok(latest_report)
    }

    /// Poll the server for the latest authoritative delta (with automatic fallback
    /// to a full `ServerFrame` on delta failure or base mismatch), reconcile
    /// `PredictedClient`, and update `PresentationHistory`.
    ///
    /// On a non-blocking transport this triggers a background poll (if idle) and
    /// drains any already-received frames without waiting on socket I/O.
    pub fn poll_authoritative(&mut self) -> Result<PredictionReport> {
        if self.disconnected || !self.stats.connected {
            return Err("Co-op session is disconnected".into());
        }

        if self.transport.is_nonblocking() {
            if let Err(error) = self.transport.request_poll(
                &self.config.peer,
                &self.config.ticket,
                self.client.generation(),
                self.acknowledged.clone(),
            ) {
                self.stats.last_error = Some(error.clone());
                return Err(error);
            }
            return self.drain_nonblocking_events();
        }

        let frame = self.fetch_authoritative_frame()?;
        self.apply_authoritative_frame(frame)
    }

    fn drain_nonblocking_events(&mut self) -> Result<PredictionReport> {
        let events = self.transport.drain_events();
        let mut latest_report: Option<PredictionReport> = None;
        for event in events {
            match event {
                CoopAsyncEvent::InputReceipt(InputAdmission::Late) => {
                    self.stats.late_inputs = self.stats.late_inputs.saturating_add(1);
                }
                CoopAsyncEvent::InputReceipt(_) => {}
                CoopAsyncEvent::Update(update) => {
                    match update.reconstruct(Some(self.client.authoritative_frame())) {
                        Ok(frame) => {
                            latest_report = Some(self.apply_authoritative_frame(frame)?);
                        }
                        Err(_) => {
                            self.acknowledged = None;
                            let _ = self.transport.request_full_poll(
                                &self.config.peer,
                                &self.config.ticket,
                                self.client.generation(),
                            );
                        }
                    }
                }
                CoopAsyncEvent::Frame(frame) => {
                    latest_report = Some(self.apply_authoritative_frame(*frame)?);
                }
                CoopAsyncEvent::Error(error) => {
                    self.stats.last_error = Some(error);
                }
            }
        }
        Ok(latest_report.unwrap_or(PredictionReport {
            ignored: true,
            authoritative_tick: self.stats.server_tick,
            predicted_tick: self.simulation.engine().tick(),
            replayed_ticks: 0,
            corrected: false,
            corrections: self.stats.reconciliations,
            pending: 0,
            reloaded_scene: false,
            world_correction_distance_m: 0.0,
            platform_correction_distance_m: 0.0,
        }))
    }

    fn apply_authoritative_frame(&mut self, frame: ServerFrame) -> Result<PredictionReport> {
        let presentation_epoch = frame.presentation_epoch;
        let frame_late_inputs = frame.late_inputs;

        let presentation = &mut self.presentation;
        let report = self
            .client
            .receive_with_authoritative(&mut self.simulation, frame, |authoritative| {
                presentation.network_observe(authoritative, presentation_epoch);
            })
            .inspect_err(|error| {
                self.stats.last_error = Some(error.clone());
            })?;

        if report.reloaded_scene {
            self.stats.scene_reloads = self.stats.scene_reloads.saturating_add(1);
            self.presentation.network_connect(
                self.simulation.engine(),
                self.client.peer().to_owned(),
                presentation_epoch,
            );
            self.presentation.snap(self.simulation.engine());
            self.snapshots.clear();
            let _ = self.snapshots.capture(self.simulation.engine());
        } else if !report.ignored {
            self.presentation
                .network_reconciled(self.simulation.engine());
            let _ = self.snapshots.capture(self.simulation.engine());
        }

        self.acknowledged = self.client.acknowledged_frame().ok();
        self.stats.server_tick = report.authoritative_tick;
        self.stats.predicted_tick = report.predicted_tick;
        self.stats.reconciliations = report.corrections;
        self.stats.late_inputs = self.stats.late_inputs.max(frame_late_inputs);
        self.stats.last_error = None;
        Ok(report)
    }

    fn fetch_authoritative_frame(&mut self) -> Result<ServerFrame> {
        let generation = self.client.generation();
        match self.transport.poll_update(
            &self.config.peer,
            &self.config.ticket,
            generation,
            self.acknowledged.clone(),
        ) {
            Ok(update) => match update.reconstruct(Some(self.client.authoritative_frame())) {
                Ok(frame) => Ok(frame),
                Err(_) => {
                    self.acknowledged = None;
                    self.transport
                        .poll(&self.config.peer, &self.config.ticket, generation)
                        .inspect_err(|error| {
                            self.stats.last_error = Some(error.clone());
                        })
                }
            },
            Err(_) => {
                self.acknowledged = None;
                self.transport
                    .poll(&self.config.peer, &self.config.ticket, generation)
                    .inspect_err(|error| {
                        self.stats.last_error = Some(error.clone());
                    })
            }
        }
    }

    /// Idempotent clean disconnect; also invoked automatically on drop.
    pub fn disconnect(&mut self) -> Result<()> {
        if self.disconnected {
            return Ok(());
        }
        self.disconnected = true;
        self.stats.connected = false;
        self.presentation.network_disconnect();
        self.presentation.snap(self.simulation.engine());
        if let Err(error) = self.transport.disconnect(
            &self.config.peer,
            &self.config.ticket,
            self.client.generation(),
        ) {
            self.stats.last_error = Some(error.clone());
            return Err(error);
        }
        Ok(())
    }

    pub fn simulation(&self) -> &Simulation {
        &self.simulation
    }

    pub fn stats(&self) -> &CoopStats {
        &self.stats
    }

    pub fn presentation(&self) -> &PresentationHistory {
        &self.presentation
    }

    /// Bounded in-memory [`FastSnapshotRing`] capturing predicted and reconciled states
    /// without JSON serialization.
    pub fn snapshot_ring(&self) -> &FastSnapshotRing {
        &self.snapshots
    }

    /// Deterministic O(dirty) 32-byte Merkle-chunk state fingerprint of the local
    /// simulation state for zero-allocation desync verification.
    pub fn fast_state_hash(&self) -> Result<[u8; 32]> {
        self.simulation.engine().fast_state_hash()
    }

    /// Compares the local simulation state against `expected` using O(dirty) 32-byte
    /// Merkle-chunk hashing.
    pub fn verify_fast_state_hash(&self, expected: &[u8; 32]) -> Result<bool> {
        Ok(self.fast_state_hash()? == *expected)
    }

    pub fn presentation_mut(&mut self) -> &mut PresentationHistory {
        &mut self.presentation
    }

    pub fn set_render_elapsed(&mut self, seconds: f32) -> Result<()> {
        self.presentation.network_elapsed(seconds)
    }

    pub fn config(&self) -> &CoopJoinConfig {
        &self.config
    }

    pub fn acknowledged(&self) -> Option<&str> {
        self.acknowledged.as_deref()
    }

    pub fn sequence(&self) -> u64 {
        self.sequence
    }

    pub fn transport(&self) -> &T {
        &self.transport
    }

    pub fn transport_mut(&mut self) -> &mut T {
        &mut self.transport
    }
}

impl<T: CoopTransport> Drop for NativeCoopSession<T> {
    fn drop(&mut self) {
        let _ = self.disconnect();
    }
}

#[cfg(test)]
#[path = "coop_tests.rs"]
mod tests;
