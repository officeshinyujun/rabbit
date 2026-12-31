//! The single task that owns all state. Client requests and harness events are
//! handled one at a time, so event order, snapshots and replies stay consistent.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use rabbit_claude::{Error, PermissionDecision, Session};
use rabbit_modes::{LoadedMode, ModeError, discover_skills};
use rabbit_protocol::*;
use tokio::sync::{mpsc, oneshot};

use crate::Config;
use crate::attachments;
use crate::auth::random_hex;
use crate::design::WorkTree;
use crate::diff;
use crate::folders;
use crate::harness;
use crate::hub::{ClientId, Hub, Outgoing};
use crate::remote::Remote;
use crate::store::{SessionRow, Store};
use crate::terminal::Terminals;

const DEFAULT_PAGE: u32 = 200;
const MAX_PAGE: u32 = 1000;
pub const NEW_TITLE: &str = "새 세션";
/// The title of a session whose first message has no words.
const IMAGE_TITLE: &str = "이미지";

pub enum Msg {
    Connect {
        client: ClientId,
        resume: Option<ResumeFrom>,
        tx: mpsc::Sender<Outgoing>,
    },
    Request {
        client: ClientId,
        id: RequestId,
        request: Request,
        /// Set for a paired device.
        device: Option<String>,
    },
    Disconnect {
        client: ClientId,
    },
    Harness {
        session: SessionId,
        generation: u64,
        event: HarnessEvent,
    },
    /// An edit held until the daemon has judged it.
    FileEdit {
        session: SessionId,
        generation: u64,
        edit: rabbit_claude::FileEdit,
    },
    Launched {
        session: SessionId,
        generation: u64,
        result: Result<Proc, String>,
    },
    InterruptDeadline {
        session: SessionId,
        generation: u64,
        turn: TurnNumber,
    },
    HarnessChecked {
        info: HarnessInfo,
        reply: Option<(ClientId, RequestId)>,
    },
    OpenCodeChecked {
        info: HarnessInfo,
        /// The commands and skills it knows, for sessions that have not run.
        commands: Vec<String>,
    },
    /// A reply computed away from this task.
    Answer {
        client: ClientId,
        id: RequestId,
        result: Result<Reply, ProtocolError>,
    },
    /// A terminal's shell is gone.
    TerminalExited(TerminalId),
    Shutdown(oneshot::Sender<()>),
}

pub enum HarnessEvent {
    Claude(Box<rabbit_claude::Event>),
    OpenCode(Box<rabbit_opencode::Event>),
}

/// The adapter's handle to one process.
pub enum Handle {
    Claude(Session),
    OpenCode(rabbit_opencode::Session),
}

impl Handle {
    pub fn kill(&self) {
        match self {
            Self::Claude(session) => session.kill(),
            Self::OpenCode(session) => session.kill(),
        }
    }

    /// `images` are media types and bytes.
    pub async fn send(&self, text: &str, images: Vec<(&str, Vec<u8>)>) -> Result<(), String> {
        let images = images.into_iter();
        match self {
            Self::Claude(session) => {
                let images: Vec<_> = images
                    .map(|(mime, data)| rabbit_claude::Image {
                        mime_type: mime.into(),
                        data,
                    })
                    .collect();
                session
                    .send_user_message_with_images(text, &images)
                    .await
                    .map_err(|e| e.to_string())
            }
            Self::OpenCode(session) => {
                let images: Vec<_> = images
                    .map(|(mime, data)| rabbit_opencode::Image {
                        mime_type: mime.into(),
                        data,
                    })
                    .collect();
                session
                    .send_user_message_with_images(text, &images)
                    .await
                    .map_err(|e| e.to_string())
            }
        }
    }

    pub fn takes_images(&self) -> bool {
        match self {
            Self::Claude(_) => true,
            Self::OpenCode(session) => session.supports_images(),
        }
    }

    /// Fails only when the process is gone, which ends the turn too.
    pub async fn interrupt(&self) {
        match self {
            Self::Claude(session) => drop(session.interrupt().await),
            Self::OpenCode(session) => drop(session.interrupt().await),
        }
    }

    /// Only `claude` has a write gate.
    pub fn set_write_gate(&self, gate: Option<PathBuf>) {
        if let Self::Claude(session) = self {
            session.set_write_gate(gate);
        }
    }
}

/// A running harness process.
pub struct Proc {
    pub handle: Handle,
    pub mode: Mode,
    pub mode_hash: String,
    /// The effort it was started with.
    pub effort: Option<Effort>,
    /// What it says it runs with.
    pub effort_report: EffortReport,
    /// It has started a turn, so the session's applied state is its own.
    pub confirmed: bool,
    pub model: String,
    /// Started with the write gate, which pins the permission mode to manual
    /// until it exits.
    pub gated: bool,
    /// Fires once the process is gone and its events are delivered.
    pub exited: oneshot::Receiver<()>,
}

impl Proc {
    /// Close it, and kill it if it does not end by itself.
    pub async fn close(self) {
        match &self.handle {
            Handle::Claude(session) => session.close().await,
            Handle::OpenCode(session) => session.close().await,
        }
        if tokio::time::timeout(std::time::Duration::from_secs(10), self.exited)
            .await
            .is_err()
        {
            self.handle.kill();
        }
    }
}

/// The turn in progress.
pub struct Turn {
    pub number: TurnNumber,
    /// What goes to the harness.
    pub text: String,
    /// `/attachments/…` paths that go with it.
    pub images: Vec<String>,
    /// Delivery record, taken when the harness confirms the turn started.
    pub application: Option<ModeApplication>,
    /// The mode's instructions as read for this turn; never persisted.
    pub mode_text: String,
    pub started: bool,
    pub interrupting: bool,
    /// Sent to a process that had already served a turn.
    pub reused: bool,
    pub error: Option<String>,
    /// Mockups listed when the turn started.
    pub mockups_before: usize,
}

pub enum PromptKind {
    /// The `tool_use` id of the call awaiting approval.
    Tool(String),
    Question(TimelineItem),
}

