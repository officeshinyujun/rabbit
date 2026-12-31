//! Turn lifecycle: start the queued message, drive the adapter, and turn its
//! events into timeline items.

use std::time::Duration;

use rabbit_claude::{
    Event as Harness, FileEdit, PermissionDecision, PermissionRequest, Session, SessionOptions,
};
use rabbit_protocol::*;
use serde_json::Value;
use tokio::sync::oneshot;

use crate::app::{
    App, Handle, HarnessEvent, Msg, Proc, Prompt, PromptKind, Turn, fail, log_store, new_item, now,
};
use crate::attachments;
use crate::auth::random_hex;
use crate::design::{self, GATE_TOOL};
use crate::diff;
use crate::opencode;

/// FR-11 asks for a stop within three seconds.
const INTERRUPT_GRACE: Duration = Duration::from_millis(2500);
/// OpenCode can take five seconds to cancel; killing it sooner would also end
/// its background subagents for nothing.
const OPENCODE_INTERRUPT_GRACE: Duration = Duration::from_millis(6500);
const MAX_OUTPUT: usize = 64 * 1024;

impl App {
    pub async fn pump_all(&mut self) {
        for i in 0..self.sessions.len() {
            self.pump(i).await;
        }
    }

    /// Start the next queued message if the session is free.
    async fn pump(&mut self, i: usize) {
        let state = &self.sessions[i];
        if state.active.is_some() || state.held || state.failure.is_some() || state.queue.is_empty()
        {
            return;
        }
        let trusted = self
            .project(&state.row.summary.project_id)
            .is_some_and(|p| p.trusted);
        let harness = state.row.summary.harness;
        if !trusted || self.harness_ready(harness).is_err() {
            return;
        }
        let Ok(mode) = self.load_mode(i) else {
            return;
        };
        // Before the agent can touch anything. A failure shows in the diff.
        let row = &self.sessions[i].row;
        if row.turn == 0
            && let Some(project) = self.project(&row.summary.project_id)
        {
            let project = std::path::PathBuf::from(&project.path);
            let store = self.diff_store(&row.summary.id);
            self.sessions[i].row.diff_base = diff::snapshot(&project, &store).ok();
        }
        let state = &mut self.sessions[i];
        let Some(mut item) = state.queue.pop_front() else {
            return;
        };
        let number = state.row.turn + 1;
        let selected = state.row.summary.mode.selected;
        let delivery = match harness {
            HarnessKind::OpenCode => ModeDelivery::Accumulate,
            _ => ModeDelivery::Replace,
        };
        let application = ModeApplication {
            mode: selected,
            turn: number,
            delivery,
            source_path: mode.path.display().to_string(),
            content_hash: mode.content_hash,
            source_modified_at: mode
                .modified
                .duration_since(std::time::UNIX_EPOCH)
                .ok()
                .map(|d| d.as_millis() as u64),
            missing_features: Vec::new(),
        };
        let switched = state
            .row
            .summary
            .mode
            .applied
            .as_ref()
            .is_some_and(|a| a.mode != selected);

        item.turn = Some(number);
        let ItemBody::UserMessage {
            text,
            skill,
            queued,
            images,
        } = &mut item.body
        else {
            return;
        };
        *queued = false;
        let images = images.clone();
        let mut message = match skill {
            Some(skill) => format!("/{} {text}", skill.id),
            None => text.clone(),
        };
        let mut notices = Vec::new();
        if switched {
            let name = mode.mode.as_str();
            notices.push(format!(
                "[rabbit] 모드가 {name}으로 바뀌었다. 이전 모드의 지시는 더 이상 유효하지 않다."
            ));
        }
        notices.extend(state.row.notice.take());
        if !notices.is_empty() {
            let notice = notices.join("\n");
            // A slash command has to stay first.
            message = if message.is_empty() {
                notice
            } else if message.starts_with('/') {
                format!("{message}\n\n{notice}")
            } else {
                format!("{notice}\n\n{message}")
            };
        }
        state.row.turn = number;
        state.active = Some(Turn {
            number,
            text: message,
            images,
            application: Some(application),
            mode_text: mode.body,
            started: false,
            interrupting: false,
            reused: false,
            error: None,
            mockups_before: state.row.summary.design.mockups.len(),
        });
        let session = state.id();
        self.update_item(i, item.clone());
        log_store(self.store.move_to_end(&session, &item.id));
        self.take_baseline(i);
        self.changed(i);

        let gate = self.gate_dir(i);
        let reusable = self.sessions[i].proc.as_ref().is_some_and(|proc| {
            // A process started gated would keep prompting after the stage.
            if (proc.gated && gate.is_none()) || proc.model != self.sessions[i].row.summary.model {
                return false;
            }
            // Only a new process takes another effort.
            if proc.effort != self.sessions[i].row.summary.effort {
                return false;
            }
            // A changed configuration may hold a new `deny`.
            if matches!(&proc.handle, Handle::OpenCode(s) if s.rules_outdated()) {
                return false;
            }
            let turn = self.sessions[i].active.as_ref();
            turn.and_then(|t| t.application.as_ref())
                .is_some_and(|a| a.mode == proc.mode && a.content_hash == proc.mode_hash)
        });
        if reusable {
            if let Some(turn) = &mut self.sessions[i].active {
                turn.reused = true;
            }
            if let Some(proc) = &self.sessions[i].proc {
                proc.handle.set_write_gate(gate);
            }
            self.send_turn(i).await;
        } else {
            self.launch(i);
        }
    }

