//! The daemon through a real WebSocket, with a scripted harness.

mod common;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use common::{Client, World, connect, receive, send};
use rabbit_protocol::*;
use rabbitd::Daemon;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Error;

fn fake_world() -> (World, PathBuf) {
    let world = World::new();
    world.skill("tweak", "TWEAK-BODY-MARKER");
    world.skill("deck", "DECK-BODY-MARKER");
    world.skill("alpha", "ALPHA-BODY-MARKER");
    fs::create_dir_all(world.path("bin")).unwrap();
    let claude = world.path("bin/claude");
    fs::write(&claude, include_str!("fake-claude.sh")).unwrap();
    fs::set_permissions(&claude, fs::Permissions::from_mode(0o755)).unwrap();
    (world, claude)
}

fn status(result: Result<common::Socket, Error>) -> u16 {
    match result {
        Err(Error::Http(response)) => response.status().as_u16(),
        Err(other) => panic!("{other}"),
        Ok(_) => 101,
    }
}

#[tokio::test]
async fn upgrade_is_guarded() {
    let (world, claude) = fake_world();
    let daemon = Daemon::start(world.config(&claude, &[])).await.unwrap();
    assert!(daemon.addr.ip().is_loopback());
    let token = fs::read_to_string(daemon.token_path()).unwrap();
    let mode = fs::metadata(daemon.token_path()).unwrap().permissions();
    assert_eq!(mode.mode() & 0o777, 0o600);

    assert_eq!(status(connect(&daemon, None, None).await), 401);
    assert_eq!(status(connect(&daemon, Some("wrong"), None).await), 401);
    let foreign = connect(&daemon, Some(&token), Some("https://evil.example")).await;
    assert_eq!(status(foreign), 403);
    let own = format!("http://{}", daemon.addr);
    assert_eq!(
        status(connect(&daemon, Some(&token), Some(&own)).await),
        101
    );

    let mut socket = connect(&daemon, Some(&token), None).await.unwrap();
    let hello = ClientMessage::Hello(Hello {
        protocol_version: PROTOCOL_VERSION + 1,
        resume: None,
    });
    send(&mut socket, &hello).await;
    assert!(matches!(
        receive(&mut socket).await,
        ServerMessage::Failure { id: None, error } if error.code == ErrorCode::IncompatibleVersion
    ));
    daemon.shutdown().await;
}

#[tokio::test]
async fn allow_all_answers_approvals_without_asking() {
    let (world, claude) = fake_world();
    let daemon = Daemon::start(world.config(&claude, &[])).await.unwrap();
    let mut client = Client::open(&daemon, None).await;
    assert_eq!(
        client.request(Request::GetAllowAll).await.unwrap(),
        Reply::AllowAll { enabled: false }
    );
    let (_, session) = client.new_session(&world.path("project"), "haiku").await;
    let set = Request::SetAllowAll { enabled: true };
    assert_eq!(
        client.request(set).await.unwrap(),
        Reply::AllowAll { enabled: true }
    );

    // The tool runs at once: no card waits for a click.
    let from = client.events.len();
    client.send_message(&session, "[tool] go").await;
    assert_eq!(client.turn_end(from).await, TurnOutcome::Completed);
    let items = client.timeline(&session).await;
    assert!(
        items
            .iter()
            .any(|i| matches!(&i.body, ItemBody::ToolCall { status: ToolStatus::Succeeded, .. }))
    );
    assert!(
        !items
            .iter()
            .any(|i| matches!(&i.body, ItemBody::ToolCall { status: ToolStatus::AwaitingApproval { .. }, .. }))
    );
    daemon.shutdown().await;

    // It is kept across a restart.
    let daemon = Daemon::start(world.config(&claude, &[])).await.unwrap();
    let mut client = Client::open(&daemon, None).await;
    assert_eq!(
        client.request(Request::GetAllowAll).await.unwrap(),
        Reply::AllowAll { enabled: true }
    );
    daemon.shutdown().await;
}

