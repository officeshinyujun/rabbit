//! Right panel (spec §9): tabs 시안 / Diff / 터미널 / 에이전트. Owner: right
//! panel author.
//!
//! Diff data: `view.store.diff(session)` (`GetDiff`: state + files; the app
//! re-requests it when stale) and `view.store.file_diff(session, path)`
//! (`GetFileDiff`, fetched through `Action::OpenFileDiff` and again here when
//! a newer file list arrives). Non-git projects report
//! `DiffState::NotARepository`.
//!
//! The 터미널 tab is in `terminal.rs`; it can cover the centre column too.
//!
//! Not drawn because nothing behind them can do the job: 전체 되돌리기,
//! 나란히 보기, revert / open-in-editor per file, the light/dark mockup toggle.

mod agents;
mod diff;
mod mockup;
mod terminal;
#[cfg(test)]
mod tests;

use egui::text::{LayoutJob, TextFormat};
use egui::{
    Align2, Color32, CornerRadius, FontId, Galley, Rect, Response, Role, Sense, Ui, UiBuilder,
    WidgetInfo, pos2, vec2,
};
use rabbit_protocol::SessionSummary;
use ultima_egui::icons;

pub use terminal::{TerminalView, terminal_id};

use super::{cards, icon_button};
use crate::action::{Action, Actions};
use crate::theme::{self, layout, space};
use crate::ui_state::{RightTab, View};

#[derive(Debug, Default)]
pub struct RightPanelState {
    /// File shown in the Diff tab; defaults to the first changed file.
    pub selected_file: Option<String>,
    diff: diff::DiffCache,
    mockup_view: mockup::MockupCache,
    pub terminal: TerminalView,
    /// The window has no room beside the conversation (the shell says).
    pub covering: bool,
}

impl RightPanelState {
    pub fn select_file(&mut self, path: String) {
        self.selected_file = Some(path);
    }
}

/// `ui` is the column of at most 400 (aux surface already painted by the shell),
/// or that plus the centre column when expanded or covering it.
pub fn show(ui: &mut Ui, view: &View, state: &mut RightPanelState, out: &mut Actions) {
    let Some(session) = view.session() else {
        return;
    };
    ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
    tabs(ui, view, session, state.covering, &mut state.terminal, out);
    match view.nav.right_tab {
        RightTab::Mockup => mockup::show(ui, view, session, state, out),
        RightTab::Diff => diff::show(ui, view, session, state, out),
        RightTab::Terminal => terminal::show(ui, view, session, &mut state.terminal, out),
        RightTab::Agents => agents::show(ui, view, session),
    }
}

