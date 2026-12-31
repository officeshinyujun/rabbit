//! The process loop against a scripted stand-in for `opencode acp`.

mod common;

use std::time::Duration;

use common::{Fake, alive, drain, fake, next, request, turn, until};
use rabbit_opencode::{
    Error, Event, Events, Image, McpServer, PermissionDecision, Session, ToolCall,
};
use serde_json::{Value, json};

/// The answers the script got to its own requests.
fn answers(fake: &Fake) -> Vec<(Value, Value)> {
    fake.received()
        .into_iter()
        .filter(|m| m.get("method").is_none())
        .map(|m| (m["id"].clone(), m["result"]["outcome"].clone()))
        .collect()
}

fn sent(fake: &Fake, method: &str) -> Vec<Value> {
    fake.received()
        .into_iter()
        .filter(|m| m["method"] == method)
        .map(|m| m["params"].clone())
        .collect()
}

fn selected(option: &str) -> Value {
    json!({"outcome": "selected", "optionId": option})
}

#[tokio::test]
async fn starts_a_session_without_touching_the_users_files() {
    let mut fake = fake();
    fake.options.instructions = Some("be brief".into());
    fake.options.mcp_servers = vec![McpServer {
        name: "rabbit".into(),
        command: "/bin/gate".into(),
        args: vec!["design-gate".into()],
        env: vec![("A".into(), "b".into())],
    }];
    let (session, mut events) = fake.spawn().await;

    assert_eq!(session.session_id(), "ses_1");
    assert!(session.supports_images());
    let Some(Event::Ready {
        session_id,
        version,
        config,
        ..
    }) = next(&mut events).await
    else {
        panic!("not ready first")
    };
    assert_eq!((session_id.as_str(), version.as_str()), ("ses_1", "9.9.9"));
    assert_eq!(config, session.config());
    assert_eq!(config.model.as_deref(), Some("a/plain"));
    let models: Vec<&str> = config.models.iter().map(|c| c.value.as_str()).collect();
    assert_eq!(models, ["a/plain", "a/think"]);
    assert!(config.efforts.is_empty() && config.effort.is_none());
    assert_eq!(config.agent.as_deref(), Some("build"));
    assert_eq!(config.agents[0].description.as_deref(), Some("Does"));
    assert!(matches!(next(&mut events).await, Some(Event::Commands(c)) if c[0].name == "review"));

    assert_eq!(fake.log("args.log"), "acp\n");
    assert_eq!(fake.log("instructions.log"), "be brief");
    let content: Value = serde_json::from_str(fake.log("config.log").trim()).unwrap();
    let asked: Vec<&str> = content["permissions"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|rule| rule["effect"] == "ask")
        .map(|rule| rule["action"].as_str().unwrap())
        .collect();
    assert_eq!(asked, ["edit", "shell", "webfetch", "*_*"]);
    let new = &sent(&fake, "session/new")[0];
    assert_eq!(new["cwd"], fake.dir.to_str().unwrap());
    assert_eq!(
        new["mcpServers"],
        json!([{"name": "rabbit", "command": "/bin/gate", "args": ["design-gate"],
                "env": [{"name": "A", "value": "b"}]}])
    );

    let file = fake.log("instructions.path");
    assert!(std::path::Path::new(&file).exists());
    session.close().await;
    let seen = drain(&mut events).await;
    assert_eq!(
        seen.last(),
        Some(&Event::Exited {
            code: Some(0),
            stderr: String::new()
        })
    );
    assert!(!std::path::Path::new(&file).exists());
    assert_eq!(sent(&fake, "session/close")[0]["sessionId"], "ses_1");
    assert!(matches!(
        session.send_user_message("late").await,
        Err(Error::Closed)
    ));
}

