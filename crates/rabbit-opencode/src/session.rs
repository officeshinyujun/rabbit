use std::collections::HashMap;
use std::fmt;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::mpsc::error::TrySendError;
use tokio::sync::{Notify, mpsc, oneshot};
use tokio::time::{Instant, sleep, sleep_until, timeout};

use crate::config::{self, PermissionRule};
use crate::event::{Config, Event, OptionKind, PermissionOption, TokenUsage, TurnEnd};
use crate::process::{self, GroupGuard, InstructionFile};
use crate::rules::{self, Stamp};
use crate::translate::{Selectors, Translator, selectors};

/// Set by a surrounding OpenCode session; inherited, they would tie the child
/// to it.
const NESTING_VARS: &[&str] = &[
    "OPENCODE_CLIENT",
    "OPENCODE_SESSION_ID",
    "OPENCODE_TERMINAL",
];

const PROTOCOL_VERSION: u64 = 1;
const STDERR_LIMIT: usize = 8 * 1024;
/// For each request that starts or configures a session.
const CALL_TIMEOUT: Duration = Duration::from_secs(60);
/// How long `close` lets the running turn finish before killing the process.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(30);
/// How long `session/close` may take before stdin is closed anyway.
const SESSION_CLOSE_TIMEOUT: Duration = Duration::from_secs(3);
/// Writes are queued; a full queue or a write this slow means `opencode`
/// stopped reading, and it is killed.
const WRITE_QUEUE: usize = 256;
const WRITE_TIMEOUT: Duration = Duration::from_secs(5);
/// An interrupt that cannot be delivered this fast ends the process instead.
const INTERRUPT_TIMEOUT: Duration = Duration::from_millis(1500);

/// JSON-RPC error codes ACP uses.
const AUTH_REQUIRED: i64 = -32000;
const NOT_FOUND: i64 = -32002;
const METHOD_NOT_FOUND: i64 = -32601;

pub type Events = mpsc::UnboundedReceiver<Event>;

/// An MCP server to start for the session, over stdio.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpServer {
    pub name: String,
    pub command: PathBuf,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
}

#[derive(Debug, Clone)]
pub struct SessionOptions {
    pub program: PathBuf,
    pub cwd: PathBuf,
    /// Added to OpenCode's `instructions` through a private temporary file that
    /// lives as long as the process. Adds to the system prompt, never replaces.
    pub instructions: Option<String>,
    /// The same, from a file the caller keeps. OpenCode notes instructions it
    /// has not seen in the session's history, so a resumed session should get
    /// them under the same path as before.
    pub instructions_file: Option<PathBuf>,
    /// Session id from [`Event::Ready`] of an earlier process. The folder has
    /// to belong to the same project as then.
    pub resume: Option<String>,
    /// `provider/model`. `None` leaves OpenCode's choice.
    pub model: Option<String>,
    /// Effort level (model variant), or `default`. Ignored when the model does
    /// not offer it: see [`Config::effort`]. `None` leaves what the session has.
    pub effort: Option<String>,
    /// Primary agent, e.g. `build` or `plan`.
    pub agent: Option<String>,
    /// Rules added on top of the user's configuration. Defaults to
    /// [`ask_before_changes`](crate::ask_before_changes); empty leaves the
    /// user's configuration in charge, which allows nearly everything.
    ///
    /// The user's `deny` rules stay in force. For that, `opencode debug agents`
    /// is run first, and a session is not started if it cannot be read. See
    /// [`Session::rules_outdated`] for configuration that changes later.
    pub permission_rules: Vec<PermissionRule>,
    pub mcp_servers: Vec<McpServer>,
    /// Extra environment variables for the process.
    pub env: Vec<(String, String)>,
    /// After `acp`.
    pub extra_args: Vec<String>,
}

impl SessionOptions {
    pub fn new(cwd: impl Into<PathBuf>) -> Self {
        Self {
            program: "opencode".into(),
            cwd: cwd.into(),
            instructions: None,
            instructions_file: None,
            resume: None,
            model: None,
            effort: None,
            agent: None,
            permission_rules: crate::ask_before_changes(),
            mcp_servers: Vec::new(),
            env: Vec::new(),
            extra_args: Vec::new(),
        }
    }
}

#[derive(Debug)]
pub enum Error {
    NotADirectory(PathBuf),
    Spawn(std::io::Error),
    Io(std::io::Error),
    /// The process has exited or `close` was called.
    Closed,
    /// No pending permission request with this id.
    UnknownRequest(String),
    /// The request offers no option that means this decision. It stays pending.
    NoSuchOption(String),
    /// A turn is running; OpenCode takes one prompt at a time.
    Busy,
    ImagesUnsupported,
    /// The inherited `OPENCODE_CONFIG_CONTENT` cannot be added to.
    ConfigContent(String),
    /// The user's permission rules could not be read, so nothing was started.
    Permissions(String),
    /// The process did not get as far as a session. Nothing is left running.
    Handshake(String),
    /// Log in with `opencode auth login` in a terminal.
    AuthRequired(String),
    /// The session to resume does not exist.
    SessionNotFound(String),
    /// OpenCode answered a request with an error.
    Rejected {
        method: String,
        message: String,
    },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotADirectory(p) => write!(f, "not a directory: {}", p.display()),
            Self::Spawn(e) => write!(f, "could not start opencode: {e}"),
            Self::Io(e) => write!(f, "opencode pipe error: {e}"),
            Self::Closed => write!(f, "session is closed"),
            Self::UnknownRequest(id) => write!(f, "no pending permission request {id}"),
            Self::NoSuchOption(id) => write!(f, "request {id} offers no such answer"),
            Self::Busy => write!(f, "a turn is already running"),
            Self::ImagesUnsupported => write!(f, "this opencode takes no images"),
            Self::ConfigContent(why) => write!(f, "{why}"),
            Self::Permissions(why) => {
                write!(f, "could not read opencode's permission rules: {why}")
            }
            Self::Handshake(why) => write!(f, "opencode did not start: {why}"),
            Self::AuthRequired(why) => write!(f, "opencode needs a login: {why}"),
            Self::SessionNotFound(why) => write!(f, "No conversation found: {why}"),
            Self::Rejected { method, message } => write!(f, "opencode refused {method}: {message}"),
        }
    }
}

