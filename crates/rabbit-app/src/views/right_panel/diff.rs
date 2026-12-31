//! Diff tab: changed files, then the selected file's unified diff. Only visible
//! lines are painted; long lines scroll sideways under a fixed number gutter.

use std::collections::HashMap;

use egui::{
    Align2, Color32, CornerRadius, Rect, Role, ScrollArea, Sense, Ui, WidgetInfo, pos2, vec2,
};
use rabbit_protocol::{
    DiffFile, DiffLineKind, DiffState, FileChange, FileDiff, Hunk, Request, SessionId,
    SessionSummary,
};

use super::{RightPanelState, elided, fit_path, galley, line_at, notice, section_head};
use crate::action::{Action, Actions};
use crate::theme::{self, layout, space};
use crate::ui_state::View;

/// `@@` row: 4 above and below a 19 line.
const HUNK_H: f32 = 27.0;
/// Selected file's path row.
const FILE_HEAD_H: f32 = 32.0;

#[derive(Debug, Default)]
pub(super) struct DiffCache {
    /// Per session: which file list was last seen, and how many came before it.
    seen: HashMap<SessionId, (usize, u64)>,
    /// The file list generation each file's diff was last requested under.
    asked: HashMap<(SessionId, String), u64>,
    /// Widest code line of the shown diff, keyed by its hunk allocation.
    width: Option<((usize, usize), f32)>,
}

impl DiffCache {
    /// A new `GetDiff` reply is a new allocation: count them.
    fn generation(&mut self, session: &SessionId, files: &[DiffFile]) -> u64 {
        let key = files.as_ptr() as usize;
        let seen = self.seen.entry(session.clone()).or_insert((key, 0));
        if seen.0 != key {
            *seen = (key, seen.1 + 1);
        }
        seen.1
    }
}

pub(super) fn show(
    ui: &mut Ui,
    view: &View,
    session: &SessionSummary,
    state: &mut RightPanelState,
    out: &mut Actions,
) {
    let Some(entry) = view.store.diff(&session.id) else {
        notice(
            ui,
            if view.can_act() {
                "불러오는 중"
            } else {
                "rabbitd에 연결되면 불러와요"
            },
        );
        return;
    };
    match &entry.diff.state {
        DiffState::Ready => {}
        DiffState::NotARepository => {
            notice(ui, "git 저장소가 아니라 바뀐 파일을 추적하지 않아요");
            return;
        }
        DiffState::Unavailable { message } => {
            notice(ui, message);
            return;
        }
    }
    let files = &entry.diff.files;
    if files.is_empty() {
        notice(ui, "바뀐 파일이 없어요");
        return;
    }
    let generation = state.diff.generation(&session.id, files);
    let selected = state
        .selected_file
        .as_deref()
        .and_then(|path| files.iter().find(|f| f.path == path))
        .unwrap_or(&files[0]);

    let (added, removed) = files
        .iter()
        .fold((0, 0), |(a, d), f| (a + f.additions, d + f.deletions));
    section_head(
        ui,
        &format!("바뀐 파일 {}", files.len()),
        &format!("+{added} -{removed}"),
        theme::mono(theme::text::MONO_SM),
    );
    file_list(ui, session, files, &selected.path, out);
    ui.add_space(space::MD);
    file_head(ui, &selected.path);

    let key = (session.id.clone(), selected.path.clone());
    let shown = view.store.file_diff(&session.id, &selected.path);
    if view.can_act() && state.diff.asked.get(&key) != Some(&generation) {
        let before = state.diff.asked.insert(key, generation);
        if shown.is_none() {
            out.push(Action::OpenFileDiff {
                session: session.id.clone(),
                path: selected.path.clone(),
            });
        } else if before.is_some() {
            // Cached, but the file list is newer: fetch the lines again.
            out.request(Request::GetFileDiff {
                session_id: session.id.clone(),
                path: selected.path.clone(),
            });
        }
    }
    match shown {
        Some(diff) if diff.file.binary => notice(ui, "바이너리 파일이라 내용은 보여주지 않아요"),
        Some(diff) if diff.hunks.is_empty() && !diff.truncated => {
            notice(ui, "줄 단위로 바뀐 내용이 없어요");
        }
        Some(diff) => lines(ui, session, diff, &mut state.diff.width),
        None => notice(ui, "불러오는 중"),
    }
}

