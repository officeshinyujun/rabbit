//! Timeline cards (spec §5): subagent group, tool approval, agent question,
//! mockup review, design-stage problem. Common shape: lane width, surface-1,
//! pad 12, gap 8, radius 12, no border; the accent colours only the icon and
//! title of cards that need the owner. Owner: cards author.

use std::collections::{BTreeSet, HashMap};
use std::time::Duration;

use egui::{
    Align, Align2, CursorIcon, Frame, Label, Layout, Margin, Response, RichText, Role, ScrollArea,
    Sense, Stroke, StrokeKind, TextEdit, Ui, Vec2, WidgetInfo, vec2,
};
use rabbit_protocol::{
    Answer, Decision, DesignDecision, DesignPhase, ItemBody, Mockup, PromptId, Question, Request,
    SessionSummary, SkipReason, StageProblemCode, TimelineItem, ToolStatus,
};
use ultima_egui::icons;
use ultima_egui::prelude::{Spinner, SpinnerSize};
use ultima_egui::tokens::TypeStyle;

use super::{composer, glyph, mono, surface, text};
use crate::action::{Action, Actions};
use crate::images;
use crate::theme::{self, icon, layout, radius, space};
use crate::ui_state::{Layout as ScreenLayout, View};

/// Card head row.
const HEAD_H: f32 = 20.0;
/// Review thumbnail (spec §5); other widths keep the ratio.
const THUMB_W: f32 = 344.0;
/// Phone approval buttons.
const PHONE_BUTTON_H: f32 = 44.0;
/// A longer command scrolls inside its box.
const COMMAND_MAX_H: f32 = 160.0;
/// What the owner runs when Figma is not connected.
const FIGMA_COMMAND: &str =
    "claude mcp add --scope user --transport http figma https://mcp.figma.com/mcp";

#[derive(Debug, Default)]
pub struct CardsState {
    /// Answers being put together, per open question.
    answers: HashMap<PromptId, Vec<Draft>>,
    /// The question shown, per open prompt with several: one at a time.
    steps: HashMap<PromptId, usize>,
    /// `preview_url` of the newest mockup the skip row was set up for.
    review_round: String,
    /// The skip reason row is open.
    skip_open: bool,
}

/// One question's answer so far.
#[derive(Debug, Default)]
struct Draft {
    selected: BTreeSet<usize>,
    text: String,
}

fn is_phone(view: &View) -> bool {
    view.layout == ScreenLayout::Phone
}

/// Card titles and names: 13 Medium, the phone 14.
fn strong(view: &View) -> TypeStyle {
    if is_phone(view) {
        theme::text::PHONE_BODY_STRONG
    } else {
        theme::text::BODY_STRONG
    }
}

fn body(view: &View) -> TypeStyle {
    if is_phone(view) {
        theme::text::PHONE_BODY
    } else {
        theme::text::BODY
    }
}

fn card(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    let p = theme::palette(ui.ctx());
    surface(p.card, radius::CARD, Margin::same(space::MD as i8)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing = vec2(space::SM, space::SM);
            add(ui);
        });
    });
}

/// A left-to-right row of fixed height, contents centred.
fn row<R>(ui: &mut Ui, height: f32, gap: f32, add: impl FnOnce(&mut Ui) -> R) -> R {
    ui.allocate_ui_with_layout(
        vec2(ui.available_width(), height),
        Layout::left_to_right(Align::Center),
        |ui| {
            ui.set_min_height(height);
            ui.spacing_mut().item_spacing.x = gap;
            add(ui)
        },
    )
    .inner
}

/// Text cut with "…" instead of wrapping.
fn clipped(ui: &mut Ui, s: impl Into<String>, font: egui::FontId, color: egui::Color32) {
    let rich = RichText::new(s.into()).font(font).color(color);
    ui.add(Label::new(rich).selectable(false).truncate());
}

fn head(ui: &mut Ui, view: &View, glyph_char: char, title: &str, meta: &str, accent: bool) {
    let p = theme::palette(ui.ctx());
    row(ui, HEAD_H, space::SM, |ui| {
        glyph(
            ui,
            glyph_char,
            icon::LG,
            if accent { p.accent } else { p.icon_muted },
        );
        let color = if accent { p.accent } else { p.text };
        text(ui, title, strong(view), color);
        if !meta.is_empty() {
            text(ui, meta, theme::text::META, p.text_muted);
        }
    });
}

/// "4분째 대기", refreshed while it is on screen.
fn waiting(ui: &Ui, view: &View, since: u64) -> String {
    ui.ctx().request_repaint_after(Duration::from_secs(20));
    view.clock.waiting(since)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Primary,
    Soft,
    Ghost,
}