#[tokio::test]
async fn sessions_modes_approvals_and_restart() {
    let (world, claude) = fake_world();
    let daemon = Daemon::start(world.config(&claude, &[])).await.unwrap();
    let mut client = Client::open(&daemon, None).await;
    let harness = &client.snapshot().harnesses[0];
    assert_eq!(
        harness.availability,
        Availability::Ready {
            version: "9.9.9".into()
        }
    );
    let epoch = client.welcome.epoch.clone();

    // FR-01: untrusted folders cannot host sessions.
    let project = world.path("project").display().to_string();
    let untrusted = Request::AddProject {
        path: project.clone(),
        trusted: false,
    };
    let Reply::ProjectAdded { project_id } = client.request(untrusted).await.unwrap() else {
        panic!("no project");
    };
    let create = Request::CreateSession {
        project_id: project_id.clone(),
        harness: HarnessKind::ClaudeCode,
        model: "haiku".into(),
    };
    let error = client.request(create).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::ProjectNotTrusted);
    let (same, session) = client.new_session(&world.path("project"), "haiku").await;
    assert_eq!(same, project_id);
    let summary = client.session(&session);
    assert_eq!(summary.mode.selected, Mode::Tweak);
    assert_eq!(summary.mode.badge, ModeBadge::Pending);

    // FR-09: modes are not skills.
    let list = Request::ListSkills {
        session_id: session.clone(),
    };
    let Reply::Skills { skills } = client.request(list).await.unwrap() else {
        panic!("no skills");
    };
    let ids: Vec<_> = skills.iter().map(|s| s.id.as_str()).collect();
    assert_eq!(ids, ["alpha"]);

    // FR-04, FR-05, FR-07.
    let from = client.events.len();
    client.send_message(&session, "hello").await;
    assert_eq!(client.turn_end(from).await, TurnOutcome::Completed);
    let items = client.timeline(&session).await;
    let mode = client.session(&session).mode.clone();
    assert_eq!(mode.badge, ModeBadge::Applied);
    let applied = mode.applied.unwrap();
    assert_eq!((applied.mode, applied.turn), (Mode::Tweak, 1));
    assert!(applied.source_path.ends_with("skills/tweak/SKILL.md"));
    assert_eq!(applied.content_hash.len(), 64);
    assert!(items.iter().any(|i| matches!(&i.body,
        ItemBody::AssistantText { text, streaming: false } if text == "echo")));
    assert!(
        items
            .iter()
            .any(|i| matches!(i.body, ItemBody::ModeApplied(_)))
    );

    // FR-06, FR-07: the switch waits for the next turn.
    let set = Request::SetMode {
        session_id: session.clone(),
        mode: Mode::Deck,
    };
    client.request(set).await.unwrap();
    assert_eq!(client.session(&session).mode.badge, ModeBadge::Pending);

    // FR-09, FR-10: a skill on the message, approved from a second client.
    let mut phone = Client::open(&daemon, None).await;
    let from = client.events.len();
    let message = Request::SendMessage {
        session_id: session.clone(),
        text: "[tool] go".into(),
        skill: Some("alpha".into()),
        images: Vec::new(),
    };
    client.request(message).await.unwrap();
    let prompt = phone
        .item(0, |item| match &item.body {
            ItemBody::ToolCall {
                status: ToolStatus::AwaitingApproval { prompt_id },
                ..
            } => Some(prompt_id.clone()),
            _ => None,
        })
        .await;
    let allow = Request::ResolveApproval {
        session_id: session.clone(),
        prompt_id: prompt,
        decision: Decision::Allow,
    };
    phone.request(allow.clone()).await.unwrap();
    assert_eq!(client.turn_end(from).await, TurnOutcome::Completed);
    let error = client.request(allow).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::AlreadyResolved);
    assert_eq!(client.session(&session).mode.badge, ModeBadge::Applied);
    let items = client.timeline(&session).await;
    assert!(items.iter().any(|i| matches!(&i.body,
        ItemBody::ToolCall { status: ToolStatus::Succeeded, output: Some(o), ended_at: Some(end), .. }
            if o == "a.txt" && *end >= i.created_at)));
    let args = fs::read_to_string(world.path("bin/args.log")).unwrap();
    let args: Vec<_> = args.lines().collect();
    assert_eq!(args.len(), 2, "one restart for the switch");
    assert!(args[1].contains("--resume fake-1"));
    // The delivered text is the file without its frontmatter.
    let modes = fs::read_to_string(world.path("bin/modes.log")).unwrap();
    assert_eq!(modes, "TWEAK-BODY-MARKER\nDECK-BODY-MARKER\n");
    let stdin = fs::read_to_string(world.path("bin/stdin.log")).unwrap();
    assert!(stdin.contains("/alpha [tool] go") && stdin.contains("[rabbit] 모드가 deck"));

    // A question.
    let from = client.events.len();
    client.send_message(&session, "[ask]").await;
    let prompt = client
        .item(from, |item| match &item.body {
            ItemBody::Question { prompt_id, .. } => Some(prompt_id.clone()),
            _ => None,
        })
        .await;
    let answer = Request::AnswerQuestion {
        session_id: session.clone(),
        prompt_id: prompt,
        answers: vec![Answer {
            selected: vec!["Blue".into()],
            text: None,
        }],
    };
    client.request(answer).await.unwrap();
    assert_eq!(client.turn_end(from).await, TurnOutcome::Completed);
    let stdin = fs::read_to_string(world.path("bin/stdin.log")).unwrap();
    assert!(stdin.contains(r#""Color?":"Blue""#), "{stdin}");

    // FR-11: queued messages wait; interrupt stops the turn.
    let interrupt = Request::Interrupt {
        session_id: session.clone(),
    };
    let error = client.request(interrupt.clone()).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::NotRunning);
    let from = client.events.len();
    client.send_message(&session, "[slow]").await;
    client
        .until(from, |e| {
            matches!(e, Event::ItemAdded { item, .. }
            if matches!(item.body, ItemBody::AssistantText { .. }))
            .then_some(())
        })
        .await;
    let queued = client.send_message(&session, "after").await;
    let items = client.timeline(&session).await;
    assert!(items.iter().any(|i| i.id == queued
        && matches!(i.body, ItemBody::UserMessage { queued: true, .. })));
    client.request(interrupt.clone()).await.unwrap();
    assert_eq!(client.turn_end(from).await, TurnOutcome::Interrupted);
    let after = client
        .item(from, |i| {
            (i.id == queued && i.turn.is_some()).then_some(i.turn)
        })
        .await;
    client
        .item(from, |i| {
            (i.turn == after && matches!(i.body, ItemBody::TurnEnded { .. })).then_some(())
        })
        .await;

    // A harness that ignores the interrupt is killed within three seconds.
    let from = client.events.len();
    client.send_message(&session, "[stuck]").await;
    client
        .until(from, |e| {
            matches!(e, Event::ItemAdded { item, .. }
            if matches!(item.body, ItemBody::AssistantText { .. }))
            .then_some(())
        })
        .await;
    let started = Instant::now();
    client.request(interrupt).await.unwrap();
    assert_eq!(client.turn_end(from).await, TurnOutcome::Interrupted);
    assert!(started.elapsed() < Duration::from_secs(3));

    // Reconnect: only the missed events.
    let resume = ResumeFrom {
        epoch: epoch.clone(),
        seq: phone.seq,
    };
    let behind = client.seq;
    drop(phone);
    let mut phone = Client::open(&daemon, Some(resume)).await;
    assert_eq!(phone.welcome.start, Start::Replay);
    // The replay ends exactly where the other client is.
    phone.catch_up(behind).await;

    // FR-08: a missing source blocks sending.
    let deck = world.path("home/.claude/skills/deck/SKILL.md");
    let original = fs::read(&deck).unwrap();
    fs::remove_file(&deck).unwrap();
    let message = Request::SendMessage {
        session_id: session.clone(),
        text: "no mode".into(),
        skill: None,
        images: Vec::new(),
    };
    let error = client.request(message).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::ModeFailed);
    assert!(matches!(
        client.session(&session).mode.badge,
        ModeBadge::Failed {
            reason: ModeFailure::SourceMissing { .. }
        }
    ));
    fs::write(&deck, original).unwrap();

    // FR-03: restart the daemon and continue the same harness session.
    let items = client.timeline(&session).await;
    daemon.shutdown().await;
    let daemon = Daemon::start(world.config(&claude, &[])).await.unwrap();
    let resume = ResumeFrom {
        epoch,
        seq: client.seq,
    };
    let mut client = Client::open(&daemon, Some(resume)).await;
    let snapshot = client.snapshot().clone();
    assert_eq!(snapshot.projects[0].id, project_id);
    assert_eq!(snapshot.sessions[0].mode.selected, Mode::Deck);
    assert_eq!(client.timeline(&session).await, items);
    // The record of the last delivery survives, but this daemon delivered nothing.
    assert!(snapshot.sessions[0].mode.applied.is_some());
    assert_eq!(snapshot.sessions[0].mode.badge, ModeBadge::Pending);
    let from = client.events.len();
    client.send_message(&session, "again").await;
    assert_eq!(client.turn_end(from).await, TurnOutcome::Completed);
    client.timeline(&session).await;
    let delivered = client.session(&session).mode.clone();
    assert_eq!(delivered.badge, ModeBadge::Applied);

    // An edited mode file is pending until the next turn delivers it.
    world.skill("deck", "DECK-BODY-MARKER edited");
    let fresh = Client::open(&daemon, None).await;
    assert_eq!(fresh.snapshot().sessions[0].mode.badge, ModeBadge::Pending);
    let from = client.events.len();
    client.send_message(&session, "after the edit").await;
    client.turn_end(from).await;
    client.timeline(&session).await;
    let mode = client.session(&session).mode.clone();
    assert_eq!(mode.badge, ModeBadge::Applied);
    assert_ne!(
        mode.applied.unwrap().content_hash,
        delivered.applied.unwrap().content_hash
    );
    let args = fs::read_to_string(world.path("bin/args.log")).unwrap();
    assert!(args.lines().last().unwrap().contains("--resume fake-1"));

    // A crash mid-turn fails that turn only.
    let from = client.events.len();
    client.send_message(&session, "[die]").await;
    assert!(matches!(
        client.turn_end(from).await,
        TurnOutcome::Failed { message } if message.contains("boom")
    ));
    daemon.shutdown().await;

    // FR-08: no skill body is ever stored.
    for entry in fs::read_dir(world.path("data")).unwrap() {
        let bytes = fs::read(entry.unwrap().path()).unwrap();
        assert!(!bytes.windows(11).any(|w| w == b"BODY-MARKER"));
    }
}

