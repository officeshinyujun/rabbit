//! The five approved screens as client state (store + UI state + frozen
//! clock), built from protocol types only. Rendered by `tests/snapshots.rs`
//! and by `rabbit --fixture <n>` for working on a view without a daemon.
//! Names match the Figma PNGs in `scratchpad/mockup/figma/<name>-{dark,light}.png`.

use egui::{Vec2, vec2};
use rabbit_protocol::*;
use serde_json::json;

use crate::fmt::Clock;
use crate::state::{Connection, DiffEntry, Store, Timeline};
use crate::ui_state::{Picker, RightTab, UiState};

pub struct Fixture {
    /// File stem, e.g. `1-desktop-session`.
    pub name: &'static str,
    /// Logical window size (rendered at 2× in snapshots).
    pub size: Vec2,
    pub store: Store,
    pub ui: UiState,
    pub clock: Clock,
}

/// All five, in Figma order.
pub fn all() -> Vec<Fixture> {
    vec![
        session(),
        phone(),
        skill_picker(),
        mockup_review(),
        model_menu(),
    ]
}

/// 1-based, as numbered in the Figma file.
pub fn by_number(n: usize) -> Option<Fixture> {
    all().into_iter().nth(n.checked_sub(1)?)
}

const DESKTOP: Vec2 = vec2(1440.0, 900.0);
const PHONE: Vec2 = vec2(390.0, 844.0);
const MIN: u64 = 60_000;
/// 2026-12-30 14:36 KST.
const NOW: Timestamp = 1_798_608_960_000;
const KST: i32 = 9 * 3600;

fn clock(now: Timestamp) -> Clock {
    Clock {
        now,
        utc_offset_secs: KST,
    }
}

pub fn session() -> Fixture {
    let mut store = base_store(SessionStatus::AwaitingUser, SessionStatus::Idle);
    let pay = SessionId::from("s-pay");
    store
        .timelines
        .insert(pay.clone(), Timeline::from_items(pay_timeline(), true));
    store.skills.insert(pay.clone(), skills());
    store.diffs.insert(
        pay.clone(),
        DiffEntry {
            diff: pay_diff(),
            stale: false,
        },
    );
    store.file_diffs.insert(
        (pay.clone(), "src/payments/charge.ts".into()),
        charge_diff(),
    );
    let mut ui = UiState::default();
    ui.nav.selected = Some(pay);
    ui.nav.right_open = true;
    ui.nav.right_tab = RightTab::Diff;
    ui.views.composer.draft = "e2e가 실패하면 고치지 말고 원인만 정리해 줘".into();
    ui.views.composer.skill = Some("verification-principles".into());
    ui.views
        .right_panel
        .select_file("src/payments/charge.ts".into());
    Fixture {
        name: "1-desktop-session",
        size: DESKTOP,
        store,
        ui,
        clock: clock(NOW),
    }
}

pub fn phone() -> Fixture {
    let now = NOW + 89 * MIN; // 16:05
    let mut store = base_store(SessionStatus::Idle, SessionStatus::AwaitingUser);
    let login = SessionId::from("s-login");
    let items = vec![
        item(
            "l1",
            Some(1),
            None,
            now - 2 * MIN,
            ItemBody::ModeApplied(applied(Mode::Tweak, 1)),
        ),
        user(
            "l2",
            now - 2 * MIN,
            "로그인 버튼 라벨을 \"시작\"으로 바꿔 줘",
            None,
        ),
        agent(
            "l3",
            now,
            "LoginButton.tsx 라벨만 바꿨어요. 타입 검사를 돌려도 될까요?",
        ),
        tool(
            "l4",
            None,
            now,
            "Edit",
            "LoginButton.tsx",
            ToolStatus::Succeeded,
            Some("+1 -1"),
        ),
        tool(
            "l5",
            None,
            now,
            "Bash",
            "npm run typecheck",
            ToolStatus::AwaitingApproval {
                prompt_id: "p-login".into(),
            },
            None,
        ),
    ];
    store
        .timelines
        .insert(login.clone(), Timeline::from_items(items, false));
    let mut ui = UiState::default();
    ui.nav.selected = Some(login);
    ui.nav.phone_in_session = true;
    ui.views.shell.safe_top = crate::theme::layout::PHONE_STATUS_H;
    ui.views.shell.safe_bottom = crate::theme::layout::PHONE_HOME_H;
    Fixture {
        name: "2-phone-session",
        size: PHONE,
        store,
        ui,
        clock: clock(now),
    }
}

