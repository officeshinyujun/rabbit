//! OpenCode sessions through a real WebSocket, with the adapter's scripted
//! stand-in for `opencode`.

mod common;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

use common::{Client, World};
use rabbit_protocol::*;
use rabbitd::{Config, Daemon};

struct Fake {
    world: World,
    program: PathBuf,
}

impl Fake {
    fn new() -> Self {
        let world = World::new();
        world.skill("tweak", "TWEAK-BODY-MARKER");
        world.skill("deck", "DECK-BODY-MARKER");
        world.skill("alpha", "ALPHA-BODY-MARKER");
        world.skill("review", "REVIEW-BODY-MARKER");
        fs::create_dir_all(world.path("bin")).unwrap();
        let program = world.path("bin/opencode");
        let script = include_str!("../../rabbit-opencode/tests/fake-opencode.sh");
        fs::write(&program, script).unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
        fs::write(world.path("bin/ollama"), "").unwrap();
        Self { world, program }
    }

    fn config(&self) -> Config {
        Config {
            opencode: self.program.clone(),
            ..self.world.config(&self.world.path("no-claude"), &[])
        }
    }

    fn log(&self, name: &str) -> String {
        fs::read_to_string(self.world.path("bin").join(name)).unwrap_or_default()
    }

    /// Session processes and probes started so far.
    fn processes(&self) -> usize {
        self.log("args.log").lines().count()
    }

    fn flag(&self, name: &str, on: bool) {
        let path = self.world.path("bin").join(name);
        if on {
            fs::write(path, "").unwrap();
        } else {
            fs::remove_file(path).unwrap();
        }
    }
}

/// What the daemon says about OpenCode once it has checked.
async fn opencode(client: &mut Client, from: usize) -> HarnessInfo {
    let known = client.snapshot().harnesses.iter();
    if from == 0
        && let Some(info) = known.into_iter().find(|h| h.kind == HarnessKind::OpenCode)
    {
        return info.clone();
    }
    client
        .until(from, |event| match event {
            Event::HarnessUpdated { harness } if harness.kind == HarnessKind::OpenCode => {
                Some(harness.clone())
            }
            _ => None,
        })
        .await
}

async fn create(client: &mut Client, fake: &Fake, model: &str) -> Result<SessionId, ProtocolError> {
    let path = fake.world.path("project").display().to_string();
    let add = Request::AddProject {
        path,
        trusted: true,
    };
    let Reply::ProjectAdded { project_id } = client.request(add).await.unwrap() else {
        panic!("no project");
    };
    let create = Request::CreateSession {
        project_id,
        harness: HarnessKind::OpenCode,
        model: model.into(),
    };
    match client.request(create).await? {
        Reply::SessionCreated { session_id } => Ok(session_id),
        other => panic!("{other:?}"),
    }
}

/// A started daemon, a client and a session on `model`.
async fn start(fake: &Fake, model: &str) -> (Daemon, Client, SessionId) {
    let daemon = Daemon::start(fake.config()).await.unwrap();
    let mut client = Client::open(&daemon, None).await;
    opencode(&mut client, 0).await;
    let session = create(&mut client, fake, model).await.unwrap();
    (daemon, client, session)
}

/// The next approval asked for: the prompt and the tool card.
async fn approval(client: &mut Client, from: usize) -> (PromptId, TimelineItem) {
    client
        .item(from, |item| match &item.body {
            ItemBody::ToolCall {
                status: ToolStatus::AwaitingApproval { prompt_id },
                ..
            } => Some((prompt_id.clone(), item.clone())),
            _ => None,
        })
        .await
}

async fn resolve(client: &mut Client, session: &SessionId, prompt: PromptId, decision: Decision) {
    let request = Request::ResolveApproval {
        session_id: session.clone(),
        prompt_id: prompt,
        decision,
    };
    client.request(request).await.unwrap();
}