#[tokio::test]
async fn a_logged_out_harness_is_reported_before_a_session_exists() {
    let (world, claude) = fake_world();
    fs::write(world.path("bin/logged-out"), "").unwrap();
    let daemon = Daemon::start(world.config(&claude, &[])).await.unwrap();
    let mut client = Client::open(&daemon, None).await;
    assert!(matches!(
        client.snapshot().harnesses[0].availability,
        Availability::LoginRequired { .. }
    ));
    let add = Request::AddProject {
        path: world.path("project").display().to_string(),
        trusted: true,
    };
    let Reply::ProjectAdded { project_id } = client.request(add).await.unwrap() else {
        panic!("no project");
    };
    let create = Request::CreateSession {
        project_id,
        harness: HarnessKind::ClaudeCode,
        model: "haiku".into(),
    };
    let error = client.request(create.clone()).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::HarnessNotReady);

    // FR-02: after a terminal login a refresh is enough.
    fs::remove_file(world.path("bin/logged-out")).unwrap();
    client.request(Request::RefreshHarnesses).await.unwrap();
    client.request(create).await.unwrap();
    daemon.shutdown().await;
}

#[tokio::test]
async fn a_restart_closes_the_open_turn_and_holds_the_queue() {
    let (world, claude) = fake_world();
    let daemon = Daemon::start(world.config(&claude, &[])).await.unwrap();
    let mut client = Client::open(&daemon, None).await;
    let (_, session) = client.new_session(&world.path("project"), "haiku").await;
    client.send_message(&session, "[tool]").await;
    client
        .item(0, |item| {
            matches!(
                item.body,
                ItemBody::ToolCall {
                    status: ToolStatus::AwaitingApproval { .. },
                    ..
                }
            )
            .then_some(())
        })
        .await;
    let queued = client.send_message(&session, "later").await;
    assert_eq!(client.session(&session).status, SessionStatus::AwaitingUser);
    daemon.shutdown().await;

    let daemon = Daemon::start(world.config(&claude, &[])).await.unwrap();
    let mut client = Client::open(&daemon, None).await;
    assert_eq!(client.snapshot().sessions[0].status, SessionStatus::Idle);
    let items = client.timeline(&session).await;
    assert!(items.iter().any(|i| matches!(
        i.body,
        ItemBody::ToolCall {
            status: ToolStatus::Cancelled,
            ..
        }
    )));
    assert!(items.iter().any(|i| matches!(
        i.body,
        ItemBody::TurnEnded {
            outcome: TurnOutcome::Interrupted
        }
    )));
    assert!(items.iter().any(|i| i.id == queued && i.turn.is_none()));

    // The held message goes first once the owner writes again.
    let from = client.events.len();
    let next = client.send_message(&session, "now").await;
    let first = client
        .item(from, |i| (i.id == queued).then_some(i.turn).flatten())
        .await;
    let second = client
        .item(from, |i| (i.id == next).then_some(i.turn).flatten())
        .await;
    assert!(first < second);
    daemon.shutdown().await;
}

async fn get(daemon: &Daemon, path: &str, token: Option<&str>) -> (String, Vec<u8>) {
    let mut stream = TcpStream::connect(daemon.addr).await.unwrap();
    let auth = token.map_or(String::new(), |t| format!("Authorization: Bearer {t}\r\n"));
    let request = format!("GET {path} HTTP/1.1\r\nHost: {}\r\n{auth}\r\n", daemon.addr);
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut response = Vec::new();
    stream.read_to_end(&mut response).await.unwrap();
    let split = response.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
    let status = String::from_utf8_lossy(&response[..split]).into_owned();
    (
        status.lines().next().unwrap().to_owned(),
        response[split + 4..].to_vec(),
    )
}

