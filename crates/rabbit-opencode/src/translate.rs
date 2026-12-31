//! `session/update` notifications and permission requests, turned into events.
//! ACP streams text and sends a tool call in pieces; this holds the pieces.

use std::collections::{BTreeMap, HashMap, HashSet};

use serde_json::{Value, json};

use crate::event::{
    Choice, CommandInfo, Config, Event, OptionKind, PermissionOption, PermissionRequest, ToolCall,
};

/// Where OpenCode says which subagent session an update belongs to.
const CHILD: &str = "opencode/child-session";

#[derive(Default)]
struct Tool {
    name: Option<String>,
    title: Option<String>,
    kind: Option<String>,
    input: Value,
    locations: Vec<String>,
    parent: Option<String>,
    started: bool,
}

impl Tool {
    fn merge(&mut self, call: &Value) {
        let take = |slot: &mut Option<String>, key: &str| {
            if let Some(value) = call[key].as_str().filter(|v| !v.is_empty()) {
                *slot = Some(value.to_owned());
            }
        };
        take(&mut self.name, "name");
        take(&mut self.title, "title");
        take(&mut self.kind, "kind");
        if has_input(&call["rawInput"]) || (self.input.is_null() && !call["rawInput"].is_null()) {
            self.input = call["rawInput"].clone();
        }
        let locations = paths(&call["locations"]);
        if !locations.is_empty() {
            self.locations = locations;
        }
        if let Some(parent) = parent(call) {
            self.parent = Some(parent);
        }
    }

    fn name(&self) -> String {
        [&self.name, &self.kind, &self.title]
            .into_iter()
            .flatten()
            .next()
            .map_or_else(|| "tool".to_owned(), Clone::clone)
    }

    fn call(&self, id: &str) -> ToolCall {
        ToolCall {
            id: id.to_owned(),
            name: self.name(),
            title: self.title.clone(),
            kind: self.kind.clone(),
            input: if self.input.is_null() {
                json!({})
            } else {
                self.input.clone()
            },
            locations: self.locations.clone(),
            parent: self.parent.clone(),
        }
    }
}

#[derive(Default)]
pub(crate) struct Translator {
    tools: HashMap<String, Tool>,
    finished: HashSet<String>,
    /// Text of the block being streamed, by parent: its message id and so far.
    text: BTreeMap<Option<String>, (Option<String>, String)>,
    pub(crate) cost_usd: f64,
}

impl Translator {
    /// One `update` object. Config updates are not handled here.
    pub(crate) fn update(&mut self, update: &Value) -> Vec<Event> {
        let mut events = Vec::new();
        let parent = parent(update);
        let message_id = update["messageId"].as_str().map(str::to_owned);
        let chunk = update["content"]["text"].as_str();
        match (update["sessionUpdate"].as_str(), chunk) {
            (Some("agent_message_chunk"), Some(text)) => {
                if self
                    .text
                    .get(&parent)
                    .is_some_and(|(id, _)| *id != message_id)
                {
                    self.flush(&parent, &mut events);
                }
                let block = self
                    .text
                    .entry(parent.clone())
                    .or_insert_with(|| (message_id.clone(), String::new()));
                block.1.push_str(text);
                events.push(Event::TextDelta {
                    message_id,
                    text: text.to_owned(),
                    parent,
                });
            }
            (Some("agent_thought_chunk"), Some(text)) => events.push(Event::ThoughtDelta {
                message_id,
                text: text.to_owned(),
                parent,
            }),
            (Some("tool_call" | "tool_call_update"), _) => self.tool(update, &mut events),
            (Some("available_commands_update"), _) => events.push(Event::Commands(
                array(&update["availableCommands"])
                    .iter()
                    .map(|c| CommandInfo {
                        name: string(c, "name"),
                        description: string(c, "description"),
                    })
                    .collect(),
            )),
            (Some("usage_update"), _) => {
                let cost = update["cost"]["amount"]
                    .as_f64()
                    .filter(|_| update["cost"]["currency"] == "USD");
                if let Some(cost) = cost {
                    self.cost_usd = cost;
                }
                events.push(Event::Usage {
                    used: update["used"].as_u64().unwrap_or(0),
                    size: update["size"].as_u64().unwrap_or(0),
                    cost_usd: cost,
                });
            }
            _ => events.push(Event::Unknown(update.clone())),
        }
        events
    }

    fn tool(&mut self, update: &Value, events: &mut Vec<Event>) {
        let id = string(update, "toolCallId");
        // Providers may reuse an id for a later call.
        if update["sessionUpdate"] == "tool_call" {
            self.finished.remove(&id);
        }
        if self.finished.contains(&id) {
            return;
        }
        let tool = self.tools.entry(id.clone()).or_default();
        tool.merge(update);
        let status = update["status"].as_str();
        let done = matches!(status, Some("completed" | "failed"));
        // A pending call is still being written by the model: its input may be
        // empty or only part of it, such as a command's folder.
        if done
            || status == Some("in_progress")
            || (status != Some("pending") && has_input(&tool.input))
        {
            self.start(&id, events);
        }
        if done {
            let tool = self.tools.remove(&id);
            self.finished.insert(id.clone());
            events.push(Event::ToolResult {
                id,
                content: result_content(update),
                is_error: status == Some("failed"),
                parent: tool.and_then(|t| t.parent),
            });
        }
    }

