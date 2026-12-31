//! Sidebar (spec §2): "rabbit", search field + new session, sessions grouped by
//! project, 설정 at the bottom. A session row renames in place (double click) and
//! has a menu (right click, long press) to rename or delete. Also owns the flows that start here: new
//! session and add project (with trust confirmation), as borderless modals.
//! Owner: sidebar author.

use egui::{
    Align, Align2, Color32, CornerRadius, FontId, Id, Layout, Margin, Modal, Rect, Response, Role,
    ScrollArea, Sense, TextEdit, Ui, UiBuilder, WidgetInfo, pos2, text::CCursor,
    text::CCursorRange, text::LayoutJob, text::TextWrapping, text_edit::TextEditState, vec2,
};
use rabbit_protocol::{
    Availability, DesignPhase, FolderSuggestion, HarnessInfo, HarnessKind, Project, ProjectId,
    Request, SessionId, SessionStatus, SessionSummary,
};
use ultima_egui::icons;
use ultima_egui::prelude::{Button, MenuItem, Size, Spinner, SpinnerSize};
use ultima_egui::tokens::TypeStyle;

use super::add_project::{self, Browse};
use super::header::{connection_label, harness_name, touch_button};
use super::{glyph, icon_button, logo, mono, surface, text};
use crate::action::{Action, Actions};
use crate::chrome;
use crate::theme::{self, icon, layout, space};
use crate::ui_state::{Layout as ScreenLayout, SettingsTab, View};

const DIALOG_W: f32 = 360.0;
/// Project rows visible in the new-session dialog before it scrolls.
const PROJECT_LIST_H: f32 = 160.0;
const MODEL_LIST_H: f32 = 160.0;
const MENU_W: f32 = 168.0;
/// What the daemon keeps of a session's name.
const TITLE_CHARS: usize = 80;

#[derive(Debug, Default)]
pub struct SidebarState {
    /// What is typed in the search field.
    search: String,
    dialog: Option<Dialog>,
    /// The session whose row is a text field.
    rename: Option<Rename>,
    /// Give the open text field focus once.
    focus: bool,
    /// A session was requested while this one was selected: open the new one
    /// when the app selects it (the phone stays on the list otherwise).
    opening: Option<Option<SessionId>>,
}

impl SidebarState {
    /// The answer to `SuggestFolders { query }`.
    pub fn folders_arrived(&mut self, query: &str, folders: Vec<FolderSuggestion>) {
        if let Some(Dialog::AddProject { browse, .. }) = &mut self.dialog {
            browse.arrived(query, folders);
        }
    }

    /// From the settings page: the add-project dialog.
    pub fn add_project(&mut self) {
        open_add_project(self, Back::Close);
    }

    /// From the settings page: the trust question for a registered folder.
    pub fn ask_trust(&mut self, path: String) {
        self.dialog = Some(Dialog::Trust {
            path,
            back: Back::Close,
        });
    }
}

#[derive(Debug)]
struct Rename {
    session: SessionId,
    title: String,
    /// Not drawn yet: it takes focus with the whole name selected.
    fresh: bool,
}

impl Rename {
    fn of(session: &SessionSummary) -> Self {
        Self {
            session: session.id.clone(),
            title: session.title.clone(),
            fresh: true,
        }
    }
}

#[derive(Debug, Clone)]
enum Dialog {
    NewSession(Draft),
    /// Step 1: the folder. `back` is the dialog to return to.
    AddProject {
        path: String,
        back: Back,
        browse: Box<Browse>,
    },
    /// The question before a session is deleted.
    Delete {
        session: SessionId,
    },
    /// Step 2 (and for a registered, untrusted project): the trust question.
    Trust {
        path: String,
        back: Back,
    },
}

#[derive(Debug, Clone)]
enum Back {
    Close,
    NewSession(Draft),
}

impl Back {
    fn dialog(self) -> Option<Dialog> {
        match self {
            Back::Close => None,
            Back::NewSession(draft) => Some(Dialog::NewSession(draft)),
        }
    }
}

/// Choices in the new-session dialog.
#[derive(Debug, Clone)]
struct Draft {
    project: Option<ProjectId>,
    harness: HarnessKind,
    model: String,
    /// A folder was just registered: select it when it shows up (its path, and
    /// the projects known before).
    awaiting: Option<(String, Vec<ProjectId>)>,
}

impl Draft {
    /// The last values: the open session's, else the most recent session's.
    fn prefilled(view: &View) -> Self {
        let last = view
            .session()
            .or_else(|| view.store.sessions.iter().max_by_key(|s| s.updated_at));
        let harness = last
            .map(|s| s.harness)
            .filter(|&kind| view.store.harness(kind).is_some_and(ready))
            .or_else(|| {
                view.store
                    .harnesses
                    .iter()
                    .find(|h| ready(h))
                    .map(|h| h.kind)
            })
            .unwrap_or(HarnessKind::ClaudeCode);
        let project = last
            .map(|s| s.project_id.clone())
            .or_else(|| view.store.projects.first().map(|p| p.id.clone()));
        let mut draft = Self {
            project,
            harness,
            model: last.map(|s| s.model.clone()).unwrap_or_default(),
            awaiting: None,
        };
        draft.fix_model(view);
        draft
    }

    /// Keep `model` one of the chosen harness's models.
    fn fix_model(&mut self, view: &View) {
        let Some(harness) = view.store.harness(self.harness) else {
            return;
        };
        if !harness.models.iter().any(|m| m.id == self.model) {
            self.model = harness
                .models
                .first()
                .map(|m| m.id.clone())
                .unwrap_or_default();
        }
    }

    fn adopt_added_project(&mut self, view: &View) {
        let Some((path, known)) = &self.awaiting else {
            return;
        };
        let added = view
            .store
            .projects
            .iter()
            .find(|p| !known.contains(&p.id) || p.path == *path);
        if let Some(project) = added {
            self.project = Some(project.id.clone());
            self.awaiting = None;
        }
    }
}

