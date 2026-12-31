//! The one listener: decide who a request is from, then either answer it as
//! HTTP ([`crate::http`]) or pump WebSocket frames between the socket and the
//! app task, after `Hello`.
//!
//! Two kinds of caller: the owner (the local token, on a direct loopback
//! connection) and a paired device (its own token, while remote access is on).

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use rabbit_protocol::{
    ClientMessage, ErrorCode, Hello, PROTOCOL_VERSION, ProtocolError, ServerMessage,
};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tokio_tungstenite::tungstenite::http::{HeaderValue, header};
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::protocol::{CloseFrame, WebSocketConfig};
use tokio_tungstenite::{WebSocketStream, accept_hdr_async_with_config};

use crate::app::Msg;
use crate::auth;
use crate::http::{self, Head, Progress};
use crate::hub::{CLIENT_QUEUE, Outgoing, encode};
use crate::remote::Remote;
use crate::terminal::Attachment;

const MAX_FRAME: usize = 4 * 1024 * 1024;
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
/// The web client's WebSocket subprotocol.
const SUBPROTOCOL: &str = "rabbit";
/// Close code of a device that lost its access.
const REVOKED: u16 = 4001;
/// HTTP connections, and those still to say who they are, at once. Loading the
/// web client takes a handful. Open sockets are not counted.
const MAX_PENDING: usize = 32;

/// What every connection needs.
pub struct Site {
    pub token: Arc<str>,
    pub previews: PathBuf,
    pub attachments: PathBuf,
    pub web: PathBuf,
    pub port: u16,
    pub remote: Arc<Remote>,
}

enum Caller {
    Owner,
    Device(String),
}

struct Waiting {
    id: u64,
    progress: Progress,
    /// Dropped to close the connection.
    _evict: oneshot::Sender<()>,
}

/// The connections anyone can make, kept to [`MAX_PENDING`]. A new one is
/// always taken and the longest stuck one closed, so strangers holding
/// connections open shut out neither the owner nor a paired device.
#[derive(Clone, Default)]
struct Pending(Arc<Mutex<Vec<Waiting>>>);

/// A place in [`Pending`], given back when dropped.
struct Ticket {
    pending: Pending,
    id: u64,
    progress: Progress,
}

impl Pending {
    fn lock(&self) -> MutexGuard<'_, Vec<Waiting>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The receiver resolves when the connection has to close.
    fn enter(&self, id: u64) -> (Ticket, oneshot::Receiver<()>) {
        let (evict, evicted) = oneshot::channel();
        let progress = Progress::new();
        let mut waiting = self.lock();
        while waiting.len() >= MAX_PENDING {
            let oldest = (0..waiting.len()).min_by_key(|&i| waiting[i].progress.last());
            let Some(oldest) = oldest else { break };
            waiting.swap_remove(oldest);
        }
        waiting.push(Waiting {
            id,
            progress: progress.clone(),
            _evict: evict,
        });
        let ticket = Ticket {
            pending: self.clone(),
            id,
            progress,
        };
        (ticket, evicted)
    }
}

impl Drop for Ticket {
    fn drop(&mut self) {
        self.pending.lock().retain(|w| w.id != self.id);
    }
}

impl Site {
    /// Refused whatever it asks: from the internet (funnel), under a name that
    /// is not ours, or from a page served somewhere else.
    fn admits(&self, head: &Head) -> bool {
        let tailnet = self.remote.authority();
        head.header("tailscale-funnel-request").is_none()
            && auth::host_allowed(head.header("host"), tailnet.as_deref())
            && auth::origin_allowed(head.header("origin"), self.port, tailnet.as_deref())
    }

    /// Who the `Authorization` header names.
    fn caller(&self, head: &Head) -> Option<Caller> {
        let token = auth::bearer(head.header("authorization"))?;
        // The local token never counts through the tailnet proxy.
        let direct = head.header("host").is_some_and(auth::is_loopback_host)
            && head.header("x-forwarded-for").is_none()
            && head.header("x-forwarded-host").is_none();
        if direct && auth::same(token.as_bytes(), self.token.as_bytes()) {
            return Some(Caller::Owner);
        }
        self.remote.authenticate(token).map(Caller::Device)
    }

    /// Also by subprotocol, which is all a browser can set. Devices only.
    fn socket_caller(&self, head: &Head) -> Option<Caller> {
        if head.header("authorization").is_some() {
            return self.caller(head);
        }
        let mut offered = head.list("sec-websocket-protocol");
        let token = offered.find_map(|p| p.strip_prefix("bearer."))?;
        self.remote.authenticate(token).map(Caller::Device)
    }
}

