//! The protocol client. No threads or async of its own: [`super::socket`] runs
//! the socket (a thread natively, the browser on wasm) and wakes the UI; the app
//! calls [`Client::poll`] every frame, which applies events to the
//! [`Store`] and returns what the UI may want to react to.
//!
//! Lifecycle: resolve endpoint → open socket (bearer token) → `Hello` (with
//! resume) → `Welcome` (replay or snapshot) → live events. A close, an error
//! or a seq gap drops the socket and retries with backoff, resuming from the
//! store's epoch and seq.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use ewebsock::{WsEvent, WsMessage, WsReceiver};
use rabbit_protocol::{
    ClientMessage, ErrorCode, Hello, PROTOCOL_VERSION, PendingPairing, ProtocolError, Reply,
    Request, RequestId, ResumeFrom, ServerMessage, Start, TerminalBytes, TerminalExit,
};
use web_time::Instant;

use super::socket;
use crate::state::{Connection, Store};

/// Where to connect and with which token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    /// `ws://127.0.0.1:<port>/`, or `wss://<host>/ws` in the browser.
    pub url: String,
    /// Sent with the socket (see [`super::socket`]) and with preview requests.
    pub token: Option<String>,
}

/// Looked up before every connection attempt, so a daemon that restarted on
/// another port (or was just started) is found.
pub trait EndpointSource {
    /// `Err` = not reachable yet; the client retries later.
    fn resolve(&mut self) -> Result<Endpoint, String>;
}

impl EndpointSource for Endpoint {
    fn resolve(&mut self) -> Result<Endpoint, String> {
        Ok(self.clone())
    }
}

/// What happened during a poll that the UI may react to.
#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    /// Handshake done. `snapshot`: the store was rebuilt (reload timelines).
    Welcome {
        snapshot: bool,
    },
    Replied {
        request: Request,
        reply: Reply,
    },
    /// `request` is `None` for failures not tied to a request.
    Failed {
        request: Option<Request>,
        error: ProtocolError,
    },
    /// The connection dropped; pending requests were failed.
    Lost {
        error: String,
    },
}

/// Time one poll spends applying frames before the UI gets a turn: a program
/// that floods its terminal must not freeze the window.
const POLL_BUDGET: Duration = Duration::from_millis(8);
const BACKOFF_MAX: Duration = Duration::from_secs(5);
/// Only a different daemon build fixes this; check rarely.
const INCOMPATIBLE_RETRY: Duration = Duration::from_secs(30);

enum Phase {
    Opening,
    AwaitWelcome,
    Live,
}

struct Socket {
    tx: socket::Sender,
    rx: WsReceiver,
    phase: Phase,
}

pub struct Client {
    source: Box<dyn EndpointSource>,
    wake: Arc<dyn Fn() + Send + Sync>,
    socket: Option<Socket>,
    next_id: RequestId,
    pending: HashMap<RequestId, Request>,
    /// Failures for requests made while not live, reported on the next poll.
    refused: Vec<Outcome>,
    retry_at: Option<Instant>,
    attempt: u32,
    /// [`refresh`](Client::refresh) was asked for.
    stale: bool,
    /// What the current (or last) socket was opened to.
    endpoint: Option<Endpoint>,
}