fn ready(harness: &HarnessInfo) -> bool {
    matches!(harness.availability, Availability::Ready { .. })
}

/// Fills `ui` (240 wide, sidebar surface already painted by the shell; on the
/// phone, the whole screen).
pub fn show(ui: &mut Ui, view: &View, state: &mut SidebarState, out: &mut Actions) {
    let phone = view.layout == ScreenLayout::Phone;
    ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
    open_created(view, state, out);

    head(ui, phone);
    tools(ui, view, state, phone);

    let row_h = if phone {
        layout::TOUCH_ICON
    } else {
        layout::ROW_H
    };
    let list_h = (ui.available_height() - row_h).max(0.0);
    ui.allocate_ui_with_layout(
        vec2(ui.available_width(), list_h),
        Layout::top_down(Align::Min),
        |ui| {
            ui.set_min_height(list_h);
            ScrollArea::vertical()
                .id_salt("rabbit.sidebar.list")
                .max_height(list_h)
                .auto_shrink(false)
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                    list(ui, view, state, row_h, out);
                });
        },
    );

    let open = view.nav.settings.is_some();
    if row(ui, Row::new("설정", row_h).selected(open)).clicked() {
        let tab = (!open).then(SettingsTab::default);
        out.push(Action::ShowSettings(tab));
    }

    dialog(ui, view, state, out);
}

/// After "세션 만들기": once the app selects the new session, show it.
fn open_created(view: &View, state: &mut SidebarState, out: &mut Actions) {
    let Some(before) = &state.opening else {
        return;
    };
    if *before != view.nav.selected {
        if let Some(id) = &view.nav.selected {
            out.push(Action::SelectSession(id.clone()));
        }
        state.opening = None;
    }
}

/// The top row: the mark and "rabbit". A touch screen's is taller.
fn head(ui: &mut Ui, phone: bool) {
    let p = theme::palette(ui.ctx());
    // The mark steps past the traffic lights; beside them a narrow window's
    // head is the desktop's, not a touch screen's.
    let lights = chrome::lights(ui.ctx());
    let height = if touch(ui, phone) {
        layout::PHONE_HEADER_H
    } else {
        layout::HEADER_H
    };
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
    let left = (rect.left() + space::MD).max(ui.ctx().content_rect().left() + lights);
    let mark = Rect::from_min_size(
        pos2(left, rect.center().y - icon::COMPONENT / 2.0),
        egui::Vec2::splat(icon::COMPONENT),
    );
    logo::paint(ui, mark, p.text);
    ui.painter().text(
        pos2(mark.right() + space::SM, rect.center().y),
        Align2::LEFT_CENTER,
        "rabbit",
        theme::font(theme::text::TITLE),
        p.text,
    );
}

fn touch(ui: &Ui, phone: bool) -> bool {
    phone && chrome::lights(ui.ctx()) == 0.0
}

fn search_id() -> Id {
    Id::unique("rabbit.sidebar.search")
}

/// Under the logo: the search field and, beside it, new session.
fn tools(ui: &mut Ui, view: &View, state: &mut SidebarState, phone: bool) {
    let touch = touch(ui, phone);
    let (height, button_w) = if touch {
        (layout::TOUCH_ICON, layout::TOUCH_ICON)
    } else {
        (layout::ROW_H, layout::ICON_BUTTON)
    };
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
    // The button stands where the rows' right padding ends.
    let right = rect.right() - space::XS;
    let field = Rect::from_min_max(rect.min, pos2(right - button_w - space::XS, rect.bottom()));
    search_field(ui, field, &mut state.search);

    let mut ui = ui.new_child(
        UiBuilder::new()
            .max_rect(Rect::from_min_max(rect.min, pos2(right, rect.bottom())))
            .layout(Layout::right_to_left(Align::Center)),
    );
    let creating = matches!(state.dialog, Some(Dialog::NewSession(_)));
    let clicked = if touch {
        touch_button(&mut ui, icons::SQUARE_PEN, "새 세션", creating).clicked()
    } else {
        icon_button(&mut ui, icons::SQUARE_PEN, "새 세션", creating, true).clicked()
    };
    if clicked {
        state.dialog = Some(Dialog::NewSession(Draft::prefilled(view)));
    }
}

fn search_field(ui: &mut Ui, rect: Rect, query: &mut String) {
    let p = theme::palette(ui.ctx());
    ui.painter().rect_filled(rect, control_radius(), p.selected);
    let inner = Rect::from_min_max(
        pos2(rect.left() + space::MD, rect.top()),
        pos2(rect.right() - space::XS, rect.bottom()),
    );
    let mut row = ui.new_child(
        UiBuilder::new()
            .max_rect(inner)
            .layout(Layout::left_to_right(Align::Center)),
    );
    row.spacing_mut().item_spacing.x = space::SM;
    glyph(&mut row, icons::SEARCH, icon::LG, p.icon_muted);
    let clear = if query.is_empty() {
        0.0
    } else {
        layout::ICON_BUTTON + space::SM
    };
    let width = row.available_width() - clear;
    let input = input(
        query,
        search_id(),
        "세션 검색",
        theme::font(theme::text::BODY),
        p,
    );
    // Esc leaves the field (egui) and empties it.
    let field = row.add_sized(vec2(width, rect.height()), input);
    let escaped = field.lost_focus() && row.input(|i| i.key_pressed(egui::Key::Escape));
    let cleared =
        clear > 0.0 && icon_button(&mut row, icons::X, "검색 지우기", false, true).clicked();
    if cleared || escaped {
        query.clear();
    }
}