#[tokio::test]
async fn the_design_stage_locks_screens_until_the_owner_decides() {
    let (world, claude) = fake_world();
    let project = world.path("project");
    let git = std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(&project)
        .status();
    assert!(git.unwrap().success());
    let daemon = Daemon::start(world.config(&claude, &[])).await.unwrap();
    let mut client = Client::open(&daemon, None).await;
    let (_, session) = client.new_session(&project, "haiku").await;

    // FR-23: a screen edit outside a stage is refused and opens one.
    let from = client.events.len();
    client.send_message(&session, "[screen]").await;
    client.turn_end(from).await;
    let stage = client.design(&session).await;
    assert_eq!(stage.phase, DesignPhase::Mockup);
    assert_eq!(stage.trigger, Some(DesignTrigger::PatternGuard));
    let log = fs::read_to_string(world.path("bin/stdin.log")).unwrap();
    let line = log
        .lines()
        .find(|l| l.starts_with("hook ") && l.contains("src/ui/main.rs"));
    assert!(line.unwrap().contains(r#""permissionDecision":"deny""#));
    let items = client.timeline(&session).await;
    assert!(items.iter().any(|i| matches!(
        i.body,
        ItemBody::ToolCall {
            status: ToolStatus::Denied,
            ..
        }
    )));

    let error = client
        .decide(
            &session,
            DesignDecision::Approve {
                mockup: String::new(),
                chosen: None,
            },
        )
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::BadRequest);
    let skip = DesignDecision::Skip {
        reason: SkipReason::SpecifiedValue,
    };
    let from = client.events.len();
    client.decide(&session, skip.clone()).await.unwrap();
    client.turn_end(from).await;
    assert_eq!(
        client.design(&session).await.phase,
        DesignPhase::Implementing
    );
    let error = client.decide(&session, skip).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::AlreadyResolved);
    let items = client.timeline(&session).await;
    assert!(items.iter().any(|i| matches!(&i.body,
        ItemBody::UserMessage { text, .. } if text.contains("건너뛴다"))));

    // The agent declares; the mockup waits for review (FR-24, FR-25).
    let from = client.events.len();
    client.send_message(&session, "[declare]").await;
    // A shell command in the stage waits for the owner, whatever the settings.
    let prompt = client
        .item(from, |item| match &item.body {
            ItemBody::ToolCall {
                name,
                status: ToolStatus::AwaitingApproval { prompt_id },
                ..
            } => {
                assert_eq!(name, "Bash", "only the shell command asks");
                Some(prompt_id.clone())
            }
            _ => None,
        })
        .await;
    assert_eq!(client.design(&session).await.phase, DesignPhase::Mockup);
    let allow = Request::ResolveApproval {
        session_id: session.clone(),
        prompt_id: prompt,
        decision: Decision::Allow,
    };
    client.request(allow).await.unwrap();
    client.turn_end(from).await;
    let stage = client.design(&session).await;
    assert_eq!(stage.phase, DesignPhase::AwaitingApproval);
    assert_eq!(stage.trigger, Some(DesignTrigger::AgentDeclared));
    assert_eq!(stage.violations, ["outside.txt"]);
    assert_eq!(stage.mockups.len(), 1);
    let mockup = &stage.mockups[0];
    assert!(
        mockup
            .figma_url
            .as_deref()
            .unwrap()
            .ends_with("node-id=one")
    );
    assert_eq!(mockup.file_name, "one.png");
    assert_eq!(mockup.caption.as_deref(), Some("list one"));
    assert_eq!(mockup.notes, ["moved the button", "kept the tokens"]);
    let size = ImageSize {
        width: 1440,
        height: 900,
    };
    assert_eq!(mockup.size, Some(size));
    let log = fs::read_to_string(world.path("bin/stdin.log")).unwrap();
    let hook = |path: &str| {
        let line = log
            .lines()
            .find(|l| l.starts_with("hook ") && l.contains(path));
        line.unwrap().contains(r#""permissionDecision":"deny""#)
    };
    assert!(hook("src/ui/a.rs"));
    assert!(!hook("notes.md"));
    let reply = |mark: &str| log.lines().find(|l| l.starts_with(mark)).unwrap();
    assert!(reply("mockwrite ").contains(r#""behavior":"allow""#));
    assert!(reply("shell ").contains(r#""permissionDecision":"allow""#));
    let exclude = fs::read_to_string(project.join(".git/info/exclude")).unwrap();
    assert!(exclude.contains(".rabbit/mockups/"));

    let token = fs::read_to_string(daemon.token_path()).unwrap();
    let (status, body) = get(&daemon, &mockup.preview_url, Some(&token)).await;
    assert!(status.contains("200") && body.ends_with(b"one"), "{status}");
    let (status, _) = get(&daemon, &mockup.preview_url, None).await;
    assert!(status.contains("401"), "{status}");
    let (status, _) = get(&daemon, "/mockups/../token", Some(&token)).await;
    assert!(status.contains("404"), "{status}");

    // FR-22: the stage does not follow the mode tab.
    let set = Request::SetMode {
        session_id: session.clone(),
        mode: Mode::Deck,
    };
    client.request(set).await.unwrap();
    assert_eq!(
        client.design(&session).await.phase,
        DesignPhase::AwaitingApproval
    );

    client
        .upload(&session, SHOT, ImageFormat::Png, &png("shot"))
        .await
        .unwrap();
    let approve_with_image = Request::DecideDesign {
        session_id: session.clone(),
        decision: DesignDecision::Approve {
            mockup: mockup.preview_url.clone(),
            chosen: None,
        },
        images: vec![SHOT.into()],
    };
    let error = client.request(approve_with_image).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::BadRequest);

    let from = client.events.len();
    let changes = Request::DecideDesign {
        session_id: session.clone(),
        decision: DesignDecision::RequestChanges {
            feedback: "[draw] tighter".into(),
        },
        images: vec![SHOT.into()],
    };
    client.request(changes).await.unwrap();
    client.turn_end(from).await;
    let url = format!("/attachments/{}/{SHOT}.png", session.0);
    assert!(
        client
            .timeline(&session)
            .await
            .iter()
            .any(|i| matches!(&i.body,
        ItemBody::UserMessage { text, images, .. }
            if text == "[draw] tighter" && images == std::slice::from_ref(&url)))
    );
    assert_eq!(
        user_content(&world, "[draw] tighter")[0]["source"]["data"],
        base64(&png("shot"))
    );
    let stage = client.design(&session).await;
    assert_eq!(stage.phase, DesignPhase::AwaitingApproval);
    assert_eq!(stage.mockups.len(), 2);
    assert_eq!(stage.mockups[0].feedback.as_deref(), Some("[draw] tighter"));

    // Approval names the mockup the owner saw; an older one is refused.
    let approve = |mockup: &str| DesignDecision::Approve {
        mockup: mockup.into(),
        chosen: None,
    };
    let older = stage.mockups[0].preview_url.clone();
    let seen = stage.mockups[1].preview_url.clone();
    for stale in [older.as_str(), ""] {
        let error = client.decide(&session, approve(stale)).await.unwrap_err();
        assert_eq!(error.code, ErrorCode::BadRequest);
    }
    // A preview that appeared since counts, even before any event announced it.
    let folder = project.join(".rabbit/mockups").join(&session.0);
    fs::write(folder.join("three.png"), b"\x89PNG\r\n\x1a\nthree").unwrap();
    let error = client.decide(&session, approve(&seen)).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::BadRequest);
    let stage = client.design(&session).await;
    assert_eq!(stage.mockups.len(), 3);
    assert_eq!(stage.phase, DesignPhase::AwaitingApproval);

    // The pick is one of those not yet answered with a change request.
    let pick = |chosen: &str| DesignDecision::Approve {
        mockup: stage.mockups[2].preview_url.clone(),
        chosen: Some(chosen.into()),
    };
    let error = client.decide(&session, pick(&older)).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::BadRequest);
    let from = client.events.len();
    client.decide(&session, pick(&seen)).await.unwrap();
    client.turn_end(from).await;
    let items = client.timeline(&session).await;
    assert!(items.iter().any(|i| matches!(&i.body,
        ItemBody::UserMessage { text, .. }
            if text.contains("A `two.png` (list two)") && text.contains("node-id=two"))));
    // The gated process is replaced, so prompts follow the owner's settings again.
    let args = fs::read_to_string(world.path("bin/args.log")).unwrap();
    let args: Vec<_> = args.lines().collect();
    assert!(args[args.len() - 2].contains("--permission-mode manual"));
    assert!(!args[args.len() - 1].contains("--permission-mode"));
    let from = client.events.len();
    client.send_message(&session, "[hook]").await;
    client.turn_end(from).await;
    let log = fs::read_to_string(world.path("bin/stdin.log")).unwrap();
    let line = log
        .lines()
        .find(|l| l.starts_with("hook ") && l.contains("src/ui/after.rs"));
    assert!(!line.unwrap().contains("deny"));

    // The owner turns it on; the next message tells the agent.
    let start = Request::StartDesign {
        session_id: session.clone(),
    };
    client.request(start).await.unwrap();
    let stage = client.design(&session).await;
    assert_eq!(stage.trigger, Some(DesignTrigger::Owner));
    assert!(stage.mockups.is_empty());
    let from = client.events.len();
    client.send_message(&session, "plain").await;
    client.turn_end(from).await;
    let log = fs::read_to_string(world.path("bin/stdin.log")).unwrap();
    let sent = log.lines().find(|l| l.contains("plain")).unwrap();
    assert!(sent.contains("[rabbit] 디자인 단계"), "{sent}");
    daemon.shutdown().await;
}

#[tokio::test]
async fn a_dead_or_unresumable_process_is_retried_by_the_next_message() {
    let (world, claude) = fake_world();
    let daemon = Daemon::start(world.config(&claude, &[])).await.unwrap();
    let mut client = Client::open(&daemon, None).await;
    let (_, session) = client.new_session(&world.path("project"), "haiku").await;
    async fn run(client: &mut Client, session: &SessionId, text: &str) -> TurnOutcome {
        let from = client.events.len();
        client.send_message(session, text).await;
        let outcome = client.turn_end(from).await;
        client.timeline(session).await;
        outcome
    }
    async fn switch(client: &mut Client, session: &SessionId, mode: Mode) {
        let set = Request::SetMode {
            session_id: session.clone(),
            mode,
        };
        client.request(set).await.unwrap();
    }
    assert_eq!(
        run(&mut client, &session, "hello").await,
        TurnOutcome::Completed
    );

    // A process that had served a turn dies before the next one starts.
    let outcome = run(&mut client, &session, "[die-early]").await;
    assert!(matches!(outcome, TurnOutcome::Failed { .. }));
    assert_eq!(client.session(&session).mode.badge, ModeBadge::Applied);
    assert_eq!(
        run(&mut client, &session, "again").await,
        TurnOutcome::Completed
    );

    // A new process that dies says so, and sending again still retries.
    switch(&mut client, &session, Mode::Deck).await;
    run(&mut client, &session, "[die-early]").await;
    assert!(matches!(
        client.session(&session).mode.badge,
        ModeBadge::Failed {
            reason: ModeFailure::HarnessRestartFailed { .. }
        }
    ));
    assert_eq!(
        run(&mut client, &session, "once more").await,
        TurnOutcome::Completed
    );

    // A conversation that cannot be resumed fails once, then starts over.
    fs::write(world.path("bin/lost"), "").unwrap();
    switch(&mut client, &session, Mode::Tweak).await;
    let outcome = run(&mut client, &session, "resume").await;
    assert!(matches!(
        outcome,
        TurnOutcome::Failed { message } if message.contains("새 대화")
    ));
    assert_eq!(
        run(&mut client, &session, "fresh").await,
        TurnOutcome::Completed
    );
    let args = fs::read_to_string(world.path("bin/args.log")).unwrap();
    assert!(!args.lines().last().unwrap().contains("--resume"));
    daemon.shutdown().await;
}

#[tokio::test]
async fn a_model_switch_waits_for_the_next_turn_and_reports_what_ran() {
    let (world, claude) = fake_world();
    let daemon = Daemon::start(world.config(&claude, &[])).await.unwrap();
    let mut client = Client::open(&daemon, None).await;
    let (_, session) = client.new_session(&world.path("project"), "haiku").await;
    assert!(client.session(&session).model_state.pending);
    let applied = |model: &str, turn| {
        Some(ModelApplication {
            model: model.into(),
            reported: format!("claude-{model}"),
            turn,
        })
    };
    let set = |model: &str| Request::SetModel {
        session_id: session.clone(),
        model: model.into(),
    };

    let from = client.events.len();
    client.send_message(&session, "hello").await;
    client.turn_end(from).await;
    client.timeline(&session).await;
    let state = client.session(&session).model_state.clone();
    assert_eq!(state.applied, applied("haiku", 1));
    assert!(!state.pending);
    // The list is now what the harness itself offers.
    let offered = client
        .until(0, |event| match event {
            Event::HarnessUpdated { harness } => Some(harness.models.clone()),
            _ => None,
        })
        .await;
    let ids: Vec<_> = offered.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids, ["haiku", "sonnet"]);
    assert_eq!(offered[0].description.as_deref(), Some("Quick"));

    let error = client.request(set("--dangerous")).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::BadRequest);
    client.request(set("sonnet")).await.unwrap();
    let summary = client.session(&session).clone();
    assert_eq!(summary.model, "sonnet");
    assert_eq!(summary.model_state.applied, applied("haiku", 1));
    assert!(summary.model_state.pending);
    // Back to what runs: nothing is pending.
    client.request(set("haiku")).await.unwrap();
    assert!(!client.session(&session).model_state.pending);

    client.request(set("sonnet")).await.unwrap();
    let from = client.events.len();
    client.send_message(&session, "again").await;
    client.turn_end(from).await;
    client.timeline(&session).await;
    let state = client.session(&session).model_state.clone();
    assert_eq!(state.applied, applied("sonnet", 2));
    assert!(!state.pending);
    let args = fs::read_to_string(world.path("bin/args.log")).unwrap();
    let last = args.lines().last().unwrap();
    assert!(last.contains("--resume fake-1") && last.contains("--model sonnet"));
    daemon.shutdown().await;

    let daemon = Daemon::start(world.config(&claude, &[])).await.unwrap();
    let client = Client::open(&daemon, None).await;
    assert!(client.snapshot().sessions[0].model_state.pending);
    daemon.shutdown().await;
}

