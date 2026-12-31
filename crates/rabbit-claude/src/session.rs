use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::path::{Path, PathBuf};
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

use crate::event::{Event, PermissionRequest, parse_value};
use crate::gate::{self, Verdict};
use crate::process::{self, GroupGuard, ModeFile};

/// Set by a surrounding Claude Code session; inherited, they would make the
/// child behave as a nested one.
const NESTING_VARS: &[&str] = &[
    "CLAUDECODE",
    "CLAUDE_AGENT_SDK_VERSION",
    "CLAUDE_CODE_CHILD_NOTES_DIR",
    "CLAUDE_CODE_CHILD_SESSION",
    "CLAUDE_CODE_ENTRYPOINT",
    "CLAUDE_CODE_EXECPATH",
    "CLAUDE_CODE_MESSAGING_SOCKET",
    "CLAUDE_CODE_MESSAGING_TOKEN",
    "CLAUDE_CODE_SESSION_ATTENDED",
    "CLAUDE_CODE_SESSION_ID",
    "CLAUDE_CODE_STARTER_READS_FOLDER_SETTINGS",
    "CLAUDE_CODE_TASK_LIST_ID",
    "CLAUDE_EFFORT",
    "CLAUDE_PID",
];

const STDERR_LIMIT: usize = 8 * 1024;
const HANDSHAKE_ID: &str = "rabbit-0";
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(60);
/// How long `close` lets the running turn finish before killing the process.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(30);
const CLOSING: &str = "the session is closing";
/// Writes are queued; a full queue or a write this slow means `claude` stopped
/// reading, and it is killed.
const WRITE_QUEUE: usize = 256;
const WRITE_TIMEOUT: Duration = Duration::from_secs(5);
/// An interrupt that cannot be delivered this fast ends the process instead.
const INTERRUPT_TIMEOUT: Duration = Duration::from_millis(1500);

pub type Events = mpsc::UnboundedReceiver<Event>;

#[derive(Debug, Clone)]
pub struct SessionOptions {
    pub program: PathBuf,
    pub cwd: PathBuf,
    /// Mode instructions, passed to `--append-system-prompt-file`.
    pub mode_file: Option<PathBuf>,
    /// Mode instructions as text, applied byte for byte through a private
    /// temporary file that lives as long as the process. Wins over `mode_file`.
    pub mode_text: Option<String>,
    /// Session id from [`Event::Init`] of an earlier process.
    pub resume: Option<String>,
    pub model: Option<String>,
    /// Passed to `--effort`; `None` leaves the CLI's default. The CLI ignores a
    /// value it does not know: see [`Session::request_settings`].
    pub effort: Option<String>,
    /// `None` leaves the user's own setting in charge.
    pub permission_mode: Option<String>,
    /// Start with the write gate on. See [`Session::set_write_gate`].
    pub write_gate: Option<PathBuf>,
    pub extra_args: Vec<String>,
    /// Set by [`SessionOptions::review_edits`].
    edit_review: Option<mpsc::UnboundedSender<FileEdit>>,
}

impl SessionOptions {
    pub fn new(cwd: impl Into<PathBuf>) -> Self {
        Self {
            program: "claude".into(),
            cwd: cwd.into(),
            mode_file: None,
            mode_text: None,
            resume: None,
            model: None,
            effort: None,
            permission_mode: None,
            write_gate: None,
            extra_args: Vec::new(),
            edit_review: None,
        }
    }

    /// Judge every file-editing tool call before it happens, under any
    /// permission mode. Applies while the write gate is off (the gate decides
    /// by itself when on). Call before `spawn` and keep receiving: the tool
    /// waits for [`FileEdit::proceed`] or [`FileEdit::deny`]; dropping the
    /// `FileEdit` or the receiver denies. `Bash` writes are not seen.
    pub fn review_edits(&mut self) -> mpsc::UnboundedReceiver<FileEdit> {
        let (tx, rx) = mpsc::unbounded_channel();
        self.edit_review = Some(tx);
        rx
    }