/// A borderless single-line input; the caller paints the surface behind it.
fn input<'a>(
    value: &'a mut String,
    id: Id,
    hint: &str,
    font: FontId,
    p: theme::Palette,
) -> TextEdit<'a> {
    // On `selected` / `raised` surfaces faint text is too weak (spec §0).
    let hint = egui::RichText::new(hint)
        .font(font.clone())
        .color(p.text_muted);
    TextEdit::singleline(value)
        .id(id)
        .frame(egui::Frame::NONE)
        .margin(Margin::ZERO)
        .font(font)
        .text_color(p.text)
        .hint_text(hint)
        .align(Align2::LEFT_CENTER)
}

/// Projects and their sessions, in server order.
fn list(ui: &mut Ui, view: &View, state: &mut SidebarState, row_h: f32, out: &mut Actions) {
    let p = theme::palette(ui.ctx());
    let query = state.search.trim().to_lowercase();
    let mut shown = 0;
    for project in &view.store.projects {
        let in_project = matches(&query, &project.name);
        let sessions: Vec<&SessionSummary> = view
            .store
            .sessions
            .iter()
            .filter(|s| s.project_id == project.id)
            .filter(|s| in_project || matches(&query, &s.title))
            .collect();
        if sessions.is_empty() && !in_project {
            continue;
        }
        shown += 1;
        ui.add_space(space::SM);
        if group_label(ui, project).clicked() {
            state.dialog = Some(Dialog::Trust {
                path: project.path.clone(),
                back: Back::Close,
            });
        }
        for session in sessions {
            if (state.rename.as_ref()).is_some_and(|r| r.session == session.id) {
                rename_row(ui, state, session, row_h, out);
                continue;
            }
            let selected =
                view.nav.settings.is_none() && view.nav.selected.as_ref() == Some(&session.id);
            let (meta, accent) = meta(view, session);
            let mut row_spec = Row::new(&session.title, row_h)
                .meta(&meta, accent)
                .selected(selected);
            // A spinner says "running" better than a word that stands still.
            if session.status == SessionStatus::Running && !accent {
                row_spec = row_spec.working();
            }
            let response = row(ui, row_spec);
            if response.clicked() {
                state.opening = None;
                out.push(Action::SelectSession(session.id.clone()));
            }
            if response.double_clicked() && view.can_act() {
                state.rename = Some(Rename::of(session));
                ui.ctx().request_repaint();
            }
            session_menu(&response, view, state, session);
        }
    }
    if shown > 0 {
        return;
    }
    ui.add_space(space::SM);
    if !query.is_empty() {
        note(ui, "찾는 세션이 없어요", theme::text::META, p.text_faint);
    } else if view.store.environment.is_none() {
        let status = connection_label(&view.store.connection);
        note(ui, status, theme::text::META, p.text_faint);
    } else if row(ui, Row::new("프로젝트 추가", row_h).icon(icons::PLUS)).clicked() {
        open_add_project(state, Back::Close);
    }
}

fn matches(query: &str, value: &str) -> bool {
    query.is_empty() || value.to_lowercase().contains(query)
}

pub(crate) fn rename_id() -> Id {
    Id::unique("rabbit.sidebar.rename")
}

/// Right click, or a long press.
fn session_menu(
    response: &Response,
    view: &View,
    state: &mut SidebarState,
    session: &SessionSummary,
) {
    let live = view.can_act();
    ultima_egui::context_menu(response, MENU_W, |ui| {
        let rename = MenuItem::new("이름 변경").icon(icons::PENCIL);
        if ui.add(rename.enabled(live)).clicked() {
            state.rename = Some(Rename::of(session));
        }
        let delete = MenuItem::new("삭제").icon(icons::TRASH_2).danger();
        if ui.add(delete.enabled(live)).clicked() {
            state.rename = None;
            state.dialog = Some(Dialog::Delete {
                session: session.id.clone(),
            });
        }
    });
}

/// The row as a text field. Enter or going elsewhere keeps the name, Esc does
/// not.
fn rename_row(
    ui: &mut Ui,
    state: &mut SidebarState,
    session: &SessionSummary,
    height: f32,
    out: &mut Actions,
) {
    let Some(rename) = &mut state.rename else {
        return;
    };
    let p = theme::palette(ui.ctx());
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
    ui.painter().rect_filled(rect, control_radius(), p.selected);
    let inner = rect.shrink2(vec2(space::MD, 0.0));
    let fresh = std::mem::take(&mut rename.fresh);
    if fresh {
        let mut edit = TextEditState::default();
        let end = CCursor::new(rename.title.chars().count());
        let all = CCursorRange::two(CCursor::new(0), end);
        edit.cursor.set_char_range(Some(all));
        edit.store(ui.ctx(), rename_id());
        ui.memory_mut(|m| m.request_focus(rename_id()));
    }
    let mut row = ui.new_child(
        UiBuilder::new()
            .max_rect(inner)
            .layout(Layout::left_to_right(Align::Center)),
    );
    let font = theme::font(theme::text::BODY);
    let field = input(&mut rename.title, rename_id(), "", font, p).char_limit(TITLE_CHARS);
    if row.add_sized(inner.size(), field).has_focus() || fresh {
        return;
    }
    let title = rename.title.trim();
    let escaped = row.input(|i| i.key_pressed(egui::Key::Escape));
    if !escaped && !title.is_empty() && title != session.title {
        out.request(Request::RenameSession {
            session_id: session.id.clone(),
            title: title.to_owned(),
        });
    }
    state.rename = None;
}

