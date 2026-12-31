//! Panel behaviour through the real app frame. With `RABBIT_PANEL_SNAPSHOT_DIR`
//! set, each state is also written there as a PNG to look at.

use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use rabbit_protocol::{DiffState, Request, SessionDiff, SessionId};

use super::diff::visible_lines;
use super::{RightPanelState, fit_path};
use crate::RabbitApp;
use crate::action::{Action, Actions};
use crate::fixtures::{self, Fixture};
use crate::state::{DiffEntry, Store};
use crate::ui_state::{Layout, Nav, RightTab, View};

fn render(name: &str, fixture: Fixture) -> Harness<'static> {
    let size = fixture.size;
    let mut app = RabbitApp::fixture(fixture);
    let mut first = true;
    let mut harness = Harness::builder()
        .with_size(size)
        .with_pixels_per_point(2.0)
        // These tests are about the panel; other areas name their own widgets.
        .with_accessibility_check(false)
        .build_ui(move |ui| {
            if first {
                ultima_egui::install(ui.ctx());
                first = false;
            }
            ultima_egui::set_theme(ui.ctx(), ultima_egui::Theme::Dark);
            app.frame(ui);
        });
    harness.run_steps(6);
    snapshot(name, &mut harness);
    harness
}

fn snapshot(name: &str, harness: &mut Harness) {
    let Some(dir) = std::env::var_os("RABBIT_PANEL_SNAPSHOT_DIR") else {
        return;
    };
    let dir = std::path::PathBuf::from(dir);
    std::fs::create_dir_all(&dir).unwrap();
    let image = harness.render().expect("render");
    image.save(dir.join(format!("{name}.png"))).unwrap();
}

#[test]
fn outside_git_says_so() {
    let mut fixture = fixtures::session();
    fixture.store.diffs.insert(
        SessionId::from("s-pay"),
        DiffEntry {
            diff: SessionDiff {
                state: DiffState::NotARepository,
                files: Vec::new(),
            },
            stale: false,
        },
    );
    let harness = render("not-a-repository", fixture);
    harness.get_by_label("git 저장소가 아니라 바뀐 파일을 추적하지 않아요");
}

#[test]
fn long_lines_are_reachable_by_scrolling() {
    let mut fixture = fixtures::session();
    let key = (
        SessionId::from("s-pay"),
        "src/payments/charge.ts".to_owned(),
    );
    let diff = fixture.store.file_diffs.get_mut(&key).unwrap();
    let hunk = &mut diff.hunks[0];
    hunk.lines[0].text = format!("\tconst 긴줄 = \"{}\";", "abcdefghij".repeat(30));
    let tail = hunk.lines[1].clone();
    hunk.lines.extend(std::iter::repeat_n(tail, 20_000));
    diff.truncated = true;
    let mut harness = render("long-lines", fixture);

    // Scroll sideways and down over the diff: numbers stay, code moves.
    let over = egui::pos2(1240.0, 500.0);
    harness.event(egui::Event::PointerMoved(over));
    harness.run_steps(2);
    harness.event(egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: egui::vec2(-240.0, -100.0),
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Wheel,
        modifiers: egui::Modifiers::NONE,
    });
    harness.run_steps(30);
    snapshot("long-lines-scrolled", &mut harness);
}

#[test]
fn agents_show_who_waits() {
    let mut fixture = fixtures::session();
    fixture.ui.nav.right_tab = RightTab::Agents;
    let harness = render("agents", fixture);
    harness.get_by_label("서브에이전트 3 완료 1 · 실행 중 1 · 대기 1");
}

/// The app re-requests the file list after a turn; the panel must then fetch
/// the shown file's lines again, once.
#[test]
fn a_newer_file_list_refetches_the_shown_diff() {
    let fixture = fixtures::session();
    let state = (
        fixture.store,
        fixture.ui.nav,
        RightPanelState::default(),
        Vec::new(),
    );
    let clock = fixture.clock;
    let mut harness = Harness::builder()
        .with_accessibility_check(false)
        .build_ui_state(
        move |ui, (store, nav, panel, sent): &mut (Store, Nav, RightPanelState, Vec<Action>)| {
            ultima_egui::install(ui.ctx());
            let view = View {
                store,
                nav,
                keys: &[],
                clock,
                layout: Layout::Desktop,
            };
            let mut out = Actions::default();
            super::show(ui, &view, panel, &mut out);
            sent.append(&mut out.0);
        },
        state,
    );
    harness.run_steps(3);
    assert!(harness.state().3.is_empty(), "cached diff, nothing to ask");

    let session = SessionId::from("s-pay");
    let store = &mut harness.state_mut().0;
    let entry = store.diffs.get(&session).unwrap().clone();
    store.diffs.insert(session.clone(), entry);
    harness.run_steps(3);
    let expected = Action::Request(Request::GetFileDiff {
        session_id: session,
        path: "src/payments/charge.ts".into(),
    });
    assert_eq!(harness.state().3, vec![expected]);
}

#[test]
fn mockups_switch_enlarge_and_keep_the_change_request() {
    let mut fixture = fixtures::mockup_review();
    let session = fixture
        .store
        .sessions
        .iter_mut()
        .find(|s| s.id == SessionId::from("s-onb"))
        .unwrap();
    // An earlier version the owner sent back: the review is A and B again.
    let mut old = session.design.mockups[0].clone();
    old.feedback = Some("버튼을 오른쪽 위로 옮겨 주세요".into());
    session.design.mockups.insert(0, old);
    let mut harness = render("mockup-second-round", fixture);
    harness.get_by_label("버튼을 오른쪽 위로 옮겨 주세요");
    harness.get_by_label("onboarding-a.png · 1440x900");
    harness.get_by_label("색 · 글꼴은 ultima 토큰 그대로예요");

    // The card has "시안 B" too: the panel's switch is the narrow one.
    let pick = harness
        .get_all_by_label("시안 B")
        .find(|n| n.rect().width() < 60.0)
        .unwrap();
    pick.click();
    harness.run_steps(4);
    harness.get_by_label("onboarding-b.png · 1440x900");
    harness.get_by_label("가운데 큰 시작 버튼");

    harness.get_by_label("크게 보기").click();
    harness.run_steps(4);
    snapshot("mockup-enlarged", &mut harness);
    harness.key_press(egui::Key::Escape);
    harness.run_steps(4);
    assert!(harness.query_by_label("닫고 돌아가기").is_none());
}

#[test]
fn only_lines_on_screen_are_painted() {
    assert_eq!(visible_lines(0.0, 100_000, 400.0, 1000.0), 20..50);
    assert_eq!(visible_lines(500.0, 10, 0.0, 400.0), 0..0);
    assert_eq!(visible_lines(0.0, 10, 1000.0, 1400.0), 10..10);
}

#[test]
fn paths_keep_the_file_name() {
    let fits = |s: &str| s.chars().count() <= 14;
    assert_eq!(fit_path("a/b.ts", fits), "a/b.ts");
    assert_eq!(
        fit_path("src/payments/webhook/stripe.ts", fits),
        "…/stripe.ts"
    );
}