/// Tab row, 40 high: labels and underline start at x = 12, 16 apart, close on
/// the right. Drawn here: ultima `Tabs` brings a bottom border and side padding.
fn tabs(
    ui: &mut Ui,
    view: &View,
    session: &SessionSummary,
    covering: bool,
    terminal: &mut TerminalView,
    out: &mut Actions,
) {
    let p = theme::palette(ui.ctx());
    let files = view
        .store
        .diff(&session.id)
        .map_or(0, |d| d.diff.files.len());
    let mockups = mockup::round(&session.design.mockups).len();
    let (row, _) =
        ui.allocate_exact_size(vec2(ui.available_width(), layout::HEADER_H), Sense::hover());
    let mut x = row.left() + space::MD;
    for (tab, name, count) in [
        (RightTab::Mockup, "시안", mockups),
        (RightTab::Diff, "Diff", files),
        (RightTab::Terminal, "터미널", 0),
        (RightTab::Agents, "에이전트", 0),
    ] {
        let selected = view.nav.right_tab == tab;
        let label = galley(ui, name, theme::font(theme::text::BODY_STRONG), p.text);
        let badge = (count > 0).then(|| {
            galley(
                ui,
                &count.to_string(),
                theme::font(theme::text::LABEL),
                p.text,
            )
        });
        let badge_w = badge.as_ref().map(|b| (b.size().x + space::MD).max(BADGE));
        let width = label.size().x + badge_w.map_or(0.0, |w| 6.0 + w);
        let rect = Rect::from_min_size(pos2(x, row.top()), vec2(width, row.height()));
        x = rect.right() + space::LG;
        let response = ui.interact(rect, ui.scope_id().with(("right-tab", tab)), Sense::click());
        response.widget_info(|| WidgetInfo::selected(Role::Tab, true, selected, name));
        let color = if selected || response.hovered() {
            p.text
        } else {
            p.text_muted
        };
        let cy = rect.center().y;
        let painter = ui.painter();
        painter.galley_with_override_text_color(
            pos2(rect.left(), cy - label.size().y / 2.0),
            label.clone(),
            color,
        );
        if let (Some(number), Some(w)) = (badge, badge_w) {
            let chip = Rect::from_min_size(
                pos2(rect.left() + label.size().x + 6.0, cy - BADGE / 2.0 - 1.0),
                vec2(w, BADGE),
            );
            painter.rect_filled(
                chip,
                CornerRadius::same(theme::radius::CHIP as u8),
                p.raised,
            );
            painter.galley(chip.center() - number.size() / 2.0, number, p.text);
        }
        if selected {
            let line = Rect::from_min_max(pos2(rect.left(), rect.bottom() - 2.0), rect.max);
            painter.rect_filled(line, 0.0, p.text);
        }
        focus_ring(ui, &response, rect.shrink(4.0));
        if response.clicked() {
            out.push(Action::ShowRightTab(tab));
        }
    }
    let close = Rect::from_center_size(
        pos2(
            row.right() - space::SM - layout::ICON_BUTTON / 2.0,
            row.center().y,
        ),
        vec2(layout::ICON_BUTTON, layout::ICON_BUTTON),
    );
    let mut corner = ui.new_child(UiBuilder::new().max_rect(close));
    if icon_button(&mut corner, icons::X, "닫기", false, true).clicked() {
        out.push(Action::ToggleRightPanel);
    }
    // Nothing to enlarge until a shell was opened, or while covering.
    let wide = view.nav.terminal_wide;
    let shell = view.store.terminals.get(&session.project_id);
    if covering || view.nav.right_tab != RightTab::Terminal || (shell.is_none() && !wide) {
        return;
    }
    let step = vec2(layout::ICON_BUTTON + space::XS, 0.0);
    let expand = close.translate(-step);
    let mut corner = ui.new_child(UiBuilder::new().max_rect(expand));
    let (icon, label) = if wide {
        (icons::MINIMIZE_2, "원래 크기")
    } else {
        (icons::MAXIMIZE_2, "넓히기")
    };
    if icon_button(&mut corner, icon, label, false, true).clicked() {
        out.push(Action::ToggleTerminalWide);
        // Whoever resizes the shell goes on typing in it.
        terminal.focus_next_frame(&session.project_id);
    }
    // The cards are hidden while expanded: the head keeps saying they wait.
    let waiting = cards::pending_count(view);
    if wide && waiting > 0 {
        approvals_waiting(
            ui,
            expand.left() - space::SM,
            expand.center().y,
            waiting,
            out,
        );
    }
}

/// `⛨ 승인 대기 N`, ending at `right`; goes back to where the cards are.
fn approvals_waiting(ui: &mut Ui, right: f32, cy: f32, waiting: usize, out: &mut Actions) {
    let p = theme::palette(ui.ctx());
    let label = format!("승인 대기 {waiting}");
    let text = galley(ui, &label, theme::font(theme::text::LABEL), p.accent);
    let width = space::SM + theme::icon::LG + space::XS + text.size().x + space::SM;
    let rect = Rect::from_min_size(
        pos2(right - width, cy - layout::ICON_BUTTON / 2.0),
        vec2(width, layout::ICON_BUTTON),
    );
    let response = ui.interact(
        rect,
        ui.scope_id().with("approvals-waiting"),
        Sense::click(),
    );
    response.widget_info(|| WidgetInfo::labeled(Role::Button, true, label.as_str()));
    let painter = ui.painter();
    if response.hovered() {
        let radius = CornerRadius::same(theme::radius::CONTROL as u8);
        painter.rect_filled(rect, radius, ultima_egui::hover_fill(ui));
    }
    let icon_x = rect.left() + space::SM;
    painter.text(
        pos2(icon_x, cy),
        Align2::LEFT_CENTER,
        icons::SHIELD_ALERT,
        theme::icon_font(theme::icon::LG),
        p.accent,
    );
    let text_at = pos2(
        icon_x + theme::icon::LG + space::XS,
        cy - text.size().y / 2.0,
    );
    painter.galley(text_at, text, p.accent);
    focus_ring(ui, &response, rect);
    if response.clicked() {
        out.push(Action::ToggleTerminalWide);
    }
}