async fn status(client: &mut Client, from: usize, session: &SessionId, wanted: SessionStatus) {
    client
        .until(from, |event| match event {
            Event::SessionUpdated { session: s } if s.id == *session => {
                (s.status == wanted).then_some(())
            }
            _ => None,
        })
        .await;
}

/// The tool cards: name, summary, status and output.
fn tools(items: &[TimelineItem]) -> Vec<(&str, &str, &ToolStatus, Option<&str>)> {
    items
        .iter()
        .filter_map(|item| match &item.body {
            ItemBody::ToolCall {
                name,
                summary,
                status,
                output,
                ..
            } => Some((name.as_str(), summary.as_str(), status, output.as_deref())),
            _ => None,
        })
        .collect()
}

async fn say(client: &mut Client, session: &SessionId, text: &str) -> TurnOutcome {
    let from = client.events.len();
    client.send_message(session, text).await;
    client.turn_end(from).await
}

#[tokio::test]
async fn a_missing_or_logged_out_opencode_says_so() {
    let fake = Fake::new();
    let mut config = fake.config();
    config.opencode = fake.world.path("nowhere");
    let daemon = Daemon::start(config).await.unwrap();
    let mut client = Client::open(&daemon, None).await;
    let info = opencode(&mut client, 0).await;
    assert_eq!(info.availability, Availability::NotInstalled);
    let error = create(&mut client, &fake, "a/plain").await.unwrap_err();
    assert_eq!(error.code, ErrorCode::HarnessNotReady);
    assert_eq!(error.message, "opencode가 설치되어 있지 않습니다");
    daemon.shutdown().await;

    fake.flag("logged-out", true);
    let daemon = Daemon::start(fake.config()).await.unwrap();
    let mut client = Client::open(&daemon, None).await;
    let info = opencode(&mut client, 0).await;
    assert!(matches!(
        info.availability,
        Availability::LoginRequired { .. }
    ));
    let error = create(&mut client, &fake, "a/plain").await.unwrap_err();
    assert_eq!(
        error.message,
        "터미널에서 `opencode auth login`에 로그인하세요"
    );

    fake.flag("logged-out", false);
    let from = client.events.len();
    client.request(Request::RefreshHarnesses).await.unwrap();
    let info = opencode(&mut client, from.max(1)).await;
    assert!(matches!(info.availability, Availability::Ready { .. }));
    daemon.shutdown().await;
}

