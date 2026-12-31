//! 터미널 tab: the project's shell, drawn cell by cell from
//! [`crate::terminal::Screen`]. Figma: rabbit › "7 · terminal overview".
//!
//! Click the screen to type. While it has focus every key is the shell's
//! (Cmd shortcuts excepted: Cmd+C copies the selection, Cmd+V pastes), and
//! the text an IME is composing sits underlined at the cursor until it is
//! committed, once.
//!
//! Every cell is placed at `column × cell width`, so wide (Hangul, CJK, emoji)
//! characters from the fallback fonts cannot push the rest of a row around.
//! Lines and blocks that must meet their neighbours are painted, not typeset.

use alacritty_terminal::selection::SelectionType;
use alacritty_terminal::term::TermMode;
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::vte::ansi::{Color, CursorShape, NamedColor, Rgb};
use egui::epaint::QuadraticBezierShape;
use egui::text::{LayoutJob, TextFormat};
use egui::{
    Align, Align2, Color32, CornerRadius, Event, EventFilter, Galley, IMEPurpose, Id, ImeEvent,
    Key, Layout, Painter, PointerButton, Pos2, Rect, Response, Role, Sense, Stroke, StrokeKind, Ui,
    UiBuilder, Vec2, WidgetInfo, pos2, vec2,
};
use rabbit_protocol::{ProjectId, SessionSummary, TerminalExit, compose_hangul};
use ultima_egui::icons;
use ultima_egui::prelude::{Button, Size};
use unicode_width::UnicodeWidthChar;

use super::{fit_path, galley, line_at};
use crate::action::{Action, Actions};
use crate::terminal::{ProjectTerminal, SelectOp, Spot, TerminalOp, input};
use crate::theme::{self, layout, space, term};
use crate::ui_state::View;
use crate::views::add_project::short;

/// Gap, note, gap and button under an ended shell's last line.
const ENDED_H: f32 = space::LG + 16.0 + space::SM + layout::BUTTON_SM_H;
/// Between scroll steps while a selection is dragged past an edge.
const DRAG_SCROLL: std::time::Duration = std::time::Duration::from_millis(50);

/// The screen's widget: focus on it means keys go to the shell.
pub fn terminal_id() -> Id {
    Id::unique("rabbit.terminal")
}

#[derive(Debug, Default)]
pub struct TerminalView {
    /// Text being composed by the IME, and whose shell it is for.
    preedit: Option<(ProjectId, String)>,
    /// Wheel travel not yet worth a line.
    wheel: f32,
    /// Focus the screen once its shell is there.
    focus: Option<ProjectId>,
    /// The same, but not before the next frame: a click elsewhere takes the
    /// focus away at the end of this one.
    refocus: Option<ProjectId>,
}

impl TerminalView {
    /// The composition left behind when the screen lost focus: the platform
    /// drops it, so the app types it.
    pub fn take_blurred(&mut self, focused: bool) -> Option<(ProjectId, String)> {
        if focused { None } else { self.preedit.take() }
    }

    pub(super) fn focus_next_frame(&mut self, project: &ProjectId) {
        self.refocus = Some(project.clone());
    }
}

/// The grid's place and cell size.
#[derive(Clone, Copy)]
struct Metrics {
    origin: Pos2,
    cell: f32,
}

impl Metrics {
    fn at(&self, col: usize, row: usize) -> Pos2 {
        self.origin + vec2(col as f32 * self.cell, row as f32 * term::LINE_H)
    }

    fn cells(&self, col: usize, row: usize, width: usize) -> Rect {
        Rect::from_min_size(
            self.at(col, row),
            vec2(width as f32 * self.cell, term::LINE_H),
        )
    }

    /// The cell under `pos`, clamped to the grid's sides.
    fn spot(&self, pos: Pos2) -> Spot {
        let x = ((pos.x - self.origin.x) / self.cell).max(0.0);
        let y = ((pos.y - self.origin.y) / term::LINE_H).max(0.0);
        Spot {
            col: x as u16,
            row: y as u16,
            right: x.fract() > 0.5,
        }
    }
}

/// The shell the daemon starts is its `$SHELL`, which it inherits from the
/// app that started it.
fn shell_name() -> String {
    let shell = std::env::var("SHELL").unwrap_or_default();
    match shell.rsplit('/').next() {
        Some(name) if !name.is_empty() => name.to_owned(),
        _ => "zsh".to_owned(),
    }
}

