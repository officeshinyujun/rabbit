//! Wire contract between `rabbitd` and its clients (macOS egui app now, the
//! wasm web client later). Pure serde data: no IO, no runtime.
//!
//! # Transport
//!
//! One WebSocket per client per environment (one environment = one rabbitd on
//! one machine). Every text frame is exactly one JSON-encoded
//! [`ClientMessage`] or [`ServerMessage`]. Keepalive uses WebSocket ping
//! frames, not protocol messages. Device authentication happens at the HTTP
//! upgrade (see [`RemoteAccess`]'s module); the server still authorizes every
//! request. A client talking to several machines holds one connection each,
//! and every id is scoped to its [`EnvironmentInfo`].
//!
//! # Versioning
//!
//! The first client frame is [`ClientMessage::Hello`] carrying
//! [`PROTOCOL_VERSION`]. If the server speaks a different version it answers
//! [`ServerMessage::Failure`] with [`ErrorCode::IncompatibleVersion`] and
//! closes. Bump the version for anything an older peer cannot parse (new enum
//! variant, removed or renamed field). Adding a field with `#[serde(default)]`
//! does not bump it: unknown fields are ignored on both sides.
//!
//! # Ordering
//!
//! The server is the only source of truth; clients render server state and
//! never guess. Every state change is an [`Event`] wrapped in
//! [`ServerMessage::Event`] with a `seq` that is gapless and strictly
//! increasing across the whole daemon within one [`Epoch`]. Events are
//! full-replacement upserts (`*Updated`, `ItemAdded`) except
//! [`Event::TextDelta`], which appends. Requests are answered by
//! [`ServerMessage::Reply`] or [`ServerMessage::Failure`] with the request's
//! id; replies carry no state of their own, and a reply is always sent after
//! the events its request caused.
//!
//! Timelines are not in the snapshot. [`Request::GetTimeline`] returns items
//! as of `as_of_seq`; the client then applies that session's events with
//! `seq > as_of_seq` and drops older ones.
//!
//! # Reconnect
//!
//! A client remembers the epoch and the last `seq` it applied and sends them
//! as [`Hello::resume`]. If the epoch matches and the server still holds
//! every later event, [`Welcome::start`] is [`Start::Replay`] and those events
//! follow in order. Otherwise it is [`Start::Snapshot`]: the client discards
//! all state for this environment, including loaded timelines, and rebuilds
//! from the snapshot. A seq gap on a live connection means reconnect.
//! Open approvals and questions live in the timeline, so they survive
//! reconnects and can be answered from any device.
//!
//! # Terminals
//!
//! Project terminals are not part of the event stream: no `seq`, nothing in
//! the snapshot, nothing replayed on resume. A connection is *attached* to the
//! terminals it opened ([`Request::TerminalOpen`]) or attached to
//! ([`Request::TerminalAttach`]) and only those send it
//! [`ServerMessage::TerminalOutput`] and, last,
//! [`ServerMessage::TerminalExited`]. Both follow the reply to the request that
//! attached; otherwise they are unordered relative to events and replies.
//! Attachments end with the connection, the terminals do not: after every
//! `Welcome`, [`Request::ListTerminals`] and attach again.
//!
//! On [`Reply::TerminalAttached`] a client resets its screen, feeds it the
//! scrollback and then the output that follows; output for that terminal that
//! arrived before the reply is already in the scrollback. Scrollback and output
//! are raw bytes cut at arbitrary points (inside a UTF-8 character or an escape
//! sequence), so feed them to a streaming decoder.

mod hangul;
mod remote;
mod types;

pub use hangul::compose_hangul;
pub use remote::*;
pub use types::*;

use serde::{Deserialize, Serialize};

/// See the crate docs, "Versioning".
pub const PROTOCOL_VERSION: u32 = 8;

/// Images one message may carry.
pub const MAX_IMAGES: usize = 6;
/// One image as uploaded. Base64 of it fits the socket's 4 MiB frame; the
/// client scales and recompresses to get under it.
pub const MAX_IMAGE_BYTES: usize = 2_500_000;

/// Position in the daemon-wide event stream.
pub type Seq = u64;

/// Client-chosen, unique per connection; echoed in the reply.
pub type RequestId = u64;

