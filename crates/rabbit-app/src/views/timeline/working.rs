//! The line under the newest entry while a turn runs: the mark pulsing, what
//! the agent is doing, and for how long. It moves even when nothing else does.

use std::time::Duration;

use egui::text::{LayoutJob, TextFormat};
use egui::{Align2, Color32, FontId, Role, Sense, Ui, WidgetInfo, pos2, vec2};
use rabbit_protocol::{ItemBody, TimelineItem, Timestamp, ToolStatus};

use super::is_subagent;
use crate::theme::{self, icon, space};
use crate::ui_state::View;
use crate::views::logo;

pub const HEIGHT: f32 = space::XL;
/// One pulse of the mark, one pass of the highlight.
const PULSE_SECS: f64 = 1.2;
const SWEEP_SECS: f64 = 1.8;
/// Characters the highlight fades over, on each side.
const SPREAD: f32 = 4.0;

/// What the items since the last turn ended say is going on.
fn doing(items: &[TimelineItem]) -> String {
    let turn = current(items);
    let running = |i: &&TimelineItem| {
        matches!(
            i.body,
            ItemBody::ToolCall {
                status: ToolStatus::Running,
                ..
            }
        )
    };
    // A running row says what it is itself; only a subagent's work, shown in
    // its card, is named here.
    if let Some(tool) = turn.iter().rev().find(running) {
        let inside = tool.parent.is_some()
            || matches!(&tool.body, ItemBody::ToolCall { name, .. } if is_subagent(name));
        let own_row = turn
            .iter()
            .filter(|i| running(i) && i.parent.is_none())
            .any(|i| !matches!(&i.body, ItemBody::ToolCall { name, .. } if is_subagent(name)));
        if own_row {
            return "작업 중".into();
        }
        if inside {
            return "서브에이전트 작업 중".into();
        }
    }
    let last = turn
        .iter()
        .rev()
        .filter(|i| i.parent.is_none())
        .find(|i| !matches!(i.body, ItemBody::UserMessage { queued: true, .. }));
    match last.map(|i| &i.body) {
        Some(ItemBody::AssistantText {
            text,
            streaming: true,
        }) if !text.is_empty() => "답변 쓰는 중".into(),
        _ => "생각하는 중".into(),
    }
}

/// `parts` as one line with a highlight running left to right through it.
pub(super) fn shimmer(
    parts: &[(&str, FontId)],
    base: Color32,
    bright: Color32,
    time: f64,
) -> LayoutJob {
    let count = parts.iter().map(|(t, _)| t.chars().count()).sum::<usize>() as f32;
    let sweep = (time / SWEEP_SECS).fract() as f32;
    let centre = sweep * (count + 2.0 * SPREAD) - SPREAD;
    let mut job = LayoutJob::default();
    let mut i = 0;
    for (text, font) in parts {
        for c in text.chars() {
            let light = (1.0 - (i as f32 - centre).abs() / SPREAD).max(0.0);
            let color = base.lerp_to_gamma(bright, light);
            job.append(
                c.encode_utf8(&mut [0; 4]),
                0.0,
                TextFormat::simple(font.clone(), color),
            );
            i += 1;
        }
    }
    job
}

/// The items after the last finished turn.
fn current(items: &[TimelineItem]) -> &[TimelineItem] {
    let ended = |i: &TimelineItem| matches!(i.body, ItemBody::TurnEnded { .. });
    let from = items.iter().rposition(ended).map_or(0, |i| i + 1);
    &items[from..]
}

/// When the running turn began: its message, or the end of the turn before for
/// a message that had been waiting. `None` with nothing to tell from.
fn since(items: &[TimelineItem]) -> Option<Timestamp> {
    let turn = current(items);
    let ended = items.len().checked_sub(turn.len() + 1);
    let ended = ended.map(|i| items[i].created_at);
    let first = turn
        .iter()
        .find(|i| !matches!(i.body, ItemBody::UserMessage { queued: true, .. }))
        .map(|i| i.created_at);
    first.max(ended)
}