pub fn skill_picker() -> Fixture {
    let mut fixture = session();
    fixture.name = "3-desktop-skill-picker";
    fixture.ui.views.composer.draft = "/".into();
    fixture.ui.views.composer.skill = None;
    fixture.ui.nav.picker = Some(Picker::Skill);
    fixture
}

pub fn mockup_review() -> Fixture {
    let now = NOW + 39 * MIN; // 15:15
    let mut store = base_store(SessionStatus::AwaitingUser, SessionStatus::Idle);
    let onb = SessionId::from("s-onb");
    let items = vec![
        item(
            "o1",
            Some(1),
            None,
            now - 5 * MIN,
            ItemBody::ModeApplied(applied(Mode::Tweak, 1)),
        ),
        user(
            "o2",
            now - 5 * MIN,
            "온보딩 첫 화면을 다시 짜 줘. 처음 열면 프로젝트 추가가 제일 먼저 보이게.",
            None,
        ),
        agent(
            "o3",
            now - 3 * MIN,
            "방향이 다른 시안 2장이에요. 하나를 고르거나 고칠 점을 알려 주시면 구현을 시작할게요.",
        ),
        tool(
            "o4",
            None,
            now - 3 * MIN,
            "Bash",
            "cargo run -p mockup -- onboarding",
            ToolStatus::Succeeded,
            Some("PNG 2장"),
        ),
        tool(
            "o5",
            None,
            now - 3 * MIN,
            "Edit",
            "src/ui/onboarding.rs",
            ToolStatus::Denied,
            Some("막힘"),
        ),
    ];
    store
        .timelines
        .insert(onb.clone(), Timeline::from_items(items, false));
    let mut ui = UiState::default();
    ui.nav.selected = Some(onb);
    ui.nav.right_open = true;
    ui.nav.right_tab = RightTab::Mockup;
    Fixture {
        name: "4-desktop-mockup-review",
        size: DESKTOP,
        store,
        ui,
        clock: clock(now),
    }
}

pub fn model_menu() -> Fixture {
    let mut fixture = session();
    fixture.name = "5-desktop-model-menu";
    fixture.ui.nav.picker = Some(Picker::Model);
    fixture
}

// ---------------------------------------------------------------------------

/// Stand-ins for the mockup screen's two previews, drawn like the Figma
/// thumbnails in the current theme (fixtures have no daemon to fetch from).
pub fn install_images(ctx: &egui::Context) {
    let theme = ultima_egui::theme(ctx) == ultima_egui::Theme::Dark;
    let id = egui::Id::unique("rabbit.fixture.previews");
    if ctx.data(|d| d.get_temp::<bool>(id)) == Some(theme) {
        return;
    }
    ctx.data_mut(|d| d.insert_temp(id, theme));
    let p = crate::theme::palette(ctx);
    // Units of the 344-wide review thumbnail; 2× of the 376×235 right panel one.
    let k = 752.0 / 344.0;
    for name in ["a", "b"] {
        let mut image = egui::ColorImage::filled([752, 470], p.raised);
        let mut fill = |x: f32, y: f32, w: f32, h: f32, color| {
            let rect = egui::Rect::from_min_size(egui::pos2(x, y) * k, vec2(w, h) * k);
            crate::images::fill(&mut image, rect, color);
        };
        fill(0.0, 0.0, 73.5, 215.0, p.selected);
        for (i, y) in [18.5, 34.5, 50.5, 66.5, 82.5].into_iter().enumerate() {
            fill(11.5, y, if i % 2 == 0 { 46.0 } else { 34.5 }, 5.5, p.raised);
        }
        if name == "a" {
            fill(92.0, 16.5, 102.5, 10.0, p.text_faint);
            fill(275.5, 14.0, 54.5, 15.5, p.action);
            let bars = [80.5, 99.0, 118.5, 92.5, 112.5, 85.5];
            for (i, width) in bars.into_iter().enumerate() {
                let y = 44.0 + 22.9 * i as f32;
                fill(92.0, y, 238.0, 17.0, p.card);
                fill(99.0, y + 5.5, width, 5.5, p.raised);
            }
        } else {
            fill(151.5, 57.5, 114.5, 11.0, p.text_faint);
            fill(163.0, 108.0, 91.5, 20.0, p.action);
        }
        crate::images::insert(ctx, &format!("/mockups/0a1b2c/{name}.png"), image);
    }
}