#[tokio::test]
async fn models_turns_approvals_and_settings() {
    let fake = Fake::new();
    let daemon = Daemon::start(fake.config()).await.unwrap();
    let mut client = Client::open(&daemon, None).await;
    let info = opencode(&mut client, 0).await;
    assert_eq!(
        info.availability,
        Availability::Ready {
            version: "9.9.9".into()
        }
    );
    assert!(!info.capabilities.design_gate && !info.capabilities.agent_questions);
    assert_eq!(info.capabilities.mode_delivery, ModeDelivery::Accumulate);
    let listed: Vec<_> = info
        .models
        .iter()
        .map(|m| {
            let efforts = m.effort_levels.clone().unwrap();
            (
                m.id.as_str(),
                m.display_name.as_str(),
                m.provider.as_str(),
                efforts,
            )
        })
        .collect();
    assert_eq!(
        listed,
        [
            ("a/plain", "A / Plain", "A", vec![]),
            ("a/think", "A / Think", "A", vec![Effort::Low, Effort::High]),
            // `none` is not one of the levels.
            (
                "ollama-cloud/qwen",
                "Qwen",
                "Ollama Cloud",
                vec![Effort::Low, Effort::Max]
            ),
        ]
    );
    // The check is a session of its own that never gets a message.
    assert!(!fake.log("stdin.log").contains("session/prompt"));

    let error = create(&mut client, &fake, "no/such").await.unwrap_err();
    assert_eq!(error.code, ErrorCode::BadRequest);
    let session = create(&mut client, &fake, "a/think").await.unwrap();

    // Skills are those OpenCode knows as commands.
    let list = Request::ListSkills {
        session_id: session.clone(),
    };
    let Reply::Skills { skills } = client.request(list).await.unwrap() else {
        panic!("no skills");
    };
    let ids: Vec<_> = skills.iter().map(|s| s.id.as_str()).collect();
    assert_eq!(ids, ["review"]);

    let design = Request::StartDesign {
        session_id: session.clone(),
    };
    let error = client.request(design).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::BadRequest);

    // Stream, approve, finish.
    let from = client.events.len();
    client.send_message(&session, "[tool]").await;
    let (prompt, card) = approval(&mut client, from).await;
    status(&mut client, from, &session, SessionStatus::AwaitingUser).await;
    assert!(
        matches!(&card.body, ItemBody::ToolCall { name, summary, .. }
        if name == "shell" && summary == "ls")
    );
    resolve(&mut client, &session, prompt, Decision::Allow).await;
    assert_eq!(client.turn_end(from).await, TurnOutcome::Completed);
    let items = client.timeline(&session).await;
    assert!(items.iter().any(|i| matches!(&i.body,
        ItemBody::AssistantText { text, streaming: false } if text == "echo")));
    assert_eq!(
        tools(&items),
        [("shell", "ls", &ToolStatus::Succeeded, Some("a.txt"))]
    );
    let summary = client.session(&session);
    assert_eq!(summary.mode.badge, ModeBadge::AppliedAccumulated);
    let applied = summary.mode.applied.as_ref().unwrap();
    assert_eq!(applied.delivery, ModeDelivery::Accumulate);
    assert_eq!(
        summary.model_state.applied.as_ref().unwrap().reported,
        "a/think"
    );
    assert!(!summary.model_state.pending && !summary.effort_state.pending);
    let file = fake.log("instructions.path");
    assert!(
        file.ends_with(&format!("data/opencode/{}.md", session.0)),
        "{file}"
    );
    assert!(fake.log("instructions.log").contains("TWEAK-BODY-MARKER"));

    // Deny, on the same process.
    let before = fake.processes();
    let from = client.events.len();
    client.send_message(&session, "[tool]").await;
    let (prompt, _) = approval(&mut client, from).await;
    let deny = Decision::Deny { message: None };
    resolve(&mut client, &session, prompt, deny).await;
    assert_eq!(client.turn_end(from).await, TurnOutcome::Completed);
    let items = client.timeline(&session).await;
    // The same tool id again: a card of its own.
    assert_eq!(tools(&items).len(), 2);
    assert_eq!(tools(&items)[1].2, &ToolStatus::Denied);
    assert_eq!(fake.processes(), before);

    // An effort starts a new process that resumes the session.
    let set = Request::SetEffort {
        session_id: session.clone(),
        effort: Some(Effort::High),
    };
    client.request(set).await.unwrap();
    assert!(client.session(&session).effort_state.pending);
    assert_eq!(
        say(&mut client, &session, "hi").await,
        TurnOutcome::Completed
    );
    assert_eq!(fake.processes(), before + 1);
    let stdin = fake.log("stdin.log");
    assert!(stdin.contains("\"session/resume\""));
    assert!(stdin.contains("\"value\":\"high\""));
    let applied = client
        .session(&session)
        .effort_state
        .applied
        .clone()
        .unwrap();
    assert_eq!(
        applied.report,
        EffortReport::Level {
            effort: Effort::High
        }
    );

    // A model that lacks the level drops it.
    let set = Request::SetModel {
        session_id: session.clone(),
        model: "ollama-cloud/qwen".into(),
    };
    client.request(set).await.unwrap();
    assert_eq!(client.session(&session).effort, None);
    assert_eq!(
        say(&mut client, &session, "hi").await,
        TurnOutcome::Completed
    );
    let applied = client
        .session(&session)
        .model_state
        .applied
        .clone()
        .unwrap();
    assert_eq!(applied.model, "ollama-cloud/qwen");

    // A mode switch rewrites the same file and says so in the message.
    let set = Request::SetMode {
        session_id: session.clone(),
        mode: Mode::Deck,
    };
    client.request(set).await.unwrap();
    assert_eq!(
        say(&mut client, &session, "hi").await,
        TurnOutcome::Completed
    );
    assert_eq!(fake.log("instructions.path"), file);
    assert!(fake.log("instructions.log").contains("DECK-BODY-MARKER"));
    assert!(fake.log("stdin.log").contains("모드가 deck으로 바뀌었다"));
    assert_eq!(
        client.session(&session).mode.badge,
        ModeBadge::AppliedAccumulated
    );

    // Two calls with one id in one turn.
    let from = client.events.len();
    assert_eq!(
        say(&mut client, &session, "[reuse]").await,
        TurnOutcome::Completed
    );
    let added: Vec<_> = client.events[from..]
        .iter()
        .filter_map(|e| match e {
            Event::ItemAdded { item, .. } => Some(item.clone()),
            _ => None,
        })
        .collect();
    let added: Vec<_> = tools(&added).iter().map(|t| (t.0, t.1)).collect();
    assert_eq!(added, [("shell", "ls"), ("edit", "src/a.rs")]);

    // A changed configuration may hold a new `deny`.
    let before = fake.processes();
    fs::write(fake.world.path("project/opencode.json"), "{}").unwrap();
    assert_eq!(
        say(&mut client, &session, "hi").await,
        TurnOutcome::Completed
    );
    assert_eq!(fake.processes(), before + 1);
    daemon.shutdown().await;
}

