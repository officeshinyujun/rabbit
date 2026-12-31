//! Keeping the user's `deny` rules in force under the questions we add.
//!
//! OpenCode takes the last rule that matches, and configuration passed in the
//! environment comes after the user's global and project files. A plain `ask`
//! added there would turn the user's `deny` into a question. So the rules each
//! agent already has are read first, and everything from the first `deny` on is
//! said again after our questions.
//!
//! `opencode debug agents` is the source: it prints each agent with its final,
//! ordered rule list, and no credentials. Only `id` and `permissions` are
//! looked at, and none of the output is logged or put in an error.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, SystemTime};

use serde_json::Value;
use tokio::process::Command;
use tokio::time::timeout;

use crate::config::{Effect, PermissionRule};
use crate::process::GroupGuard;

const TIMEOUT: Duration = Duration::from_secs(30);

pub(crate) enum ReadError {
    Spawn(std::io::Error),
    /// Why, without anything the command printed.
    Other(String),
}

/// The ordered rules of every agent, as `program` sees them in `cwd`.
pub(crate) async fn effective(
    program: &Path,
    cwd: &Path,
    env: &[(String, String)],
    remove: &[&str],
) -> Result<Vec<(String, Vec<PermissionRule>)>, ReadError> {
    let mut command = Command::new(program);
    command
        .args(["debug", "agents", "--standalone"])
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .process_group(0)
        .kill_on_drop(true);
    for var in remove {
        command.env_remove(var);
    }
    command.env("PWD", cwd);
    command.envs(env.iter().map(|(k, v)| (k, v)));
    let child = command.spawn().map_err(ReadError::Spawn)?;
    // It starts a server of its own; nothing of that may stay behind.
    let _group = GroupGuard::new(child.id());
    let output = timeout(TIMEOUT, child.wait_with_output())
        .await
        .map_err(|_| ReadError::Other("`opencode debug agents` did not finish".into()))?
        .map_err(|e| ReadError::Other(format!("`opencode debug agents`: {e}")))?;
    if !output.status.success() {
        return Err(ReadError::Other(format!(
            "`opencode debug agents` failed ({})",
            output.status
        )));
    }
    parse(&output.stdout).ok_or_else(|| {
        ReadError::Other("`opencode debug agents` printed something unexpected".into())
    })
}

/// `None` for anything that is not fully understood: guessing could drop a
/// `deny`.
fn parse(output: &[u8]) -> Option<Vec<(String, Vec<PermissionRule>)>> {
    let value: Value = serde_json::from_slice(output).ok()?;
    let agents = value.as_array().filter(|a| !a.is_empty())?;
    agents
        .iter()
        .map(|agent| {
            let id = agent["id"].as_str()?.to_owned();
            let rules = agent["permissions"]
                .as_array()?
                .iter()
                .map(|rule| {
                    Some(PermissionRule {
                        action: rule["action"].as_str()?.to_owned(),
                        resource: rule["resource"].as_str()?.to_owned(),
                        effect: match rule["effect"].as_str()? {
                            "allow" => Effect::Allow,
                            "ask" => Effect::Ask,
                            "deny" => Effect::Deny,
                            _ => return None,
                        },
                    })
                })
                .collect::<Option<_>>()?;
            Some((id, rules))
        })
        .collect()
}

/// What to append to one agent, whose rules are `current`, so that `added`
/// applies and every `deny` in `current` still denies.
///
/// After `added` comes `current` again from its first `deny` on, so that the
/// last match is the same as before. A later `allow` there would also undo the
/// question, so `added` is repeated after it, narrowed to what it covers.
pub(crate) fn keep_denies(
    current: &[PermissionRule],
    added: &[PermissionRule],
) -> Vec<PermissionRule> {
    let mut rules = added.to_vec();
    let Some(first) = current.iter().position(|r| r.effect == Effect::Deny) else {
        return rules;
    };
    for rule in &current[first..] {
        rules.push(rule.clone());
        if rule.effect != Effect::Allow {
            continue;
        }
        for ours in added {
            match (
                meet(&ours.action, &rule.action),
                meet(&ours.resource, &rule.resource),
            ) {
                (Meet::Nothing, _) | (_, Meet::Nothing) => {}
                (Meet::Patterns(actions), Meet::Patterns(resources)) => {
                    for action in &actions {
                        for resource in &resources {
                            rules.push(PermissionRule {
                                action: action.clone(),
                                resource: resource.clone(),
                                effect: ours.effect,
                            });
                        }
                    }
                }
                // Cannot be written down. Asking for all of this `allow` errs
                // on the safe side and reaches no further than it did.
                _ => rules.push(PermissionRule {
                    effect: Effect::Ask,
                    ..rule.clone()
                }),
            }
        }
    }
    rules
}

enum Meet {
    Nothing,
    /// Together they match exactly what both patterns match.
    Patterns(Vec<String>),
    Unknown,
}

fn meet(a: &str, b: &str) -> Meet {
    let one = |p: &str| Meet::Patterns(vec![p.to_owned()]);
    let literal = |p: &str| !p.contains(['*', '?']);
    if a == "*" {
        one(b)
    } else if b == "*" || a == b {
        one(a)
    } else if literal(b) {
        if matches(a, b) { one(b) } else { Meet::Nothing }
    } else if literal(a) {
        if matches(b, a) { one(a) } else { Meet::Nothing }
    } else if a == "*_*" || b == "*_*" {
        // Names with an underscore, among those the other pattern matches.
        let other = if a == "*_*" { b } else { a };
        if other.contains('_') {
            one(other)
        } else if other.contains('?') {
            Meet::Unknown
        } else {
            let parts: Vec<&str> = other.split('*').collect();
            Meet::Patterns(
                (1..parts.len())
                    .map(|at| format!("{}*_*{}", parts[..at].join("*"), parts[at..].join("*")))
                    .collect(),
            )
        }
    } else {
        Meet::Unknown
    }
}