/// Projects, harnesses and the seven sessions of the sidebar. `pay` and
/// `login` statuses differ between scenes.
fn base_store(pay: SessionStatus, login: SessionStatus) -> Store {
    let projects = [
        ("api", "/Users/me/projects/api"),
        ("web", "/Users/me/projects/web"),
        ("dotfiles", "/Users/me/dotfiles"),
    ]
    .map(|(name, path)| Project {
        id: format!("p-{name}").as_str().into(),
        path: path.into(),
        name: name.into(),
        trusted: true,
    })
    .to_vec();
    let review = DesignStage {
        phase: DesignPhase::AwaitingApproval,
        trigger: Some(DesignTrigger::AgentDeclared),
        mockups: [
            (
                "a",
                "목록 먼저",
                &[
                    "프로젝트 추가 버튼을 오른쪽 위로 옮겼어요",
                    "빈 목록에 \"폴더를 끌어다 놓기\" 안내를 넣었어요",
                    "색 · 글꼴은 ultima 토큰 그대로예요",
                ][..],
            ),
            (
                "b",
                "가운데 큰 시작 버튼",
                &["첫 화면에는 시작 버튼 하나만 보여요"][..],
            ),
        ]
        .iter()
        .enumerate()
        .map(|(i, (name, caption, notes))| Mockup {
            version: i as u32 + 1,
            preview_url: format!("/mockups/0a1b2c/{name}.png"),
            figma_url: Some(format!(
                "https://www.figma.com/design/mypj_v2?node-id=900-{i}"
            )),
            feedback: None,
            file_name: format!("onboarding-{name}.png"),
            caption: Some((*caption).into()),
            notes: notes.iter().map(|n| (*n).into()).collect(),
            size: Some(ImageSize {
                width: 1440,
                height: 900,
            }),
        })
        .collect(),
        ..DesignStage::default()
    };
    let deck = ModeState {
        selected: Mode::Deck,
        applied: Some(applied(Mode::Deck, 2)),
        badge: ModeBadge::Applied,
    };
    let sessions = vec![
        summary(
            "s-pay",
            "p-api",
            "결제 모듈 정리",
            "opus",
            pay,
            deck,
            DesignStage::default(),
            NOW - 4 * MIN,
        ),
        summary(
            "s-hook",
            "p-api",
            "웹훅 서명 검증",
            "sonnet",
            SessionStatus::Running,
            tweak(),
            DesignStage::default(),
            NOW - 2 * MIN,
        ),
        summary(
            "s-login",
            "p-api",
            "로그인 라벨 수정",
            "opus",
            login,
            tweak(),
            DesignStage::default(),
            NOW - 24 * 60 * MIN,
        ),
        summary(
            "s-onb",
            "p-web",
            "온보딩 리디자인",
            "sonnet",
            SessionStatus::Idle,
            tweak(),
            review,
            NOW - 10 * MIN,
        ),
        summary(
            "s-build",
            "p-web",
            "빌드 오류 확인",
            "sonnet",
            SessionStatus::Error {
                message: "claude가 종료됐어요".into(),
            },
            tweak(),
            DesignStage::default(),
            NOW - 60 * MIN,
        ),
        summary(
            "s-landing",
            "p-web",
            "랜딩 문구 다듬기",
            "haiku",
            SessionStatus::Running,
            tweak(),
            DesignStage::default(),
            NOW - MIN,
        ),
        summary(
            "s-zsh",
            "p-dotfiles",
            "zsh 시작 속도",
            "sonnet",
            SessionStatus::Idle,
            tweak(),
            DesignStage::default(),
            NOW - 9 * 24 * 60 * MIN,
        ),
    ];
    Store {
        connection: Connection::Connected,
        environment: Some(EnvironmentInfo {
            id: "env-this-mac".into(),
            name: "this Mac".into(),
        }),
        epoch: Some("fixture".into()),
        seq: 1,
        harnesses: harnesses(),
        projects,
        sessions,
        ..Store::default()
    }
}

