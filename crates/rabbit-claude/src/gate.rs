//! Write gate for the design-first stage. While it is on, file-editing tools
//! may only touch one folder, the read-only tools below run as usual, and every
//! other tool (Bash, PowerShell, MCP, ...) waits for the owner.
//!
//! Enforced by holding the `PreToolUse` hook until the owner answers. A hook
//! runs under every permission mode and for subagents, and its verdict is not
//! overridden by allow rules or the user's `PermissionRequest` hooks (returning
//! "ask" would be: such a hook can approve before the owner does).

use std::path::{Component, Path, PathBuf};

use serde_json::Value;

pub(crate) const CALLBACK_ID: &str = "rabbit-write-gate";
/// Seconds the CLI waits for a held hook. It refuses the tool on expiry.
pub(crate) const HOOK_TIMEOUT_SECS: u64 = 7 * 24 * 60 * 60;

const EDIT_TOOLS: &[&str] = &["Edit", "Write", "MultiEdit", "NotebookEdit"];

/// Tools that cannot change files by themselves. Subagents' and skills' own
/// tool calls pass through the gate again.
const READ_ONLY_TOOLS: &[&str] = &[
    "Agent",
    "AskUserQuestion",
    "Glob",
    "Grep",
    "LS",
    "ListMcpResourcesTool",
    "NotebookRead",
    "Read",
    "ReadMcpResourceTool",
    "Skill",
    "Task",
    "TaskCreate",
    "TaskGet",
    "TaskList",
    "TaskOutput",
    "TaskStop",
    "TaskUpdate",
    "TodoWrite",
    "ToolSearch",
    "WebFetch",
    "WebSearch",
];

pub(crate) fn is_edit(tool: &str) -> bool {
    EDIT_TOOLS.contains(&tool)
}

#[derive(Debug, PartialEq)]
pub(crate) enum Verdict {
    /// Leave it to the CLI's normal permission flow.
    Pass,
    Refuse(String),
    AskOwner,
}

pub(crate) fn verdict(allowed: &Path, cwd: &Path, tool: &str, input: &Value) -> Verdict {
    if READ_ONLY_TOOLS.contains(&tool) {
        return Verdict::Pass;
    }
    if !is_edit(tool) {
        return Verdict::AskOwner;
    }
    let target = input["file_path"]
        .as_str()
        .or_else(|| input["notebook_path"].as_str())
        .map(Path::new)
        .filter(|path| path.is_absolute());
    let inside =
        target.is_some_and(
            |target| match (resolve(&cwd.join(allowed)), resolve(target)) {
                (Some(dir), Some(file)) => file.starts_with(dir),
                _ => false,
            },
        );
    if inside {
        Verdict::Pass
    } else {
        Verdict::Refuse(format!(
            "Design stage: until the mockup is approved, files may only be written under {} (use an absolute path)",
            cwd.join(allowed).display()
        ))
    }
}

/// Follow symlinks and `..` the way the filesystem would, allowing the tail not
/// to exist yet. `None` for a dangling symlink.
fn resolve(path: &Path) -> Option<PathBuf> {
    let mut resolved = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                resolved.pop();
            }
            other => {
                resolved.push(other);
                if resolved.symlink_metadata().is_ok() {
                    resolved = resolved.canonicalize().ok()?;
                }
            }
        }
    }
    Some(resolved)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_edits_inside_the_folder_pass() {
        let root = std::env::temp_dir().join(format!("rabbit-gate-{}", std::process::id()));
        let cwd = root.join("project");
        std::fs::create_dir_all(cwd.join("mock")).unwrap();
        std::fs::create_dir_all(cwd.join("src")).unwrap();
        std::os::unix::fs::symlink(cwd.join("src"), cwd.join("mock/escape")).unwrap();
        std::os::unix::fs::symlink(root.join("nowhere"), cwd.join("mock/dangling")).unwrap();

        let check = |tool, path: &str| {
            let input = json!({"file_path": path});
            match verdict(Path::new("mock"), &cwd, tool, &input) {
                Verdict::Refuse(why) => Some(why),
                _ => None,
            }
        };
        let abs = |p: &str| cwd.join(p).to_str().unwrap().to_owned();
        assert!(check("Write", &abs("mock/a.html")).is_none());
        assert!(check("Edit", &abs("mock/new/deeper/a.svg")).is_none());
        assert!(check("Write", cwd.join("mock/a").to_str().unwrap()).is_none());
        // Relative targets: the tool's own cwd may not be the session's.
        assert!(check("Write", "mock/a.html").is_some());
        assert!(check("Write", &abs("src/main.rs")).is_some());
        assert!(check("Write", &abs("mock/../src/main.rs")).is_some());
        assert!(check("Write", &abs("mock/escape/main.rs")).is_some());
        assert!(check("Write", &abs("mock/dangling")).is_some());
        assert!(check("Write", &abs("mockery/a")).is_some());
        assert!(check("Read", "src/main.rs").is_none());
        let other = |tool| verdict(Path::new("mock"), &cwd, tool, &json!({}));
        assert!(matches!(other("NotebookEdit"), Verdict::Refuse(_)));
        for tool in ["Bash", "PowerShell", "mcp__figma__draw", "Monitor", "Brand"] {
            assert_eq!(other(tool), Verdict::AskOwner, "{tool}");
        }

        std::fs::remove_dir_all(root).unwrap();
    }
}
