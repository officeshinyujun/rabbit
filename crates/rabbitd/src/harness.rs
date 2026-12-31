//! Claude Code install and login check.

use std::io::ErrorKind;
use std::path::Path;
use std::process::{Output, Stdio};
use std::time::Duration;

use rabbit_protocol::{
    Availability, HarnessCapabilities, HarnessInfo, HarnessKind, ModeDelivery, ModelInfo,
};
use tokio::process::Command;

pub fn claude_info(availability: Availability) -> HarnessInfo {
    HarnessInfo {
        kind: HarnessKind::ClaudeCode,
        availability,
        capabilities: HarnessCapabilities {
            mode_delivery: ModeDelivery::Replace,
            tool_approval: true,
            agent_questions: true,
            subagent_events: true,
            design_gate: true,
        },
        models: ["opus", "fable", "sonnet", "haiku"]
            .map(|id| ModelInfo {
                id: id.into(),
                display_name: format!("Claude {}{}", id[..1].to_uppercase(), &id[1..]),
                provider: "Anthropic".into(),
                experimental: false,
                description: None,
                effort_levels: None,
            })
            .into(),
    }
}

async fn run(program: &Path, cwd: &Path, args: &[&str]) -> std::io::Result<Output> {
    let output = Command::new(program)
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .kill_on_drop(true)
        .output();
    tokio::time::timeout(Duration::from_secs(15), output)
        .await
        .map_err(|_| std::io::Error::new(ErrorKind::TimedOut, "claude did not answer"))?
}

/// Only the version and the `loggedIn` flag are kept; the rest of the status
/// output holds account details and is dropped.
pub async fn check_claude(program: &Path, cwd: &Path) -> HarnessInfo {
    let version = match run(program, cwd, &["--version"]).await {
        Ok(output) if output.status.success() => String::from_utf8_lossy(&output.stdout)
            .split_whitespace()
            .next()
            .unwrap_or_default()
            .to_owned(),
        Ok(output) => {
            return claude_info(Availability::Error {
                message: format!("claude --version failed: {}", output.status),
            });
        }
        Err(error) if error.kind() == ErrorKind::NotFound => {
            return claude_info(Availability::NotInstalled);
        }
        Err(error) => {
            return claude_info(Availability::Error {
                message: error.to_string(),
            });
        }
    };
    let logged_in = run(program, cwd, &["auth", "status"])
        .await
        .ok()
        .and_then(|output| serde_json::from_slice::<serde_json::Value>(&output.stdout).ok())
        .and_then(|status| status["loggedIn"].as_bool());
    claude_info(match logged_in {
        Some(true) => Availability::Ready { version },
        Some(false) => Availability::LoginRequired { version },
        None => Availability::Error {
            message: "claude auth status gave no answer".into(),
        },
    })
}