pub async fn accept(
    listener: TcpListener,
    site: Site,
    app: mpsc::UnboundedSender<Msg>,
    terminals: watch::Receiver<()>,
) {
    let site = Arc::new(site);
    let pending = Pending::default();
    let ids = AtomicU64::new(0);
    loop {
        match listener.accept().await {
            Ok((stream, _)) => {
                let id = ids.fetch_add(1, Ordering::Relaxed);
                let (site, app, terminals) = (site.clone(), app.clone(), terminals.clone());
                let place = pending.enter(id);
                tokio::spawn(connection(stream, place, site, app, terminals));
            }
            Err(error) => {
                crate::log(format_args!("accept failed: {error}"));
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
    }
}

async fn connection(
    stream: TcpStream,
    (ticket, evicted): (Ticket, oneshot::Receiver<()>),
    site: Arc<Site>,
    app: mpsc::UnboundedSender<Msg>,
    terminals: watch::Receiver<()>,
) {
    let socket = tokio::select! {
        _ = evicted => return,
        socket = answer(stream, &site, &ticket.progress) => socket,
    };
    let id = ticket.id;
    // A socket of someone who is let in no longer counts.
    drop(ticket);
    if let Some((stream, caller)) = socket {
        client(stream, caller, id, &site, app, terminals).await;
    }
}

/// Answer an HTTP request, or return the socket of a caller to upgrade.
async fn answer(
    stream: TcpStream,
    site: &Site,
    progress: &Progress,
) -> Option<(TcpStream, Caller)> {
    let head = http::peek_head(&stream).await?;
    if !site.admits(&head) {
        http::refuse(stream, &head, "403 Forbidden", progress).await;
        return None;
    }
    if head.is_websocket() && matches!(head.path.as_str(), "/" | "/ws") {
        let Some(caller) = site.socket_caller(&head) else {
            http::refuse(stream, &head, "401 Unauthorized", progress).await;
            return None;
        };
        return Some((stream, caller));
    }
    match (head.method.as_str(), head.path.as_str()) {
        ("GET" | "HEAD", path) if path.starts_with("/mockups/") => {
            let allowed = site.caller(&head).is_some();
            http::preview(stream, &head, allowed, &site.previews, progress).await;
        }
        ("GET" | "HEAD", path) if path.starts_with("/attachments/") => {
            let allowed = site.caller(&head).is_some();
            http::attachment(stream, &head, allowed, &site.attachments, progress).await;
        }
        ("POST", "/pair") => http::pair(stream, &head, &site.remote, progress).await,
        ("GET" | "HEAD", _) => http::files(stream, &head, &site.web, progress).await,
        _ => http::refuse(stream, &head, "405 Method Not Allowed", progress).await,
    }
    None
}

/// The caller is already checked.
async fn upgrade(stream: TcpStream) -> Option<WebSocketStream<TcpStream>> {
    let select = |request: &Request, mut response: Response| {
        let offered = request
            .headers()
            .get_all(header::SEC_WEBSOCKET_PROTOCOL)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .any(|v| v.split(',').any(|p| p.trim() == SUBPROTOCOL));
        if offered {
            response.headers_mut().insert(
                header::SEC_WEBSOCKET_PROTOCOL,
                HeaderValue::from_static(SUBPROTOCOL),
            );
        }
        Ok::<_, ErrorResponse>(response)
    };
    let config = WebSocketConfig::default()
        .max_message_size(Some(MAX_FRAME))
        .max_frame_size(Some(MAX_FRAME));
    timeout(
        HANDSHAKE_TIMEOUT,
        accept_hdr_async_with_config(stream, select, Some(config)),
    )
    .await
    .ok()?
    .ok()
}

fn failure(code: ErrorCode, message: impl Into<String>) -> Message {
    Message::text(encode(&ServerMessage::Failure {
        id: None,
        error: ProtocolError {
            code,
            message: message.into(),
        },
    }))
}

async fn hello(socket: &mut WebSocketStream<TcpStream>) -> Option<Hello> {
    let frame = loop {
        match timeout(HANDSHAKE_TIMEOUT, socket.next())
            .await
            .ok()??
            .ok()?
        {
            Message::Text(text) => break text,
            Message::Ping(_) | Message::Pong(_) => {}
            _ => return None,
        }
    };
    let refusal = match serde_json::from_str(&frame) {
        Ok(ClientMessage::Hello(hello)) if hello.protocol_version == PROTOCOL_VERSION => {
            return Some(hello);
        }
        Ok(ClientMessage::Hello(_)) => failure(
            ErrorCode::IncompatibleVersion,
            format!("this server speaks protocol {PROTOCOL_VERSION}"),
        ),
        _ => failure(ErrorCode::BadRequest, "the first frame must be hello"),
    };
    // The connection is closing either way.
    let _ = socket.send(refusal).await;
    let _ = socket.close(None).await;
    None
}

/// The next frames of every attached terminal. A slow socket holds this up,
/// and the terminal drops what the client cannot keep up with.
async fn send_output(
    socket: &mut WebSocketStream<TcpStream>,
    attached: &mut Vec<Attachment>,
    more: &mut bool,
) -> Result<(), tokio_tungstenite::tungstenite::Error> {
    let mut i = 0;
    while i < attached.len() {
        let pulled = attached[i].pull();
        for message in &pulled.messages {
            socket.send(Message::text(encode(message))).await?;
        }
        *more |= pulled.more;
        if pulled.done {
            attached.remove(i);
        } else {
            i += 1;
        }
    }
    Ok(())
}

async fn client(
    stream: TcpStream,
    caller: Caller,
    id: u64,
    site: &Site,
    app: mpsc::UnboundedSender<Msg>,
    terminals: watch::Receiver<()>,
) {
    let Some(mut socket) = upgrade(stream).await else {
        return;
    };
    match caller {
        Caller::Owner => {
            session(&mut socket, None, id, &app, terminals).await;
            let _ = socket.close(None).await;
        }
        Caller::Device(device) => {
            let _open = site.remote.open(&device);
            let gate = Some((&*site.remote, device.as_str()));
            // Dropping the session stops it even while it is stuck sending.
            let revoked = tokio::select! {
                biased;
                () = site.remote.revoked(&device) => true,
                () = session(&mut socket, gate, id, &app, terminals) => false,
            };
            let frame = revoked.then(|| CloseFrame {
                code: CloseCode::from(REVOKED),
                reason: "revoked".into(),
            });
            // A device that does not read must not keep the socket.
            let _ = timeout(Duration::from_secs(1), socket.close(frame)).await;
        }
    }
    // Nothing to remove if it never got as far as `Connect`.
    let _ = app.send(Msg::Disconnect { client: id });
}

/// `Hello`, then frames both ways until either side ends. `device` is set for
/// a paired device, whose every request is checked again.
async fn session(
    socket: &mut WebSocketStream<TcpStream>,
    device: Option<(&Remote, &str)>,
    id: u64,
    app: &mpsc::UnboundedSender<Msg>,
    mut terminals: watch::Receiver<()>,
) {
    let Some(hello) = hello(socket).await else {
        return;
    };
    let (tx, mut outbox) = mpsc::channel(CLIENT_QUEUE);
    let connect = Msg::Connect {
        client: id,
        resume: hello.resume,
        tx,
    };
    if app.send(connect).is_err() {
        return;
    }
    // Terminals this connection shows, and whether one has output waiting.
    let mut attached: Vec<Attachment> = Vec::new();
    let mut waiting = false;
    loop {
        tokio::select! {
            queued = outbox.recv() => {
                // `None`: the app dropped this client.
                let Some(queued) = queued else { break };
                let frame = match queued {
                    Outgoing::Frame(frame) => frame,
                    Outgoing::Attach { reply, attachment } => {
                        attached.retain(|a| a.id != attachment.id);
                        attached.push(attachment);
                        waiting = true;
                        reply
                    }
                };
                if socket.send(Message::text(frame)).await.is_err() {
                    break;
                }
            }
            // The app keeps the sender as long as this loop can run.
            Ok(()) = terminals.changed(), if !attached.is_empty() => waiting = true,
            // One frame per terminal a turn, so input and events get through.
            () = std::future::ready(()), if waiting => {
                waiting = false;
                if send_output(socket, &mut attached, &mut waiting).await.is_err() {
                    break;
                }
            }
            incoming = socket.next() => match incoming {
                Some(Ok(Message::Text(text))) => match serde_json::from_str(&text) {
                    Ok(ClientMessage::Request { id: request_id, request }) => {
                        if let Some((remote, device)) = device {
                            if !remote.seen(device) {
                                break;
                            }
                            if request.local_only() {
                                let reply = ServerMessage::Failure {
                                    id: Some(request_id),
                                    error: ProtocolError {
                                        code: ErrorCode::LocalOnly,
                                        message: "원격 접속 설정은 Mac에서만 바꿀 수 있어요".into(),
                                    },
                                };
                                if socket.send(Message::text(encode(&reply))).await.is_err() {
                                    break;
                                }
                                continue;
                            }
                        }
                        let msg = Msg::Request {
                            client: id,
                            id: request_id,
                            request,
                            device: device.map(|(_, device)| device.to_owned()),
                        };
                        if app.send(msg).is_err() {
                            break;
                        }
                    }
                    _ => {
                        let reply = failure(ErrorCode::BadRequest, "unreadable frame");
                        if socket.send(reply).await.is_err() {
                            break;
                        }
                    }
                },
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                _ => break,
            }
        }
    }
}
