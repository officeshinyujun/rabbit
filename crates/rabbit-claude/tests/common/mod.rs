//! A shell script standing in for `claude`.

#![allow(dead_code)]

use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use rabbit_claude::{Event, Events, SessionOptions};
use tokio::time::timeout;

/// Answers the handshake and defines `say` and `echo_line` (send what was read
/// back to the test).
const PROLOGUE: &str = r#"#!/bin/sh
say() { printf '%s\n' "$1"; }
echo_line() { read -r line && printf '{"type":"echo","got":%s}\n' "$line"; }
hook() { say "{\"type\":\"control_request\",\"request_id\":\"$1\",\"request\":{\"subtype\":\"hook_callback\",\"callback_id\":\"rabbit-write-gate\",\"input\":{\"tool_name\":\"$2\",\"tool_input\":$3}}}"; }
ask() { say "{\"type\":\"control_request\",\"request_id\":\"$1\",\"request\":{\"subtype\":\"can_use_tool\",\"tool_name\":\"$2\",\"input\":$3}}"; }
ready() { say '{"type":"control_response","response":{"subtype":"success","request_id":"rabbit-0","response":{}}}'; }
read -r init
"#;

pub struct Fake {
    pub dir: PathBuf,
    pub options: SessionOptions,
}

impl Drop for Fake {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// `body` runs after the handshake line was read; call `ready` to accept it.
pub fn fake(body: &str) -> Fake {
    static N: AtomicU32 = AtomicU32::new(0);
    let dir = std::env::temp_dir().join(format!(
        "rabbit-fake-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let program = dir.join("claude");
    std::fs::write(&program, format!("{PROLOGUE}{body}")).unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut options = SessionOptions::new(&dir);
    options.program = program;
    Fake { dir, options }
}

pub async fn next(events: &mut Events) -> Option<Event> {
    timeout(Duration::from_secs(15), events.recv())
        .await
        .expect("no event within 15s")
}

/// Everything up to and including `Exited`.
pub async fn drain(events: &mut Events) -> Vec<Event> {
    let mut seen = Vec::new();
    while let Some(event) = next(events).await {
        let exited = matches!(event, Event::Exited { .. });
        seen.push(event);
        if exited {
            return seen;
        }
    }
    panic!("closed without Exited: {seen:?}");
}

pub fn alive(pid: &str) -> bool {
    std::process::Command::new("ps")
        .args(["-o", "stat=", "-p", pid])
        .output()
        .is_ok_and(|out| {
            out.status.success() && !String::from_utf8_lossy(&out.stdout).starts_with('Z')
        })
}