/// Deleting cannot be undone, so ask once.
fn delete(ui: &mut Ui, view: &View, id: &SessionId, out: &mut Actions) -> Next {
    let p = theme::palette(ui.ctx());
    // Gone meanwhile: deleted from another device.
    let Some(session) = view.store.session(id) else {
        return Next::Go(None);
    };
    let mut next = Next::Stay;
    if title_row(ui, "세션을 삭제할까요?") {
        next = Next::Go(None);
    }
    ui.add_space(space::SM);
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), space::XL), Sense::hover());
    let font = theme::font(theme::text::BODY);
    let width = rect.width() - 2.0 * space::MD;
    let name = galley(ui, &session.title, font, p.text, width);
    let at = pos2(
        rect.left() + space::MD,
        rect.center().y - name.size().y / 2.0,
    );
    ui.painter().galley(at, name, p.text);
    let running = matches!(
        session.status,
        SessionStatus::Running | SessionStatus::AwaitingUser
    );
    let lines = [
        Some("대화 기록이 rabbit에서 지워지고 되돌릴 수 없어요."),
        Some("프로젝트 파일은 그대로 남아요."),
        running.then_some("실행 중인 작업은 중단돼요."),
    ];
    for line in lines.into_iter().flatten() {
        note(ui, line, theme::text::META, p.text_muted);
    }
    footer(ui, |ui| {
        if button(ui, Button::new("삭제").danger().enabled(view.can_act())) {
            out.request(Request::DeleteSession {
                session_id: id.clone(),
            });
            next = Next::Go(None);
        }
        if button(ui, Button::new("취소").ghost()) {
            next = Next::Go(None);
        }
    });
    next
}

/// 11 Medium project name; an untrusted folder says so and asks on click.
fn group_label(ui: &mut Ui, project: &Project) -> Response {
    let p = theme::palette(ui.ctx());
    let sense = if project.trusted {
        Sense::hover()
    } else {
        Sense::click()
    };
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), space::XL), sense);
    let pos = pos2(rect.left() + space::MD, rect.center().y);
    let name = ui.painter().text(
        pos,
        Align2::LEFT_CENTER,
        &project.name,
        theme::font(theme::text::LABEL),
        p.text_faint,
    );
    if project.trusted {
        return response;
    }
    ui.painter().text(
        pos2(name.right() + space::SM, rect.center().y),
        Align2::LEFT_CENTER,
        "신뢰 필요",
        theme::font(theme::text::META),
        p.text_muted,
    );
    response.widget_info(|| {
        WidgetInfo::labeled(Role::Button, true, format!("{} 신뢰 필요", project.name))
    });
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// A line of text aligned with the row titles.
pub(super) fn note(ui: &mut Ui, s: &str, style: TypeStyle, color: Color32) {
    ui.horizontal(|ui| {
        ui.add_space(space::MD);
        text(ui, s, style, color);
    });
}

/// Status next to a session title; `true` = accent ("needs you").
pub fn meta(view: &View, session: &SessionSummary) -> (String, bool) {
    match (&session.status, session.design.phase) {
        (SessionStatus::AwaitingUser, _) => ("승인 대기".into(), true),
        (_, DesignPhase::AwaitingApproval) => ("시안 검토".into(), true),
        (SessionStatus::Running, _) => ("실행 중".into(), false),
        (SessionStatus::Error { .. }, _) => ("오류".into(), false),
        (SessionStatus::Idle, _) => (view.clock.day(session.updated_at), false),
    }
}

/// One list row (sidebar sessions and dialog choices): title with its meta
/// right next to it, on an 8-radius fill when selected.
pub(super) struct Row<'a> {
    title: &'a str,
    meta: &'a str,
    accent: bool,
    selected: bool,
    enabled: bool,
    height: f32,
    /// Leading glyph column; `Some(None)` keeps the column empty.
    icon: Option<Option<char>>,
    /// A spinner leads and the meta is only spoken.
    working: bool,
}

impl<'a> Row<'a> {
    pub(super) fn new(title: &'a str, height: f32) -> Self {
        Self {
            title,
            meta: "",
            accent: false,
            selected: false,
            enabled: true,
            height,
            icon: None,
            working: false,
        }
    }

    fn working(mut self) -> Self {
        self.working = true;
        self
    }

    pub(super) fn meta(mut self, meta: &'a str, accent: bool) -> Self {
        self.meta = meta;
        self.accent = accent;
        self
    }

    fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    pub(super) fn icon(mut self, icon: char) -> Self {
        self.icon = Some(Some(icon));
        self
    }

    /// A choice in a dialog: check when chosen, else the same space empty.
    fn choice(mut self, chosen: bool) -> Self {
        self.selected = chosen;
        self.icon = Some(chosen.then_some(icons::CHECK));
        self
    }
}

fn control_radius() -> CornerRadius {
    CornerRadius::same(theme::radius::CONTROL as u8)
}