impl std::error::Error for Error {}

#[derive(Debug, Clone, PartialEq)]
pub enum PermissionDecision {
    Allow {
        /// Ask OpenCode to remember the approval. It decides what that covers.
        always: bool,
    },
    Deny {
        /// For the caller's records: ACP cannot carry it to the model.
        message: String,
        /// Also stop the turn.
        interrupt: bool,
    },
}

impl PermissionDecision {
    pub fn allow() -> Self {
        Self::Allow { always: false }
    }

    pub fn deny(message: impl Into<String>) -> Self {
        Self::Deny {
            message: message.into(),
            interrupt: false,
        }
    }

    /// The `outcome` object, or `None` when no option fits. An approval is never
    /// widened to "always", and a denial can always fall back to cancelling.
    fn outcome(&self, options: &[PermissionOption]) -> Option<Value> {
        let wanted: &[OptionKind] = match self {
            Self::Allow { always: false } => &[OptionKind::AllowOnce],
            Self::Allow { always: true } => &[OptionKind::AllowAlways, OptionKind::AllowOnce],
            Self::Deny { .. } => &[OptionKind::RejectOnce, OptionKind::RejectAlways],
        };
        let found = wanted
            .iter()
            .find_map(|kind| options.iter().find(|o| o.kind == *kind));
        match (found, self) {
            (Some(option), _) => Some(json!({"outcome": "selected", "optionId": option.id})),
            (None, Self::Deny { .. }) => Some(cancelled()),
            (None, Self::Allow { .. }) => None,
        }
    }
}

fn cancelled() -> Value {
    json!({"outcome": "cancelled"})
}

/// A picture attached to a message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Image {
    /// e.g. `image/png`.
    pub mime_type: String,
    pub data: Vec<u8>,
}

struct RpcError {
    code: i64,
    message: String,
    /// OpenCode's `data.errorName`.
    name: Option<String>,
}

impl RpcError {
    fn parse(error: &Value) -> Self {
        let code = error["code"].as_i64().unwrap_or(0);
        let message = error["message"].as_str().unwrap_or("error").to_owned();
        Self {
            code,
            message,
            name: error["data"]["errorName"].as_str().map(str::to_owned),
        }
    }

    fn kind(&self) -> Option<String> {
        if self.code == AUTH_REQUIRED {
            Some("authentication_failed".into())
        } else {
            self.name.clone()
        }
    }

    fn into_error(self, method: &str) -> Error {
        let resuming = matches!(method, "session/resume" | "session/load");
        if self.code == AUTH_REQUIRED {
            Error::AuthRequired(self.message)
        } else if resuming && (self.code == NOT_FOUND || self.message.contains("session not found"))
        {
            Error::SessionNotFound(self.message)
        } else {
            Error::Rejected {
                method: method.to_owned(),
                message: self.message,
            }
        }
    }
}

type Reply = oneshot::Sender<Result<Value, RpcError>>;

/// What to do with the answer to one of our requests. Whatever changes state is
/// done by the reader, in order with the notifications around it.
enum Waiter {
    Plain(Reply),
    /// `session/new`, `resume` or `load`; the last two name the session.
    Open(Option<String>, Reply),
    Configure(Reply),
    Prompt,
    Close,
}

struct Turn {
    started: bool,
    interrupting: bool,
}

#[derive(Default)]
struct State {
    session_id: Option<String>,
    version: String,
    images: bool,
    selectors: Selectors,
    turn: Option<Turn>,
    /// `session/load` is repeating the history.
    replaying: bool,
}

/// A permission request waiting for `respond_permission`.
struct Pending {
    rpc_id: Value,
    /// Asked by a subagent, which may run on after the turn.
    child: bool,
    options: Vec<PermissionOption>,
}

/// State the reader task and the handles both need.
struct Shared {
    state: Mutex<State>,
    waiting: Mutex<HashMap<u64, Waiter>>,
    pending: Mutex<HashMap<String, Pending>>,
    /// Queue of the writer task, which owns stdin. `None` once closing it.
    out: Mutex<Option<mpsc::Sender<Line>>>,
    /// `opencode` stopped reading: no grace for it to read anything.
    wedged: AtomicBool,
    next_id: AtomicU64,
    closing: AtomicBool,
    close: Notify,
    interrupt: Notify,
    kill: Notify,
}

impl Shared {
    /// Queue a message. Never blocks.
    fn write(&self, message: Value) -> Result<(), Error> {
        self.queue(message, None)
    }

