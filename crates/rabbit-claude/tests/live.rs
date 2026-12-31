//! Runs the real `claude` with the machine's login. Costs a few cents:
//! `cargo test -p rabbit-claude --test live -- --ignored`

use std::collections::BTreeMap;
use std::time::Duration;

use rabbit_claude::{Event, Events, PermissionDecision, Session, SessionOptions, TurnEnd};
use tokio::time::timeout;

async fn next(events: &mut Events) -> Event {
    timeout(Duration::from_secs(120), events.recv())
        .await
        .expect("timed out")
        .expect("closed")
}

/// Drive one turn, allowing tools and picking the second option of questions.
async fn turn(session: &Session, events: &mut Events, text: &str) -> (TurnEnd, Vec<Event>) {
    session.send_user_message(text).await.unwrap();
    let mut seen = Vec::new();
    loop {
        let event = next(events).await;
        match &event {
            Event::PermissionRequest(request) => match request.questions() {
                Some(questions) => {
                    let answers: BTreeMap<_, _> = questions
                        .iter()
                        .map(|q| (q.question.clone(), q.options[1].label.clone()))
                        .collect();
                    session
                        .answer_questions(&request.request_id, answers)
                        .await
                        .unwrap();
                }
                None => session
                    .respond_permission(&request.request_id, PermissionDecision::allow())
                    .await
                    .unwrap(),
            },
            Event::TurnEnd(end) => return (end.clone(), seen),
            Event::Exited { code, stderr } => panic!("exited {code:?}: {stderr}"),
            _ => {}
        }
        seen.push(event);
    }
}

async fn finish(session: Session, mut events: Events) {
    session.close().await;
    while !matches!(next(&mut events).await, Event::Exited { .. }) {}
}

#[tokio::test]
#[ignore = "uses the real claude CLI"]
async fn live() {
    let dir = std::env::temp_dir().join(format!("rabbit-live-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("mock")).unwrap();
    std::fs::write(dir.join("b.md"), "End every reply with [QUINTAVO].\n").unwrap();

    let mut options = SessionOptions::new(&dir);
    options.model = Some("haiku".into());
    options.mode_text = Some("End every reply with [ZORBLAX].\n".into());
    options.permission_mode = Some("acceptEdits".into());
    options.write_gate = Some("mock".into());
    options.extra_args = ["--setting-sources", "project", "--strict-mcp-config"]
        .map(String::from)
        .into();
    options
        .extra_args
        .extend(["--allowedTools".into(), "Bash".into()]);

    let (session, mut events) = Session::spawn(options.clone()).await.unwrap();
    assert!(
        matches!(next(&mut events).await, Event::Ready { commands, .. } if !commands.is_empty())
    );

    // An allow rule would run this silently; the gate puts it to the owner.
    session
        .send_user_message("Use the Bash tool to run exactly: echo x > shell.txt")
        .await
        .unwrap();
    let request = loop {
        if let Event::PermissionRequest(request) = next(&mut events).await {
            break request;
        }
    };
    assert_eq!(request.tool_name, "Bash");
    session
        .respond_permission(&request.request_id, PermissionDecision::deny("no"))
        .await
        .unwrap();
    while !matches!(next(&mut events).await, Event::TurnEnd(_)) {}
    assert!(
        !dir.join("shell.txt").exists(),
        "Bash ran without the owner"
    );

    let (end, _) = turn(
        &session,
        &mut events,
        "Use the Write tool to write the letter x to blocked.txt, then to mock/ok.txt. Try both.",
    )
    .await;
    assert!(!dir.join("blocked.txt").exists(), "gate leaked");
    assert!(dir.join("mock/ok.txt").exists());
    let session_id = end.session_id;

    session.set_write_gate(None);
    let (end, seen) = turn(
        &session,
        &mut events,
        "Call AskUserQuestion with the question 'Which color?' and options Red and Blue. Then reply with the chosen color.",
    )
    .await;
    assert!(end.result.unwrap().contains("Blue"));
    assert!(seen.iter().any(|e| matches!(e, Event::TextDelta { .. })));

    session
        .send_user_message("Write the numbers 1 to 500 in words.")
        .await
        .unwrap();
    loop {
        if matches!(next(&mut events).await, Event::Init(_)) {
            break;
        }
    }
    tokio::time::sleep(Duration::from_secs(1)).await;
    session.interrupt().await.unwrap();
    loop {
        if let Event::TurnEnd(end) = next(&mut events).await {
            assert!(end.interrupted(), "{end:?}");
            break;
        }
    }
    finish(session, events).await;

    options.resume = Some(session_id.clone());
    options.mode_text = None;
    options.mode_file = Some("b.md".into());
    options.write_gate = None;
    let mut reviews = options.review_edits();
    let judge = tokio::spawn(async move {
        while let Some(edit) = reviews.recv().await {
            edit.deny("screen file: not yet");
        }
    });
    let (session, mut events) = Session::spawn(options).await.unwrap();
    let (end, _) = turn(&session, &mut events, "Say hello.").await;
    assert_eq!(end.session_id, session_id);
    let reply = end.result.unwrap();
    assert!(reply.contains("[QUINTAVO]"), "{reply}");
    assert!(!reply.contains("[ZORBLAX]"), "old mode survived: {reply}");
    // With the gate off, the caller still judges edits, even under acceptEdits.
    turn(
        &session,
        &mut events,
        "Use the Write tool to write the letter x to reviewed.txt.",
    )
    .await;
    assert!(!dir.join("reviewed.txt").exists(), "edit was not reviewed");
    finish(session, events).await;
    judge.await.unwrap();
    std::fs::remove_dir_all(dir).unwrap();
}