/// Button of the approved screens: 28 high with an 11 Medium label (ultima's
/// sm button is 12), on the phone 44 high with 13.
fn button(
    ui: &mut Ui,
    view: &View,
    kind: Kind,
    lead: Option<char>,
    label: &str,
    width: Option<f32>,
    enabled: bool,
) -> Response {
    let p = theme::palette(ui.ctx());
    let c = ultima_egui::colors(ui.ctx());
    let (height, style, gap) = if is_phone(view) {
        (PHONE_BUTTON_H, theme::text::BODY_STRONG, space::SM)
    } else {
        (layout::BUTTON_SM_H, theme::text::LABEL, space::XS)
    };
    let galley = ui.painter().layout_no_wrap(
        label.to_owned(),
        theme::font(style),
        egui::Color32::PLACEHOLDER,
    );
    let lead_w = lead.map_or(0.0, |_| icon::COMPONENT + gap);
    let content = lead_w + galley.size().x;
    let size = vec2(width.unwrap_or(content + 20.0), height);
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(size, sense);
    response.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, label));

    let hovered = enabled && response.hovered();
    let pressed = enabled && response.is_pointer_button_down_on();
    let (fill, fg) = match kind {
        Kind::Primary => {
            let fill = if pressed {
                ultima_egui::col(c.action_primary_pressed)
            } else if hovered {
                ultima_egui::col(c.action_primary_hover)
            } else {
                p.action
            };
            (fill, p.on_action)
        }
        Kind::Soft => {
            let mix = match (pressed, hovered) {
                (true, _) => 0.12,
                (false, true) => 0.06,
                _ => 0.0,
            };
            (p.raised.lerp_to_gamma(p.text, mix), p.text)
        }
        Kind::Ghost => {
            let fill = if hovered || pressed {
                p.hover
            } else {
                egui::Color32::TRANSPARENT
            };
            (fill, p.text)
        }
    };
    let alpha = if enabled { 1.0 } else { 0.4 };
    let corner = egui::CornerRadius::same(radius::CONTROL as u8);
    let painter = ui.painter();
    painter.rect_filled(rect, corner, ultima_egui::fade(fill, alpha));
    let fg = ultima_egui::fade(fg, alpha);
    let mut x = rect.center().x - content / 2.0;
    if let Some(glyph_char) = lead {
        painter.text(
            egui::pos2(x + icon::COMPONENT / 2.0, rect.center().y),
            Align2::CENTER_CENTER,
            glyph_char,
            theme::icon_font(icon::COMPONENT),
            fg,
        );
        x += lead_w;
    }
    let y = rect.center().y - galley.size().y / 2.0;
    painter.galley(egui::pos2(x, y), galley, fg);
    if response.has_focus() && enabled {
        ultima_egui::paint_focus_ring(ui, rect, corner);
    }
    if enabled {
        response.on_hover_cursor(CursorIcon::PointingHand)
    } else {
        response
    }
}

/// The box a command sits in, and free text is typed in.
fn well(ui: &Ui) -> Frame {
    let p = theme::palette(ui.ctx());
    surface(p.well, radius::CONTROL, Margin::symmetric(8, 4))
}

/// Borderless one-line input. True when Enter sent it (not while composing).
fn field(ui: &mut Ui, view: &View, value: &mut String, hint: &str, id: egui::Id) -> bool {
    let p = theme::palette(ui.ctx());
    let font = theme::font(body(view));
    well(ui)
        .show(ui, |ui| {
            row(ui, HEAD_H, 0.0, |ui| {
                ui.spacing_mut().interact_size.y = HEAD_H;
                let hint = RichText::new(hint).font(font.clone()).color(p.text_faint);
                let response = ui.add(
                    TextEdit::singleline(value)
                        .id(id)
                        .frame(Frame::NONE)
                        .margin(Margin::ZERO)
                        .font(font)
                        .align(Align2::LEFT_CENTER)
                        .text_color(p.text)
                        .hint_text(hint)
                        .desired_width(f32::INFINITY),
                );
                response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))
            })
        })
        .inner
}

// ---------------------------------------------------------------------------
// Subagents
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Progress {
    Done,
    Running,
    Waiting,
    Failed,
    Stopped,
}

fn progress(view: &View, task: &TimelineItem) -> Progress {
    let ItemBody::ToolCall { status, .. } = &task.body else {
        return Progress::Done;
    };
    match status {
        ToolStatus::Succeeded => Progress::Done,
        ToolStatus::Failed | ToolStatus::Denied => Progress::Failed,
        ToolStatus::Cancelled => Progress::Stopped,
        ToolStatus::AwaitingApproval { .. } => Progress::Waiting,
        ToolStatus::Running => {
            let blocked = view.timeline().is_some_and(|t| {
                t.children(&task.id).any(|c| {
                    matches!(
                        &c.body,
                        ItemBody::ToolCall {
                            status: ToolStatus::AwaitingApproval { .. },
                            ..
                        }
                    )
                })
            });
            if blocked {
                Progress::Waiting
            } else {
                Progress::Running
            }
        }
    }
}

/// One card for a run of subagent (`Task`) calls; children come from
/// `view.timeline()` by `parent`.
pub fn subagents(
    ui: &mut Ui,
    view: &View,
    tasks: &[&TimelineItem],
    _state: &mut CardsState,
    _out: &mut Actions,
) {
    let states: Vec<Progress> = tasks.iter().map(|t| progress(view, t)).collect();
    let meta = [
        (Progress::Done, "완료"),
        (Progress::Running, "실행 중"),
        (Progress::Waiting, "대기"),
        (Progress::Failed, "실패"),
        (Progress::Stopped, "중단"),
    ]
    .iter()
    .filter_map(|&(want, label)| {
        let n = states.iter().filter(|&&s| s == want).count();
        (n > 0).then(|| format!("{label} {n}"))
    })
    .collect::<Vec<_>>()
    .join(" · ");
    card(ui, |ui| {
        head(
            ui,
            view,
            icons::WORKFLOW,
            &format!("서브에이전트 {}", tasks.len()),
            &meta,
            false,
        );
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for (task, state) in tasks.iter().zip(states) {
                subagent_row(ui, view, task, state);
            }
        });
    });
}