#[tokio::test]
async fn interrupting_keeps_a_slow_process() {
    let fake = Fake::new();
    let (daemon, mut client, session) = start(&fake, "a/plain").await;
    for text in ["[slow]", "[slow-cancel]"] {
        let from = client.events.len();
        client.send_message(&session, text).await;
        client
            .item(from, |item| {
                matches!(item.body, ItemBody::AssistantText { .. }).then_some(())
            })
            .await;
        let stop = Request::Interrupt {
            session_id: session.clone(),
        };
        client.request(stop).await.unwrap();
        assert_eq!(client.turn_end(from).await, TurnOutcome::Interrupted);
    }
    // The check and one session process: nothing was killed and restarted.
    assert_eq!(
        say(&mut client, &session, "hi").await,
        TurnOutcome::Completed
    );
    assert_eq!(fake.processes(), 2);
    daemon.shutdown().await;
}

#[tokio::test]
async fn a_background_subagent_asks_after_the_turn() {
    let fake = Fake::new();
    let (daemon, mut client, session) = start(&fake, "a/plain").await;
    let from = client.events.len();
    client.send_message(&session, "[subagent]").await;
    assert_eq!(client.turn_end(from).await, TurnOutcome::Completed);
    let (prompt, card) = approval(&mut client, from).await;
    status(&mut client, from, &session, SessionStatus::AwaitingUser).await;
    let items = client.timeline(&session).await;
    let subagent = items
        .iter()
        .find(|i| matches!(&i.body, ItemBody::ToolCall { name, .. } if name == "subagent"))
        .unwrap();
    assert_eq!(card.parent, Some(subagent.id.clone()));
    assert_eq!(card.turn, Some(1));

    let from = client.events.len();
    resolve(&mut client, &session, prompt, Decision::Allow).await;
    // Text that follows belongs to the last turn and starts none.
    client
        .item(from, |item| match &item.body {
            ItemBody::AssistantText { text, streaming } if text == "the subagent is done" => {
                assert!(!streaming);
                assert_eq!(item.turn, Some(1));
                Some(())
            }
            _ => None,
        })
        .await;
    let items = client.timeline(&session).await;
    assert_eq!(client.session(&session).status, SessionStatus::Idle);
    assert_eq!(
        tools(&items)[1],
        (
            "shell",
            "echo child",
            &ToolStatus::Succeeded,
            Some("허용함 · 실행 결과는 알 수 없음")
        )
    );
    let ends = items
        .iter()
        .filter(|i| matches!(i.body, ItemBody::TurnEnded { .. }));
    assert_eq!(ends.count(), 1);

    // Stopping while only the subagent waits refuses its request.
    let from = client.events.len();
    client.send_message(&session, "[subagent]").await;
    approval(&mut client, from).await;
    status(&mut client, from, &session, SessionStatus::AwaitingUser).await;
    let stop = Request::Interrupt {
        session_id: session.clone(),
    };
    client.request(stop).await.unwrap();
    assert_eq!(client.session(&session).status, SessionStatus::Idle);
    let items = client.timeline(&session).await;
    assert_eq!(tools(&items).last().unwrap().2, &ToolStatus::Denied);
    assert!(fake.log("stdin.log").contains("\"optionId\":\"reject\""));
    daemon.shutdown().await;
}

