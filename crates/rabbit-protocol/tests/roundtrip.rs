use rabbit_protocol::*;
use serde::{Serialize, de::DeserializeOwned};
use serde_json::json;
use std::fmt::Debug;

fn roundtrip<T: Serialize + DeserializeOwned + PartialEq + Debug>(value: &T) {
    let text = serde_json::to_string(value).expect("serialize");
    let back: T = serde_json::from_str(&text).unwrap_or_else(|e| panic!("{e}: {text}"));
    assert_eq!(&back, value, "{text}");
}

fn mode_application(mode: Mode, turn: TurnNumber) -> ModeApplication {
    ModeApplication {
        mode,
        turn,
        delivery: ModeDelivery::Replace,
        source_path: "/Users/me/.claude/skills/tweak/SKILL.md".into(),
        content_hash: "sha256:abc".into(),
        source_modified_at: Some(1_767_000_000_000),
        missing_features: vec![],
    }
}

fn session() -> SessionSummary {
    SessionSummary {
        id: "s1".into(),
        project_id: "p1".into(),
        title: "라벨 수정".into(),
        harness: HarnessKind::ClaudeCode,
        model: "opus".into(),
        model_state: ModelState {
            applied: Some(ModelApplication {
                model: "sonnet".into(),
                reported: "claude-sonnet-x".into(),
                turn: 1,
            }),
            pending: true,
        },
        effort: Some(Effort::Xhigh),
        effort_state: EffortState {
            applied: Some(EffortApplication {
                selected: Some(Effort::Xhigh),
                report: EffortReport::Level { effort: Effort::High },
                turn: 1,
            }),
            pending: false,
        },
        status: SessionStatus::AwaitingUser,
        mode: ModeState {
            selected: Mode::Deck,
            applied: Some(mode_application(Mode::Tweak, 1)),
            badge: ModeBadge::Pending,
        },
        design: DesignStage::default(),
        created_at: 1,
        updated_at: 2,
    }
}

fn harness(availability: Availability) -> HarnessInfo {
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
        models: vec![ModelInfo {
            id: "opus".into(),
            display_name: "Opus".into(),
            provider: "Anthropic".into(),
            experimental: false,
            description: Some("Fast".into()),
            effort_levels: Some(vec![Effort::Low, Effort::Max]),
        }],
    }
}

fn project() -> Project {
    Project {
        id: "p1".into(),
        path: "/Users/me/api".into(),
        name: "api".into(),
        trusted: true,
    }
}

fn item(body: ItemBody) -> TimelineItem {
    TimelineItem {
        id: "i1".into(),
        turn: Some(3),
        parent: Some("i0".into()),
        created_at: 10,
        body,
    }
}

fn all_item_bodies() -> Vec<ItemBody> {
    let tool = |status| ItemBody::ToolCall {
        name: "Bash".into(),
        summary: "npm run e2e".into(),
        input: json!({"command": "npm run e2e", "timeout": 120}),
        status,
        output: Some("ok".into()),
        ended_at: Some(1_700_000_000_000),
    };
    vec![
        ItemBody::UserMessage {
            text: "로그인 버튼 라벨을 \"시작\"으로".into(),
            skill: Some(SkillChip {
                id: "faster".into(),
                name: "faster".into(),
                support: SkillSupport::Native,
            }),
            queued: true,
            images: Vec::new(),
        },
        ItemBody::UserMessage { text: "hi".into(), skill: None, queued: false, images: vec!["/attachments/s1/a.png".into()] },
        ItemBody::AssistantText { text: "바꿨다".into(), streaming: true },
        tool(ToolStatus::AwaitingApproval { prompt_id: "pr1".into() }),
        tool(ToolStatus::Running),
        tool(ToolStatus::Succeeded),
        tool(ToolStatus::Failed),
        tool(ToolStatus::Denied),
        tool(ToolStatus::Cancelled),
        ItemBody::Question {
            prompt_id: "pr2".into(),
            questions: vec![Question {
                header: "Scope".into(),
                question: "Which files?".into(),
                options: vec![QuestionOption { label: "All".into(), description: "every file".into() }],
                multi_select: true,
            }],
            answers: Some(vec![Answer { selected: vec!["All".into()], text: Some("and tests".into()) }]),
        },
        ItemBody::ModeApplied(mode_application(Mode::Deck, 5)),
        ItemBody::TurnEnded { outcome: TurnOutcome::Completed },
        ItemBody::TurnEnded { outcome: TurnOutcome::Interrupted },
        ItemBody::TurnEnded { outcome: TurnOutcome::Failed { message: "x".into() } },
    ]
}

