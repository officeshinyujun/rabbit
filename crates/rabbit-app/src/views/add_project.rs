//! The "프로젝트 추가" dialog: a path field with folders to pick under it
//! (recommendations, completion of a typed path, or a search by name).
//! Figma: rabbit › "프로젝트 추가 다이얼로그 시안".

use egui::{
    Align, Align2, Color32, CornerRadius, Id, Key, Layout, Rect, Response, Role, Sense,
    TextBuffer, TextEdit, Ui, UiBuilder, WidgetInfo, pos2,
    text::{CCursor, CCursorRange, LayoutJob, TextFormat, TextWrapping},
    text_edit::TextEditState,
    vec2,
};
use rabbit_protocol::{FolderSuggestion, Request, compose_hangul};
use ultima_egui::icons;
use ultima_egui::prelude::{Button, Size};

use super::{glyph, icon_button, text};
use crate::action::Actions;
use crate::keys::KeyIntent;
use crate::theme::{self, icon, layout, space};
use crate::ui_state::View;

pub const WIDTH: f32 = 480.0;
/// Height with six recommendations: where the top edge is pinned from, so the
/// field does not move as the list below it grows and shrinks.
pub const TALL: f32 = 380.0;

#[derive(Debug, Clone, Default)]
pub struct Browse {
    /// The last query sent; only its answer is taken.
    asked: Option<String>,
    /// The list on screen and the query it answers.
    got: Option<(String, Vec<FolderSuggestion>)>,
    selected: Option<usize>,
}

impl Browse {
    pub fn arrived(&mut self, query: &str, folders: Vec<FolderSuggestion>) {
        if self.asked.as_deref() != Some(query) {
            return;
        }
        let tail = tail(query);
        // A name being typed points at its best match; an empty field or a
        // path ending in "/" points at nothing, so Enter takes what is typed.
        self.selected = (!tail.is_empty() && !folders.is_empty()).then(|| {
            let exact = folders.iter().position(|f| f.name == compose_hangul(tail));
            exact.unwrap_or(0)
        });
        self.got = Some((query.to_owned(), folders));
    }
}

/// What the dialog decided this frame.
pub enum Outcome {
    Stay,
    /// Close, or back to the dialog it came from.
    Back,
    /// Ask about trusting this folder (an absolute path).
    Pick(String),
}

pub fn path_id() -> Id {
    Id::unique("rabbit.addproject.path")
}

fn home() -> String {
    std::env::var("HOME").unwrap_or_default()
}

/// A path as shown: the home folder as `~`.
pub(crate) fn short(path: &str) -> String {
    let home = home();
    let rest = path.strip_prefix(&home).filter(|_| !home.is_empty());
    match rest {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => {
            compose_hangul(&format!("~{rest}"))
        }
        _ => compose_hangul(path),
    }
}

fn is_path(query: &str) -> bool {
    query == "~" || query.starts_with("~/") || query.starts_with('/')
}

/// The typed path as the absolute one the daemon wants.
fn absolute(query: &str) -> String {
    let full = match query.strip_prefix('~') {
        // In a browser the home folder is unknown: leave `~` for the daemon
        // to refuse rather than name another folder.
        Some(rest) if !home().is_empty() => format!("{}{rest}", home()),
        _ => query.to_owned(),
    };
    match full.trim_end_matches('/') {
        "" => "/".to_owned(),
        trimmed => trimmed.to_owned(),
    }
}

/// The part of `query` the list is filtered by.
fn tail(query: &str) -> &str {
    if is_path(query) {
        query.rsplit_once('/').map_or("", |(_, tail)| tail)
    } else {
        query.trim_end()
    }
}

fn parent(query: &str) -> &str {
    match query.rsplit_once('/') {
        Some(("", _)) | None => "/",
        Some((parent, _)) => parent,
    }
}