    fn args(&self, mode_file: Option<&Path>) -> Vec<String> {
        let mut args: Vec<String> = [
            "-p",
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--verbose",
            "--include-partial-messages",
            "--forward-subagent-text",
            "--permission-prompt-tool",
            "stdio",
            // The default records the first system prompt and replays it on
            // resume, so a mode switch would not take effect.
            "--system-prompt-snapshot",
            "off",
        ]
        .map(String::from)
        .into();
        let mut flag = |name: &str, value: Option<String>| {
            if let Some(value) = value {
                args.extend([name.to_owned(), value]);
            }
        };
        flag(
            "--append-system-prompt-file",
            mode_file.map(|p| p.to_string_lossy().into_owned()),
        );
        flag("--resume", self.resume.clone());
        flag("--model", self.model.clone());
        flag("--effort", self.effort.clone());
        // A gated session never starts in a mode that skips prompts, whatever
        // the caller or the user's settings say. `plan` is stricter still.
        let permission_mode = match self.permission_mode.as_deref() {
            Some("plan") => Some("plan"),
            _ if self.write_gate.is_some() => Some("manual"),
            other => other,
        };
        flag("--permission-mode", permission_mode.map(String::from));
        args.extend(self.extra_args.iter().cloned());
        args
    }
}

#[derive(Debug)]
pub enum Error {
    NotADirectory(PathBuf),
    ModeFileMissing(PathBuf),
    Spawn(std::io::Error),
    Io(std::io::Error),
    /// The process has exited or `close` was called.
    Closed,
    /// No pending permission request with this id.
    UnknownRequest(String),
    /// The CLI did not accept the startup handshake, so the write gate could
    /// not be installed. Nothing is left running.
    Handshake(String),
    /// The write gate overruled an approval; the CLI was told "deny".
    Refused(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotADirectory(p) => write!(f, "not a directory: {}", p.display()),
            Self::ModeFileMissing(p) => write!(f, "mode file not found: {}", p.display()),
            Self::Spawn(e) => write!(f, "could not start claude: {e}"),
            Self::Io(e) => write!(f, "claude pipe error: {e}"),
            Self::Closed => write!(f, "session is closed"),
            Self::UnknownRequest(id) => write!(f, "no pending permission request {id}"),
            Self::Handshake(why) => write!(f, "claude did not start: {why}"),
            Self::Refused(why) => write!(f, "{why}"),
        }
    }
}

impl std::error::Error for Error {}

#[derive(Debug, Clone, PartialEq)]
pub enum PermissionDecision {
    Allow {
        /// `None` runs the tool with the input it asked for.
        updated_input: Option<Value>,
        /// Entries of `PermissionRequest::suggestions` to remember.
        updated_permissions: Vec<Value>,
    },
    Deny {
        message: String,
        /// Also stop the turn.
        interrupt: bool,
    },
}

impl PermissionDecision {
    pub fn allow() -> Self {
        Self::Allow {
            updated_input: None,
            updated_permissions: Vec::new(),
        }
    }

    pub fn deny(message: impl Into<String>) -> Self {
        Self::Deny {
            message: message.into(),
            interrupt: false,
        }
    }
}

/// An unanswered permission request.
struct Pending {
    tool: String,
    input: Value,
    /// Held `PreToolUse` hook rather than the CLI's own permission prompt.
    hook: bool,
    /// Waiting for a [`FileEdit`] answer, not for `respond_permission`.
    review: bool,
}

impl Pending {
    fn response(&self, decision: PermissionDecision) -> Value {
        match (self.hook, decision) {
            (
                true,
                PermissionDecision::Allow {
                    updated_input: input,
                    ..
                },
            ) => {
                let mut output = json!({
                    "hookEventName": "PreToolUse",
                    "permissionDecision": "allow",
                });
                if let Some(input) = input {
                    output["updatedInput"] = input;
                }
                json!({"hookSpecificOutput": output})
            }
            (true, PermissionDecision::Deny { message, .. }) => hook_deny(&message),
            (
                false,
                PermissionDecision::Allow {
                    updated_input,
                    updated_permissions,
                },
            ) => {
                let mut response = json!({
                    "behavior": "allow",
                    "updatedInput": updated_input.unwrap_or_else(|| self.input.clone()),
                });
                if !updated_permissions.is_empty() {
                    response["updatedPermissions"] = updated_permissions.into();
                }
                response
            }
            (false, PermissionDecision::Deny { message, interrupt }) => {
                json!({"behavior": "deny", "message": message, "interrupt": interrupt})
            }
        }
    }
}