pub(super) fn show(
    ui: &mut Ui,
    view: &View,
    session: &SessionSummary,
    state: &mut TerminalView,
    out: &mut Actions,
) {
    let Some(project) = view.store.project(&session.project_id) else {
        return;
    };
    let path = short(&project.path);
    let area = ui.available_rect_before_wrap();
    let font = theme::mono(term::FONT);
    let cell = ui.fonts_mut(|f| f.glyph_width(&font, 'M'));
    let cols_in = |width: f32| ((width - 2.0 * term::PAD_X) / cell).floor().max(0.0) as u16;
    let rows_in = |height: f32| {
        let inner = height - term::PAD_TOP - term::PAD_BOTTOM;
        (inner / term::LINE_H).floor().max(1.0) as u16
    };
    let body = Rect::from_min_max(area.min + vec2(0.0, term::HEAD_H), area.max);
    let send = |out: &mut Actions, op| {
        out.push(Action::Terminal {
            project: project.id.clone(),
            op,
        });
    };

    let Some(terminal) = view.store.terminals.get(&project.id) else {
        if empty(ui, view, area, &path) {
            state.focus = Some(project.id.clone());
            let (cols, rows) = (cols_in(area.width()), rows_in(body.height()));
            send(out, TerminalOp::Open { cols, rows });
        }
        return;
    };

    let ended = terminal.exit.is_some();
    let footer = if ended { ENDED_H } else { 0.0 };
    let (cols, rows) =
        crate::terminal::screen::clamp_size(cols_in(body.width()), rows_in(body.height() - footer));
    if terminal.screen.size() != (cols, rows) {
        send(out, TerminalOp::Resize { cols, rows });
    }
    let note = match (&terminal.exit, &terminal.id) {
        (Some(_), _) => "끝남".to_owned(),
        (None, None) => "여는 중".to_owned(),
        (None, Some(_)) => format!("{} · {cols}칸", shell_name()),
    };
    head(ui, area, &path, &note);

    let p = theme::palette(ui.ctx());
    ui.painter().rect_filled(body, 0.0, p.well);
    let metrics = Metrics {
        origin: body.min + vec2(term::PAD_X, term::PAD_TOP),
        cell,
    };
    let used = if ended {
        terminal.screen.used_rows()
    } else {
        terminal.screen.size().1
    };
    let grid_bottom = (metrics.origin.y + f32::from(used) * term::LINE_H)
        .min(body.bottom() - term::PAD_BOTTOM - footer);
    let screen = Rect::from_min_max(body.min, pos2(body.right(), grid_bottom));

    let id = terminal_id();
    let focused = ui.memory(|m| m.has_focus(id));
    let response = ui.interact(screen, id, Sense::click_and_drag());
    response.widget_info(|| WidgetInfo::labeled(Role::Terminal, true, "셸 화면"));
    let opened = state.focus.as_ref() == Some(&project.id) && terminal.running();
    if opened {
        state.focus = None;
    }
    if let Some(project) = state.refocus.take() {
        state.focus = Some(project);
        ui.ctx().request_repaint();
    }
    let pressed = response.clicked_by(PointerButton::Primary)
        || response.drag_started_by(PointerButton::Primary);
    if (pressed || opened) && !focused {
        response.request_focus();
    }

    // Keys typed while the screen had focus, before this frame's click.
    if focused {
        keys(ui, id, &project.id, terminal, state, out);
    }
    pointer(
        ui,
        &response,
        screen,
        metrics,
        &project.id,
        terminal,
        state,
        out,
    );

    let preedit = state
        .preedit
        .as_ref()
        .filter(|(owner, _)| *owner == project.id && terminal.running())
        .map(|(_, text)| text.as_str());
    let painter = ui
        .painter()
        .with_clip_rect(screen.intersect(ui.clip_rect()));
    let cursor = paint(ui, &painter, metrics, terminal, preedit, focused);
    if focused && terminal.running() {
        // Turns the IME on, with its candidate window at the cursor.
        let cursor = cursor.unwrap_or(Rect::from_min_size(
            metrics.origin,
            vec2(cell, term::LINE_H),
        ));
        ui.output_mut(|o| {
            o.ime = Some(egui::output::IMEOutput {
                purpose: IMEPurpose::Terminal,
                rect: screen,
                cursor_rect: cursor,
                should_interrupt_composition: false,
            });
        });
    }

    if let Some(exit) = &terminal.exit
        && ended_footer(ui, view, body, grid_bottom, exit)
    {
        state.focus = Some(project.id.clone());
        let (cols, rows) = (cols, rows_in(body.height()));
        send(out, TerminalOp::Open { cols, rows });
    }
}

