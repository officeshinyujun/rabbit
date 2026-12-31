//! Fixtures are real `claude` 2.1.345 output with paths, ids and account data replaced.

use rabbit_claude::{Event, TurnEnd, parse_line};
use serde_json::Value;

fn events(fixture: &str) -> Vec<Event> {
    fixture.lines().flat_map(parse_line).collect()
}

fn turns(events: &[Event]) -> Vec<&TurnEnd> {
    events
        .iter()
        .filter_map(|e| match e {
            Event::TurnEnd(turn) => Some(turn),
            _ => None,
        })
        .collect()
}

#[test]
fn text_turn() {
    let events = events(include_str!("fixtures/text_turn.jsonl"));
    assert!(events.iter().any(
        |e| matches!(e, Event::Ready { commands, .. } if commands[0].name == "project-skill")
    ));
    // Account data in the handshake reply must not leak into events.
    assert!(!format!("{events:?}").contains("someone@example.com"));
    let init = events
        .iter()
        .find_map(|e| match e {
            Event::Init(init) => Some(init),
            _ => None,
        })
        .unwrap();
    assert_eq!(init.cwd, "/work/project");
    assert!(init.skills.contains(&"some-plugin:skill".to_owned()));
    assert_eq!(init.plugins, ["some-plugin"]);

    let delta = events.iter().find_map(|e| match e {
        Event::TextDelta {
            message_id, text, ..
        } => Some((message_id.clone(), text.clone())),
        _ => None,
    });
    let full = events.iter().find_map(|e| match e {
        Event::Text {
            message_id, text, ..
        } => Some((message_id.clone(), text.clone())),
        _ => None,
    });
    assert_eq!(delta, full);
    assert_eq!(turns(&events)[0].result.as_deref(), Some("hi"));
    // Nothing is dropped: message_start and friends come through raw.
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Event::Unknown(v) if v["event"]["type"] == "message_start"))
    );
}

#[test]
fn permissions_and_questions() {
    let events = events(include_str!("fixtures/permission.jsonl"));
    let requests: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            Event::PermissionRequest(r) => Some(r),
            _ => None,
        })
        .collect();
    assert_eq!(requests.len(), 3);
    assert_eq!(requests[0].tool_name, "Bash");
    assert!(!requests[0].suggestions.is_empty());
    assert!(requests[0].questions().is_none());
    let questions = requests[2].questions().unwrap();
    assert_eq!(questions[0].question, "Which color?");
    assert_eq!(questions[0].options[1].label, "Blue");
    assert!(events.iter().any(|e| matches!(
        e,
        Event::ToolResult { is_error: true, content, .. } if content == "Denied by spike"
    )));
    assert_eq!(turns(&events).len(), 3);
}

#[test]
fn subagent_parent_ids() {
    let events = events(include_str!("fixtures/subagent.jsonl"));
    let calls: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            Event::ToolStart(call) => Some(call),
            _ => None,
        })
        .collect();
    assert_eq!(calls[0].name, "Agent");
    assert_eq!(calls[0].parent, None);
    assert_eq!(calls[1].name, "Bash");
    assert_eq!(calls[1].parent.as_deref(), Some(calls[0].id.as_str()));
    assert!(events.iter().any(
        |e| matches!(e, Event::Text { parent: Some(p), text, .. } if p == &calls[0].id && text == "done")
    ));
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Event::Unknown(v) if v["subtype"] == "task_started"))
    );
}

#[test]
fn interrupt_during_permission() {
    let events = events(include_str!("fixtures/interrupt.jsonl"));
    let asked = events
        .iter()
        .find_map(|e| match e {
            Event::PermissionRequest(r) => Some(r.request_id.clone()),
            _ => None,
        })
        .unwrap();
    assert!(events.contains(&Event::PermissionCancelled { request_id: asked }));
    assert!(turns(&events)[0].interrupted());
}

#[test]
fn errors() {
    let events = events(include_str!("fixtures/errors.jsonl"));
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Event::Error { kind: Some(k), .. } if k == "model_not_found"))
    );
    let turns = turns(&events);
    assert!(turns[0].is_error && !turns[0].interrupted());
    assert!(turns[1].errors[0].starts_with("No conversation found"));
}

#[test]
fn unexpected_input_is_kept() {
    let future = r#"{"type":"brand_new","x":1}"#;
    assert_eq!(
        parse_line(future),
        [Event::Unknown(
            serde_json::from_str::<Value>(future).unwrap()
        )]
    );
    assert!(
        matches!(&parse_line("not json")[..], [Event::Error { message, .. }] if message == "not json")
    );
    // A known message with one unknown block yields both the known part and the whole line.
    let mixed = r#"{"type":"assistant","message":{"content":[{"type":"text","text":"a"},{"type":"hologram"}]}}"#;
    assert!(matches!(
        &parse_line(mixed)[..],
        [Event::Text { .. }, Event::Unknown(_)]
    ));
}

#[test]
fn fixtures_carry_no_real_ids() {
    for entry in std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures")).unwrap()
    {
        let path = entry.unwrap().path();
        let text = std::fs::read_to_string(&path).unwrap();
        for prefix in ["req_", "msg_", "toolu_"] {
            let real = format!("{prefix}01");
            assert!(!text.contains(&real), "{real} in {}", path.display());
        }
    }
}
