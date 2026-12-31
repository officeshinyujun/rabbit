//! A daemon on a temporary data dir and a WebSocket client for it.
#![allow(dead_code)]

use std::collections::VecDeque;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use rabbit_protocol::*;
use rabbitd::{Config, Daemon};
use tempfile::TempDir;
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::{Error, Message};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};

pub const WAIT: Duration = Duration::from_secs(120);

pub struct World {
    pub root: TempDir,
}

impl World {
    pub fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir_all(root.path().join("project")).unwrap();
        Self { root }
    }

    pub fn path(&self, relative: &str) -> PathBuf {
        self.root.path().join(relative)
    }

    pub fn skill(&self, name: &str, body: &str) {
        let dir = self.path("home/.claude/skills").join(name);
        fs::create_dir_all(&dir).unwrap();
        let text = format!("---\nname: {name}\ndescription: skill {name}\n---\n{body}\n");
        fs::write(dir.join("SKILL.md"), text).unwrap();
    }

    pub fn config(&self, claude: &Path, claude_args: &[&str]) -> Config {
        Config {
            data_dir: self.path("data"),
            home: self.path("home"),
            claude: claude.into(),
            // Tests never run the real one; `opencode.rs` sets the fake.
            opencode: self.path("no-opencode"),
            shell: "/bin/sh".into(),
            claude_args: claude_args.iter().map(|a| (*a).to_owned()).collect(),
            gate_program: None,
            // Tests never run the real one.
            tailscale: self.path("no-tailscale"),
            web_dir: self.path("web"),
            port: 0,
            name: "test".into(),
        }
    }
}

pub type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

pub async fn connect(
    daemon: &Daemon,
    token: Option<&str>,
    origin: Option<&str>,
) -> Result<Socket, Error> {
    let mut request = format!("ws://{}/", daemon.addr)
        .into_client_request()
        .unwrap();
    if let Some(token) = token {
        let value = format!("Bearer {token}").parse().unwrap();
        request.headers_mut().insert("authorization", value);
    }
    if let Some(origin) = origin {
        request
            .headers_mut()
            .insert("origin", origin.parse().unwrap());
    }
    connect_async(request).await.map(|(socket, _)| socket)
}

pub struct Client {
    socket: Socket,
    next: RequestId,
    pub welcome: Welcome,
    /// Last applied seq; checked to be gapless.
    pub seq: Seq,
    pub events: Vec<Event>,
    /// Terminal frames not yet looked at.
    pub terminal: VecDeque<ServerMessage>,
}

impl Client {
    pub async fn open(daemon: &Daemon, resume: Option<ResumeFrom>) -> Self {
        let token = fs::read_to_string(daemon.token_path()).unwrap();
        let mut socket = connect(daemon, Some(&token), None).await.unwrap();
        let from = resume.as_ref().map(|r| r.seq);
        let hello = ClientMessage::Hello(Hello {
            protocol_version: PROTOCOL_VERSION,
            resume,
        });
        send(&mut socket, &hello).await;
        let ServerMessage::Welcome(welcome) = receive(&mut socket).await else {
            panic!("expected welcome");
        };
        let seq = match &welcome.start {
            Start::Snapshot { seq, .. } => *seq,
            Start::Replay => from.unwrap(),
        };
        Self {
            socket,
            next: 0,
            welcome,
            seq,
            events: Vec::new(),
            terminal: VecDeque::new(),
        }
    }

    pub fn snapshot(&self) -> &Snapshot {
        match &self.welcome.start {
            Start::Snapshot { snapshot, .. } => snapshot,
            Start::Replay => panic!("replay"),
        }
    }

    fn apply(&mut self, seq: Seq, event: Event) {
        assert_eq!(seq, self.seq + 1, "seq gap");
        self.seq = seq;
        self.events.push(event);
    }

    pub async fn request(&mut self, request: Request) -> Result<Reply, ProtocolError> {
        self.next += 1;
        let id = self.next;
        send(&mut self.socket, &ClientMessage::Request { id, request }).await;
        loop {
            match receive(&mut self.socket).await {
                ServerMessage::Event { seq, event } => self.apply(seq, event),
                ServerMessage::Reply { id: got, reply } if got == id => return Ok(reply),
                ServerMessage::Failure { id: got, error } if got == Some(id) => return Err(error),
                frame @ (ServerMessage::TerminalOutput { .. }
                | ServerMessage::TerminalExited { .. }) => self.terminal.push_back(frame),
                other => panic!("unexpected {other:?}"),
            }
        }
    }

    /// Apply events up to `seq`.
    pub async fn catch_up(&mut self, seq: Seq) {
        while self.seq < seq {
            match receive(&mut self.socket).await {
                ServerMessage::Event { seq, event } => self.apply(seq, event),
                other => panic!("unexpected {other:?}"),
            }
        }
    }