#[test]
fn client_messages_roundtrip() {
    let requests = vec![
        Request::RefreshHarnesses,
        Request::RenameSession { session_id: "s1".into(), title: "새 이름".into() },
        Request::DeleteSession { session_id: "s1".into() },
        Request::GetRemoteAccess { refresh: true },
        Request::SetRemoteAccess { enabled: true },
        Request::CreatePairing,
        Request::CancelPairing,
        Request::RevokeDevice { device_id: "d1".into() },
        Request::AddProject { path: "/Users/me/api".into(), trusted: true },
        Request::CreateSession { project_id: "p1".into(), harness: HarnessKind::OpenCode, model: "m".into() },
        Request::GetTimeline { session_id: "s1".into(), before: Some("i9".into()), limit: Some(200) },
        Request::GetTimeline { session_id: "s1".into(), before: None, limit: None },
        Request::ListSkills { session_id: "s1".into() },
        Request::SendMessage { session_id: "s1".into(), text: "합죽선".into(), skill: Some("des".into()), images: vec!["0a".repeat(16)] },
        Request::UploadImage { session_id: "s1".into(), image_id: "0a".repeat(16), format: ImageFormat::Jpeg, data: TerminalBytes(vec![0xff, 0xd8]) },
        Request::SetMode { session_id: "s1".into(), mode: Mode::Deck },
        Request::ResolveApproval { session_id: "s1".into(), prompt_id: "pr1".into(), decision: Decision::Allow },
        Request::ResolveApproval {
            session_id: "s1".into(),
            prompt_id: "pr1".into(),
            decision: Decision::Deny { message: Some("no".into()) },
        },
        Request::AnswerQuestion {
            session_id: "s1".into(),
            prompt_id: "pr2".into(),
            answers: vec![Answer { selected: vec![], text: None }],
        },
        Request::Interrupt { session_id: "s1".into() },
        Request::SuggestFolders { query: "~/pro".into() },
        Request::StartDesign { session_id: "s1".into() },
        Request::SetModel { session_id: "s1".into(), model: "haiku".into() },
        Request::SetEffort { session_id: "s1".into(), effort: Some(Effort::Max) },
        Request::SetEffort { session_id: "s1".into(), effort: None },
        Request::GetDiff { session_id: "s1".into() },
        Request::GetFileDiff { session_id: "s1".into(), path: "src/a.rs".into() },
        Request::DecideDesign { session_id: "s1".into(), decision: DesignDecision::Approve { mockup: "/mockups/s1/v2.png".into(), chosen: Some("/mockups/s1/v1.png".into()) }, images: Vec::new() },
        Request::DecideDesign {
            session_id: "s1".into(),
            decision: DesignDecision::RequestChanges { feedback: "더 촘촘하게".into() },
            images: Vec::new(),
        },
    ];
    let skips = [
        SkipReason::OwnerAsked,
        SkipReason::NoVisibleChange,
        SkipReason::SpecifiedValue,
        SkipReason::MatchesExistingDesign,
        SkipReason::Urgent,
    ];
    let requests: Vec<Request> = requests
        .into_iter()
        .chain(skips.into_iter().map(|reason| Request::DecideDesign {
            session_id: "s1".into(),
            decision: DesignDecision::Skip { reason },
            images: Vec::new(),
        }))
        .collect();
    for (i, request) in requests.into_iter().enumerate() {
        roundtrip(&ClientMessage::Request { id: i as u64, request });
    }
    roundtrip(&ClientMessage::Hello(Hello { protocol_version: PROTOCOL_VERSION, resume: None }));
    roundtrip(&ClientMessage::Hello(Hello {
        protocol_version: PROTOCOL_VERSION,
        resume: Some(ResumeFrom { epoch: "e1".into(), seq: u64::MAX }),
    }));
}