pub fn show(
    ui: &mut Ui,
    view: &View,
    focus: &mut bool,
    path: &mut String,
    browse: &mut Browse,
    out: &mut Actions,
) -> Outcome {
    let p = theme::palette(ui.ctx());
    let mut outcome = Outcome::Stay;
    ui.spacing_mut().item_spacing = vec2(0.0, 0.0);

    ui.horizontal(|ui| {
        ui.set_height(layout::ICON_BUTTON);
        ui.add_space(space::XS);
        text(ui, "프로젝트 추가", theme::text::TITLE, p.text);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if icon_button(ui, icons::X, "닫기", false, true).clicked() {
                outcome = Outcome::Back;
            }
        });
    });

    ui.add_space(space::MD);
    let machine = view
        .store
        .environment
        .as_ref()
        .map_or("서버", |e| e.name.as_str());
    let machine = if machine == "this Mac" {
        "이 Mac"
    } else {
        machine
    };
    label_line(ui, &format!("{machine}의 폴더"), "");
    ui.add_space(space::SM);
    let field = path_field(ui, path);
    if std::mem::take(focus) && !field.has_focus() {
        field.request_focus();
    }

    // Keys first, so a path they fill in is asked about in this frame.
    let mut filled = false;
    let query = path.trim_start().to_owned();
    if let Some((answered, folders)) = &browse.got {
        let current = *answered == query;
        let count = folders.len();
        if current && count > 0 {
            if view.has_key(KeyIntent::FolderDown) {
                let next = browse.selected.map_or(0, |i| (i + 1) % count);
                browse.selected = Some(next);
            }
            if view.has_key(KeyIntent::FolderUp) {
                let next = browse.selected.map_or(count - 1, |i| (i + count - 1) % count);
                browse.selected = Some(next);
            }
            if view.has_key(KeyIntent::FolderOpen) {
                let folder = &folders[browse.selected.unwrap_or(0)];
                *path = format!("{}/", short(&folder.path));
                filled = true;
            }
        }
    }
    if view.has_key(KeyIntent::FolderAccept) && !filled {
        if let Some(target) = target(browse, &query) {
            outcome = Outcome::Pick(target);
        } else if let Some(up) = back_from_no_match(browse, &query) {
            *path = up;
            filled = true;
        }
    }

    ask(view, path, browse, out);

    if let Some((answered, folders)) = &browse.got {
        ui.add_space(space::MD);
        let count = if folders.is_empty() {
            String::new()
        } else {
            format!("{}개", folders.len())
        };
        if answered.is_empty() {
            label_line(ui, "추천", "이 Mac의 프로젝트 · 최근 수정순");
        } else if is_path(answered) {
            label_line(ui, &format!("{} 안", compose_hangul(parent(answered))), &count);
        } else {
            label_line(ui, "검색", &count);
        }
        ui.add_space(space::XS);

        for (i, folder) in folders.iter().enumerate() {
            let selected = browse.selected == Some(i) && *answered == path.trim_start();
            if folder_row(ui, folder, answered, selected).clicked() {
                outcome = Outcome::Pick(folder.path.clone());
            }
        }
        if folders.is_empty() {
            let tail = compose_hangul(tail(answered));
            let message = if answered.is_empty() {
                "추천할 프로젝트를 찾지 못했어요".to_owned()
            } else if tail.is_empty() {
                "안에 폴더가 없어요".to_owned()
            } else if is_path(answered) {
                format!("\"{tail}\"로 시작하는 폴더가 없어요")
            } else {
                format!("\"{tail}\"이(가) 들어간 프로젝트가 없어요")
            };
            line_row(ui, icons::SEARCH_X, &message);
            if let Some(up) = back_from_no_match(browse, answered) {
                let label = if up.is_empty() {
                    "추천에서 고르기".to_owned()
                } else {
                    format!("{} 에서 고르기", compose_hangul(parent(answered)))
                };
                if up_row(ui, &label).clicked() {
                    *path = up;
                    filled = true;
                }
            }
        }
    }

    if filled {
        *focus = true;
        move_cursor_to_end(ui, path);
        ui.ctx().request_repaint();
    }

    ui.add_space(space::MD);
    let target = target(browse, path.trim_start());
    ui.allocate_ui_with_layout(
        vec2(ui.available_width(), layout::BUTTON_SM_H),
        Layout::right_to_left(Align::Center),
        |ui| {
            ui.spacing_mut().item_spacing.x = space::SM;
            let next = Button::new("다음")
                .enabled(target.is_some())
                .size(Size::Sm);
            if ui.add(next).clicked()
                && let Some(target) = target
            {
                outcome = Outcome::Pick(target);
            }
            if ui
                .add(Button::new("취소").ghost().size(Size::Sm))
                .clicked()
            {
                outcome = Outcome::Back;
            }
            ui.with_layout(Layout::left_to_right(Align::Center), hints);
        },
    );
    outcome
}

