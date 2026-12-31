//! Timeline (spec §4): the scrolling 720 lane — markers, user bubbles, agent
//! turns, tool rows — and where cards go. Owner: timeline author (cards are
//! drawn by `views::cards`).
//!
//! The list is virtualized: the timeline is cut into entries, only the ones
//! near the viewport are drawn, and their measured heights are cached. The
//! view follows the newest entry until the user scrolls up; from then on the
//! first entry on screen is held still while heights above it change (lazy
//! measuring, older pages arriving).

mod markdown;
mod tools;
mod working;

use std::collections::HashMap;

use egui::text::{LayoutJob, TextFormat};
use egui::{
    Align, Color32, Id, Label, Layout, Margin, Rect, ScrollArea, Sense, Ui, UiBuilder, pos2, vec2,
};
use rabbit_protocol::{
    DesignPhase, ItemBody, ItemId, Mode, ModeApplication, SessionId, SessionStatus, SessionSummary,
    SkillSupport, TimelineItem, ToolStatus, TurnOutcome,
};
use ultima_egui::icons;
use ultima_egui::tokens::TypeStyle;

use super::cards::{self, CardsState};
use super::{attachments, glyph, header::harness_name, surface, text};
use crate::action::{Action, Actions};
use crate::state::Timeline;
use crate::theme::{self, icon, layout, space};
use crate::ui_state::{Layout as ScreenLayout, View};

pub use tools::tool_rows;

/// Entries this far outside the viewport are drawn (and measured) too.
const OVERSCAN: f32 = 300.0;
/// A `LoadOlder` without an answer may be sent again after this long.
const OLDER_RETRY_SECS: f64 = 10.0;

#[derive(Debug, Default)]
pub struct TimelineState {
    session: Option<SessionId>,
    /// Lane width the cached heights were measured at.
    width: f32,
    heights: HashMap<Id, f32>,
    /// Scroll offset after last frame's input.
    offset: f32,
    /// Keep the newest entry in view.
    follow: bool,
    /// Entry held still while not following: key and its top.
    anchor: Option<(Id, f32)>,
    last_item: Option<ItemId>,
    /// `LoadOlder` in flight: the item it asked before, and when.
    older: Option<(ItemId, f64)>,
}

/// Tool names whose children are a subagent's work.
pub fn is_subagent(name: &str) -> bool {
    matches!(name, "Task" | "Agent" | "subagent")
}