#[test]
fn server_messages_roundtrip() {
    let environment = EnvironmentInfo { id: "env".into(), name: "이 Mac".into() };
    let mut messages = vec![
        ServerMessage::Welcome(Welcome {
            protocol_version: PROTOCOL_VERSION,
            environment: environment.clone(),
            epoch: "e1".into(),
            start: Start::Replay,
        }),
        ServerMessage::Welcome(Welcome {
            protocol_version: PROTOCOL_VERSION,
            environment,
            epoch: "e2".into(),
            start: Start::Snapshot {
                seq: 42,
                snapshot: Snapshot {
                    harnesses: vec![
                        harness(Availability::NotInstalled),
                        harness(Availability::LoginRequired { version: "2.1".into() }),
                        harness(Availability::Ready { version: "2.1".into() }),
                        harness(Availability::Error { message: "boom".into() }),
                    ],
                    projects: vec![project()],
                    sessions: vec![session()],
                },
            },
        }),
        ServerMessage::Failure {
            id: None,
            error: ProtocolError { code: ErrorCode::IncompatibleVersion, message: "v2".into() },
        },
    ];

    let codes = [
        ErrorCode::IncompatibleVersion,
        ErrorCode::BadRequest,
        ErrorCode::NotFound,
        ErrorCode::ProjectNotTrusted,
        ErrorCode::HarnessNotReady,
        ErrorCode::ModeFailed,
        ErrorCode::SkillNotFound,
        ErrorCode::AlreadyResolved,
        ErrorCode::NotRunning,
        ErrorCode::Internal,
    ];
    messages.extend(codes.into_iter().map(|code| ServerMessage::Failure {
        id: Some(7),
        error: ProtocolError { code, message: String::new() },
    }));

    let replies = vec![
        Reply::Ok,
        Reply::ProjectAdded { project_id: "p1".into() },
        Reply::FolderSuggestions {
            folders: vec![FolderSuggestion { path: "/x/app".into(), name: "app".into(), git: true }],
        },
        Reply::SessionCreated { session_id: "s1".into() },
        Reply::MessageAccepted { item_id: "i1".into() },
        Reply::Timeline {
            items: all_item_bodies().into_iter().map(item).collect(),
            has_more: true,
            as_of_seq: 42,
        },
        Reply::Skills {
            skills: [SkillSource::User, SkillSource::Project, SkillSource::Plugin { plugin: "ui-ux-pro-max".into() }]
                .into_iter()
                .map(|source| Skill {
                    id: "des".into(),
                    name: "des".into(),
                    description: "design brief".into(),
                    source,
                    manual_only: true,
                    support: SkillSupport::Partial,
                })
                .collect(),
        },
    ];
    messages.extend(replies.into_iter().map(|reply| ServerMessage::Reply { id: 7, reply }));

    let badges = [
        ModeBadge::Pending,
        ModeBadge::Applied,
        ModeBadge::AppliedAccumulated,
        ModeBadge::Partial,
        ModeBadge::Failed { reason: ModeFailure::SourceMissing { path: "/x/SKILL.md".into() } },
        ModeBadge::Failed { reason: ModeFailure::HarnessRestartFailed { message: "exit 1".into() } },
    ];
    let statuses = [
        SessionStatus::Idle,
        SessionStatus::Running,
        SessionStatus::AwaitingUser,
        SessionStatus::Error { message: "login".into() },
    ];
    let mut events = vec![
        Event::HarnessUpdated { harness: harness(Availability::Ready { version: "1".into() }) },
        Event::ProjectUpdated { project: project() },
        Event::TextDelta { session_id: "s1".into(), item_id: "i1".into(), text: "한".into() },
    ];
    for (badge, status) in badges.into_iter().zip(statuses.into_iter().cycle()) {
        let mut s = session();
        s.mode.badge = badge;
        s.mode.applied = None;
        s.status = status;
        events.push(Event::SessionUpdated { session: Box::new(s) });
    }
    let phases = [DesignPhase::None, DesignPhase::Mockup, DesignPhase::AwaitingApproval, DesignPhase::Implementing];
    let triggers = [DesignTrigger::AgentDeclared, DesignTrigger::PatternGuard, DesignTrigger::Owner];
    for (phase, trigger) in phases.into_iter().zip(triggers.into_iter().cycle()) {
        let mut s = session();
        s.design = DesignStage {
            phase,
            trigger: Some(trigger),
            mockups: vec![
                Mockup {
                    version: 1,
                    preview_url: "/mockups/s1/v1.png".into(),
                    file_name: "home-a.png".into(),
                    caption: Some("list first".into()),
                    notes: vec!["moved".into()],
                    size: Some(ImageSize { width: 1440, height: 900 }),
                    figma_url: Some("https://www.figma.com/design/abc/x?node-id=1-2".into()),
                    feedback: Some("버튼 크게".into()),
                },
                Mockup { version: 2, preview_url: "/mockups/s1/v2.png".into(), figma_url: None, feedback: None, ..Mockup::default() },
            ],
            skip_requested: Some(SkipReason::SpecifiedValue),
            violations: vec!["src/ui/settings.rs".into()],
            problem: Some(StageProblem {
                code: StageProblemCode::FigmaNotConnected,
                message: "Figma is not connected".into(),
            }),
        };
        events.push(Event::SessionUpdated { session: Box::new(s) });
    }
    for body in all_item_bodies() {
        events.push(Event::ItemAdded { session_id: "s1".into(), item: item(body.clone()) });
        events.push(Event::ItemUpdated { session_id: "s1".into(), item: item(body) });
    }
    messages.extend(events.into_iter().enumerate().map(|(i, event)| ServerMessage::Event { seq: i as u64 + 43, event }));

    for message in &messages {
        roundtrip(message);
    }
}

