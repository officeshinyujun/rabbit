//! 에이전트 tab: the subagents of the loaded timeline and what each is doing.

use std::collections::HashMap;

use egui::{Rect, Role, ScrollArea, Sense, Ui, UiBuilder, Widget, WidgetInfo, pos2, vec2};
use rabbit_protocol::{ItemBody, ItemId, SessionSummary, TimelineItem, ToolStatus};
use ultima_egui::icons;
use ultima_egui::prelude::{Spinner, SpinnerSize};

use super::{elided, line_at, notice, section_head};
use crate::theme::{self, icon, space};
use crate::ui_state::View;
use crate::views::timeline::is_subagent;

/// Name line over activity line.
const AGENT_H: f32 = 44.0;
/// Status icon column: 16 wide at x = 12, text 8 after it.
const STATUS_W: f32 = 16.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Done,
    Running,
    Waiting,
    Failed,
    Denied,
    Stopped,
}

struct Agent<'a> {
    name: &'a str,
    model: Option<&'a str>,
    state: State,
    started: u64,
    /// When it finished, was denied or stopped (`ToolCall::ended_at`).
    ended: Option<u64>,
    /// Second line, and whether it is a command or path (monospace).
    activity: (String, bool),
}

/// Every subagent call, with the state its latest work puts it in.
fn agents(items: &[TimelineItem]) -> Vec<Agent<'_>> {
    let mut last: HashMap<&ItemId, (&str, &str)> = HashMap::new();
    let mut waiting: HashMap<&ItemId, bool> = HashMap::new();
    for item in items {
        let (
            Some(parent),
            ItemBody::ToolCall {
                name,
                summary,
                status,
                ..
            },
        ) = (&item.parent, &item.body)
        else {
            continue;
        };
        last.insert(parent, (name, summary));
        if matches!(status, ToolStatus::AwaitingApproval { .. }) {
            waiting.insert(parent, true);
        }
    }
    items
        .iter()
        .filter_map(|item| {
            let ItemBody::ToolCall {
                name,
                summary,
                input,
                status,
                output,
                ended_at,
            } = &item.body
            else {
                return None;
            };
            if !is_subagent(name) {
                return None;
            }
            let state = match status {
                ToolStatus::AwaitingApproval { .. } => State::Waiting,
                ToolStatus::Running if waiting.contains_key(&item.id) => State::Waiting,
                ToolStatus::Running => State::Running,
                ToolStatus::Succeeded => State::Done,
                ToolStatus::Failed => State::Failed,
                ToolStatus::Denied => State::Denied,
                ToolStatus::Cancelled => State::Stopped,
            };
            let plain = |s: &str| (s.to_owned(), false);
            let activity = match state {
                State::Waiting => plain("명령 승인 대기"),
                State::Running => match last.get(&item.id) {
                    Some((tool, target)) => (format!("{tool} {target}"), true),
                    None => plain("시작하는 중"),
                },
                State::Done => plain(
                    output
                        .as_deref()
                        .and_then(|o| o.lines().find(|l| !l.trim().is_empty()))
                        .unwrap_or("완료"),
                ),
                State::Failed => plain("실패"),
                State::Denied => plain("막힘"),
                State::Stopped => plain("중단됨"),
            };
            Some(Agent {
                name: summary,
                model: input.get("model").and_then(|m| m.as_str()),
                state,
                started: item.created_at,
                ended: *ended_at,
                activity,
            })
        })
        .collect()
}

pub(super) fn show(ui: &mut Ui, view: &View, session: &SessionSummary) {
    let Some(timeline) = view.timeline().filter(|t| !t.is_loading()) else {
        notice(ui, "불러오는 중");
        return;
    };
    let list = agents(&timeline.items);
    if list.is_empty() {
        notice(
            ui,
            if timeline.has_more {
                "불러온 기록에는 서브에이전트가 없어요"
            } else {
                "이 세션에는 서브에이전트가 없어요"
            },
        );
        return;
    }
    let count = |state| list.iter().filter(|a| a.state == state).count();
    let mut summary = format!(
        "완료 {} · 실행 중 {} · 대기 {}",
        count(State::Done),
        count(State::Running),
        count(State::Waiting)
    );
    for (state, word) in [
        (State::Failed, "실패"),
        (State::Denied, "막힘"),
        (State::Stopped, "중단"),
    ] {
        let n = count(state);
        if n > 0 {
            summary.push_str(&format!(" · {word} {n}"));
        }
    }
    section_head(
        ui,
        &format!("서브에이전트 {}", list.len()),
        &summary,
        theme::font(theme::text::META),
    );
    ScrollArea::vertical()
        .id_salt(("agents", &session.id))
        .auto_shrink([false, false])
        .show_rows(ui, AGENT_H, list.len(), |ui, range| {
            for agent in &list[range] {
                row(ui, view, agent);
            }
        });
}

fn row(ui: &mut Ui, view: &View, agent: &Agent) {
    let p = theme::palette(ui.ctx());
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), AGENT_H), Sense::hover());
    let (first, second) = (rect.top() + 12.0, rect.top() + 32.0);
    let status = Rect::from_center_size(
        pos2(rect.left() + space::MD + STATUS_W / 2.0, first),
        vec2(STATUS_W, STATUS_W),
    );
    let (glyph, word) = match agent.state {
        State::Done => (Some(icons::CHECK), "완료"),
        State::Running => (None, "실행 중"),
        State::Waiting => (Some(icons::CIRCLE_PAUSE), "대기"),
        State::Failed => (Some(icons::TRIANGLE_ALERT), "실패"),
        State::Denied => (Some(icons::LOCK), "막힘"),
        State::Stopped => (Some(icons::CIRCLE_SLASH), "중단됨"),
    };
    response.widget_info(|| {
        let label = format!("{} {word} {}", agent.name, agent.activity.0);
        WidgetInfo::labeled(Role::Label, true, label.as_str())
    });
    match glyph {
        Some(glyph) => {
            ui.painter().text(
                status.center(),
                egui::Align2::CENTER_CENTER,
                glyph,
                theme::icon_font(icon::LG),
                p.icon_muted,
            );
        }
        None => {
            let mut spot = ui.new_child(UiBuilder::new().max_rect(status));
            Spinner::new().size(SpinnerSize::Sm).ui(&mut spot);
        }
    }

    let x = status.right() + space::SM;
    let right = rect.right() - space::MD;
    let mut meta: Vec<String> = agent.model.map(str::to_owned).into_iter().collect();
    // Live runs count up; finished ones show how long they took, if seen.
    if matches!(agent.state, State::Running | State::Waiting) {
        meta.push(view.clock.elapsed(agent.started, view.clock.now));
    } else if let Some(ended) = agent.ended {
        meta.push(view.clock.elapsed(agent.started, ended));
    }
    let meta = meta.join(" · ");
    let meta_font = theme::font(theme::text::META);
    let meta_w = super::galley(ui, &meta, meta_font.clone(), p.text_faint)
        .size()
        .x;
    let (style, color) = if agent.state == State::Done {
        (theme::text::BODY, p.text_muted)
    } else {
        (theme::text::BODY_STRONG, p.text)
    };
    let end = elided(
        ui,
        x,
        first,
        agent.name,
        theme::font(style),
        color,
        right - x - meta_w - space::SM,
    );
    line_at(ui, end + space::SM, first, &meta, meta_font, p.text_faint);
    let (activity, mono) = &agent.activity;
    let font = if *mono {
        theme::mono(theme::text::MONO_SM)
    } else {
        theme::font(theme::text::META)
    };
    elided(ui, x, second, activity, font, p.text_faint, right - x);
}