    fn queue(&self, message: Value, written: Option<oneshot::Sender<()>>) -> Result<(), Error> {
        let mut text = message.to_string();
        text.push('\n');
        let out = lock(&self.out);
        let out = out.as_ref().ok_or(Error::Closed)?;
        out.try_send(Line { text, written })
            .map_err(|error| match error {
                TrySendError::Full(_) => {
                    self.give_up();
                    Error::Io(std::io::Error::from(std::io::ErrorKind::WouldBlock))
                }
                TrySendError::Closed(_) => Error::Closed,
            })
    }

    fn request(&self, method: &str, params: Value, waiter: Waiter) -> Result<(), Error> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        lock(&self.waiting).insert(id, waiter);
        let sent =
            self.write(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        if sent.is_err() {
            lock(&self.waiting).remove(&id);
        }
        sent
    }

    fn respond(&self, id: &Value, result: Value) -> Result<(), Error> {
        self.write(json!({"jsonrpc": "2.0", "id": id, "result": result}))
    }

    fn respond_error(&self, id: &Value, code: i64, message: &str) -> Result<(), Error> {
        self.write(json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": {"code": code, "message": message},
        }))
    }

    /// Close stdin once what is queued has been written.
    fn close_stdin(&self) {
        lock(&self.out).take();
    }

    fn give_up(&self) {
        self.wedged.store(true, Ordering::SeqCst);
        self.kill.notify_one();
    }

    async fn call(
        &self,
        method: &str,
        params: Value,
        waiter: impl FnOnce(Reply) -> Waiter,
    ) -> Result<Value, Error> {
        let (reply, answer) = oneshot::channel();
        self.request(method, params, waiter(reply))?;
        match timeout(CALL_TIMEOUT, answer).await {
            Ok(Ok(Ok(result))) => Ok(result),
            Ok(Ok(Err(error))) => Err(error.into_error(method)),
            Ok(Err(_)) => Err(Error::Closed),
            Err(_) => Err(Error::Rejected {
                method: method.to_owned(),
                message: "no answer".into(),
            }),
        }
    }
}

struct Line {
    text: String,
    written: Option<oneshot::Sender<()>>,
}

/// The only place that may wait for `opencode` to read.
async fn write_lines(
    mut stdin: ChildStdin,
    mut lines: mpsc::Receiver<Line>,
    shared: Arc<Shared>,
    events: mpsc::UnboundedSender<Event>,
) {
    while let Some(line) = lines.recv().await {
        let write = async {
            stdin.write_all(line.text.as_bytes()).await?;
            stdin.flush().await
        };
        match timeout(WRITE_TIMEOUT, write).await {
            Ok(Ok(())) => {
                if let Some(written) = line.written {
                    // Nobody may be waiting any more.
                    let _ = written.send(());
                }
            }
            // Usually the process is exiting; kill it if it does not.
            Ok(Err(_)) => {
                drop(lines);
                sleep(Duration::from_secs(2)).await;
                return shared.give_up();
            }
            Err(_) => {
                // A dropped receiver is handled by the reader.
                let _ = events.send(Event::Error {
                    kind: Some("io".into()),
                    message: "opencode stopped reading its input".into(),
                });
                return shared.give_up();
            }
        }
    }
}

/// Owned by the handles only, so that dropping the last one is noticed.
struct Inner {
    shared: Arc<Shared>,
    rules: Option<RulesRead>,
}

/// What the permission rules were read from.
struct RulesRead {
    cwd: PathBuf,
    env: Vec<(String, String)>,
    stamp: Stamp,
}

impl Drop for Inner {
    fn drop(&mut self) {
        self.shared.kill.notify_one();
    }
}

/// Handle to one `opencode acp` process and its one session. Cheap to clone.
/// Dropping every handle, or the event receiver, kills the process tree.
#[derive(Clone)]
pub struct Session {
    inner: Arc<Inner>,
}