fn subagent_row(ui: &mut Ui, view: &View, task: &TimelineItem, state: Progress) {
    let ItemBody::ToolCall {
        summary,
        input,
        output,
        ended_at,
        ..
    } = &task.body
    else {
        return;
    };
    let p = theme::palette(ui.ctx());
    // The latest thing the subagent called.
    let latest = view.timeline().and_then(|t| {
        t.children(&task.id)
            .filter_map(|c| match &c.body {
                ItemBody::ToolCall { name, summary, .. } => Some((name, summary)),
                _ => None,
            })
            .last()
    });
    row(ui, layout::TOOL_ROW_H, space::SM, |ui| {
        let status = match state {
            Progress::Done => Some(icons::CHECK),
            Progress::Running => None,
            Progress::Waiting => Some(icons::CIRCLE_PAUSE),
            Progress::Failed => Some(icons::X),
            Progress::Stopped => Some(icons::CIRCLE_STOP),
        };
        match status {
            Some(c) => {
                glyph(ui, c, icon::LG, p.icon_muted);
            }
            None => {
                ui.add(Spinner::new().size(SpinnerSize::Sm));
            }
        }
        let (style, color) = if state == Progress::Done {
            (body(view), p.text_muted)
        } else {
            (strong(view), p.text)
        };
        text(ui, summary, style, color);

        let model = input["model"]
            .as_str()
            .or_else(|| input["subagent_type"].as_str())
            .or_else(|| input["agent"].as_str());
        let elapsed = if matches!(state, Progress::Running | Progress::Waiting) {
            Some(view.clock.elapsed(task.created_at, view.clock.now))
        } else {
            ended_at.map(|end| view.clock.elapsed(task.created_at, end))
        };
        let meta = [model.map(str::to_owned), elapsed]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" · ");
        if !meta.is_empty() {
            text(ui, meta, theme::text::META, p.text_faint);
        }

        let meta_font = theme::font(theme::text::META);
        match state {
            Progress::Waiting => {
                let what = match latest {
                    Some((name, _)) if name == "Bash" || name == "shell" => "명령 승인 대기",
                    _ => "승인 대기",
                };
                clipped(ui, what, meta_font, p.text_faint);
            }
            Progress::Running => {
                if let Some((name, summary)) = latest {
                    let doing = format!("{name} {summary}");
                    clipped(ui, doing, theme::mono(theme::text::MONO_SM), p.text_faint);
                }
            }
            _ => {
                if let Some(note) = output
                    .as_deref()
                    .filter(|o| o.chars().count() < 40 && !o.contains('\n'))
                {
                    clipped(ui, note, meta_font, p.text_faint);
                }
            }
        }
    });
}

// ---------------------------------------------------------------------------
// Approval
// ---------------------------------------------------------------------------

/// `/Users/me/projects/api` → `~/projects/api` (the daemon may be remote, so
/// only the path's own shape is used).
fn home_relative(path: &str) -> String {
    for root in ["/Users/", "/home/"] {
        if let Some((_, rest)) = path.strip_prefix(root).and_then(|p| p.split_once('/')) {
            return format!("~/{rest}");
        }
    }
    path.to_owned()
}

/// "테스트 보강이 요청": the subject particle follows the last syllable.
fn requested_by(name: &str) -> String {
    match name.chars().last() {
        Some(c @ '가'..='힣') => {
            let particle = if (c as u32 - '가' as u32).is_multiple_of(28) {
                "가"
            } else {
                "이"
            };
            format!("{name}{particle} 요청")
        }
        _ => format!("{name} 에이전트가 요청"),
    }
}

/// Card title and the text of the command box: the owner sees the whole
/// command, not the one-line summary.
fn asking(name: &str, summary: &str, input: &serde_json::Value) -> (&'static str, String) {
    match name {
        "Bash" | "shell" => {
            let command = input["command"].as_str().unwrap_or(summary);
            ("명령을 실행해도 될까요?", format!("$ {command}"))
        }
        // The lowercase names and `path` are OpenCode's.
        "Edit" | "Write" | "MultiEdit" | "NotebookEdit" | "edit" | "write" | "patch" => {
            let path = input["file_path"]
                .as_str()
                .or_else(|| input["path"].as_str())
                .or_else(|| input["notebook_path"].as_str())
                .unwrap_or(summary);
            ("파일을 고쳐도 될까요?", format!("{name} {path}"))
        }
        _ => ("도구를 써도 될까요?", format!("{name} {summary}")),
    }
}

/// A tool call blocked on `ResolveApproval`.
pub fn approval(
    ui: &mut Ui,
    view: &View,
    session: &SessionSummary,
    item: &TimelineItem,
    _state: &mut CardsState,
    out: &mut Actions,
) {
    let ItemBody::ToolCall {
        name,
        summary,
        input,
        status: ToolStatus::AwaitingApproval { prompt_id },
        ..
    } = &item.body
    else {
        return;
    };
    let p = theme::palette(ui.ctx());
    let (title, command) = asking(name, summary, input);
    let requester = item
        .parent
        .as_ref()
        .and_then(|id| match &view.timeline()?.item(id)?.body {
            ItemBody::ToolCall { summary, .. } => Some(requested_by(summary)),
            _ => None,
        });
    let resolve = |decision| Request::ResolveApproval {
        session_id: session.id.clone(),
        prompt_id: prompt_id.clone(),
        decision,
    };
    ui.push_id(prompt_id, |ui| {
        card(ui, |ui| {
            let meta = waiting(ui, view, item.created_at);
            head(ui, view, icons::SHIELD_ALERT, title, &meta, true);
            well(ui).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ScrollArea::vertical()
                    .max_height(COMMAND_MAX_H)
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.spacing_mut().interact_size.y = HEAD_H;
                        let rich = RichText::new(command)
                            .font(theme::mono(theme::text::MONO_MD))
                            .line_height(Some(HEAD_H))
                            .color(p.text);
                        ui.add(Label::new(rich).wrap());
                    });
            });
            let enabled = view.can_act();
            let mut allow = false;
            let mut deny = false;
            if is_phone(view) {
                row(ui, PHONE_BUTTON_H, space::SM, |ui| {
                    let half = Some((ui.available_width() - space::SM) / 2.0);
                    deny = button(ui, view, Kind::Soft, None, "거부", half, enabled).clicked();
                    let check = Some(icons::CHECK);
                    allow = button(ui, view, Kind::Primary, check, "허용", half, enabled).clicked();
                });
            } else {
                row(ui, layout::BUTTON_SM_H, space::SM, |ui| {
                    let check = Some(icons::CHECK);
                    allow = button(ui, view, Kind::Primary, check, "허용", None, enabled).clicked();
                    deny = button(ui, view, Kind::Soft, None, "거부", None, enabled).clicked();
                    let path = view
                        .store
                        .project(&session.project_id)
                        .map(|p| home_relative(&p.path));
                    let hint = [path, requester]
                        .into_iter()
                        .flatten()
                        .collect::<Vec<_>>()
                        .join(" · ");
                    clipped(ui, hint, theme::font(theme::text::META), p.text_muted);
                });
            }
            if allow {
                out.request(resolve(Decision::Allow));
            }
            if deny {
                out.request(resolve(Decision::Deny { message: None }));
            }
        });
    });
}