    /// Replace the process: close the old one, then resume with the new mode.
    fn launch(&mut self, i: usize) {
        let cwd = self
            .project(&self.sessions[i].row.summary.project_id)
            .map(|p| p.path.clone());
        let gate = self.gate_dir(i);
        let state = &mut self.sessions[i];
        let turn = state.active.as_ref();
        let turn = turn.and_then(|t| Some((t.application.clone()?, t.mode_text.clone())));
        let (Some(cwd), Some((application, mode_text))) = (cwd, turn) else {
            return;
        };
        state.generation += 1;
        let generation = state.generation;
        let session = state.id();
        let old = state.proc.take();
        let harness = state.row.summary.harness;
        // Whatever the old process asked can no longer be answered.
        self.drop_prompts(i);
        if harness == HarnessKind::OpenCode {
            let launch = opencode::Launch {
                session,
                generation,
                cwd,
                application,
                mode_text,
            };
            return self.launch_opencode(launch, old);
        }
        let state = &mut self.sessions[i];

        let mut options = SessionOptions::new(cwd);
        options.program = self.config.claude.clone();
        options.extra_args = self.config.claude_args.clone();
        let model = state.row.summary.model.clone();
        options.model = Some(model.clone());
        let effort = state.row.summary.effort;
        options.effort = effort.map(|e| e.as_str().to_owned());
        options.resume = state.row.harness_session.clone();
        // The text that was hashed, not whatever the file holds later.
        options.mode_text = Some(mode_text);
        let gated = gate.is_some();
        options.write_gate = gate;
        if let Some(program) = &self.config.gate_program {
            let server = serde_json::json!({"mcpServers": {"rabbit": {
                "type": "stdio",
                "command": program,
                "args": ["design-gate", design::mockup_dir(&session)],
            }}});
            // Before the extra arguments: the flag takes several values.
            options
                .extra_args
                .splice(..0, ["--mcp-config".into(), server.to_string()]);
        }

        // Every edit is judged before it runs (FR-23).
        let mut reviews = options.review_edits();
        let mailbox = self.mailbox.clone();
        tokio::spawn(async move {
            if let Some(old) = old {
                old.close().await;
            }
            match Session::spawn(options).await {
                Ok((handle, mut events)) => {
                    let (exit, exited) = oneshot::channel();
                    let proc = Proc {
                        handle: Handle::Claude(handle),
                        mode: application.mode,
                        mode_hash: application.content_hash,
                        model,
                        effort,
                        effort_report: EffortReport::Unknown,
                        confirmed: false,
                        gated,
                        exited,
                    };
                    let launched = Msg::Launched {
                        session: session.clone(),
                        generation,
                        result: Ok(proc),
                    };
                    // Sent first, so it precedes every event of this process.
                    if mailbox.send(launched).is_err() {
                        return;
                    }
                    loop {
                        let msg = tokio::select! {
                            // The tool call is announced before its review.
                            biased;
                            event = events.recv() => match event {
                                Some(event) => Msg::Harness {
                                    session: session.clone(),
                                    generation,
                                    event: HarnessEvent::Claude(Box::new(event)),
                                },
                                None => break,
                            },
                            Some(edit) = reviews.recv() => Msg::FileEdit {
                                session: session.clone(),
                                generation,
                                edit,
                            },
                        };
                        // A dropped edit counts as denied.
                        if mailbox.send(msg).is_err() {
                            break;
                        }
                    }
                    // Nobody waits unless the process is being replaced.
                    let _ = exit.send(());
                }
                Err(error) => {
                    let _ = mailbox.send(Msg::Launched {
                        session,
                        generation,
                        result: Err(error.to_string()),
                    });
                }
            }
        });
    }