    fn start(&mut self, id: &str, events: &mut Vec<Event>) {
        let Some(tool) = self.tools.get(id).filter(|t| !t.started) else {
            return;
        };
        let call = tool.call(id);
        self.flush(&call.parent, events);
        if let Some(tool) = self.tools.get_mut(id) {
            tool.started = true;
        }
        events.push(Event::ToolStart(call));
    }

    /// The params of `session/request_permission`. The tool is announced first
    /// if it has not been.
    pub(crate) fn permission(
        &mut self,
        request_id: String,
        params: &Value,
    ) -> (PermissionRequest, Vec<Event>) {
        let call = &params["toolCall"];
        let id = string(call, "toolCallId");
        let mut events = Vec::new();
        let mut asked = Tool::default();
        asked.merge(call);
        if !id.is_empty() && !self.finished.contains(&id) {
            self.tools.entry(id.clone()).or_default().merge(call);
            self.start(&id, &mut events);
        }
        let tool = self.tools.get(&id).unwrap_or(&asked);
        let merged = tool.call(&id);
        let request = PermissionRequest {
            request_id,
            tool_name: merged.name,
            display_name: asked.title.clone().or(merged.title),
            input: merged.input,
            tool_use_id: (!id.is_empty()).then_some(id),
            locations: merged.locations,
            content: array(&call["content"]).to_vec(),
            options: array(&params["options"])
                .iter()
                .filter_map(option)
                .collect(),
            parent: merged.parent,
        };
        (request, events)
    }

    fn flush(&mut self, parent: &Option<String>, events: &mut Vec<Event>) {
        if let Some((message_id, text)) = self.text.remove(parent) {
            events.push(Event::Text {
                message_id,
                text,
                parent: parent.clone(),
            });
        }
    }

    /// Complete the open text blocks and forget the main agent's unfinished
    /// tools. A background subagent's may still finish.
    pub(crate) fn end_turn(&mut self) -> Vec<Event> {
        let mut events = Vec::new();
        for (parent, (message_id, text)) in std::mem::take(&mut self.text) {
            events.push(Event::Text {
                message_id,
                text,
                parent,
            });
        }
        self.tools.retain(|_, tool| tool.parent.is_some());
        self.finished.clear();
        events
    }
}

/// The selectors in a `configOptions` array, and the id of each.
#[derive(Default, Clone)]
pub(crate) struct Selectors {
    pub(crate) config: Config,
    pub(crate) model: Option<String>,
    pub(crate) effort: Option<String>,
    pub(crate) agent: Option<String>,
}

pub(crate) fn selectors(options: &Value) -> Selectors {
    let mut found = Selectors::default();
    for option in array(options) {
        if option["type"].as_str().is_some_and(|t| t != "select") {
            continue;
        }
        let id = string(option, "id");
        let current = option["currentValue"].as_str().map(str::to_owned);
        let mut choices = choices(&option["options"]);
        match option["category"].as_str().unwrap_or(&id) {
            "model" => {
                found.model = Some(id);
                found.config.model = current;
                found.config.models = choices;
            }
            "thought_level" => {
                found.effort = Some(id);
                choices.retain(|c| c.value != "default");
                found.config.effort = current.filter(|c| c != "default");
                found.config.efforts = choices;
            }
            "mode" => {
                found.agent = Some(id);
                found.config.agent = current;
                found.config.agents = choices;
            }
            _ => {}
        }
    }
    found
}

/// Flat or grouped select options.
fn choices(options: &Value) -> Vec<Choice> {
    let mut found = Vec::new();
    for option in array(options) {
        if option["options"].is_array() {
            found.extend(choices(&option["options"]));
        } else if let Some(value) = option["value"].as_str() {
            found.push(Choice {
                value: value.to_owned(),
                name: option["name"].as_str().unwrap_or(value).to_owned(),
                description: option["description"].as_str().map(str::to_owned),
            });
        }
    }
    found
}

fn option(value: &Value) -> Option<PermissionOption> {
    let kind = match value["kind"].as_str()? {
        "allow_once" => OptionKind::AllowOnce,
        "allow_always" => OptionKind::AllowAlways,
        "reject_once" => OptionKind::RejectOnce,
        "reject_always" => OptionKind::RejectAlways,
        _ => return None,
    };
    Some(PermissionOption {
        id: value["optionId"].as_str()?.to_owned(),
        name: string(value, "name"),
        kind,
    })
}

/// Unwraps ACP's `{"type":"content","content":block}` envelopes.
fn result_content(update: &Value) -> Value {
    let mut blocks: Vec<Value> = array(&update["content"])
        .iter()
        .map(|block| match block["type"].as_str() {
            Some("content") => block["content"].clone(),
            _ => block.clone(),
        })
        .collect();
    if blocks.is_empty()
        && let Some(error) = update["rawOutput"]["error"].as_str()
    {
        blocks.push(json!({"type": "text", "text": error}));
    }
    Value::Array(blocks)
}

fn parent(update: &Value) -> Option<String> {
    update["_meta"][CHILD]["id"].as_str().map(str::to_owned)
}

fn has_input(input: &Value) -> bool {
    match input {
        Value::Null => false,
        Value::Object(fields) => !fields.is_empty(),
        _ => true,
    }
}

fn paths(locations: &Value) -> Vec<String> {
    array(locations)
        .iter()
        .filter_map(|l| l["path"].as_str().map(str::to_owned))
        .collect()
}

fn string(value: &Value, key: &str) -> String {
    value[key].as_str().unwrap_or_default().to_owned()
}

pub(crate) fn array(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}