/// Up to 40% of what is left, then it scrolls.
fn file_list(
    ui: &mut Ui,
    session: &SessionSummary,
    files: &[DiffFile],
    selected: &str,
    out: &mut Actions,
) {
    let rows = ((ui.available_height() * 0.4) / layout::ROW_H)
        .floor()
        .max(3.0);
    ScrollArea::vertical()
        .id_salt(("changed-files", &session.id))
        .max_height(rows * layout::ROW_H)
        .auto_shrink([false, true])
        .show_rows(ui, layout::ROW_H, files.len(), |ui, range| {
            for file in &files[range] {
                if file_row(ui, file, file.path == selected) {
                    out.push(Action::OpenFileDiff {
                        session: session.id.clone(),
                        path: file.path.clone(),
                    });
                }
            }
        });
}

/// `path  +5 -14`, 32 high, full width.
fn file_row(ui: &mut Ui, file: &DiffFile, selected: bool) -> bool {
    let p = theme::palette(ui.ctx());
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), layout::ROW_H), Sense::click());
    response.widget_info(|| WidgetInfo::selected(Role::Button, true, selected, file.path.as_str()));
    let radius = CornerRadius::same(theme::radius::CONTROL as u8);
    if selected {
        ui.painter().rect_filled(rect, radius, p.selected);
    } else if response.hovered() {
        ui.painter().rect_filled(rect, radius, p.hover);
    }
    super::focus_ring(ui, &response, rect.shrink(4.0));

    let color = if selected { p.text_muted } else { p.text_faint };
    let counts = if file.binary {
        "바이너리".to_owned()
    } else {
        format!("+{} -{}", file.additions, file.deletions)
    };
    let meta = match file.change {
        FileChange::Added => format!("새 파일 {counts}"),
        FileChange::Deleted => format!("삭제 {counts}"),
        FileChange::Modified => counts,
    };
    let meta_font = theme::font(theme::text::META);
    let meta_w = galley(ui, &meta, meta_font.clone(), color).size().x;
    let font = theme::font(theme::text::BODY);
    let room = rect.width() - 2.0 * space::MD - space::SM - meta_w;
    let short = file.path.strip_prefix("src/").unwrap_or(&file.path);
    let name = fit_path(short, |s| {
        galley(ui, s, font.clone(), p.text).size().x <= room
    });
    let cy = rect.center().y;
    let right = elided(ui, rect.left() + space::MD, cy, &name, font, p.text, room);
    line_at(ui, right + space::SM, cy, &meta, meta_font, color);
    response.on_hover_text(&file.path).clicked()
}

fn file_head(ui: &mut Ui, path: &str) {
    let p = theme::palette(ui.ctx());
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), FILE_HEAD_H), Sense::hover());
    response.widget_info(|| WidgetInfo::labeled(Role::Label, true, path));
    let font = theme::mono(theme::text::MONO_SM);
    let room = rect.width() - 2.0 * space::MD;
    let name = fit_path(path, |s| {
        galley(ui, s, font.clone(), p.text).size().x <= room
    });
    elided(
        ui,
        rect.left() + space::MD,
        rect.center().y,
        &name,
        font,
        p.text,
        room,
    );
    response.on_hover_text(path);
}

/// Column positions, measured from the visible left edge.
#[derive(Clone, Copy)]
struct Columns {
    number_w: f32,
    /// Where the tinted code cell starts.
    tint: f32,
    sign: f32,
    code: f32,
}

impl Columns {
    fn new(diff: &FileDiff, char_w: f32) -> Self {
        let largest = diff
            .hunks
            .iter()
            .filter_map(|h| {
                h.lines
                    .iter()
                    .rev()
                    .find_map(|l| l.old_number.max(l.new_number))
            })
            .max()
            .unwrap_or(0);
        let digits = largest.checked_ilog10().map_or(1, |n| n + 1);
        let number_w = (digits as f32 * char_w).ceil().max(layout::DIFF_NUMBER_W);
        // pad 12 · old · 4 · new · pad 4 | pad 4 · sign · 4 · code
        let tint = space::MD + 2.0 * number_w + 2.0 * space::XS;
        let sign = tint + space::XS;
        let code = sign + char_w + space::XS;
        Self {
            number_w,
            tint,
            sign,
            code,
        }
    }
}

fn shown_text(line: &str) -> String {
    line.trim_end_matches('\r').replace('\t', "    ")
}

fn widest(ui: &Ui, diff: &FileDiff) -> f32 {
    let font = theme::mono(theme::text::MONO_SM);
    ui.painter().fonts_mut(|fonts| {
        let mut known: HashMap<char, f32> = HashMap::new();
        let mut width = |s: &str| -> f32 {
            s.chars()
                .map(|c| {
                    *known
                        .entry(c)
                        .or_insert_with(|| fonts.glyph_width(&font, c))
                })
                .sum()
        };
        diff.hunks
            .iter()
            .flat_map(|hunk| {
                std::iter::once(hunk.header.as_str())
                    .chain(hunk.lines.iter().map(|l| l.text.as_str()))
            })
            .map(|s| width(&shown_text(s)))
            .fold(0.0, f32::max)
    })
}

