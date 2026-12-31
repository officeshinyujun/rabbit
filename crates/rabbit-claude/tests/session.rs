//! The process loop against a scripted stand-in for `claude`.

mod common;

use std::time::Duration;

use common::{alive, drain, fake, next};
use rabbit_claude::{Error, Event, PermissionDecision, Session};
use serde_json::{Value, json};

fn echoes(events: &[Event]) -> Vec<Value> {
    events
        .iter()
        .filter_map(|e| match e {
            Event::Unknown(v) if v["type"] == "echo" => Some(v["got"].clone()),
            _ => None,
        })
        .collect()
}

async fn request_id(events: &mut rabbit_claude::Events) -> (String, String) {
    loop {
        match next(events).await.expect("closed") {
            Event::PermissionRequest(r) => return (r.request_id, r.tool_name),
            Event::Exited { stderr, .. } => panic!("exited: {stderr}"),
            _ => {}
        }
    }
}

#[tokio::test]
async fn answers_the_cli() {
    let fake = fake(
        r#"ready
hook h1 Write "{\"file_path\":\"$PWD/mock/a.html\"}"; echo_line
hook h2 Edit "{\"file_path\":\"$PWD/src/main.rs\"}"; echo_line
ask p1 Bash '{"command":"ls"}'; echo_line
say '{"type":"control_request","request_id":"u1","request":{"subtype":"something_new"}}'; echo_line
echo warning >&2
exit 3
"#,
    );
    let mut options = fake.options.clone();
    options.write_gate = Some("mock".into());
    let (session, mut events) = Session::spawn(options).await.unwrap();

    let (id, _) = request_id(&mut events).await;
    session
        .respond_permission(&id, PermissionDecision::allow())
        .await
        .unwrap();
    assert!(matches!(
        session
            .respond_permission(&id, PermissionDecision::allow())
            .await,
        Err(Error::UnknownRequest(_))
    ));
    let seen = drain(&mut events).await;
    // h1 and h2 were echoed before the permission request and already consumed.
    let replies = echoes(&seen);
    assert_eq!(replies[0]["response"]["response"]["behavior"], "allow");
    assert_eq!(
        replies[0]["response"]["response"]["updatedInput"]["command"],
        "ls"
    );
    assert_eq!(replies[1]["response"]["subtype"], "error");
    assert_eq!(
        seen.last(),
        Some(&Event::Exited {
            code: Some(3),
            stderr: "warning\n".into()
        })
    );
    assert!(matches!(
        session.send_user_message("late").await,
        Err(Error::Closed)
    ));
}

#[tokio::test]
async fn gate_sends_everything_but_reading_to_the_owner() {
    let fake = fake(
        r#"ready
case "$*" in *"--permission-mode manual"*) say '{"type":"manual"}';; esac
case "$init" in *matcher*) say '{"type":"matched_only_some_tools"}';; esac
hook h1 Read '{"file_path":"/etc/hosts"}'; echo_line
hook h2 Bash '{"command":"echo x > f"}'; echo_line
hook h3 mcp__figma__draw '{}'; echo_line
hook h4 PowerShell '{}'; echo_line
"#,
    );
    let mut options = fake.options.clone();
    options.write_gate = Some("mock".into());
    options.permission_mode = Some("bypassPermissions".into());
    let (session, mut events) = Session::spawn(options).await.unwrap();

    let mut seen = Vec::new();
    for expected in ["Bash", "mcp__figma__draw", "PowerShell"] {
        let (id, tool) = loop {
            let event = next(&mut events).await.unwrap();
            if let Event::PermissionRequest(r) = &event {
                break (r.request_id.clone(), r.tool_name.clone());
            }
            assert!(!matches!(event, Event::Exited { .. }), "{seen:?}");
            seen.push(event);
        };
        assert_eq!(tool, expected);
        let decision = if tool == "Bash" {
            PermissionDecision::deny("no")
        } else {
            PermissionDecision::allow()
        };
        session.respond_permission(&id, decision).await.unwrap();
    }
    seen.extend(drain(&mut events).await);
    assert!(seen.contains(&Event::Unknown(json!({"type": "manual"}))));
    assert!(!format!("{seen:?}").contains("matched_only_some_tools"));
    let decisions: Vec<_> = echoes(&seen)
        .iter()
        .map(|r| r["response"]["response"]["hookSpecificOutput"]["permissionDecision"].clone())
        .collect();
    assert_eq!(
        decisions,
        [json!(null), json!("deny"), json!("allow"), json!("allow")]
    );
}

#[tokio::test]
async fn refused_handshake_is_an_error() {
    for body in [
        r#"say '{"type":"control_response","response":{"subtype":"error","request_id":"rabbit-0","error":"no hooks"}}'
read -r never
"#,
        "echo 'No conversation found' >&2; exit 1\n",
    ] {
        let fake = fake(body);
        let result = Session::spawn(fake.options.clone()).await;
        match result {
            Err(Error::Handshake(why)) => assert!(
                why.contains("no hooks") || why.contains("No conversation found"),
                "{why}"
            ),
            other => panic!("{:?}", other.map(|_| "spawned")),
        }
    }
}

