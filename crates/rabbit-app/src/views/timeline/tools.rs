//! Tool call rows (spec §4): status · name · target · note, no background.
//! A click opens the raw input and output underneath.

use egui::text::{LayoutJob, TextFormat};
use egui::{
    Align, Color32, Galley, Id, Label, Margin, Rect, ScrollArea, Sense, Ui, UiBuilder, WidgetInfo,
    pos2, vec2,
};
use rabbit_protocol::{ItemBody, TimelineItem, ToolStatus};
use serde_json::Value;
use ultima_egui::icons;
use ultima_egui::prelude::{Spinner, SpinnerSize};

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
/// Longer tool names are cut here.
const NAME_MAX_W: f32 = 160.0;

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

fn tool_row(ui: &mut Ui, view: &View, item: &TimelineItem) {
    let ItemBody::ToolCall {
        name,
        summary,
        status,
        output,
        ..
    } = &item.body
    else {
        return;
    };
    let p = theme::palette(ui.ctx());
    let row_h = match view.layout {
        ScreenLayout::Desktop => layout::TOOL_ROW_H,
        ScreenLayout::Phone => layout::PHONE_TOOL_ROW_H,
    };
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), row_h), Sense::click());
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
        let icon_rect = Rect::from_center_size(
            pos2(rect.left() + icon::MD / 2.0, cy),
            vec2(icon::MD, icon::MD),
        );
        let status_icon = match status {
            ToolStatus::Succeeded => Some(icons::CHECK),
            ToolStatus::AwaitingApproval { .. } => Some(icons::CIRCLE_PAUSE),
            ToolStatus::Denied => Some(icons::LOCK),
            ToolStatus::Failed => Some(icons::X),
            ToolStatus::Cancelled => Some(icons::CIRCLE_SLASH),
            ToolStatus::Running => None,
        };
        match status_icon {
            Some(glyph) => {
                ui.painter().text(
                    icon_rect.center(),
                    egui::Align2::CENTER_CENTER,
                    glyph,
                    theme::icon_font(icon::MD),
                    p.icon_muted,
                );
            }
            None => {
                // Spinner sm (16) centred on the 12 slot so columns stay put.
                let at = Rect::from_center_size(icon_rect.center(), vec2(16.0, 16.0));
                let mut child = ui.new_child(UiBuilder::new().max_rect(at));
                child.add(Spinner::new().size(SpinnerSize::Sm));
            }
        }

        let paint = |ui: &Ui, x: f32, galley: std::sync::Arc<Galley>, color| {
            let at = pos2(x, cy - galley.size().y / 2.0);
            ui.painter().galley(at, galley, color);
        };
        let mut x = rect.left() + icon::MD + space::SM;
        let name_g = one_line(
            ui,
            short_name(name),
            theme::font(theme::text::LABEL),
            p.text_muted,
            NAME_MAX_W,
        );
        let name_w = name_g.size().x.max(layout::TOOL_NAME_W);
        paint(ui, x, name_g, p.text_muted);
        x += name_w + space::SM;

        let note_g = note(status, output.as_deref()).map(|n| {
            one_line(
                ui,
                n,
                theme::font(theme::text::META),
                p.text_faint,
                f32::INFINITY,
            )
        });
        let note_w = note_g.as_ref().map_or(0.0, |g| g.size().x + space::SM);
        let color = if response.hovered() || open {
            p.text_muted
        } else {
            p.text_faint
        };
        let target = one_line(
            ui,
            summary,
            theme::mono(theme::text::MONO_SM),
            color,
            rect.right() - x - note_w,
        );
        let target_w = target.size().x;
        paint(ui, x, target, color);
        if let Some(note_g) = note_g {
            paint(ui, x + target_w + space::SM, note_g, p.text_faint);
        }
    }

    if open {
        detail(ui, item);
    }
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
    let input = input_text(input);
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
    }
}
