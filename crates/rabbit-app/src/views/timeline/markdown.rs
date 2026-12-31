//! The markdown agents actually write: paragraphs, headings, lists, fenced
//! code, quotes, tables (shown as they are, in mono), inline code, bold,
//! italic and links. Parsed per frame, only for entries on screen; a half
//! streamed reply (open fence, lone backtick) stays readable.

use egui::text::{LayoutJob, TextFormat};
use egui::{Align, Label, Margin, Response, ScrollArea, Sense, Stroke, Ui, UiBuilder, vec2};
use ultima_egui::icons;
use ultima_egui::tokens::TypeStyle;

use super::job;
use crate::action::{Action, Actions};
use crate::links;
use crate::theme::{self, Palette, layout, space};
use crate::views::{icon_button, surface};

/// Code blocks: mono 12 / 20.
const CODE_LINE_H: f32 = 20.0;
/// Inline code next to 13 / 20 text.
const INLINE_CODE_SIZE: f32 = 12.0;
/// Room for "•" / "12." before a list item.
const MARKER_W: f32 = 16.0;

#[derive(Debug, PartialEq)]
pub enum Node {
    Paragraph(String),
    Heading(u8, String),
    Item {
        depth: usize,
        marker: String,
        text: String,
    },
    Code(String),
    Quote(String),
    Table(String),
    Rule,
}

pub fn parse(source: &str) -> Vec<Node> {
    let mut nodes = Vec::new();
    // A blank line ends the paragraph / list item being built.
    let mut open = false;
    let mut lines = source.lines().peekable();
    while let Some(line) = lines.next() {
        let trimmed = line.trim_start();
        let indent = line.len() - trimmed.len();
        if let Some(fence) = fence_of(trimmed) {
            let mut code = Vec::new();
            for inner in lines.by_ref() {
                let t = inner.trim();
                if t.starts_with(fence) && t.trim_start_matches(&fence[..1]).is_empty() {
                    break;
                }
                let strip = inner.len() - inner.trim_start_matches(' ').len();
                code.push(&inner[strip.min(indent)..]);
            }
            nodes.push(Node::Code(code.join("\n")));
            open = false;
        } else if trimmed.is_empty() {
            open = false;
        } else if let Some((level, text)) = heading_of(trimmed) {
            nodes.push(Node::Heading(level, text.to_owned()));
            open = false;
        } else if is_rule(trimmed) {
            nodes.push(Node::Rule);
            open = false;
        } else if let Some((marker, text)) = item_of(trimmed) {
            nodes.push(Node::Item {
                depth: indent / 2,
                marker,
                text: text.to_owned(),
            });
            open = true;
        } else if let Some(quoted) = trimmed.strip_prefix('>') {
            let quoted = quoted.strip_prefix(' ').unwrap_or(quoted);
            match nodes.last_mut() {
                Some(Node::Quote(text)) if open => {
                    text.push('\n');
                    text.push_str(quoted);
                }
                _ => nodes.push(Node::Quote(quoted.to_owned())),
            }
            open = true;
        } else if trimmed.starts_with('|') {
            match nodes.last_mut() {
                Some(Node::Table(text)) if open => {
                    text.push('\n');
                    text.push_str(trimmed);
                }
                _ => nodes.push(Node::Table(trimmed.to_owned())),
            }
            open = true;
        } else {
            match nodes.last_mut() {
                // Chat keeps the writer's line breaks.
                Some(Node::Paragraph(text)) if open => {
                    text.push('\n');
                    text.push_str(trimmed);
                }
                Some(Node::Item { text, .. }) if open && indent > 0 => {
                    text.push(' ');
                    text.push_str(trimmed);
                }
                _ => nodes.push(Node::Paragraph(trimmed.to_owned())),
            }
            open = true;
        }
    }
    nodes
}