#[tokio::test]
async fn a_users_deny_is_said_again_after_the_questions() {
    let fake = fake();
    let rules = r#"[{"id":"build","permissions":[
        {"action":"*","resource":"*","effect":"allow"},
        {"action":"shell","resource":"rm *","effect":"deny"}]}]"#;
    std::fs::write(fake.dir.join("agents.json"), rules).unwrap();
    let (session, _events) = fake.spawn().await;

    assert_eq!(fake.log("debug.log"), "debug agents --standalone\n");
    let content: Value = serde_json::from_str(fake.log("config.log").trim()).unwrap();
    let added = content["agents"]["build"]["permissions"]
        .as_array()
        .unwrap();
    assert_eq!(added.len(), 5);
    assert_eq!(added[0]["effect"], "ask");
    assert_eq!(
        added[4],
        json!({"action": "shell", "resource": "rm *", "effect": "deny"})
    );
    assert!(!session.rules_outdated());
    std::fs::write(fake.dir.join("opencode.json"), "{}").unwrap();
    assert!(session.rules_outdated());
}

#[tokio::test]
async fn nothing_starts_when_the_rules_cannot_be_read() {
    let fake = fake();
    fake.flag("debug-fails");
    let error = Session::spawn(fake.options.clone()).await.err().unwrap();
    assert!(matches!(error, Error::Permissions(_)), "{error}");
    assert!(!error.to_string().contains("secret"), "{error}");
    assert_eq!(fake.log("args.log"), "", "nothing was started");
}

#[tokio::test]
async fn streams_a_turn_with_an_approval() {
    let fake = fake();
    let (session, mut events) = fake.spawn().await;
    session.send_user_message("[tool]").await.unwrap();
    assert!(matches!(
        session.send_user_message("again").await,
        Err(Error::Busy)
    ));

    let mut seen = until(&mut events, |e| matches!(e, Event::PermissionRequest(_))).await;
    let Some(Event::PermissionRequest(asked)) = seen.last().cloned() else {
        unreachable!()
    };
    assert_eq!(asked.tool_name, "shell");
    assert_eq!(asked.input, json!({"command": "ls"}));
    assert_eq!(asked.tool_use_id.as_deref(), Some("t1"));
    assert_eq!(asked.locations, ["/tmp/a"]);
    assert_eq!(asked.options.len(), 3);
    session
        .respond_permission(&asked.request_id, PermissionDecision::allow())
        .await
        .unwrap();
    assert!(matches!(
        session
            .respond_permission(&asked.request_id, PermissionDecision::allow())
            .await,
        Err(Error::UnknownRequest(_))
    ));
    let (rest, end) = turn(&mut events).await;
    seen.extend(rest);

    seen.retain(|e| !matches!(e, Event::Ready { .. } | Event::Commands(_)));
    let text = |id: &str, text: &str| Event::Text {
        message_id: Some(id.into()),
        text: text.into(),
        parent: None,
    };
    let delta = |id: &str, text: &str| Event::TextDelta {
        message_id: Some(id.into()),
        text: text.into(),
        parent: None,
    };
    assert_eq!(
        seen[0],
        Event::TurnStart {
            session_id: "ses_1".into(),
            model: Some("a/plain".into()),
            effort: None,
            agent: Some("build".into()),
        }
    );
    assert!(matches!(&seen[1], Event::ThoughtDelta { text, .. } if text == "hmm"));
    assert_eq!(seen[2..4], [delta("m1", "ec"), delta("m1", "ho")]);
    // The block is completed before the tool that follows it, and the tool is
    // announced once, with its input.
    assert_eq!(seen[4], text("m1", "echo"));
    assert_eq!(
        seen[5],
        Event::ToolStart(ToolCall {
            id: "t1".into(),
            name: "shell".into(),
            title: Some("ls".into()),
            kind: Some("execute".into()),
            input: json!({"command": "ls"}),
            locations: vec![],
            parent: None,
        })
    );
    assert!(matches!(seen[6], Event::PermissionRequest(_)));
    assert_eq!(
        seen[7],
        Event::ToolResult {
            id: "t1".into(),
            content: json!([{"type": "text", "text": "a.txt"}]),
            is_error: false,
            parent: None,
        }
    );
    assert_eq!(seen[8], delta("m2", "done"));
    assert_eq!(
        seen[9],
        Event::Usage {
            used: 10,
            size: 100,
            cost_usd: Some(0.5)
        }
    );
    assert_eq!(seen[10], text("m2", "done"));
    assert_eq!(seen.len(), 12, "{seen:?}");
    assert_eq!(end.subtype, "end_turn");
    assert!(!end.is_error && !end.interrupted());
    assert_eq!(end.total_cost_usd, 0.5);
    assert_eq!(end.usage.unwrap().total_tokens, 10);
    assert_eq!(answers(&fake), [(json!(71), selected("once"))]);

    // Free again as soon as the end is seen.
    session.send_user_message("hi").await.unwrap();
    assert_eq!(turn(&mut events).await.1.subtype, "end_turn");
}