impl Client {
    /// Connects on the first [`poll`](Self::poll). `wake` is called from the
    /// socket thread on every incoming frame (e.g. `ctx.request_repaint()`).
    pub fn new(
        source: impl EndpointSource + 'static,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        Self {
            source: Box::new(source),
            wake: Arc::new(wake),
            socket: None,
            next_id: 0,
            pending: HashMap::new(),
            refused: Vec::new(),
            retry_at: Some(Instant::now()),
            attempt: 0,
            stale: false,
            endpoint: None,
        }
    }

    /// Where the daemon's HTTP side is (mockup previews).
    pub fn endpoint(&self) -> Option<&Endpoint> {
        self.endpoint.as_ref()
    }

    pub fn is_live(&self) -> bool {
        matches!(
            self.socket,
            Some(Socket {
                phase: Phase::Live,
                ..
            })
        )
    }

    /// Send a request. Refused (as a `Failed` outcome on the next poll) when
    /// not connected: nothing is queued across reconnects.
    pub fn request(&mut self, request: Request) -> RequestId {
        self.next_id += 1;
        let id = self.next_id;
        match &mut self.socket {
            Some(
                socket @ Socket {
                    phase: Phase::Live, ..
                },
            ) => {
                send(
                    &mut socket.tx,
                    &ClientMessage::Request {
                        id,
                        request: request.clone(),
                    },
                );
                self.pending.insert(id, request);
            }
            _ => self.refused.push(Outcome::Failed {
                request: Some(request),
                error: ProtocolError {
                    code: ErrorCode::Internal,
                    message: "rabbitd에 연결되어 있지 않아요".into(),
                },
            }),
        }
        id
    }

    /// Dial again on the next poll, giving up the current socket: after a
    /// phone browser was in the background or the network changed, a socket can
    /// be dead without ever saying so. The events resume where they stopped.
    pub fn refresh(&mut self) {
        self.stale = true;
    }

    /// How long until the client needs another poll without a socket wake-up
    /// (pass to `ctx.request_repaint_after`).
    pub fn next_poll(&self) -> Option<Duration> {
        self.retry_at
            .map(|at| at.saturating_duration_since(Instant::now()))
    }

    /// Drive the connection and apply everything received to `store`.
    pub fn poll(&mut self, store: &mut Store) -> Vec<Outcome> {
        let mut out = std::mem::take(&mut self.refused);
        if std::mem::take(&mut self.stale) {
            self.drop_socket(store, "다시 연결해요".into(), &mut out);
            self.attempt = 0;
            self.retry_at = Some(Instant::now());
        }
        if self.socket.is_none() && self.retry_at.is_some_and(|at| Instant::now() >= at) {
            self.retry_at = None;
            self.open(store);
        }
        let started = Instant::now();
        while let Some(event) = self.socket.as_ref().and_then(|s| s.rx.try_recv()) {
            match event {
                WsEvent::Opened => self.hello(store),
                WsEvent::Message(WsMessage::Text(text)) => {
                    match serde_json::from_str::<ServerMessage>(&text) {
                        Ok(message) => self.receive(store, message, &mut out),
                        Err(error) => {
                            self.drop_socket(store, format!("알 수 없는 프레임: {error}"), &mut out)
                        }
                    }
                }
                WsEvent::Message(_) => {}
                WsEvent::Error(error) => self.drop_socket(store, error, &mut out),
                WsEvent::Closed => self.drop_socket(store, "연결이 닫혔어요".into(), &mut out),
            }
            if started.elapsed() > POLL_BUDGET {
                (self.wake)();
                break;
            }
        }
        out
    }

    fn open(&mut self, store: &mut Store) {
        let endpoint = match self.source.resolve() {
            Ok(endpoint) => endpoint,
            Err(error) => return self.schedule(store, error),
        };
        let wake = self.wake.clone();
        match socket::connect(&endpoint, move || wake()) {
            Ok((tx, rx)) => {
                if store.connection != Connection::Connected && self.attempt == 0 {
                    store.connection = Connection::Connecting;
                }
                self.endpoint = Some(endpoint);
                self.socket = Some(Socket {
                    tx,
                    rx,
                    phase: Phase::Opening,
                });
            }
            Err(error) => self.schedule(store, error),
        }
    }

    fn hello(&mut self, store: &Store) {
        let Some(socket) = &mut self.socket else {
            return;
        };
        let resume = store.epoch.clone().map(|epoch| ResumeFrom {
            epoch,
            seq: store.seq,
        });
        send(
            &mut socket.tx,
            &ClientMessage::Hello(Hello {
                protocol_version: PROTOCOL_VERSION,
                resume,
            }),
        );
        socket.phase = Phase::AwaitWelcome;
    }

    fn receive(&mut self, store: &mut Store, message: ServerMessage, out: &mut Vec<Outcome>) {
        match message {
            ServerMessage::Welcome(welcome) => {
                let snapshot = match welcome.start {
                    Start::Snapshot { seq, snapshot } => {
                        store.reset(welcome.environment, welcome.epoch, seq, snapshot);
                        true
                    }
                    Start::Replay => {
                        store.environment = Some(welcome.environment);
                        false
                    }
                };
                store.connection = Connection::Connected;
                self.attempt = 0;
                if let Some(socket) = &mut self.socket {
                    socket.phase = Phase::Live;
                }
                out.push(Outcome::Welcome { snapshot });
                // Attachments end with the connection; the shells do not.
                self.request(Request::ListTerminals { project_id: None });
            }
            ServerMessage::Event { seq, event } => {
                if let Err(gap) = store.apply(seq, event) {
                    let error =
                        format!("이벤트 순서가 끊겼어요 ({} 대신 {})", gap.expected, gap.got);
                    self.drop_socket(store, error, out);
                    // A gap is not the server's fault: resume right away.
                    self.retry_at = Some(Instant::now());
                }
            }
            ServerMessage::Reply { id, reply } => {
                if let Some(request) = self.pending.remove(&id) {
                    route_reply(store, &request, &reply);
                    if let Reply::Terminals { terminals } = &reply {
                        for terminal_id in store.terminals.listed(terminals) {
                            self.request(Request::TerminalAttach { terminal_id });
                        }
                    }
                    out.push(Outcome::Replied { request, reply });
                }
            }
            ServerMessage::Failure { id, error } => {
                let request = id.and_then(|id| self.pending.remove(&id));
                if let Some(request) = &request {
                    abort(store, request, error.code);
                }
                if id.is_none() && error.code == ErrorCode::IncompatibleVersion {
                    store.connection = Connection::Incompatible {
                        message: error.message.clone(),
                    };
                    self.socket = None;
                    self.retry_at = Some(Instant::now() + INCOMPATIBLE_RETRY);
                }
                out.push(Outcome::Failed { request, error });
            }
            ServerMessage::TerminalOutput {
                terminal_id,
                data,
                skipped,
            } => {
                let replies = store.terminals.output(&terminal_id, &data.0, skipped);
                if !replies.is_empty() {
                    let data = TerminalBytes(replies);
                    self.request(Request::TerminalInput { terminal_id, data });
                }
            }
            ServerMessage::TerminalExited { terminal_id, exit } => {
                store.terminals.exited(&terminal_id, exit);
            }
        }
    }

    fn drop_socket(&mut self, store: &mut Store, error: String, out: &mut Vec<Outcome>) {
        if self.socket.take().is_none() {
            return;
        }
        for (_, request) in self.pending.drain() {
            abort(store, &request, ErrorCode::Internal);
            out.push(Outcome::Failed {
                request: Some(request),
                error: ProtocolError {
                    code: ErrorCode::Internal,
                    message: format!("연결이 끊겼어요: {error}"),
                },
            });
        }
        if !matches!(store.connection, Connection::Incompatible { .. }) {
            out.push(Outcome::Lost {
                error: error.clone(),
            });
            self.schedule(store, error);
        }
    }

    fn schedule(&mut self, store: &mut Store, error: String) {
        self.attempt += 1;
        let backoff =
            Duration::from_millis(250 * 2u64.pow(self.attempt.min(5) - 1)).min(BACKOFF_MAX);
        self.retry_at = Some(Instant::now() + backoff);
        if !matches!(store.connection, Connection::Incompatible { .. }) {
            store.connection = Connection::Reconnecting {
                attempt: self.attempt,
                error,
            };
        }
    }
}