fn hook_deny(reason: &str) -> Value {
    json!({"hookSpecificOutput": {
        "hookEventName": "PreToolUse",
        "permissionDecision": "deny",
        "permissionDecisionReason": reason,
    }})
}

/// A file-editing tool call waiting for the caller's judgement.
#[derive(Debug)]
pub struct FileEdit {
    pub tool_name: String,
    pub input: Value,
    pub tool_use_id: Option<String>,
    reply: oneshot::Sender<Option<String>>,
}

impl FileEdit {
    /// No objection: the CLI's normal permission flow continues, so the owner
    /// may still get a [`Event::PermissionRequest`].
    pub fn proceed(self) {
        // Fails only when the session is gone.
        let _ = self.reply.send(None);
    }

    /// Refuse; `reason` is shown to the model.
    pub fn deny(self, reason: impl Into<String>) {
        let _ = self.reply.send(Some(reason.into()));
    }
}

/// State the reader task and the handles both need.
struct Shared {
    cwd: PathBuf,
    write_gate: Mutex<Option<PathBuf>>,
    pending: Mutex<HashMap<String, Pending>>,
    /// Queue of the writer task, which owns stdin. `None` once closing it.
    out: Mutex<Option<mpsc::Sender<Line>>>,
    /// `claude` stopped reading: no grace for it to read anything.
    wedged: AtomicBool,
    next_id: AtomicU64,
    /// A user message has not had its `result` yet.
    busy: AtomicBool,
    closing: AtomicBool,
    close: Notify,
    kill: Notify,
}

impl Shared {
    fn verdict(&self, tool: &str, input: &Value) -> Verdict {
        match lock(&self.write_gate).as_deref() {
            Some(allowed) => gate::verdict(allowed, &self.cwd, tool, input),
            None => Verdict::Pass,
        }
    }

    /// Queue a line. Never blocks.
    fn write(&self, message: &Value) -> Result<(), Error> {
        self.queue(message, None)
    }

    fn queue(&self, message: &Value, written: Option<oneshot::Sender<()>>) -> Result<(), Error> {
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

    fn request(&self, request: Value, written: Option<oneshot::Sender<()>>) -> Result<(), Error> {
        let id = format!("rabbit-{}", self.next_id.fetch_add(1, Ordering::Relaxed));
        let message = json!({"type": "control_request", "request_id": id, "request": request});
        self.queue(&message, written)
    }

    fn reply(&self, request_id: &str, response: Value) -> Result<(), Error> {
        self.write(&json!({
            "type": "control_response",
            "response": {"subtype": "success", "request_id": request_id, "response": response},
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
}

struct Line {
    text: String,
    written: Option<oneshot::Sender<()>>,
}

/// The only place that may wait for `claude` to read.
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
                    message: "claude stopped reading its input".into(),
                });
                return shared.give_up();
            }
        }
    }
}

/// Owned by the handles only, so that dropping the last one is noticed.
struct Inner {
    shared: Arc<Shared>,
}

impl Drop for Inner {
    fn drop(&mut self) {
        self.shared.kill.notify_one();
    }
}

/// Handle to one `claude` process. Cheap to clone. Dropping every handle, or the
/// event receiver, denies what is pending and kills the process tree.
#[derive(Clone)]
pub struct Session {
    inner: Arc<Inner>,
}