pub(super) fn row(ui: &mut Ui, spec: Row<'_>) -> Response {
    let p = theme::palette(ui.ctx());
    let sense = if spec.enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), spec.height), sense);
    response.widget_info(|| {
        let label = format!("{} {}", spec.title, spec.meta);
        WidgetInfo::selected(Role::Button, spec.enabled, spec.selected, label.trim())
    });
    if !ui.is_rect_visible(rect) {
        return response;
    }
    let fill = if spec.selected {
        p.selected
    } else if spec.enabled && response.hovered() {
        p.hover
    } else {
        Color32::TRANSPARENT
    };
    let painter = ui.painter();
    painter.rect_filled(rect, control_radius(), fill);

    let y = rect.center().y;
    let mut x = rect.left() + space::MD;
    let right = rect.right() - space::MD;
    if spec.working {
        let at = Rect::from_center_size(pos2(x + icon::LG / 2.0, y), egui::Vec2::splat(16.0));
        let mut child = ui.new_child(UiBuilder::new().max_rect(at));
        child.add(Spinner::new().size(SpinnerSize::Sm));
        x += icon::LG + space::SM;
    }
    let painter = ui.painter();
    if let Some(glyph) = spec.icon {
        if let Some(glyph) = glyph {
            painter.text(
                pos2(x, y),
                Align2::LEFT_CENTER,
                glyph,
                theme::icon_font(icon::LG),
                p.icon,
            );
        }
        x += icon::LG + space::SM;
    }
    let meta_color = match (spec.accent, spec.selected) {
        (true, _) => p.accent,
        (false, true) => p.text_muted,
        (false, false) => p.text_faint,
    };
    // The meta keeps its place; a long title is cut with "…".
    let meta = (!spec.meta.is_empty() && !spec.working).then(|| {
        galley(
            ui,
            spec.meta,
            theme::font(theme::text::META),
            meta_color,
            (right - x) * 0.6,
        )
    });
    let meta_w = meta.as_ref().map_or(0.0, |g| g.size().x + space::SM);
    let title_color = if spec.enabled { p.text } else { p.text_faint };
    let title = galley(
        ui,
        spec.title,
        theme::font(theme::text::BODY),
        title_color,
        right - x - meta_w,
    );
    let title_w = title.size().x;
    let painter = ui.painter();
    painter.galley(pos2(x, y - title.size().y / 2.0), title, title_color);
    if let Some(meta) = meta {
        let pos = pos2(x + title_w + space::SM, y - meta.size().y / 2.0);
        painter.galley(pos, meta, meta_color);
    }
    if spec.enabled {
        response.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        response
    }
}

/// One line, cut with "…" at `width`.
fn galley(
    ui: &Ui,
    text: &str,
    font: FontId,
    color: Color32,
    width: f32,
) -> std::sync::Arc<egui::Galley> {
    let mut job = LayoutJob::simple_singleline(text.to_owned(), font, color);
    job.wrap = TextWrapping::truncate_at_width(width.max(0.0));
    ui.painter().layout_job(job)
}

fn open_add_project(state: &mut SidebarState, back: Back) {
    state.dialog = Some(Dialog::AddProject {
        path: String::new(),
        back,
        browse: Box::default(),
    });
    state.focus = true;
}

/// What a dialog decided this frame.
enum Next {
    Stay,
    Go(Option<Dialog>),
}

/// The open dialog, if any. Also drawn by the shell when the sidebar is not.
pub fn dialog(ui: &mut Ui, view: &View, state: &mut SidebarState, out: &mut Actions) {
    let Some(mut current) = state.dialog.take() else {
        return;
    };
    let ctx = ui.ctx().clone();
    let p = theme::palette(&ctx);
    let adding = matches!(current, Dialog::AddProject { .. });
    let wanted = if adding { add_project::WIDTH } else { DIALOG_W };
    let width = wanted.min(ctx.content_rect().width() - 2.0 * space::LG);
    // Like the sidebar: row fills start at 8, all text at 8 + 12.
    let side = if adding { space::MD } else { space::SM };
    let pad = Margin::symmetric(side as i8, space::MD as i8);
    let frame = surface(p.float, theme::radius::CARD, pad)
        .shadow(ultima_egui::shadow(ultima_egui::tokens::shadow::S600));
    // Esc or a click outside closes; from a sub-step it goes back.
    let back = match &current {
        Dialog::AddProject { back, .. } | Dialog::Trust { back, .. } => back.clone().dialog(),
        _ => None,
    };
    let id = Id::unique("rabbit.sidebar.dialog");
    let mut area = Modal::default_area(id);
    if adding {
        let top = ((ctx.content_rect().height() - add_project::TALL) / 2.0).max(space::LG);
        area = area.anchor(Align2::CENTER_TOP, vec2(0.0, top));
    }
    let modal = Modal::new(id)
        .area(area)
        .frame(frame)
        .backdrop_color(ultima_egui::fade(
            ultima_egui::col(ultima_egui::colors(&ctx).bg_overlay),
            0.6,
        ))
        .show(&ctx, |ui| {
            ui.set_width(width - 2.0 * side);
            // The modal's area starts 400 high; let tall dialogs use the window.
            ui.set_max_height(ui.ctx().content_rect().height() - 2.0 * layout::HEADER_H);
            ui.spacing_mut().item_spacing = vec2(space::SM, 0.0);
            match &mut current {
                Dialog::NewSession(draft) => new_session(ui, view, state, draft, out),
                Dialog::AddProject { path, back, browse } => {
                    let focus = &mut state.focus;
                    match add_project::show(ui, view, focus, path, browse, out) {
                        add_project::Outcome::Stay => Next::Stay,
                        add_project::Outcome::Back => Next::Go(back.clone().dialog()),
                        add_project::Outcome::Pick(path) => Next::Go(Some(Dialog::Trust {
                            path,
                            back: back.clone(),
                        })),
                    }
                }
                Dialog::Delete { session } => delete(ui, view, session, out),
                Dialog::Trust { path, back } => trust(ui, view, path, back, out),
            }
        });
    let on_title_row = chrome::gestures(&ctx, &modal.backdrop_response);
    let close = !on_title_row && modal.should_close();
    state.dialog = match modal.inner {
        Next::Go(next) => next,
        // A row inside opened another dialog.
        Next::Stay if state.dialog.is_some() => state.dialog.take(),
        Next::Stay if close => back,
        Next::Stay => Some(current),
    };
}

/// Title and close button. `true` when closed.
fn title_row(ui: &mut Ui, title: &str) -> bool {
    let p = theme::palette(ui.ctx());
    let mut close = false;
    ui.horizontal(|ui| {
        ui.set_height(layout::ICON_BUTTON);
        ui.add_space(space::MD);
        text(ui, title, theme::text::TITLE, p.text);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            close = icon_button(ui, icons::X, "닫기", false, true).clicked();
        });
    });
    close
}

pub(super) fn section(ui: &mut Ui, label: &str) {
    let p = theme::palette(ui.ctx());
    ui.add_space(space::MD);
    note(ui, label, theme::text::LABEL, p.text_faint);
    ui.add_space(space::XS);
}