async fn set_effort(client: &mut Client, session: &SessionId, effort: Option<Effort>) {
    let request = Request::SetEffort {
        session_id: session.clone(),
        effort,
    };
    client.request(request).await.unwrap();
}

/// Run one turn and return the session as it is afterwards.
async fn turn(client: &mut Client, session: &SessionId) -> (TurnOutcome, SessionSummary) {
    let from = client.events.len();
    client.send_message(session, "hello").await;
    let outcome = client.turn_end(from).await;
    client.timeline(session).await;
    (outcome, client.session(session).clone())
}

fn ran(selected: Option<Effort>, effort: Effort, turn: TurnNumber) -> Option<EffortApplication> {
    Some(EffortApplication {
        selected,
        report: EffortReport::Level { effort },
        turn,
    })
}

#[tokio::test]
async fn an_effort_switch_waits_for_the_next_turn_and_reports_what_ran() {
    let (world, claude) = fake_world();
    let daemon = Daemon::start(world.config(&claude, &[])).await.unwrap();
    let mut client = Client::open(&daemon, None).await;
    let (_, session) = client.new_session(&world.path("project"), "sonnet").await;
    let summary = client.session(&session).clone();
    assert_eq!(summary.effort, None);
    assert_eq!(summary.effort_state.applied, None);
    assert!(summary.effort_state.pending);
    let args = || fs::read_to_string(world.path("bin/args.log")).unwrap();
    let launches = || args().lines().count();

    // Default: no flag, and what the CLI then uses is reported.
    let (_, summary) = turn(&mut client, &session).await;
    assert_eq!(summary.effort_state.applied, ran(None, Effort::Medium, 1));
    assert!(!summary.effort_state.pending);
    assert!(!args().contains("--effort"));
    // The model list carries what the CLI says about effort.
    let models = client
        .until(0, |event| match event {
            Event::HarnessUpdated { harness } => Some(harness.models.clone()),
            _ => None,
        })
        .await;
    assert_eq!(models[0].effort_levels, Some(vec![]));
    assert_eq!(
        models[1].effort_levels,
        Some(vec![Effort::Low, Effort::High])
    );

    set_effort(&mut client, &session, Some(Effort::High)).await;
    let summary = client.session(&session).clone();
    assert_eq!(summary.effort, Some(Effort::High));
    assert_eq!(summary.effort_state.applied, ran(None, Effort::Medium, 1));
    assert!(summary.effort_state.pending);
    assert!(!summary.model_state.pending);
    // Back to what runs: nothing is pending.
    set_effort(&mut client, &session, None).await;
    assert!(!client.session(&session).effort_state.pending);

    set_effort(&mut client, &session, Some(Effort::High)).await;
    let (_, summary) = turn(&mut client, &session).await;
    let high = ran(Some(Effort::High), Effort::High, 2);
    assert_eq!(summary.effort_state.applied, high);
    assert!(!summary.effort_state.pending);
    let last = args().lines().last().unwrap().to_owned();
    assert!(last.contains("--resume fake-1") && last.contains("--effort high"));

    // An unchanged effort keeps the process.
    let before = launches();
    let (_, summary) = turn(&mut client, &session).await;
    assert_eq!(
        summary.effort_state.applied,
        ran(Some(Effort::High), Effort::High, 3)
    );
    assert_eq!(launches(), before);

    // Another model has not run with this effort yet.
    let set = Request::SetModel {
        session_id: session.clone(),
        model: "haiku".into(),
    };
    client.request(set).await.unwrap();
    assert!(client.session(&session).effort_state.pending);
    daemon.shutdown().await;

    // Kept over a restart, and not shown as applied by the new daemon.
    let daemon = Daemon::start(world.config(&claude, &[])).await.unwrap();
    let client = Client::open(&daemon, None).await;
    let summary = &client.snapshot().sessions[0];
    assert_eq!(summary.effort, Some(Effort::High));
    assert!(summary.effort_state.pending);
    daemon.shutdown().await;
}