/// Fills `ui` (the lane width; the shell already centred it).
pub fn show(
    ui: &mut Ui,
    view: &View,
    state: &mut TimelineState,
    cards_state: &mut CardsState,
    out: &mut Actions,
) {
    let p = theme::palette(ui.ctx());
    let (Some(session), Some(timeline)) = (view.session(), view.timeline()) else {
        return hint(ui, view.session().is_some(), p.text_faint);
    };
    if timeline.is_loading() {
        return hint(ui, true, p.text_faint);
    }

    if state.session.as_ref() != Some(&session.id) {
        *state = TimelineState {
            session: Some(session.id.clone()),
            follow: true,
            ..TimelineState::default()
        };
    }
    let width = ui.available_width();
    let view_h = ui.available_height();
    if (width - state.width).abs() > 0.5 {
        state.heights.clear();
        state.width = width;
    }

    // Sending a message always brings the newest entry back into view.
    let last = timeline.items.last();
    if last.map(|i| &i.id) != state.last_item.as_ref() {
        if last.is_some_and(|i| matches!(i.body, ItemBody::UserMessage { .. })) {
            state.follow = true;
        }
        state.last_item = last.map(|i| i.id.clone());
    }

    let top: Vec<&TimelineItem> = timeline
        .items
        .iter()
        .filter(|i| i.parent.is_none())
        .collect();
    let opened = |item: &TimelineItem| {
        ui.data(|d| d.get_temp::<bool>(group_id(item)))
            .unwrap_or(false)
    };
    let entries = entries(view, session, &top, &opened);
    let mut heights: Vec<f32> = entries
        .iter()
        .map(|e| {
            let cached = state.heights.get(&e.key).copied();
            cached.unwrap_or_else(|| estimate(e, view.layout, width))
        })
        .collect();

    // Short timelines sit at the bottom, next to the composer; the mockup
    // review screen starts at the top (as drawn in Figma).
    let align_top = session.design.phase == DesignPhase::AwaitingApproval;
    let pad_bottom = match view.layout {
        ScreenLayout::Desktop => space::TIMELINE_BOTTOM,
        ScreenLayout::Phone => space::SM,
    };
    let place = |heights: &[f32]| place(&entries, heights, pad_bottom, view_h, align_top);
    let (tops, total) = place(&heights);
    let max = (total - view_h).max(0.0);
    let jump = if state.follow {
        Some(max)
    } else {
        state.anchor.and_then(|(key, was)| {
            let at = entries.iter().position(|e| e.key == key)?;
            let delta = tops[at] - was;
            (delta.abs() > 0.5).then(|| (state.offset + delta).clamp(0.0, max))
        })
    };
    let before = jump.unwrap_or(state.offset);

    let mut scroll = ScrollArea::vertical()
        .id_salt(("timeline", &session.id))
        .auto_shrink([false, false]);
    if let Some(offset) = jump {
        scroll = scroll.vertical_scroll_offset(offset);
        // The bounce would pull the new offset back to last frame's end.
        ui.spacing_mut().scroll.kinetic.rubber_band = false;
    }
    let mut changed = false;
    let mut lane = Lane {
        view,
        session,
        top: &top,
        all: &timeline.items,
        cards: cards_state,
        out,
    };
    let output = scroll.show_viewport(ui, |ui, viewport| {
        let origin = ui.max_rect().min;
        let first = tops
            .iter()
            .zip(&heights)
            .position(|(y, h)| y + h >= viewport.min.y - OVERSCAN)
            .unwrap_or(entries.len());
        let mut y = tops.get(first).copied().unwrap_or(0.0);
        for (i, entry) in entries.iter().enumerate().skip(first) {
            if i > first {
                y += entry.gap;
            }
            if y > viewport.max.y + OVERSCAN {
                break;
            }
            let rect = Rect::from_min_size(origin + vec2(0.0, y), vec2(width, 100_000.0));
            let mut child = ui.new_child(
                UiBuilder::new()
                    .scope_id(entry.key)
                    .max_rect(rect)
                    .layout(Layout::top_down(Align::Min)),
            );
            child.spacing_mut().item_spacing = vec2(space::SM, space::MD);
            lane.draw(&mut child, entry);
            let h = child.min_rect().height();
            changed |= (h - heights[i]).abs() > 0.5;
            heights[i] = h;
            state.heights.insert(entry.key, h);
            y += h;
        }
        let (tops, total) = place(&heights);
        ui.allocate_rect(
            Rect::from_min_size(origin, vec2(width, total)),
            Sense::hover(),
        );
        tops
    });

    let tops = output.inner;
    state.offset = output.state.unclamped_offset().y;
    let max = (output.content_size.y - output.inner_rect.height()).max(0.0);
    let toggled = ui
        .data_mut(|d| d.remove_temp::<bool>(tools::toggled_id()))
        .is_some();
    if toggled {
        // Opening a row must not move it.
        state.follow = false;
    } else if state.offset >= max - 0.5 {
        state.follow = true;
    } else if state.offset < before - 0.5 {
        state.follow = false;
    }
    state.anchor = tops
        .iter()
        .position(|&y| y >= state.offset)
        .or_else(|| tops.len().checked_sub(1))
        .map(|i| (entries[i].key, tops[i]));
    if changed || (state.follow && state.offset < max - 0.5) {
        ui.ctx().request_discard("timeline heights changed");
        ui.ctx().request_repaint();
    }

    load_older(ui, view, state, &session.id, timeline, view_h, out);
}