/// `~/projects/api   zsh · 56칸`, 32 high.
fn head(ui: &mut Ui, area: Rect, path: &str, note: &str) {
    let p = theme::palette(ui.ctx());
    let rect = Rect::from_min_size(area.min, vec2(area.width(), term::HEAD_H));
    let response = ui.allocate_rect(rect, Sense::hover());
    response
        .widget_info(|| WidgetInfo::labeled(Role::Label, true, format!("{path} {note}").as_str()));
    let meta = theme::font(theme::text::META);
    let note_w = galley(ui, note, meta.clone(), p.text_faint).size().x;
    let room = rect.width() - 2.0 * space::MD - space::SM - note_w;
    let mono = theme::mono(theme::text::MONO_MD - 1.0);
    let shown = fit_path(path, |s| {
        galley(ui, s, mono.clone(), p.text_muted).size().x <= room
    });
    let cy = rect.center().y;
    let right = line_at(ui, rect.left() + space::MD, cy, &shown, mono, p.text_muted);
    line_at(ui, right + space::SM, cy, note, meta, p.text_faint);
}

/// No shell yet. `true` when the button was pressed.
fn empty(ui: &mut Ui, view: &View, area: Rect, path: &str) -> bool {
    let p = theme::palette(ui.ctx());
    let title = "이 프로젝트의 터미널을 아직 안 열었어요";
    let room = area.width() - 2.0 * space::XL;
    let small = theme::font(theme::text::META);
    let sub = format!(
        "{} 에서 셸이 열려요",
        fit_path(path, |s| {
            let line = format!("{s} 에서 셸이 열려요");
            galley(ui, &line, small.clone(), p.text_muted).size().x <= room
        })
    );
    // Icon, title, line and button, 8 apart, centred.
    let height = 16.0 + 20.0 + 16.0 + layout::BUTTON_SM_H + 3.0 * space::SM;
    let mut y = area.center().y - height / 2.0;
    ui.painter().text(
        pos2(area.center().x, y + 8.0),
        Align2::CENTER_CENTER,
        icons::SQUARE_TERMINAL,
        theme::icon_font(theme::icon::COMPONENT),
        p.icon_muted,
    );
    y += 16.0 + space::SM;
    for (text, style, color, line_h) in [
        (title, theme::text::BODY, p.text, 20.0),
        (sub.as_str(), theme::text::META, p.text_muted, 16.0),
    ] {
        let line = Rect::from_min_size(pos2(area.left(), y), vec2(area.width(), line_h));
        let response = ui.allocate_rect(line, Sense::hover());
        response.widget_info(|| WidgetInfo::labeled(Role::Label, true, text));
        ui.painter().text(
            line.center(),
            Align2::CENTER_CENTER,
            text,
            theme::font(style),
            color,
        );
        y += line_h + space::SM;
    }
    let row = Rect::from_min_size(
        pos2(area.left(), y),
        vec2(area.width(), layout::BUTTON_SM_H),
    );
    let mut row = ui.new_child(
        UiBuilder::new()
            .max_rect(row)
            .layout(Layout::top_down(Align::Center)),
    );
    let button = Button::new("터미널 열기")
        .soft()
        .size(Size::Sm)
        .leading_icon(icons::SQUARE_TERMINAL)
        .enabled(view.can_act());
    row.add(button).clicked()
}

fn exit_note(exit: &TerminalExit) -> String {
    match (exit.code, &exit.signal) {
        (Some(code), _) => format!("셸이 끝났어요 · 종료 코드 {code}"),
        (None, Some(signal)) => format!("셸이 끝났어요 · {signal}"),
        (None, None) => "셸이 끝났어요".to_owned(),
    }
}