fn fence_of(line: &str) -> Option<&str> {
    let c = line.chars().next().filter(|c| matches!(c, '`' | '~'))?;
    let n = line.chars().take_while(|&x| x == c).count();
    // "```x```" on one line is inline code, not a fence.
    (n >= 3 && !(c == '`' && line[n..].contains('`'))).then(|| &line[..n])
}

fn heading_of(line: &str) -> Option<(u8, &str)> {
    let n = line.chars().take_while(|&c| c == '#').count();
    let text = line[n..].strip_prefix(' ')?;
    (1..=6).contains(&n).then_some((n as u8, text.trim()))
}

fn is_rule(line: &str) -> bool {
    let line = line.trim_end();
    ['-', '*', '_']
        .iter()
        .any(|&c| line.len() >= 3 && line.chars().all(|x| x == c))
}

fn item_of(line: &str) -> Option<(String, &str)> {
    for bullet in ["- ", "* ", "+ "] {
        if let Some(rest) = line.strip_prefix(bullet) {
            return Some(match rest.split_at_checked(4) {
                Some(("[ ] ", rest)) => ("☐".into(), rest),
                Some(("[x] " | "[X] ", rest)) => ("☑".into(), rest),
                _ => ("•".into(), rest),
            });
        }
    }
    let digits = line.chars().take_while(char::is_ascii_digit).count();
    if !(1..=3).contains(&digits) {
        return None;
    }
    let rest = &line[digits..];
    let rest = rest
        .strip_prefix(". ")
        .or_else(|| rest.strip_prefix(") "))?;
    Some((format!("{}.", &line[..digits]), rest))
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct Span {
    pub text: String,
    pub code: bool,
    pub bold: bool,
    pub italic: bool,
    pub link: Option<String>,
}

pub fn inline(source: &str) -> Vec<Span> {
    let mut spans = Vec::new();
    scan(source, &Span::default(), &mut spans);
    spans
}

fn push(spans: &mut Vec<Span>, style: &Span, text: &str) {
    if !text.is_empty() {
        spans.push(Span {
            text: text.to_owned(),
            ..style.clone()
        });
    }
}

/// Appends `source` to `spans`, `style` being what already applies.
fn scan(source: &str, style: &Span, spans: &mut Vec<Span>) {
    let mut plain = String::new();
    let mut i = 0;
    while let Some(c) = source[i..].chars().next() {
        let rest = &source[i..];
        let before = source[..i].chars().next_back();
        let parsed: Option<(usize, Span, &str)> = match c {
            '\\' => {
                if let Some(next) = rest[1..].chars().next().filter(char::is_ascii_punctuation) {
                    plain.push(next);
                    i += 1 + next.len_utf8();
                    continue;
                }
                None
            }
            '`' => code_span(rest).map(|(len, body)| {
                let code = Span {
                    code: true,
                    ..style.clone()
                };
                (len, code, body)
            }),
            '*' if rest.starts_with("**") => emphasis(rest, "**").map(|(len, body)| {
                let bold = Span {
                    bold: true,
                    ..style.clone()
                };
                (len, bold, body)
            }),
            '*' if !before.is_some_and(|b| b.is_ascii_alphanumeric()) => {
                emphasis(rest, "*").map(|(len, body)| {
                    let italic = Span {
                        italic: true,
                        ..style.clone()
                    };
                    (len, italic, body)
                })
            }
            // Anything but a web address keeps its label and leads nowhere.
            '[' => link(rest).map(|(len, label, url)| {
                let link = Span {
                    link: links::is_web(url).then(|| url.to_owned()),
                    ..style.clone()
                };
                (len, link, label)
            }),
            'h' if style.link.is_none()
                && !before.is_some_and(|b| b.is_ascii_alphanumeric())
                && (rest.starts_with("https://") || rest.starts_with("http://")) =>
            {
                let end = rest
                    .find(|c: char| !c.is_ascii_graphic() || matches!(c, '<' | '>' | '"' | '`'))
                    .unwrap_or(rest.len());
                let url = rest[..end].trim_end_matches(['.', ',', ':', ';', ')', ']', '*']);
                let link = Span {
                    link: Some(url.to_owned()),
                    ..style.clone()
                };
                Some((url.len(), link, url))
            }
            _ => None,
        };
        match parsed {
            Some((len, inner, body)) => {
                push(spans, style, &plain);
                plain.clear();
                // Code and bare URLs are literal; the rest may nest.
                if inner.code || inner.link.as_deref() == Some(body) {
                    push(spans, &inner, body);
                } else {
                    scan(body, &inner, spans);
                }
                i += len;
            }
            None => {
                // An unmatched run stays as typed (streaming).
                let run = if matches!(c, '`' | '*') {
                    rest.chars().take_while(|&x| x == c).count()
                } else {
                    c.len_utf8()
                };
                plain.push_str(&rest[..run]);
                i += run;
            }
        }
    }
    push(spans, style, &plain);
}

/// "`code`" → (bytes consumed, body).
fn code_span(s: &str) -> Option<(usize, &str)> {
    let n = s.len() - s.trim_start_matches('`').len();
    let ticks = &s[..n];
    let mut from = n;
    loop {
        let at = from + s[from..].find(ticks)?;
        let run = s[at..].len() - s[at..].trim_start_matches('`').len();
        if run == n {
            let body = &s[n..at];
            let body = body
                .strip_prefix(' ')
                .and_then(|b| b.strip_suffix(' '))
                .unwrap_or(body);
            return Some((at + n, body));
        }
        from = at + run;
    }
}

fn emphasis<'a>(s: &'a str, mark: &str) -> Option<(usize, &'a str)> {
    let body = &s[mark.len()..];
    if body.starts_with(|c: char| c.is_whitespace() || c == '*') {
        return None;
    }
    let at = body
        .match_indices(mark)
        .map(|(at, _)| at)
        .find(|&at| at > 0 && !body[..at].ends_with(|c: char| c.is_whitespace() || c == '\\'))?;
    Some((mark.len() * 2 + at, &body[..at]))
}