pub struct Prompt {
    pub request_id: String,
    pub kind: PromptKind,
    /// Asked by a background subagent: it outlives the turn.
    pub child: bool,
}

pub struct SessionState {
    pub row: SessionRow,
    pub failure: Option<ModeFailure>,
    pub proc: Option<Proc>,
    /// Bumped whenever a process is abandoned; its late events are ignored.
    pub generation: u64,
    pub active: Option<Turn>,
    /// This daemon has handed a mode to the harness for this session.
    pub delivered: bool,
    pub queue: VecDeque<TimelineItem>,
    /// Messages queued before a restart wait for the owner to act again.
    pub held: bool,
    /// Tool call items by `tool_use` id.
    pub tools: HashMap<String, TimelineItem>,
    /// Streaming assistant text by parent `tool_use` id.
    pub streams: HashMap<Option<String>, TimelineItem>,
    pub prompts: HashMap<PromptId, Prompt>,
    /// Skills and slash commands the harness reported.
    pub reported: Option<(Vec<String>, Vec<String>)>,
    pub descriptions: HashMap<String, String>,
    /// Whether the last started process has Figma tools.
    pub figma: Option<bool>,
    /// The tree at the start of a mockup turn.
    pub baseline: Option<WorkTree>,
    /// OpenCode: the `subagent` call that started each child session.
    pub children: HashMap<String, String>,
    /// OpenCode: subagent calls that were allowed and have not reported.
    pub unreported: HashSet<String>,
    /// OpenCode: the message each stream belongs to.
    pub message_ids: HashMap<Option<String>, Option<String>>,
}

impl SessionState {
    pub fn new(row: SessionRow) -> Self {
        Self {
            row,
            failure: None,
            proc: None,
            generation: 0,
            active: None,
            delivered: false,
            queue: VecDeque::new(),
            held: false,
            tools: HashMap::new(),
            streams: HashMap::new(),
            prompts: HashMap::new(),
            reported: None,
            descriptions: HashMap::new(),
            figma: None,
            baseline: None,
            children: HashMap::new(),
            unreported: HashSet::new(),
            message_ids: HashMap::new(),
        }
    }

    pub fn id(&self) -> SessionId {
        self.row.summary.id.clone()
    }
}

pub struct App {
    pub config: Arc<Config>,
    pub store: Store,
    pub hub: Hub,
    pub mailbox: mpsc::UnboundedSender<Msg>,
    pub environment: EnvironmentInfo,
    /// Claude Code.
    pub harness: HarnessInfo,
    /// `None` until the first check has finished.
    pub opencode: Option<HarnessInfo>,
    pub opencode_commands: Vec<String>,
    pub checking_opencode: bool,
    /// The models `claude` itself offers, once a process has reported them.
    pub cli_models: Vec<ModelInfo>,
    pub projects: Vec<Project>,
    pub sessions: Vec<SessionState>,
    pub resolved: HashSet<PromptId>,
    pub terminals: Terminals,
    pub remote: Arc<Remote>,
    /// Claude Code's tool approvals are answered with yes (settings).
    pub allow_all: bool,
}