fn hint(ui: &mut Ui, has_session: bool, color: Color32) {
    let hint = if has_session {
        "불러오는 중"
    } else {
        "세션을 고르세요"
    };
    ui.centered_and_justified(|ui| {
        text(ui, hint, theme::text::META, color);
    });
}

/// Near the top of what is loaded: ask for the page before it.
fn load_older(
    ui: &Ui,
    view: &View,
    state: &mut TimelineState,
    session: &SessionId,
    timeline: &Timeline,
    view_h: f32,
    out: &mut Actions,
) {
    if !view.can_act() {
        state.older = None;
        return;
    }
    let Some(first) = timeline.items.first() else {
        return;
    };
    if !timeline.has_more || state.offset > view_h {
        return;
    }
    let now = ui.input(|i| i.time);
    let waiting = state
        .older
        .as_ref()
        .is_some_and(|(id, at)| *id == first.id && now - at < OLDER_RETRY_SECS);
    if !waiting {
        state.older = Some((first.id.clone(), now));
        out.push(Action::LoadOlder {
            session: session.clone(),
            before: first.id.clone(),
        });
    }
}

// ---------------------------------------------------------------------------
// Entries

enum Kind<'a> {
    Marker(&'a ModeApplication),
    Ended(&'a TurnOutcome),
    Answered(&'a TimelineItem),
    Bubble(&'a TimelineItem),
    /// Agent text; `true` on the first of a turn (name and time above it).
    Reply(&'a TimelineItem, bool),
    Tool(&'a TimelineItem),
    /// Over a finished run of tool rows and answers, which it folds away.
    Group {
        first: &'a TimelineItem,
        label: String,
        open: bool,
    },
    /// A run of subagent calls: indices into the top-level items.
    Subagents(std::ops::Range<usize>),
    StageProblem,
    MockupReview,
    /// What the running turn is doing, under everything else.
    Working,
}

struct Entry<'a> {
    key: Id,
    /// Space above it.
    gap: f32,
    kind: Kind<'a>,
}

fn group_id(first: &TimelineItem) -> Id {
    Id::unique(("timeline-group-open", &first.id))
}

/// A row that folds: a tool call that is not a subagent's, or an answer.
fn folds(item: &TimelineItem) -> bool {
    match &item.body {
        ItemBody::ToolCall { name, .. } => !is_subagent(name),
        ItemBody::Question { answers, .. } => answers.is_some(),
        _ => false,
    }
}

/// "도구 5번 · 파일 1개 수정 · 1분 20초"
fn group_label(view: &View, run: &[&TimelineItem]) -> String {
    let mut files = std::collections::HashSet::new();
    let (mut failed, mut end) = (0, 0);
    for item in run {
        let ItemBody::ToolCall {
            name,
            summary,
            status,
            ended_at,
            ..
        } = &item.body
        else {
            continue;
        };
        let edits = ["edit", "write", "multiedit", "notebookedit", "patch"];
        match status {
            ToolStatus::Succeeded if edits.contains(&name.to_ascii_lowercase().as_str()) => {
                files.insert(summary.as_str());
            }
            ToolStatus::Failed | ToolStatus::Denied => failed += 1,
            _ => {}
        }
        end = end.max(ended_at.unwrap_or(0));
    }
    let mut label = format!("도구 {}번", run.len());
    if !files.is_empty() {
        label += &format!(" · 파일 {}개 수정", files.len());
    }
    // A folded failure must not look like success.
    if failed > 0 {
        label += &format!(" · 실패 {failed}");
    }
    let start = run.first().map_or(0, |i| i.created_at);
    if end >= start + 1000 {
        label += &format!(" · {}", view.clock.elapsed(start, end));
    }
    label
}

fn entries<'a>(
    view: &View,
    session: &'a SessionSummary,
    top: &[&'a TimelineItem],
    opened: &dyn Fn(&TimelineItem) -> bool,
) -> Vec<Entry<'a>> {
    let mut entries: Vec<Entry<'a>> = Vec::with_capacity(top.len());
    // Inside an agent turn: its text, then the work that followed it.
    let mut in_turn = false;
    let mut push = |tag: u8, id: &str, kind: Kind<'a>| {
        let row = |k: &Kind| matches!(k, Kind::Tool(_) | Kind::Group { .. } | Kind::Answered(_));
        let tool = row(&kind);
        let work = tool || matches!(kind, Kind::Subagents(_) | Kind::Working);
        let gap = match entries.last() {
            None => 0.0,
            // Tool rows stack without space.
            Some(prev) if tool && row(&prev.kind) => 0.0,
            Some(_) if work && in_turn => space::SM,
            Some(_) => space::MD,
        };
        in_turn = matches!(kind, Kind::Reply(..)) || (work && in_turn);
        let key = Id::unique(("timeline", &session.id, tag, id));
        entries.push(Entry { key, gap, kind });
    };
    // Rows of a turn that ended fold.
    let ended = top
        .iter()
        .rposition(|i| matches!(i.body, ItemBody::TurnEnded { .. }));
    let mut named_turn = None;
    let mut i = 0;
    while i < top.len() {
        let item = top[i];
        let id = item.id.0.as_str();
        if folds(item) && ended.is_some_and(|end| end > i) {
            let run: Vec<&TimelineItem> =
                top[i..].iter().copied().take_while(|t| folds(t)).collect();
            if run.len() > 1 {
                let open = opened(item);
                let label = group_label(view, &run);
                push(
                    1,
                    id,
                    Kind::Group {
                        first: item,
                        label,
                        open,
                    },
                );
                if open {
                    for item in &run {
                        let kind = match item.body {
                            ItemBody::ToolCall { .. } => Kind::Tool(item),
                            _ => Kind::Answered(item),
                        };
                        push(0, item.id.0.as_str(), kind);
                    }
                }
                i += run.len();
                continue;
            }
        }
        match &item.body {
            ItemBody::ToolCall { name, .. } if is_subagent(name) => {
                let run = top[i..]
                    .iter()
                    .take_while(
                        |t| matches!(&t.body, ItemBody::ToolCall { name, .. } if is_subagent(name)),
                    )
                    .count();
                push(0, id, Kind::Subagents(i..i + run));
                i += run;
                continue;
            }
            ItemBody::ToolCall { .. } => push(0, id, Kind::Tool(item)),
            ItemBody::UserMessage { .. } => push(0, id, Kind::Bubble(item)),
            ItemBody::AssistantText { .. } => {
                let header = item.turn.is_none() || item.turn != named_turn;
                named_turn = item.turn;
                push(0, id, Kind::Reply(item, header));
            }
            ItemBody::ModeApplied(application) => push(0, id, Kind::Marker(application)),
            // Waits above the input until answered (`cards::pending_prompts`).
            ItemBody::Question { answers: None, .. } => {}
            ItemBody::Question { .. } => push(0, id, Kind::Answered(item)),
            ItemBody::TurnEnded { outcome } => {
                if *outcome != TurnOutcome::Completed {
                    push(0, id, Kind::Ended(outcome));
                }
            }
        }
        i += 1;
    }
    if session.design.problem.is_some() {
        push(2, "", Kind::StageProblem);
    }
    if session.design.phase == DesignPhase::AwaitingApproval {
        push(3, "", Kind::MockupReview);
    }
    if session.status == SessionStatus::Running {
        push(4, "", Kind::Working);
    }
    entries
}

/// Top of every entry in content coordinates, and the content height. Content
/// shorter than the viewport fills it, pushed down unless `align_top`.
fn place(
    entries: &[Entry],
    heights: &[f32],
    pad_bottom: f32,
    view_h: f32,
    align_top: bool,
) -> (Vec<f32>, f32) {
    let mut y = space::TIMELINE_TOP;
    let mut tops: Vec<f32> = entries
        .iter()
        .zip(heights)
        .map(|(entry, h)| {
            let top = y + entry.gap;
            y = top + h;
            top
        })
        .collect();
    let total = y + pad_bottom;
    if total < view_h && !align_top {
        for top in &mut tops {
            *top += view_h - total;
        }
    }
    (tops, total.max(view_h))
}

/// Height guess for an entry not drawn yet.
fn estimate(entry: &Entry, screen: ScreenLayout, width: f32) -> f32 {
    let lines = |item: &TimelineItem, width: f32| match &item.body {
        ItemBody::UserMessage { text, .. } | ItemBody::AssistantText { text, .. } => text
            .lines()
            .map(|l| ((l.chars().count() as f32 * 9.0) / width).ceil().max(1.0))
            .sum::<f32>()
            .max(1.0),
        _ => 1.0,
    };
    match &entry.kind {
        Kind::Marker(_) | Kind::Ended(_) => 16.0,
        Kind::Bubble(item) => {
            let max_w = match screen {
                ScreenLayout::Desktop => layout::BUBBLE_MAX_W,
                ScreenLayout::Phone => layout::PHONE_BUBBLE_MAX_W,
            };
            let images = match &item.body {
                ItemBody::UserMessage { images, .. } => {
                    attachments::strip_height(images.len(), max_w.min(width))
                }
                _ => 0.0,
            };
            images + 16.0 + 20.0 * lines(item, layout::BUBBLE_MAX_W.min(width))
        }
        Kind::Reply(item, header) => {
            let head = if *header { 24.0 } else { 0.0 };
            head + 20.0 * lines(item, width)
        }
        Kind::Tool(_) | Kind::Group { .. } | Kind::Answered(_) => match screen {
            ScreenLayout::Desktop => layout::TOOL_ROW_H,
            ScreenLayout::Phone => layout::PHONE_TOOL_ROW_H,
        },
        Kind::Subagents(run) => 56.0 + layout::TOOL_ROW_H * run.len() as f32,
        Kind::StageProblem => 100.0,
        Kind::MockupReview => 360.0,
        Kind::Working => working::HEIGHT,
    }
}

struct Lane<'a, 'v> {
    view: &'a View<'v>,
    session: &'a SessionSummary,
    top: &'a [&'a TimelineItem],
    /// Subagents' items too.
    all: &'a [TimelineItem],
    cards: &'a mut CardsState,
    out: &'a mut Actions,
}

impl Lane<'_, '_> {
    fn draw(&mut self, ui: &mut Ui, entry: &Entry) {
        let (view, session) = (self.view, self.session);
        match &entry.kind {
            Kind::Marker(application) => mode_marker(ui, application),
            Kind::Ended(outcome) => ended(ui, outcome),
            Kind::Answered(item) => answered(ui, view, item),
            Kind::Group { first, label, open } => {
                if tools::group_row(ui, view, label, *open) {
                    ui.data_mut(|d| {
                        d.insert_temp(group_id(first), !open);
                        d.insert_temp(tools::toggled_id(), true);
                    });
                    ui.ctx().request_repaint();
                }
            }
            Kind::Bubble(item) => bubble(ui, view, item, self.out),
            Kind::Reply(item, header) => reply(ui, view, session, item, *header, self.out),
            Kind::Tool(item) => tool_rows(ui, view, &[item]),
            Kind::Subagents(run) => {
                cards::subagents(ui, view, &self.top[run.clone()], self.cards, self.out);
            }
            Kind::StageProblem => {
                cards::stage_problem(ui, view, session, self.cards, self.out);
            }
            Kind::MockupReview => {
                cards::mockup_review(ui, view, session, self.cards, self.out);
            }
            Kind::Working => working::show(ui, view, self.all),
        }
    }
}

// ---------------------------------------------------------------------------
// Text entries

/// One type role at its Figma line height, glyphs centred in the line.
fn job(s: impl Into<String>, style: TypeStyle, color: Color32) -> LayoutJob {
    let mut format = TextFormat::simple(theme::font(style), color);
    format.line_height = Some(style.line_height);
    format.valign = Align::Center;
    LayoutJob::single_section(s.into(), format)
}

fn label(ui: &mut Ui, s: impl Into<String>, style: TypeStyle, color: Color32) -> egui::Response {
    ui.add(Label::new(job(s, style, color)).selectable(false))
}

/// Icon 12 + caption: markers and other one-line events.
fn marker(ui: &mut Ui, icon_char: char, caption: String) -> egui::Response {
    let p = theme::palette(ui.ctx());
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = space::XS;
        ui.spacing_mut().interact_size.y = theme::text::META.line_height;
        ui.vertical(|ui| {
            ui.add_space((theme::text::META.line_height - icon::MD) / 2.0);
            glyph(ui, icon_char, icon::MD, p.icon_muted);
        });
        label(ui, caption, theme::text::META, p.text_faint);
    })
    .response
}