/// The folder Enter and "다음" would take.
fn target(browse: &Browse, query: &str) -> Option<String> {
    let answer = browse
        .got
        .as_ref()
        .filter(|(answered, _)| answered == query);
    if let Some((_, folders)) = answer {
        if let Some(folder) = browse.selected.and_then(|i| folders.get(i)) {
            return Some(folder.path.clone());
        }
        // Typed a name nothing starts with: there is no such folder to add.
        if folders.is_empty() && !tail(query).is_empty() {
            return None;
        }
    }
    is_path(query).then(|| absolute(query))
}

/// Where "… 에서 고르기" leads, when the current query matched nothing.
fn back_from_no_match(browse: &Browse, query: &str) -> Option<String> {
    let (answered, folders) = browse.got.as_ref()?;
    if answered != query || !folders.is_empty() || tail(query).is_empty() {
        return None;
    }
    Some(match query.rsplit_once('/') {
        Some((parent, _)) if is_path(query) => format!("{parent}/"),
        _ => String::new(),
    })
}

fn ask(view: &View, path: &str, browse: &mut Browse, out: &mut Actions) {
    let query = path.trim_start();
    if view.can_act() && browse.asked.as_deref() != Some(query) {
        browse.asked = Some(query.to_owned());
        browse.selected = None;
        out.request(Request::SuggestFolders {
            query: query.to_owned(),
        });
    }
}

fn move_cursor_to_end(ui: &Ui, path: &str) {
    if let Some(mut state) = TextEditState::load(ui.ctx(), path_id()) {
        let end = CCursor::new(path.chars().count());
        state.cursor.set_char_range(Some(CCursorRange::one(end)));
        state.store(ui.ctx(), path_id());
    }
}

fn control_radius() -> CornerRadius {
    CornerRadius::same(theme::radius::CONTROL as u8)
}

/// The dark field: folder glyph, then the path with its settled part dimmed.
fn path_field(ui: &mut Ui, path: &mut String) -> Response {
    let p = theme::palette(ui.ctx());
    let (rect, _) =
        ui.allocate_exact_size(vec2(ui.available_width(), layout::ROW_H), Sense::hover());
    ui.painter().rect_filled(rect, control_radius(), p.well);
    ui.painter().text(
        pos2(rect.left() + space::SM, rect.center().y),
        Align2::LEFT_CENTER,
        icons::FOLDER,
        theme::icon_font(icon::LG),
        p.icon_muted,
    );
    let inner = Rect::from_min_max(
        pos2(rect.left() + space::SM + icon::LG + space::SM, rect.top()),
        pos2(rect.right() - space::SM, rect.bottom()),
    );
    let font = if is_path(path) {
        theme::mono(theme::text::MONO_MD)
    } else {
        theme::font(theme::text::BODY)
    };
    let mut layouter = |ui: &Ui, buffer: &dyn TextBuffer, _wrap: f32| {
        let s = buffer.as_str();
        let settled = s.rfind('/').map_or(0, |i| i + 1);
        let mut job = LayoutJob::default();
        job.wrap.max_width = f32::INFINITY;
        for (part, color) in [(&s[..settled], p.text_muted), (&s[settled..], p.text)] {
            job.append(part, 0.0, TextFormat::simple(font.clone(), color));
        }
        ui.fonts_mut(|f| f.layout_job(job))
    };
    let hint = egui::RichText::new("폴더 이름이나 ~/ 경로를 치세요")
        .font(theme::font(theme::text::BODY))
        .color(p.text_muted);
    let edit = TextEdit::singleline(path)
        .id(path_id())
        .frame(egui::Frame::NONE)
        .margin(egui::Margin::ZERO)
        .font(font.clone())
        .hint_text(hint)
        .layouter(&mut layouter)
        .align(Align2::LEFT_CENTER);
    ui.new_child(UiBuilder::new().max_rect(inner))
        .add_sized(inner.size(), edit)
}

/// 11 px label with a fainter note beside it.
fn label_line(ui: &mut Ui, label: &str, note: &str) {
    let p = theme::palette(ui.ctx());
    ui.horizontal(|ui| {
        ui.set_height(space::LG);
        ui.add_space(space::XS);
        text(ui, label, theme::text::LABEL, p.text_muted);
        if !note.is_empty() {
            ui.add_space(space::SM);
            text(ui, note, theme::text::META, p.text_faint);
        }
    });
}