    pub async fn launched(
        &mut self,
        session: &SessionId,
        generation: u64,
        result: Result<Proc, String>,
    ) {
        let current = self
            .find(session)
            .ok()
            .filter(|&i| self.sessions[i].generation == generation);
        match (current, result) {
            (Some(i), Ok(proc)) => {
                // The stage may have changed while the process started.
                proc.handle.set_write_gate(self.gate_dir(i));
                // Asked ahead of the message, so the answer precedes the turn.
                // Fails only when the process is gone, which sending reports.
                if let Handle::Claude(session) = &proc.handle {
                    let _ = session.request_settings().await;
                }
                self.sessions[i].proc = Some(proc);
                self.send_turn(i).await;
            }
            (Some(i), Err(mut message)) => {
                // Retrying the same resume would fail forever. The turn says so
                // and the next message starts a new conversation.
                if message.contains("No conversation found") {
                    self.sessions[i].row.harness_session = None;
                    message = format!(
                        "이전 대화를 찾을 수 없어 이어 갈 수 없습니다. \
                         다음 메시지는 새 대화로 시작합니다. ({message})"
                    );
                }
                // The adapter's words for a login that is missing.
                if self.sessions[i].row.summary.harness == HarnessKind::OpenCode
                    && message.starts_with("opencode needs a login")
                    && let Some(mut info) = self.opencode.clone()
                    && let Availability::Ready { version } = info.availability
                {
                    info.availability = Availability::LoginRequired { version };
                    self.set_harness(info);
                }
                self.restart_failed(i, message);
            }
            (None, Ok(proc)) => proc.handle.kill(),
            (None, Err(_)) => {}
        }
    }

    pub fn restart_failed(&mut self, i: usize, message: String) {
        self.sessions[i].failure = Some(ModeFailure::HarnessRestartFailed {
            message: message.clone(),
        });
        self.finish_turn(i, TurnOutcome::Failed { message });
    }

    async fn send_turn(&mut self, i: usize) {
        let state = &self.sessions[i];
        let (Some(proc), Some(turn)) = (&state.proc, &state.active) else {
            return;
        };
        let reused = turn.reused;
        // Neither is the process's fault: the turn fails and it stays.
        let images = if !turn.images.is_empty() && !proc.handle.takes_images() {
            Err("이 OpenCode는 이미지를 받지 않습니다".to_owned())
        } else {
            attachments::load(&self.config.data_dir, &turn.images)
        };
        let images = match images {
            Ok(images) => images,
            Err(message) => return self.finish_turn(i, TurnOutcome::Failed { message }),
        };
        if let Err(error) = proc.handle.send(&turn.text, images).await {
            self.sessions[i].proc = None;
            if reused {
                // It died while idle: nothing was delivered, so start another.
                if let Some(turn) = &mut self.sessions[i].active {
                    turn.reused = false;
                }
                self.launch(i);
            } else {
                self.restart_failed(i, error);
            }
        }
    }