#[tokio::test]
async fn answers_permission_requests_as_decided() {
    let fake = fake();
    let (session, mut events) = fake.spawn().await;
    for decision in [
        PermissionDecision::Allow { always: true },
        PermissionDecision::deny("no"),
    ] {
        session.send_user_message("[tool]").await.unwrap();
        let asked = request(&mut events).await;
        session
            .respond_permission(&asked.request_id, decision)
            .await
            .unwrap();
        // Providers reuse tool ids; each turn's call is announced and ended.
        let (seen, _) = turn(&mut events).await;
        assert!(seen.iter().any(|e| matches!(e, Event::ToolResult { .. })));
    }

    // No way to refuse on offer: cancelled, never approved.
    session.send_user_message("[once-only]").await.unwrap();
    let asked = request(&mut events).await;
    session
        .respond_permission(&asked.request_id, PermissionDecision::deny("no"))
        .await
        .unwrap();
    turn(&mut events).await;

    session.send_user_message("[withdraw]").await.unwrap();
    let asked = request(&mut events).await;
    let (seen, _) = turn(&mut events).await;
    assert!(seen.contains(&Event::PermissionCancelled {
        request_id: asked.request_id.clone()
    }));
    assert!(matches!(
        session
            .respond_permission(&asked.request_id, PermissionDecision::allow())
            .await,
        Err(Error::UnknownRequest(_))
    ));

    assert_eq!(
        answers(&fake),
        [
            (json!(71), selected("always")),
            (json!(71), selected("reject")),
            (json!(72), json!({"outcome": "cancelled"})),
            (json!(73), Value::Null),
        ]
    );
}

#[tokio::test]
async fn an_approval_is_not_widened() {
    let fake = fake();
    let (session, mut events) = fake.spawn().await;
    session.send_user_message("[once-only]").await.unwrap();
    let asked = request(&mut events).await;
    // "Always" may settle for once, and once is what is on offer.
    session
        .respond_permission(
            &asked.request_id,
            PermissionDecision::Allow { always: true },
        )
        .await
        .unwrap();
    turn(&mut events).await;
    assert_eq!(answers(&fake), [(json!(72), selected("yes"))]);
}

#[tokio::test]
async fn interrupt_stops_the_turn_and_cancels_what_is_pending() {
    let fake = fake();
    let (session, mut events) = fake.spawn().await;

    for message in ["[slow]", "[cancel-error]"] {
        session.send_user_message(message).await.unwrap();
        until(&mut events, |e| matches!(e, Event::TextDelta { .. })).await;
        session.interrupt().await.unwrap();
        let (seen, end) = turn(&mut events).await;
        assert!(end.interrupted() && !end.is_error, "{end:?}");
        assert!(seen.iter().any(|e| matches!(e, Event::Text { .. })));
        assert!(!seen.iter().any(|e| matches!(e, Event::Error { .. })));
    }

    session.send_user_message("[slow-ask]").await.unwrap();
    let asked = request(&mut events).await;
    session.interrupt().await.unwrap();
    let (seen, end) = turn(&mut events).await;
    assert!(end.interrupted());
    assert!(seen.contains(&Event::PermissionCancelled {
        request_id: asked.request_id
    }));

    // Deny and interrupt in one.
    session.send_user_message("[leave-open]").await.unwrap();
    let asked = request(&mut events).await;
    let deny = PermissionDecision::Deny {
        message: "stop".into(),
        interrupt: true,
    };
    session
        .respond_permission(&asked.request_id, deny)
        .await
        .unwrap();
    assert!(turn(&mut events).await.1.interrupted());

    session.send_user_message("hi").await.unwrap();
    assert!(!turn(&mut events).await.1.interrupted());
    assert_eq!(
        answers(&fake),
        [
            (json!(70), json!({"outcome": "cancelled"})),
            (json!(74), selected("reject")),
        ]
    );
}

