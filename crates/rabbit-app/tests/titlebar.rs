//! The top row as the title bar (macOS window with traffic lights): what keeps
//! clear of the lights, and what moves or zooms the window. Driven through real
//! egui events on the whole app; the lights themselves are the OS's.

use egui::{Event, Modifiers, PointerButton, Pos2, Rect, Vec2, ViewportCommand, ViewportId, pos2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use rabbit_app::fixtures::{self, Fixture};
use rabbit_app::theme::layout;
use rabbit_app::ui_state::RightTab;
use rabbit_app::views::composer;
use rabbit_app::{RabbitApp, shell};

type App = Harness<'static, RabbitApp>;

/// The window of `fixture`, `size` big, with `lights` wide traffic lights.
fn window(mut fixture: Fixture, size: Option<Vec2>, lights: f32) -> App {
    fixture.ui.views.shell.lights_w = lights;
    let size = size.unwrap_or(fixture.size);
    let mut installed = false;
    let mut harness = Harness::builder()
        .with_size(size)
        .with_step_dt(1.0 / 60.0)
        .build_ui_state(
            move |ui, app: &mut RabbitApp| {
                if !std::mem::replace(&mut installed, true) {
                    ultima_egui::install(ui.ctx());
                }
                app.frame(ui);
            },
            RabbitApp::fixture(fixture),
        );
    harness.run_steps(6);
    harness
}

fn desktop() -> App {
    window(fixtures::session(), None, layout::LIGHTS_W)
}

fn narrow(in_session: bool) -> App {
    let mut fixture = fixtures::session();
    fixture.ui.nav.phone_in_session = in_session;
    window(fixture, Some(egui::vec2(390.0, 700.0)), layout::LIGHTS_W)
}

/// One event, one frame: the window commands it asked for.
fn send(h: &mut App, event: Event) -> Vec<ViewportCommand> {
    h.event(event);
    h.step();
    h.output().viewport_output[&ViewportId::ROOT]
        .commands
        .clone()
}

fn button(pos: Pos2, pressed: bool) -> Event {
    Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    }
}

/// Press at `from`, drag sideways and down, release.
fn drag(h: &mut App, from: Pos2) -> Vec<ViewportCommand> {
    let mut commands = send(h, Event::PointerMoved(from));
    commands.extend(send(h, button(from, true)));
    for step in [3.0, 20.0, 60.0] {
        let to = from + egui::vec2(step, step / 2.0);
        commands.extend(send(h, Event::PointerMoved(to)));
    }
    let end = from + egui::vec2(60.0, 30.0);
    commands.extend(send(h, button(end, false)));
    // Long enough that the next press is not a double click.
    for _ in 0..30 {
        h.step();
    }
    commands
}

fn click(h: &mut App, at: Pos2, times: usize) -> Vec<ViewportCommand> {
    let mut commands = send(h, Event::PointerMoved(at));
    for _ in 0..times {
        commands.extend(send(h, button(at, true)));
        commands.extend(send(h, button(at, false)));
    }
    for _ in 0..30 {
        h.step();
    }
    commands
}

fn moves(commands: &[ViewportCommand]) -> bool {
    commands.contains(&ViewportCommand::StartDrag)
}

fn zooms(commands: &[ViewportCommand]) -> bool {
    commands.contains(&ViewportCommand::Maximized(true))
}

fn rect(h: &App, label: &str) -> Rect {
    h.get_by_label(label).rect()
}

/// Empty places and plain text of the desktop's top row: beside and between
/// the lights, the mark and "rabbit", the session title, between two tabs.
fn bare_places(h: &App) -> Vec<Pos2> {
    let between_tabs = (rect(h, "시안").right() + rect(h, "Diff").left()) / 2.0;
    [4.0, 29.0, 92.0, 130.0, 164.0, 270.0, 330.0, 800.0]
        .into_iter()
        .chain([between_tabs, 1330.0])
        .map(|x| pos2(x, 20.0))
        .chain([pos2(800.0, 2.0), pos2(800.0, 38.0)])
        .collect()
}

#[test]
fn the_top_row_is_one_40_row_beside_the_lights() {
    let h = desktop();
    // Search and new session sit under the row, at the sidebar's width.
    let new = rect(&h, "새 세션");
    assert_eq!(new.x_range(), egui::Rangef::new(204.0, 228.0));
    assert_eq!(new.center().y, 56.0);
    for label in ["보조 창", "더 보기", "Diff", "닫기"] {
        assert_eq!(rect(&h, label).center().y, 20.0, "{label}");
    }
}

#[test]
fn dragging_bare_places_and_titles_moves_the_window() {
    let mut h = desktop();
    for at in bare_places(&h) {
        assert!(moves(&drag(&mut h, at)), "no drag from {at:?}");
    }
}

#[test]
fn buttons_and_tabs_do_not_move_or_zoom_the_window() {
    let mut h = desktop();
    for label in ["새 세션", "보조 창", "더 보기", "Diff", "에이전트"] {
        let at = rect(&h, label).center();
        let commands = drag(&mut h, at);
        assert!(!moves(&commands), "{label} drags the window");
    }
    // The panel's close button and a tab still click, twice as well, unzoomed.
    let agents = rect(&h, "에이전트").center();
    assert!(!zooms(&click(&mut h, agents, 2)));
    assert_eq!(h.state().ui.nav.right_tab, RightTab::Agents);
    let close = rect(&h, "닫기").center();
    assert!(!moves(&drag(&mut h, close)));
    assert!(!zooms(&click(&mut h, close, 1)));
    assert!(!h.state().ui.nav.right_open);
}