/// "세션 시작 · tweak" / "deck으로 전환"; hover shows what was delivered.
fn mode_marker(ui: &mut Ui, application: &ModeApplication) {
    let mode = match application.mode {
        Mode::Tweak => "tweak",
        Mode::Deck => "deck",
    };
    let response = if application.turn <= 1 {
        marker(ui, icons::CIRCLE_DOT, format!("세션 시작 · {mode}"))
    } else {
        marker(ui, icons::LAYERS, format!("{mode}으로 전환"))
    };
    response.on_hover_text(&application.source_path);
}

/// A turn that did not finish normally.
fn ended(ui: &mut Ui, outcome: &TurnOutcome) {
    match outcome {
        TurnOutcome::Completed => {}
        TurnOutcome::Interrupted => {
            marker(ui, icons::CIRCLE_STOP, "중단됨".into());
        }
        TurnOutcome::Failed { message } => {
            marker(ui, icons::CIRCLE_ALERT, format!("실패 · {message}"));
        }
    }
}

/// A question already answered stays in the history as one line.
fn answered(ui: &mut Ui, view: &View, item: &TimelineItem) {
    let ItemBody::Question {
        questions,
        answers: Some(answers),
        ..
    } = &item.body
    else {
        return;
    };
    let said = questions
        .iter()
        .zip(answers)
        .map(|(question, answer)| {
            let mut parts = answer.selected.clone();
            parts.extend(answer.text.clone());
            format!("{} → {}", question.question, parts.join(", "))
        })
        .collect::<Vec<_>>()
        .join(" / ");
    tools::answered_row(ui, view, &format!("물어봄 · {said}"));
}