#[tokio::test]
async fn selects_model_effort_and_agent() {
    let mut fake = fake();
    fake.options.model = Some("a/think".into());
    fake.options.effort = Some("high".into());
    fake.options.agent = Some("plan".into());
    let (session, mut events) = fake.spawn().await;
    let config = session.config();
    assert_eq!(config.model.as_deref(), Some("a/think"));
    assert_eq!(config.effort.as_deref(), Some("high"));
    assert_eq!(config.agent.as_deref(), Some("plan"));
    let levels: Vec<&str> = config.efforts.iter().map(|c| c.value.as_str()).collect();
    assert_eq!(levels, ["low", "high"]);
    let chosen: Vec<Value> = sent(&fake, "session/set_config_option")
        .iter()
        .map(|p| json!([p["configId"], p["value"]]))
        .collect();
    assert_eq!(
        chosen,
        [
            json!(["model", "a/think"]),
            json!(["effort", "high"]),
            json!(["mode", "plan"])
        ]
    );

    assert_eq!(session.set_effort(None).await.unwrap().effort, None);
    assert!(
        session
            .set_model("a/plain")
            .await
            .unwrap()
            .efforts
            .is_empty()
    );
    assert!(matches!(
        session.set_model("no/such").await,
        Err(Error::Rejected { message, .. }) if message.contains("no/such")
    ));
    assert_eq!(session.config().model.as_deref(), Some("a/plain"));
    session.kill();
    let seen = drain(&mut events).await;
    assert!(
        seen.iter()
            .any(|e| matches!(e, Event::Config(c) if c.model.as_deref() == Some("a/plain")))
    );
}

#[tokio::test]
async fn an_effort_the_model_lacks_is_left_out() {
    let mut fake = fake();
    fake.options.effort = Some("high".into());
    let (session, _events) = fake.spawn().await;
    assert_eq!(session.config().effort, None);
    assert!(sent(&fake, "session/set_config_option").is_empty());
}

#[tokio::test]
async fn resumes_without_repeating_the_history() {
    for no_resume in [false, true] {
        let mut fake = fake();
        if no_resume {
            fake.flag("no-resume");
        }
        fake.options.resume = Some("ses_old".into());
        let (session, mut events) = fake.spawn().await;
        assert_eq!(session.session_id(), "ses_old");
        session.send_user_message("hi").await.unwrap();
        let (seen, _) = turn(&mut events).await;
        assert!(!format!("{seen:?}").contains("from history"), "{seen:?}");
        assert!(seen.iter().any(|e| matches!(e, Event::Text { .. })));
        let method = if no_resume {
            "session/load"
        } else {
            "session/resume"
        };
        assert_eq!(sent(&fake, method)[0]["sessionId"], "ses_old");
        assert!(sent(&fake, "session/new").is_empty());
    }

    let mut fake = fake();
    fake.options.resume = Some("gone".into());
    assert!(matches!(
        Session::spawn(fake.options.clone()).await,
        Err(Error::SessionNotFound(_))
    ));
}