fn harnesses() -> Vec<HarnessInfo> {
    let model = |id: &str, provider: &str, experimental: bool| ModelInfo {
        id: id.into(),
        display_name: id.into(),
        provider: provider.into(),
        experimental,
        // What the approved model menu shows next to each name.
        description: match id {
            "opus" => Some("깊게 · 느림".into()),
            "sonnet" => Some("기본".into()),
            "haiku" => Some("가벼운 일".into()),
            _ => None,
        },
        effort_levels: None,
    };
    vec![
        HarnessInfo {
            kind: HarnessKind::ClaudeCode,
            availability: Availability::Ready {
                version: "2.1.345".into(),
            },
            capabilities: HarnessCapabilities {
                mode_delivery: ModeDelivery::Replace,
                tool_approval: true,
                agent_questions: true,
                subagent_events: true,
                design_gate: true,
            },
            models: ["opus", "sonnet", "haiku"]
                .map(|id| model(id, "Anthropic", false))
                .to_vec(),
        },
        HarnessInfo {
            kind: HarnessKind::OpenCode,
            availability: Availability::NotInstalled,
            capabilities: HarnessCapabilities {
                mode_delivery: ModeDelivery::Accumulate,
                tool_approval: true,
                agent_questions: false,
                subagent_events: false,
                design_gate: false,
            },
            models: ["gpt-oss:120b", "qwen3-coder:480b", "deepseek-v3.1"]
                .map(|id| model(id, "Ollama Cloud", true))
                .to_vec(),
        },
    ]
}

fn tweak() -> ModeState {
    ModeState {
        selected: Mode::Tweak,
        applied: Some(applied(Mode::Tweak, 1)),
        badge: ModeBadge::Applied,
    }
}

fn applied(mode: Mode, turn: TurnNumber) -> ModeApplication {
    let name = match mode {
        Mode::Tweak => "tweak",
        Mode::Deck => "deck",
    };
    ModeApplication {
        mode,
        turn,
        delivery: ModeDelivery::Replace,
        source_path: format!("/Users/me/.claude/skills/{name}/SKILL.md"),
        content_hash: "9f2c41d0".into(),
        source_modified_at: Some(NOW - 3 * 24 * 60 * MIN),
        missing_features: Vec::new(),
    }
}

#[allow(clippy::too_many_arguments)]
fn summary(
    id: &str,
    project: &str,
    title: &str,
    model: &str,
    status: SessionStatus,
    mode: ModeState,
    design: DesignStage,
    updated_at: Timestamp,
) -> SessionSummary {
    let turn = mode.applied.as_ref().map_or(1, |a| a.turn);
    SessionSummary {
        id: id.into(),
        project_id: project.into(),
        title: title.into(),
        harness: HarnessKind::ClaudeCode,
        model: model.into(),
        model_state: ModelState {
            applied: Some(ModelApplication {
                model: model.into(),
                reported: format!("claude-{model}"),
                turn,
            }),
            pending: false,
        },
        effort: None,
        effort_state: EffortState::default(),
        status,
        mode,
        design,
        created_at: updated_at - 60 * MIN,
        updated_at,
    }
}

fn item(
    id: &str,
    turn: Option<TurnNumber>,
    parent: Option<&str>,
    created_at: Timestamp,
    body: ItemBody,
) -> TimelineItem {
    TimelineItem {
        id: id.into(),
        turn,
        parent: parent.map(ItemId::from),
        created_at,
        body,
    }
}

fn user(id: &str, at: Timestamp, text: &str, skill: Option<&str>) -> TimelineItem {
    let skill = skill.map(|name| SkillChip {
        id: name.into(),
        name: name.into(),
        support: SkillSupport::Native,
    });
    item(
        id,
        Some(1),
        None,
        at,
        ItemBody::UserMessage {
            text: text.into(),
            skill,
            queued: false,
            images: Vec::new(),
        },
    )
}