/// A request that will get no reply.
fn abort(store: &mut Store, request: &Request, code: ErrorCode) {
    match request {
        Request::GetTimeline {
            session_id,
            before: None,
            ..
        } => store.abort_timeline(session_id),
        Request::TerminalOpen { project_id, .. } => store.terminals.open_failed(project_id),
        Request::TerminalInput { terminal_id, .. }
        | Request::TerminalResize { terminal_id, .. }
        | Request::TerminalAttach { terminal_id }
            if code == ErrorCode::NotFound =>
        {
            store.terminals.exited(terminal_id, TerminalExit::default());
        }
        _ => {}
    }
}

/// Replies that carry data go into the store; the request says where.
fn route_reply(store: &mut Store, request: &Request, reply: &Reply) {
    match (request, reply) {
        (
            Request::GetTimeline {
                session_id, before, ..
            },
            Reply::Timeline {
                items,
                has_more,
                as_of_seq,
            },
        ) => store.finish_timeline(
            session_id,
            before.as_ref(),
            items.clone(),
            *has_more,
            *as_of_seq,
        ),
        (Request::ListSkills { session_id }, Reply::Skills { skills }) => {
            store.skills.insert(session_id.clone(), skills.clone());
        }
        (Request::GetDiff { session_id }, Reply::Diff { diff }) => {
            let entry = crate::state::DiffEntry {
                diff: diff.clone(),
                stale: false,
            };
            store.diffs.insert(session_id.clone(), entry);
        }
        (Request::GetFileDiff { session_id, path }, Reply::FileDiff { diff }) => {
            store
                .file_diffs
                .insert((session_id.clone(), path.clone()), diff.clone());
        }
        (Request::TerminalOpen { project_id, .. }, Reply::TerminalOpened { terminal_id }) => {
            store.terminals.opened(project_id, terminal_id.clone());
        }
        (
            Request::TerminalAttach { .. },
            Reply::TerminalAttached {
                terminal,
                scrollback,
                ..
            },
        ) => store.terminals.attached(terminal, &scrollback.0),
        (_, Reply::RemoteAccess { access }) => store.remote = Some(access.clone()),
        (_, Reply::AllowAll { enabled }) => store.allow_all = *enabled,
        (Request::CreatePairing, Reply::PairingCreated { pairing }) => {
            // Shown at once; the next status says when it has been used.
            if let Some(remote) = &mut store.remote {
                remote.pairing = Some(PendingPairing {
                    id: pairing.id.clone(),
                    expires_at: pairing.expires_at,
                });
            }
            store.pairing = Some(pairing.clone());
        }
        (Request::CancelPairing, Reply::Ok) => store.pairing = None,
        _ => {}
    }
}

fn send(tx: &mut socket::Sender, message: &ClientMessage) {
    // Plain data with string keys; serialization cannot fail.
    let text = serde_json::to_string(message).expect("protocol messages serialize");
    tx.send(text);
}