/// Under the last line of an ended shell. `true` to open a new one.
fn ended_footer(ui: &mut Ui, view: &View, body: Rect, top: f32, exit: &TerminalExit) -> bool {
    let p = theme::palette(ui.ctx());
    let left = body.left() + term::PAD_X;
    let note = exit_note(exit);
    let line = Rect::from_min_size(
        pos2(left, top + space::LG),
        vec2(body.width() - 2.0 * term::PAD_X, 16.0),
    );
    let response = ui.allocate_rect(line, Sense::hover());
    response.widget_info(|| WidgetInfo::labeled(Role::Label, true, note.as_str()));
    line_at(
        ui,
        left,
        line.center().y,
        &note,
        theme::font(theme::text::META),
        p.text_muted,
    );
    let row = Rect::from_min_size(
        pos2(left, line.bottom() + space::SM),
        vec2(line.width(), layout::BUTTON_SM_H),
    );
    let mut row = ui.new_child(UiBuilder::new().max_rect(row));
    let button = Button::new("다시 열기")
        .soft()
        .size(Size::Sm)
        .leading_icon(icons::ROTATE_CCW)
        .enabled(view.can_act());
    row.add(button).clicked()
}

/// The focused screen's keyboard, paste, copy and IME events.
fn keys(
    ui: &mut Ui,
    id: Id,
    project: &ProjectId,
    terminal: &ProjectTerminal,
    state: &mut TerminalView,
    out: &mut Actions,
) {
    let running = terminal.running();
    if running {
        // Tab, arrows and Esc are the shell's, not focus movement.
        ui.memory_mut(|m| {
            m.set_focus_lock_filter(
                id,
                EventFilter {
                    tab: true,
                    horizontal_arrows: true,
                    vertical_arrows: true,
                    escape: true,
                },
            );
        });
    }
    let mode = terminal.screen.mode();
    let app_cursor = mode.contains(TermMode::APP_CURSOR);
    let page = i32::from(terminal.screen.size().1.saturating_sub(1).max(1));
    let mut bytes = Vec::new();
    let mut scroll = 0;
    for event in ui.input(|i| i.events.clone()) {
        match event {
            Event::Copy => {
                if let Some(text) = terminal.screen.selection_text() {
                    out.push(Action::CopyText(text));
                }
            }
            _ if !running => {}
            Event::Ime(ImeEvent::Preedit { text, .. }) => {
                state.preedit = (!text.is_empty()).then(|| (project.clone(), text));
            }
            Event::Ime(ImeEvent::Commit(text)) => {
                state.preedit = None;
                bytes.extend_from_slice(text.as_bytes());
            }
            Event::Text(text) => bytes.extend_from_slice(text.as_bytes()),
            // A phone's keyboard in the browser rubs out this way: Backspace
            // on Android, and iOS rewriting the syllable being typed.
            Event::Ime(ImeEvent::DeleteSurrounding { before_chars, .. }) => {
                bytes.resize(bytes.len() + before_chars, 0x7f);
            }
            Event::Paste(text) => bytes.extend(input::paste(
                &text,
                mode.contains(TermMode::BRACKETED_PASTE),
            )),
            Event::Key {
                key,
                pressed: true,
                modifiers,
                ..
            } => match key {
                // Shift+PageUp / PageDown read back, as terminals do.
                Key::PageUp if modifiers.shift => scroll += page,
                Key::PageDown if modifiers.shift => scroll -= page,
                _ => bytes.extend(input::key(key, modifiers, app_cursor).unwrap_or_default()),
            },
            _ => {}
        }
    }
    let project = project.clone();
    if scroll != 0 {
        out.push(Action::Terminal {
            project: project.clone(),
            op: TerminalOp::Scroll(scroll),
        });
    }
    if !bytes.is_empty() {
        out.push(Action::Terminal {
            project,
            op: TerminalOp::Input(bytes),
        });
    }
}