fn agent(id: &str, at: Timestamp, text: &str) -> TimelineItem {
    item(
        id,
        Some(1),
        None,
        at,
        ItemBody::AssistantText {
            text: text.into(),
            streaming: false,
        },
    )
}

fn tool(
    id: &str,
    parent: Option<&str>,
    at: Timestamp,
    name: &str,
    summary: &str,
    status: ToolStatus,
    output: Option<&str>,
) -> TimelineItem {
    let input = match name {
        "Bash" => json!({ "command": summary }),
        "Task" => json!({ "description": summary, "subagent_type": "general-purpose" }),
        _ => json!({ "file_path": summary }),
    };
    item(
        id,
        Some(1),
        parent,
        at,
        ItemBody::ToolCall {
            name: name.into(),
            summary: summary.into(),
            input,
            status,
            output: output.map(str::to_owned),
            ended_at: None,
        },
    )
}

/// A finished tool call that took `took` ms.
fn ended(mut item: TimelineItem, took: Timestamp) -> TimelineItem {
    if let ItemBody::ToolCall { ended_at, .. } = &mut item.body {
        *ended_at = Some(item.created_at + took);
    }
    item
}

fn task(
    id: &str,
    at: Timestamp,
    description: &str,
    model: &str,
    status: ToolStatus,
    output: Option<&str>,
) -> TimelineItem {
    let mut task = tool(id, None, at, "Task", description, status, output);
    if let ItemBody::ToolCall { input, .. } = &mut task.body {
        input["model"] = json!(model);
    }
    task.turn = Some(2);
    task
}

fn pay_timeline() -> Vec<TimelineItem> {
    let mut items = vec![
        tool(
            "i1",
            None,
            NOW - 30 * MIN,
            "Read",
            "src/payments/charge.ts",
            ToolStatus::Succeeded,
            None,
        ),
        tool(
            "i2",
            None,
            NOW - 29 * MIN,
            "Edit",
            "src/payments/retry.ts",
            ToolStatus::Succeeded,
            Some("+24 -31"),
        ),
        tool(
            "i3",
            None,
            NOW - 28 * MIN,
            "Bash",
            "npm test -- payments",
            ToolStatus::Succeeded,
            Some("12 통과"),
        ),
        item(
            "i4",
            Some(1),
            None,
            NOW - 27 * MIN,
            ItemBody::TurnEnded {
                outcome: TurnOutcome::Completed,
            },
        ),
        item(
            "i5",
            Some(2),
            None,
            NOW - 6 * MIN,
            ItemBody::ModeApplied(applied(Mode::Deck, 2)),
        ),
    ];
    let mut message = user(
        "i6",
        NOW - 6 * MIN,
        "결제 모듈 전체를 정리하고 e2e까지 돌려 줘. 웹훅 핸들러는 파일을 나눠도 돼.",
        Some("code-review"),
    );
    message.turn = Some(2);
    items.push(message);
    let mut reply = agent(
        "i7",
        NOW - 4 * MIN,
        "셋으로 나눠 서브에이전트에게 맡겼어요. 끝나면 e2e를 돌릴게요.",
    );
    reply.turn = Some(2);
    items.push(reply);
    items.extend([
        ended(
            task(
                "i8",
                NOW - 4 * MIN,
                "타입 정리",
                "sonnet",
                ToolStatus::Succeeded,
                Some("파일 4개"),
            ),
            134_000,
        ),
        task(
            "i9",
            NOW - 100_000,
            "웹훅 핸들러 분리",
            "sonnet",
            ToolStatus::Running,
            None,
        ),
        task(
            "i10",
            NOW - 58_000,
            "테스트 보강",
            "haiku",
            ToolStatus::Running,
            None,
        ),
        tool(
            "i11",
            Some("i9"),
            NOW - 2 * MIN,
            "Edit",
            "webhook/stripe.ts",
            ToolStatus::Running,
            None,
        ),
        tool(
            "i12",
            Some("i10"),
            NOW - 4 * MIN,
            "Bash",
            "npm run e2e -- --grep payments",
            ToolStatus::AwaitingApproval {
                prompt_id: "p-e2e".into(),
            },
            None,
        ),
    ]);
    items
}