#[tokio::test]
async fn an_effort_the_cli_or_the_model_does_not_take_is_reported() {
    let (world, claude) = fake_world();
    let daemon = Daemon::start(world.config(&claude, &[])).await.unwrap();
    let mut client = Client::open(&daemon, None).await;
    let report = |summary: SessionSummary| summary.effort_state.applied.unwrap().report;
    let level = |effort| EffortReport::Level { effort };

    // The model takes no effort.
    let (_, plain) = client.new_session(&world.path("project"), "plain").await;
    set_effort(&mut client, &plain, Some(Effort::High)).await;
    let (outcome, summary) = turn(&mut client, &plain).await;
    assert_eq!(outcome, TurnOutcome::Completed);
    assert!(!summary.effort_state.pending);
    assert_eq!(report(summary), EffortReport::Unsupported);

    // The model caps it.
    let (_, capped) = client.new_session(&world.path("project"), "capped").await;
    set_effort(&mut client, &capped, Some(Effort::Xhigh)).await;
    let (_, summary) = turn(&mut client, &capped).await;
    assert_eq!(report(summary), level(Effort::High));

    // The CLI ignores the value and runs with its default.
    fs::write(world.path("bin/reject-max"), "").unwrap();
    let (_, session) = client.new_session(&world.path("project"), "sonnet").await;
    set_effort(&mut client, &session, Some(Effort::Max)).await;
    let (outcome, summary) = turn(&mut client, &session).await;
    assert_eq!(outcome, TurnOutcome::Completed);
    assert_eq!(
        summary.effort_state.applied,
        ran(Some(Effort::Max), Effort::Medium, 1)
    );

    // The CLI refuses to start: the turn fails and nothing counts as applied.
    fs::write(world.path("bin/no-effort-flag"), "").unwrap();
    set_effort(&mut client, &session, Some(Effort::Low)).await;
    let (outcome, summary) = turn(&mut client, &session).await;
    assert!(matches!(
        &outcome,
        TurnOutcome::Failed { message } if message.contains("unknown option '--effort'")
    ));
    assert!(matches!(
        summary.mode.badge,
        ModeBadge::Failed {
            reason: ModeFailure::HarnessRestartFailed { .. }
        }
    ));
    assert_eq!(
        summary.effort_state.applied,
        ran(Some(Effort::Max), Effort::Medium, 1)
    );
    assert!(summary.effort_state.pending);
    // Going back to the default gets the session going again.
    set_effort(&mut client, &session, None).await;
    let (outcome, summary) = turn(&mut client, &session).await;
    assert_eq!(outcome, TurnOutcome::Completed);
    assert_eq!(summary.effort_state.applied, ran(None, Effort::Medium, 3));

    // A CLI that does not say what it runs with.
    fs::write(world.path("bin/no-settings"), "").unwrap();
    let (_, silent) = client.new_session(&world.path("project"), "sonnet").await;
    let (_, summary) = turn(&mut client, &silent).await;
    assert_eq!(report(summary), EffortReport::Unknown);
    daemon.shutdown().await;
}