/// Count badge on a tab.
const BADGE: f32 = 24.0;

fn focus_ring(ui: &Ui, response: &Response, rect: Rect) {
    if response.has_focus() {
        let r = CornerRadius::same(theme::radius::CONTROL as u8);
        ultima_egui::paint_focus_ring(ui, rect, r);
    }
}

/// One line of text, not wrapped.
fn galley(ui: &Ui, s: &str, font: FontId, color: Color32) -> std::sync::Arc<Galley> {
    ui.painter().layout_no_wrap(s.to_owned(), font, color)
}

/// Paint one line vertically centred on `cy`; returns its right edge.
fn line_at(ui: &Ui, x: f32, cy: f32, s: &str, font: FontId, color: Color32) -> f32 {
    ui.painter()
        .text(pos2(x, cy), Align2::LEFT_CENTER, s, font, color)
        .right()
}

/// Like [`line_at`], cut with `…` at `max_w`.
fn elided(ui: &Ui, x: f32, cy: f32, s: &str, font: FontId, color: Color32, max_w: f32) -> f32 {
    let mut job = LayoutJob::single_section(s.to_owned(), TextFormat::simple(font, color));
    job.wrap.max_width = max_w.max(0.0);
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    let galley = ui.painter().layout_job(job);
    let right = x + galley.size().x;
    ui.painter()
        .galley(pos2(x, cy - galley.size().y / 2.0), galley, color);
    right
}

/// A path that keeps its file name: leading folders become `…/` until it fits.
fn fit_path(path: &str, fits: impl Fn(&str) -> bool) -> String {
    if fits(path) {
        return path.to_owned();
    }
    let mut rest = path;
    while let Some((_, tail)) = rest.split_once('/') {
        rest = tail;
        let short = format!("…/{rest}");
        if fits(&short) {
            return short;
        }
    }
    rest.to_owned()
}

/// Section head (`바뀐 파일 3  +67 -49`): 8 above, 19 high, 4 below.
fn section_head(ui: &mut Ui, title: &str, detail: &str, detail_font: FontId) {
    let p = theme::palette(ui.ctx());
    ui.add_space(space::SM);
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), HEAD_LINE), Sense::hover());
    response.widget_info(|| {
        WidgetInfo::labeled(Role::Label, true, format!("{title} {detail}").as_str())
    });
    let cy = rect.center().y;
    let right = line_at(
        ui,
        rect.left() + space::MD,
        cy,
        title,
        theme::font(theme::text::LABEL),
        p.text_muted,
    );
    line_at(ui, right + space::SM, cy, detail, detail_font, p.text_faint);
    ui.add_space(space::XS);
}

const HEAD_LINE: f32 = 19.0;

/// Why there is nothing to show, in the panel's text column.
fn notice(ui: &mut Ui, message: &str) {
    let p = theme::palette(ui.ctx());
    let width = ui.available_width() - 2.0 * space::MD;
    let galley = ui.painter().layout(
        message.to_owned(),
        theme::font(theme::text::META),
        p.text_faint,
        width,
    );
    ui.add_space(space::SM);
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), galley.size().y), Sense::hover());
    response.widget_info(|| WidgetInfo::labeled(Role::Label, true, message));
    ui.painter().galley(
        pos2(rect.left() + space::MD, rect.top()),
        galley,
        p.text_faint,
    );
}
