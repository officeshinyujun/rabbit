use serde_json::Value;

/// One thing that happened in a session. A stdout line can yield several.
/// Any line (or part of a line) without a typed form arrives as [`Event::Unknown`].
///
/// `parent` is the id of the `Agent`/`Skill` tool call for subagent traffic and
/// `None` for the main conversation.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// Reply to the startup handshake; arrives before any model call.
    Ready {
        commands: Vec<CommandInfo>,
        models: Value,
    },
    /// Reply to `Session::request_settings`.
    Settings {
        /// The effort the CLI runs with; `None` when the model takes none.
        effort: Option<String>,
    },
    /// `system/init`. Repeats at the start of every turn.
    Init(SessionInit),
    /// Streaming piece of assistant text.
    TextDelta {
        message_id: Option<String>,
        text: String,
        parent: Option<String>,
    },
    /// Complete text block. Replaces the deltas with the same `message_id`.
    /// Subagents send only this, no deltas.
    Text {
        message_id: Option<String>,
        text: String,
        parent: Option<String>,
    },
    ToolStart(ToolCall),
    ToolResult {
        id: String,
        content: Value,
        is_error: bool,
        parent: Option<String>,
    },
    /// Answer with `Session::respond_permission` or `Session::answer_questions`.
    PermissionRequest(PermissionRequest),
    /// The CLI withdrew a pending permission request (e.g. after an interrupt).
    PermissionCancelled {
        request_id: String,
    },
    TurnEnd(TurnEnd),
    /// API errors (`kind` e.g. `model_not_found`, `authentication_failed`) and
    /// transport errors (`kind` `unparsed` or `io`).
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
    /// Invoke by starting a message with `/name`.
    pub name: String,
    pub description: String,
    pub argument_hint: String,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct SessionInit {
    /// Pass to `SessionOptions::resume`.
    pub session_id: String,
    pub cwd: String,
    pub model: String,
    pub permission_mode: String,
    pub claude_code_version: String,
    pub api_key_source: String,
    pub tools: Vec<String>,
    /// Includes user, project and plugin (`plugin:name`) skills.
    pub skills: Vec<String>,
    pub slash_commands: Vec<String>,
    pub agents: Vec<String>,
    pub plugins: Vec<String>,
    pub capabilities: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub input: Value,
    pub parent: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PermissionRequest {
    pub request_id: String,
    pub tool_name: String,
    pub display_name: Option<String>,
    pub description: Option<String>,
    pub input: Value,
    pub tool_use_id: Option<String>,
    /// Rules the CLI offers to add; pass back in `updated_permissions`.
    pub suggestions: Vec<Value>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Question {
    pub question: String,
    pub header: String,
    pub options: Vec<QuestionOption>,
    pub multi_select: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct QuestionOption {
    pub label: String,
    pub description: String,
}

impl PermissionRequest {
    /// The questions, when this is an `AskUserQuestion` call.
    pub fn questions(&self) -> Option<Vec<Question>> {
        if self.tool_name != "AskUserQuestion" {
            return None;
        }
        let questions = self.input.get("questions")?.as_array()?;
        Some(
            questions
                .iter()
                .map(|q| Question {
                    question: string(q, "question"),
                    header: string(q, "header"),
                    options: array(q, "options")
                        .iter()
                        .map(|o| QuestionOption {
                            label: string(o, "label"),
                            description: string(o, "description"),
                        })
                        .collect(),
                    multi_select: q["multiSelect"].as_bool().unwrap_or(false),
                })
                .collect(),
        )
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct TurnEnd {
    pub session_id: String,
    /// `success`, `error_during_execution`, ...
    pub subtype: String,
    /// Can be true with subtype `success` (API errors).
    pub is_error: bool,
    pub result: Option<String>,
    pub terminal_reason: Option<String>,
    pub errors: Vec<String>,
    /// Cumulative estimate for the conversation.
    pub total_cost_usd: f64,
    pub permission_denials: Vec<Value>,
}

impl TurnEnd {
    pub fn interrupted(&self) -> bool {
        self.terminal_reason
            .as_deref()
            .is_some_and(|r| r.starts_with("aborted"))
    }
}

fn string(value: &Value, key: &str) -> String {
    value[key].as_str().unwrap_or_default().to_owned()
}

fn opt_string(value: &Value, key: &str) -> Option<String> {
    value[key].as_str().map(str::to_owned)
}

fn array<'a>(value: &'a Value, key: &str) -> &'a [Value] {
    value[key].as_array().map_or(&[], Vec::as_slice)
}

fn strings(value: &Value, key: &str) -> Vec<String> {
    array(value, key)
        .iter()
        .filter_map(|v| v.as_str().map(str::to_owned))
        .collect()
}

/// Parse one stdout line of `claude --output-format stream-json`.
pub fn parse_line(line: &str) -> Vec<Event> {
    match serde_json::from_str(line) {
        Ok(value) => parse_value(value),
        Err(_) => vec![Event::Error {
            kind: Some("unparsed".into()),
            message: line.to_owned(),
        }],
    }
}

pub(crate) fn parse_value(value: Value) -> Vec<Event> {
    let typed = match value["type"].as_str() {
        Some("system") if value["subtype"] == "init" => Some(Event::Init(init(&value))),
        Some("stream_event") => text_delta(&value),
        Some("assistant") => return assistant(value),
        Some("user") => return user(value),
        Some("control_request") => permission_request(&value),
        Some("control_cancel_request") => opt_string(&value, "request_id")
            .map(|request_id| Event::PermissionCancelled { request_id }),
        Some("control_response") => ready(&value).or_else(|| settings(&value)),
        Some("result") => Some(Event::TurnEnd(turn_end(&value))),
        _ => None,
    };
    vec![typed.unwrap_or(Event::Unknown(value))]
}

fn init(v: &Value) -> SessionInit {
    SessionInit {
        session_id: string(v, "session_id"),
        cwd: string(v, "cwd"),
        model: string(v, "model"),
        permission_mode: string(v, "permissionMode"),
        claude_code_version: string(v, "claude_code_version"),
        api_key_source: string(v, "apiKeySource"),
        tools: strings(v, "tools"),
        skills: strings(v, "skills"),
        slash_commands: strings(v, "slash_commands"),
        agents: strings(v, "agents"),
        plugins: array(v, "plugins")
            .iter()
            .map(|p| string(p, "name"))
            .collect(),
        capabilities: strings(v, "capabilities"),
    }
}

fn text_delta(v: &Value) -> Option<Event> {
    let delta = &v["event"]["delta"];
    if v["event"]["type"] != "content_block_delta" || delta["type"] != "text_delta" {
        return None;
    }
    Some(Event::TextDelta {
        message_id: opt_string(v, "api_message_id"),
        text: string(delta, "text"),
        parent: opt_string(v, "parent_tool_use_id"),
    })
}

/// The handshake reply also carries account details; only commands and models
/// are kept, on purpose.
fn ready(v: &Value) -> Option<Event> {
    let body = &v["response"]["response"];
    let commands = body["commands"].as_array()?;
    Some(Event::Ready {
        commands: commands
            .iter()
            .map(|c| CommandInfo {
                name: string(c, "name"),
                description: string(c, "description"),
                argument_hint: string(c, "argumentHint"),
            })
            .collect(),
        models: body["models"].clone(),
    })
}

/// The reply also carries the user's whole settings; only the effort is kept.
fn settings(v: &Value) -> Option<Event> {
    let effort = v["response"]["response"]["applied"].get("effort")?;
    Some(Event::Settings {
        effort: effort.as_str().map(str::to_owned),
    })
}

fn assistant(value: Value) -> Vec<Event> {
    let message = &value["message"];
    let parent = opt_string(&value, "parent_tool_use_id");
    let message_id = opt_string(message, "id");
    let blocks = array(message, "content");

    if let Some(kind) = value["error"].as_str() {
        let text: Vec<&str> = blocks.iter().filter_map(|b| b["text"].as_str()).collect();
        return vec![Event::Error {
            kind: Some(kind.to_owned()),
            message: text.join("\n"),
        }];
    }

    let mut events = Vec::new();
    let mut leftover = blocks.is_empty();
    for block in blocks {
        match block["type"].as_str() {
            Some("text") => events.push(Event::Text {
                message_id: message_id.clone(),
                text: string(block, "text"),
                parent: parent.clone(),
            }),
            Some("tool_use") => events.push(Event::ToolStart(ToolCall {
                id: string(block, "id"),
                name: string(block, "name"),
                input: block["input"].clone(),
                parent: parent.clone(),
            })),
            _ => leftover = true,
        }
    }
    if leftover {
        events.push(Event::Unknown(value));
    }
    events
}

fn user(value: Value) -> Vec<Event> {
    let parent = opt_string(&value, "parent_tool_use_id");
    let blocks = array(&value["message"], "content");
    let mut events = Vec::new();
    let mut leftover = blocks.is_empty();
    for block in blocks {
        if block["type"] == "tool_result" {
            events.push(Event::ToolResult {
                id: string(block, "tool_use_id"),
                content: block["content"].clone(),
                is_error: block["is_error"].as_bool().unwrap_or(false),
                parent: parent.clone(),
            });
        } else {
            leftover = true;
        }
    }
    if leftover {
        events.push(Event::Unknown(value));
    }
    events
}

fn permission_request(v: &Value) -> Option<Event> {
    let request = &v["request"];
    if request["subtype"] != "can_use_tool" {
        return None;
    }
    Some(Event::PermissionRequest(PermissionRequest {
        request_id: string(v, "request_id"),
        tool_name: string(request, "tool_name"),
        display_name: opt_string(request, "display_name"),
        description: opt_string(request, "description"),
        input: request["input"].clone(),
        tool_use_id: opt_string(request, "tool_use_id"),
        suggestions: array(request, "permission_suggestions").to_vec(),
    }))
}

fn turn_end(v: &Value) -> TurnEnd {
    TurnEnd {
        session_id: string(v, "session_id"),
        subtype: string(v, "subtype"),
        is_error: v["is_error"].as_bool().unwrap_or(false),
        result: opt_string(v, "result"),
        terminal_reason: opt_string(v, "terminal_reason"),
        errors: strings(v, "errors"),
        total_cost_usd: v["total_cost_usd"].as_f64().unwrap_or(0.0),
        permission_denials: array(v, "permission_denials").to_vec(),
    }
}
