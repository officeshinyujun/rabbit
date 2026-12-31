//! Tool call rows: what kind of work · what it did · to what, no background.
//! A click opens the input and output underneath. A finished run of rows folds
//! into one.

use egui::text::{LayoutJob, TextFormat};
use egui::{
    Align, Align2, Color32, Galley, Id, Label, Margin, Rect, Response, ScrollArea, Sense, Ui,
    UiBuilder, WidgetInfo, pos2, vec2,
};
use rabbit_protocol::{ItemBody, TimelineItem, ToolStatus};
use serde_json::Value;
use std::time::Duration;
use ultima_egui::icons;

use crate::theme::{self, icon, layout, space};
use crate::ui_state::{Layout as ScreenLayout, View};
use crate::views::{icon_button, surface};

/// Mono 11 / 19 (spec §0).
const LINE_H: f32 = 19.0;
/// The open detail scrolls past this height.
const DETAIL_MAX_H: f32 = 240.0;
/// Shown in the detail; "copy" always gives everything.
const DETAIL_MAX_LINES: usize = 200;
const DETAIL_MAX_CHARS: usize = 20_000;

/// Set for one frame when a row opens or closes, so the timeline stays put.
pub fn toggled_id() -> Id {
    Id::unique("timeline-tool-toggled")
}

fn open_id(item: &TimelineItem) -> Id {
    Id::unique(("timeline-tool-open", &item.id))
}

/// Borderless rows: status · tool name (40) · target (mono) · note.
pub fn tool_rows(ui: &mut Ui, view: &View, items: &[&TimelineItem]) {
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        for item in items {
            tool_row(ui, view, item);
        }
    });
}

/// "mcp__server__tool" → "tool".
fn short_name(name: &str) -> &str {
    match name.strip_prefix("mcp__") {
        Some(rest) => rest.rsplit("__").next().unwrap_or(rest),
        None => name,
    }
}

fn one_line(
    ui: &Ui,
    text: &str,
    font: egui::FontId,
    color: Color32,
    max_w: f32,
) -> std::sync::Arc<Galley> {
    let mut lines = text.lines();
    let mut first = lines.next().unwrap_or_default().to_owned();
    if lines.next().is_some() {
        first.push_str(" …");
    }
    let mut job = LayoutJob::single_section(first, TextFormat::simple(font, color));
    job.wrap.max_width = max_w.max(0.0);
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    ui.fonts_mut(|f| f.layout_job(job))
}

/// Short plain output is shown beside the target; otherwise a status word
/// where the icon alone would not say what happened.
fn note<'a>(status: &ToolStatus, output: Option<&'a str>) -> Option<&'a str> {
    let short = output.filter(|o| !o.is_empty() && o.chars().count() < 40 && !o.contains('\n'));
    short.or(match status {
        ToolStatus::Denied => Some("막힘"),
        ToolStatus::Failed => Some("실패"),
        ToolStatus::Cancelled => Some("중단"),
        _ => None,
    })
}

/// What a row says: an icon for the kind of work, the verb, and what it acted
/// on. `code` targets are set in mono.
struct Phrase<'a> {
    icon: char,
    verb: String,
    target: &'a str,
    code: bool,
}

fn phrase<'a>(name: &'a str, summary: &'a str, input: &'a Value, running: bool) -> Phrase<'a> {
    let say = |icon, done: &str, doing: &str, target, code| Phrase {
        icon,
        verb: if running { doing } else { done }.to_owned(),
        target,
        code,
    };
    let short = short_name(name);
    match short.to_ascii_lowercase().as_str() {
        "read" => say(icons::FILE_TEXT, "읽음", "읽는 중", summary, true),
        "edit" | "multiedit" | "notebookedit" | "patch" => {
            say(icons::FILE_PEN, "수정", "수정 중", summary, true)
        }
        "write" => say(icons::FILE_PEN, "작성", "작성 중", summary, true),
        "bash" => match input["description"].as_str().filter(|d| !d.is_empty()) {
            Some(what) => say(icons::TERMINAL, "실행함 ·", "실행 중 ·", what, false),
            None => say(icons::TERMINAL, "실행함", "실행 중", summary, true),
        },
        "grep" | "glob" => say(icons::SEARCH, "검색", "검색 중", summary, true),
        "websearch" => say(icons::GLOBE, "웹 검색", "웹 검색 중", summary, false),
        "webfetch" => say(icons::GLOBE, "웹 읽음", "웹 읽는 중", summary, true),
        _ => Phrase {
            icon: icons::WRENCH,
            verb: if running {
                format!("{short} 실행 중")
            } else {
                short.to_owned()
            },
            target: summary,
            code: true,
        },
    }
}