impl Session {
    /// Start `opencode`, create or resume the session and apply the selected
    /// model, effort and agent. No model is called.
    pub async fn spawn(options: SessionOptions) -> Result<(Self, Events), Error> {
        if !options.cwd.is_dir() {
            return Err(Error::NotADirectory(options.cwd));
        }
        let cwd = std::path::absolute(&options.cwd).map_err(Error::Io)?;
        let instructions = options
            .instructions
            .as_deref()
            .map(InstructionFile::create)
            .transpose()
            .map_err(Error::Io)?;
        let existing = options
            .env
            .iter()
            .rev()
            .find(|(name, _)| name == config::VAR)
            .map(|(_, value)| value.clone())
            .or_else(|| std::env::var(config::VAR).ok());
        let files: Vec<&std::path::Path> = instructions
            .iter()
            .map(InstructionFile::path)
            .chain(options.instructions_file.as_deref())
            .collect();
        let build = |agents: &[(String, Vec<PermissionRule>)]| {
            config::content(
                existing.as_deref(),
                &options.permission_rules,
                agents,
                &files,
            )
            .map_err(Error::ConfigContent)
        };
        let mut content = build(&[])?;
        let mut rules_read = None;
        if !options.permission_rules.is_empty() {
            // Before the read, so that a change during it is noticed.
            let stamp = rules::stamp(&cwd, &options.env);
            let agents = rules::effective(&options.program, &cwd, &options.env, NESTING_VARS)
                .await
                .map_err(|error| match error {
                    rules::ReadError::Spawn(e) => Error::Spawn(e),
                    rules::ReadError::Other(why) => Error::Permissions(why),
                })?;
            let agents: Vec<_> = agents
                .into_iter()
                .map(|(id, current)| {
                    let added = rules::keep_denies(&current, &options.permission_rules);
                    (id, added)
                })
                .collect();
            content = build(&agents)?;
            rules_read = Some(RulesRead {
                cwd: cwd.clone(),
                env: options.env.clone(),
                stamp,
            });
        }

        let mut command = Command::new(&options.program);
        command
            .arg("acp")
            .args(&options.extra_args)
            .current_dir(&cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0)
            .kill_on_drop(true);
        for var in NESTING_VARS {
            command.env_remove(var);
        }
        command.env("PWD", &cwd);
        command.envs(options.env.iter().map(|(k, v)| (k, v)));
        if let Some(content) = content {
            command.env(config::VAR, content);
        }
        let mut child = command.spawn().map_err(Error::Spawn)?;
        let group = GroupGuard::new(child.id());
        let (Some(stdin), Some(stdout), Some(mut stderr)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            return Err(Error::Closed);
        };

        let (out, lines) = mpsc::channel(WRITE_QUEUE);
        let shared = Arc::new(Shared {
            state: Mutex::default(),
            waiting: Mutex::default(),
            pending: Mutex::default(),
            out: Mutex::new(Some(out)),
            wedged: AtomicBool::new(false),
            next_id: AtomicU64::new(1),
            closing: AtomicBool::new(false),
            close: Notify::new(),
            interrupt: Notify::new(),
            kill: Notify::new(),
        });

        let stderr = tokio::spawn(async move {
            let mut tail = Vec::new();
            let mut chunk = [0; 1024];
            while let Ok(n @ 1..) = stderr.read(&mut chunk).await {
                tail.extend_from_slice(&chunk[..n]);
                let excess = tail.len().saturating_sub(STDERR_LIMIT);
                tail.drain(..excess);
            }
            String::from_utf8_lossy(&tail).into_owned()
        });

        let (tx, mut events) = mpsc::unbounded_channel();
        let writer = tokio::spawn(write_lines(stdin, lines, shared.clone(), tx.clone()));
        let reader = Reader {
            shared: shared.clone(),
            tx,
            translator: Translator::default(),
            group,
            tool_groups: Vec::new(),
            stdin_deadline: None,
            writer,
            _instructions: instructions,
        };
        tokio::spawn(reader.run(child, stdout, stderr));
        let session = Self {
            inner: Arc::new(Inner {
                shared,
                rules: rules_read,
            }),
        };

        let Err(error) = session.handshake(&options, &cwd).await else {
            return Ok((session, events));
        };
        // Nothing may keep running without a usable session.
        drop(session);
        let mut stderr = String::new();
        while let Some(event) = events.recv().await {
            if let Event::Exited { stderr: tail, .. } = event {
                stderr = tail.trim().to_owned();
            }
        }
        Err(match error {
            Error::Closed => Error::Handshake(format!("it exited during startup; {stderr}")),
            Error::Handshake(why) if !stderr.is_empty() => {
                Error::Handshake(format!("{why}; {stderr}"))
            }
            other => other,
        })
    }

    async fn handshake(
        &self,
        options: &SessionOptions,
        cwd: &std::path::Path,
    ) -> Result<(), Error> {
        let shared = self.shared();
        let initialized = shared
            .call(
                "initialize",
                json!({
                    "protocolVersion": PROTOCOL_VERSION,
                    // OpenCode reads and writes files and runs commands itself.
                    "clientCapabilities": {
                        "fs": {"readTextFile": false, "writeTextFile": false},
                        "terminal": false,
                    },
                    "clientInfo": {"name": "rabbit", "version": env!("CARGO_PKG_VERSION")},
                }),
                Waiter::Plain,
            )
            .await?;
        if initialized["protocolVersion"].as_u64() != Some(PROTOCOL_VERSION) {
            return Err(Error::Handshake(format!(
                "unsupported protocol version {}",
                initialized["protocolVersion"]
            )));
        }
        let capabilities = &initialized["agentCapabilities"];
        {
            let mut state = lock(&shared.state);
            state.images = capabilities["promptCapabilities"]["image"] == true;
            state.version = initialized["agentInfo"]["version"]
                .as_str()
                .unwrap_or_default()
                .to_owned();
        }

        let servers: Vec<Value> = options
            .mcp_servers
            .iter()
            .map(|server| {
                let env: Vec<Value> = server
                    .env
                    .iter()
                    .map(|(name, value)| json!({"name": name, "value": value}))
                    .collect();
                json!({
                    "name": server.name,
                    "command": server.command.to_string_lossy(),
                    "args": server.args,
                    "env": env,
                })
            })
            .collect();
        let mut params = json!({"cwd": cwd.to_string_lossy(), "mcpServers": servers});
        let method = match &options.resume {
            None => "session/new",
            Some(id) => {
                params["sessionId"] = json!(id);
                // `resume` does not repeat the history; `load` does.
                if capabilities["sessionCapabilities"]["resume"].is_object() {
                    "session/resume"
                } else if capabilities["loadSession"] == true {
                    lock(&shared.state).replaying = true;
                    "session/load"
                } else {
                    return Err(Error::Handshake("it cannot resume a session".into()));
                }
            }
        };
        let resume = options.resume.clone();
        shared
            .call(method, params, |reply| Waiter::Open(resume, reply))
            .await?;
        if lock(&shared.state).session_id.is_none() {
            return Err(Error::Handshake("no session id".into()));
        }

        if let Some(model) = &options.model {
            self.set_model(model).await?;
        }
        if let Some(effort) = &options.effort {
            let offered = {
                let efforts = &lock(&shared.state).selectors.config.efforts;
                efforts.iter().any(|e| e.value == *effort)
                    || (effort == "default" && !efforts.is_empty())
            };
            if offered {
                self.set_effort(Some(effort)).await?;
            }
        }
        if let Some(agent) = &options.agent {
            self.set_agent(agent).await?;
        }
        Ok(())
    }