#[tokio::test]
async fn sends_images_only_where_they_are_taken() {
    let image = Image {
        mime_type: "image/png".into(),
        data: b"png".to_vec(),
    };
    let fake = fake();
    let (session, mut events) = fake.spawn().await;
    session
        .send_user_message_with_images("look", std::slice::from_ref(&image))
        .await
        .unwrap();
    turn(&mut events).await;
    assert_eq!(
        sent(&fake, "session/prompt")[0]["prompt"],
        json!([{"type": "text", "text": "look"},
               {"type": "image", "mimeType": "image/png", "data": "cG5n"}])
    );

    let fake = common::fake();
    fake.flag("no-images");
    let (session, _events) = fake.spawn().await;
    assert!(!session.supports_images());
    assert!(matches!(
        session
            .send_user_message_with_images("look", std::slice::from_ref(&image))
            .await,
        Err(Error::ImagesUnsupported)
    ));
    // Refusing it left no turn behind.
    session.send_user_message("hi").await.unwrap();
}

#[tokio::test]
async fn a_failed_prompt_ends_the_turn() {
    let fake = fake();
    let (session, mut events) = fake.spawn().await;
    for (message, kind) in [
        ("[provider-error]", "provider.overloaded"),
        ("[auth-error]", "authentication_failed"),
    ] {
        session.send_user_message(message).await.unwrap();
        let (seen, end) = turn(&mut events).await;
        assert!(end.is_error && end.subtype == "error", "{end:?}");
        assert!(
            seen.iter()
                .any(|e| matches!(e, Event::Error { kind: Some(k), .. } if k == kind))
        );
    }
}

