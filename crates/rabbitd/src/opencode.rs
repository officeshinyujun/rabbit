//! OpenCode sessions: the install check and model list, starting a process,
//! and turning its events into timeline items.
//!
//! Differences from `claude` that show here:
//! - there is no write gate and no edit review, so no design stage;
//! - mode instructions accumulate: a resumed session keeps the earlier text;
//! - a background subagent may ask for approval after the turn has ended, and
//!   what it does afterwards is not reported. Only a message starts a turn.

use std::io;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

use rabbit_opencode::{Config, Event, PermissionRequest, Session, SessionOptions, ToolCall};
use rabbit_protocol::*;
use serde_json::Value;
use tokio::sync::oneshot;
use tokio::time::timeout;

use crate::app::{App, Handle, HarnessEvent, Msg, Proc, Prompt, PromptKind, new_item};
use crate::auth::random_hex;

const PROBE_TIMEOUT: Duration = Duration::from_secs(45);
const OLLAMA_CLOUD: &str = "Ollama Cloud";
/// The tool that hands work to another agent.
const SUBAGENT: &str = "subagent";

pub fn info(availability: Availability, models: Vec<ModelInfo>) -> HarnessInfo {
    HarnessInfo {
        kind: HarnessKind::OpenCode,
        availability,
        capabilities: HarnessCapabilities {
            mode_delivery: ModeDelivery::Accumulate,
            tool_approval: true,
            agent_questions: false,
            subagent_events: true,
            design_gate: false,
        },
        models,
    }
}

/// What a session would find: whether `opencode` runs, what it offers and the
/// commands it knows. Opens a session that never gets a message, which OpenCode
/// deletes again; no model is called.
pub async fn check(program: &Path, cwd: &Path) -> (HarnessInfo, Vec<String>) {
    let failed = |availability| (info(availability, Vec::new()), Vec::new());
    match timeout(PROBE_TIMEOUT, probe(program, cwd)).await {
        Ok(Ok(found)) => found,
        Ok(Err(rabbit_opencode::Error::Spawn(e))) if e.kind() == io::ErrorKind::NotFound => {
            failed(Availability::NotInstalled)
        }
        Ok(Err(rabbit_opencode::Error::AuthRequired(_))) => failed(Availability::LoginRequired {
            version: String::new(),
        }),
        Ok(Err(error)) => failed(Availability::Error {
            message: error.to_string(),
        }),
        Err(_) => failed(Availability::Error {
            message: "opencode did not answer".into(),
        }),
    }
}

async fn probe(
    program: &Path,
    cwd: &Path,
) -> Result<(HarnessInfo, Vec<String>), rabbit_opencode::Error> {
    let mut options = SessionOptions::new(cwd);
    options.program = program.to_owned();
    // Nothing is run here, so there is nothing to ask about.
    options.permission_rules = Vec::new();
    let (session, mut events) = Session::spawn(options).await?;
    let config = session.config();
    let mut version = String::new();
    let mut commands = Vec::new();
    let mut models = Vec::new();
    for choice in &config.models {
        // The effort levels of a model are told once it is selected.
        let levels = match session.set_model(&choice.value).await {
            Ok(selected) => Some(effort_levels(&selected)),
            Err(rabbit_opencode::Error::Rejected { .. }) => None,
            Err(error) => return Err(error),
        };
        models.push(model_info(&choice.value, &choice.name, levels));
    }
    session.close().await;
    while let Some(event) = events.recv().await {
        match event {
            Event::Ready { version: v, .. } => version = v,
            Event::Commands(list) => commands = list.into_iter().map(|c| c.name).collect(),
            Event::Exited { .. } => break,
            _ => {}
        }
    }
    order(&mut models, config.model.as_deref());
    let availability = if models.is_empty() {
        Availability::LoginRequired { version }
    } else {
        Availability::Ready { version }
    };
    Ok((info(availability, models), commands))
}

/// `name` reads "Provider / Model".
fn model_info(id: &str, name: &str, effort_levels: Option<Vec<Effort>>) -> ModelInfo {
    let (label, short) = match name.split_once(" / ") {
        Some((label, short)) => (Some(label), short),
        None => (None, name),
    };
    let provider = if id.starts_with("ollama-cloud/") {
        OLLAMA_CLOUD
    } else {
        label.unwrap_or_else(|| id.split_once('/').map_or(id, |(p, _)| p))
    };
    // The menu already names these two above their models.
    let grouped = provider == OLLAMA_CLOUD || provider == "OpenCode";
    ModelInfo {
        id: id.into(),
        display_name: if grouped { short } else { name }.into(),
        provider: provider.into(),
        experimental: false,
        description: None,
        effort_levels,
    }
}