#[tokio::test]
async fn the_diff_panel_shows_what_changed_since_the_first_turn() {
    let (world, claude) = fake_world();
    let project = world.path("project");
    let git = std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(&project)
        .status();
    assert!(git.unwrap().success());
    fs::write(project.join("old.txt"), "there before\n").unwrap();
    let daemon = Daemon::start(world.config(&claude, &[])).await.unwrap();
    let mut client = Client::open(&daemon, None).await;
    let (_, session) = client.new_session(&project, "haiku").await;
    let from = client.events.len();
    client.send_message(&session, "hello").await;
    client.turn_end(from).await;
    fs::write(project.join("made.txt"), "a\nb\n").unwrap();

    let get = Request::GetDiff {
        session_id: session.clone(),
    };
    let Reply::Diff { diff } = client.request(get).await.unwrap() else {
        panic!("no diff");
    };
    assert_eq!(diff.state, DiffState::Ready);
    let paths: Vec<_> = diff.files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(paths, ["made.txt"]);
    let one = Request::GetFileDiff {
        session_id: session.clone(),
        path: "made.txt".into(),
    };
    let Reply::FileDiff { diff } = client.request(one).await.unwrap() else {
        panic!("no file diff");
    };
    assert_eq!(diff.hunks[0].lines[1].new_number, Some(2));
    daemon.shutdown().await;
}

#[tokio::test]
async fn one_daemon_per_data_dir_publishes_its_address() {
    let (world, claude) = fake_world();
    let daemon = Daemon::start(world.config(&claude, &[])).await.unwrap();
    let address = world.path("data/address");
    assert_eq!(
        fs::read_to_string(&address).unwrap(),
        daemon.addr.to_string()
    );
    assert!(Daemon::start(world.config(&claude, &[])).await.is_err());
    daemon.shutdown().await;
    assert!(!address.exists());
}

#[tokio::test]
async fn folders_are_suggested_over_the_socket() {
    let (world, claude) = fake_world();
    let app = world.path("home/code/app");
    fs::create_dir_all(app.join(".git")).unwrap();
    let daemon = Daemon::start(world.config(&claude, &[])).await.unwrap();
    let mut client = Client::open(&daemon, None).await;
    let ask = Request::SuggestFolders {
        query: String::new(),
    };
    let Reply::FolderSuggestions { folders } = client.request(ask).await.unwrap() else {
        panic!("no suggestions");
    };
    let found: Vec<_> = folders.iter().map(|f| (f.name.as_str(), f.git)).collect();
    assert_eq!(found, [("app", true)]);
    daemon.shutdown().await;
}

#[tokio::test]
async fn a_session_is_renamed_and_deleted() {
    let (world, claude) = fake_world();
    let daemon = Daemon::start(world.config(&claude, &[])).await.unwrap();
    let mut client = Client::open(&daemon, None).await;
    let (_, session) = client.new_session(&world.path("project"), "haiku").await;

    let rename = |title: &str| Request::RenameSession {
        session_id: session.clone(),
        title: title.into(),
    };
    let blank = client.request(rename("  \n ")).await.unwrap_err();
    assert_eq!(blank.code, ErrorCode::BadRequest);
    let long = format!("  {}\nsecond line", "가".repeat(100));
    client.request(rename(&long)).await.unwrap();
    assert_eq!(client.session(&session).title, "가".repeat(80));

    // The first message does not replace a chosen name. Its turn is left
    // waiting for an approval, and deleted like that.
    client.send_message(&session, "[tool]").await;
    client
        .until(0, |event| match event {
            Event::SessionUpdated { session } if session.status == SessionStatus::AwaitingUser => {
                Some(())
            }
            _ => None,
        })
        .await;
    assert_eq!(client.session(&session).title, "가".repeat(80));
    let delete = Request::DeleteSession {
        session_id: session.clone(),
    };
    client.request(delete.clone()).await.unwrap();
    let removed = Event::SessionRemoved {
        session_id: session.clone(),
    };
    assert!(client.events.contains(&removed));
    let gone = client.request(delete).await.unwrap_err();
    assert_eq!(gone.code, ErrorCode::NotFound);

    daemon.shutdown().await;
    let daemon = Daemon::start(world.config(&claude, &[])).await.unwrap();
    let client = Client::open(&daemon, None).await;
    assert!(client.snapshot().sessions.is_empty());
    daemon.shutdown().await;
}

const SHOT: &str = "00112233445566778899aabbccddeeff";
const PHOTO: &str = "ffeeddccbbaa99887766554433221100";

fn png(name: &str) -> Vec<u8> {
    [b"\x89PNG\r\n\x1a\n".as_slice(), name.as_bytes()].concat()
}

fn jpeg(name: &str) -> Vec<u8> {
    [b"\xff\xd8\xff".as_slice(), name.as_bytes()].concat()
}

/// As the protocol writes bytes, which is how the harness gets them too.
fn base64(data: &[u8]) -> String {
    let text = serde_json::to_value(TerminalBytes(data.to_vec())).unwrap();
    text.as_str().unwrap().to_owned()
}

/// The content of the last user message the fake `claude` got that mentions
/// `marker` anywhere.
fn user_content(world: &World, marker: &str) -> serde_json::Value {
    let log = fs::read_to_string(world.path("bin/stdin.log")).unwrap();
    let mut messages = log
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter(|m| m["type"] == "user" && m.to_string().contains(marker));
    messages.next_back().expect("not sent")["message"]["content"].clone()
}