impl Session {
    /// Start `claude` and wait until it has accepted the write gate hook.
    pub async fn spawn(options: SessionOptions) -> Result<(Self, Events), Error> {
        if !options.cwd.is_dir() {
            return Err(Error::NotADirectory(options.cwd));
        }
        let (mode_path, mode_guard) = match (&options.mode_text, &options.mode_file) {
            (Some(text), _) => {
                let file = ModeFile::create(text).map_err(Error::Io)?;
                (Some(file.path().to_owned()), Some(file))
            }
            (None, Some(mode)) => {
                let path = options.cwd.join(mode);
                if !path.is_file() {
                    return Err(Error::ModeFileMissing(path));
                }
                (Some(mode.clone()), None)
            }
            (None, None) => (None, None),
        };

        let mut command = Command::new(&options.program);
        command
            .args(options.args(mode_path.as_deref()))
            .current_dir(&options.cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0)
            .kill_on_drop(true);
        for var in NESTING_VARS {
            command.env_remove(var);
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
            cwd: options.cwd.clone(),
            write_gate: Mutex::new(options.write_gate),
            pending: Mutex::default(),
            out: Mutex::new(Some(out)),
            wedged: AtomicBool::new(false),
            next_id: AtomicU64::new(0),
            busy: AtomicBool::new(false),
            closing: AtomicBool::new(false),
            close: Notify::new(),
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
        let (accepted, handshake) = oneshot::channel();
        let writer = tokio::spawn(write_lines(stdin, lines, shared.clone(), tx.clone()));
        let reader = Reader {
            shared: shared.clone(),
            edit_review: options.edit_review,
            tx,
            handshake: Some(accepted),
            group,
            writer,
            _mode_file: mode_guard,
        };
        tokio::spawn(reader.run(child, stdout, stderr));
        let session = Self {
            inner: Arc::new(Inner {
                shared: shared.clone(),
            }),
        };

        // The handshake lists commands without a model call. The hook covers
        // every tool and is always registered, so the gate can be toggled.
        let sent = shared.request(
            json!({
                "subtype": "initialize",
                "hooks": {"PreToolUse": [{
                    "hookCallbackIds": [gate::CALLBACK_ID],
                    "timeout": gate::HOOK_TIMEOUT_SECS,
                }]},
            }),
            None,
        );
        let failure = match timeout(HANDSHAKE_TIMEOUT, handshake).await {
            Ok(Ok(Ok(()))) => match sent {
                Ok(()) => return Ok((session, events)),
                Err(error) => error.to_string(),
            },
            Ok(Ok(Err(why))) => why,
            Ok(Err(_)) => "it exited during startup".to_owned(),
            Err(_) => "no answer to the handshake".to_owned(),
        };

        // Fail closed: nothing may keep running without the hook.
        drop(session);
        let mut details = vec![failure];
        while let Some(event) = events.recv().await {
            match event {
                Event::TurnEnd(end) => details.extend(end.errors),
                Event::Exited { stderr, .. } if !stderr.trim().is_empty() => {
                    details.push(stderr.trim().to_owned());
                }
                _ => {}
            }
        }
        Err(Error::Handshake(details.join("; ")))
    }

    fn shared(&self) -> &Shared {
        &self.inner.shared
    }

    /// Send a user turn. Prefix with `/name ` to run a skill.
    ///
    /// Like every method that writes to `claude`, this only queues and never
    /// waits for the process. If it stops reading, it is killed and
    /// [`Event::Exited`] follows.
    pub async fn send_user_message(&self, text: &str) -> Result<(), Error> {
        self.send_user_message_with_images(text, &[]).await
    }

    /// [`Self::send_user_message`] with images, which go ahead of the text.
    /// With images the text may be empty.
    pub async fn send_user_message_with_images(
        &self,
        text: &str,
        images: &[Image],
    ) -> Result<(), Error> {
        if self.shared().closing.load(Ordering::SeqCst) {
            return Err(Error::Closed);
        }
        self.shared().busy.store(true, Ordering::SeqCst);
        self.shared().write(&json!({
            "type": "user",
            "message": {"role": "user", "content": content(text, images)},
            "parent_tool_use_id": null,
            "session_id": "",
        }))
    }

    /// Ask what the CLI actually runs with; answered by [`Event::Settings`].
    /// A CLI that does not know the request sends no such event.
    pub async fn request_settings(&self) -> Result<(), Error> {
        self.shared()
            .request(json!({"subtype": "get_settings"}), None)
    }

    /// Fails with [`Error::Refused`] when the write gate overrules an approval,
    /// for instance of a request issued before the gate was turned on. While the
    /// gate is on, `updated_permissions` are not passed on.
    pub async fn respond_permission(
        &self,
        request_id: &str,
        mut decision: PermissionDecision,
    ) -> Result<(), Error> {
        let pending = lock(&self.shared().pending)
            .remove(request_id)
            .ok_or_else(|| Error::UnknownRequest(request_id.to_owned()))?;
        let mut refused = None;
        if let PermissionDecision::Allow {
            updated_input,
            updated_permissions,
        } = &mut decision
        {
            let input = updated_input.as_ref().unwrap_or(&pending.input);
            if let Verdict::Refuse(why) = self.shared().verdict(&pending.tool, input) {
                decision = PermissionDecision::deny(why.clone());
                refused = Some(why);
            } else if self.write_gate().is_some() {
                updated_permissions.clear();
            }
        }
        let interrupt = pending.hook
            && matches!(
                decision,
                PermissionDecision::Deny {
                    interrupt: true,
                    ..
                }
            );
        self.shared()
            .reply(request_id, pending.response(decision))?;
        if interrupt {
            self.interrupt().await?;
        }
        refused.map_or(Ok(()), |why| Err(Error::Refused(why)))
    }

    /// Answer an `AskUserQuestion` request. Keys are question texts, values are
    /// option labels (comma-separated for multi-select) or free text.
    pub async fn answer_questions(
        &self,
        request_id: &str,
        answers: BTreeMap<String, String>,
    ) -> Result<(), Error> {
        let mut input = lock(&self.shared().pending)
            .get(request_id)
            .map(|pending| pending.input.clone())
            .ok_or_else(|| Error::UnknownRequest(request_id.to_owned()))?;
        input["answers"] = json!(answers);
        let decision = PermissionDecision::Allow {
            updated_input: Some(input),
            updated_permissions: Vec::new(),
        };
        self.respond_permission(request_id, decision).await
    }

    /// Stop the running turn. It ends with a [`Event::TurnEnd`] for which
    /// `interrupted()` is true.
    pub async fn interrupt(&self) -> Result<(), Error> {
        let (written, delivered) = oneshot::channel();
        self.shared()
            .request(json!({"subtype": "interrupt"}), Some(written))?;
        let shared = self.inner.shared.clone();
        tokio::spawn(async move {
            // A dropped sender means the session is ending anyway.
            if timeout(INTERRUPT_TIMEOUT, delivered).await.is_err() {
                shared.give_up();
            }
        });
        Ok(())
    }

    /// `Some(dir)`: until turned off, file-editing tools are refused outside
    /// `dir` (relative to the cwd or absolute), and every tool that is not
    /// read-only (Bash, MCP, ...) arrives as a permission request, whatever the
    /// permission mode or allow rules say. Applies from the next tool call.
    /// A session spawned with the gate runs in `manual` permission mode until it
    /// exits.
    pub fn set_write_gate(&self, dir: Option<PathBuf>) {
        *lock(&self.shared().write_gate) = dir;
    }

    pub fn write_gate(&self) -> Option<PathBuf> {
        lock(&self.shared().write_gate).clone()
    }

    /// Deny what is pending, let the current turn finish and exit; after 30
    /// seconds the process tree is killed. With the write gate on, the turn is
    /// interrupted. [`Event::Exited`] follows.
    pub async fn close(&self) {
        self.shared().closing.store(true, Ordering::SeqCst);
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
    edit_review: Option<mpsc::UnboundedSender<FileEdit>>,
    tx: mpsc::UnboundedSender<Event>,
    handshake: Option<oneshot::Sender<Result<(), String>>>,
    group: GroupGuard,
    writer: tokio::task::JoinHandle<()>,
    /// Removed when the process is gone.
    _mode_file: Option<ModeFile>,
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
        loop {
            tokio::select! {
                line = lines.next_segment() => match line {
                    Ok(Some(line)) => self.handle(&line).await,
                    Ok(None) => break,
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
                        self.handle(&line).await;
                    }
                    break;
                }
                () = self.shared.close.notified() => {
                    deadline = Some(Instant::now() + CLOSE_TIMEOUT);
                    self.begin_close();
                }
                () = sleep_until(deadline.unwrap_or_else(Instant::now)), if deadline.is_some() => {
                    self.terminate(&mut child).await;
                    break;
                }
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
        // Whatever is left of claude's own process group.
        self.group.kill();
        self.shared.closing.store(true, Ordering::SeqCst);
        self.shared.close_stdin();
        // It holds an event sender, and stdin if it is stuck.
        self.writer.abort();
        let _ = (&mut self.writer).await;
        let stderr = match timeout(Duration::from_secs(2), stderr).await {
            Ok(Ok(text)) => text,
            _ => String::new(),
        };
        self.cancel_pending();
        let Self {
            tx,
            _mode_file: mode_file,
            ..
        } = self;
        drop(mode_file);
        // A dropped receiver needs no news.
        let _ = tx.send(Event::Exited { code, stderr });
    }

    fn emit(&self, event: Event) {
        // A dropped receiver is handled by the `closed` branch above.
        let _ = self.tx.send(event);
    }

    fn cancel_pending(&self) {
        let pending: Vec<_> = lock(&self.shared.pending).drain().collect();
        for (request_id, request) in pending {
            if !request.review {
                self.emit(Event::PermissionCancelled { request_id });
            }
        }
    }

    fn deny_pending(&self) {
        let pending: Vec<_> = lock(&self.shared.pending).drain().collect();
        for (request_id, request) in pending {
            let response = request.response(PermissionDecision::deny(CLOSING));
            // Fails only when the process is gone or not reading.
            let _ = self.shared.reply(&request_id, response);
            if !request.review {
                self.emit(Event::PermissionCancelled { request_id });
            }
        }
    }

    fn begin_close(&self) {
        self.deny_pending();
        if lock(&self.shared.write_gate).is_some() {
            let _ = self.shared.request(json!({"subtype": "interrupt"}), None);
        }
        // Mid-turn, stdin stays open so that later requests can be denied.
        if !self.shared.busy.load(Ordering::SeqCst) {
            self.shared.close_stdin();
        }
    }

    /// Deny what is pending, then end claude and everything it started. Its
    /// shell tools run in process groups of their own, so they are looked up
    /// while claude is still their parent.
    async fn terminate(&self, child: &mut Child) {
        let groups = match child.id() {
            Some(pid) => process::tree_groups(pid).await,
            None => Vec::new(),
        };
        self.shared.closing.store(true, Ordering::SeqCst);
        self.deny_pending();
        self.shared.close_stdin();
        // Time to read the denials (none if it stopped reading), then SIGTERM
        // so claude ends its own tool processes, then SIGKILL for the rest.
        let (read_grace, exit_grace) = if self.shared.wedged.load(Ordering::SeqCst) {
            (Duration::ZERO, Duration::from_millis(500))
        } else {
            (Duration::from_millis(500), Duration::from_secs(2))
        };
        if timeout(read_grace, child.wait()).await.is_err() {
            self.group.terminate();
            let _ = timeout(exit_grace, child.wait()).await;
        }
        process::kill_groups(&groups);
        self.group.kill();
        let _ = child.start_kill();
    }

    async fn handle(&mut self, line: &[u8]) {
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
        match value["type"].as_str() {
            Some("control_request") => return self.control_request(value).await,
            Some("control_cancel_request") => {
                if let Some(id) = value["request_id"].as_str() {
                    lock(&self.shared.pending).remove(id);
                }
            }
            Some("control_response") => self.handshake_response(&value["response"]),
            Some("result") => {
                self.shared.busy.store(false, Ordering::SeqCst);
                if self.shared.closing.load(Ordering::SeqCst) {
                    self.shared.close_stdin();
                }
            }
            _ => {}
        }
        for event in parse_value(value) {
            self.emit(event);
        }
    }

    fn handshake_response(&mut self, response: &Value) {
        let id = response["request_id"].as_str();
        let ours = id == Some(HANDSHAKE_ID) || response["response"]["commands"].is_array();
        let outcome = match response["subtype"].as_str() {
            Some("success") if ours => Ok(()),
            Some("error") if id.is_none_or(|id| id == HANDSHAKE_ID) => Err(response["error"]
                .as_str()
                .unwrap_or("handshake refused")
                .to_owned()),
            _ => return,
        };
        if let Some(handshake) = self.handshake.take() {
            let _ = handshake.send(outcome);
        }
    }

    async fn control_request(&self, value: Value) {
        let id = value["request_id"].as_str().unwrap_or_default().to_owned();
        let request = &value["request"];
        let closing = self.shared.closing.load(Ordering::SeqCst);
        let sent = match request["subtype"].as_str() {
            Some("hook_callback") if request["callback_id"] == gate::CALLBACK_ID => {
                let hook = &request["input"];
                let tool = hook["tool_name"].as_str().unwrap_or_default();
                let input = &hook["tool_input"];
                let tool_use_id = hook["tool_use_id"]
                    .as_str()
                    .or_else(|| request["tool_use_id"].as_str())
                    .map(str::to_owned);
                let reviewer = self
                    .edit_review
                    .as_ref()
                    .filter(|_| gate::is_edit(tool) && lock(&self.shared.write_gate).is_none());
                match self.shared.verdict(tool, input) {
                    Verdict::Refuse(why) => self.shared.reply(&id, hook_deny(&why)),
                    Verdict::AskOwner if closing => self.shared.reply(&id, hook_deny(CLOSING)),
                    Verdict::AskOwner => {
                        self.ask_owner(PermissionRequest {
                            request_id: id,
                            tool_name: tool.to_owned(),
                            display_name: None,
                            description: input["description"].as_str().map(str::to_owned),
                            input: input.clone(),
                            tool_use_id,
                            suggestions: Vec::new(),
                        });
                        Ok(())
                    }
                    Verdict::Pass => match reviewer {
                        Some(_) if closing => self.shared.reply(&id, hook_deny(CLOSING)),
                        Some(reviewer) => {
                            self.review(reviewer, id, tool, input.clone(), tool_use_id);
                            Ok(())
                        }
                        None => self.shared.reply(&id, json!({})),
                    },
                }
            }
            Some("can_use_tool") => {
                let tool = request["tool_name"].as_str().unwrap_or_default();
                let refusal = match self.shared.verdict(tool, &request["input"]) {
                    Verdict::Refuse(why) => Some(why),
                    _ => closing.then(|| CLOSING.to_owned()),
                };
                if let Some(why) = refusal {
                    self.shared
                        .reply(&id, json!({"behavior": "deny", "message": why}))
                } else {
                    for event in parse_value(value) {
                        if let Event::PermissionRequest(request) = &event {
                            lock(&self.shared.pending).insert(
                                request.request_id.clone(),
                                Pending {
                                    tool: request.tool_name.clone(),
                                    input: request.input.clone(),
                                    hook: false,
                                    review: false,
                                },
                            );
                        }
                        self.emit(event);
                    }
                    Ok(())
                }
            }
            _ => {
                // Leaving it unanswered would hang the CLI.
                self.emit(Event::Unknown(value.clone()));
                self.shared.write(&json!({
                    "type": "control_response",
                    "response": {"subtype": "error", "request_id": id, "error": "unsupported"},
                }))
            }
        };
        if let Err(error) = sent {
            self.emit(Event::Error {
                kind: Some("io".into()),
                message: error.to_string(),
            });
        }
    }

    /// Hold the hook until the caller has judged the edit, without stalling
    /// the reader.
    fn review(
        &self,
        reviewer: &mpsc::UnboundedSender<FileEdit>,
        id: String,
        tool: &str,
        input: Value,
        tool_use_id: Option<String>,
    ) {
        let (reply, answer) = oneshot::channel();
        lock(&self.shared.pending).insert(
            id.clone(),
            Pending {
                tool: tool.to_owned(),
                input: input.clone(),
                hook: true,
                review: true,
            },
        );
        // A closed channel drops the edit, and with it `reply`: denied below.
        let _ = reviewer.send(FileEdit {
            tool_name: tool.to_owned(),
            input,
            tool_use_id,
            reply,
        });
        let shared = self.shared.clone();
        tokio::spawn(async move {
            let refusal = answer
                .await
                .unwrap_or_else(|_| Some("the edit was not reviewed".to_owned()));
            // Gone when cancelled or denied by closing.
            let Some(pending) = lock(&shared.pending).remove(&id) else {
                return;
            };
            // The caller may have turned the gate on meanwhile.
            let refusal = refusal.or_else(|| match shared.verdict(&pending.tool, &pending.input) {
                Verdict::Refuse(why) => Some(why),
                _ => None,
            });
            let response = refusal.map_or_else(|| json!({}), |why| hook_deny(&why));
            // Fails only when the process is already gone.
            let _ = shared.reply(&id, response);
        });
    }

    fn ask_owner(&self, request: PermissionRequest) {
        lock(&self.shared.pending).insert(
            request.request_id.clone(),
            Pending {
                tool: request.tool_name.clone(),
                input: request.input.clone(),
                hook: true,
                review: false,
            },
        );
        self.emit(Event::PermissionRequest(request));
    }
}

/// An image of a user turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Image {
    /// e.g. `image/png`.
    pub mime_type: String,
    pub data: Vec<u8>,
}

/// A plain string without images, as the CLI has always had it.
fn content(text: &str, images: &[Image]) -> Value {
    if images.is_empty() {
        return json!(text);
    }
    let mut blocks: Vec<Value> = images
        .iter()
        .map(|image| {
            let data = STANDARD.encode(&image.data);
            let source = json!({"type": "base64", "media_type": image.mime_type, "data": data});
            json!({"type": "image", "source": source})
        })
        .collect();
    // The API refuses a blank text block.
    if !text.trim().is_empty() {
        blocks.push(json!({"type": "text", "text": text}));
    }
    Value::Array(blocks)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mode_switch_args() {
        let mut options = SessionOptions::new("/work");
        options.mode_file = Some("/modes/deck.md".into());
        options.resume = Some("abc".into());
        let args = options.args(options.mode_file.as_deref()).join(" ");
        assert!(args.contains("--system-prompt-snapshot off"));
        assert!(args.contains("--append-system-prompt-file /modes/deck.md"));
        assert!(args.contains("--resume abc"));
        assert!(!args.contains("--bare") && !args.contains("--dangerously"));
        assert!(!args.contains("--model") && !args.contains("--permission-mode"));
        assert!(!args.contains("--effort"));
        options.effort = Some("xhigh".into());
        let args = options.args(None).join(" ");
        assert!(args.contains("--effort xhigh"));
    }

    #[test]
    fn a_gated_session_never_starts_without_prompts() {
        let mode = |requested: Option<&str>| {
            let mut options = SessionOptions::new("/work");
            options.write_gate = Some("mock".into());
            options.permission_mode = requested.map(String::from);
            let args = options.args(None);
            let at = args.iter().position(|a| a == "--permission-mode").unwrap();
            args[at + 1].clone()
        };
        for requested in [
            None,
            Some("auto"),
            Some("bypassPermissions"),
            Some("acceptEdits"),
        ] {
            assert_eq!(mode(requested), "manual");
        }
        assert_eq!(mode(Some("plan")), "plan");
    }

    #[tokio::test]
    async fn missing_mode_file_blocks_the_start() {
        let mut options = SessionOptions::new(std::env::temp_dir());
        options.mode_file = Some("/nonexistent/SKILL.md".into());
        assert!(matches!(
            Session::spawn(options).await,
            Err(Error::ModeFileMissing(_))
        ));
    }
}