/// The model OpenCode would pick first, Ollama Cloud's last.
fn order(models: &mut [ModelInfo], default: Option<&str>) {
    models.sort_by_key(|m| (m.provider == OLLAMA_CLOUD, Some(m.id.as_str()) != default));
}

/// Variants that are not one of rabbit's levels are left out.
fn effort_levels(config: &Config) -> Vec<Effort> {
    config
        .efforts
        .iter()
        .filter_map(|e| effort(&e.value))
        .collect()
}

fn effort(word: &str) -> Option<Effort> {
    serde_json::from_value(Value::String(word.to_owned())).ok()
}

/// The child session id that the `subagent` tool names in its result.
fn child_session(output: &str) -> Option<&str> {
    let rest = output.split_once("sessionID: ")?.1;
    let end = rest
        .find(|c: char| !c.is_ascii_alphanumeric() && c != '_' && c != '-')
        .unwrap_or(rest.len());
    (end > 0).then(|| &rest[..end])
}

/// Where the mode instructions of a session live. The same path every time, so
/// that a resumed session is not told them again.
fn instructions_path(data_dir: &Path, session: &SessionId) -> PathBuf {
    data_dir.join("opencode").join(format!("{}.md", session.0))
}

fn write_instructions(path: &Path, text: &str) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)?;
    }
    std::fs::write(path, text)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
}

/// Everything about a process to be started for one session.
pub struct Launch {
    pub session: SessionId,
    pub generation: u64,
    pub cwd: String,
    pub application: ModeApplication,
    pub mode_text: String,
}

impl App {
    pub fn check_opencode(&mut self) {
        if std::mem::replace(&mut self.checking_opencode, true) {
            return;
        }
        let (config, mailbox) = (self.config.clone(), self.mailbox.clone());
        tokio::spawn(async move {
            let (info, commands) = check(&config.opencode, &config.data_dir).await;
            // Fails only while shutting down.
            let _ = mailbox.send(Msg::OpenCodeChecked { info, commands });
        });
    }

    pub fn launch_opencode(&mut self, launch: Launch, old: Option<Proc>) {
        let Launch {
            session,
            generation,
            cwd,
            application,
            mode_text,
        } = launch;
        let Ok(i) = self.find(&session) else { return };
        let row = &self.sessions[i].row;
        let mut options = SessionOptions::new(cwd);
        options.program = self.config.opencode.clone();
        let model = row.summary.model.clone();
        options.model = Some(model.clone());
        let effort = row.summary.effort;
        options.effort = Some(effort.map_or("default", Effort::as_str).to_owned());
        options.resume = row.harness_session.clone();
        let instructions = instructions_path(&self.config.data_dir, &session);
        options.instructions_file = Some(instructions.clone());

        let mailbox = self.mailbox.clone();
        tokio::spawn(async move {
            if let Some(old) = old {
                old.close().await;
            }
            let spawned = match write_instructions(&instructions, &mode_text) {
                Ok(()) => Session::spawn(options).await.map_err(|e| e.to_string()),
                Err(e) => Err(format!("could not write the mode instructions: {e}")),
            };
            let (handle, mut events) = match spawned {
                Ok(spawned) => spawned,
                Err(message) => {
                    let _ = mailbox.send(Msg::Launched {
                        session,
                        generation,
                        result: Err(message),
                    });
                    return;
                }
            };
            let (exit, exited) = oneshot::channel();
            let proc = Proc {
                handle: Handle::OpenCode(handle),
                mode: application.mode,
                mode_hash: application.content_hash,
                model,
                effort,
                effort_report: EffortReport::Unknown,
                confirmed: false,
                gated: false,
                exited,
            };
            let launched = Msg::Launched {
                session: session.clone(),
                generation,
                result: Ok(proc),
            };
            if mailbox.send(launched).is_err() {
                return;
            }
            while let Some(event) = events.recv().await {
                let event = HarnessEvent::OpenCode(Box::new(event));
                let msg = Msg::Harness {
                    session: session.clone(),
                    generation,
                    event,
                };
                if mailbox.send(msg).is_err() {
                    break;
                }
            }
            // Nobody waits unless the process is being replaced.
            let _ = exit.send(());
        });
    }