    fn shared(&self) -> &Shared {
        &self.inner.shared
    }

    /// The configuration files changed since the permission rules were read. A
    /// `deny` added since may only be asked about: start a new process.
    pub fn rules_outdated(&self) -> bool {
        self.inner
            .rules
            .as_ref()
            .is_some_and(|read| rules::stamp(&read.cwd, &read.env) != read.stamp)
    }

    pub fn session_id(&self) -> String {
        lock(&self.shared().state)
            .session_id
            .clone()
            .unwrap_or_default()
    }

    /// What can be selected and what is.
    pub fn config(&self) -> Config {
        lock(&self.shared().state).selectors.config.clone()
    }

    pub fn supports_images(&self) -> bool {
        lock(&self.shared().state).images
    }

    /// Send a user turn. Start it with `/name ` to run a command or skill.
    /// Fails with [`Error::Busy`] until the previous turn's [`Event::TurnEnd`].
    ///
    /// Like every method that writes to `opencode` without returning its
    /// answer, this only queues and never waits for the process. If it stops
    /// reading, it is killed and [`Event::Exited`] follows.
    pub async fn send_user_message(&self, text: &str) -> Result<(), Error> {
        self.send_user_message_with_images(text, &[]).await
    }

    pub async fn send_user_message_with_images(
        &self,
        text: &str,
        images: &[Image],
    ) -> Result<(), Error> {
        let shared = self.shared();
        let mut prompt = vec![json!({"type": "text", "text": text})];
        prompt.extend(images.iter().map(|image| {
            json!({
                "type": "image",
                "mimeType": image.mime_type,
                "data": STANDARD.encode(&image.data),
            })
        }));
        let session_id = {
            let mut state = lock(&shared.state);
            if shared.closing.load(Ordering::SeqCst) {
                return Err(Error::Closed);
            }
            if !images.is_empty() && !state.images {
                return Err(Error::ImagesUnsupported);
            }
            if state.turn.is_some() {
                return Err(Error::Busy);
            }
            let id = state.session_id.clone().ok_or(Error::Closed)?;
            state.turn = Some(Turn {
                started: false,
                interrupting: false,
            });
            id
        };
        let params = json!({"sessionId": session_id, "prompt": prompt});
        let sent = shared.request("session/prompt", params, Waiter::Prompt);
        if sent.is_err() {
            lock(&shared.state).turn = None;
        }
        sent
    }

    /// Select a `provider/model`; applies from the next message. The efforts on
    /// offer change with it: the returned [`Config`] has them.
    pub async fn set_model(&self, model: &str) -> Result<Config, Error> {
        self.select(|s| s.model.clone(), "model", model).await
    }

    /// `None` or `default` is the model's default.
    pub async fn set_effort(&self, effort: Option<&str>) -> Result<Config, Error> {
        let effort = effort.unwrap_or("default");
        self.select(|s| s.effort.clone(), "effort", effort).await
    }

    pub async fn set_agent(&self, agent: &str) -> Result<Config, Error> {
        self.select(|s| s.agent.clone(), "mode", agent).await
    }

    async fn select(
        &self,
        id: impl FnOnce(&Selectors) -> Option<String>,
        fallback: &str,
        value: &str,
    ) -> Result<Config, Error> {
        let shared = self.shared();
        let params = {
            let state = lock(&shared.state);
            json!({
                "sessionId": state.session_id,
                "configId": id(&state.selectors).unwrap_or_else(|| fallback.to_owned()),
                "value": value,
            })
        };
        shared
            .call("session/set_config_option", params, Waiter::Configure)
            .await?;
        Ok(self.config())
    }

    /// With [`PermissionDecision::Deny`], `interrupt: true` also stops the turn.
    pub async fn respond_permission(
        &self,
        request_id: &str,
        decision: PermissionDecision,
    ) -> Result<(), Error> {
        let shared = self.shared();
        let (rpc_id, outcome) = {
            let mut pending = lock(&shared.pending);
            let request = pending
                .get(request_id)
                .ok_or_else(|| Error::UnknownRequest(request_id.to_owned()))?;
            let outcome = decision
                .outcome(&request.options)
                .ok_or_else(|| Error::NoSuchOption(request_id.to_owned()))?;
            let rpc_id = request.rpc_id.clone();
            pending.remove(request_id);
            (rpc_id, outcome)
        };
        shared.respond(&rpc_id, json!({"outcome": outcome}))?;
        if let PermissionDecision::Deny {
            interrupt: true, ..
        } = decision
        {
            self.interrupt().await?;
        }
        Ok(())
    }