// ---------------------------------------------------------------------------
// Question
// ---------------------------------------------------------------------------

fn answer(question: &Question, draft: &Draft) -> Option<Answer> {
    let selected: Vec<String> = draft
        .selected
        .iter()
        .filter_map(|&i| question.options.get(i))
        .map(|o| o.label.clone())
        .collect();
    let typed = draft.text.trim();
    let typed = (!typed.is_empty()).then(|| typed.to_owned());
    (!selected.is_empty() || typed.is_some()).then_some(Answer {
        selected,
        text: typed,
    })
}

/// Between a choice's label and its description.
const DETAIL_GAP: f32 = 2.0;

/// Waits for the user: an approval or an unanswered question.
fn is_pending(item: &TimelineItem) -> bool {
    matches!(
        item.body,
        ItemBody::Question { answers: None, .. }
            | ItemBody::ToolCall {
                status: ToolStatus::AwaitingApproval { .. },
                ..
            }
    )
}

/// How many prompts of the open session wait for the user.
pub fn pending_count(view: &View) -> usize {
    let items = view.timeline().map(|t| t.items.as_slice());
    items
        .unwrap_or_default()
        .iter()
        .filter(|i| is_pending(i))
        .count()
}

/// Open approvals and questions, stacked right above the input; scrolls past
/// `max` high. Approvals of subagents come here too.
pub fn pending_prompts(
    ui: &mut Ui,
    view: &View,
    state: &mut CardsState,
    out: &mut Actions,
    max: f32,
) {
    let (Some(session), Some(timeline)) = (view.session(), view.timeline()) else {
        return;
    };
    let mut pending = timeline.items.iter().filter(|i| is_pending(i)).peekable();
    if pending.peek().is_none() {
        return;
    }
    egui::ScrollArea::vertical()
        .id_salt("rabbit.prompts")
        .auto_shrink([false, true])
        // The composer's slot is last frame's height: do not be bound by it.
        .max_height(max)
        .min_scrolled_height(max)
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = space::SM;
            for item in pending {
                // Each draws only its own kind.
                approval(ui, view, session, item, state, out);
                if matches!(item.body, ItemBody::Question { .. }) {
                    question(ui, view, session, item, state, out);
                }
            }
        });
}

/// A choice row: mark, label, description under it.
fn option_row(
    ui: &mut Ui,
    view: &View,
    mark: char,
    selected: bool,
    label: &str,
    description: &str,
) -> Response {
    let p = theme::palette(ui.ctx());
    let width = ui.available_width();
    let text_x = space::SM + icon::LG + space::SM;
    let wrap = width - text_x - space::SM;
    let lay = |ui: &Ui, s: &str, style, color| {
        ui.painter()
            .layout(s.to_owned(), theme::font(style), color, wrap)
    };
    let name = lay(ui, label, strong(view), p.text);
    let detail =
        (!description.is_empty()).then(|| lay(ui, description, theme::text::META, p.text_muted));
    let content = name.size().y + detail.as_ref().map_or(0.0, |d| DETAIL_GAP + d.size().y);
    let min = if is_phone(view) {
        layout::TOUCH_ICON
    } else {
        layout::ROW_H
    };
    let height = (content + space::SM).max(min);
    let (rect, response) = ui.allocate_exact_size(vec2(width, height), Sense::click());
    response.widget_info(|| WidgetInfo::selected(Role::Button, true, selected, label));
    let corner = egui::CornerRadius::same(radius::CONTROL as u8);
    let painter = ui.painter();
    if selected {
        painter.rect_filled(rect, corner, p.selected);
    } else if response.hovered() {
        painter.rect_filled(rect, corner, p.hover);
    }
    let top = rect.center().y - content / 2.0;
    painter.text(
        egui::pos2(
            rect.left() + space::SM + icon::LG / 2.0,
            top + name.size().y / 2.0,
        ),
        Align2::CENTER_CENTER,
        mark,
        theme::icon_font(icon::LG),
        if selected { p.icon } else { p.icon_muted },
    );
    let below = top + name.size().y + DETAIL_GAP;
    painter.galley(egui::pos2(rect.left() + text_x, top), name, p.text);
    if let Some(detail) = detail {
        painter.galley(
            egui::pos2(rect.left() + text_x, below),
            detail,
            p.text_muted,
        );
    }
    if response.has_focus() {
        ultima_egui::paint_focus_ring(ui, rect, corner);
    }
    response.on_hover_cursor(CursorIcon::PointingHand)
}