#[tokio::test]
async fn images_travel_with_a_message() {
    let (world, claude) = fake_world();
    let daemon = Daemon::start(world.config(&claude, &[])).await.unwrap();
    let mut client = Client::open(&daemon, None).await;
    let (_, session) = client.new_session(&world.path("project"), "haiku").await;
    let (_, other) = client.new_session(&world.path("project"), "haiku").await;
    let folder = world.path("data/attachments").join(&session.0);

    // Only well formed uploads are kept.
    let large = [png(""), vec![0; MAX_IMAGE_BYTES]].concat();
    let upper = SHOT.to_uppercase();
    for (id, format, data) in [
        ("../../token", ImageFormat::Png, png("a")),
        (&SHOT[..31], ImageFormat::Png, png("a")),
        (upper.as_str(), ImageFormat::Png, png("a")),
        (SHOT, ImageFormat::Png, jpeg("a")),
        (SHOT, ImageFormat::Jpeg, png("a")),
        (SHOT, ImageFormat::Png, b"GIF89a".to_vec()),
        (SHOT, ImageFormat::Png, large),
    ] {
        let error = client.upload(&session, id, format, &data).await;
        assert_eq!(error.unwrap_err().code, ErrorCode::BadRequest, "{id}");
    }
    assert!(!folder.exists());
    let nowhere = SessionId("0000".into());
    let (shot, photo) = (png("shot"), jpeg("photo"));
    let error = client.upload(&nowhere, SHOT, ImageFormat::Png, &shot).await;
    assert_eq!(error.unwrap_err().code, ErrorCode::NotFound);

    let ok = client.upload(&session, SHOT, ImageFormat::Png, &shot).await;
    assert_eq!(ok.unwrap(), Reply::Ok);
    let ok = client
        .upload(&session, PHOTO, ImageFormat::Jpeg, &photo)
        .await;
    assert_eq!(ok.unwrap(), Reply::Ok);
    let mode = |path: PathBuf| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(folder.clone()), 0o700);
    assert_eq!(mode(folder.join(format!("{SHOT}.png"))), 0o600);
    // Again is fine; the id never comes to name something else.
    let again = client.upload(&session, SHOT, ImageFormat::Png, &shot).await;
    again.unwrap();
    for (format, data) in [
        (ImageFormat::Png, png("new")),
        (ImageFormat::Jpeg, jpeg("new")),
    ] {
        let error = client.upload(&session, SHOT, format, &data).await;
        assert_eq!(error.unwrap_err().code, ErrorCode::BadRequest);
    }

    // Nothing is delivered when an image is missing or there are too many.
    let send = |session: &SessionId, images: Vec<String>| Request::SendMessage {
        session_id: session.clone(),
        text: "look".into(),
        skill: None,
        images,
    };
    let unknown = "0".repeat(32);
    for (to, images, code) in [
        (&session, vec![SHOT.into(), unknown], ErrorCode::NotFound),
        (&session, vec!["../x".into()], ErrorCode::NotFound),
        // Uploaded, but to the other session.
        (&other, vec![SHOT.into()], ErrorCode::NotFound),
        (
            &session,
            vec![SHOT.into(); MAX_IMAGES + 1],
            ErrorCode::BadRequest,
        ),
    ] {
        let error = client.request(send(to, images)).await.unwrap_err();
        assert_eq!(error.code, code);
    }
    assert!(client.timeline(&session).await.is_empty());
    assert_eq!(client.session(&session).title, "새 세션");

    // Words are not needed.
    let from = client.events.len();
    let item = client.send_images(&session, "", &[SHOT, PHOTO]).await;
    client.turn_end(from).await;
    assert_eq!(client.session(&session).title, "이미지");
    let urls = [
        format!("/attachments/{}/{SHOT}.png", session.0),
        format!("/attachments/{}/{PHOTO}.jpg", session.0),
    ];
    let items = client.timeline(&session).await;
    let sent = items.iter().find(|i| i.id == item).unwrap();
    assert!(matches!(&sent.body,
        ItemBody::UserMessage { text, images, .. } if text.is_empty() && *images == urls));
    let block = |media: &str, data: &[u8]| {
        serde_json::json!({"type": "image", "source":
            {"type": "base64", "media_type": media, "data": base64(data)}})
    };
    let shot = block("image/png", &png("shot"));
    let photo = block("image/jpeg", &jpeg("photo"));
    let content = user_content(&world, &base64(&jpeg("photo")));
    assert_eq!(content, serde_json::json!([shot, photo]));

    // The images come before the words.
    let from = client.events.len();
    client.send_images(&session, "what is this", &[SHOT]).await;
    client.turn_end(from).await;
    assert_eq!(
        user_content(&world, "what is this"),
        serde_json::json!([shot, {"type": "text", "text": "what is this"}])
    );
    // A message without them is the plain string it always was.
    let from = client.events.len();
    client.send_message(&session, "no picture").await;
    client.turn_end(from).await;
    assert_eq!(user_content(&world, "no picture"), "no picture");

    // Served like a mockup preview.
    let token = fs::read_to_string(daemon.token_path()).unwrap();
    for (url, media, data) in [
        (&urls[0], "image/png", png("shot")),
        (&urls[1], "image/jpeg", jpeg("photo")),
    ] {
        let (head, body) = get(&daemon, url, Some(&token)).await;
        assert!(head.contains("200"), "{head}");
        assert_eq!(body, data, "{media}");
        for wrong in [None, Some("wrong")] {
            let (head, body) = get(&daemon, url, wrong).await;
            assert!(head.contains("401") && body.is_empty(), "{head}");
        }
    }
    for path in [
        "/attachments/../token".to_owned(),
        format!("/attachments/{}/../../token", session.0),
        format!("/attachments/{}/{SHOT}.jpg", session.0),
        format!("/attachments/{}", session.0),
    ] {
        let (head, _) = get(&daemon, &path, Some(&token)).await;
        assert!(head.contains("404"), "{path}: {head}");
    }

    // They go with the session.
    let delete = Request::DeleteSession {
        session_id: session.clone(),
    };
    client.request(delete).await.unwrap();
    assert!(!folder.exists());
    let (head, _) = get(&daemon, &urls[0], Some(&token)).await;
    assert!(head.contains("404"), "{head}");
    daemon.shutdown().await;
}

#[tokio::test]
async fn a_queued_message_keeps_its_images_across_a_restart() {
    let (world, claude) = fake_world();
    let daemon = Daemon::start(world.config(&claude, &[])).await.unwrap();
    let mut client = Client::open(&daemon, None).await;
    let (_, session) = client.new_session(&world.path("project"), "haiku").await;
    client
        .upload(&session, SHOT, ImageFormat::Png, &png("shot"))
        .await
        .unwrap();
    client.send_message(&session, "[tool]").await;
    let waiting = |item: &TimelineItem| {
        matches!(
            item.body,
            ItemBody::ToolCall {
                status: ToolStatus::AwaitingApproval { .. },
                ..
            }
        )
        .then_some(())
    };
    client.item(0, waiting).await;
    let queued = client.send_images(&session, "later", &[SHOT]).await;
    let url = format!("/attachments/{}/{SHOT}.png", session.0);
    let kept = |items: &[TimelineItem], waiting: bool| {
        items.iter().any(|i| {
            i.id == queued
                && matches!(&i.body, ItemBody::UserMessage { queued, images, .. }
                    if *queued == waiting && images == std::slice::from_ref(&url))
        })
    };
    assert!(kept(&client.timeline(&session).await, true));
    daemon.shutdown().await;

    let daemon = Daemon::start(world.config(&claude, &[])).await.unwrap();
    let mut client = Client::open(&daemon, None).await;
    assert!(kept(&client.timeline(&session).await, true));
    let from = client.events.len();
    let next = client.send_message(&session, "now").await;
    client
        .item(from, |i| (i.id == next).then_some(i.turn).flatten())
        .await;
    assert!(kept(&client.timeline(&session).await, false));
    assert_eq!(
        user_content(&world, "later")[0]["source"]["data"],
        base64(&png("shot"))
    );

    // An image deleted since is refused like one never uploaded.
    client.turn_end(from).await;
    fs::remove_file(
        world
            .path("data/attachments")
            .join(&session.0)
            .join(format!("{SHOT}.png")),
    )
    .unwrap();
    let error = client
        .request(Request::SendMessage {
            session_id: session.clone(),
            text: "gone".into(),
            skill: None,
            images: vec![SHOT.into()],
        })
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::NotFound);
    daemon.shutdown().await;
}