    /// Stop the running turn. It ends with a [`Event::TurnEnd`] for which
    /// `interrupted()` is true, and pending permission requests are cancelled.
    pub async fn interrupt(&self) -> Result<(), Error> {
        let shared = self.shared();
        let session_id = {
            let mut state = lock(&shared.state);
            if let Some(turn) = &mut state.turn {
                turn.interrupting = true;
            }
            state.session_id.clone().ok_or(Error::Closed)?
        };
        let (written, delivered) = oneshot::channel();
        shared.queue(
            json!({
                "jsonrpc": "2.0",
                "method": "session/cancel",
                "params": {"sessionId": session_id},
            }),
            Some(written),
        )?;
        // The reader cancels the pending requests, after the notification.
        shared.interrupt.notify_one();
        let shared = self.inner.shared.clone();
        tokio::spawn(async move {
            // A dropped sender means the session is ending anyway.
            if timeout(INTERRUPT_TIMEOUT, delivered).await.is_err() {
                shared.give_up();
            }
        });
        Ok(())
    }

    /// Deny what is pending, let the current turn finish, close the session and
    /// exit; after 30 seconds the process tree is killed. The session stays
    /// resumable (OpenCode deletes one that never got a message).
    /// [`Event::Exited`] follows.
    pub async fn close(&self) {
        {
            // Not between `send` checking and recording its turn.
            let _state = lock(&self.shared().state);
            self.shared().closing.store(true, Ordering::SeqCst);
        }
        self.shared().close.notify_one();
    }