/// OpenCode's wildcards: `*` is anything, `?` one character, and a trailing
/// ` *` may be absent altogether.
fn matches(pattern: &str, text: &str) -> bool {
    if let Some(head) = pattern.strip_suffix(" *")
        && glob(head.as_bytes(), text.as_bytes())
    {
        return true;
    }
    glob(pattern.as_bytes(), text.as_bytes())
}

fn glob(pattern: &[u8], text: &[u8]) -> bool {
    let (mut p, mut t) = (0, 0);
    let mut star = None;
    while t < text.len() {
        if p < pattern.len() && pattern[p] == b'*' {
            star = Some((p, t));
            p += 1;
        } else if p < pattern.len() && (pattern[p] == b'?' || pattern[p] == text[t]) {
            p += 1;
            t += 1;
        } else if let Some((at, from)) = star {
            p = at + 1;
            t = from + 1;
            star = Some((at, from + 1));
        } else {
            return false;
        }
    }
    pattern[p..].iter().all(|&c| c == b'*')
}

/// The configuration files that rules can come from, with their age and size.
pub(crate) type Stamp = Vec<(PathBuf, SystemTime, u64)>;

pub(crate) fn stamp(cwd: &Path, env: &[(String, String)]) -> Stamp {
    let var = |name: &str| {
        env.iter()
            .rev()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.clone())
            .or_else(|| std::env::var(name).ok())
            .filter(|v| !v.is_empty())
    };
    let home = var("HOME").map(PathBuf::from);
    let global = var("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| home.as_ref().map(|h| h.join(".config")))
        .map(|dir| dir.join("opencode"));
    let mut dirs: Vec<PathBuf> = global.into_iter().collect();
    dirs.extend(home.map(|h| h.join(".opencode")));
    for folder in cwd.ancestors() {
        dirs.push(folder.to_owned());
        dirs.push(folder.join(".opencode"));
    }
    let mut files: Vec<PathBuf> = var("OPENCODE_CONFIG")
        .into_iter()
        .map(PathBuf::from)
        .collect();
    for dir in dirs {
        files.extend(["opencode.json", "opencode.jsonc", "config.json"].map(|f| dir.join(f)));
        for agents in ["agent", "agents", "mode", "modes"] {
            if let Ok(entries) = std::fs::read_dir(dir.join(agents)) {
                files.extend(entries.flatten().map(|e| e.path()));
            }
        }
    }
    files.sort();
    files.dedup();
    files
        .into_iter()
        .filter_map(|path| {
            let meta = std::fs::metadata(&path).ok().filter(|m| m.is_file())?;
            Some((path, meta.modified().ok()?, meta.len()))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use Effect::{Allow, Ask, Deny};

    fn rule(action: &str, resource: &str, effect: Effect) -> PermissionRule {
        PermissionRule {
            action: action.into(),
            resource: resource.into(),
            effect,
        }
    }

    /// OpenCode's evaluation: the last match wins.
    fn verdict(rules: &[PermissionRule], action: &str, resource: &str) -> Effect {
        rules
            .iter()
            .rev()
            .find(|r| matches(&r.action, action) && matches(&r.resource, resource))
            .map_or(Ask, |r| r.effect)
    }

    #[test]
    fn a_deny_stays_and_the_rest_asks() {
        let asks = crate::ask_before_changes();
        // Shaped like the built-in explore agent under a user's own rules.
        let current = [
            rule("*", "*", Allow),
            rule("*", "*", Deny),
            rule("shell", "*", Allow),
            rule("read", "*", Allow),
            rule("*", "*.pem", Allow),
            rule("git*", "*", Allow),
            rule("external_directory", "*", Allow),
            rule("shell", "rm *", Deny),
            rule("webfetch", "*", Deny),
            rule("shell", "rm -i *", Allow),
            rule("edit", "secret/*", Deny),
        ];
        let mut all = current.to_vec();
        all.extend(keep_denies(&current, &asks));
        for (action, resource) in [
            ("shell", "ls"),
            ("shell", "rm"),
            ("shell", "rm -rf /"),
            ("shell", "rm -i x"),
            ("webfetch", "https://a"),
            ("edit", "secret/key"),
            ("edit", "src/a.rs"),
            ("edit", "a.pem"),
            ("read", "a"),
            ("grep", "a"),
            ("external_directory", "/x"),
            ("git_push", "a"),
            ("gitk", "a"),
            ("my_tool", "a"),
        ] {
            let before = verdict(&current, action, resource);
            let asked = asks
                .iter()
                .any(|a| matches(&a.action, action) && matches(&a.resource, resource));
            let expected = if before != Deny && asked { Ask } else { before };
            assert_eq!(
                verdict(&all, action, resource),
                expected,
                "{action} {resource}"
            );
        }
    }

    #[test]
    fn without_a_deny_only_the_questions_are_added() {
        let asks = crate::ask_before_changes();
        let current = [rule("*", "*", Allow), rule("shell", "ls *", Allow)];
        assert_eq!(keep_denies(&current, &asks), asks);
    }

    #[test]
    fn output_that_is_not_understood_is_refused() {
        let good =
            br#"[{"id":"build","permissions":[{"action":"*","resource":"*","effect":"allow"}]}]"#;
        assert_eq!(parse(good).unwrap()[0].0, "build");
        for bad in [
            "",
            "[]",
            "{}",
            r#"[{"id":"build"}]"#,
            r#"[{"id":"b","permissions":[{"action":"*","resource":"*","effect":"maybe"}]}]"#,
        ] {
            assert!(parse(bad.as_bytes()).is_none(), "{bad}");
        }
    }
}