fn row_height(view: &View) -> f32 {
    match view.layout {
        ScreenLayout::Desktop => layout::TOOL_ROW_H,
        ScreenLayout::Phone => layout::PHONE_TOOL_ROW_H,
    }
}

/// A full-width clickable row with its icon painted.
fn row(ui: &mut Ui, view: &View, glyph: char) -> (Rect, Response) {
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), row_height(view)), Sense::click());
    if ui.is_rect_visible(rect) {
        let p = theme::palette(ui.ctx());
        ui.painter().text(
            pos2(rect.left() + icon::MD / 2.0, rect.center().y),
            Align2::CENTER_CENTER,
            glyph,
            theme::icon_font(icon::MD),
            p.icon_muted,
        );
    }
    (rect, response)
}

fn paint_at(ui: &Ui, x: f32, cy: f32, galley: std::sync::Arc<Galley>, color: Color32) -> f32 {
    let width = galley.size().x;
    let at = pos2(x, cy - galley.size().y / 2.0);
    ui.painter().galley(at, galley, color);
    x + width
}

/// The one row a finished run of rows folds into. Returns whether it was
/// clicked.
pub fn group_row(ui: &mut Ui, view: &View, label: &str, open: bool) -> bool {
    let (rect, response) = row(ui, view, icons::HAMMER);
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    response.widget_info(|| WidgetInfo::selected(egui::Role::Button, true, open, label));
    if ui.is_rect_visible(rect) {
        let p = theme::palette(ui.ctx());
        let color = if response.hovered() {
            p.text
        } else {
            p.text_muted
        };
        let x = rect.left() + icon::MD + space::SM;
        let text = one_line(
            ui,
            label,
            theme::font(theme::text::BODY),
            color,
            rect.right() - x - icon::MD - space::SM,
        );
        let end = paint_at(ui, x, rect.center().y, text, color);
        ui.painter().text(
            pos2(end + space::SM, rect.center().y),
            Align2::LEFT_CENTER,
            if open {
                icons::CHEVRON_DOWN
            } else {
                icons::CHEVRON_RIGHT
            },
            theme::icon_font(icon::MD),
            p.icon_muted,
        );
    }
    response.clicked()
}

/// A question that was answered.
pub fn answered_row(ui: &mut Ui, view: &View, said: &str) {
    let (rect, response) = row(ui, view, icons::MESSAGE_CIRCLE);
    response.widget_info(|| WidgetInfo::labeled(egui::Role::Label, true, said));
    if ui.is_rect_visible(rect) {
        let p = theme::palette(ui.ctx());
        let x = rect.left() + icon::MD + space::SM;
        let text = one_line(
            ui,
            said,
            theme::font(theme::text::BODY),
            p.text_muted,
            rect.right() - x,
        );
        paint_at(ui, x, rect.center().y, text, p.text_muted);
    }
    response.on_hover_text(said);
}