/// "[label](url)" → (bytes consumed, label, url).
fn link(s: &str) -> Option<(usize, &str, &str)> {
    let close = s.find("](")?;
    let label = &s[1..close];
    let tail = &s[close + 2..];
    let end = tail.find(')')?;
    let url = tail[..end].trim();
    (!label.contains('\n') && !url.is_empty() && !url.contains(char::is_whitespace)).then_some((
        close + 2 + end + 1,
        label,
        url,
    ))
}

/// Layout of a paragraph, plus the byte ranges that are links.
fn paragraph(
    source: &str,
    style: TypeStyle,
    color: egui::Color32,
    p: &Palette,
) -> (LayoutJob, Vec<(std::ops::Range<usize>, String)>) {
    let mut out = LayoutJob::default();
    let mut links = Vec::new();
    for span in inline(source) {
        let weight = if span.bold { 600 } else { style.weight };
        let font = if span.code {
            theme::mono(INLINE_CODE_SIZE)
        } else {
            theme::font(TypeStyle { weight, ..style })
        };
        let mut format = TextFormat {
            font_id: font,
            color,
            line_height: Some(style.line_height),
            valign: Align::Center,
            italics: span.italic,
            ..TextFormat::default()
        };
        let start = out.text.len();
        if let Some(url) = span.link {
            format.underline = Stroke::new(1.0, p.text_muted);
            links.push((start..start + span.text.len(), url));
        }
        out.append(&span.text, 0.0, format);
    }
    (out, links)
}

/// Right click on any of a message's text: copy the whole source.
pub fn copy_menu(response: &Response, source: &str, out: &mut Actions) {
    ultima_egui::context_menu(response, 180.0, |ui| {
        let item = ultima_egui::MenuItem::new("메시지 복사").icon(icons::COPY);
        if ui.add(item).clicked() {
            out.push(Action::CopyText(source.to_owned()));
        }
    });
}

struct Renderer<'a, 'o> {
    p: Palette,
    style: TypeStyle,
    source: &'a str,
    phone: bool,
    out: &'o mut Actions,
}

