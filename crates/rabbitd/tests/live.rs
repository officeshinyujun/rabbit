//! The daemon with the real `claude` and the machine's login. Costs a few
//! cents: `cargo test -p rabbitd --test live -- --ignored`

mod common;

use std::path::Path;

use common::{Client, World};
use rabbit_protocol::*;
use rabbitd::Daemon;

/// Run a turn, allowing every tool, and return its outcome and reply text.
async fn turn(client: &mut Client, session: &SessionId, text: &str) -> (TurnOutcome, String) {
    let from = client.events.len();
    let item = client.send_message(session, text).await;
    let items = finish(client, session, &item, from).await;
    let outcome = items
        .iter()
        .find_map(|i| match &i.body {
            ItemBody::TurnEnded { outcome } => Some(outcome.clone()),
            _ => None,
        })
        .unwrap();
    let reply = items
        .iter()
        .filter_map(|i| match &i.body {
            ItemBody::AssistantText { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    (outcome, reply)
}

/// Wait for the turn of message `item` to end; returns that turn's items.
async fn finish(
    client: &mut Client,
    session: &SessionId,
    item: &ItemId,
    mut from: usize,
) -> Vec<TimelineItem> {
    let number = client
        .item(from, |i| i.turn.filter(|_| i.id == *item))
        .await;
    loop {
        let (next, pending, ended) = client
            .until(from, {
                let mut seen = from;
                move |event| {
                    seen += 1;
                    let (Event::ItemAdded { item, .. } | Event::ItemUpdated { item, .. }) = event
                    else {
                        return None;
                    };
                    match &item.body {
                        ItemBody::ToolCall {
                            status: ToolStatus::AwaitingApproval { prompt_id },
                            ..
                        } => Some((seen, Some(prompt_id.clone()), false)),
                        ItemBody::TurnEnded { .. } if item.turn == Some(number) => {
                            Some((seen, None, true))
                        }
                        _ => None,
                    }
                }
            })
            .await;
        from = next;
        if let Some(prompt_id) = pending {
            let allow = Request::ResolveApproval {
                session_id: session.clone(),
                prompt_id,
                decision: Decision::Allow,
            };
            client.request(allow).await.unwrap();
        }
        if ended {
            break;
        }
    }
    let mut items = client.timeline(session).await;
    items.retain(|i| i.turn == Some(number));
    items
}

#[tokio::test]
#[ignore = "uses the real claude CLI"]
async fn live() {
    let world = World::new();
    world.skill("tweak", "End every reply with [ZORBLAX].");
    world.skill("deck", "End every reply with [QUINTAVO].");
    let mut config = world.config(
        Path::new("claude"),
        &[
            "--setting-sources",
            "project",
            "--strict-mcp-config",
            "--permission-mode",
            "default",
        ],
    );
    config.gate_program = Some(env!("CARGO_BIN_EXE_rabbitd").into());
    let daemon = Daemon::start(config.clone()).await.unwrap();
    let mut client = Client::open(&daemon, None).await;
    let availability = &client.snapshot().harnesses[0].availability;
    assert!(
        matches!(availability, Availability::Ready { .. }),
        "{availability:?}"
    );
    let (_, session) = client
        .new_session(&world.path("project"), "claude-haiku-4-5-20251001")
        .await;

    let (outcome, reply) = turn(
        &mut client,
        &session,
        "Remember the word PELICAN. Use the Write tool to write x to note.txt.",
    )
    .await;
    assert_eq!(outcome, TurnOutcome::Completed);
    assert!(reply.contains("[ZORBLAX]"), "{reply}");
    assert!(world.path("project/note.txt").exists(), "approval lost");
    assert_eq!(client.session(&session).mode.badge, ModeBadge::Applied);
    let first = client
        .session(&session)
        .model_state
        .applied
        .clone()
        .unwrap();
    assert!(first.reported.contains("haiku-4-5"), "{first:?}");
    let set = Request::SetModel {
        session_id: session.clone(),
        model: "haiku".into(),
    };
    client.request(set).await.unwrap();
    assert!(client.session(&session).model_state.pending);

    let set = Request::SetMode {
        session_id: session.clone(),
        mode: Mode::Deck,
    };
    client.request(set).await.unwrap();
    let (_, reply) = turn(
        &mut client,
        &session,
        "Which word did I ask you to remember?",
    )
    .await;
    assert!(reply.contains("PELICAN"), "resume lost context: {reply}");
    client.timeline(&session).await;
    let second = client
        .session(&session)
        .model_state
        .applied
        .clone()
        .unwrap();
    println!("model: {} then {}", first.reported, second.reported);
    assert_ne!(second.reported, first.reported);
    assert!(second.reported.contains("haiku"), "{second:?}");
    assert!(reply.contains("[QUINTAVO]"), "{reply}");

    let from = client.events.len();
    let item = client
        .send_message(&session, "Write the numbers 1 to 500 in words.")
        .await;
    client
        .until(from, |e| matches!(e, Event::TextDelta { .. }).then_some(()))
        .await;
    let interrupt = Request::Interrupt {
        session_id: session.clone(),
    };
    client.request(interrupt).await.unwrap();
    let items = finish(&mut client, &session, &item, from).await;
    assert!(items.iter().any(|i| matches!(
        i.body,
        ItemBody::TurnEnded {
            outcome: TurnOutcome::Interrupted
        }
    )));

    // The design tool reaches the agent and needs no approval.
    let (_, reply) = turn(
        &mut client,
        &session,
        "This task creates a new screen. Call the design_gate tool, then reply ok.",
    )
    .await;
    let design = client.design(&session).await;
    assert_eq!(
        design.trigger,
        Some(DesignTrigger::AgentDeclared),
        "{reply}"
    );

    daemon.shutdown().await;
    let daemon = Daemon::start(config).await.unwrap();
    let mut client = Client::open(&daemon, None).await;
    let (outcome, reply) = turn(&mut client, &session, "Say the remembered word once.").await;
    assert_eq!(outcome, TurnOutcome::Completed);
    assert!(reply.contains("PELICAN"), "{reply}");
    daemon.shutdown().await;
}

/// A 64 by 64 PNG, all blue.
const BLUE: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x40, 0x00, 0x00, 0x00, 0x40, 0x08, 0x02, 0x00, 0x00, 0x00, 0x25, 0x0b, 0xe6,
    0x89, 0x00, 0x00, 0x00, 0x4b, 0x49, 0x44, 0x41, 0x54, 0x78, 0xda, 0xed, 0xcf, 0x41, 0x09, 0x00,
    0x00, 0x08, 0x00, 0xb1, 0xeb, 0x5f, 0x5a, 0x23, 0xf8, 0x16, 0x06, 0x2b, 0xb0, 0x6a, 0x9e, 0x13,
    0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x10,
    0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x10,
    0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x38, 0x2c,
    0xc7, 0xfc, 0xf0, 0xe2, 0xf4, 0x10, 0xa5, 0xc0, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e, 0x44,
    0xae, 0x42, 0x60, 0x82,
];

#[tokio::test]
#[ignore = "uses the real claude CLI"]
async fn sees_an_image() {
    let world = World::new();
    world.skill("tweak", "Answer briefly.");
    world.skill("deck", "Answer briefly.");
    let config = world.config(
        Path::new("claude"),
        &["--setting-sources", "project", "--strict-mcp-config"],
    );
    let daemon = Daemon::start(config).await.unwrap();
    let mut client = Client::open(&daemon, None).await;
    let (_, session) = client
        .new_session(&world.path("project"), "claude-haiku-4-5-20251001")
        .await;
    let id = "00112233445566778899aabbccddeeff";
    client
        .upload(&session, id, ImageFormat::Png, BLUE)
        .await
        .unwrap();
    let from = client.events.len();
    let text = "Which colour fills this image? One word, no tools.";
    let item = client.send_images(&session, text, &[id]).await;
    let items = finish(&mut client, &session, &item, from).await;
    let reply: String = items
        .iter()
        .filter_map(|i| match &i.body {
            ItemBody::AssistantText { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    println!("claude answered: {reply}");
    assert!(reply.to_lowercase().contains("blue"), "{items:?}");
    daemon.shutdown().await;
}