/// One child in claude's process group and one in its own, as Bash tools are.
const CHILDREN: &str = r#"ready
sleep 60 >/dev/null 2>&1 &
a=$!
perl -e 'setpgrp; exec "sleep", "60"' >/dev/null 2>&1 &
b=$!
sleep 0.3
say "{\"type\":\"pids\",\"pids\":[\"$$\",\"$a\",\"$b\"]}"
while read -r line; do :; done
sleep 60
"#;

async fn pids(events: &mut rabbit_claude::Events) -> Vec<String> {
    loop {
        if let Event::Unknown(v) = next(events).await.unwrap()
            && v["type"] == "pids"
        {
            return serde_json::from_value(v["pids"].clone()).unwrap();
        }
    }
}

async fn assert_dead(pids: &[String]) {
    tokio::time::sleep(Duration::from_millis(500)).await;
    let survivors: Vec<_> = pids.iter().filter(|p| alive(p)).collect();
    for pid in &survivors {
        let _ = std::process::Command::new("kill").arg(pid).status();
    }
    assert!(survivors.is_empty(), "still running: {survivors:?}");
}

#[tokio::test]
async fn kill_takes_the_whole_process_tree() {
    let fake = fake(CHILDREN);
    let (session, mut events) = Session::spawn(fake.options.clone()).await.unwrap();
    let pids = pids(&mut events).await;
    session.kill();
    drain(&mut events).await;
    assert_dead(&pids).await;
}

#[tokio::test]
async fn dropping_the_handles_takes_the_whole_process_tree() {
    let fake = fake(CHILDREN);
    let (session, mut events) = Session::spawn(fake.options.clone()).await.unwrap();
    let pids = pids(&mut events).await;
    drop(session);
    drain(&mut events).await;
    assert_dead(&pids).await;
}

/// Two pending requests; records every line it is sent.
const PENDING: &str = r#"ready
read -r user
ask p1 Bash '{}'
hook h1 Bash '{}'
while read -r line; do
  printf '%s\n' "$line" >> stdin.log
  case "$line" in *'"request_id":"p1"'*) n=$((n+1));; *'"request_id":"h1"'*) n=$((n+1));; esac
  [ "$n" = 2 ] && say '{"type":"result","subtype":"success"}'
done
"#;

