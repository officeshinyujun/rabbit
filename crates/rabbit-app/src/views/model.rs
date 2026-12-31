//! What the composer's model button and the model menu both say about the
//! session's model and effort: selected (used from the next turn) vs applied
//! (what the harness confirmed for a turn).

use rabbit_protocol::{Effort, EffortReport, HarnessKind, ModelInfo, SessionSummary, TurnNumber};

use super::logo::Provider;
use crate::ui_state::View;

const LEVELS: [Effort; 5] = [
    Effort::Low,
    Effort::Medium,
    Effort::High,
    Effort::Xhigh,
    Effort::Max,
];

/// Whose model it is: the mark shown with it.
pub fn provider(harness: HarnessKind, model: Option<&ModelInfo>) -> Provider {
    match harness {
        HarnessKind::ClaudeCode => Provider::Claude,
        HarnessKind::Codex => Provider::Codex,
        HarnessKind::OpenCode if model.is_some_and(|m| m.provider == "Ollama Cloud") => {
            Provider::OllamaCloud
        }
        HarnessKind::OpenCode => Provider::OpenCode,
    }
}

/// The `ModelInfo` of `id` among the session's harness's models.
pub fn info<'a>(view: &View<'a>, harness: HarnessKind, id: &str) -> Option<&'a ModelInfo> {
    view.store
        .harness(harness)
        .and_then(|h| h.models.iter().find(|m| m.id == id))
}

/// "기본" is the absence of a level.
pub fn effort_label(effort: Option<Effort>) -> &'static str {
    match effort {
        None => "기본",
        Some(Effort::Low) => "Low",
        Some(Effort::Medium) => "Medium",
        Some(Effort::High) => "High",
        Some(Effort::Xhigh) => "XHigh",
        Some(Effort::Max) => "Max",
    }
}

/// What can be picked for the session's model, the default first. Empty for
/// a model that takes no effort. A model that has not said takes any level.
pub fn effort_choices(view: &View, session: &SessionSummary) -> Vec<Option<Effort>> {
    let ran_it = session
        .model_state
        .applied
        .as_ref()
        .is_some_and(|a| a.model == session.model);
    let unsupported = session
        .effort_state
        .applied
        .as_ref()
        .is_some_and(|a| a.report == EffortReport::Unsupported);
    let levels = info(view, session.harness, &session.model)
        .and_then(|m| m.effort_levels.as_deref())
        .unwrap_or(&LEVELS);
    if levels.is_empty() || (ran_it && unsupported) {
        return Vec::new();
    }
    std::iter::once(None)
        .chain(levels.iter().copied().map(Some))
        .collect()
}

/// The level actually running when the harness did not take the selected one
/// (rejected, or capped by the model).
pub fn overridden(session: &SessionSummary) -> Option<Effort> {
    let selected = session.effort?;
    let applied = session.effort_state.applied.as_ref()?;
    match applied.report {
        EffortReport::Level { effort } if !session.effort_state.pending && effort != selected => {
            Some(effort)
        }
        _ => None,
    }
}

/// The dimmed word after the model name; `None` for a model without effort.
pub fn effort_word(view: &View, session: &SessionSummary) -> Option<&'static str> {
    if effort_choices(view, session).is_empty() {
        return None;
    }
    Some(effort_label(overridden(session).or(session.effort)))
}

/// "다음 턴부터 · 지금 High": the running turn uses something else than what
/// is selected. Says nothing until the harness has confirmed that turn, as
/// `applied` still describes an earlier one.
pub fn next_turn_note(view: &View, session: &SessionSummary) -> Option<String> {
    let running = view
        .store
        .timelines
        .get(&session.id)
        .and_then(|t| t.items.iter().filter_map(|i| i.turn).max());
    let confirmed = |turn: TurnNumber| running.is_none_or(|running| turn >= running);
    let model = session
        .model_state
        .applied
        .as_ref()
        .filter(|a| confirmed(a.turn) && a.model != session.model)
        .map(|a| {
            info(view, session.harness, &a.model)
                .map_or(a.model.as_str(), |m| m.display_name.as_str())
        });
    let takes_effort = !effort_choices(view, session).is_empty();
    let effort = session
        .effort_state
        .applied
        .as_ref()
        .filter(|a| takes_effort && confirmed(a.turn) && a.selected != session.effort)
        .and_then(|a| match a.report {
            EffortReport::Level { effort } => Some(effort_label(Some(effort))),
            EffortReport::Unknown => Some(effort_label(a.selected)),
            EffortReport::Unsupported => None,
        });
    let now: Vec<&str> = model.into_iter().chain(effort).collect();
    (!now.is_empty()).then(|| format!("다음 턴부터 · 지금 {}", now.join(" ")))
}