fn skills() -> Vec<Skill> {
    let skill = |name: &str, description: &str, source: SkillSource, manual_only: bool| Skill {
        id: name.into(),
        name: name.into(),
        description: description.into(),
        source,
        manual_only,
        support: SkillSupport::Native,
    };
    let plugin = || SkillSource::Plugin {
        plugin: "claude-code".into(),
    };
    vec![
        skill(
            "verification-principles",
            "무엇이 정확함의 증거인지, 검증을 얼마나 할지 정할 때",
            SkillSource::User,
            false,
        ),
        skill(
            "visual-design",
            "화면의 생김새 · 색 · 간격을 정하는 UI 작업",
            SkillSource::User,
            false,
        ),
        skill(
            "clarify-intent",
            "만들기 전에 원하는 것을 확인",
            SkillSource::User,
            true,
        ),
        skill(
            "lean-verification",
            "느린 E2E · 통합 테스트를 언제 얼마나 돌릴지",
            SkillSource::User,
            false,
        ),
        skill(
            "release-notes",
            "이번 주 머지된 PR로 릴리스 노트 초안",
            SkillSource::Project,
            true,
        ),
        skill(
            "code-review",
            "현재 diff의 정확성 버그를 찾는다",
            plugin(),
            false,
        ),
        skill(
            "security-review",
            "이 브랜치의 변경을 보안 관점에서 검토",
            plugin(),
            false,
        ),
    ]
}

fn diff_file(path: &str, additions: u32, deletions: u32) -> DiffFile {
    DiffFile {
        path: path.into(),
        change: FileChange::Modified,
        additions,
        deletions,
        binary: false,
    }
}

fn pay_diff() -> SessionDiff {
    SessionDiff {
        state: DiffState::Ready,
        files: vec![
            diff_file("src/payments/charge.ts", 5, 14),
            diff_file("src/payments/retry.ts", 24, 31),
            diff_file("src/payments/webhook/stripe.ts", 38, 4),
        ],
    }
}

fn charge_diff() -> FileDiff {
    let lines: [(char, Option<u32>, Option<u32>, &str); 20] = [
        (
            ' ',
            Some(1),
            Some(1),
            "import { gateway } from \"./gateway\";",
        ),
        (
            '-',
            Some(2),
            None,
            "import { sleep } from \"../util/sleep\";",
        ),
        ('-', Some(3), None, "const MAX_RETRY = 5;"),
        ('+', None, Some(2), "import { withRetry } from \"./retry\";"),
        (' ', Some(4), Some(3), ""),
        (
            ' ',
            Some(5),
            Some(4),
            "export async function charge(order: Order) {",
        ),
        ('-', Some(6), None, "  let attempt = 0;"),
        ('-', Some(7), None, "  while (attempt < MAX_RETRY) {"),
        ('-', Some(8), None, "    try {"),
        (
            '-',
            Some(9),
            None,
            "      return await gateway.charge(order);",
        ),
        ('-', Some(10), None, "    } catch (err) {"),
        (
            '-',
            Some(11),
            None,
            "      if (!isRetryable(err)) throw err;",
        ),
        (
            '-',
            Some(12),
            None,
            "      await sleep(500 * 2 ** attempt++);",
        ),
        ('-', Some(13), None, "    }"),
        ('-', Some(14), None, "  }"),
        (
            '+',
            None,
            Some(5),
            "  return withRetry(() => gateway.charge(order), {",
        ),
        ('+', None, Some(6), "    retryIf: isRetryable,"),
        ('+', None, Some(7), "    maxDelayMs: 30_000,"),
        ('+', None, Some(8), "  });"),
        (' ', Some(15), Some(9), "}"),
    ];
    FileDiff {
        file: diff_file("src/payments/charge.ts", 5, 14),
        hunks: vec![Hunk {
            header: "@@ -1,19 +1,10 @@".into(),
            lines: lines
                .iter()
                .map(|&(sign, old_number, new_number, text)| DiffLine {
                    kind: match sign {
                        '+' => DiffLineKind::Added,
                        '-' => DiffLineKind::Removed,
                        _ => DiffLineKind::Context,
                    },
                    old_number,
                    new_number,
                    text: text.into(),
                })
                .collect(),
        }],
        truncated: false,
    }
}
