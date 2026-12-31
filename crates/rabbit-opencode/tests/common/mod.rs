//! `fake-opencode.sh`, copied into a folder of its own for each test.

#![allow(dead_code)]

use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use rabbit_opencode::{Event, Events, PermissionRequest, Session, SessionOptions, TurnEnd};
use serde_json::Value;
use tokio::time::timeout;

pub struct Fake {
    pub dir: PathBuf,
    pub options: SessionOptions,
}

impl Drop for Fake {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl Fake {
    /// Turn on one of the script's behaviours.
    pub fn flag(&self, name: &str) {
        std::fs::write(self.dir.join(name), "").unwrap();
    }

    pub fn log(&self, name: &str) -> String {
        std::fs::read_to_string(self.dir.join(name)).unwrap_or_default()
    }

    /// The JSON lines the script has read.
    pub fn received(&self) -> Vec<Value> {
        self.log("stdin.log")
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    pub async fn spawn(&self) -> (Session, Events) {
        Session::spawn(self.options.clone()).await.unwrap()
    }
}

pub fn fake() -> Fake {
    static N: AtomicU32 = AtomicU32::new(0);
    let dir = std::env::temp_dir().join(format!(
        "rabbit-fake-opencode-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let program = dir.join("opencode");
    std::fs::write(&program, include_str!("../fake-opencode.sh")).unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut options = SessionOptions::new(&dir);
    options.program = program;
    // Never what this machine happens to have set.
    options
        .env
        .push(("OPENCODE_CONFIG_CONTENT".into(), String::new()));
    Fake { dir, options }
}

pub async fn next(events: &mut Events) -> Option<Event> {
    timeout(Duration::from_secs(15), events.recv())
        .await
        .expect("no event within 15s")
}

/// Everything up to and including the first event `last` accepts.
pub async fn until(events: &mut Events, last: impl Fn(&Event) -> bool) -> Vec<Event> {
    let mut seen = Vec::new();
    while let Some(event) = next(events).await {
        let done = last(&event);
        assert!(
            done || !matches!(event, Event::Exited { .. }),
            "exited early: {seen:?} {event:?}"
        );
        seen.push(event);
        if done {
            return seen;
        }
    }
    panic!("closed: {seen:?}");
}

pub async fn turn(events: &mut Events) -> (Vec<Event>, TurnEnd) {
    let seen = until(events, |e| matches!(e, Event::TurnEnd(_))).await;
    let Some(Event::TurnEnd(end)) = seen.last() else {
        unreachable!()
    };
    let end = end.clone();
    (seen, end)
}

pub async fn request(events: &mut Events) -> PermissionRequest {
    let seen = until(events, |e| matches!(e, Event::PermissionRequest(_))).await;
    let Some(Event::PermissionRequest(request)) = seen.last() else {
        unreachable!()
    };
    request.clone()
}

pub async fn drain(events: &mut Events) -> Vec<Event> {
    until(events, |e| matches!(e, Event::Exited { .. })).await
}

pub fn alive(pid: &str) -> bool {
    std::process::Command::new("ps")
        .args(["-o", "stat=", "-p", pid])
        .output()
        .is_ok_and(|out| {
            out.status.success() && !String::from_utf8_lossy(&out.stdout).starts_with('Z')
        })
}