    pub fn opencode_event(&mut self, i: usize, event: Event) {
        match event {
            Event::Ready { config, .. } | Event::Config(config) => self.efforts_offered(&config),
            Event::Commands(commands) => {
                let state = &mut self.sessions[i];
                let names = commands.iter().map(|c| c.name.clone()).collect();
                state.reported = Some((Vec::new(), names));
                state.descriptions = commands
                    .into_iter()
                    .map(|c| (c.name, c.description))
                    .collect();
            }
            Event::TurnStart {
                session_id,
                model,
                effort,
                ..
            } => self.opencode_started(i, session_id, model, effort),
            Event::TextDelta {
                message_id,
                text,
                parent,
            } => self.opencode_text(i, message_id, text, parent, false),
            Event::Text {
                message_id,
                text,
                parent,
            } => self.opencode_text(i, message_id, text, parent, true),
            Event::ToolStart(call) => self.opencode_tool(i, call),
            Event::ToolResult {
                id,
                content,
                is_error,
                ..
            } => {
                self.tool_result(i, &id, &content, is_error);
                let state = &mut self.sessions[i];
                state.unreported.remove(&id);
                if let Some(ItemBody::ToolCall { name, output, .. }) =
                    state.tools.get(&id).map(|item| &item.body)
                    && name == SUBAGENT
                    && let Some(child) = output.as_deref().and_then(child_session)
                {
                    state.children.insert(child.to_owned(), id);
                }
            }
            Event::PermissionRequest(request) => self.opencode_permission(i, request),
            Event::PermissionCancelled { request_id } => self.withdraw(i, &request_id),
            Event::TurnEnd(end) => {
                let state = &mut self.sessions[i];
                let Some(turn) = &state.active else { return };
                // OpenCode drops a session that never got a message.
                if turn.started && !end.session_id.is_empty() {
                    state.row.harness_session = Some(end.session_id.clone());
                }
                let outcome = if turn.interrupting || end.interrupted() {
                    TurnOutcome::Interrupted
                } else if end.is_error {
                    let message = turn
                        .error
                        .clone()
                        .or(end.result)
                        .or_else(|| end.errors.first().cloned())
                        .unwrap_or(end.subtype);
                    TurnOutcome::Failed { message }
                } else {
                    TurnOutcome::Completed
                };
                self.finish_turn(i, outcome);
            }
            Event::Error { kind, message } => {
                // One provider's login failing says nothing about the others.
                if kind.as_deref() != Some("unparsed")
                    && let Some(turn) = &mut self.sessions[i].active
                {
                    turn.error = Some(message);
                }
            }
            Event::Exited { code, stderr } => {
                self.sessions[i].proc = None;
                self.drop_prompts(i);
                let Some(turn) = &self.sessions[i].active else {
                    return self.changed(i);
                };
                if turn.interrupting {
                    return self.finish_turn(i, TurnOutcome::Interrupted);
                }
                let code = code.map_or_else(|| "signal".into(), |c| c.to_string());
                let tail: String = stderr.trim().chars().take(500).collect();
                let message = format!("opencode exited ({code}) {tail}");
                // A process that had worked before did not fail to restart.
                if turn.started || turn.reused {
                    self.finish_turn(i, TurnOutcome::Failed { message });
                } else {
                    self.restart_failed(i, message);
                }
            }
            Event::ThoughtDelta { .. } | Event::Usage { .. } | Event::Unknown(_) => {}
        }
    }

    /// What the selected model takes, as a running session says.
    fn efforts_offered(&mut self, config: &Config) {
        let Some(mut info) = self.opencode.clone() else {
            return;
        };
        let model = info
            .models
            .iter_mut()
            .find(|m| Some(&m.id) == config.model.as_ref());
        let Some(model) = model else { return };
        model.effort_levels = Some(effort_levels(config));
        self.set_harness(info);
    }

    fn opencode_started(
        &mut self,
        i: usize,
        session_id: String,
        model: Option<String>,
        word: Option<String>,
    ) {
        let takes_none = self.opencode.as_ref().is_some_and(|info| {
            info.models.iter().any(|m| {
                m.id == self.sessions[i].row.summary.model
                    && m.effort_levels.as_ref().is_some_and(Vec::is_empty)
            })
        });
        let state = &mut self.sessions[i];
        state.row.harness_session = Some(session_id);
        let Some(turn) = &mut state.active else {
            return;
        };
        turn.started = true;
        let number = turn.number;
        if let Some(proc) = &mut state.proc {
            proc.confirmed = true;
            proc.effort_report = match word.as_deref() {
                Some(word) => effort(word).map_or(EffortReport::Unknown, |effort| {
                    EffortReport::Level { effort }
                }),
                None if takes_none => EffortReport::Unsupported,
                None => EffortReport::Unknown,
            };
            state.row.summary.effort_state.applied = Some(EffortApplication {
                selected: proc.effort,
                report: proc.effort_report,
                turn: number,
            });
            state.row.summary.model_state.applied = Some(ModelApplication {
                model: proc.model.clone(),
                reported: model.unwrap_or_else(|| proc.model.clone()),
                turn: number,
            });
            state.delivered = true;
        }
        if let Some(application) = turn.application.take() {
            self.delivered(i, number, application);
        }
        self.changed(i);
    }