/// An open AskUserQuestion.
pub fn question(
    ui: &mut Ui,
    view: &View,
    session: &SessionSummary,
    item: &TimelineItem,
    state: &mut CardsState,
    out: &mut Actions,
) {
    let ItemBody::Question {
        prompt_id,
        questions,
        ..
    } = &item.body
    else {
        return;
    };
    let p = theme::palette(ui.ctx());
    let drafts = state.answers.entry(prompt_id.clone()).or_default();
    drafts.resize_with(questions.len(), Draft::default);
    let last = questions.len().saturating_sub(1);
    let step = state.steps.get(prompt_id).copied().unwrap_or(0).min(last);
    let mut goto = step;
    ui.push_id(prompt_id, |ui| {
        card(ui, |ui| {
            ui.spacing_mut().item_spacing.y = space::MD;
            let meta = waiting(ui, view, item.created_at);
            head(
                ui,
                view,
                icons::MESSAGE_CIRCLE_QUESTION,
                "질문이 있어요",
                &meta,
                true,
            );
            let mut entered = false;
            for (n, (q, draft)) in questions.iter().zip(drafts.iter_mut()).enumerate() {
                if n != step {
                    continue;
                }
                if questions.len() > 1 {
                    let of = format!("질문 {} / {}", n + 1, questions.len());
                    text(ui, &of, theme::text::META, p.text_muted);
                }
                ui.horizontal_wrapped(|ui| {
                    text(ui, &q.question, body(view), p.text);
                    if q.multi_select {
                        text(
                            ui,
                            "여러 개 고를 수 있어요",
                            theme::text::META,
                            p.text_muted,
                        );
                    }
                });
                if !q.options.is_empty() {
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = space::XS;
                        for (i, option) in q.options.iter().enumerate() {
                            let on = draft.selected.contains(&i);
                            let mark = match (q.multi_select, on) {
                                (false, false) => icons::CIRCLE,
                                (false, true) => icons::CIRCLE_CHECK,
                                (true, false) => icons::SQUARE,
                                (true, true) => icons::SQUARE_CHECK,
                            };
                            let row =
                                option_row(ui, view, mark, on, &option.label, &option.description);
                            if row.clicked() {
                                if !q.multi_select {
                                    draft.selected.clear();
                                }
                                if on {
                                    draft.selected.remove(&i);
                                } else {
                                    draft.selected.insert(i);
                                }
                            }
                        }
                    });
                }
                let hint = if q.options.is_empty() {
                    "답을 적어 주세요"
                } else {
                    "직접 입력"
                };
                let id = ui.make_persistent_id(("answer", n));
                entered |= field(ui, view, &mut draft.text, hint, id);
            }
            let answers: Option<Vec<Answer>> = questions
                .iter()
                .zip(drafts.iter())
                .map(|(q, d)| answer(q, d))
                .collect();
            // Next only needs this question answered; the last one sends all.
            let here = answer(&questions[step], &drafts[step]).is_some();
            let enabled = view.can_act() && if step < last { here } else { answers.is_some() };
            let width = is_phone(view).then(|| ui.available_width());
            let mut go = false;
            let mut back = false;
            let row = |ui: &mut Ui| {
                if step > 0 {
                    back = button(ui, view, Kind::Soft, None, "이전", width, true).clicked();
                }
                let (lead, label) = if step < last {
                    (None, "다음")
                } else {
                    (Some(icons::CHECK), "답하기")
                };
                go = button(ui, view, Kind::Primary, lead, label, width, enabled).clicked();
            };
            if is_phone(view) {
                ui.vertical(row);
            } else {
                ui.horizontal(row);
            }
            go |= entered && enabled;
            if back {
                goto = step - 1;
            } else if go && step < last {
                goto = step + 1;
            } else if go && let Some(answers) = answers {
                out.request(Request::AnswerQuestion {
                    session_id: session.id.clone(),
                    prompt_id: prompt_id.clone(),
                    answers,
                });
            }
        });
    });
    state.steps.insert(prompt_id.clone(), goto);
}

// ---------------------------------------------------------------------------
// Mockup review
// ---------------------------------------------------------------------------

/// The mockups up for review: those after the last one the owner asked to
/// change (all of them if the agent added none since).
fn round(mockups: &[Mockup]) -> &[Mockup] {
    let start = mockups
        .iter()
        .rposition(|m| m.feedback.is_some())
        .map_or(0, |i| i + 1);
    if start < mockups.len() {
        &mockups[start..]
    } else {
        mockups
    }
}

/// "A", "B", … in the order they were made.
fn letter(i: usize) -> char {
    char::from(b'A' + (i % 26) as u8)
}

/// "A로 승인" (엠으로, 엔으로).
fn approve_label(i: usize) -> String {
    let c = letter(i);
    let particle = if matches!(c, 'M' | 'N') {
        "으로"
    } else {
        "로"
    };
    format!("{c}{particle} 승인")
}

fn skip_label(reason: SkipReason) -> &'static str {
    match reason {
        SkipReason::OwnerAsked => "내가 요청",
        SkipReason::NoVisibleChange => "화면 변화 없음",
        SkipReason::SpecifiedValue => "값이 정해진 수정",
        SkipReason::MatchesExistingDesign => "기존 디자인대로",
        SkipReason::Urgent => "급한 수정",
    }
}

/// "건너뛰기" needs a reason: one button each, the agent's preselected.
fn skip_reasons(
    ui: &mut Ui,
    view: &View,
    session: &SessionSummary,
    state: &mut CardsState,
    out: &mut Actions,
) {
    let p = theme::palette(ui.ctx());
    let height = if is_phone(view) {
        PHONE_BUTTON_H
    } else {
        layout::BUTTON_SM_H
    };
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(space::XS, space::XS);
        ui.allocate_ui_with_layout(
            vec2(0.0, height),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.set_min_height(height);
                text(ui, "건너뛰는 이유", theme::text::META, p.text_muted);
            },
        );
        for reason in [
            SkipReason::OwnerAsked,
            SkipReason::NoVisibleChange,
            SkipReason::SpecifiedValue,
            SkipReason::MatchesExistingDesign,
            SkipReason::Urgent,
        ] {
            let kind = if session.design.skip_requested == Some(reason) {
                Kind::Soft
            } else {
                Kind::Ghost
            };
            let label = skip_label(reason);
            if button(ui, view, kind, None, label, None, view.can_act()).clicked() {
                state.skip_open = false;
                out.request(Request::DecideDesign {
                    session_id: session.id.clone(),
                    decision: DesignDecision::Skip { reason },
                    images: Vec::new(),
                });
            }
        }
    });
}