    /// Kill the process tree without waiting for the turn. Prefer `close`.
    pub fn kill(&self) {
        self.shared().kill.notify_one();
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

struct Reader {
    shared: Arc<Shared>,
    tx: mpsc::UnboundedSender<Event>,
    translator: Translator,
    group: GroupGuard,
    /// Groups of opencode's descendants, noted while it was still their parent.
    tool_groups: Vec<i32>,
    /// Set while waiting for `session/close` to be answered.
    stdin_deadline: Option<Instant>,
    writer: tokio::task::JoinHandle<()>,
    /// Removed when the process is gone.
    _instructions: Option<InstructionFile>,
}

impl Reader {
    async fn run(
        mut self,
        mut child: Child,
        stdout: ChildStdout,
        stderr: tokio::task::JoinHandle<String>,
    ) {
        // Split on bytes: invalid UTF-8 must not stop the reading.
        let mut lines = BufReader::new(stdout).split(b'\n');
        let mut deadline = None;
        let mut shutting_down = false;
        loop {
            // Once closing and idle: close the session, then stdin.
            if deadline.is_some() && !shutting_down && lock(&self.shared.state).turn.is_none() {
                shutting_down = true;
                self.shut_down(&child).await;
            }
            let stdin_deadline = self.stdin_deadline;
            tokio::select! {
                line = lines.next_segment() => match line {
                    Ok(Some(line)) => self.handle(&line),
                    Ok(None) => {
                        if timeout(Duration::from_secs(2), child.wait()).await.is_err() {
                            self.terminate(&mut child).await;
                        }
                        break;
                    }
                    Err(error) => {
                        self.emit(Event::Error {
                            kind: Some("io".into()),
                            message: error.to_string(),
                        });
                        self.terminate(&mut child).await;
                        break;
                    }
                },
                _ = child.wait() => {
                    // A grandchild may still hold the pipe; drain, then stop.
                    while let Ok(Ok(Some(line))) =
                        timeout(Duration::from_secs(1), lines.next_segment()).await
                    {
                        self.handle(&line);
                    }
                    break;
                }
                () = self.shared.close.notified(), if deadline.is_none() => {
                    deadline = Some(Instant::now() + CLOSE_TIMEOUT);
                    self.reject_pending();
                }
                () = sleep_until(deadline.unwrap_or_else(Instant::now)), if deadline.is_some() => {
                    self.terminate(&mut child).await;
                    break;
                }
                () = sleep_until(stdin_deadline.unwrap_or_else(Instant::now)),
                    if stdin_deadline.is_some() =>
                {
                    self.stdin_deadline = None;
                    self.shared.close_stdin();
                }
                () = self.shared.interrupt.notified() => self.cancel_pending(true, true),
                () = self.shared.kill.notified() => {
                    self.terminate(&mut child).await;
                    break;
                }
                () = self.tx.closed() => {
                    self.terminate(&mut child).await;
                    break;
                }
            }
        }
        let code = child.wait().await.ok().and_then(|status| status.code());
        // Whatever is left of what opencode started.
        process::kill_groups(&self.tool_groups);
        self.group.kill();
        self.shared.closing.store(true, Ordering::SeqCst);
        self.shared.close_stdin();
        // Fails the calls still waiting.
        lock(&self.shared.waiting).clear();
        // It holds an event sender, and stdin if it is stuck.
        self.writer.abort();
        let _ = (&mut self.writer).await;
        let stderr = match timeout(Duration::from_secs(2), stderr).await {
            Ok(Ok(text)) => text,
            _ => String::new(),
        };
        self.cancel_pending(false, true);
        let Self {
            tx,
            _instructions: instructions,
            ..
        } = self;
        drop(instructions);
        // A dropped receiver needs no news.
        let _ = tx.send(Event::Exited { code, stderr });
    }

    fn emit(&self, event: Event) {
        // A dropped receiver is handled by the `closed` branch above.
        let _ = self.tx.send(event);
    }

    /// Drop the pending permission requests, answering them `cancelled`.
    /// `children` includes those of subagents.
    fn cancel_pending(&self, answer: bool, children: bool) {
        let pending: Vec<_> = lock(&self.shared.pending)
            .extract_if(|_, request| children || !request.child)
            .collect();
        for (request_id, request) in pending {
            if answer {
                // Fails only when the process is gone or not reading.
                let _ = self
                    .shared
                    .respond(&request.rpc_id, json!({"outcome": cancelled()}));
            }
            self.emit(Event::PermissionCancelled { request_id });
        }
    }

    /// Deny the pending requests, so that the turn can finish.
    fn reject_pending(&self) {
        let pending: Vec<_> = lock(&self.shared.pending).drain().collect();
        for (request_id, request) in pending {
            self.reject(&request.rpc_id, &request.options);
            self.emit(Event::PermissionCancelled { request_id });
        }
    }

    fn reject(&self, rpc_id: &Value, options: &[PermissionOption]) {
        let outcome = PermissionDecision::deny("closing")
            .outcome(options)
            .unwrap_or_else(cancelled);
        // Fails only when the process is gone or not reading.
        let _ = self.shared.respond(rpc_id, json!({"outcome": outcome}));
    }

    async fn shut_down(&mut self, child: &Child) {
        if let Some(pid) = child.id() {
            self.tool_groups = process::tree_groups(pid).await;
        }
        let session_id = lock(&self.shared.state).session_id.clone();
        let sent = session_id.is_some_and(|id| {
            self.shared
                .request("session/close", json!({"sessionId": id}), Waiter::Close)
                .is_ok()
        });
        if sent {
            self.stdin_deadline = Some(Instant::now() + SESSION_CLOSE_TIMEOUT);
        } else {
            self.shared.close_stdin();
        }
    }

    /// Cancel what is pending, then end opencode and everything it started. Its
    /// server and shell tools run in process groups of their own, so they are
    /// looked up while opencode is still their parent.
    async fn terminate(&mut self, child: &mut Child) {
        if let Some(pid) = child.id() {
            self.tool_groups = process::tree_groups(pid).await;
        }
        self.shared.closing.store(true, Ordering::SeqCst);
        self.cancel_pending(true, true);
        self.shared.close_stdin();
        // Time to read the answers and exit on the closed stdin (none if it
        // stopped reading), then SIGTERM, then SIGKILL for the rest.
        let (read_grace, exit_grace) = if self.shared.wedged.load(Ordering::SeqCst) {
            (Duration::ZERO, Duration::from_millis(500))
        } else {
            (Duration::from_millis(500), Duration::from_secs(2))
        };
        if timeout(read_grace, child.wait()).await.is_err() {
            self.group.terminate();
            let _ = timeout(exit_grace, child.wait()).await;
        }
        process::kill_groups(&self.tool_groups);
        self.group.kill();
        let _ = child.start_kill();
    }

    fn handle(&mut self, line: &[u8]) {
        let line = String::from_utf8_lossy(line);
        let Ok(value) = serde_json::from_str::<Value>(&line) else {
            if !line.trim().is_empty() {
                self.emit(Event::Error {
                    kind: Some("unparsed".into()),
                    message: line.into_owned(),
                });
            }
            return;
        };
        match (value["method"].as_str(), value.get("id")) {
            (Some(method), Some(id)) => self.agent_request(method, id.clone(), &value),
            (Some("session/update"), None) => self.update(&value["params"]),
            (Some("$/cancel_request"), None) => self.cancel_request(&value["params"]["requestId"]),
            (None, Some(_)) => self.response(value),
            _ => self.emit(Event::Unknown(value)),
        }
    }

    fn agent_request(&mut self, method: &str, rpc_id: Value, value: &Value) {
        if method != "session/request_permission" {
            // Leaving it unanswered would hang the agent.
            let _ = self
                .shared
                .respond_error(&rpc_id, METHOD_NOT_FOUND, "unsupported");
            return self.emit(Event::Unknown(value.clone()));
        }
        let request_id = request_key(&rpc_id);
        let (request, events) = self.translator.permission(request_id, &value["params"]);
        let interrupting = lock(&self.shared.state)
            .turn
            .as_ref()
            .is_some_and(|t| t.interrupting);
        // The tool is announced even when the request is answered here.
        self.start_turn();
        for event in events {
            self.emit(event);
        }
        if self.shared.closing.load(Ordering::SeqCst) {
            return self.reject(&rpc_id, &request.options);
        }
        if interrupting {
            let _ = self
                .shared
                .respond(&rpc_id, json!({"outcome": cancelled()}));
            return;
        }
        lock(&self.shared.pending).insert(
            request.request_id.clone(),
            Pending {
                rpc_id,
                child: request.parent.is_some(),
                options: request.options.clone(),
            },
        );
        self.emit(Event::PermissionRequest(request));
    }

    /// OpenCode withdrew one of its requests.
    fn cancel_request(&self, id: &Value) {
        let request_id = request_key(id);
        if lock(&self.shared.pending).remove(&request_id).is_some() {
            // -32800: request cancelled.
            let _ = self.shared.respond_error(id, -32800, "cancelled");
            self.emit(Event::PermissionCancelled { request_id });
        }
    }

    fn update(&mut self, params: &Value) {
        let update = &params["update"];
        let (ours, replaying) = {
            let state = lock(&self.shared.state);
            let named = params["sessionId"].as_str();
            (
                state.session_id.is_none() || state.session_id.as_deref() == named,
                state.replaying,
            )
        };
        if !ours {
            return self.emit(Event::Unknown(params.clone()));
        }
        match update["sessionUpdate"].as_str() {
            Some("config_option_update") => return self.configured(&update["configOptions"]),
            Some("available_commands_update") => {}
            // The history of a loaded session is the caller's already.
            _ if replaying => return,
            Some("agent_message_chunk" | "agent_thought_chunk" | "tool_call") => {
                self.start_turn();
            }
            Some("tool_call_update" | "usage_update") => self.start_turn(),
            _ => {}
        }
        for event in self.translator.update(update) {
            self.emit(event);
        }
    }

    /// Announce the turn the first time OpenCode shows it is working on it.
    fn start_turn(&self) {
        let event = {
            let mut state = lock(&self.shared.state);
            let Some(turn) = state.turn.as_mut().filter(|t| !t.started) else {
                return;
            };
            turn.started = true;
            let config = &state.selectors.config;
            Event::TurnStart {
                session_id: state.session_id.clone().unwrap_or_default(),
                model: config.model.clone(),
                effort: config.effort.clone(),
                agent: config.agent.clone(),
            }
        };
        self.emit(event);
    }

    /// Take over a new `configOptions` list and tell the caller if it differs.
    fn configured(&self, options: &Value) {
        let found = selectors(options);
        let changed = {
            let mut state = lock(&self.shared.state);
            let changed = state.selectors.config != found.config;
            state.selectors = found.clone();
            changed && state.session_id.is_some()
        };
        if changed {
            self.emit(Event::Config(found.config));
        }
    }

    fn response(&mut self, mut value: Value) {
        let waiter = value["id"]
            .as_u64()
            .and_then(|id| lock(&self.shared.waiting).remove(&id));
        let Some(waiter) = waiter else {
            return self.emit(Event::Unknown(value));
        };
        let result = match value.get("error") {
            Some(error) => Err(RpcError::parse(error)),
            None => Ok(value["result"].take()),
        };
        match waiter {
            // A dropped receiver means `spawn` or the caller gave up.
            Waiter::Plain(reply) => drop(reply.send(result)),
            Waiter::Open(resumed, reply) => {
                if let Ok(result) = &result {
                    self.opened(resumed, result);
                }
                lock(&self.shared.state).replaying = false;
                drop(reply.send(result));
            }
            Waiter::Configure(reply) => {
                if let Ok(result) = &result
                    && result["configOptions"].is_array()
                {
                    self.configured(&result["configOptions"]);
                }
                drop(reply.send(result));
            }
            Waiter::Prompt => self.prompt_ended(result),
            Waiter::Close => {
                self.stdin_deadline = None;
                self.shared.close_stdin();
            }
        }
    }

    fn opened(&self, resumed: Option<String>, result: &Value) {
        let Some(session_id) = resumed.or_else(|| result["sessionId"].as_str().map(str::to_owned))
        else {
            return;
        };
        let ready = {
            let mut state = lock(&self.shared.state);
            if result["configOptions"].is_array() {
                state.selectors = selectors(&result["configOptions"]);
            }
            state.session_id = Some(session_id.clone());
            Event::Ready {
                session_id,
                version: state.version.clone(),
                images: state.images,
                config: state.selectors.config.clone(),
            }
        };
        self.emit(ready);
    }

    fn prompt_ended(&mut self, result: Result<Value, RpcError>) {
        if result.is_ok() {
            self.start_turn();
        }
        let (session_id, interrupting) = {
            let state = lock(&self.shared.state);
            (
                state.session_id.clone().unwrap_or_default(),
                state.turn.as_ref().is_some_and(|t| t.interrupting),
            )
        };
        // Nothing the main agent asked in this turn can be approved any more.
        self.cancel_pending(true, false);
        for event in self.translator.end_turn() {
            self.emit(event);
        }
        let mut end = TurnEnd {
            session_id,
            total_cost_usd: self.translator.cost_usd,
            ..TurnEnd::default()
        };
        match result {
            Ok(result) => {
                end.subtype = result["stopReason"]
                    .as_str()
                    .unwrap_or("end_turn")
                    .to_owned();
                end.usage = usage(&result["usage"]);
                if !matches!(end.subtype.as_str(), "end_turn" | "cancelled") {
                    end.is_error = true;
                    end.result = Some(format!("the turn stopped: {}", end.subtype));
                }
            }
            // Cancelling may also be answered with an error.
            Err(_) if interrupting => end.subtype = "cancelled".into(),
            Err(error) => {
                self.emit(Event::Error {
                    kind: error.kind(),
                    message: error.message.clone(),
                });
                end.subtype = "error".into();
                end.is_error = true;
                end.result = Some(error.message.clone());
                end.errors = vec![error.message];
            }
        }
        if end.subtype == "cancelled" {
            end.terminal_reason = Some("aborted".into());
        }
        // Free before the news, so the next message can be sent at once.
        lock(&self.shared.state).turn = None;
        self.emit(Event::TurnEnd(end));
    }
}

fn request_key(id: &Value) -> String {
    id.as_str().map_or_else(|| id.to_string(), str::to_owned)
}

fn usage(value: &Value) -> Option<TokenUsage> {
    value.is_object().then(|| {
        let count = |key: &str| value[key].as_u64().unwrap_or(0);
        TokenUsage {
            input_tokens: count("inputTokens"),
            output_tokens: count("outputTokens"),
            total_tokens: count("totalTokens"),
        }
    })
}