fn tool_row(ui: &mut Ui, view: &View, item: &TimelineItem) {
    let ItemBody::ToolCall {
        name,
        summary,
        input,
        status,
        output,
        ended_at,
    } = &item.body
    else {
        return;
    };
    let p = theme::palette(ui.ctx());
    let running = *status == ToolStatus::Running;
    let said = phrase(name, summary, input, running);
    let glyph = match status {
        ToolStatus::Succeeded | ToolStatus::Running => said.icon,
        ToolStatus::AwaitingApproval { .. } => icons::CIRCLE_PAUSE,
        ToolStatus::Denied => icons::LOCK,
        ToolStatus::Failed => icons::X,
        ToolStatus::Cancelled => icons::CIRCLE_SLASH,
    };
    let (rect, response) = row(ui, view, glyph);
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    let id = open_id(item);
    let mut open = ui.data(|d| d.get_temp::<bool>(id)).unwrap_or(false);
    if response.clicked() {
        open = !open;
        ui.data_mut(|d| {
            d.insert_temp(id, open);
            d.insert_temp(toggled_id(), true);
        });
        ui.ctx().request_repaint();
    }
    response.widget_info(|| {
        WidgetInfo::selected(egui::Role::Button, true, open, format!("{name} {summary}"))
    });

    if ui.is_rect_visible(rect) {
        let cy = rect.center().y;
        let mut x = rect.left() + icon::MD + space::SM;
        // How long: while it runs, and once it is opened.
        let until = if running {
            Some(view.clock.now)
        } else {
            ended_at.filter(|_| open)
        };
        let mut right = rect.right();
        if let Some(until) = until {
            let elapsed = view.clock.elapsed(item.created_at, until);
            let galley = one_line(
                ui,
                &elapsed,
                theme::font(theme::text::META),
                p.text_faint,
                f32::INFINITY,
            );
            right -= galley.size().x;
            paint_at(ui, right, cy, galley, p.text_faint);
            right -= space::SM;
        }
        let words = theme::font(theme::text::BODY);
        let code = if said.code {
            theme::mono(theme::text::MONO_SM)
        } else {
            words.clone()
        };
        let verb = format!("{} ", said.verb);
        let target = said.target.lines().next().unwrap_or_default();
        if running {
            let time = ui.input(|i| i.time);
            let parts = [(verb.as_str(), words), (target, code)];
            let mut job = super::working::shimmer(&parts, p.text_faint, p.text, time);
            job.wrap.max_width = (right - x).max(0.0);
            job.wrap.max_rows = 1;
            job.wrap.break_anywhere = true;
            let galley = ui.fonts_mut(|f| f.layout_job(job));
            paint_at(ui, x, cy, galley, p.text_faint);
            ui.ctx().request_repaint_after(Duration::from_millis(33));
        } else {
            let note = note(status, output.as_deref()).map(|n| note_galley(ui, n));
            let note_w = note.as_ref().map_or(0.0, |g| g.size().x + space::SM);
            let color = if response.hovered() || open {
                p.text
            } else {
                p.text_muted
            };
            let galley = one_line(ui, &verb, words, p.text_faint, right - x);
            x = paint_at(ui, x, cy, galley, p.text_faint);
            let galley = one_line(ui, target, code, color, right - x - note_w);
            x = paint_at(ui, x, cy, galley, color);
            if let Some(note) = note {
                paint_at(ui, x + space::SM, cy, note, p.text_faint);
            }
        }
    }

    if open {
        detail(ui, item);
    }
}

/// The note, with `+N` and `-N` line counts in the diff colours.
fn note_galley(ui: &Ui, note: &str) -> std::sync::Arc<Galley> {
    let p = theme::palette(ui.ctx());
    let mut job = LayoutJob::default();
    for (i, word) in note.split(' ').enumerate() {
        let count = |sign: char| {
            word.strip_prefix(sign)
                .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        };
        let color = if count('+') {
            p.added
        } else if count('-') {
            p.removed
        } else {
            p.text_faint
        };
        let format = TextFormat::simple(theme::font(theme::text::META), color);
        job.append(word, if i == 0 { 0.0 } else { space::XS }, format);
    }
    ui.fonts_mut(|f| f.layout_job(job))
}

/// `key: value` lines for objects (strings as they are), JSON otherwise.
fn input_text(input: &Value) -> String {
    let show = |v: &Value| match v {
        Value::String(s) => s.clone(),
        other => serde_json::to_string_pretty(other).unwrap_or_default(),
    };
    match input {
        Value::Object(map) => map
            .iter()
            .map(|(k, v)| format!("{k}: {}", show(v)))
            .collect::<Vec<_>>()
            .join("\n"),
        Value::Null => String::new(),
        other => show(other),
    }
}