async fn abandon_pending(close: bool) {
    let fake = fake(PENDING);
    let mut options = fake.options.clone();
    options.write_gate = Some("mock".into());
    let (session, mut events) = Session::spawn(options).await.unwrap();
    session.send_user_message("go").await.unwrap();
    request_id(&mut events).await;
    request_id(&mut events).await;
    if close {
        session.close().await;
        assert!(matches!(
            session.send_user_message("late").await,
            Err(Error::Closed)
        ));
    } else {
        drop(session);
    }
    let seen = drain(&mut events).await;
    let cancelled = seen
        .iter()
        .filter(|e| matches!(e, Event::PermissionCancelled { .. }))
        .count();
    assert_eq!(cancelled, 2, "{seen:?}");
    let sent = std::fs::read_to_string(fake.dir.join("stdin.log")).unwrap();
    assert!(sent.contains(r#""behavior":"deny""#), "{sent}");
    assert!(sent.contains(r#""permissionDecision":"deny""#), "{sent}");
}

#[tokio::test]
async fn close_denies_what_is_pending() {
    abandon_pending(true).await;
}

#[tokio::test]
async fn drop_denies_what_is_pending() {
    abandon_pending(false).await;
}

#[tokio::test]
async fn non_utf8_output_does_not_stall() {
    let fake = fake(
        r#"ready
printf '{"type":"note","text":"\377"}\n'
printf '\376\n'
say '{"type":"after"}'
exit 0
"#,
    );
    let (_session, mut events) = Session::spawn(fake.options.clone()).await.unwrap();
    let seen = drain(&mut events).await;
    assert!(
        seen.contains(&Event::Unknown(json!({"type": "after"}))),
        "{seen:?}"
    );
}

#[tokio::test]
async fn late_approval_is_checked_against_the_gate() {
    let fake = fake(
        r#"ready
ask p1 Write "{\"file_path\":\"$PWD/src/main.rs\"}"; echo_line
"#,
    );
    let (session, mut events) = Session::spawn(fake.options.clone()).await.unwrap();
    let (id, _) = request_id(&mut events).await;
    session.set_write_gate(Some("mock".into()));
    let result = session
        .respond_permission(&id, PermissionDecision::allow())
        .await;
    assert!(matches!(result, Err(Error::Refused(_))), "{result:?}");
    let replies = echoes(&drain(&mut events).await);
    assert_eq!(replies[0]["response"]["response"]["behavior"], "deny");
}

#[tokio::test]
async fn mode_text_is_applied_from_a_private_file_that_is_removed() {
    let fake = fake(
        r#"ready
while [ "$1" != "" ]; do [ "$1" = "--append-system-prompt-file" ] && f=$2; shift; done
printf '{"type":"mode","path":"%s","perm":"%s","text":"%s"}\n' "$f" "$(ls -l "$f" | cut -c1-10)" "$(cat "$f")"
"#,
    );
    let mut options = fake.options.clone();
    options.mode_text = Some("be brief".into());
    let (_session, mut events) = Session::spawn(options).await.unwrap();
    let seen = drain(&mut events).await;
    let mode = seen
        .iter()
        .find_map(|e| match e {
            Event::Unknown(v) if v["type"] == "mode" => Some(v.clone()),
            _ => None,
        })
        .unwrap();
    assert_eq!(mode["text"], "be brief");
    assert_eq!(mode["perm"], "-rw-------");
    assert!(!std::path::Path::new(mode["path"].as_str().unwrap()).exists());
}

#[tokio::test]
async fn edits_are_shown_to_the_caller_while_the_gate_is_off() {
    let fake = fake(
        r#"ready
hook h1 Write '{"file_path":"/p/a.tsx"}'; echo_line
hook h2 Bash '{"command":"ls"}'; echo_line
hook h3 Edit '{"file_path":"/p/b.rs"}'; echo_line
hook h4 Write '{"file_path":"/p/c.tsx"}'; echo_line
hook h5 Write '{"file_path":"/p/d.tsx"}'; echo_line
"#,
    );
    let mut options = fake.options.clone();
    options.permission_mode = Some("acceptEdits".into());
    let mut reviews = options.review_edits();
    let (session, mut events) = Session::spawn(options).await.unwrap();
    let mut review = async || {
        tokio::time::timeout(Duration::from_secs(10), reviews.recv())
            .await
            .expect("no review")
            .expect("closed")
    };

    let edit = review().await;
    assert_eq!(
        (edit.tool_name.as_str(), &edit.input["file_path"]),
        ("Write", &json!("/p/a.tsx"))
    );
    edit.deny("screen file");
    review().await.proceed();
    // Never answered.
    drop(review().await);
    // The caller turns the gate on and lets the call through: the gate decides.
    let edit = review().await;
    session.set_write_gate(Some("mock".into()));
    edit.proceed();

    let seen = drain(&mut events).await;
    assert!(
        !seen.iter().any(|e| matches!(
            e,
            Event::PermissionRequest(_) | Event::PermissionCancelled { .. }
        )),
        "{seen:?}"
    );
    let outputs: Vec<_> = echoes(&seen)
        .iter()
        .map(|r| r["response"]["response"]["hookSpecificOutput"].clone())
        .collect();
    assert_eq!(outputs[0]["permissionDecisionReason"], "screen file");
    assert_eq!(outputs[1], Value::Null, "Bash is not reviewed");
    assert_eq!(outputs[2], Value::Null, "proceed leaves it to the CLI");
    assert_eq!(outputs[3]["permissionDecision"], "deny");
    assert_eq!(outputs[4]["permissionDecision"], "deny");
}

#[tokio::test]
async fn close_denies_an_unanswered_review() {
    let fake = fake(
        r#"ready
read -r user
hook h1 Write '{"file_path":"/p/a"}'
read -r line; printf '%s' "$line" > stdin.log
say '{"type":"result","subtype":"success"}'
"#,
    );
    let mut options = fake.options.clone();
    let mut reviews = options.review_edits();
    let (session, mut events) = Session::spawn(options).await.unwrap();
    session.send_user_message("go").await.unwrap();
    let edit = tokio::time::timeout(Duration::from_secs(10), reviews.recv())
        .await
        .expect("no review")
        .expect("closed");
    session.close().await;
    drain(&mut events).await;
    edit.proceed();
    let sent = std::fs::read_to_string(fake.dir.join("stdin.log")).unwrap();
    assert!(sent.contains(r#""permissionDecision":"deny""#), "{sent}");
}

/// Accepts the handshake and never reads again.
const WEDGED: &str = "ready\nsleep 60\n";

async fn within<T>(limit: Duration, what: &str, future: impl Future<Output = T>) -> T {
    tokio::time::timeout(limit, future)
        .await
        .unwrap_or_else(|_| panic!("{what} blocked"))
}

#[tokio::test]
async fn a_wedged_stdin_blocks_no_caller_and_interrupt_still_works() {
    let fake = fake(WEDGED);
    let (session, mut events) = Session::spawn(fake.options.clone()).await.unwrap();
    let huge = "x".repeat(1 << 20);
    let soon = Duration::from_secs(1);
    within(soon, "send", session.send_user_message(&huge))
        .await
        .unwrap();
    within(soon, "second send", session.send_user_message(&huge))
        .await
        .unwrap();
    within(soon, "interrupt", session.interrupt())
        .await
        .unwrap();
    within(Duration::from_secs(3), "exit", drain(&mut events)).await;
}

#[tokio::test]
async fn a_wedged_stdin_ends_the_session_by_itself() {
    let fake = fake(WEDGED);
    let (session, mut events) = Session::spawn(fake.options.clone()).await.unwrap();
    session
        .send_user_message(&"x".repeat(1 << 20))
        .await
        .unwrap();
    let seen = drain(&mut events).await;
    assert!(
        seen.iter()
            .any(|e| matches!(e, Event::Error { kind: Some(k), .. } if k == "io")),
        "{seen:?}"
    );
}