/// Buttons at the bottom right.
fn footer(ui: &mut Ui, buttons: impl FnOnce(&mut Ui)) {
    ui.add_space(space::LG);
    ui.allocate_ui_with_layout(
        vec2(ui.available_width(), layout::BUTTON_SM_H),
        Layout::right_to_left(Align::Center),
        buttons,
    );
}

fn button(ui: &mut Ui, button: Button) -> bool {
    ui.add(button.size(Size::Sm)).clicked()
}

fn new_session(
    ui: &mut Ui,
    view: &View,
    state: &mut SidebarState,
    draft: &mut Draft,
    out: &mut Actions,
) -> Next {
    let p = theme::palette(ui.ctx());
    draft.adopt_added_project(view);
    let mut next = Next::Stay;
    if title_row(ui, "새 세션") {
        next = Next::Go(None);
    }

    section(ui, "프로젝트");
    ScrollArea::vertical()
        .id_salt("rabbit.newsession.projects")
        .max_height(PROJECT_LIST_H)
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
            for project in &view.store.projects {
                let chosen = draft.project.as_ref() == Some(&project.id);
                let note = if project.trusted { "" } else { "신뢰 필요" };
                let spec = Row::new(&project.name, layout::ROW_H)
                    .meta(note, false)
                    .choice(chosen);
                if row(ui, spec).on_hover_text(&project.path).clicked() {
                    draft.project = Some(project.id.clone());
                }
            }
        });
    if row(
        ui,
        Row::new("프로젝트 추가…", layout::ROW_H).icon(icons::PLUS),
    )
    .clicked()
    {
        open_add_project(state, Back::NewSession(draft.clone()));
    }

    section(ui, "하네스");
    for harness in &view.store.harnesses {
        let status = availability(&harness.availability);
        let spec = Row::new(harness_name(harness.kind), layout::ROW_H)
            .meta(&status, false)
            .choice(draft.harness == harness.kind)
            .enabled(ready(harness));
        if row(ui, spec).clicked() {
            draft.harness = harness.kind;
            draft.fix_model(view);
        }
    }

    let harness = view.store.harness(draft.harness);
    section(ui, "모델");
    // OpenCode can list dozens.
    ScrollArea::vertical()
        .id_salt("rabbit.newsession.models")
        .max_height(MODEL_LIST_H)
        .show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(space::XS, space::XS);
                for model in harness.map(|h| h.models.as_slice()).unwrap_or_default() {
                    let chosen = draft.model == model.id;
                    if segment(ui, &model.display_name, chosen).clicked() {
                        draft.model.clone_from(&model.id);
                    }
                }
            });
        });

    let project = draft.project.as_ref().and_then(|id| view.store.project(id));
    let usable = harness.is_some_and(ready) && !draft.model.is_empty();
    if !view.can_act() {
        ui.add_space(space::MD);
        let why = "서버에 연결되면 만들 수 있어요";
        note(ui, why, theme::text::META, p.text_muted);
    }
    footer(ui, |ui| {
        match project {
            Some(project) if !project.trusted => {
                if button(ui, Button::new("신뢰 확인").enabled(view.can_act())) {
                    next = Next::Go(Some(Dialog::Trust {
                        path: project.path.clone(),
                        back: Back::NewSession(draft.clone()),
                    }));
                }
            }
            _ => {
                let enabled = view.can_act() && usable && project.is_some();
                if button(ui, Button::new("세션 만들기").enabled(enabled))
                    && let Some(project) = project
                {
                    out.request(Request::CreateSession {
                        project_id: project.id.clone(),
                        harness: draft.harness,
                        model: draft.model.clone(),
                    });
                    state.opening = Some(view.nav.selected.clone());
                    next = Next::Go(None);
                }
            }
        }
        if button(ui, Button::new("취소").ghost()) {
            next = Next::Go(None);
        }
    });
    next
}