fn body_style(view: &View) -> TypeStyle {
    match view.layout {
        ScreenLayout::Desktop => theme::text::BODY,
        ScreenLayout::Phone => theme::text::PHONE_BODY,
    }
}

/// Right aligned: the images, then the bubble, as wide as its text up to 560
/// (phone 300). No bubble when there is nothing to put in it.
fn bubble(ui: &mut Ui, view: &View, item: &TimelineItem, out: &mut Actions) {
    let ItemBody::UserMessage {
        text: body,
        skill,
        queued,
        images,
    } = &item.body
    else {
        return;
    };
    let p = theme::palette(ui.ctx());
    let max_w = match view.layout {
        ScreenLayout::Desktop => layout::BUBBLE_MAX_W,
        ScreenLayout::Phone => layout::PHONE_BUBBLE_MAX_W,
    };
    let pad = Margin::symmetric(space::MD as i8, space::SM as i8);
    let inner_max = max_w.min(ui.available_width()) - 2.0 * space::MD;
    if !images.is_empty() {
        ui.spacing_mut().item_spacing.y = 0.0;
        attachments::strip(ui, images, max_w.min(ui.available_width()), out);
        if body.is_empty() && skill.is_none() && !queued {
            return;
        }
        ui.add_space(attachments::STRIP_GAP);
    }

    let width_of = |ui: &Ui, mut job: LayoutJob| {
        job.wrap.max_width = inner_max;
        ui.fonts_mut(|f| f.layout_job(job)).size().x
    };
    let skill_line = skill.as_ref().map(|skill| match skill.support {
        SkillSupport::Native => format!("/{}", skill.name),
        SkillSupport::Partial => format!("/{} · 일부만 지원", skill.name),
    });
    // Icon + gap before the skill and queued captions.
    let lead = icon::MD + space::XS;
    let mut inner_w = width_of(ui, job(body.as_str(), body_style(view), p.text));
    if let Some(line) = &skill_line {
        let w = width_of(ui, job(line.as_str(), theme::text::LABEL, p.text_muted));
        inner_w = inner_w.max(lead + w);
    }
    if *queued {
        let w = width_of(ui, job("대기 중", theme::text::META, p.text_muted));
        inner_w = inner_w.max(lead + w);
    }
    // Rounded up so the same text never wraps inside.
    let inner_w = inner_w.ceil().min(inner_max);

    let width = inner_w + 2.0 * space::MD;
    let left = ui.max_rect().right() - width;
    let rect = Rect::from_min_size(pos2(left, ui.cursor().top()), vec2(width, 100_000.0));
    let mut child = ui.new_child(
        UiBuilder::new()
            .max_rect(rect)
            .layout(Layout::top_down(Align::Min)),
    );
    let shown = surface(p.raised, theme::radius::CARD, pad).show(&mut child, |ui| {
        ui.set_width(inner_w);
        ui.spacing_mut().item_spacing.y = space::XS;
        let caption = |ui: &mut Ui, icon_char, line: String, style: TypeStyle| {
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = space::XS;
                ui.spacing_mut().interact_size.y = style.line_height;
                ui.vertical(|ui| {
                    ui.add_space((style.line_height - icon::MD) / 2.0);
                    glyph(ui, icon_char, icon::MD, p.icon_muted);
                });
                label(ui, line, style, p.text_muted);
            });
        };
        if let Some(line) = skill_line {
            caption(ui, icons::WAND_SPARKLES, line, theme::text::LABEL);
        }
        if !body.is_empty() {
            let response = ui.add(
                Label::new(job(body.as_str(), body_style(view), p.text))
                    .selectable(true)
                    .wrap(),
            );
            markdown::copy_menu(&response, body, out);
        }
        if *queued {
            caption(ui, icons::CLOCK, "대기 중".into(), theme::text::META);
        }
    });
    ui.allocate_rect(shown.response.rect, Sense::hover());
}