/// A 32 high row with its fill; returns where its glyph starts.
fn row_box(ui: &mut Ui, sense: Sense, selected: bool) -> (Rect, Response, f32) {
    let p = theme::palette(ui.ctx());
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), layout::ROW_H), sense);
    let fill = if selected {
        p.selected
    } else if sense.senses_click() && response.hovered() {
        p.hover
    } else {
        Color32::TRANSPARENT
    };
    ui.painter().rect_filled(rect, control_radius(), fill);
    (rect, response, rect.left() + space::SM)
}

/// Draw the glyph column; returns where the text starts.
fn row_glyph(ui: &Ui, rect: Rect, x: f32, glyph: char) -> f32 {
    let p = theme::palette(ui.ctx());
    ui.painter().text(
        pos2(x, rect.center().y),
        Align2::LEFT_CENTER,
        glyph,
        theme::icon_font(icon::LG),
        p.icon_muted,
    );
    x + icon::LG + space::SM
}

/// Byte range of `name` the query matched, by characters ignoring case.
fn matched(name: &str, query: &str) -> Option<std::ops::Range<usize>> {
    let fold = |c: char| c.to_lowercase().next().unwrap_or(c);
    let needle: Vec<char> = compose_hangul(tail(query)).chars().map(fold).collect();
    if needle.is_empty() {
        return None;
    }
    let chars: Vec<(usize, char)> = name.char_indices().map(|(i, c)| (i, fold(c))).collect();
    let fits = |at: usize| {
        chars
            .get(at..at + needle.len())
            .is_some_and(|w| w.iter().map(|&(_, c)| c).eq(needle.iter().copied()))
    };
    // A path completes from the start of the name; a search matches anywhere.
    let last = if is_path(query) { 1 } else { chars.len() };
    let at = (0..last).find(|&at| fits(at))?;
    let end = chars.get(at + needle.len()).map_or(name.len(), |c| c.0);
    Some(chars[at].0..end)
}