/// Mode-segment look (spec §6): 28 high, selected = surface-3.
pub(super) fn segment(ui: &mut Ui, label: &str, selected: bool) -> Response {
    let p = theme::palette(ui.ctx());
    let color = if selected { p.text } else { p.text_muted };
    let galley = ui.painter().layout_no_wrap(
        label.to_owned(),
        theme::font(theme::text::BODY_STRONG),
        color,
    );
    let size = vec2(galley.size().x + 2.0 * space::MD, layout::SEGMENT_H);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    response.widget_info(|| WidgetInfo::selected(Role::Button, true, selected, label));
    let fill = if selected {
        p.raised
    } else if response.hovered() {
        ultima_egui::hover_fill(ui)
    } else {
        Color32::TRANSPARENT
    };
    ui.painter().rect_filled(rect, control_radius(), fill);
    ui.painter()
        .galley(rect.center() - galley.size() / 2.0, galley, color);
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

pub(super) fn availability(availability: &Availability) -> String {
    match availability {
        Availability::Ready { version } => version.clone(),
        Availability::LoginRequired { .. } => "터미널에서 로그인 필요".into(),
        Availability::NotInstalled => "설치 안 됨".into(),
        Availability::Error { message } => format!("확인 실패: {message}"),
    }
}

/// FR-01: a harness runs the folder's hooks and MCP config, so ask first.
fn trust(ui: &mut Ui, view: &View, path: &str, back: &Back, out: &mut Actions) -> Next {
    let p = theme::palette(ui.ctx());
    let mut next = Next::Stay;
    if title_row(ui, "이 폴더를 신뢰할까요?") {
        next = Next::Go(back.clone().dialog());
    }
    ui.add_space(space::SM);
    ui.horizontal(|ui| {
        ui.add_space(space::MD);
        mono(ui, path, theme::text::MONO_MD, p.text);
    });
    ui.add_space(space::SM);
    for line in [
        "세션을 열면 이 폴더의 훅과 MCP 설정이 확인 없이 실행돼요.",
        "신뢰하지 않으면 목록에만 남고 세션은 만들 수 없어요.",
    ] {
        note(ui, line, theme::text::META, p.text_muted);
    }
    let registered = view
        .store
        .projects
        .iter()
        .any(|project| project.path == path);
    let mut decide = None;
    footer(ui, |ui| {
        let live = view.can_act();
        if button(ui, Button::new("신뢰하고 추가").enabled(live)) {
            decide = Some(true);
        }
        if !registered && button(ui, Button::new("신뢰 없이 추가").soft().enabled(live)) {
            decide = Some(false);
        }
        if button(ui, Button::new("취소").ghost()) {
            next = Next::Go(back.clone().dialog());
        }
    });
    if let Some(trusted) = decide {
        out.request(Request::AddProject {
            path: path.to_owned(),
            trusted,
        });
        let mut back = back.clone();
        if let Back::NewSession(draft) = &mut back {
            let known = view.store.projects.iter().map(|p| p.id.clone()).collect();
            draft.awaiting = Some((path.to_owned(), known));
        }
        next = Next::Go(back.dialog());
    }
    next
}

/// Name and value on one 24 line, the value right next to the name column.
pub(super) fn pair(ui: &mut Ui, name: &str, value: &str) {
    let p = theme::palette(ui.ctx());
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), space::XL), Sense::hover());
    let y = rect.center().y;
    let left = rect.left() + space::MD;
    let name = galley(ui, name, theme::font(theme::text::BODY), p.text, 120.0);
    let x = left + name.size().x + space::SM;
    let value_galley = galley(
        ui,
        value,
        theme::font(theme::text::META),
        p.text_faint,
        rect.right() - space::MD - x,
    );
    let painter = ui.painter();
    painter.galley(pos2(left, y - name.size().y / 2.0), name, p.text);
    painter.galley(
        pos2(x, y - value_galley.size().y / 2.0),
        value_galley,
        p.text_faint,
    );
    response.on_hover_text(value);
}

/// A settings project line that does nothing on click.
pub(super) fn plain_row(ui: &mut Ui, name: &str, note: &str) -> Response {
    let p = theme::palette(ui.ctx());
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), layout::ROW_H), Sense::hover());
    let y = rect.center().y;
    let name = galley(
        ui,
        name,
        theme::font(theme::text::BODY),
        p.text,
        rect.width() * 0.5,
    );
    let x = rect.left() + space::MD + name.size().x + space::SM;
    let note = galley(
        ui,
        note,
        theme::font(theme::text::META),
        p.text_faint,
        rect.right() - space::MD - x,
    );
    let painter = ui.painter();
    painter.galley(
        pos2(rect.left() + space::MD, y - name.size().y / 2.0),
        name,
        p.text,
    );
    painter.galley(pos2(x, y - note.size().y / 2.0), note, p.text_faint);
    response
}

#[cfg(test)]
mod tests {
    use egui_kittest::{Harness, kittest::Queryable};

    use super::*;
    use crate::fixtures::{self, Fixture};

    struct Screen {
        fixture: Fixture,
        state: SidebarState,
        sent: Vec<Action>,
    }