/// The head of a long text, and how many lines were left out.
fn clip(text: &str) -> (&str, usize) {
    let by_line = text
        .match_indices('\n')
        .nth(DETAIL_MAX_LINES - 1)
        .map_or(text.len(), |(at, _)| at);
    let by_char = text
        .char_indices()
        .nth(DETAIL_MAX_CHARS)
        .map_or(text.len(), |(at, _)| at);
    let end = by_line.min(by_char);
    (&text[..end], text[end..].lines().count())
}

fn detail(ui: &mut Ui, item: &TimelineItem) {
    let ItemBody::ToolCall {
        input,
        status,
        output,
        ..
    } = &item.body
    else {
        return;
    };
    let p = theme::palette(ui.ctx());
    let input = match input["command"].as_str() {
        Some(command) => format!("$ {command}"),
        None => input_text(input),
    };
    let output = output.as_deref().unwrap_or_default();
    // Aligned with the tool name column.
    let indent = icon::MD + space::SM;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        ui.add_space(indent);
        let frame = surface(p.card, theme::radius::CONTROL, Margin::symmetric(12, 8));
        let shown = frame.show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = space::XS;
                ScrollArea::vertical()
                    .id_salt(("tool-detail", &item.id))
                    .max_height(DETAIL_MAX_H)
                    // The row layout around it offers one line; take more.
                    .min_scrolled_height(DETAIL_MAX_H)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        let block = |ui: &mut Ui, text: &str, color: Color32| {
                            let (head, rest) = clip(text);
                            let mut format =
                                TextFormat::simple(theme::mono(theme::text::MONO_SM), color);
                            format.line_height = Some(LINE_H);
                            format.valign = Align::Center;
                            let job = LayoutJob::single_section(head.to_owned(), format);
                            ui.add(Label::new(job).selectable(true).wrap());
                            if rest > 0 {
                                let more = format!("… {rest}줄 더 · 복사하면 전체");
                                ui.add(Label::new(super::job(
                                    more,
                                    theme::text::META,
                                    p.text_faint,
                                )));
                            }
                        };
                        // Keep text clear of the copy button.
                        ui.set_width(ui.available_width() - layout::ICON_BUTTON);
                        if !input.is_empty() {
                            block(ui, &input, p.text_muted);
                        }
                        if !output.is_empty() {
                            ui.add_space(space::XS);
                            block(ui, output, p.text);
                        } else {
                            let empty = match status {
                                ToolStatus::Running => "실행 중",
                                ToolStatus::AwaitingApproval { .. } => "승인 대기",
                                _ => "결과 없음",
                            };
                            ui.add(Label::new(super::job(
                                empty,
                                theme::text::META,
                                p.text_faint,
                            )));
                        }
                    });
            });
        });
        let rect = shown.response.rect;
        let size = vec2(layout::ICON_BUTTON, layout::ICON_BUTTON);
        let at = pos2(rect.right() - space::XS - size.x, rect.top() + space::XS);
        let mut child = ui.new_child(UiBuilder::new().max_rect(Rect::from_min_size(at, size)));
        if icon_button(&mut child, icons::COPY, "입력과 결과 복사", false, true).clicked() {
            ui.ctx()
                .copy_text(format!("{input}\n\n{output}").trim().to_owned());
        }
    });
    ui.add_space(space::XS);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detail_text() {
        assert_eq!(short_name("mcp__notion__search"), "search");
        assert_eq!(
            input_text(&serde_json::json!({ "command": "ls", "timeout": 5 })),
            "command: ls\ntimeout: 5"
        );
        let long = "x\n".repeat(DETAIL_MAX_LINES + 3);
        let (head, rest) = clip(&long);
        assert_eq!(head.lines().count(), DETAIL_MAX_LINES);
        assert!(rest > 0);
        assert_eq!(note(&ToolStatus::Failed, Some("a\nb")), Some("실패"));
        let input = serde_json::json!({ "command": "npm test", "description": "테스트 돌리기" });
        let said = phrase("Bash", "npm test", &input, true);
        assert_eq!(
            (said.verb.as_str(), said.target),
            ("실행 중 ·", "테스트 돌리기")
        );
        let said = phrase("read", "src/a.ts", &Value::Null, false);
        assert_eq!((said.verb.as_str(), said.target), ("읽음", "src/a.ts"));
    }
}