/// Height of a hunk with its `@@` row.
fn hunk_height(hunk: &Hunk) -> f32 {
    HUNK_H + hunk.lines.len() as f32 * layout::DIFF_LINE_H
}

/// Which of `count` lines starting at `top` fall inside `from..to`.
pub(super) fn visible_lines(top: f32, count: usize, from: f32, to: f32) -> std::ops::Range<usize> {
    let first = ((from - top) / layout::DIFF_LINE_H).floor().max(0.0) as usize;
    let end = ((to - top) / layout::DIFF_LINE_H).ceil().max(0.0) as usize;
    first.min(count)..end.min(count)
}

fn lines(
    ui: &mut Ui,
    session: &SessionSummary,
    diff: &FileDiff,
    cache: &mut Option<((usize, usize), f32)>,
) {
    let p = theme::palette(ui.ctx());
    let font = theme::mono(theme::text::MONO_SM);
    let char_w = ui.painter().fonts_mut(|f| f.glyph_width(&font, '0'));
    let key = (diff.hunks.as_ptr() as usize, diff.hunks.len());
    let widest = match cache {
        Some((k, w)) if *k == key => *w,
        _ => {
            let w = widest(ui, diff);
            *cache = Some((key, w));
            w
        }
    };
    let columns = Columns::new(diff, char_w);
    let content_w = columns.code + widest + space::MD;
    let more = if diff.truncated {
        layout::DIFF_LINE_H
    } else {
        0.0
    };
    let content_h = diff.hunks.iter().map(hunk_height).sum::<f32>() + more + space::SM;

    ScrollArea::both()
        .id_salt(("diff", &session.id, &diff.file.path))
        .auto_shrink([false, false])
        .show_viewport(ui, |ui, viewport| {
            let size = vec2(content_w.max(viewport.width()), content_h);
            let (area, _) = ui.allocate_exact_size(size, Sense::hover());
            // What is on screen, in window coordinates.
            let left = area.left() + viewport.min.x;
            let right = left + viewport.width();
            let painter = ui.painter();
            let code_clip = painter.clip_rect().intersect(Rect::from_min_max(
                pos2(left + columns.code, area.top()),
                pos2(right, area.bottom()),
            ));
            let code_painter = painter.with_clip_rect(code_clip);
            let text = |painter: &egui::Painter, x: f32, cy: f32, s: &str, color: Color32| {
                painter.text(pos2(x, cy), Align2::LEFT_CENTER, s, font.clone(), color);
            };

            let mut top = 0.0;
            for hunk in &diff.hunks {
                let height = hunk_height(hunk);
                if top + height >= viewport.min.y && top <= viewport.max.y {
                    text(
                        painter,
                        area.left() + space::MD,
                        area.top() + top + HUNK_H / 2.0,
                        &shown_text(&hunk.header),
                        p.text_faint,
                    );
                    let first = top + HUNK_H;
                    for i in visible_lines(first, hunk.lines.len(), viewport.min.y, viewport.max.y)
                    {
                        let line = &hunk.lines[i];
                        let y = area.top() + first + i as f32 * layout::DIFF_LINE_H;
                        let cy = y + layout::DIFF_LINE_H / 2.0;
                        let (sign, tint) = match line.kind {
                            DiffLineKind::Added => ("+", Some(p.added_bg)),
                            DiffLineKind::Removed => ("-", Some(p.removed_bg)),
                            DiffLineKind::Context => (" ", None),
                        };
                        if let Some(tint) = tint {
                            let cell = Rect::from_min_max(
                                pos2(left + columns.tint, y),
                                pos2(right, y + layout::DIFF_LINE_H),
                            );
                            painter.rect_filled(cell, 0.0, tint);
                        }
                        for (n, number) in [line.old_number, line.new_number].iter().enumerate() {
                            let Some(number) = number else { continue };
                            let edge = left
                                + space::MD
                                + columns.number_w
                                + n as f32 * (columns.number_w + space::XS);
                            painter.text(
                                pos2(edge, cy),
                                Align2::RIGHT_CENTER,
                                number,
                                font.clone(),
                                p.text_faint,
                            );
                        }
                        text(painter, left + columns.sign, cy, sign, p.text_muted);
                        text(
                            &code_painter,
                            area.left() + columns.code,
                            cy,
                            &shown_text(&line.text),
                            p.text,
                        );
                    }
                }
                top += height;
            }
            if diff.truncated {
                text(
                    painter,
                    left + space::MD,
                    area.top() + top + layout::DIFF_LINE_H / 2.0,
                    "너무 길어서 여기까지만 보여요",
                    p.text_faint,
                );
            }
        });
}