#[tokio::test]
async fn keeps_subagents_apart_and_answers_the_unknown() {
    let fake = fake();
    let (session, mut events) = fake.spawn().await;
    session.send_user_message("[child]").await.unwrap();
    let (seen, _) = turn(&mut events).await;
    let child = Some("ses_child".to_owned());
    let texts: Vec<(Option<String>, String)> = seen
        .iter()
        .filter_map(|e| match e {
            Event::Text { text, parent, .. } => Some((parent.clone(), text.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(
        texts,
        [(child.clone(), "sub".into()), (None, "main again".into())]
    );
    assert!(
        seen.iter()
            .any(|e| matches!(e, Event::ToolStart(c) if c.parent == child && c.name == "read"))
    );
    assert!(seen.contains(&Event::ToolResult {
        id: "ses_child:t1".into(),
        content: json!([{"type": "text", "text": "nope"}]),
        is_error: true,
        parent: child,
    }));

    session.send_user_message("[odd]").await.unwrap();
    let (seen, end) = turn(&mut events).await;
    assert!(end.is_error && end.subtype == "max_tokens");
    assert!(seen.iter().any(
        |e| matches!(e, Event::Error { kind: Some(k), message } if k == "unparsed" && message == "not json")
    ));
    assert!(
        seen.iter()
            .any(|e| matches!(e, Event::Config(c) if c.model.as_deref() == Some("a/think")))
    );
    let refused = fake
        .received()
        .into_iter()
        .find(|m| m["id"] == "x1")
        .unwrap();
    assert_eq!(refused["error"]["code"], -32601);
}

#[tokio::test]
async fn a_background_subagent_can_still_be_answered() {
    let fake = fake();
    let (session, mut events) = fake.spawn().await;
    session.send_user_message("[background]").await.unwrap();
    let asked = request(&mut events).await;
    assert_eq!(asked.parent.as_deref(), Some("ses_child"));
    let (seen, _) = turn(&mut events).await;
    assert!(
        !seen
            .iter()
            .any(|e| matches!(e, Event::PermissionCancelled { .. }))
    );
    session
        .respond_permission(&asked.request_id, PermissionDecision::allow())
        .await
        .unwrap();
    session.close().await;
    drain(&mut events).await;
    assert_eq!(answers(&fake), [(json!(77), selected("once"))]);
}

#[tokio::test]
async fn startup_failures_are_errors() {
    let fake = fake();
    fake.flag("die");
    let failed = Session::spawn(fake.options.clone()).await;
    assert!(
        matches!(&failed, Err(Error::Handshake(why)) if why.contains("bad config")),
        "{:?}",
        failed.err()
    );

    let fake = common::fake();
    fake.flag("logged-out");
    assert!(matches!(
        Session::spawn(fake.options.clone()).await,
        Err(Error::AuthRequired(_))
    ));

    let mut fake = common::fake();
    fake.options.model = Some("no/such".into());
    assert!(matches!(
        Session::spawn(fake.options.clone()).await,
        Err(Error::Rejected { .. })
    ));

    let mut fake = common::fake();
    fake.options.env = vec![("OPENCODE_CONFIG_CONTENT".into(), "junk".into())];
    assert!(matches!(
        Session::spawn(fake.options.clone()).await,
        Err(Error::ConfigContent(_))
    ));
    assert_eq!(fake.log("args.log"), "", "nothing was started");
}

#[tokio::test]
async fn a_crash_is_reported() {
    let fake = fake();
    let (session, mut events) = fake.spawn().await;
    session.send_user_message("[die]").await.unwrap();
    let seen = drain(&mut events).await;
    assert_eq!(
        seen.last(),
        Some(&Event::Exited {
            code: Some(7),
            stderr: "boom\n".into()
        })
    );
    assert!(matches!(
        session.send_user_message("late").await,
        Err(Error::Closed)
    ));
}

#[tokio::test]
async fn close_denies_and_lets_the_turn_finish() {
    let fake = fake();
    let (session, mut events) = fake.spawn().await;
    session.send_user_message("[close-midturn]").await.unwrap();
    let asked = request(&mut events).await;
    session.close().await;
    let seen = drain(&mut events).await;
    assert!(seen.contains(&Event::PermissionCancelled {
        request_id: asked.request_id
    }));
    // The second question never reaches the caller.
    assert!(
        !seen
            .iter()
            .any(|e| matches!(e, Event::PermissionRequest(_)))
    );
    assert!(
        seen.iter()
            .any(|e| matches!(e, Event::TurnEnd(end) if end.subtype == "end_turn"))
    );
    assert_eq!(
        answers(&fake),
        [
            (json!(75), selected("reject")),
            (json!(76), selected("reject"))
        ]
    );
    assert_eq!(sent(&fake, "session/close").len(), 1);
}

/// The fake's own pid and those of its two children.
async fn pids(session: &Session, events: &mut Events) -> Vec<String> {
    session.send_user_message("[pids]").await.unwrap();
    let (seen, _) = turn(events).await;
    seen.iter()
        .find_map(|e| match e {
            Event::Text { text, .. } => Some(text.split(' ').map(str::to_owned).collect()),
            _ => None,
        })
        .unwrap()
}

async fn assert_dead(pids: &[String]) {
    assert_eq!(pids.len(), 3);
    tokio::time::sleep(Duration::from_millis(500)).await;
    let survivors: Vec<_> = pids.iter().filter(|p| alive(p)).collect();
    for pid in &survivors {
        let _ = std::process::Command::new("kill").arg(pid).status();
    }
    assert!(survivors.is_empty(), "still running: {survivors:?}");
}

#[tokio::test]
async fn closing_leaves_no_process_behind() {
    let fake = fake();
    let (session, mut events) = fake.spawn().await;
    let pids = pids(&session, &mut events).await;
    session.close().await;
    drain(&mut events).await;
    assert_dead(&pids).await;
}

#[tokio::test]
async fn kill_takes_the_whole_process_tree() {
    let fake = fake();
    let (session, mut events) = fake.spawn().await;
    let pids = pids(&session, &mut events).await;
    session.kill();
    drain(&mut events).await;
    assert_dead(&pids).await;
}

#[tokio::test]
async fn dropping_the_handles_takes_the_whole_process_tree() {
    let fake = fake();
    let (session, mut events) = fake.spawn().await;
    let pids = pids(&session, &mut events).await;
    drop(session);
    drain(&mut events).await;
    assert_dead(&pids).await;
}