/// Pins the wire shape so an accidental serde attribute change is caught.
#[test]
fn wire_shape_is_stable() {
    let hello = ClientMessage::Hello(Hello {
        protocol_version: 1,
        resume: Some(ResumeFrom { epoch: "e1".into(), seq: 9 }),
    });
    assert_eq!(
        serde_json::to_value(&hello).unwrap(),
        json!({"type": "hello", "protocol_version": 1, "resume": {"epoch": "e1", "seq": 9}})
    );

    let send = ClientMessage::Request {
        id: 3,
        request: Request::SetMode { session_id: "s1".into(), mode: Mode::Deck },
    };
    assert_eq!(
        serde_json::to_value(&send).unwrap(),
        json!({"type": "request", "id": 3, "request": {"type": "set_mode", "session_id": "s1", "mode": "deck"}})
    );

    let effort = Request::SetEffort { session_id: "s1".into(), effort: Some(Effort::Xhigh) };
    assert_eq!(serde_json::to_value(&effort).unwrap(), json!({"type": "set_effort", "session_id": "s1", "effort": "xhigh"}));
    for level in [Effort::Low, Effort::Medium, Effort::High, Effort::Xhigh, Effort::Max] {
        assert_eq!(serde_json::to_value(level).unwrap(), json!(level.as_str()));
    }
    assert_eq!(serde_json::to_value(EffortReport::Level { effort: Effort::Low }).unwrap(), json!({"kind": "level", "effort": "low"}));
    assert_eq!(serde_json::to_value(EffortReport::Unsupported).unwrap(), json!({"kind": "unsupported"}));

    let suggest = Request::SuggestFolders { query: "~/pro".into() };
    assert_eq!(serde_json::to_value(&suggest).unwrap(), json!({"type": "suggest_folders", "query": "~/pro"}));
    let folder = FolderSuggestion { path: "/x/app".into(), name: "app".into(), git: true };
    assert_eq!(
        serde_json::to_value(Reply::FolderSuggestions { folders: vec![folder] }).unwrap(),
        json!({"type": "folder_suggestions", "folders": [{"path": "/x/app", "name": "app", "git": true}]})
    );

    let delta = ServerMessage::Event {
        seq: 5,
        event: Event::TextDelta { session_id: "s1".into(), item_id: "i1".into(), text: "a".into() },
    };
    assert_eq!(
        serde_json::to_value(&delta).unwrap(),
        json!({"type": "event", "seq": 5, "event": {"type": "text_delta", "session_id": "s1", "item_id": "i1", "text": "a"}})
    );
}