/// Small glyph + wrapped meta text.
fn note(ui: &mut Ui, glyph_char: char, message: &str) {
    let p = theme::palette(ui.ctx());
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = space::XS;
        ui.allocate_ui_with_layout(
            vec2(icon::MD, 16.0),
            Layout::left_to_right(Align::Center),
            |ui| glyph(ui, glyph_char, icon::MD, p.icon_muted),
        );
        let rich = RichText::new(message)
            .font(theme::font(theme::text::META))
            .color(p.text_muted);
        ui.add(Label::new(rich).selectable(false).wrap());
    });
}

/// One thumbnail with its caption. True when picked.
fn thumbnail(
    ui: &mut Ui,
    size: Vec2,
    index: usize,
    mockup: &Mockup,
    selected: bool,
    out: &mut Actions,
) -> bool {
    let p = theme::palette(ui.ctx());
    ui.vertical(|ui| {
        ui.set_width(size.x);
        ui.spacing_mut().item_spacing.y = space::XS;
        let (rect, response) = ui.allocate_exact_size(size, Sense::click());
        let name = format!("시안 {}", letter(index));
        response.widget_info(|| WidgetInfo::selected(Role::Button, true, selected, &name));
        let state = images::paint(ui, rect, radius::CONTROL, &mockup.preview_url);
        let corner = egui::CornerRadius::same(radius::CONTROL as u8);
        if selected {
            let painter = ui.painter();
            painter.rect_stroke(rect, corner, Stroke::new(2.0, p.text), StrokeKind::Inside);
            let mark = rect.min + vec2(18.0, 18.0);
            painter.circle_filled(mark, 10.0, p.action);
            painter.text(
                mark,
                Align2::CENTER_CENTER,
                icons::CHECK,
                theme::icon_font(icon::MD),
                p.on_action,
            );
        }
        if response.has_focus() {
            ultima_egui::paint_focus_ring(ui, rect, corner);
        }
        let picked = response.on_hover_cursor(CursorIcon::PointingHand).clicked();
        if picked && matches!(state, images::Preview::Failed(_)) {
            images::retry(ui.ctx(), &mockup.preview_url);
        }

        row(ui, 16.0, space::XS, |ui| {
            let caption = match &mockup.caption {
                Some(caption) => format!("{} · {caption}", letter(index)),
                None => letter(index).to_string(),
            };
            clipped(ui, caption, theme::font(theme::text::META), p.text_muted);
            if let Some(url) = &mockup.figma_url {
                let (rect, link) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::click());
                let label = format!("시안 {} Figma에서 열기", letter(index));
                link.widget_info(|| WidgetInfo::labeled(Role::Link, true, &label));
                ui.painter().text(
                    rect.center(),
                    Align2::CENTER_CENTER,
                    icons::EXTERNAL_LINK,
                    theme::icon_font(icon::SM),
                    if link.hovered() || link.has_focus() {
                        p.icon
                    } else {
                        p.icon_muted
                    },
                );
                if link
                    .on_hover_cursor(CursorIcon::PointingHand)
                    .on_hover_text("Figma에서 열기")
                    .clicked()
                {
                    out.push(Action::OpenUrl(url.clone()));
                }
            }
        });
        picked
    })
    .inner
}

/// Design stage `AwaitingApproval`: the newest mockups, approve / change / skip.
pub fn mockup_review(
    ui: &mut Ui,
    view: &View,
    session: &SessionSummary,
    state: &mut CardsState,
    out: &mut Actions,
) {
    let mockups = round(&session.design.mockups);
    // New mockups: what was picked or typed for the old ones no longer applies.
    let newest = session
        .design
        .mockups
        .last()
        .map_or("", |m| m.preview_url.as_str());
    if state.review_round != newest {
        state.review_round = newest.to_owned();
        state.skip_open = session.design.skip_requested.is_some();
    }
    // One pick for the card and the 시안 tab.
    let chosen = view.nav.mockup_choice(session, mockups.len());
    let decide = |decision| Request::DecideDesign {
        session_id: session.id.clone(),
        decision,
        images: Vec::new(),
    };

    ui.push_id(("review", &session.id), |ui| {
        card(ui, |ui| {
            let (title, meta) = match mockups.len() {
                0 => ("시안 없이 진행할까요?", String::new()),
                1 => ("시안을 확인해 주세요", "1장".to_owned()),
                n => ("시안을 골라 주세요", format!("{n}장")),
            };
            head(ui, view, icons::IMAGES, title, &meta, true);

            let per_row = if is_phone(view) { 1 } else { 2 };
            let width = (ui.available_width() - space::SM * (per_row - 1) as f32) / per_row as f32;
            let size = vec2(width, (width * layout::THUMB_H / THUMB_W).round());
            for (r, chunk) in mockups.chunks(per_row).enumerate() {
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = space::SM;
                    for (i, mockup) in chunk.iter().enumerate() {
                        let i = r * per_row + i;
                        if thumbnail(ui, size, i, mockup, i == chosen, out)
                            && let Some(pick) = crate::ui_state::Nav::pick_for(session, i)
                        {
                            out.push(Action::PickMockup(pick));
                        }
                    }
                });
            }

            let violations = &session.design.violations;
            if !violations.is_empty() {
                let message = format!(
                    "시안 폴더 밖에서 바뀐 파일이 있어요: {}",
                    violations.join(", ")
                );
                note(ui, icons::CIRCLE_ALERT, &message);
            }
            if let Some(reason) = session.design.skip_requested {
                let message = format!("에이전트가 시안을 건너뛰자고 해요 · {}", skip_label(reason));
                note(ui, icons::SKIP_FORWARD, &message);
            }
            note(
                ui,
                icons::LOCK,
                "승인 전에는 파일 편집 도구가 막혀요. 셸 명령은 승인 카드로 물어봐요.",
            );

            let enabled = view.can_act();
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(space::SM, space::SM);
                // Without a mockup the daemon accepts only a skip.
                if !mockups.is_empty() {
                    let label = if mockups.len() == 1 {
                        "승인".to_owned()
                    } else {
                        approve_label(chosen)
                    };
                    let check = Some(icons::CHECK);
                    if button(ui, view, Kind::Primary, check, &label, None, enabled).clicked()
                        && let Some(latest) = session.design.mockups.last()
                    {
                        // Names the newest revision on screen (refused if the
                        // daemon has a newer one) and the one picked.
                        out.request(decide(DesignDecision::Approve {
                            mockup: latest.preview_url.clone(),
                            chosen: mockups.get(chosen).map(|m| m.preview_url.clone()),
                        }));
                    }
                    let edit = Some(icons::MESSAGE_SQUARE);
                    if button(ui, view, Kind::Soft, edit, "수정 요청", None, enabled).clicked()
                    {
                        state.skip_open = false;
                        // What is typed in the composer now is sent as the
                        // change request.
                        let input = composer::input_id();
                        ui.memory_mut(|m| {
                            if !m.has_focus(input) {
                                m.request_focus(input);
                            }
                        });
                    }
                }
                let skip = Some(icons::SKIP_FORWARD);
                if button(ui, view, Kind::Ghost, skip, "건너뛰기", None, enabled).clicked() {
                    state.skip_open = !state.skip_open;
                }
            });

            if state.skip_open {
                skip_reasons(ui, view, session, state, out);
            }
        });
    });
}