impl Renderer<'_, '_> {
    fn text(&mut self, ui: &mut Ui, source: &str, style: TypeStyle, color: egui::Color32) {
        let (job, links) = paragraph(source, style, color, &self.p);
        let shown = job.clone();
        let response = ui.add(
            Label::new(job)
                .selectable(true)
                .wrap()
                .sense(Sense::click()),
        );
        if !links.is_empty()
            && let Some(pointer) = response.hover_pos()
        {
            // Which link is under the pointer: lay the same job out again
            // (egui caches it) and hit-test.
            let mut shown = shown;
            shown.wrap.max_width = ui.max_rect().width();
            let galley = ui.fonts_mut(|f| f.layout_job(shown));
            let at = pointer - response.rect.min;
            let cursor = galley.cursor_from_pos(at);
            let byte = galley
                .text()
                .char_indices()
                .nth(cursor.index.0)
                .map_or(galley.text().len(), |(b, _)| b);
            if let Some((_, url)) = links.iter().find(|(r, _)| r.contains(&byte)) {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                if response.clicked() {
                    self.out.push(Action::OpenUrl(url.clone()));
                }
                response.clone().on_hover_text_at_pointer(url);
            }
        }
        copy_menu(&response, self.source, self.out);
    }

    /// Fenced code and tables: a tone box, no wrapping, copy on hover.
    fn code(&mut self, ui: &mut Ui, index: usize, code: &str) {
        let p = self.p;
        let frame = surface(p.card, theme::radius::CONTROL, Margin::symmetric(12, 8));
        let shown = frame.show(ui, |ui| {
            ui.set_width(ui.available_width());
            ScrollArea::horizontal()
                .id_salt(("code", index))
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    let mut format = TextFormat::simple(theme::mono(theme::text::MONO_MD), p.text);
                    format.line_height = Some(CODE_LINE_H);
                    format.valign = Align::Center;
                    let job = LayoutJob::single_section(code.to_owned(), format);
                    let response = ui.add(Label::new(job).selectable(true).extend());
                    copy_menu(&response, self.source, self.out);
                });
        });
        let rect = shown.response.rect;
        let id = ui.scope_id().with(("copied", index));
        let now = ui.input(|i| i.time);
        let copied = ui
            .data(|d| d.get_temp::<f64>(id))
            .is_some_and(|at| now - at < 2.0);
        if copied || self.phone || ui.rect_contains_pointer(rect) {
            let size = vec2(layout::ICON_BUTTON, layout::ICON_BUTTON);
            let at = egui::pos2(rect.right() - space::XS - size.x, rect.top() + 6.0);
            let button = egui::Rect::from_min_size(at, size);
            ui.painter()
                .rect_filled(button, theme::radius::CONTROL, p.card);
            let mut child = ui.new_child(UiBuilder::new().max_rect(button));
            let glyph = if copied { icons::CHECK } else { icons::COPY };
            if icon_button(&mut child, glyph, "코드 복사", false, true).clicked() {
                self.out.push(Action::CopyText(code.to_owned()));
                ui.data_mut(|d| d.insert_temp(id, now));
            }
            if copied {
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_millis(250));
            }
        }
    }
}