// ---------------------------------------------------------------------------
// Envelopes
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientMessage {
    /// Must be the first frame.
    Hello(Hello),
    Request { id: RequestId, request: Request },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hello {
    pub protocol_version: u32,
    pub resume: Option<ResumeFrom>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResumeFrom {
    pub epoch: Epoch,
    /// Last seq the client applied.
    pub seq: Seq,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerMessage {
    /// Answer to `Hello`.
    Welcome(Welcome),
    Event { seq: Seq, event: Event },
    Reply { id: RequestId, reply: Reply },
    /// `id` is `None` when the failure is not tied to a request (bad `Hello`,
    /// unparsable frame).
    Failure { id: Option<RequestId>, error: ProtocolError },
    /// Bytes a terminal this connection is attached to printed. `skipped` bytes
    /// before them were dropped because the client fell too far behind.
    TerminalOutput {
        terminal_id: TerminalId,
        data: TerminalBytes,
        skipped: u64,
    },
    /// The shell is gone and all its output was sent; the attachment ends.
    TerminalExited {
        terminal_id: TerminalId,
        exit: TerminalExit,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Welcome {
    pub protocol_version: u32,
    pub environment: EnvironmentInfo,
    pub epoch: Epoch,
    pub start: Start,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Start {
    /// Events after the client's `ResumeFrom::seq` follow.
    Replay,
    /// Full state as of `seq`; events after it follow.
    Snapshot { seq: Seq, snapshot: Snapshot },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snapshot {
    pub harnesses: Vec<HarnessInfo>,
    pub projects: Vec<Project>,
    pub sessions: Vec<SessionSummary>,
}

// ---------------------------------------------------------------------------
// Requests and replies
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Request {
    /// Re-run the install/version/login check (e.g. after a terminal login).
    RefreshHarnesses,
    /// The client asks for trust before sending; `trusted: false` registers
    /// the folder but blocks sessions in it.
    AddProject { path: String, trusted: bool },
    /// Folders to offer while adding a project. An empty `query` asks for
    /// likely project folders on the daemon's machine, newest first. A path
    /// starting with `/` or `~/` asks for the folders completing its last
    /// segment, by name. Anything else gets none. Registered projects are
    /// never listed.
    SuggestFolders { query: String },
    /// Starts in [`Mode::Tweak`] with badge `Pending`.
    CreateSession {
        project_id: ProjectId,
        harness: HarnessKind,
        model: String,
    },
    /// Newest items first when paging: returns up to `limit` items before
    /// `before` (or the latest ones), in timeline order.
    GetTimeline {
        session_id: SessionId,
        before: Option<ItemId>,
        limit: Option<u32>,
    },
    /// Skills visible to this session's harness, modes excluded.
    ListSkills { session_id: SessionId },
    /// Keep an image for a message of this session. `image_id` is made by the
    /// client (32 lowercase hex), so the message that names it can follow on
    /// the same socket without waiting for the reply.
    UploadImage {
        session_id: SessionId,
        image_id: String,
        format: ImageFormat,
        data: TerminalBytes,
    },
    /// Queued if a turn is running or a prompt is open. `text` may be empty
    /// when there are images.
    SendMessage {
        session_id: SessionId,
        text: String,
        /// `Skill::id`; one per message.
        skill: Option<String>,
        /// `image_id`s uploaded before, at most [`MAX_IMAGES`].
        #[serde(default)]
        images: Vec<String>,
    },
    /// The first line of `title`, trimmed, at most 80 characters; an empty one
    /// is refused.
    RenameSession { session_id: SessionId, title: String },
    /// Stop whatever the session is running and forget it and its timeline.
    /// Project files and the harness's own transcript stay.
    DeleteSession { session_id: SessionId },
    /// Takes effect from the next turn; never touches the running one.
    SetMode { session_id: SessionId, mode: Mode },
    /// `model` is a `ModelInfo::id` of the session's harness. Takes effect from
    /// the next turn, like a mode.
    SetModel { session_id: SessionId, model: String },
    /// `None` is the harness's default (no flag). Takes effect from the next
    /// turn, like a model. Any level is accepted: what the harness does with
    /// it is reported in `SessionSummary::effort_state`.
    SetEffort {
        session_id: SessionId,
        effort: Option<Effort>,
    },
    /// Files changed in the project since the session's first turn. Ask again
    /// after a turn or tool call; there is no change event.
    GetDiff { session_id: SessionId },
    /// Line diff of one `DiffFile::path` from `GetDiff`.
    GetFileDiff { session_id: SessionId, path: String },
    ResolveApproval {
        session_id: SessionId,
        prompt_id: PromptId,
        decision: Decision,
    },
    AnswerQuestion {
        session_id: SessionId,
        prompt_id: PromptId,
        answers: Vec<Answer>,
    },
    /// Stops the running turn; it ends with `TurnOutcome::Interrupted`.
    Interrupt { session_id: SessionId },
    /// Owner turns the design-first stage on.
    StartDesign { session_id: SessionId },
    /// Owner's verdict on the latest mockup.
    DecideDesign {
        session_id: SessionId,
        decision: DesignDecision,
        /// As in `SendMessage`; goes with a change request's feedback.
        #[serde(default)]
        images: Vec<String>,
    },
    /// Start a login shell in the folder of a trusted project and attach to it.
    TerminalOpen {
        project_id: ProjectId,
        cols: u16,
        rows: u16,
    },
    /// Attach to a terminal, again or for the first time.
    TerminalAttach { terminal_id: TerminalId },
    /// Keyboard and paste bytes, at most 64 KiB a request.
    TerminalInput {
        terminal_id: TerminalId,
        data: TerminalBytes,
    },
    /// The size is shared by every client of the terminal.
    TerminalResize {
        terminal_id: TerminalId,
        cols: u16,
        rows: u16,
    },
    /// Kill everything in the terminal and forget it.
    TerminalClose { terminal_id: TerminalId },
    /// Oldest first; of every project without `project_id`.
    ListTerminals {
        #[serde(default)]
        project_id: Option<ProjectId>,
    },
    /// The remote access screen. `refresh` asks Tailscale again instead of
    /// using what was seen a moment ago.
    GetRemoteAccess { refresh: bool },
    /// Turning it on runs `tailscale serve`; off undoes that and disconnects
    /// every paired device (they stay paired).
    SetRemoteAccess { enabled: bool },
    /// Whether Claude Code's tool approvals are answered without asking.
    GetAllowAll,
    /// On: every tool call of Claude Code is allowed at once and no approval
    /// card is shown (questions still wait for the user). Off by default and
    /// kept across restarts.
    SetAllowAll { enabled: bool },
    /// A new one-time pairing link; an earlier one stops working.
    CreatePairing,
    /// Make the open pairing link unusable.
    CancelPairing,
    /// Disconnect a device and forget its token.
    RevokeDevice { device_id: String },
}

impl Request {
    /// Refused from paired devices: managing remote access.
    pub fn local_only(&self) -> bool {
        matches!(
            self,
            Self::GetRemoteAccess { .. }
                | Self::SetRemoteAccess { .. }
                | Self::GetAllowAll
                | Self::SetAllowAll { .. }
                | Self::CreatePairing
                | Self::CancelPairing
                | Self::RevokeDevice { .. }
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DesignDecision {
    /// Approves what the owner saw: `mockup` is the `preview_url` of the newest
    /// mockup on their screen. Refused when a newer one exists.
    Approve {
        #[serde(default)]
        mockup: String,
        /// `preview_url` of the one picked, when several are under review:
        /// those after the last one with `feedback` (all of them if none
        /// came since). The agent is told which.
        #[serde(default)]
        chosen: Option<String>,
    },
    /// Stays in `Mockup`; the feedback goes to the agent as the next message.
    RequestChanges { feedback: String },
    Skip { reason: SkipReason },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Decision {
    Allow,
    Deny { message: Option<String> },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Reply {
    /// The request was applied; resulting state already arrived as events.
    Ok,
    ProjectAdded { project_id: ProjectId },
    FolderSuggestions { folders: Vec<FolderSuggestion> },
    SessionCreated { session_id: SessionId },
    MessageAccepted { item_id: ItemId },
    Timeline {
        items: Vec<TimelineItem>,
        has_more: bool,
        as_of_seq: Seq,
    },
    Skills { skills: Vec<Skill> },
    Diff { diff: SessionDiff },
    FileDiff { diff: FileDiff },
    TerminalOpened { terminal_id: TerminalId },
    TerminalAttached {
        terminal: TerminalInfo,
        /// The newest output, at most 256 KiB.
        scrollback: TerminalBytes,
        /// Older output was dropped.
        truncated: bool,
    },
    Terminals { terminals: Vec<TerminalInfo> },
    RemoteAccess { access: RemoteAccess },
    AllowAll { enabled: bool },
    PairingCreated { pairing: PairingLink },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProtocolError {
    pub code: ErrorCode,
    /// For humans; clients branch on `code`.
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    IncompatibleVersion,
    /// Malformed frame, request before `Hello`, invalid arguments.
    BadRequest,
    NotFound,
    ProjectNotTrusted,
    /// Harness not installed, logged out, or exited.
    HarnessNotReady,
    /// Mode badge is `Failed`; sending is blocked.
    ModeFailed,
    SkillNotFound,
    /// Another client already resolved this prompt.
    AlreadyResolved,
    /// Nothing to interrupt, or the terminal's shell has exited.
    NotRunning,
    /// Too many terminals are open.
    TerminalLimit,
    /// The terminal's program is not reading; the input was not taken.
    TerminalBusy,
    /// Only the app on the daemon's machine may do this.
    LocalOnly,
    Internal,
}

// ---------------------------------------------------------------------------
// Events
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    HarnessUpdated { harness: HarnessInfo },
    ProjectUpdated { project: Project },
    /// Created or changed: status, mode state, title.
    SessionUpdated { session: Box<SessionSummary> },
    /// Deleted: drop it and everything held for it.
    SessionRemoved { session_id: SessionId },
    ItemAdded { session_id: SessionId, item: TimelineItem },
    ItemUpdated { session_id: SessionId, item: TimelineItem },
    /// Append to an `AssistantText` item while it is streaming.
    TextDelta {
        session_id: SessionId,
        item_id: ItemId,
        text: String,
    },
}