// ---------------------------------------------------------------------------
// Stage problem
// ---------------------------------------------------------------------------

/// Something blocks the stage (e.g. Figma not connected): what the owner does.
pub fn stage_problem(
    ui: &mut Ui,
    view: &View,
    session: &SessionSummary,
    state: &mut CardsState,
    out: &mut Actions,
) {
    let Some(problem) = &session.design.problem else {
        return;
    };
    let p = theme::palette(ui.ctx());
    let StageProblemCode::FigmaNotConnected = problem.code;
    ui.push_id(("problem", &session.id), |ui| {
        card(ui, |ui| {
            head(ui, view, icons::PLUG_ZAP, "Figma 연결이 필요해요", "", true);
            let rich = RichText::new(&problem.message)
                .font(theme::font(body(view)))
                .color(p.text);
            ui.add(Label::new(rich).selectable(false).wrap());
            well(ui).show(ui, |ui| {
                ui.set_width(ui.available_width());
                mono(ui, FIGMA_COMMAND, theme::text::MONO_MD, p.text);
            });
            note(
                ui,
                icons::LOG_IN,
                "터미널에서 실행한 뒤 claude에서 /mcp 로 Figma에 로그인하세요.",
            );
            // The review card below has its own skip.
            let skippable = session.design.phase == DesignPhase::Mockup;
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(space::SM, space::SM);
                let copy = Some(icons::COPY);
                if button(ui, view, Kind::Soft, copy, "명령 복사", None, true).clicked() {
                    out.push(Action::CopyText(FIGMA_COMMAND.to_owned()));
                    out.push(Action::Toast("명령을 복사했어요".into()));
                }
                let skip = Some(icons::SKIP_FORWARD);
                let enabled = view.can_act();
                if skippable
                    && button(ui, view, Kind::Ghost, skip, "건너뛰기", None, enabled).clicked()
                {
                    state.skip_open = !state.skip_open;
                }
            });
            if skippable && state.skip_open {
                skip_reasons(ui, view, session, state, out);
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures;
    use crate::ui_state::ViewStates;

    #[test]
    fn words() {
        assert_eq!(home_relative("/Users/me/projects/api"), "~/projects/api");
        assert_eq!(home_relative("/srv/api"), "/srv/api");
        assert_eq!(requested_by("테스트 보강"), "테스트 보강이 요청");
        assert_eq!(requested_by("타입 정리"), "타입 정리가 요청");
        assert_eq!(approve_label(0), "A로 승인");
    }

    #[test]
    fn a_round_starts_after_the_last_change_request() {
        let mockup = |version, feedback: Option<&str>| Mockup {
            version,
            preview_url: format!("/mockups/s/{version}.png"),
            figma_url: None,
            feedback: feedback.map(str::to_owned),
            ..Default::default()
        };
        let mockups = [mockup(1, None), mockup(2, Some("더 크게")), mockup(3, None)];
        assert_eq!(round(&mockups).len(), 1);
        assert_eq!(round(&mockups[..2]).len(), 2);
    }

    /// Clicks a card button by its accessible name and returns the requests.
    fn click(mut fixture: fixtures::Fixture, label: &str) -> Vec<Action> {
        use egui_kittest::{Harness, kittest::Queryable};
        use std::cell::RefCell;

        let actions = RefCell::new(Vec::new());
        let mut states = ViewStates::default();
        let mut first = true;
        let mut harness = Harness::builder()
            .with_size(vec2(720.0, 800.0))
            .build_ui(|ui| {
                if std::mem::take(&mut first) {
                    ultima_egui::install(ui.ctx());
                    return;
                }
                let view = View {
                    store: &fixture.store,
                    nav: &fixture.ui.nav,
                    keys: &[],
                    clock: fixture.clock,
                    layout: ScreenLayout::Desktop,
                };
                let session = view.session().unwrap();
                let mut out = Actions::default();
                if session.design.phase == DesignPhase::AwaitingApproval {
                    mockup_review(ui, &view, session, &mut states.cards, &mut out);
                } else {
                    for item in &view.timeline().unwrap().items {
                        approval(ui, &view, session, item, &mut states.cards, &mut out);
                        if matches!(item.body, ItemBody::Question { .. }) {
                            question(ui, &view, session, item, &mut states.cards, &mut out);
                        }
                    }
                }
                for action in &out.0 {
                    if let Action::PickMockup(pick) = action {
                        fixture.ui.nav.mockup_pick = Some(pick.clone());
                    }
                }
                actions.borrow_mut().append(&mut out.0);
            });
        harness.run_steps(3);
        for name in label.split('/') {
            harness.get_by_label(name).click();
            harness.run_steps(3);
        }
        drop(harness);
        fixture.ui.nav.picker = None;
        actions.into_inner()
    }

    fn requests(actions: Vec<Action>) -> Vec<Request> {
        actions
            .into_iter()
            .filter_map(|a| match a {
                Action::Request(r) => Some(r),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn approval_buttons_resolve_the_prompt() {
        for (label, decision) in [
            ("허용", Decision::Allow),
            ("거부", Decision::Deny { message: None }),
        ] {
            assert_eq!(
                requests(click(fixtures::session(), label)),
                [Request::ResolveApproval {
                    session_id: "s-pay".into(),
                    prompt_id: "p-e2e".into(),
                    decision,
                }]
            );
        }
    }

    #[test]
    fn approving_b_names_the_pick_and_the_newest_revision() {
        let sent = requests(click(fixtures::mockup_review(), "시안 B/B로 승인"));
        assert_eq!(
            sent,
            [Request::DecideDesign {
                session_id: "s-onb".into(),
                decision: DesignDecision::Approve {
                    mockup: "/mockups/0a1b2c/b.png".into(),
                    chosen: Some("/mockups/0a1b2c/b.png".into()),
                },
                images: Vec::new(),
            }]
        );
    }

    #[test]
    fn skipping_asks_for_a_reason_and_figma_links_open() {
        let sent = requests(click(fixtures::mockup_review(), "건너뛰기/급한 수정"));
        assert_eq!(
            sent,
            [Request::DecideDesign {
                session_id: "s-onb".into(),
                decision: DesignDecision::Skip {
                    reason: SkipReason::Urgent
                },
                images: Vec::new(),
            }]
        );
        let opened = click(fixtures::mockup_review(), "시안 A Figma에서 열기");
        assert!(matches!(opened.as_slice(), [Action::OpenUrl(url)] if url.contains("900-0")));
    }

    #[test]
    fn asking_for_changes_focuses_the_composer() {
        use egui_kittest::{Harness, kittest::Queryable};

        let mut app = crate::RabbitApp::fixture(fixtures::mockup_review());
        let mut first = true;
        let mut harness = Harness::builder()
            .with_size(vec2(1440.0, 900.0))
            // Only the focus is under test here, not the whole screen's names.
            .with_accessibility_check(false)
            .build_ui(move |ui| {
                if std::mem::take(&mut first) {
                    ultima_egui::install(ui.ctx());
                    return;
                }
                app.frame(ui);
            });
        harness.run_steps(4);
        harness.get_by_label("수정 요청").click();
        harness.run_steps(4);
        assert!(harness.ctx.memory(|m| m.has_focus(composer::input_id())));
    }

    #[test]
    fn a_question_is_answered_with_the_choice() {
        let mut fixture = fixtures::session();
        let timeline = fixture.store.timelines.get_mut(&"s-pay".into()).unwrap();
        let mut item = timeline.items[0].clone();
        item.id = "q".into();
        item.body = ItemBody::Question {
            prompt_id: "p-q".into(),
            questions: vec![Question {
                header: "저장".into(),
                question: "어디에 저장할까요?".into(),
                options: ["SQLite", "파일"]
                    .map(|label| rabbit_protocol::QuestionOption {
                        label: label.into(),
                        description: String::new(),
                    })
                    .to_vec(),
                multi_select: false,
            }],
            answers: None,
        };
        *timeline = crate::state::Timeline::from_items(vec![item], false);
        assert_eq!(
            requests(click(fixture, "파일/답하기")),
            [Request::AnswerQuestion {
                session_id: "s-pay".into(),
                prompt_id: "p-q".into(),
                answers: vec![Answer {
                    selected: vec!["파일".into()],
                    text: None,
                }],
            }]
        );
    }

    fn two_questions() -> fixtures::Fixture {
        let mut fixture = fixtures::session();
        let timeline = fixture.store.timelines.get_mut(&"s-pay".into()).unwrap();
        let mut item = timeline.items[0].clone();
        item.id = "q".into();
        let ask = |question: &str, labels: [&str; 2]| Question {
            header: "h".into(),
            question: question.into(),
            options: labels
                .map(|label| rabbit_protocol::QuestionOption {
                    label: label.into(),
                    description: String::new(),
                })
                .to_vec(),
            multi_select: false,
        };
        item.body = ItemBody::Question {
            prompt_id: "p-q".into(),
            questions: vec![
                ask("어디에 저장할까요?", ["SQLite", "파일"]),
                ask("지울까요?", ["예", "아니오"]),
            ],
            answers: None,
        };
        *timeline = crate::state::Timeline::from_items(vec![item], false);
        fixture
    }

    #[test]
    fn several_questions_are_asked_one_at_a_time() {
        // The second question is not there until the first is answered.
        let mut h = click(two_questions(), "SQLite");
        assert!(requests(std::mem::take(&mut h)).is_empty());
        assert_eq!(
            requests(click(two_questions(), "SQLite/다음/아니오/답하기")),
            [Request::AnswerQuestion {
                session_id: "s-pay".into(),
                prompt_id: "p-q".into(),
                answers: vec![
                    Answer {
                        selected: vec!["SQLite".into()],
                        text: None
                    },
                    Answer {
                        selected: vec!["아니오".into()],
                        text: None
                    },
                ],
            }]
        );
        // Back keeps the earlier choice.
        assert_eq!(
            requests(click(two_questions(), "파일/다음/이전/다음/예/답하기"))
                .len(),
            1
        );
    }
}