/// Versioning relies on peers ignoring fields they do not know.
#[test]
fn unknown_fields_are_ignored() {
    let msg: ClientMessage = serde_json::from_value(json!({
        "type": "request",
        "id": 1,
        "future": true,
        "request": {"type": "interrupt", "session_id": "s1", "force": true}
    }))
    .unwrap();
    assert_eq!(msg, ClientMessage::Request { id: 1, request: Request::Interrupt { session_id: "s1".into() } });
}

#[test]
fn new_session_defaults_to_tweak() {
    assert_eq!(Mode::default(), Mode::Tweak);
}

#[test]
fn diff_replies() {
    let file = DiffFile {
        path: "src/a.rs".into(),
        change: FileChange::Modified,
        additions: 1,
        deletions: 0,
        binary: false,
    };
    for state in [
        DiffState::Ready,
        DiffState::NotARepository,
        DiffState::Unavailable { message: "m".into() },
    ] {
        let diff = SessionDiff { state, files: vec![file.clone()] };
        roundtrip(&Reply::Diff { diff });
    }
    let line = DiffLine {
        kind: DiffLineKind::Added,
        old_number: None,
        new_number: Some(3),
        text: "x".into(),
    };
    let hunk = Hunk { header: "@@ -2 +2,2 @@".into(), lines: vec![line] };
    roundtrip(&Reply::FileDiff { diff: FileDiff { file, hunks: vec![hunk], truncated: false } });
}

#[test]
fn terminal_bytes_survive_json() {
    // Half of a UTF-8 character and bytes that are never text.
    let data = TerminalBytes(vec![0xed, 0x95, 0x00, 0xff, b'\n']);
    let output = ServerMessage::TerminalOutput {
        terminal_id: "t1".into(),
        data: data.clone(),
        skipped: 0,
    };
    roundtrip(&output);
    assert_eq!(serde_json::to_value(&data).unwrap(), json!("7ZUA/wo="));
    roundtrip(&Request::TerminalInput {
        terminal_id: "t1".into(),
        data,
    });
    roundtrip(&Reply::TerminalAttached {
        terminal: TerminalInfo {
            id: "t1".into(),
            project_id: "p1".into(),
            cols: 80,
            rows: 24,
            created_at: 1,
            exited: Some(TerminalExit {
                code: Some(3),
                signal: None,
            }),
        },
        scrollback: TerminalBytes::default(),
        truncated: true,
    });
}

#[test]
fn remote_access_roundtrip() {
    let access = RemoteAccess {
        enabled: true,
        tailscale: TailscaleState::Connected,
        address: Some("https://mac.tail.ts.net".into()),
        problem: None,
        help_url: None,
        pairing: Some(PendingPairing { id: "a".into(), expires_at: 1 }),
        devices: vec![Device {
            id: "d1".into(),
            name: "iPhone".into(),
            kind: DeviceKind::Phone,
            last_seen: 1,
            expires_at: 2,
            connected: true,
        }],
    };
    let link = PairingLink {
        id: "a".into(),
        link: "https://mac.tail.ts.net/pair#SECRET".into(),
        expires_at: 1,
    };
    assert!(!format!("{:?}", Reply::PairingCreated { pairing: link.clone() }).contains("SECRET"));
    for reply in [Reply::RemoteAccess { access }, Reply::PairingCreated { pairing: link }] {
        roundtrip(&ServerMessage::Reply { id: 1, reply });
    }
    assert!(Request::CreatePairing.local_only());
    assert!(!Request::RefreshHarnesses.local_only());
}