/// Selection by dragging, and the wheel.
#[allow(clippy::too_many_arguments)]
fn pointer(
    ui: &mut Ui,
    response: &Response,
    screen: Rect,
    metrics: Metrics,
    project: &ProjectId,
    terminal: &ProjectTerminal,
    state: &mut TerminalView,
    out: &mut Actions,
) {
    let mut send = |op| {
        out.push(Action::Terminal {
            project: project.clone(),
            op,
        });
    };
    let at = response.interact_pointer_pos();
    let select = |pos, kind| TerminalOp::Select(SelectOp::Start(metrics.spot(pos), kind));
    if response.triple_clicked_by(PointerButton::Primary) {
        if let Some(pos) = at {
            send(select(pos, SelectionType::Lines));
        }
    } else if response.double_clicked_by(PointerButton::Primary) {
        if let Some(pos) = at {
            send(select(pos, SelectionType::Semantic));
        }
    } else if response.clicked_by(PointerButton::Primary) {
        send(TerminalOp::Select(SelectOp::Clear));
    }
    if response.drag_started_by(PointerButton::Primary)
        && let Some(origin) = ui.input(|i| i.pointer.press_origin())
    {
        send(select(origin, SelectionType::Simple));
    }
    if response.dragged_by(PointerButton::Primary)
        && let Some(pos) = at
    {
        // Past an edge: scroll on, a line at a time.
        let past = if pos.y < metrics.origin.y {
            1
        } else if pos.y > screen.bottom() {
            -1
        } else {
            0
        };
        if past != 0 {
            send(TerminalOp::Scroll(past));
            ui.ctx().request_repaint_after(DRAG_SCROLL);
        }
        send(TerminalOp::Select(SelectOp::Extend(metrics.spot(pos))));
    }

    if !response.contains_pointer() {
        return;
    }
    // Taken, so nothing else scrolls with it.
    let delta = ui.input_mut(|i| std::mem::take(&mut i.smooth_scroll_delta));
    state.wheel += delta.y;
    let lines = (state.wheel / term::LINE_H).trunc();
    state.wheel -= lines * term::LINE_H;
    let lines = lines as i32;
    if lines == 0 {
        return;
    }
    let mode = terminal.screen.mode();
    let shift = ui.input(|i| i.modifiers.shift);
    let up = lines > 0;
    let steps = lines.unsigned_abs() as usize;
    if terminal.running() && !shift && mode.intersects(TermMode::MOUSE_MODE) {
        // A program that tracks the mouse scrolls itself.
        let spot = ui
            .input(|i| i.pointer.hover_pos())
            .map(|pos| metrics.spot(pos));
        let (col, row) = spot.map_or((0, 0), |s| (s.col, s.row));
        let one = input::wheel(up, col, row, mode.contains(TermMode::SGR_MOUSE));
        send(TerminalOp::Input(one.repeat(steps)));
    } else if terminal.running()
        && !shift
        && mode.contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL)
    {
        // Full-screen programs (less, man) have no history here: arrows.
        let key = if up { Key::ArrowUp } else { Key::ArrowDown };
        let app_cursor = mode.contains(TermMode::APP_CURSOR);
        let one = input::key(key, egui::Modifiers::NONE, app_cursor).unwrap_or_default();
        send(TerminalOp::Input(one.repeat(steps)));
    } else {
        send(TerminalOp::Scroll(lines));
    }
}

/// How one cell looks.
#[derive(Clone, Copy, PartialEq)]
struct Look {
    fg: Color32,
    /// `None`: the screen's own background.
    bg: Option<Color32>,
    bold: bool,
    italic: bool,
    underline: bool,
    strike: bool,
}

/// The program's colour: its own palette change (OSC 4), ANSI via the tokens,
/// or exactly what it sent. `None` is the default fore- or background.
fn color(
    ui: &Ui,
    color: Color,
    overrides: &alacritty_terminal::term::color::Colors,
    background: bool,
) -> Option<Color32> {
    let rgb = |c: Rgb| Color32::from_rgb(c.r, c.g, c.b);
    let index = match color {
        Color::Spec(c) => return Some(rgb(c)),
        Color::Indexed(index) => usize::from(index),
        Color::Named(name) => name as usize,
    };
    if let Some(changed) = overrides[index] {
        return Some(rgb(changed));
    }
    match index {
        0..16 => Some(theme::ansi(ui.ctx(), index as u8, background)),
        16..232 => {
            let n = index - 16;
            let level = |v: usize| if v == 0 { 0 } else { (55 + 40 * v) as u8 };
            Some(Color32::from_rgb(
                level(n / 36),
                level(n / 6 % 6),
                level(n % 6),
            ))
        }
        232..256 => {
            let grey = (8 + 10 * (index - 232)) as u8;
            Some(Color32::from_gray(grey))
        }
        _ => {
            let dim = NamedColor::DimBlack as usize..=NamedColor::DimWhite as usize;
            let p = theme::palette(ui.ctx());
            dim.contains(&index).then_some(p.text_muted)
        }
    }
}