    /// The item a subagent's work hangs under. `None` for the main agent, and
    /// `Err` for a subagent whose call is unknown.
    fn owner(&self, i: usize, parent: Option<&String>) -> Result<Option<ItemId>, ()> {
        let Some(child) = parent else { return Ok(None) };
        let state = &self.sessions[i];
        let call = state.children.get(child).and_then(|id| state.tools.get(id));
        call.map(|item| Some(item.id.clone())).ok_or(())
    }

    /// Text outside a turn, after background work, joins the last one.
    fn opencode_text(
        &mut self,
        i: usize,
        message_id: Option<String>,
        text: String,
        parent: Option<String>,
        complete: bool,
    ) {
        // Loose among the main agent's words it would read as the answer.
        let Ok(owner) = self.owner(i, parent.as_ref()) else {
            return;
        };
        let state = &mut self.sessions[i];
        let turn = state.active.as_ref().map(|t| t.number);
        if state.message_ids.get(&parent) != Some(&message_id) {
            self.end_stream(i, &parent);
            self.sessions[i]
                .message_ids
                .insert(parent.clone(), message_id);
        }
        let streaming = turn.is_some() && !complete;
        let state = &mut self.sessions[i];
        match state.streams.get_mut(&parent) {
            Some(item) => {
                if let ItemBody::AssistantText {
                    text: all,
                    streaming: live,
                } = &mut item.body
                {
                    if complete {
                        all.clone_from(&text);
                    } else {
                        all.push_str(&text);
                    }
                    *live = streaming;
                }
                let item = item.clone();
                if complete {
                    state.streams.remove(&parent);
                }
                if streaming {
                    let session_id = self.sessions[i].id();
                    self.hub.emit(rabbit_protocol::Event::TextDelta {
                        session_id,
                        item_id: item.id,
                        text,
                    });
                } else {
                    self.update_item(i, item);
                }
            }
            None => {
                let turn = turn.unwrap_or(state.row.turn);
                let body = ItemBody::AssistantText { text, streaming };
                let item = new_item(Some(turn), owner, body);
                if !complete {
                    state.streams.insert(parent, item.clone());
                }
                self.add_item(i, item);
            }
        }
    }

    fn opencode_tool(&mut self, i: usize, call: ToolCall) {
        self.end_stream(i, &call.parent);
        let owner = self.owner(i, call.parent.as_ref()).unwrap_or_default();
        let state = &mut self.sessions[i];
        let turn = state.active.as_ref().map_or(state.row.turn, |t| t.number);
        // Providers reuse ids: this is a new call whatever had the id before.
        state.tools.remove(&call.id);
        self.tool_item(i, turn, owner, &call.id, call.name, call.input);
    }

    fn opencode_permission(&mut self, i: usize, request: PermissionRequest) {
        let owner = self.owner(i, request.parent.as_ref()).unwrap_or_default();
        let state = &mut self.sessions[i];
        let turn = state.active.as_ref().map_or(state.row.turn, |t| t.number);
        let tool = request
            .tool_use_id
            .clone()
            .unwrap_or_else(|| request.request_id.clone());
        // A background subagent's finished call may have had the same id.
        let stale = state.tools.get(&tool).is_some_and(|item| {
            !matches!(&item.body, ItemBody::ToolCall { status, input, .. }
                if *status == ToolStatus::Running && *input == request.input)
        });
        if stale {
            state.tools.remove(&tool);
        }
        state.unreported.remove(&tool);
        self.tool_item(i, turn, owner, &tool, request.tool_name, request.input);
        let prompt_id = PromptId(random_hex(8));
        let status = ToolStatus::AwaitingApproval {
            prompt_id: prompt_id.clone(),
        };
        self.set_tool_status(i, &tool, status);
        let prompt = Prompt {
            request_id: request.request_id,
            kind: PromptKind::Tool(tool),
            child: request.parent.is_some(),
        };
        self.sessions[i].prompts.insert(prompt_id, prompt);
        self.changed(i);
    }
}