pub fn show(ui: &mut Ui, view: &View, items: &[TimelineItem]) {
    let p = theme::palette(ui.ctx());
    let what = doing(items);
    let elapsed = since(items).map(|from| view.clock.elapsed(from, view.clock.now));
    let time = ui.input(|i| i.time);
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), HEIGHT), Sense::hover());
    response.widget_info(|| {
        let label = format!("{what} {}", elapsed.as_deref().unwrap_or_default());
        WidgetInfo::labeled(Role::Label, true, label.trim())
    });
    if !ui.is_rect_visible(rect) {
        return;
    }
    let pulse = (time / PULSE_SECS).fract() * std::f64::consts::TAU;
    let alpha = 0.65 - 0.35 * pulse.cos() as f32;
    let mark = egui::Rect::from_min_size(
        pos2(rect.left(), rect.center().y - icon::COMPONENT / 2.0),
        egui::Vec2::splat(icon::COMPONENT),
    );
    logo::paint(ui, mark, ultima_egui::fade(p.text, alpha));

    let font = theme::font(theme::text::BODY);
    let job = shimmer(&[(&what, font)], p.text_faint, p.text, time);
    let words = ui.painter().layout_job(job);
    let at = pos2(
        mark.right() + space::SM,
        rect.center().y - words.size().y / 2.0,
    );
    let end = at.x + words.size().x;
    ui.painter().galley(at, words, p.text_faint);
    if let Some(elapsed) = elapsed {
        ui.painter().text(
            pos2(end + space::SM, rect.center().y),
            Align2::LEFT_CENTER,
            elapsed,
            theme::font(theme::text::META),
            p.text_faint,
        );
    }
    ui.ctx().request_repaint_after(Duration::from_millis(33));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(created_at: Timestamp, body: ItemBody) -> TimelineItem {
        TimelineItem {
            id: format!("i{created_at}").as_str().into(),
            turn: None,
            parent: None,
            created_at,
            body,
        }
    }

    fn message(queued: bool) -> ItemBody {
        ItemBody::UserMessage {
            text: "해 줘".into(),
            skill: None,
            queued,
            images: Vec::new(),
        }
    }

    fn tool(name: &str, summary: &str, status: ToolStatus) -> ItemBody {
        ItemBody::ToolCall {
            name: name.into(),
            summary: summary.into(),
            input: serde_json::Value::Null,
            status,
            output: None,
            ended_at: None,
        }
    }

    #[test]
    fn says_what_the_turn_is_doing() {
        let mut items = vec![item(10, message(false))];
        assert_eq!(doing(&items), "생각하는 중");
        items.push(item(
            11,
            tool("Edit", "src/a/retry.ts", ToolStatus::Running),
        ));
        assert_eq!(doing(&items), "작업 중");
        items[1] = item(11, tool("Bash", "npm test", ToolStatus::Succeeded));
        assert_eq!(doing(&items), "생각하는 중");
        let text = ItemBody::AssistantText {
            text: "다 됐".into(),
            streaming: true,
        };
        items.push(item(12, text));
        // A message sent meanwhile waits and changes nothing.
        items.push(item(13, message(true)));
        assert_eq!(doing(&items), "답변 쓰는 중");
    }

    #[test]
    fn counts_from_the_start_of_the_turn() {
        let ended = ItemBody::TurnEnded {
            outcome: rabbit_protocol::TurnOutcome::Completed,
        };
        let mut items = vec![item(10, message(false))];
        assert_eq!(since(&items), Some(10));
        items.push(item(20, ended));
        assert_eq!(since(&items), Some(20));
        items.push(item(30, message(false)));
        assert_eq!(since(&items), Some(30));
        // Queued before the turn before ended: it began when that did.
        items[2].created_at = 15;
        assert_eq!(since(&items), Some(20));
        assert_eq!(since(&[]), None);
    }
}