fn reply(
    ui: &mut Ui,
    view: &View,
    session: &SessionSummary,
    item: &TimelineItem,
    header: bool,
    out: &mut Actions,
) {
    let ItemBody::AssistantText { text: body, .. } = &item.body
    else {
        return;
    };
    let p = theme::palette(ui.ctx());
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = space::SM;
        if header {
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = space::SM;
                ui.spacing_mut().interact_size.y = theme::text::LABEL.line_height;
                let name = harness_name(session.harness);
                label(ui, name, theme::text::LABEL, p.text_muted);
                let time = view.clock.time_of_day(item.created_at);
                label(ui, time, theme::text::META, p.text_faint);
            });
        }
        if body.is_empty() {
            return;
        }
        let phone = view.layout == ScreenLayout::Phone;
        markdown::show(ui, body, body_style(view), phone, out);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures;
    use crate::ui_state::View;

    fn item(i: usize, body: ItemBody) -> TimelineItem {
        TimelineItem {
            id: format!("n{i:05}").as_str().into(),
            turn: Some(1 + (i / 10) as u32),
            parent: None,
            created_at: 0,
            body,
        }
    }

    fn message(i: usize) -> TimelineItem {
        let body = ItemBody::AssistantText {
            text: format!("답 {i}\n\n- `a`\n- b\n\n```\ncode {i}\n```"),
            streaming: false,
        };
        item(i, body)
    }

    struct Run {
        fixture: fixtures::Fixture,
        state: TimelineState,
        cards: CardsState,
        ctx: egui::Context,
        time: f64,
    }

    impl Run {
        fn frame(&mut self, events: Vec<egui::Event>) -> Vec<Action> {
            self.time += 0.1;
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(720.0, 600.0))),
                time: Some(self.time),
                events,
                ..Default::default()
            };
            let mut actions = Vec::new();
            let mut output = self.ctx.clone().run_ui(input, |ui| {
                let view = View {
                    store: &self.fixture.store,
                    nav: &self.fixture.ui.nav,
                    keys: &[],
                    clock: self.fixture.clock,
                    layout: ScreenLayout::Desktop,
                };
                let mut out = Actions::default();
                show(ui, &view, &mut self.state, &mut self.cards, &mut out);
                actions.extend(out.0);
            });
            output.textures_delta.clear();
            actions
        }

        fn wheel(&mut self, dy: f32) {
            let at = pos2(300.0, 300.0);
            self.frame(vec![
                egui::Event::PointerMoved(at),
                egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: vec2(0.0, dy),
                    phase: egui::TouchPhase::Move,
                    source: egui::MouseWheelSource::Wheel,
                    modifiers: egui::Modifiers::NONE,
                },
            ]);
            // Let egui's scroll smoothing finish.
            for _ in 0..10 {
                self.frame(Vec::new());
            }
        }

        fn timeline(&mut self) -> &mut Timeline {
            let id = self.fixture.ui.nav.selected.clone().unwrap();
            self.fixture.store.timelines.get_mut(&id).unwrap()
        }

        /// Top of the anchored entry relative to the viewport.
        fn anchor_y(&self) -> (Id, f32) {
            let (key, top) = self.state.anchor.unwrap();
            (key, top - self.state.offset)
        }
    }

    #[test]
    fn thousands_of_items_follow_and_hold() {
        let mut fixture = fixtures::session();
        let id = fixture.ui.nav.selected.clone().unwrap();
        let items: Vec<_> = (100..5100).map(message).collect();
        fixture
            .store
            .timelines
            .insert(id, Timeline::from_items(items, true));
        let ctx = egui::Context::default();
        ultima_egui::install(&ctx);
        let mut run = Run {
            fixture,
            state: TimelineState::default(),
            cards: CardsState::default(),
            ctx,
            time: 0.0,
        };
        for _ in 0..4 {
            run.frame(Vec::new());
        }
        assert!(run.state.follow);
        // Only what is near the viewport was ever drawn and measured.
        assert!(run.state.heights.len() < 40, "{}", run.state.heights.len());
        let bottom = run.state.offset;

        // New items keep the view at the bottom.
        let mut items = run.timeline().items.clone();
        items.push(message(5100));
        *run.timeline() = Timeline::from_items(items, true);
        for _ in 0..3 {
            run.frame(Vec::new());
        }
        assert!(run.state.follow && run.state.offset > bottom);

        // Scrolled up: new items and older pages leave the view alone.
        run.wheel(900.0);
        assert!(!run.state.follow);
        let held = run.anchor_y();
        let mut items: Vec<_> = (0..100).map(message).collect();
        items.extend(run.timeline().items.iter().cloned());
        items.push(message(5101));
        *run.timeline() = Timeline::from_items(items, true);
        for _ in 0..3 {
            run.frame(Vec::new());
        }
        let now = run.anchor_y();
        assert_eq!(now.0, held.0);
        assert!((now.1 - held.1).abs() < 2.0, "{held:?} {now:?}");

        // Near the top, the page before is asked for once.
        run.state.follow = false;
        run.state.anchor = None;
        run.state.offset = 0.0;
        run.wheel(1.0e7);
        run.state.older = None;
        let first: Vec<_> = (0..3).flat_map(|_| run.frame(Vec::new())).collect();
        let asked = first
            .iter()
            .filter(|a| matches!(a, Action::LoadOlder { .. }))
            .count();
        assert_eq!(asked, 1);
    }
}