fn look(
    ui: &Ui,
    fg: Color,
    bg: Color,
    flags: Flags,
    overrides: &alacritty_terminal::term::color::Colors,
    ended: bool,
) -> Look {
    let p = theme::palette(ui.ctx());
    let mut front = color(ui, fg, overrides, false);
    let mut back = color(ui, bg, overrides, true);
    if flags.contains(Flags::INVERSE) {
        (front, back) = (Some(back.unwrap_or(p.well)), Some(front.unwrap_or(p.text)));
    }
    let dim = flags.contains(Flags::DIM);
    let mut fg = match front {
        Some(front) if dim => front.lerp_to_gamma(p.well, 0.35),
        Some(front) => front,
        None if dim => p.text_muted,
        None => p.text,
    };
    if ended {
        // What an ended shell left is read, not used: all of it recedes.
        fg = match front {
            Some(_) => fg.lerp_to_gamma(p.well, 0.45),
            None => p.text_faint,
        };
        back = back.map(|b| b.lerp_to_gamma(p.well, 0.45));
    }
    if flags.contains(Flags::HIDDEN) {
        fg = Color32::TRANSPARENT;
    }
    Look {
        fg,
        bg: back,
        bold: flags.contains(Flags::BOLD),
        italic: flags.contains(Flags::ITALIC),
        underline: flags.intersects(Flags::ALL_UNDERLINES),
        strike: flags.contains(Flags::STRIKEOUT),
    }
}

/// Glyph placement shared by a frame: every galley sits on one baseline, also
/// those from a fallback font.
struct Pen {
    top: f32,
    baseline: f32,
}

fn baseline(galley: &Galley) -> f32 {
    galley
        .rows
        .first()
        .and_then(|row| row.glyphs.first().map(|g| row.pos.y + g.pos.y))
        .unwrap_or_default()
}

impl Pen {
    fn new(ui: &Ui) -> Self {
        let m = galley(ui, "M", theme::mono(term::FONT), Color32::WHITE);
        Self {
            top: (term::LINE_H - m.size().y) / 2.0,
            baseline: baseline(&m),
        }
    }

    /// `width`: the cells the text is for. Two-cell characters come from the
    /// text face and are set larger, so they do not float in their slot.
    fn layout(&self, ui: &Ui, text: String, width: usize, look: Look) -> std::sync::Arc<Galley> {
        let size = if width > 1 {
            term::WIDE_FONT
        } else {
            term::FONT
        };
        let mut format = TextFormat::simple(theme::mono(size), look.fg);
        format.italics = look.italic;
        ui.painter()
            .layout_job(LayoutJob::single_section(text, format))
    }

    /// `at` is the top left of the first cell.
    fn put(&self, painter: &Painter, at: Pos2, galley: std::sync::Arc<Galley>, look: Look) {
        let at = at + vec2(0.0, self.top + self.baseline - baseline(&galley));
        // No bold mono face: struck twice, a pixel apart.
        if look.bold {
            painter.galley(at + vec2(0.5, 0.0), galley.clone(), look.fg);
        }
        painter.galley(at, galley, look.fg);
    }
}

/// Light box drawing and solid blocks, drawn to the cell's edges: the font's
/// glyphs stop short of the row's height, which breaks every frame a program
/// draws. `false`: not one of them.
fn shape(painter: &Painter, cell: Rect, c: char, color: Color32) -> bool {
    let stroke = Stroke::new(1.0, color);
    let mid = cell.center();
    let [left, right] = [pos2(cell.left(), mid.y), pos2(cell.right(), mid.y)];
    let [top, bottom] = [pos2(mid.x, cell.top()), pos2(mid.x, cell.bottom())];
    let arms: &[Pos2] = match c {
        '─' => &[left, right],
        '│' => &[top, bottom],
        '┌' => &[right, bottom],
        '┐' => &[left, bottom],
        '└' => &[right, top],
        '┘' => &[left, top],
        '├' => &[top, bottom, right],
        '┤' => &[top, bottom, left],
        '┬' => &[left, right, bottom],
        '┴' => &[left, right, top],
        '┼' => &[left, right, top, bottom],
        '╭' | '╮' | '╯' | '╰' => {
            let (side, end) = match c {
                '╭' => (right, bottom),
                '╮' => (left, bottom),
                '╯' => (left, top),
                _ => (right, top),
            };
            let radius = cell.width() / 2.0;
            let from = mid + (side - mid).normalized() * radius;
            let to = mid + (end - mid).normalized() * radius;
            painter.line_segment([side, from], stroke);
            painter.add(QuadraticBezierShape::from_points_stroke(
                [from, mid, to],
                false,
                Color32::TRANSPARENT,
                stroke,
            ));
            painter.line_segment([to, end], stroke);
            return true;
        }
        // Lower eighths ▁ to █, left eighths ▉ to ▏, and the two other halves.
        '▁'..='█' => {
            let eighths = f32::from((u32::from(c) - 0x2580) as u8);
            let height = cell.height() * eighths / 8.0;
            let part = Rect::from_min_max(pos2(cell.left(), cell.bottom() - height), cell.max);
            painter.rect_filled(part, 0.0, color);
            return true;
        }
        '▉'..='▏' => {
            let eighths = f32::from((0x2590 - u32::from(c)) as u8);
            let width = cell.width() * eighths / 8.0;
            let part = Rect::from_min_size(cell.min, vec2(width, cell.height()));
            painter.rect_filled(part, 0.0, color);
            return true;
        }
        '▀' => {
            painter.rect_filled(Rect::from_min_max(cell.min, right), 0.0, color);
            return true;
        }
        '▐' => {
            painter.rect_filled(Rect::from_min_max(top, cell.max), 0.0, color);
            return true;
        }
        _ => return false,
    };
    for &arm in arms {
        painter.line_segment([mid, arm], stroke);
    }
    true
}

