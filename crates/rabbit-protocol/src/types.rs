//! Domain types carried by the protocol: environment, harnesses, projects,
//! sessions, modes, skills and timeline items.

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde::{Deserialize, Serialize};
use serde_json::Value;

macro_rules! string_id {
    ($($(#[$meta:meta])* $name:ident),* $(,)?) => {$(
        $(#[$meta])*
        #[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(pub String);

        impl From<&str> for $name {
            fn from(s: &str) -> Self {
                Self(s.to_owned())
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(&self.0)
            }
        }
    )*};
}

string_id! {
    /// Identifies one rabbitd installation (a machine). Stable across restarts.
    EnvironmentId,
    /// Server-generated, opaque. Scoped to one environment.
    ProjectId,
    /// Server-generated, opaque. Scoped to one environment.
    SessionId,
    /// Server-generated, opaque. Scoped to one session.
    ItemId,
    /// An open approval or question. Any connected client may resolve it; the
    /// first resolution wins and later ones fail with `AlreadyResolved`.
    PromptId,
    /// Server-generated, opaque. Scoped to one daemon run.
    TerminalId,
    /// Changes whenever the daemon's event sequence restarts (daemon restart,
    /// lost replay log). A resume token from another epoch is never replayed.
    Epoch,
}

/// Milliseconds since the Unix epoch, UTC.
pub type Timestamp = u64;

/// 1-based turn number within a session.
pub type TurnNumber = u32;

// ---------------------------------------------------------------------------
// Environment and harnesses
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnvironmentInfo {
    pub id: EnvironmentId,
    /// Human name, e.g. "this Mac".
    pub name: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HarnessKind {
    ClaudeCode,
    OpenCode,
    Codex,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HarnessInfo {
    pub kind: HarnessKind,
    pub availability: Availability,
    /// Clients branch on these, never on `kind`.
    pub capabilities: HarnessCapabilities,
    pub models: Vec<ModelInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Availability {
    NotInstalled,
    /// Installed but logged out. The user logs in from a terminal; rabbit never
    /// handles harness credentials.
    LoginRequired { version: String },
    Ready { version: String },
    /// The check itself failed (binary crashed, unparsable output).
    Error { message: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HarnessCapabilities {
    pub mode_delivery: ModeDelivery,
    pub tool_approval: bool,
    pub agent_questions: bool,
    pub subagent_events: bool,
    /// Writes can be held back until a mockup is approved, so the design stage
    /// is on offer.
    #[serde(default = "yes")]
    pub design_gate: bool,
}

/// A daemon that does not say had the gate.
fn yes() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelInfo {
    /// Passed back verbatim in `CreateSession`.
    pub id: String,
    pub display_name: String,
    /// Model provider, e.g. "Anthropic", "Ollama Cloud". Not a harness.
    pub provider: String,
    pub experimental: bool,
    /// The harness's one-line summary, when it gives one.
    #[serde(default)]
    pub description: Option<String>,
    /// Effort levels the harness says this model takes; empty for none.
    /// `None` when it has not said.
    #[serde(default)]
    pub effort_levels: Option<Vec<Effort>>,
}

// ---------------------------------------------------------------------------
// Projects and sessions
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Project {
    pub id: ProjectId,
    /// Absolute path on the environment machine.
    pub path: String,
    pub name: String,
    /// Sessions cannot be created in an untrusted project: the harness would
    /// run the folder's hooks and MCP config.
    pub trusted: bool,
}

/// A folder offered by `Request::SuggestFolders`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FolderSuggestion {
    /// Absolute, on the daemon's machine.
    pub path: String,
    /// The folder's own name.
    pub name: String,
    /// Holds a `.git`. Not looked for in folders the OS guards with a
    /// permission prompt, unless the query is already inside one.
    pub git: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionSummary {
    pub id: SessionId,
    pub project_id: ProjectId,
    pub title: String,
    /// Fixed for the life of the session.
    pub harness: HarnessKind,
    /// Selected model (`ModelInfo::id`), used from the next turn.
    pub model: String,
    /// What actually ran.
    #[serde(default)]
    pub model_state: ModelState,
    /// Selected effort, used from the next turn; `None` is the harness default.
    #[serde(default)]
    pub effort: Option<Effort>,
    /// What actually ran.
    #[serde(default)]
    pub effort_state: EffortState,
    pub status: SessionStatus,
    pub mode: ModeState,
    /// Independent of `mode`.
    pub design: DesignStage,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum SessionStatus {
    Idle,
    Running,
    /// An approval or question is open; the turn is blocked on the user.
    AwaitingUser,
    /// The harness cannot run (exited, login required). Sending is refused.
    Error { message: String },
}

// ---------------------------------------------------------------------------
// Modes
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    #[default]
    Tweak,
    Deck,
}

/// How a mode reaches the harness.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModeDelivery {
    /// System-instruction slot; switching drops the previous mode.
    Replace,
    /// Injected into a message; earlier mode text stays in the conversation.
    Accumulate,
}

/// Selected (client intent) vs applied (what the server actually sent).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModeState {
    pub selected: Mode,
    /// Latest delivery record; `None` before the first turn.
    pub applied: Option<ModeApplication>,
    /// Computed by the server from the delivery record so every client shows
    /// the same badge.
    pub badge: ModeBadge,
}

/// A record of what the server delivered to the harness for one turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModeApplication {
    pub mode: Mode,
    pub turn: TurnNumber,
    pub delivery: ModeDelivery,
    /// Canonical SKILL.md path on the environment machine.
    pub source_path: String,
    pub content_hash: String,
    pub source_modified_at: Option<Timestamp>,
    /// Features the mode relies on that this harness lacks.
    pub missing_features: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum ModeBadge {
    /// Selected mode applies from the next turn.
    Pending,
    Applied,
    AppliedAccumulated,
    /// Applied, but `missing_features` is non-empty.
    Partial,
    /// Sending is refused until resolved.
    Failed { reason: ModeFailure },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ModeFailure {
    SourceMissing { path: String },
    HarnessRestartFailed { message: String },
}

// ---------------------------------------------------------------------------
// Models
// ---------------------------------------------------------------------------

/// Selected (`SessionSummary::model`) vs applied, as for modes.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ModelState {
    /// Latest turn the harness confirmed; `None` before the first.
    pub applied: Option<ModelApplication>,
    /// The selected model has not run yet (next turn, or since a restart).
    pub pending: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelApplication {
    /// The `ModelInfo::id` the harness was started with.
    pub model: String,
    /// The model the harness reported for the turn, e.g. a full version id.
    pub reported: String,
    pub turn: TurnNumber,
}

// ---------------------------------------------------------------------------
// Effort
// ---------------------------------------------------------------------------

/// A reasoning effort level. "Default" is the absence of one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Effort {
    Low,
    Medium,
    High,
    Xhigh,
    Max,
}

impl Effort {
    /// The word used on the wire and on the harness command line.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::Xhigh => "xhigh",
            Self::Max => "max",
        }
    }
}

/// Selected (`SessionSummary::effort`) vs applied, as for models.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct EffortState {
    /// Latest turn the harness confirmed; `None` before the first.
    pub applied: Option<EffortApplication>,
    /// The selected effort has not run with the selected model yet (next turn,
    /// or since a restart).
    pub pending: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EffortApplication {
    /// What the harness was started with; `None` for the default.
    pub selected: Option<Effort>,
    /// What the harness says it runs with, which need not be `selected`.
    pub report: EffortReport,
    pub turn: TurnNumber,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum EffortReport {
    /// The level in use. It differs from a selected one when the harness
    /// rejected the value or the model caps it.
    Level { effort: Effort },
    /// The model takes no effort; a selected one is ignored.
    Unsupported,
    /// The harness did not say.
    #[default]
    Unknown,
}

// ---------------------------------------------------------------------------
// Diff
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionDiff {
    pub state: DiffState,
    /// Sorted by path; empty unless `state` is `Ready`.
    pub files: Vec<DiffFile>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum DiffState {
    /// Changes of the project folder since the first turn started, whoever
    /// made them. Ignored files are not listed.
    Ready,
    /// The project is not in a git repository, so changes are not tracked.
    NotARepository,
    /// No diff can be given, e.g. the start of the session was not recorded.
    Unavailable { message: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffFile {
    /// Relative to the project folder.
    pub path: String,
    pub change: FileChange,
    /// Zero for binary files.
    pub additions: u32,
    pub deletions: u32,
    pub binary: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileChange {
    Added,
    Modified,
    Deleted,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileDiff {
    pub file: DiffFile,
    pub hunks: Vec<Hunk>,
    /// Very long diffs or lines are cut.
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hunk {
    /// The `@@ -a,b +c,d @@ …` line.
    pub header: String,
    pub lines: Vec<DiffLine>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffLine {
    pub kind: DiffLineKind,
    /// 1-based; `None` for added lines.
    pub old_number: Option<u32>,
    /// 1-based; `None` for removed lines.
    pub new_number: Option<u32>,
    /// Without the leading `+`, `-` or space.
    pub text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiffLineKind {
    Context,
    Added,
    Removed,
}

// ---------------------------------------------------------------------------
// Design-first stage
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct DesignStage {
    pub phase: DesignPhase,
    /// What put the session into the stage; `None` while `phase` is `None`.
    pub trigger: Option<DesignTrigger>,
    /// Mockups of the current stage, oldest first.
    pub mockups: Vec<Mockup>,
    /// Reason the agent attached when asking to skip; preselected on the card.
    pub skip_requested: Option<SkipReason>,
    /// Paths changed outside the mockup folder during a mockup turn. Shown,
    /// never reverted.
    pub violations: Vec<String>,
    /// Something blocking the stage, e.g. Figma not connected.
    pub problem: Option<StageProblem>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DesignPhase {
    #[default]
    None,
    Mockup,
    AwaitingApproval,
    Implementing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DesignTrigger {
    AgentDeclared,
    PatternGuard,
    Owner,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Mockup {
    /// 1-based within the stage.
    pub version: u32,
    /// Server-relative URL of the preview image, fetched over the same
    /// authenticated origin as the WebSocket.
    pub preview_url: String,
    /// Figma node the mockup was drawn in, if any.
    pub figma_url: Option<String>,
    /// Change request given for this version.
    pub feedback: Option<String>,
    /// Name the agent gave the exported image, e.g. "onboarding-a.png".
    #[serde(default)]
    pub file_name: String,
    /// Short title, e.g. "목록 먼저".
    #[serde(default)]
    pub caption: Option<String>,
    /// What the agent says about this mockup, one remark per entry.
    #[serde(default)]
    pub notes: Vec<String>,
    /// Pixel size of the preview image.
    #[serde(default)]
    pub size: Option<ImageSize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ImageSize {
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkipReason {
    OwnerAsked,
    NoVisibleChange,
    SpecifiedValue,
    MatchesExistingDesign,
    Urgent,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StageProblem {
    pub code: StageProblemCode,
    /// For humans; clients branch on `code`.
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StageProblemCode {
    FigmaNotConnected,
}

// ---------------------------------------------------------------------------
// Skills
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Skill {
    /// What goes in `SendMessage::skill`.
    pub id: String,
    pub name: String,
    pub description: String,
    pub source: SkillSource,
    /// `disable-model-invocation`: only the user can invoke it.
    pub manual_only: bool,
    /// Resolved for the session's harness.
    pub support: SkillSupport,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SkillSource {
    User,
    Project,
    Plugin { plugin: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkillSupport {
    Native,
    Partial,
}

/// The skill attached to a sent message, as recorded at send time.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillChip {
    pub id: String,
    pub name: String,
    pub support: SkillSupport,
}

// ---------------------------------------------------------------------------
// Timeline
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimelineItem {
    pub id: ItemId,
    /// `None` for a message still queued for a future turn.
    pub turn: Option<TurnNumber>,
    /// The tool call (subagent) this item belongs to; `None` at top level.
    pub parent: Option<ItemId>,
    pub created_at: Timestamp,
    pub body: ItemBody,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ItemBody {
    UserMessage {
        text: String,
        skill: Option<SkillChip>,
        /// Waiting for the running turn (or an open prompt) to finish.
        queued: bool,
        /// `/attachments/<session>/<name>` paths on the daemon, fetched with
        /// the socket's token.
        #[serde(default)]
        images: Vec<String>,
    },
    /// Grows through `Event::TextDelta` while `streaming`.
    AssistantText { text: String, streaming: bool },
    ToolCall {
        name: String,
        /// One-line server summary for cards: the command, the path.
        summary: String,
        /// Raw harness input, for detail views.
        input: Value,
        status: ToolStatus,
        output: Option<String>,
        /// When it finished, was denied or was cancelled; the start is the
        /// item's `created_at`. `None` while open, or if nobody saw it end.
        #[serde(default)]
        ended_at: Option<Timestamp>,
    },
    Question {
        prompt_id: PromptId,
        questions: Vec<Question>,
        /// `None` while open.
        answers: Option<Vec<Answer>>,
    },
    /// Mode-switch divider, also emitted for the first application.
    ModeApplied(ModeApplication),
    TurnEnded { outcome: TurnOutcome },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum ToolStatus {
    /// Blocked on `ResolveApproval` with this prompt.
    AwaitingApproval { prompt_id: PromptId },
    Running,
    Succeeded,
    Failed,
    Denied,
    /// The turn was interrupted before the tool finished.
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Question {
    pub header: String,
    pub question: String,
    pub options: Vec<QuestionOption>,
    pub multi_select: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuestionOption {
    pub label: String,
    pub description: String,
}

/// One answer per question, in order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Answer {
    /// Labels of the chosen options.
    pub selected: Vec<String>,
    /// Free-text answer instead of, or in addition to, the options.
    pub text: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TurnOutcome {
    Completed,
    Interrupted,
    Failed { message: String },
}

// ---------------------------------------------------------------------------
// Terminals
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalInfo {
    pub id: TerminalId,
    pub project_id: ProjectId,
    pub cols: u16,
    pub rows: u16,
    pub created_at: Timestamp,
    /// `Some` once the shell is gone; the scrollback stays until closed.
    pub exited: Option<TerminalExit>,
}

/// How a shell ended. Both `None` when it was closed on request.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalExit {
    pub code: Option<u32>,
    /// The signal's description, when one killed it.
    pub signal: Option<String>,
}

/// What an uploaded image is encoded as. The client converts anything else.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImageFormat {
    Png,
    Jpeg,
}

impl ImageFormat {
    pub fn mime(self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Jpeg => "image/jpeg",
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpg",
        }
    }
}

/// Terminal bytes, not necessarily UTF-8. Base64 (standard, padded) on the wire.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TerminalBytes(pub Vec<u8>);

impl Serialize for TerminalBytes {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&STANDARD.encode(&self.0))
    }
}

impl<'de> Deserialize<'de> for TerminalBytes {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        STANDARD
            .decode(text)
            .map(Self)
            .map_err(serde::de::Error::custom)
    }
}