#[tokio::test]
async fn a_session_resumes_after_a_restart() {
    let fake = Fake::new();
    let (daemon, mut client, session) = start(&fake, "a/plain").await;
    assert_eq!(
        say(&mut client, &session, "hi").await,
        TurnOutcome::Completed
    );
    let file = fake.log("instructions.path");
    daemon.shutdown().await;
    assert!(!fake.log("stdin.log").contains("\"session/resume\""));

    let daemon = Daemon::start(fake.config()).await.unwrap();
    let mut client = Client::open(&daemon, None).await;
    // Sent before the check may have finished: it waits, then runs.
    assert_eq!(
        say(&mut client, &session, "again").await,
        TurnOutcome::Completed
    );
    let stdin = fake.log("stdin.log");
    let resumed = stdin
        .lines()
        .find(|l| l.contains("\"session/resume\""))
        .unwrap();
    assert!(resumed.contains("\"sessionId\":\"ses_1\""), "{resumed}");
    assert_eq!(fake.log("instructions.path"), file);
    daemon.shutdown().await;
}

#[tokio::test]
async fn images_reach_opencode_where_it_takes_them() {
    const SHOT: &str = "00112233445566778899aabbccddeeff";
    let fake = Fake::new();
    let (daemon, mut client, session) = start(&fake, "a/plain").await;
    client
        .upload(&session, SHOT, ImageFormat::Png, b"\x89PNG\r\n\x1a\n")
        .await
        .unwrap();
    let from = client.events.len();
    client.send_images(&session, "look", &[SHOT]).await;
    assert_eq!(client.turn_end(from).await, TurnOutcome::Completed);
    let stdin = fake.log("stdin.log");
    let prompt = stdin
        .lines()
        .find(|l| l.contains("\"session/prompt\""))
        .unwrap();
    let prompt: serde_json::Value = serde_json::from_str(prompt).unwrap();
    let parts = prompt["params"]["prompt"].as_array().unwrap();
    let image = serde_json::json!(
        {"type": "image", "mimeType": "image/png", "data": "iVBORw0KGgo="}
    );
    assert!(parts.contains(&image), "{parts:?}");
    daemon.shutdown().await;

    // One that takes none fails the turn and goes on working.
    fake.flag("no-images", true);
    let daemon = Daemon::start(fake.config()).await.unwrap();
    let mut client = Client::open(&daemon, None).await;
    let from = client.events.len();
    client.send_images(&session, "look again", &[SHOT]).await;
    let outcome = client.turn_end(from).await;
    assert!(
        matches!(&outcome, TurnOutcome::Failed { message } if message.contains("이미지")),
        "{outcome:?}"
    );
    assert_eq!(
        say(&mut client, &session, "hi").await,
        TurnOutcome::Completed
    );
    daemon.shutdown().await;
}