pub fn now() -> Timestamp {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

pub fn new_item(turn: Option<TurnNumber>, parent: Option<ItemId>, body: ItemBody) -> TimelineItem {
    TimelineItem {
        id: ItemId(random_hex(8)),
        turn,
        parent,
        created_at: now(),
        body,
    }
}

pub fn fail(code: ErrorCode, message: impl Into<String>) -> ProtocolError {
    ProtocolError {
        code,
        message: message.into(),
    }
}

/// A persistence failure must not take the daemon down mid-turn.
pub fn log_store<T>(result: rusqlite::Result<T>) {
    if let Err(error) = result {
        crate::log(format_args!("could not save state: {error}"));
    }
}

fn mode_of(mode: Mode) -> rabbit_modes::Mode {
    match mode {
        Mode::Tweak => rabbit_modes::Mode::Tweak,
        Mode::Deck => rabbit_modes::Mode::Deck,
    }
}

impl App {
    pub async fn run(mut self, mut inbox: mpsc::UnboundedReceiver<Msg>) {
        let mut revocations = self.remote.revocations();
        loop {
            let msg = tokio::select! {
                // First, so what follows a revocation finds it done.
                biased;
                Ok(()) = revocations.changed() => {
                    let remote = &self.remote;
                    self.terminals.close_devices(|device| !remote.paired(device));
                    continue;
                }
                msg = inbox.recv() => msg,
            };
            let Some(msg) = msg else { break };
            match msg {
                Msg::Connect { client, resume, tx } => self.connect(client, resume, tx),
                Msg::Request {
                    client,
                    id,
                    request,
                    device,
                } => {
                    // It may have lost access while this was waiting. Its
                    // socket is closing, so there is nobody to answer.
                    let remote = &self.remote;
                    if device.as_deref().is_none_or(|d| remote.allowed(d)) {
                        self.request(client, id, request, device).await;
                    }
                }
                Msg::Disconnect { client } => self.hub.remove(client),
                Msg::Harness {
                    session,
                    generation,
                    event,
                } => {
                    if let Some(i) = self.current(&session, generation) {
                        match event {
                            HarnessEvent::Claude(event) => self.harness_event(i, *event).await,
                            HarnessEvent::OpenCode(event) => self.opencode_event(i, *event),
                        }
                    }
                }
                Msg::FileEdit {
                    session,
                    generation,
                    edit,
                } => match self.current(&session, generation) {
                    Some(i) => self.review_edit(i, edit),
                    None => edit.deny("this claude process was replaced"),
                },
                Msg::Launched {
                    session,
                    generation,
                    result,
                } => self.launched(&session, generation, result).await,
                Msg::InterruptDeadline {
                    session,
                    generation,
                    turn,
                } => self.interrupt_deadline(&session, generation, turn),
                Msg::HarnessChecked { info, reply } => {
                    self.set_harness(info);
                    if let Some((client, id)) = reply {
                        self.reply(client, id, Ok(Reply::Ok));
                    }
                }
                Msg::OpenCodeChecked { info, commands } => {
                    self.checking_opencode = false;
                    self.opencode_commands = commands;
                    self.set_harness(info);
                }
                Msg::Answer { client, id, result } => self.reply(client, id, result),
                Msg::TerminalExited(id) => self.terminals.release(&id),
                Msg::Shutdown(done) => {
                    self.shutdown().await;
                    // The caller may have stopped waiting.
                    let _ = done.send(());
                    return;
                }
            }
            self.pump_all().await;
        }
    }

    async fn shutdown(&mut self) {
        let sweeps = self.terminals.close_all();
        let swept = tokio::task::spawn_blocking(move || {
            for thread in sweeps {
                // A panic there has been reported already.
                let _ = thread.join();
            }
        });
        for state in &mut self.sessions {
            state.generation += 1;
            if let Some(proc) = state.proc.take() {
                proc.handle.kill();
                let _ = tokio::time::timeout(std::time::Duration::from_secs(5), proc.exited).await;
            }
        }
        if tokio::time::timeout(std::time::Duration::from_secs(5), swept)
            .await
            .is_err()
        {
            crate::log(format_args!("a terminal did not stop in time"));
        }
    }

    fn current(&self, session: &SessionId, generation: u64) -> Option<usize> {
        let i = self.find(session).ok()?;
        (self.sessions[i].generation == generation).then_some(i)
    }

    pub fn find(&self, session: &SessionId) -> Result<usize, ProtocolError> {
        self.sessions
            .iter()
            .position(|s| s.row.summary.id == *session)
            .ok_or_else(|| fail(ErrorCode::NotFound, "no such session"))
    }

    pub fn project(&self, id: &ProjectId) -> Option<&Project> {
        self.projects.iter().find(|p| p.id == *id)
    }

    fn connect(
        &mut self,
        client: ClientId,
        resume: Option<ResumeFrom>,
        tx: mpsc::Sender<Outgoing>,
    ) {
        for i in 0..self.sessions.len() {
            self.refresh_badge(i);
        }
        let replay = self.hub.replay(resume.as_ref());
        let start = match replay {
            Some(_) => Start::Replay,
            None => Start::Snapshot {
                seq: self.hub.seq,
                snapshot: Snapshot {
                    harnesses: std::iter::once(&self.harness)
                        .chain(&self.opencode)
                        .cloned()
                        .collect(),
                    projects: self.projects.clone(),
                    sessions: self
                        .sessions
                        .iter()
                        .map(|s| s.row.summary.clone())
                        .collect(),
                },
            },
        };
        self.hub.add(client, tx.clone());
        self.hub.send(
            client,
            &ServerMessage::Welcome(Welcome {
                protocol_version: PROTOCOL_VERSION,
                environment: self.environment.clone(),
                epoch: self.hub.epoch.clone(),
                start,
            }),
        );
        for frame in replay.into_iter().flatten() {
            // The queue holds twice the replay log.
            let _ = tx.try_send(Outgoing::Frame(frame));
        }
    }

    fn reply(&mut self, client: ClientId, id: RequestId, result: Result<Reply, ProtocolError>) {
        let message = match result {
            Ok(reply) => ServerMessage::Reply { id, reply },
            Err(error) => ServerMessage::Failure {
                id: Some(id),
                error,
            },
        };
        self.hub.send(client, &message);
    }

    async fn request(
        &mut self,
        client: ClientId,
        id: RequestId,
        request: Request,
        device: Option<String>,
    ) {
        let result = match request {
            // Answered when the check finishes.
            Request::RefreshHarnesses => return self.refresh_harness(Some((client, id))),
            Request::GetDiff { session_id } => return self.diff(client, id, &session_id, None),
            Request::GetFileDiff { session_id, path } => {
                return self.diff(client, id, &session_id, Some(path));
            }
            Request::GetRemoteAccess { .. }
            | Request::SetRemoteAccess { .. }
            | Request::CreatePairing
            | Request::CancelPairing
            | Request::RevokeDevice { .. } => return self.remote_access(client, id, request),
            Request::GetAllowAll => Ok(Reply::AllowAll {
                enabled: self.allow_all,
            }),
            Request::SetAllowAll { enabled } => {
                self.allow_all = enabled;
                log_store(self.store.set_meta("allow_all", if enabled { "1" } else { "0" }));
                Ok(Reply::AllowAll { enabled })
            }
            Request::AddProject { path, trusted } => self.add_project(&path, trusted),
            Request::SuggestFolders { query } => {
                return self.suggest_folders(client, id, query);
            }
            Request::TerminalOpen {
                project_id,
                cols,
                rows,
            } => return self.open_terminal(client, id, project_id, (cols, rows), device),
            Request::TerminalAttach { terminal_id } => {
                return self.attach_terminal(client, id, &terminal_id);
            }
            Request::TerminalInput { terminal_id, data } => self
                .terminals
                .input(&terminal_id, data.0)
                .map(|()| Reply::Ok),
            Request::TerminalResize {
                terminal_id,
                cols,
                rows,
            } => self
                .terminals
                .resize(&terminal_id, cols, rows)
                .map(|()| Reply::Ok),
            Request::TerminalClose { terminal_id } => {
                self.terminals.close(&terminal_id).map(|()| Reply::Ok)
            }
            Request::ListTerminals { project_id } => Ok(Reply::Terminals {
                terminals: self.terminals.list(project_id.as_ref()),
            }),
            Request::CreateSession {
                project_id,
                harness,
                model,
            } => self.create_session(project_id, harness, model),
            Request::GetTimeline {
                session_id,
                before,
                limit,
            } => self.timeline(&session_id, before, limit),
            Request::ListSkills { session_id } => self.find(&session_id).map(|i| Reply::Skills {
                skills: self.skills(i),
            }),
            Request::UploadImage {
                session_id,
                image_id,
                format,
                data,
            } => self.find(&session_id).and_then(|_| {
                let data_dir = &self.config.data_dir;
                attachments::save(data_dir, &session_id, &image_id, format, &data.0)
                    .map(|()| Reply::Ok)
            }),
            Request::SendMessage {
                session_id,
                text,
                skill,
                images,
            } => self.send_message(&session_id, text, skill, &images),
            Request::RenameSession { session_id, title } => {
                self.rename_session(&session_id, &title)
            }
            Request::DeleteSession { session_id } => self.delete_session(&session_id),
            Request::SetMode { session_id, mode } => self.set_mode(&session_id, mode),
            Request::SetModel { session_id, model } => self.set_model(&session_id, model),
            Request::SetEffort { session_id, effort } => self.set_effort(&session_id, effort),
            Request::ResolveApproval {
                session_id,
                prompt_id,
                decision,
            } => {
                self.resolve_approval(&session_id, &prompt_id, decision)
                    .await
            }
            Request::AnswerQuestion {
                session_id,
                prompt_id,
                answers,
            } => self.answer_question(&session_id, &prompt_id, answers).await,
            Request::Interrupt { session_id } => self.interrupt(&session_id).await,
            Request::StartDesign { session_id } => self.start_design(&session_id),
            Request::DecideDesign {
                session_id,
                decision,
                images,
            } => self.decide_design(&session_id, decision, &images),
        };
        // Whatever the request unblocked happens before its reply.
        self.pump_all().await;
        self.reply(client, id, result);
    }

    /// Start a shell and attach the client from its first byte.
    fn open_terminal(
        &mut self,
        client: ClientId,
        id: RequestId,
        project_id: ProjectId,
        (cols, rows): (u16, u16),
        device: Option<String>,
    ) {
        let folder = self.trusted_project(&project_id);
        let folder = folder.map(|p| PathBuf::from(&p.path));
        let (config, mailbox) = (self.config.clone(), self.mailbox.clone());
        let opened = folder.and_then(|folder| {
            let exited = move |id| {
                // Fails only while shutting down.
                let _ = mailbox.send(Msg::TerminalExited(id));
            };
            let terminal_id = self.terminals.open(
                project_id,
                &folder,
                &config.shell,
                &config.home,
                cols,
                rows,
                device,
                exited,
            )?;
            let attachment = self.terminals.follow(&terminal_id)?;
            Ok((Reply::TerminalOpened { terminal_id }, attachment))
        });
        match opened {
            Ok((reply, attachment)) => {
                self.hub
                    .attach(client, &ServerMessage::Reply { id, reply }, attachment);
            }
            Err(error) => self.reply(client, id, Err(error)),
        }
    }

    fn attach_terminal(&mut self, client: ClientId, id: RequestId, terminal_id: &TerminalId) {
        match self.terminals.attach(terminal_id) {
            Ok((terminal, scrollback, truncated, attachment)) => {
                let reply = Reply::TerminalAttached {
                    terminal,
                    scrollback: TerminalBytes(scrollback),
                    truncated,
                };
                self.hub
                    .attach(client, &ServerMessage::Reply { id, reply }, attachment);
            }
            Err(error) => self.reply(client, id, Err(error)),
        }
    }

    /// Answered from another task: `tailscale` may take seconds. The server
    /// let only the local app send these.
    fn remote_access(&mut self, client: ClientId, id: RequestId, request: Request) {
        let (remote, mailbox) = (self.remote.clone(), self.mailbox.clone());
        tokio::spawn(async move {
            let result = remote.handle(request).await;
            // Fails only while shutting down.
            let _ = mailbox.send(Msg::Answer { client, id, result });
        });
    }

    /// Where the diff snapshots of a session keep their git objects.
    pub fn diff_store(&self, session: &SessionId) -> PathBuf {
        self.config.data_dir.join("diff").join(&session.0)
    }

    /// Answered from another thread: git may take a while on a large tree.
    fn diff(&mut self, client: ClientId, id: RequestId, session: &SessionId, path: Option<String>) {
        let found = self.find(session).map(|i| &self.sessions[i].row);
        let found = found.and_then(|row| {
            let project = self.project(&row.summary.project_id);
            let project = project.ok_or_else(|| fail(ErrorCode::NotFound, "no such project"))?;
            Ok((
                PathBuf::from(&project.path),
                row.diff_base.clone(),
                row.turn,
            ))
        });
        let (project, base, turns) = match found {
            Ok(found) => found,
            Err(error) => return self.reply(client, id, Err(error)),
        };
        let store = self.diff_store(session);
        let mailbox = self.mailbox.clone();
        tokio::task::spawn_blocking(move || {
            let base = diff::Base::new(base.as_deref(), turns);
            let result = match path {
                None => Ok(Reply::Diff {
                    diff: diff::summary(&project, &store, base),
                }),
                Some(path) => diff::file(&project, &store, base, &path)
                    .map(|diff| Reply::FileDiff { diff })
                    .ok_or_else(|| fail(ErrorCode::NotFound, "no change for this path")),
            };
            // Fails only while shutting down.
            let _ = mailbox.send(Msg::Answer { client, id, result });
        });
    }

    /// Answered from another thread: walking folders may take a while.
    fn suggest_folders(&mut self, client: ClientId, id: RequestId, query: String) {
        let home = self.config.home.clone();
        let registered: Vec<PathBuf> = self.projects.iter().map(|p| (&p.path).into()).collect();
        let mailbox = self.mailbox.clone();
        tokio::task::spawn_blocking(move || {
            let folders = folders::suggest(&home, &registered, &query);
            let result = Ok(Reply::FolderSuggestions { folders });
            // Fails only while shutting down.
            let _ = mailbox.send(Msg::Answer { client, id, result });
        });
    }

    pub fn refresh_harness(&mut self, reply: Option<(ClientId, RequestId)>) {
        let (config, mailbox) = (self.config.clone(), self.mailbox.clone());
        tokio::spawn(async move {
            let info = harness::check_claude(&config.claude, &config.data_dir).await;
            // Fails only while shutting down.
            let _ = mailbox.send(Msg::HarnessChecked { info, reply });
        });
        // Slower; it arrives by itself.
        self.check_opencode();
    }

    pub fn harness_info(&self, kind: HarnessKind) -> Option<&HarnessInfo> {
        match kind {
            HarnessKind::ClaudeCode => Some(&self.harness),
            HarnessKind::OpenCode => self.opencode.as_ref(),
            HarnessKind::Codex => None,
        }
    }

    pub fn set_harness(&mut self, mut info: HarnessInfo) {
        if info.kind == HarnessKind::ClaudeCode && !self.cli_models.is_empty() {
            info.models.clone_from(&self.cli_models);
        }
        if self.harness_info(info.kind) == Some(&info) {
            return;
        }
        match info.kind {
            HarnessKind::ClaudeCode => self.harness = info.clone(),
            HarnessKind::OpenCode => self.opencode = Some(info.clone()),
            HarnessKind::Codex => return,
        }
        self.hub.emit(Event::HarnessUpdated { harness: info });
    }

    pub fn harness_ready(&self, kind: HarnessKind) -> Result<(), ProtocolError> {
        let (program, login) = match kind {
            HarnessKind::ClaudeCode => ("claude", "claude"),
            HarnessKind::OpenCode => ("opencode", "opencode auth login"),
            HarnessKind::Codex => ("codex", "codex"),
        };
        let message = match self.harness_info(kind).map(|h| &h.availability) {
            Some(Availability::Ready { .. }) => return Ok(()),
            Some(Availability::NotInstalled) => format!("{program}가 설치되어 있지 않습니다"),
            Some(Availability::LoginRequired { .. }) => {
                format!("터미널에서 `{login}`에 로그인하세요")
            }
            Some(Availability::Error { message }) => message.clone(),
            None => format!("{program}를 확인하는 중입니다. 잠시 뒤 다시 시도하세요"),
        };
        Err(fail(ErrorCode::HarnessNotReady, message))
    }

    fn add_project(&mut self, path: &str, trusted: bool) -> Result<Reply, ProtocolError> {
        let bad = |message| fail(ErrorCode::BadRequest, message);
        if !PathBuf::from(path).is_absolute() {
            return Err(bad("project path must be absolute"));
        }
        let folder = std::fs::canonicalize(path)
            .ok()
            .filter(|p| p.is_dir())
            .ok_or_else(|| fail(ErrorCode::NotFound, "no such folder"))?;
        let path = folder
            .to_str()
            .ok_or_else(|| bad("project path must be UTF-8"))?
            .to_owned();
        let project = match self.projects.iter_mut().find(|p| p.path == path) {
            Some(project) => {
                project.trusted = trusted;
                project.clone()
            }
            None => {
                let project = Project {
                    id: ProjectId(random_hex(8)),
                    name: folder
                        .file_name()
                        .map_or_else(|| path.clone(), |n| n.to_string_lossy().into_owned()),
                    path,
                    trusted,
                };
                self.projects.push(project.clone());
                project
            }
        };
        self.store
            .save_project(&project)
            .map_err(|e| fail(ErrorCode::Internal, e.to_string()))?;
        let project_id = project.id.clone();
        if !project.trusted {
            self.terminals.close_project(&project_id);
        }
        self.hub.emit(Event::ProjectUpdated { project });
        Ok(Reply::ProjectAdded { project_id })
    }

    fn trusted_project(&self, id: &ProjectId) -> Result<&Project, ProtocolError> {
        let project = self
            .project(id)
            .ok_or_else(|| fail(ErrorCode::NotFound, "no such project"))?;
        if project.trusted {
            Ok(project)
        } else {
            Err(fail(
                ErrorCode::ProjectNotTrusted,
                "trust the project folder first",
            ))
        }
    }

    fn create_session(
        &mut self,
        project_id: ProjectId,
        harness: HarnessKind,
        model: String,
    ) -> Result<Reply, ProtocolError> {
        self.trusted_project(&project_id)?;
        if harness == HarnessKind::Codex {
            return Err(fail(
                ErrorCode::HarnessNotReady,
                "Codex is not supported yet",
            ));
        }
        self.harness_ready(harness)?;
        // `claude` takes it as a command-line argument, and knows names that are
        // not listed. OpenCode takes the listed ones.
        let unknown = harness == HarnessKind::OpenCode
            && !self
                .harness_info(harness)
                .is_some_and(|h| h.models.iter().any(|m| m.id == model));
        if model.is_empty() || model.starts_with('-') || unknown {
            return Err(fail(ErrorCode::BadRequest, "invalid model"));
        }
        let time = now();
        let summary = SessionSummary {
            id: SessionId(random_hex(8)),
            project_id,
            title: NEW_TITLE.into(),
            harness,
            model,
            model_state: ModelState {
                applied: None,
                pending: true,
            },
            effort: None,
            effort_state: EffortState {
                applied: None,
                pending: true,
            },
            status: SessionStatus::Idle,
            mode: ModeState {
                selected: Mode::Tweak,
                applied: None,
                badge: ModeBadge::Pending,
            },
            design: DesignStage::default(),
            created_at: time,
            updated_at: time,
        };
        let session_id = summary.id.clone();
        self.sessions.push(SessionState::new(SessionRow {
            summary,
            harness_session: None,
            turn: 0,
            seen: Vec::new(),
            stage_files: Vec::new(),
            notice: None,
            diff_base: None,
        }));
        self.changed(self.sessions.len() - 1);
        Ok(Reply::SessionCreated { session_id })
    }

    fn rename_session(&mut self, session: &SessionId, title: &str) -> Result<Reply, ProtocolError> {
        let i = self.find(session)?;
        let line = title.trim().lines().next().unwrap_or_default();
        let title: String = line.chars().filter(|c| !c.is_control()).take(80).collect();
        if title.trim().is_empty() {
            return Err(fail(ErrorCode::BadRequest, "empty title"));
        }
        // Not `changed`: a new name is not new activity, so the date stays.
        let row = &mut self.sessions[i].row;
        row.summary.title = title.trim_end().to_owned();
        log_store(self.store.save_session(row));
        self.hub.emit(Event::SessionUpdated {
            session: Box::new(row.summary.clone()),
        });
        Ok(Reply::Ok)
    }

    fn delete_session(&mut self, session: &SessionId) -> Result<Reply, ProtocolError> {
        let i = self.find(session)?;
        self.store
            .delete_session(session)
            .map_err(|e| fail(ErrorCode::Internal, format!("could not delete: {e}")))?;
        // Late events of its process find no session and are ignored; one
        // still starting is killed when it arrives.
        if let Some(proc) = self.sessions.remove(i).proc {
            proc.handle.kill();
        }
        // The daemon's own copies. Most sessions have none of them.
        let data = &self.config.data_dir;
        let _ = std::fs::remove_dir_all(data.join("mockups").join(&session.0));
        let _ = std::fs::remove_dir_all(attachments::root(data).join(&session.0));
        let _ = std::fs::remove_file(data.join("opencode").join(format!("{}.md", session.0)));
        let _ = std::fs::remove_dir_all(self.diff_store(session));
        self.hub.emit(Event::SessionRemoved {
            session_id: session.clone(),
        });
        Ok(Reply::Ok)
    }

    /// "Applied" only for what this daemon delivered and the file still says.
    fn badge(&self, i: usize) -> ModeBadge {
        let state = &self.sessions[i];
        if let Some(reason) = &state.failure {
            return ModeBadge::Failed {
                reason: reason.clone(),
            };
        }
        let mode = &state.row.summary.mode;
        let current = mode.applied.as_ref().filter(|applied| {
            state.delivered
                && applied.mode == mode.selected
                && rabbit_modes::load_mode(&self.config.home, mode_of(applied.mode))
                    .is_ok_and(|file| file.content_hash == applied.content_hash)
        });
        match current {
            None => ModeBadge::Pending,
            Some(applied)
                if applied.missing_features.is_empty()
                    && applied.delivery == ModeDelivery::Accumulate =>
            {
                ModeBadge::AppliedAccumulated
            }
            Some(applied) if applied.missing_features.is_empty() => ModeBadge::Applied,
            Some(_) => ModeBadge::Partial,
        }
    }

    fn model_pending(&self, i: usize) -> bool {
        let state = &self.sessions[i];
        let summary = &state.row.summary;
        let applied = summary.model_state.applied.as_ref();
        !(state.delivered && applied.is_some_and(|a| a.model == summary.model))
    }

    /// What a model does with an effort is its own, so a model that has not
    /// run yet leaves the effort unapplied too.
    fn effort_pending(&self, i: usize) -> bool {
        let summary = &self.sessions[i].row.summary;
        let applied = summary.effort_state.applied.as_ref();
        self.model_pending(i) || applied.is_none_or(|a| a.selected != summary.effort)
    }

    /// Publish a badge that went stale without any event, e.g. an edited file.
    pub fn refresh_badge(&mut self, i: usize) {
        let summary = &self.sessions[i].row.summary;
        if self.badge(i) != summary.mode.badge
            || self.model_pending(i) != summary.model_state.pending
            || self.effort_pending(i) != summary.effort_state.pending
        {
            self.changed(i);
        }
    }

    /// Recompute the derived fields, persist, and tell the clients.
    pub fn changed(&mut self, i: usize) {
        let (badge, pending) = (self.badge(i), self.model_pending(i));
        let effort_pending = self.effort_pending(i);
        let state = &mut self.sessions[i];
        let summary = &mut state.row.summary;
        summary.status = match &state.active {
            // A background subagent may ask when no turn is running.
            _ if !state.prompts.is_empty() => SessionStatus::AwaitingUser,
            Some(_) => SessionStatus::Running,
            None => SessionStatus::Idle,
        };
        summary.mode.badge = badge;
        summary.model_state.pending = pending;
        summary.effort_state.pending = effort_pending;
        summary.updated_at = now();
        log_store(self.store.save_session(&state.row));
        let session = state.row.summary.clone();
        self.hub.emit(Event::SessionUpdated {
            session: Box::new(session),
        });
    }

    pub fn add_item(&mut self, i: usize, item: TimelineItem) {
        let session_id = self.sessions[i].id();
        log_store(self.store.save_item(&session_id, &item));
        self.hub.emit(Event::ItemAdded { session_id, item });
    }

    pub fn update_item(&mut self, i: usize, item: TimelineItem) {
        let session_id = self.sessions[i].id();
        log_store(self.store.save_item(&session_id, &item));
        self.hub.emit(Event::ItemUpdated { session_id, item });
    }

    fn timeline(
        &self,
        session: &SessionId,
        before: Option<ItemId>,
        limit: Option<u32>,
    ) -> Result<Reply, ProtocolError> {
        let i = self.find(session)?;
        let limit = limit.unwrap_or(DEFAULT_PAGE).clamp(1, MAX_PAGE);
        let (mut items, has_more) = self
            .store
            .page(session, before.as_ref(), limit)
            .map_err(|e| fail(ErrorCode::Internal, e.to_string()))?
            .ok_or_else(|| fail(ErrorCode::NotFound, "no such item"))?;
        // Streaming text is only saved when the block ends.
        for item in &mut items {
            if let Some(live) = self.sessions[i].streams.values().find(|s| s.id == item.id) {
                *item = live.clone();
            }
        }
        Ok(Reply::Timeline {
            items,
            has_more,
            as_of_seq: self.hub.seq,
        })
    }

    /// What the session's harness can run, modes excluded.
    fn skills(&self, i: usize) -> Vec<Skill> {
        let state = &self.sessions[i];
        let opencode = state.row.summary.harness == HarnessKind::OpenCode;
        let project = self.project(&state.row.summary.project_id);
        let found = discover_skills(
            &self.config.home,
            project.map(|p| p.path.as_ref() as &std::path::Path),
        );
        let mut seen = HashSet::new();
        let mut skills = Vec::new();
        for skill in found.skills {
            let (id, source) = match skill.source {
                rabbit_modes::SkillSource::User => (skill.name.clone(), SkillSource::User),
                rabbit_modes::SkillSource::Project => (skill.name.clone(), SkillSource::Project),
                rabbit_modes::SkillSource::Plugin(plugin) => (
                    format!("{plugin}:{}", skill.name),
                    SkillSource::Plugin { plugin },
                ),
            };
            let reported = match &state.reported {
                Some((skills, commands)) => skills.contains(&id) || commands.contains(&id),
                // OpenCode does not load `claude` plugins: go by its check.
                None => !opencode || self.opencode_commands.contains(&id),
            };
            if reported && seen.insert(id.clone()) {
                skills.push(Skill {
                    id,
                    name: skill.name,
                    description: skill.description,
                    source,
                    manual_only: skill.manual_only,
                    support: SkillSupport::Native,
                });
            }
        }
        for id in state.reported.iter().flat_map(|(skills, _)| skills) {
            if id != "tweak" && id != "deck" && seen.insert(id.clone()) {
                let (source, name) = match id.split_once(':') {
                    Some((plugin, name)) => (
                        SkillSource::Plugin {
                            plugin: plugin.into(),
                        },
                        name,
                    ),
                    None => (SkillSource::User, id.as_str()),
                };
                skills.push(Skill {
                    id: id.clone(),
                    name: name.into(),
                    description: state.descriptions.get(id).cloned().unwrap_or_default(),
                    source,
                    manual_only: false,
                    support: SkillSupport::Native,
                });
            }
        }
        skills
    }

    /// Read the selected mode's file. On failure the badge turns `Failed`.
    pub fn load_mode(&mut self, i: usize) -> Result<LoadedMode, ProtocolError> {
        let selected = self.sessions[i].row.summary.mode.selected;
        rabbit_modes::load_mode(&self.config.home, mode_of(selected)).map_err(|error| {
            let message = error.to_string();
            let (ModeError::NotFound { path }
            | ModeError::Io { path, .. }
            | ModeError::Frontmatter { path, .. }) = error;
            let failure = Some(ModeFailure::SourceMissing {
                path: path.display().to_string(),
            });
            if self.sessions[i].failure != failure {
                self.sessions[i].failure = failure;
                self.changed(i);
            }
            fail(ErrorCode::ModeFailed, message)
        })
    }

    fn send_message(
        &mut self,
        session: &SessionId,
        text: String,
        skill: Option<String>,
        images: &[String],
    ) -> Result<Reply, ProtocolError> {
        let i = self.find(session)?;
        self.trusted_project(&self.sessions[i].row.summary.project_id)?;
        let harness = self.sessions[i].row.summary.harness;
        // While OpenCode is still being checked, the message waits its turn.
        if harness != HarnessKind::OpenCode || self.opencode.is_some() {
            self.harness_ready(harness)?;
        }
        if text.trim().is_empty() && skill.is_none() && images.is_empty() {
            return Err(fail(ErrorCode::BadRequest, "empty message"));
        }
        let images = attachments::resolve(&self.config.data_dir, session, images)?;
        let chip = match skill {
            None => None,
            Some(id) => {
                let found = self.skills(i).into_iter().find(|s| s.id == id);
                let found = found.ok_or_else(|| fail(ErrorCode::SkillNotFound, "no such skill"))?;
                Some(SkillChip {
                    id: found.id,
                    name: found.name,
                    support: found.support,
                })
            }
        };
        self.load_mode(i)?;
        let state = &mut self.sessions[i];
        // Sending again is the retry: the next launch tells whether it still fails.
        state.failure = None;
        state.held = false;
        if state.row.summary.title == NEW_TITLE {
            let line = text.lines().find(|l| !l.trim().is_empty());
            if let Some(line) = line {
                state.row.summary.title = line.trim().chars().take(40).collect();
            } else if !images.is_empty() {
                state.row.summary.title = IMAGE_TITLE.into();
            }
        }
        let item_id = self.queue_message(i, text, chip, images);
        Ok(Reply::MessageAccepted { item_id })
    }

    pub fn queue_message(
        &mut self,
        i: usize,
        text: String,
        skill: Option<SkillChip>,
        images: Vec<String>,
    ) -> ItemId {
        let item = new_item(
            None,
            None,
            ItemBody::UserMessage {
                text,
                skill,
                queued: true,
                images,
            },
        );
        self.sessions[i].queue.push_back(item.clone());
        let item_id = item.id.clone();
        self.add_item(i, item);
        self.changed(i);
        item_id
    }

    fn set_model(&mut self, session: &SessionId, model: String) -> Result<Reply, ProtocolError> {
        let i = self.find(session)?;
        let harness = self.sessions[i].row.summary.harness;
        let found = self
            .harness_info(harness)
            .and_then(|h| h.models.iter().find(|m| m.id == model));
        let Some(found) = found else {
            return Err(fail(ErrorCode::BadRequest, "no such model"));
        };
        let levels = found.effort_levels.clone();
        let state = &mut self.sessions[i];
        // An effort the new OpenCode model lacks would silently not be used.
        if harness == HarnessKind::OpenCode
            && let Some(effort) = state.row.summary.effort
            && levels.is_some_and(|levels| !levels.contains(&effort))
        {
            state.row.summary.effort = None;
        }
        state.row.summary.model = model;
        state.failure = None;
        state.held = false;
        if self.load_mode(i).is_ok() {
            self.changed(i);
        }
        Ok(Reply::Ok)
    }

    fn set_effort(
        &mut self,
        session: &SessionId,
        effort: Option<Effort>,
    ) -> Result<Reply, ProtocolError> {
        let i = self.find(session)?;
        let state = &mut self.sessions[i];
        state.row.summary.effort = effort;
        state.failure = None;
        state.held = false;
        if self.load_mode(i).is_ok() {
            self.changed(i);
        }
        Ok(Reply::Ok)
    }

    fn set_mode(&mut self, session: &SessionId, mode: Mode) -> Result<Reply, ProtocolError> {
        let i = self.find(session)?;
        let state = &mut self.sessions[i];
        state.row.summary.mode.selected = mode;
        state.failure = None;
        state.held = false;
        // A missing source shows on the badge right away.
        if self.load_mode(i).is_ok() {
            self.changed(i);
        }
        Ok(Reply::Ok)
    }

    fn open_prompt(&self, i: usize, prompt: &PromptId) -> Result<&Prompt, ProtocolError> {
        self.sessions[i].prompts.get(prompt).ok_or_else(|| {
            if self.resolved.contains(prompt) {
                fail(ErrorCode::AlreadyResolved, "already resolved")
            } else {
                fail(ErrorCode::NotFound, "no such prompt")
            }
        })
    }

    async fn resolve_approval(
        &mut self,
        session: &SessionId,
        prompt_id: &PromptId,
        decision: Decision,
    ) -> Result<Reply, ProtocolError> {
        let i = self.find(session)?;
        let prompt = self.open_prompt(i, prompt_id)?;
        let PromptKind::Tool(tool) = &prompt.kind else {
            return Err(fail(ErrorCode::BadRequest, "this prompt is a question"));
        };
        let (tool, request_id) = (tool.clone(), prompt.request_id.clone());
        let child = prompt.child;
        let denial = match decision {
            Decision::Allow => None,
            Decision::Deny { message } => {
                Some(message.unwrap_or_else(|| "The user denied this tool call.".into()))
            }
        };
        let mut status = match denial {
            None => ToolStatus::Running,
            Some(_) => ToolStatus::Denied,
        };
        let mut result = Ok(Reply::Ok);
        let proc = self.sessions[i].proc.as_ref();
        let proc = proc.ok_or_else(|| fail(ErrorCode::HarnessNotReady, "the agent has exited"))?;
        let gone = |e: String| fail(ErrorCode::HarnessNotReady, e);
        match &proc.handle {
            Handle::Claude(session) => {
                let answer =
                    denial.map_or_else(PermissionDecision::allow, PermissionDecision::deny);
                match session.respond_permission(&request_id, answer).await {
                    Ok(()) => {}
                    // The design stage started after the request was made.
                    Err(Error::Refused(why)) => {
                        status = ToolStatus::Denied;
                        result = Err(fail(ErrorCode::BadRequest, why));
                    }
                    Err(error) => return Err(gone(error.to_string())),
                }
            }
            Handle::OpenCode(session) => {
                use rabbit_opencode::PermissionDecision as Answer;
                let answer = denial.map_or_else(Answer::allow, Answer::deny);
                let sent = session.respond_permission(&request_id, answer).await;
                sent.map_err(|e| gone(e.to_string()))?;
            }
        }
        self.close_prompt(prompt_id, i);
        let allowed = status == ToolStatus::Running;
        self.set_tool_status(i, &tool, status);
        if child && allowed {
            self.sessions[i].unreported.insert(tool);
            // Outside a turn nothing more will be heard of it.
            if self.sessions[i].active.is_none() {
                self.settle_unreported(i);
            }
        }
        self.changed(i);
        result
    }

    async fn answer_question(
        &mut self,
        session: &SessionId,
        prompt_id: &PromptId,
        answers: Vec<Answer>,
    ) -> Result<Reply, ProtocolError> {
        let i = self.find(session)?;
        let prompt = self.open_prompt(i, prompt_id)?;
        let PromptKind::Question(item) = &prompt.kind else {
            return Err(fail(ErrorCode::BadRequest, "this prompt is an approval"));
        };
        let mut item = item.clone();
        let ItemBody::Question {
            questions,
            answers: slot,
            ..
        } = &mut item.body
        else {
            return Err(fail(ErrorCode::Internal, "not a question item"));
        };
        if questions.len() != answers.len() {
            return Err(fail(ErrorCode::BadRequest, "one answer per question"));
        }
        let by_question = questions
            .iter()
            .zip(&answers)
            .map(|(question, answer)| {
                let parts: Vec<&str> = answer
                    .selected
                    .iter()
                    .chain(&answer.text)
                    .map(String::as_str)
                    .collect();
                (question.question.clone(), parts.join(", "))
            })
            .collect();
        *slot = Some(answers);
        let request_id = prompt.request_id.clone();
        let proc = self.sessions[i].proc.as_ref();
        let proc = proc.ok_or_else(|| fail(ErrorCode::HarnessNotReady, "claude has exited"))?;
        let Handle::Claude(session) = &proc.handle else {
            return Err(fail(ErrorCode::Internal, "this agent asks no questions"));
        };
        session
            .answer_questions(&request_id, by_question)
            .await
            .map_err(|e| fail(ErrorCode::HarnessNotReady, e.to_string()))?;
        self.close_prompt(prompt_id, i);
        self.update_item(i, item);
        self.changed(i);
        Ok(Reply::Ok)
    }

    pub fn close_prompt(&mut self, prompt: &PromptId, i: usize) -> Option<Prompt> {
        let removed = self.sessions[i].prompts.remove(prompt)?;
        self.resolved.insert(prompt.clone());
        Some(removed)
    }

    pub fn set_tool_status(&mut self, i: usize, tool: &str, status: ToolStatus) {
        if let Some(item) = self.sessions[i].tools.get_mut(tool)
            && let ItemBody::ToolCall {
                status: slot,
                ended_at,
                ..
            } = &mut item.body
        {
            if !matches!(
                status,
                ToolStatus::Running | ToolStatus::AwaitingApproval { .. }
            ) {
                ended_at.get_or_insert_with(now);
            }
            *slot = status;
            let item = item.clone();
            self.update_item(i, item);
        }
    }
}
