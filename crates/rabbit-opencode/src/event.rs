use serde_json::Value;

/// One thing that happened in a session.
///
/// `parent` is `None` for the main conversation. For subagent traffic it is the
/// id of the subagent's OpenCode session (not of the tool call that started it,
/// which OpenCode does not report).
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// The session exists; arrives before any model call.
    Ready {
        /// Pass to [`SessionOptions::resume`](crate::SessionOptions::resume).
        session_id: String,
        /// The agent's own version.
        version: String,
        /// Whether prompts may carry images.
        images: bool,
        config: Config,
    },
    /// Slash commands and skills; invoke by starting a message with `/name`.
    Commands(Vec<CommandInfo>),
    /// The selectable models, efforts or agents, or the selection, changed.
    Config(Config),
    /// The first sign that OpenCode is working on the message that was sent.
    TurnStart {
        session_id: String,
        model: Option<String>,
        effort: Option<String>,
        agent: Option<String>,
    },
    /// Streaming piece of assistant text.
    TextDelta {
        message_id: Option<String>,
        text: String,
        parent: Option<String>,
    },
    /// Complete text block, sent once its deltas are over (OpenCode itself
    /// only streams). Replaces the deltas with the same `message_id`.
    Text {
        message_id: Option<String>,
        text: String,
        parent: Option<String>,
    },
    /// Streaming piece of the model's reasoning. There is no complete form.
    ThoughtDelta {
        message_id: Option<String>,
        text: String,
        parent: Option<String>,
    },
    /// Sent once the tool's input is known.
    ToolStart(ToolCall),
    ToolResult {
        id: String,
        /// Array of content blocks: `{"type":"text","text":..}`, images, and
        /// `{"type":"diff","path":..,"oldText":..,"newText":..}`.
        content: Value,
        is_error: bool,
        parent: Option<String>,
    },
    /// Answer with [`Session::respond_permission`](crate::Session::respond_permission).
    PermissionRequest(PermissionRequest),
    /// A pending permission request will not be answered any more.
    PermissionCancelled {
        request_id: String,
    },
    /// Context window use, and the cost so far.
    Usage {
        used: u64,
        size: u64,
        cost_usd: Option<f64>,
    },
    TurnEnd(TurnEnd),
    /// Provider errors (`kind` e.g. `authentication_failed` or OpenCode's error
    /// name) and transport errors (`kind` `unparsed` or `io`).
    Error {
        kind: Option<String>,
        message: String,
    },
    Unknown(Value),
    /// Always the last event.
    Exited {
        code: Option<i32>,
        stderr: String,
    },
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct CommandInfo {
    pub name: String,
    pub description: String,
}

/// One selectable value.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Choice {
    pub value: String,
    pub name: String,
    pub description: Option<String>,
}

/// What can be selected and what is, as OpenCode last reported it.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Config {
    /// `provider/model`.
    pub model: Option<String>,
    pub models: Vec<Choice>,
    /// Reasoning effort (model variant) in use; `None` for the model's default
    /// and for models without variants.
    pub effort: Option<String>,
    /// The levels the selected model takes, without `default`; empty for none.
    pub efforts: Vec<Choice>,
    /// OpenCode's "session mode": `build`, `plan` or a user's primary agent.
    pub agent: Option<String>,
    pub agents: Vec<Choice>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ToolCall {
    pub id: String,
    /// OpenCode's tool name, e.g. `shell`, `edit`, `read`.
    pub name: String,
    pub title: Option<String>,
    /// ACP's category: `read`, `edit`, `execute`, `search`, `fetch`, ...
    pub kind: Option<String>,
    pub input: Value,
    /// Absolute paths the tool works on, as far as OpenCode says.
    pub locations: Vec<String>,
    pub parent: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PermissionRequest {
    pub request_id: String,
    pub tool_name: String,
    pub display_name: Option<String>,
    pub input: Value,
    pub tool_use_id: Option<String>,
    pub locations: Vec<String>,
    /// Previews, typically `diff` blocks for file changes.
    pub content: Vec<Value>,
    pub options: Vec<PermissionOption>,
    pub parent: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PermissionOption {
    pub id: String,
    pub name: String,
    pub kind: OptionKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OptionKind {
    AllowOnce,
    AllowAlways,
    RejectOnce,
    RejectAlways,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TokenUsage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub total_tokens: u64,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct TurnEnd {
    pub session_id: String,
    /// ACP's stop reason (`end_turn`, `cancelled`, `max_tokens`,
    /// `max_turn_requests`, `refusal`), or `error`.
    pub subtype: String,
    pub is_error: bool,
    pub result: Option<String>,
    pub terminal_reason: Option<String>,
    pub errors: Vec<String>,
    /// Cumulative estimate for the conversation; 0 until OpenCode reports one.
    pub total_cost_usd: f64,
    /// Tokens of this turn, when reported.
    pub usage: Option<TokenUsage>,
}

impl TurnEnd {
    pub fn interrupted(&self) -> bool {
        self.terminal_reason
            .as_deref()
            .is_some_and(|r| r.starts_with("aborted"))
    }
}
