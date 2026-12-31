//! Settings for one process, passed in `OPENCODE_CONFIG_CONTENT` so that no
//! file of the user's is touched. OpenCode layers it above the user's global
//! and project config and concatenates the lists.

use std::path::Path;

use serde_json::{Map, Value, json};

pub(crate) const VAR: &str = "OPENCODE_CONFIG_CONTENT";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Effect {
    Allow,
    Ask,
    Deny,
}

/// One entry of OpenCode's `permissions` list. The last matching rule wins.
/// `*` in either pattern matches anything.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PermissionRule {
    /// `edit`, `shell`, `webfetch`, `external_directory`, `<server>_<tool>`...
    pub action: String,
    pub resource: String,
    pub effect: Effect,
}

/// Ask before file edits, commands, web fetches, and everything whose action
/// name has an underscore (MCP tools, access outside the folder).
///
/// For these actions they replace the user's `allow` rules with a question.
/// The user's `deny` rules stay in force.
pub fn ask_before_changes() -> Vec<PermissionRule> {
    ["edit", "shell", "webfetch", "*_*"]
        .map(|action| PermissionRule {
            action: action.to_owned(),
            resource: "*".to_owned(),
            effect: Effect::Ask,
        })
        .into()
}

/// The value for [`VAR`], keeping what `existing` already holds. `None` when
/// there is nothing to add.
pub(crate) fn content(
    existing: Option<&str>,
    rules: &[PermissionRule],
    agents: &[(String, Vec<PermissionRule>)],
    instructions: &[&Path],
) -> Result<Option<String>, String> {
    if rules.is_empty() && instructions.is_empty() {
        return Ok(None);
    }
    let mut config: Map<String, Value> = match existing.filter(|e| !e.trim().is_empty()) {
        Some(text) => serde_json::from_str(text)
            .map_err(|e| format!("{VAR} is set but is not a JSON object: {e}"))?,
        None => Map::new(),
    };
    append(
        &mut config,
        "permissions",
        rules.iter().map(entry).collect(),
    )?;
    let instructions = instructions.iter().map(|p| json!(p.to_string_lossy()));
    append(&mut config, "instructions", instructions.collect())?;
    for (id, rules) in agents {
        let agent = config
            .entry("agents")
            .or_insert_with(|| json!({}))
            .as_object_mut()
            .ok_or_else(|| format!("`agents` in {VAR} is not an object"))?
            .entry(id.clone())
            .or_insert_with(|| json!({}))
            .as_object_mut()
            .ok_or_else(|| format!("`agents.{id}` in {VAR} is not an object"))?;
        append(agent, "permissions", rules.iter().map(entry).collect())?;
    }
    Ok(Some(Value::Object(config).to_string()))
}

fn entry(rule: &PermissionRule) -> Value {
    let effect = match rule.effect {
        Effect::Allow => "allow",
        Effect::Ask => "ask",
        Effect::Deny => "deny",
    };
    json!({"action": rule.action, "resource": rule.resource, "effect": effect})
}

fn append(into: &mut Map<String, Value>, key: &str, values: Vec<Value>) -> Result<(), String> {
    if values.is_empty() {
        return Ok(());
    }
    match into.entry(key).or_insert_with(|| json!([])) {
        Value::Array(list) => {
            list.extend(values);
            Ok(())
        }
        _ => Err(format!("`{key}` in {VAR} is not a list")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adds_to_what_is_already_set() {
        let existing = r#"{"model":"a/b","instructions":["x.md"],
            "permissions":[{"action":"shell","resource":"*","effect":"allow"}]}"#;
        let agent = vec![("build".to_owned(), ask_before_changes())];
        let text = content(
            Some(existing),
            &ask_before_changes(),
            &agent,
            &[Path::new("/t/m.md")],
        )
        .unwrap()
        .unwrap();
        let value: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(value["model"], "a/b");
        assert_eq!(value["instructions"], json!(["x.md", "/t/m.md"]));
        assert_eq!(value["permissions"].as_array().unwrap().len(), 5);
        assert_eq!(value["permissions"][2]["action"], "shell");
        assert_eq!(value["permissions"][2]["effect"], "ask");
        assert_eq!(value["agents"]["build"]["permissions"][0]["action"], "edit");
    }

    #[test]
    fn leaves_the_variable_alone_or_refuses() {
        let asks = ask_before_changes();
        assert_eq!(content(Some("junk"), &[], &[], &[]), Ok(None));
        assert!(content(Some("junk"), &asks, &[], &[]).is_err());
        assert!(content(Some(r#"{"permissions":{}}"#), &asks, &[], &[]).is_err());
    }
}