#[test]
fn a_double_click_on_the_row_zooms_and_below_it_nothing() {
    let mut h = desktop();
    assert!(zooms(&click(&mut h, pos2(800.0, 20.0), 2)));
    assert!(!zooms(&click(&mut h, pos2(800.0, 20.0), 1)));
    let below = pos2(100.0, 600.0);
    assert!(!zooms(&click(&mut h, below, 2)));
    assert!(!moves(&drag(&mut h, pos2(800.0, 44.0))));
}

#[test]
fn a_drag_keeps_the_composer_focused() {
    let mut h = desktop();
    h.ctx.memory_mut(|m| m.request_focus(composer::input_id()));
    h.run_steps(3);
    assert!(moves(&drag(&mut h, pos2(800.0, 20.0))));
    assert!(h.ctx.memory(|m| m.has_focus(composer::input_id())));
}

#[test]
fn without_lights_the_row_is_not_a_title_bar() {
    // Fullscreen, and the web build.
    let mut h = window(fixtures::session(), None, 0.0);
    assert!(!moves(&drag(&mut h, pos2(800.0, 20.0))));
    assert!(!zooms(&click(&mut h, pos2(800.0, 20.0), 2)));
}

#[test]
fn the_expanded_terminals_head_moves_the_window() {
    let mut fixture = fixtures::session();
    fixture.ui.nav.right_tab = RightTab::Terminal;
    fixture.ui.nav.terminal_wide = true;
    let mut h = window(fixture, None, layout::LIGHTS_W);
    for x in [330.0 + 200.0, 800.0] {
        assert!(moves(&drag(&mut h, pos2(x, 20.0))), "no drag at {x}");
    }
    for label in ["터미널", "원래 크기", "승인 대기 1", "닫기"] {
        let at = rect(&h, label).center();
        assert!(!moves(&drag(&mut h, at)), "{label} drags the window");
    }
}

#[test]
fn a_dialog_leaves_the_row_a_title_bar() {
    // What opens each dialog, and a label only that dialog has.
    let dialogs = [
        (&["새 세션"][..], "프로젝트 추가…"),
        (&["새 세션", "프로젝트 추가…"], "다음"),
    ];
    for (opening, only_there) in dialogs {
        let mut h = desktop();
        for label in opening {
            h.get_by_label(label).click();
            h.run_steps(6);
        }
        let open = |h: &App| h.query_by_label(only_there).is_some();
        assert!(open(&h), "{opening:?}");
        let row = pos2(800.0, 20.0);
        assert!(moves(&drag(&mut h, row)), "{opening:?}");
        assert!(zooms(&click(&mut h, row, 2)), "{opening:?}");
        click(&mut h, row, 1);
        assert!(open(&h), "a click on the title bar closed {opening:?}");
        // Below the row, outside the dialog: closes (or goes back) as before.
        click(&mut h, pos2(800.0, 880.0), 1);
        assert!(!open(&h), "{opening:?}");
    }
}

#[test]
fn a_panel_with_no_room_beside_the_conversation_covers_it() {
    let at = |width| window(fixtures::session(), Some(egui::vec2(width, 700.0)), 0.0);
    // Side by side the panel gives way first, and nothing overlaps.
    let h = at(900.0);
    assert!(rect(&h, "보내기").right() < rect(&h, "시안").left());
    let mut h = at(720.0);
    assert!(h.query_by_label("보내기").is_none());
    let close = rect(&h, "닫기").center();
    click(&mut h, close, 1);
    assert!(h.query_by_label("보내기").is_some());
}

#[test]
fn a_narrow_window_has_a_40_row_beside_the_lights() {
    assert!(shell::layout_for(390.0) == rabbit_app::ui_state::Layout::Phone);
    let mut h = narrow(true);
    let back = rect(&h, "뒤로");
    assert_eq!(back.x_range(), egui::Rangef::new(84.0, 108.0));
    assert_eq!(back.center().y, 20.0);
    let more = rect(&h, "더 보기");
    assert_eq!(
        more.x_range(),
        egui::Rangef::new(390.0 - 8.0 - 24.0, 390.0 - 8.0)
    );
    assert_eq!(more.center().y, 20.0);
    // The title and "project · harness" share the line, and drag.
    assert!(moves(&drag(&mut h, pos2(140.0, 20.0))));
    assert!(!moves(&drag(&mut h, back.center())));
    assert!(!moves(&drag(&mut h, more.center())));
    click(&mut h, back.center(), 1);
    assert!(!h.state().ui.nav.phone_in_session);

    // The list: the same row, with the tools under it.
    assert_eq!(rect(&h, "새 세션").size(), egui::Vec2::splat(24.0));
    assert_eq!(rect(&h, "새 세션").center().y, 56.0);
    assert!(moves(&drag(&mut h, pos2(130.0, 20.0))));
}

#[test]
fn a_phone_with_its_status_bar_keeps_its_touch_header() {
    let mut h = window(fixtures::phone(), None, layout::LIGHTS_W);
    assert_eq!(
        rect(&h, "뒤로").size(),
        egui::Vec2::splat(layout::TOUCH_ICON)
    );
    assert!(!moves(&drag(&mut h, pos2(200.0, 20.0))));
}