fn folder_row(ui: &mut Ui, folder: &FolderSuggestion, query: &str, selected: bool) -> Response {
    let p = theme::palette(ui.ctx());
    let (rect, response, x) = row_box(ui, Sense::click(), selected);
    let shown = short(&folder.path);
    response.widget_info(|| {
        let label = format!("{} {shown}", folder.name);
        WidgetInfo::selected(Role::Button, true, selected, label)
    });
    let glyph = if folder.git {
        icons::FOLDER_GIT_2
    } else {
        icons::FOLDER
    };
    let x = row_glyph(ui, rect, x, glyph);
    let right = rect.right() - space::SM;

    let plain = TextFormat::simple(theme::font(theme::text::BODY), p.text);
    let name = &folder.name;
    let mut job = LayoutJob::default();
    match matched(name, query) {
        Some(range) => {
            let strong = TextFormat::simple(ultima_egui::font(bold()), p.text);
            job.append(&name[..range.start], 0.0, plain.clone());
            job.append(&name[range.clone()], 0.0, strong);
            job.append(&name[range.end..], 0.0, plain);
        }
        None => job.append(name, 0.0, plain),
    }
    job.wrap = TextWrapping::truncate_at_width(right - x);
    let name = ui.painter().layout_job(job);
    let y = rect.center().y;
    let name_w = name.size().x;
    ui.painter()
        .galley(pos2(x, y - name.size().y / 2.0), name, p.text);

    // Completion lists one folder's children: the path would only repeat.
    if !is_path(query) {
        let color = if selected {
            p.text_muted
        } else {
            p.text_faint
        };
        let left = x + name_w + space::SM;
        let mut job = LayoutJob::simple_singleline(shown, theme::mono(theme::text::MONO_SM), color);
        job.wrap = TextWrapping::truncate_at_width((right - left).max(0.0));
        let path = ui.painter().layout_job(job);
        ui.painter()
            .galley(pos2(left, y - path.size().y / 2.0), path, color);
    }
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// The typed part of a name.
fn bold() -> ultima_egui::tokens::TypeStyle {
    ultima_egui::tokens::TypeStyle {
        weight: 600,
        ..theme::text::BODY
    }
}

/// A row that only says something.
fn line_row(ui: &mut Ui, glyph: char, message: &str) {
    let p = theme::palette(ui.ctx());
    let (rect, response, x) = row_box(ui, Sense::hover(), false);
    response.widget_info(|| WidgetInfo::labeled(Role::Label, true, message));
    let x = row_glyph(ui, rect, x, glyph);
    ui.painter().text(
        pos2(x, rect.center().y),
        Align2::LEFT_CENTER,
        message,
        theme::font(theme::text::BODY),
        p.text_muted,
    );
}

fn up_row(ui: &mut Ui, label: &str) -> Response {
    let p = theme::palette(ui.ctx());
    let (rect, response, x) = row_box(ui, Sense::click(), true);
    response.widget_info(|| WidgetInfo::labeled(Role::Button, true, label));
    let x = row_glyph(ui, rect, x, icons::CORNER_LEFT_UP);
    let y = rect.center().y;
    let drawn = ui.painter().text(
        pos2(x, y),
        Align2::LEFT_CENTER,
        label,
        theme::font(theme::text::BODY),
        p.text,
    );
    ui.painter().text(
        pos2(drawn.right() + space::SM, y),
        Align2::LEFT_CENTER,
        icons::DELETE,
        theme::icon_font(icon::MD),
        p.text_muted,
    );
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// "↑ ↓ 이동 · ↵ 고르기 · Tab 안으로".
fn hints(ui: &mut Ui) {
    let p = theme::palette(ui.ctx());
    ui.spacing_mut().item_spacing.x = 0.0;
    ui.add_space(space::XS);
    let key = |ui: &mut Ui, icon_char| {
        glyph(ui, icon_char, icon::MD, p.text_faint);
        ui.add_space(space::XS);
    };
    let word = |ui: &mut Ui, s: &str| {
        text(ui, s, theme::text::META, p.text_faint);
    };
    key(ui, icons::ARROW_UP);
    key(ui, icons::ARROW_DOWN);
    word(ui, "이동");
    ui.add_space(space::MD);
    key(ui, icons::CORNER_DOWN_LEFT);
    word(ui, "고르기");
    ui.add_space(space::MD);
    word(ui, "Tab 안으로");
}

/// The keys this dialog takes from the text field.
pub(crate) fn intent(key: Key) -> Option<KeyIntent> {
    match key {
        Key::Enter => Some(KeyIntent::FolderAccept),
        Key::Tab => Some(KeyIntent::FolderOpen),
        Key::ArrowUp => Some(KeyIntent::FolderUp),
        Key::ArrowDown => Some(KeyIntent::FolderDown),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(path: &str) -> FolderSuggestion {
        FolderSuggestion {
            path: path.to_owned(),
            name: path.rsplit('/').next().unwrap().to_owned(),
            git: false,
        }
    }

    fn answered(query: &str, paths: &[&str]) -> Browse {
        let mut browse = Browse {
            asked: Some(query.to_owned()),
            ..Browse::default()
        };
        browse.arrived(query, paths.iter().map(|p| folder(p)).collect());
        browse
    }

    #[test]
    fn late_answers_are_dropped() {
        let mut browse = answered("/w/a", &["/w/ab"]);
        browse.arrived("/w/", vec![folder("/w/zz")]);
        assert_eq!(browse.got.unwrap().0, "/w/a");
    }

    #[test]
    fn what_enter_takes() {
        // A typed name takes its exact match, else the first.
        let browse = answered("/w/ab", &["/w/abc", "/w/ab"]);
        assert_eq!(target(&browse, "/w/ab").unwrap(), "/w/ab");
        // A folder typed with its slash is taken itself, not its first child.
        let browse = answered("/w/", &["/w/abc"]);
        assert_eq!(target(&browse, "/w/").unwrap(), "/w");
        // Nothing matches: nothing to add, and the way back is the parent.
        let browse = answered("/w/zz", &[]);
        assert_eq!(target(&browse, "/w/zz"), None);
        assert_eq!(back_from_no_match(&browse, "/w/zz").unwrap(), "/w/");
        // No answer yet (or offline): the typed path as it is.
        assert_eq!(target(&Browse::default(), "/w/new").unwrap(), "/w/new");
        assert_eq!(target(&Browse::default(), "new"), None);
    }

    #[test]
    fn bold_marks_the_typed_part() {
        assert_eq!(matched("Landing", "~/p/la"), Some(0..2));
        assert_eq!(matched("Landing", "~/p/an"), None);
        assert_eq!(matched("Landing", "an"), Some(1..3));
        assert_eq!(matched("새 한글", "한"), Some(4..7));
    }
}