/// A stretch of one row drawn as one galley.
struct Run {
    col: usize,
    row: usize,
    width: usize,
    text: String,
    look: Look,
}

fn flush(ui: &Ui, painter: &Painter, pen: &Pen, metrics: Metrics, run: &mut Option<Run>) {
    let Some(run) = run.take() else {
        return;
    };
    let rect = metrics.cells(run.col, run.row, run.width);
    if !run.text.trim().is_empty() {
        let galley = pen.layout(ui, run.text, 1, run.look);
        pen.put(painter, rect.min, galley, run.look);
    }
    for (on, y) in [
        (run.look.underline, rect.bottom() - 2.0),
        (run.look.strike, rect.center().y),
    ] {
        if on {
            painter.hline(rect.x_range(), y, Stroke::new(1.0, run.look.fg));
        }
    }
}

/// The grid, the selection, the composing text and the cursor. Returns where
/// the cursor is, if it is on screen.
fn paint(
    ui: &Ui,
    painter: &Painter,
    metrics: Metrics,
    terminal: &ProjectTerminal,
    preedit: Option<&str>,
    focused: bool,
) -> Option<Rect> {
    let p = theme::palette(ui.ctx());
    let ended = terminal.exit.is_some();
    let content = terminal.screen.content();
    let offset = content.display_offset as i32;
    let (cols, rows) = terminal.screen.size();
    let pen = Pen::new(ui);
    let cursor_at = content.cursor.point;
    let mut under_cursor = None;

    // Backgrounds first, so no cell covers its neighbour's glyph.
    let mut backgrounds: Vec<(Rect, Color32)> = Vec::new();
    let mut glyphs = Vec::new();
    for cell in content.display_iter {
        let Ok(row) = usize::try_from(cell.point.line.0 + offset) else {
            continue;
        };
        let col = cell.point.column.0;
        let mut look = look(ui, cell.fg, cell.bg, cell.flags, content.colors, ended);
        if content.selection.is_some_and(|s| s.contains(cell.point)) {
            look.bg = Some(p.selected);
        }
        if let Some(fill) = look.bg {
            let rect = metrics.cells(col, row, 1);
            match backgrounds.last_mut() {
                Some((last, color))
                    if *color == fill
                        && last.top() == rect.top()
                        && (last.right() - rect.left()).abs() < 0.5 =>
                {
                    last.max.x = rect.right();
                }
                _ => backgrounds.push((rect, fill)),
            }
        }
        let spacer = Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER;
        if cell.flags.intersects(spacer) {
            continue;
        }
        let width = if cell.flags.contains(Flags::WIDE_CHAR) {
            2
        } else {
            1
        };
        let mut text = String::from(if cell.c == '\t' { ' ' } else { cell.c });
        if let Some(marks) = cell.zerowidth() {
            text.extend(marks);
            // Decomposed Hangul (macOS file names) as syllables.
            text = compose_hangul(&text);
        }
        if cell.point == cursor_at {
            under_cursor = Some((text.clone(), width, look));
        }
        glyphs.push((col, row, width, text, look));
    }
    for (rect, fill) in backgrounds {
        painter.rect_filled(rect, 0.0, fill);
    }

    let mut run: Option<Run> = None;
    for (col, row, width, text, look) in glyphs {
        // Printable ASCII is exactly one cell wide in the mono face: it can
        // share a galley. Anything else is placed on its own cell.
        let plain = width == 1 && text.len() == 1 && text.is_ascii();
        let joins = run
            .as_ref()
            .is_some_and(|r| plain && r.row == row && r.col + r.width == col && r.look == look);
        if joins && let Some(run) = &mut run {
            run.text.push_str(&text);
            run.width += 1;
            continue;
        }
        flush(ui, painter, &pen, metrics, &mut run);
        let mut next = Some(Run {
            col,
            row,
            width,
            text,
            look,
        });
        if plain {
            run = next;
            continue;
        }
        if let Some(own) = &mut next
            && !own.text.trim().is_empty()
        {
            // Centred in its cells: fallback glyphs have their own widths.
            let rect = metrics.cells(col, row, width);
            let text = std::mem::take(&mut own.text);
            let mut chars = text.chars();
            if let (Some(c), None) = (chars.next(), chars.next())
                && shape(painter, rect, c, look.fg)
            {
                flush(ui, painter, &pen, metrics, &mut next);
                continue;
            }
            let galley = pen.layout(ui, text, width, look);
            let x = ((rect.width() - galley.size().x) / 2.0).max(0.0);
            pen.put(painter, rect.min + vec2(x, 0.0), galley, look);
        }
        flush(ui, painter, &pen, metrics, &mut next);
    }
    flush(ui, painter, &pen, metrics, &mut run);

    if ended {
        return None;
    }
    let row = usize::try_from(cursor_at.line.0 + offset)
        .ok()
        .filter(|&row| row < usize::from(rows))?;
    let mut col = cursor_at.column.0;
    let mut shape = content.cursor.shape;
    let mut width = under_cursor.as_ref().map_or(1, |(_, width, _)| *width);
    if let Some(preedit) = preedit {
        let cells = |c: char| c.width().unwrap_or(0).max(1);
        let total: usize = preedit.chars().map(cells).sum();
        // Near the right edge it moves left to stay readable.
        col = col.min(usize::from(cols).saturating_sub(total + 1));
        let rect = metrics.cells(col, row, total);
        painter.rect_filled(rect, 0.0, p.well);
        let plain = Look {
            fg: p.text,
            bg: None,
            bold: false,
            italic: false,
            underline: false,
            strike: false,
        };
        for c in preedit.chars() {
            let slot = metrics.cells(col, row, cells(c));
            let galley = pen.layout(ui, c.to_string(), cells(c), plain);
            let x = ((slot.width() - galley.size().x) / 2.0).max(0.0);
            pen.put(painter, slot.min + vec2(x, 0.0), galley, plain);
            col += cells(c);
        }
        painter.hline(
            rect.x_range(),
            rect.bottom() - 1.0,
            Stroke::new(1.0, p.text),
        );
        // The cursor follows the composition.
        (shape, width, under_cursor) = (CursorShape::Block, 1, None);
    }
    let cell = metrics.cells(col, row, width);
    let block = Rect::from_center_size(cell.center(), vec2(cell.width(), term::CURSOR_H));
    let outline = |painter: &Painter| {
        painter.rect_stroke(
            block,
            CornerRadius::ZERO,
            Stroke::new(1.0, p.text_muted),
            StrokeKind::Inside,
        );
    };
    match shape {
        CursorShape::Hidden => {}
        _ if !focused => outline(painter),
        CursorShape::HollowBlock => outline(painter),
        CursorShape::Block => {
            painter.rect_filled(block, 0.0, p.text);
            if let Some((text, width, mut look)) = under_cursor {
                look.fg = p.well;
                let galley = pen.layout(ui, text, width, look);
                let x = ((cell.width() - galley.size().x) / 2.0).max(0.0);
                pen.put(painter, cell.min + vec2(x, 0.0), galley, look);
            }
        }
        CursorShape::Underline => {
            let line = Rect::from_min_max(pos2(block.left(), block.bottom() - 2.0), block.max);
            painter.rect_filled(line, 0.0, p.text);
        }
        CursorShape::Beam => {
            let bar = Rect::from_min_size(block.min, Vec2::new(2.0, block.height()));
            painter.rect_filled(bar, 0.0, p.text);
        }
    }
    Some(cell)
}