    fn screen(fixture: Fixture) -> Harness<'static, Screen> {
        let mut first = true;
        let state = Screen {
            fixture,
            state: SidebarState::default(),
            sent: Vec::new(),
        };
        let mut harness = Harness::builder()
            .with_size(vec2(720.0, 720.0))
            // Two clicks of a double click are a few frames apart.
            .with_step_dt(1.0 / 60.0)
            .build_ui_state(
                move |ui, screen: &mut Screen| {
                    if std::mem::take(&mut first) {
                        ultima_egui::install(ui.ctx());
                    }
                    let view = View {
                        store: &screen.fixture.store,
                        nav: &screen.fixture.ui.nav,
                        keys: &[],
                        clock: screen.fixture.clock,
                        layout: ScreenLayout::Desktop,
                    };
                    let mut out = Actions::default();
                    let column = Rect::from_min_size(ui.max_rect().min, vec2(224.0, 700.0));
                    let mut column = ui.new_child(UiBuilder::new().max_rect(column));
                    show(&mut column, &view, &mut screen.state, &mut out);
                    screen.sent.extend(out.0);
                },
                state,
            );
        harness.run_steps(3);
        harness
    }

    fn click(harness: &mut Harness<'static, Screen>, label: &str) {
        harness.get_by_label(label).click();
        harness.run_steps(3);
    }

    #[test]
    fn new_session_sends_the_prefilled_choices() {
        let mut h = screen(fixtures::session());
        click(&mut h, "새 세션");
        click(&mut h, "세션 만들기");
        let want = Action::Request(Request::CreateSession {
            project_id: "p-api".into(),
            harness: HarnessKind::ClaudeCode,
            model: "opus".into(),
        });
        assert_eq!(h.state().sent, [want]);
        assert!(h.state().state.dialog.is_none());
    }

    /// What was sent, without the folder lookups made while typing.
    fn changes(h: &Harness<'static, Screen>) -> Vec<Action> {
        let lookup = |a: &&Action| !matches!(a, Action::Request(Request::SuggestFolders { .. }));
        h.state().sent.iter().filter(lookup).cloned().collect()
    }

    #[test]
    fn a_suggested_folder_goes_straight_to_trust() {
        let mut h = screen(fixtures::session());
        click(&mut h, "새 세션");
        click(&mut h, "프로젝트 추가…");
        let asked = Action::Request(Request::SuggestFolders {
            query: String::new(),
        });
        assert_eq!(h.state().sent, [asked]);
        let folder = FolderSuggestion {
            path: "/Users/me/blog".into(),
            name: "blog".into(),
            git: true,
        };
        h.state_mut().state.folders_arrived("", vec![folder]);
        h.run_steps(3);
        click(&mut h, "blog /Users/me/blog");
        click(&mut h, "신뢰하고 추가");
        let want = Action::Request(Request::AddProject {
            path: "/Users/me/blog".into(),
            trusted: true,
        });
        assert_eq!(changes(&h), [want]);
    }

    #[test]
    fn adding_a_folder_asks_for_trust_first() {
        let mut h = screen(fixtures::session());
        click(&mut h, "새 세션");
        click(&mut h, "프로젝트 추가…");
        // The path field has focus.
        h.event(egui::Event::Text("/Users/me/new".into()));
        h.run_steps(3);
        click(&mut h, "다음");
        assert!(changes(&h).is_empty(), "nothing before the answer");
        click(&mut h, "신뢰하고 추가");
        let want = Action::Request(Request::AddProject {
            path: "/Users/me/new".into(),
            trusted: true,
        });
        assert_eq!(changes(&h), [want]);
        assert!(matches!(
            h.state().state.dialog,
            Some(Dialog::NewSession(_))
        ));
    }

    #[test]
    fn an_untrusted_project_can_be_trusted_from_its_name() {
        let mut fixture = fixtures::session();
        fixture.store.projects[2].trusted = false;
        let mut h = screen(fixture);
        click(&mut h, "dotfiles 신뢰 필요");
        click(&mut h, "신뢰하고 추가");
        let want = Action::Request(Request::AddProject {
            path: "/Users/me/dotfiles".into(),
            trusted: true,
        });
        assert_eq!(h.state().sent, [want]);
    }

    #[test]
    fn search_filters_and_rows_select() {
        let mut h = screen(fixtures::session());
        h.ctx.memory_mut(|m| m.request_focus(search_id()));
        h.run_steps(3);
        h.event(egui::Event::Text("웹훅".into()));
        h.run_steps(3);
        assert!(h.query_by_label_contains("로그인 라벨 수정").is_none());
        click(&mut h, "웹훅 서명 검증 실행 중");
        assert_eq!(h.state().sent, [Action::SelectSession("s-hook".into())]);
    }

    #[test]
    fn the_search_is_emptied_by_its_button_and_by_escape() {
        let mut h = screen(fixtures::session());
        for clear in [true, false] {
            h.ctx.memory_mut(|m| m.request_focus(search_id()));
            h.run_steps(3);
            h.event(egui::Event::Text("웹훅".into()));
            h.run_steps(3);
            assert!(h.query_by_label_contains("로그인 라벨 수정").is_none());
            if clear {
                click(&mut h, "검색 지우기");
            } else {
                h.key_press(egui::Key::Escape);
                h.run_steps(3);
            }
            assert!(h.query_by_label_contains("로그인 라벨 수정").is_some());
            assert!(h.query_by_label("검색 지우기").is_none());
        }
    }

    fn double_click(h: &mut Harness<'static, Screen>, label: &str) {
        // Or an earlier click would make this a triple click.
        h.run_steps(60);
        let at = h.get_by_label(label).rect().center();
        h.event(egui::Event::PointerMoved(at));
        for pressed in [true, false, true, false] {
            h.event(egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            });
            h.step();
        }
        h.run_steps(3);
    }

    fn renamed(h: &Harness<'static, Screen>) -> Vec<String> {
        let title = |a: &Action| match a {
            Action::Request(Request::RenameSession { title, .. }) => Some(title.clone()),
            _ => None,
        };
        h.state().sent.iter().filter_map(title).collect()
    }

    #[test]
    fn a_double_click_renames_in_place() {
        let mut h = screen(fixtures::session());
        let row = "웹훅 서명 검증 실행 중";
        // Typing replaces the whole name; Esc leaves it as it was.
        for keep in [false, true] {
            double_click(&mut h, row);
            h.event(egui::Event::Text("새 이름".into()));
            h.run_steps(3);
            h.key_press(if keep {
                egui::Key::Enter
            } else {
                egui::Key::Escape
            });
            h.run_steps(3);
            assert!(h.query_by_label(row).is_some());
        }
        assert_eq!(renamed(&h), ["새 이름"]);
    }

    #[test]
    fn leaving_the_name_alone_sends_nothing() {
        let mut h = screen(fixtures::session());
        double_click(&mut h, "웹훅 서명 검증 실행 중");
        h.key_press(egui::Key::Enter);
        h.run_steps(3);
        assert!(renamed(&h).is_empty());
        assert!(h.state().state.rename.is_none());
    }

    #[test]
    fn the_row_menu_renames_and_deletes() {
        let mut h = screen(fixtures::session());
        let row = "웹훅 서명 검증 실행 중";
        h.get_by_label(row).click_secondary();
        h.run_steps(3);
        click(&mut h, "이름 변경");
        h.event(egui::Event::Text("훅".into()));
        h.run_steps(3);
        click(&mut h, "설정");
        assert_eq!(renamed(&h), ["훅"], "going elsewhere keeps the name");

        for confirm in ["취소", "삭제"] {
            h.get_by_label(row).click_secondary();
            h.run_steps(3);
            click(&mut h, "삭제");
            assert!(h.query_by_label("세션을 삭제할까요?").is_some());
            click(&mut h, confirm);
            assert!(h.state().state.dialog.is_none());
        }
        let deleted = |a: &&Action| matches!(a, Action::Request(Request::DeleteSession { .. }));
        assert_eq!(h.state().sent.iter().filter(deleted).count(), 1);
    }

    #[test]
    fn the_settings_row_opens_the_page() {
        let mut h = screen(fixtures::session());
        click(&mut h, "설정");
        let want = Action::ShowSettings(Some(SettingsTab::Harnesses));
        assert_eq!(h.state().sent, [want]);
    }
}