    pub async fn interrupt(&mut self, session: &SessionId) -> Result<Reply, ProtocolError> {
        let i = self.find(session)?;
        let state = &mut self.sessions[i];
        let Some(turn) = &mut state.active else {
            // Only a background subagent waiting for an answer: stop that.
            return self.deny_prompts(i).await;
        };
        turn.interrupting = true;
        let number = turn.number;
        match &state.proc {
            // Still starting: nothing was sent yet.
            None => {
                state.generation += 1;
                self.finish_turn(i, TurnOutcome::Interrupted);
            }
            Some(proc) => {
                proc.handle.interrupt().await;
                let grace = match proc.handle {
                    Handle::Claude(_) => INTERRUPT_GRACE,
                    Handle::OpenCode(_) => OPENCODE_INTERRUPT_GRACE,
                };
                let (mailbox, session, generation) =
                    (self.mailbox.clone(), session.clone(), state.generation);
                tokio::spawn(async move {
                    tokio::time::sleep(grace).await;
                    let _ = mailbox.send(Msg::InterruptDeadline {
                        session,
                        generation,
                        turn: number,
                    });
                });
            }
        }
        Ok(Reply::Ok)
    }

    /// The harness ignored the interrupt; kill it.
    pub fn interrupt_deadline(&mut self, session: &SessionId, generation: u64, turn: TurnNumber) {
        let Ok(i) = self.find(session) else { return };
        let state = &mut self.sessions[i];
        if state.generation != generation || state.active.as_ref().is_none_or(|t| t.number != turn)
        {
            return;
        }
        state.generation += 1;
        if let Some(proc) = state.proc.take() {
            proc.handle.kill();
        }
        self.drop_prompts(i);
        self.finish_turn(i, TurnOutcome::Interrupted);
    }

    async fn deny_prompts(&mut self, i: usize) -> Result<Reply, ProtocolError> {
        let prompts: Vec<_> = self.sessions[i].prompts.keys().cloned().collect();
        if prompts.is_empty() {
            return Err(fail(ErrorCode::NotRunning, "no turn is running"));
        }
        for id in prompts {
            let Some(prompt) = self.close_prompt(&id, i) else {
                continue;
            };
            if let Some(Handle::OpenCode(session)) =
                self.sessions[i].proc.as_ref().map(|p| &p.handle)
            {
                use rabbit_opencode::PermissionDecision as Answer;
                // Fails only when it was withdrawn or the process is gone.
                let _ = session
                    .respond_permission(&prompt.request_id, Answer::deny("Interrupted."))
                    .await;
            }
            if let PromptKind::Tool(tool) = prompt.kind {
                self.set_tool_status(i, &tool, ToolStatus::Denied);
            }
        }
        self.changed(i);
        Ok(Reply::Ok)
    }

    /// A turn the harness starts by itself, e.g. when background work finishes.
    fn ensure_turn(&mut self, i: usize) -> TurnNumber {
        let state = &mut self.sessions[i];
        if let Some(turn) = &state.active {
            return turn.number;
        }
        state.row.turn += 1;
        let number = state.row.turn;
        state.active = Some(Turn {
            number,
            text: String::new(),
            images: Vec::new(),
            application: None,
            mode_text: String::new(),
            started: true,
            interrupting: false,
            reused: false,
            error: None,
            mockups_before: state.row.summary.design.mockups.len(),
        });
        self.take_baseline(i);
        self.changed(i);
        number
    }

    fn parent_item(&self, i: usize, parent: Option<&String>) -> Option<ItemId> {
        let tools = &self.sessions[i].tools;
        parent
            .and_then(|p| tools.get(p))
            .map(|item| item.id.clone())
    }

    pub fn end_stream(&mut self, i: usize, parent: &Option<String>) {
        if let Some(mut item) = self.sessions[i].streams.remove(parent) {
            if let ItemBody::AssistantText { streaming, .. } = &mut item.body {
                *streaming = false;
            }
            self.update_item(i, item);
        }
    }