    /// The next terminal frame, already received or new.
    pub async fn terminal_frame(&mut self) -> ServerMessage {
        if let Some(frame) = self.terminal.pop_front() {
            return frame;
        }
        loop {
            match receive(&mut self.socket).await {
                ServerMessage::Event { seq, event } => self.apply(seq, event),
                frame @ (ServerMessage::TerminalOutput { .. }
                | ServerMessage::TerminalExited { .. }) => return frame,
                other => panic!("unexpected {other:?}"),
            }
        }
    }

    /// Read until some event, already received or new, matches.
    pub async fn until<T>(&mut self, from: usize, mut find: impl FnMut(&Event) -> Option<T>) -> T {
        let mut next = from;
        loop {
            while next < self.events.len() {
                if let Some(found) = find(&self.events[next]) {
                    return found;
                }
                next += 1;
            }
            match receive(&mut self.socket).await {
                ServerMessage::Event { seq, event } => self.apply(seq, event),
                other => panic!("unexpected {other:?}"),
            }
        }
    }

    pub async fn item<T>(
        &mut self,
        from: usize,
        mut find: impl FnMut(&TimelineItem) -> Option<T>,
    ) -> T {
        self.until(from, |event| match event {
            Event::ItemAdded { item, .. } | Event::ItemUpdated { item, .. } => find(item),
            _ => None,
        })
        .await
    }

    pub async fn turn_end(&mut self, from: usize) -> TurnOutcome {
        self.item(from, |item| match &item.body {
            ItemBody::TurnEnded { outcome } => Some(outcome.clone()),
            _ => None,
        })
        .await
    }

    pub fn session(&self, id: &SessionId) -> &SessionSummary {
        self.events
            .iter()
            .rev()
            .find_map(|event| match event {
                Event::SessionUpdated { session } if session.id == *id => Some(&**session),
                _ => None,
            })
            .expect("no session event")
    }

    /// The session's stage once every event so far has arrived.
    pub async fn design(&mut self, session: &SessionId) -> DesignStage {
        self.timeline(session).await;
        self.session(session).design.clone()
    }

    pub async fn decide(
        &mut self,
        session: &SessionId,
        decision: DesignDecision,
    ) -> Result<Reply, ProtocolError> {
        let session_id = session.clone();
        self.request(Request::DecideDesign {
            session_id,
            decision,
            images: Vec::new(),
        })
        .await
    }

    pub async fn timeline(&mut self, session_id: &SessionId) -> Vec<TimelineItem> {
        let request = Request::GetTimeline {
            session_id: session_id.clone(),
            before: None,
            limit: None,
        };
        match self.request(request).await.unwrap() {
            Reply::Timeline { items, .. } => items,
            other => panic!("{other:?}"),
        }
    }

    pub async fn upload(
        &mut self,
        session: &SessionId,
        image_id: &str,
        format: ImageFormat,
        data: &[u8],
    ) -> Result<Reply, ProtocolError> {
        self.request(Request::UploadImage {
            session_id: session.clone(),
            image_id: image_id.into(),
            format,
            data: TerminalBytes(data.to_vec()),
        })
        .await
    }

    pub async fn send_message(&mut self, session: &SessionId, text: &str) -> ItemId {
        self.send_images(session, text, &[]).await
    }

    pub async fn send_images(
        &mut self,
        session: &SessionId,
        text: &str,
        images: &[&str],
    ) -> ItemId {
        let request = Request::SendMessage {
            session_id: session.clone(),
            text: text.into(),
            skill: None,
            images: images.iter().map(|id| (*id).to_owned()).collect(),
        };
        match self.request(request).await.unwrap() {
            Reply::MessageAccepted { item_id } => item_id,
            other => panic!("{other:?}"),
        }
    }

    /// Register `path` as trusted and open a session in it.
    pub async fn new_session(&mut self, path: &Path, model: &str) -> (ProjectId, SessionId) {
        let request = Request::AddProject {
            path: path.display().to_string(),
            trusted: true,
        };
        let Reply::ProjectAdded { project_id } = self.request(request).await.unwrap() else {
            panic!("no project");
        };
        let request = Request::CreateSession {
            project_id: project_id.clone(),
            harness: HarnessKind::ClaudeCode,
            model: model.into(),
        };
        let Reply::SessionCreated { session_id } = self.request(request).await.unwrap() else {
            panic!("no session");
        };
        (project_id, session_id)
    }
}

pub async fn send(socket: &mut Socket, message: &ClientMessage) {
    let text = serde_json::to_string(message).unwrap();
    socket.send(Message::text(text)).await.unwrap();
}

pub async fn receive(socket: &mut Socket) -> ServerMessage {
    loop {
        let frame = timeout(WAIT, socket.next())
            .await
            .expect("timed out")
            .expect("closed")
            .unwrap();
        if let Message::Text(text) = frame {
            return serde_json::from_str(&text).unwrap();
        }
    }
}