/// An agent message. Blocks are 8 apart, list items 2.
pub fn show(ui: &mut Ui, source: &str, style: TypeStyle, phone: bool, out: &mut Actions) {
    let p = theme::palette(ui.ctx());
    let mut r = Renderer {
        p,
        style,
        source,
        phone,
        out,
    };
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
        let mut after_item = false;
        for (index, node) in parse(source).iter().enumerate() {
            let is_item = matches!(node, Node::Item { .. });
            if index > 0 {
                ui.add_space(if is_item && after_item {
                    2.0
                } else {
                    space::SM
                });
            }
            after_item = is_item;
            match node {
                Node::Paragraph(text) => r.text(ui, text, r.style, r.p.text),
                Node::Heading(level, text) => {
                    let heading = if *level <= 2 {
                        theme::text::TITLE
                    } else {
                        TypeStyle {
                            weight: 600,
                            ..r.style
                        }
                    };
                    r.text(ui, text, heading, r.p.text);
                }
                Node::Item {
                    depth,
                    marker,
                    text,
                } => {
                    ui.horizontal_top(|ui| {
                        ui.add_space(MARKER_W * (*depth).min(4) as f32);
                        let marker_job = job(marker.as_str(), r.style, r.p.text_muted);
                        let used = ui.add(Label::new(marker_job).selectable(true).extend());
                        ui.add_space((MARKER_W - used.rect.width()).max(space::XS));
                        ui.vertical(|ui| r.text(ui, text, r.style, r.p.text));
                    });
                }
                Node::Quote(text) => {
                    ui.horizontal_top(|ui| {
                        ui.add_space(space::MD);
                        ui.vertical(|ui| r.text(ui, text, r.style, r.p.text_muted));
                    });
                }
                Node::Code(code) | Node::Table(code) => r.code(ui, index, code),
                Node::Rule => ui.add_space(space::SM),
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks() {
        let got = parse(
            "# 제목\n첫 줄\n둘째 줄\n\n- a\n  이어짐\n2. b\n```rs\nfn x() {}\n\n```\n|a|b|\n|-|-|\n> q\n---",
        );
        assert_eq!(
            got,
            vec![
                Node::Heading(1, "제목".into()),
                Node::Paragraph("첫 줄\n둘째 줄".into()),
                Node::Item {
                    depth: 0,
                    marker: "•".into(),
                    text: "a 이어짐".into()
                },
                Node::Item {
                    depth: 0,
                    marker: "2.".into(),
                    text: "b".into()
                },
                Node::Code("fn x() {}\n".into()),
                Node::Table("|a|b|\n|-|-|".into()),
                Node::Quote("q".into()),
                Node::Rule,
            ]
        );
        // Still streaming: the open fence is code to the end.
        assert_eq!(parse("```\nlet a"), vec![Node::Code("let a".into())]);
    }

    #[test]
    fn inline_spans() {
        let text = |s: &str| {
            inline(s)
                .into_iter()
                .map(|s| (s.text, s.code, s.bold, s.link.is_some()))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            text("a `b*c` **d** [e](https://e.dev) https://x.dev/a. f"),
            [
                ("a ".into(), false, false, false),
                ("b*c".into(), true, false, false),
                (" ".into(), false, false, false),
                ("d".into(), false, true, false),
                (" ".into(), false, false, false),
                ("e".into(), false, false, true),
                (" ".into(), false, false, false),
                ("https://x.dev/a".into(), false, false, true),
                (". f".into(), false, false, false),
            ]
        );
        // Unclosed marks and plain asterisks stay as typed.
        for s in ["`a", "2 * 3 * 4", "**굵게", "src/*.rs", "__init__"] {
            assert_eq!(text(s), [(s.into(), false, false, false)], "{s}");
        }
    }

    /// The agent writes these, and a click must not run or open anything.
    #[test]
    fn only_web_links_are_links() {
        let p = theme::palette(&egui::Context::default());
        let links = |s: &str| paragraph(s, theme::text::BODY, p.text, &p).1;
        for url in [
            "javascript:alert(localStorage)",
            "JAVASCRIPT:alert%281%29",
            "data:text/html,x",
            "file:///etc/passwd",
            "x-apple.systempreferences:x",
            "src/main.rs",
        ] {
            let source = format!("see [**here**]({url}) now");
            assert_eq!(links(&source), [], "{url}");
            let text: String = inline(&source).into_iter().map(|s| s.text).collect();
            assert!(text.starts_with("see here"), "{text}");
        }
        assert_eq!(
            links("[a](https://a.dev) [b](http://b.dev)"),
            [
                (0..1, "https://a.dev".to_owned()),
                (2..3, "http://b.dev".to_owned())
            ]
        );
    }
}