    pub async fn harness_event(&mut self, i: usize, event: Harness) {
        match event {
            Harness::Ready { commands, models } => {
                self.offer_models(&models);
                self.sessions[i].descriptions = commands
                    .into_iter()
                    .map(|c| (c.name, c.description))
                    .collect();
            }
            Harness::Init(init) => {
                self.ensure_turn(i);
                let state = &mut self.sessions[i];
                state.row.harness_session = Some(init.session_id);
                state.reported = Some((init.skills, init.slash_commands));
                state.figma = Some(
                    init.tools
                        .iter()
                        .any(|t| t.starts_with("mcp__") && t.to_lowercase().contains("figma")),
                );
                let Some(turn) = &mut state.active else {
                    return;
                };
                turn.started = true;
                let number = turn.number;
                if let Some(proc) = &mut state.proc {
                    proc.confirmed = true;
                    state.row.summary.effort_state.applied = Some(EffortApplication {
                        selected: proc.effort,
                        report: proc.effort_report,
                        turn: number,
                    });
                    state.row.summary.model_state.applied = Some(ModelApplication {
                        model: proc.model.clone(),
                        reported: init.model,
                        turn: number,
                    });
                    state.delivered = true;
                }
                if let Some(application) = turn.application.take() {
                    self.delivered(i, number, application);
                }
                self.check_figma(i);
                self.changed(i);
            }
            Harness::Settings { effort } => self.effort_reported(i, effort),
            Harness::TextDelta { text, parent, .. } => {
                let turn = self.ensure_turn(i);
                if let Some(item) = self.sessions[i].streams.get_mut(&parent) {
                    if let ItemBody::AssistantText { text: all, .. } = &mut item.body {
                        all.push_str(&text);
                    }
                    let item_id = item.id.clone();
                    let session_id = self.sessions[i].id();
                    self.hub.emit(Event::TextDelta {
                        session_id,
                        item_id,
                        text,
                    });
                } else {
                    let item = new_item(
                        Some(turn),
                        self.parent_item(i, parent.as_ref()),
                        ItemBody::AssistantText {
                            text,
                            streaming: true,
                        },
                    );
                    self.sessions[i].streams.insert(parent, item.clone());
                    self.add_item(i, item);
                }
            }
            Harness::Text { text, parent, .. } => {
                let turn = self.ensure_turn(i);
                let body = ItemBody::AssistantText {
                    text,
                    streaming: false,
                };
                match self.sessions[i].streams.remove(&parent) {
                    Some(mut item) => {
                        item.body = body;
                        self.update_item(i, item);
                    }
                    None => {
                        let parent = self.parent_item(i, parent.as_ref());
                        self.add_item(i, new_item(Some(turn), parent, body));
                    }
                }
            }
            Harness::ToolStart(call) => {
                let turn = self.ensure_turn(i);
                self.end_stream(i, &call.parent);
                // Shown as a question card instead.
                if call.name != "AskUserQuestion" {
                    let parent = self.parent_item(i, call.parent.as_ref());
                    let (name, input) = (call.name.clone(), call.input.clone());
                    self.tool_item(i, turn, parent, &call.id, call.name, call.input);
                    if name == GATE_TOOL {
                        self.agent_declared(i, &input);
                    }
                }
            }
            Harness::ToolResult {
                id,
                content,
                is_error,
                ..
            } => {
                self.tool_result(i, &id, &content, is_error);
                if self.scan_mockups(i) {
                    self.changed(i);
                }
            }
            Harness::PermissionRequest(request) => self.permission(i, request).await,
            Harness::PermissionCancelled { request_id } => self.withdraw(i, &request_id),
            Harness::TurnEnd(end) => {
                let state = &mut self.sessions[i];
                if !end.session_id.is_empty() {
                    state.row.harness_session = Some(end.session_id.clone());
                }
                let Some(turn) = &state.active else { return };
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
            Harness::Error { kind, message } => {
                if kind.as_deref() == Some("unparsed") {
                    return;
                }
                if kind.as_deref() == Some("authentication_failed") {
                    let mut info = self.harness.clone();
                    if let Availability::Ready { version } = info.availability {
                        info.availability = Availability::LoginRequired { version };
                        self.set_harness(info);
                    }
                }
                if let Some(turn) = &mut self.sessions[i].active {
                    turn.error = Some(message);
                }
            }
            Harness::Exited { code, stderr } => {
                let state = &mut self.sessions[i];
                state.proc = None;
                let Some(turn) = &state.active else { return };
                if turn.interrupting {
                    return self.finish_turn(i, TurnOutcome::Interrupted);
                }
                let code = code.map_or_else(|| "signal".into(), |c| c.to_string());
                let tail: String = stderr.trim().chars().take(500).collect();
                let message = format!("claude exited ({code}) {tail}");
                // A process that had worked before did not fail to restart.
                if turn.started || turn.reused {
                    self.finish_turn(i, TurnOutcome::Failed { message });
                } else {
                    self.restart_failed(i, message);
                }
            }
            Harness::Unknown(_) => {}
        }
    }

    /// What the running process says its effort is. Shown as applied only once
    /// it has started a turn.
    fn effort_reported(&mut self, i: usize, effort: Option<String>) {
        let report = match effort {
            None => EffortReport::Unsupported,
            Some(word) => serde_json::from_value(Value::String(word))
                .map_or(EffortReport::Unknown, |effort| EffortReport::Level {
                    effort,
                }),
        };
        let state = &mut self.sessions[i];
        let Some(proc) = &mut state.proc else {
            return;
        };
        proc.effort_report = report;
        if proc.confirmed
            && let Some(applied) = &mut state.row.summary.effort_state.applied
        {
            applied.report = report;
            self.changed(i);
        }
    }

    /// Replace the built-in model aliases with what `claude` offers. Its
    /// "default" entry and the older overflow ones are left out.
    fn offer_models(&mut self, models: &Value) {
        // Once any entry mentions effort, silence about it means none.
        let knows_effort = models
            .as_array()
            .is_some_and(|all| all.iter().any(|m| m["supportsEffort"] == true));
        let offered: Vec<ModelInfo> = models
            .as_array()
            .into_iter()
            .flatten()
            .filter(|m| m["overflow"] != true && m["value"] != "default")
            .filter_map(|m| {
                let id = m["value"].as_str().filter(|v| !v.starts_with('-'))?;
                Some(ModelInfo {
                    id: id.into(),
                    display_name: m["displayName"].as_str().unwrap_or(id).into(),
                    provider: "Anthropic".into(),
                    experimental: false,
                    description: m["description"].as_str().map(str::to_owned),
                    effort_levels: knows_effort.then(|| effort_levels(m)),
                })
            })
            .collect();
        if !offered.is_empty() {
            self.cli_models = offered;
            self.set_harness(self.harness.clone());
        }
    }

    /// The harness started the turn with this mode: record it (FR-07).
    pub fn delivered(&mut self, i: usize, number: TurnNumber, application: ModeApplication) {
        let session = self.sessions[i].id();
        log_store(self.store.record_delivery(&session, &application));
        let mode = &mut self.sessions[i].row.summary.mode;
        let changed = mode.applied.as_ref().is_none_or(|a| {
            a.mode != application.mode || a.content_hash != application.content_hash
        });
        mode.applied = Some(application.clone());
        self.sessions[i].delivered = true;
        if changed {
            let item = new_item(Some(number), None, ItemBody::ModeApplied(application));
            self.add_item(i, item);
        }
    }

    pub fn tool_item(
        &mut self,
        i: usize,
        turn: TurnNumber,
        parent: Option<ItemId>,
        tool: &str,
        name: String,
        input: Value,
    ) {
        if self.sessions[i].tools.contains_key(tool) {
            return;
        }
        let item = new_item(
            Some(turn),
            parent,
            ItemBody::ToolCall {
                summary: summary(&name, &input),
                name,
                input,
                status: ToolStatus::Running,
                output: None,
                ended_at: None,
            },
        );
        self.sessions[i].tools.insert(tool.to_owned(), item.clone());
        self.add_item(i, item);
    }

    pub fn tool_result(&mut self, i: usize, tool: &str, content: &Value, is_error: bool) {
        let Some(item) = self.sessions[i].tools.get_mut(tool) else {
            return;
        };
        if let ItemBody::ToolCall {
            status,
            output,
            ended_at,
            ..
        } = &mut item.body
        {
            ended_at.get_or_insert_with(now);
            if *status != ToolStatus::Denied {
                *status = if is_error {
                    ToolStatus::Failed
                } else {
                    ToolStatus::Succeeded
                };
            }
            *output = Some(text_of(content));
        }
        let item = item.clone();
        self.update_item(i, item);
    }

    /// A screen edit outside a stage opens one instead of running (FR-23).
    pub fn review_edit(&mut self, i: usize, edit: FileEdit) {
        let summary = &self.sessions[i].row.summary;
        let guarded = summary.design.phase == DesignPhase::None
            && self.project(&summary.project_id).is_some_and(|p| {
                design::edits_screen(p.path.as_ref(), &edit.tool_name, &edit.input)
            });
        if !guarded {
            return edit.proceed();
        }
        let dir = design::mockup_dir(&summary.id);
        let turn = self.ensure_turn(i);
        // The gate is on before the agent hears back.
        self.enter_stage(i, DesignTrigger::PatternGuard);
        if let Some(tool) = edit.tool_use_id.clone() {
            let (name, input) = (edit.tool_name.clone(), edit.input.clone());
            self.tool_item(i, turn, None, &tool, name, input);
            self.set_tool_status(i, &tool, ToolStatus::Denied);
        }
        edit.deny(format!(
            "[rabbit] 화면 파일이라 편집을 거부했다. {}",
            design::instructions(&dir)
        ));
    }

    /// Requests the daemon answers itself: the design tool is ours, and writes
    /// into the mockup folder pass (FR-24; the adapter refuses anything that
    /// resolves outside it).
    fn auto_allowed(&self, i: usize, request: &PermissionRequest) -> bool {
        // A question is not an approval: it needs the user's answer.
        let everything = self.allow_all && request.questions().is_none();
        everything
            || request.tool_name == GATE_TOOL
            || self.edits_mockup(i, &request.tool_name, &request.input)
    }

    async fn permission(&mut self, i: usize, request: PermissionRequest) {
        let turn = self.ensure_turn(i);
        if self.auto_allowed(i, &request) {
            if let Some(Handle::Claude(session)) = self.sessions[i].proc.as_ref().map(|p| &p.handle)
            {
                // Fails only when the request was withdrawn or the gate refused.
                let _ = session
                    .respond_permission(&request.request_id, PermissionDecision::allow())
                    .await;
            }
            return;
        }
        let prompt_id = PromptId(random_hex(8));
        let kind = if let Some(questions) = request.questions() {
            let questions = questions
                .into_iter()
                .map(|q| Question {
                    header: q.header,
                    question: q.question,
                    options: q
                        .options
                        .into_iter()
                        .map(|o| QuestionOption {
                            label: o.label,
                            description: o.description,
                        })
                        .collect(),
                    multi_select: q.multi_select,
                })
                .collect();
            let item = new_item(
                Some(turn),
                None,
                ItemBody::Question {
                    prompt_id: prompt_id.clone(),
                    questions,
                    answers: None,
                },
            );
            self.add_item(i, item.clone());
            PromptKind::Question(item)
        } else {
            let tool = request
                .tool_use_id
                .clone()
                .unwrap_or_else(|| request.request_id.clone());
            self.tool_item(i, turn, None, &tool, request.tool_name, request.input);
            let status = ToolStatus::AwaitingApproval {
                prompt_id: prompt_id.clone(),
            };
            self.set_tool_status(i, &tool, status);
            PromptKind::Tool(tool)
        };
        let prompt = Prompt {
            request_id: request.request_id,
            kind,
            child: false,
        };
        self.sessions[i].prompts.insert(prompt_id, prompt);
        self.changed(i);
    }

    /// The harness no longer asks.
    pub fn withdraw(&mut self, i: usize, request_id: &str) {
        let prompt = self.sessions[i]
            .prompts
            .iter()
            .find(|(_, p)| p.request_id == request_id)
            .map(|(id, _)| id.clone());
        if let Some(prompt) = prompt {
            self.cancel_prompt(i, &prompt);
            self.changed(i);
        }
    }

    /// The process that asked is gone, or about to be.
    pub fn drop_prompts(&mut self, i: usize) {
        self.settle_unreported(i);
        let prompts: Vec<_> = self.sessions[i].prompts.keys().cloned().collect();
        for prompt in prompts {
            self.cancel_prompt(i, &prompt);
        }
    }

    /// OpenCode does not report what a background subagent's allowed call did.
    pub fn settle_unreported(&mut self, i: usize) {
        for tool in std::mem::take(&mut self.sessions[i].unreported) {
            let Some(item) = self.sessions[i].tools.get_mut(&tool) else {
                continue;
            };
            if let ItemBody::ToolCall {
                status,
                output,
                ended_at,
                ..
            } = &mut item.body
                && *status == ToolStatus::Running
            {
                *status = ToolStatus::Succeeded;
                *output = Some("허용함 · 실행 결과는 알 수 없음".into());
                ended_at.get_or_insert_with(now);
                let item = item.clone();
                self.update_item(i, item);
            }
        }
    }

    /// Close a prompt nobody will answer.
    fn cancel_prompt(&mut self, i: usize, prompt: &PromptId) {
        match self.close_prompt(prompt, i).map(|p| p.kind) {
            Some(PromptKind::Tool(tool)) => self.set_tool_status(i, &tool, ToolStatus::Cancelled),
            Some(PromptKind::Question(mut item)) => {
                if let ItemBody::Question { answers, .. } = &mut item.body {
                    *answers = Some(Vec::new());
                }
                self.update_item(i, item);
            }
            None => {}
        }
    }

    pub fn finish_turn(&mut self, i: usize, outcome: TurnOutcome) {
        let parents: Vec<_> = self.sessions[i].streams.keys().cloned().collect();
        for parent in parents {
            self.end_stream(i, &parent);
        }
        // A background subagent goes on waiting for its answer.
        let prompts: Vec<_> = self.sessions[i]
            .prompts
            .iter()
            .filter(|(_, p)| !p.child)
            .map(|(id, _)| id.clone())
            .collect();
        for prompt in prompts {
            self.cancel_prompt(i, &prompt);
        }
        self.settle_unreported(i);
        if outcome != TurnOutcome::Completed {
            let unfinished: Vec<_> = self.sessions[i]
                .tools
                .iter()
                .filter(|(_, item)| {
                    matches!(&item.body, ItemBody::ToolCall { status, .. }
                        if *status == ToolStatus::Running)
                })
                .map(|(id, _)| id.clone())
                .collect();
            for tool in unfinished {
                self.set_tool_status(i, &tool, ToolStatus::Cancelled);
            }
        }
        let Some(turn) = self.sessions[i].active.take() else {
            return;
        };
        self.design_turn_end(i, turn.mockups_before);
        let item = new_item(Some(turn.number), None, ItemBody::TurnEnded { outcome });
        self.add_item(i, item);
        self.changed(i);
    }
}

/// Levels of one entry of the CLI's model list; unknown words are dropped.
fn effort_levels(model: &Value) -> Vec<Effort> {
    model["supportedEffortLevels"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|level| serde_json::from_value(level.clone()).ok())
        .collect()
}

/// One line for a tool card.
fn summary(name: &str, input: &Value) -> String {
    let line = [
        "command",
        "file_path",
        "notebook_path",
        "pattern",
        "description",
        "url",
        "query",
        "skill",
        // OpenCode's file tools; last, as searches have one next to a pattern.
        "path",
    ]
    .iter()
    .find_map(|key| input[key].as_str())
    .unwrap_or(name);
    line.lines()
        .next()
        .unwrap_or_default()
        .chars()
        .take(200)
        .collect()
}

/// Tool result content as text, capped.
fn text_of(content: &Value) -> String {
    let mut text = match content {
        Value::String(text) => text.clone(),
        Value::Array(blocks) => blocks
            .iter()
            .filter_map(|b| b["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        Value::Null => String::new(),
        other => other.to_string(),
    };
    if text.len() > MAX_OUTPUT {
        text.truncate(text.floor_char_boundary(MAX_OUTPUT));
        text.push_str("\n… (truncated)");
    }
    text
}
