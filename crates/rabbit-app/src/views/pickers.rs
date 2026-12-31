//! Floating menus over the composer (spec §7 skill picker, §8 model menu).
//! Owner: pickers author.
//!
//! Open/closed lives in `view.nav.picker` (changed through actions); where
//! they float is `anchor` (this frame's composer layout, from the shell). Keys:
//! `PickerUp` / `PickerDown` / `PickerAccept` / `PickerDismiss` in `view.keys`.
//! A click outside also closes.

use egui::{
    Align2, Area, Color32, Context, CornerRadius, CursorIcon, Margin, Order, Rect, Response, Role,
    ScrollArea, Sense, Ui, Vec2, WidgetInfo, pos2, text::LayoutJob, vec2,
};
use rabbit_protocol::{
    Availability, Effort, HarnessInfo, HarnessKind, ModelInfo, Request, SessionId, SessionSummary,
    Skill, SkillSource, SkillSupport,
};
use ultima_egui::icons;
use ultima_egui::tokens::{TypeStyle, shadow};

use super::logo::{self, Provider};
use super::{composer, header::harness_name, model, surface};
use crate::action::{Action, Actions, Anchor};
use crate::keys::KeyIntent;
use crate::theme::{self, Palette, icon, layout, space};
use crate::ui_state::{Layout as ScreenLayout, Picker, View};

/// Head, group label and key hint rows: 16–20 line inside their padding.
const LABEL_ROW_H: f32 = 28.0;
/// The effort title row at the foot of the model menu: pad [12,8,4,8].
const EFFORT_HEAD_H: f32 = 32.0;
/// Side padding of an effort segment.
const SEGMENT_PAD: f32 = 6.0;
/// Tallest the scrolling skill list gets (three groups, seven skills).
const SKILL_LIST_MAX_H: f32 = 392.0;
/// Gap between the skill picker and the mode tabs.
const SKILL_GAP: f32 = space::MD;

#[derive(Debug, Default)]
pub struct PickersState {
    /// Highlighted row in the open picker.
    pub selected: usize,
    /// The picker and `/query` of the last frame.
    last: Option<(Picker, String)>,
}

/// The session's skills matching `query`, in the order the picker lists them
/// (user, project, plugin).
pub fn matching<'a>(view: &View<'a>, session: &SessionId, query: Option<&str>) -> Vec<&'a Skill> {
    let query = query.unwrap_or_default().to_lowercase();
    let mut skills: Vec<&Skill> = view
        .store
        .skills
        .get(session)
        .map(|all| {
            all.iter()
                .filter(|s| {
                    s.name.to_lowercase().contains(&query)
                        || s.description.to_lowercase().contains(&query)
                })
                .collect()
        })
        .unwrap_or_default();
    skills.sort_by_key(|s| group_of(&s.source).0);
    skills
}

fn group_of(source: &SkillSource) -> (u8, &'static str) {
    match source {
        SkillSource::User => (0, "사용자"),
        SkillSource::Project => (1, "프로젝트"),
        SkillSource::Plugin { .. } => (2, "플러그인"),
    }
}

/// Draw the open picker, if any, above `anchor`. `query` is the composer's `/query`.
pub fn show(
    ctx: &Context,
    view: &View,
    anchor: Anchor,
    query: Option<&str>,
    state: &mut PickersState,
    out: &mut Actions,
) {
    let (Some(picker), Some(session)) = (view.nav.picker, view.session()) else {
        state.last = None;
        return;
    };
    if !anchor.composer.is_finite() {
        return; // no composer this frame
    }
    let now = (picker, query.unwrap_or_default().to_owned());
    let opened = state.last.as_ref().map(|l| l.0) != Some(picker);
    let typed = !opened && state.last.as_ref() != Some(&now);
    state.last = Some(now);
    if opened || typed {
        state.selected = match picker {
            Picker::Skill => 0,
            Picker::Model => pickable(&model_groups(view), session.harness)
                .iter()
                .position(|(harness, m)| *harness == session.harness && m.id == session.model)
                .unwrap_or(0),
        };
    }
    let rect = match picker {
        Picker::Skill => skill_picker(ctx, view, session, anchor, query, state, opened, out),
        Picker::Model => model_menu(ctx, view, session, anchor, state, opened, out),
    };
    // Clicking the composer keeps the skill list; the model button toggles itself.
    let keep = match picker {
        Picker::Skill => anchor.composer,
        Picker::Model => anchor.model_button,
    };
    let outside = ctx.input(|i| {
        i.pointer.any_click()
            && i.pointer
                .interact_pos()
                .is_some_and(|at| !rect.contains(at) && !keep.contains(at))
    });
    if outside && !opened {
        out.push(Action::ClosePicker);
    }
}

#[expect(clippy::too_many_arguments)]
fn skill_picker(
    ctx: &Context,
    view: &View,
    session: &SessionSummary,
    anchor: Anchor,
    query: Option<&str>,
    state: &mut PickersState,
    opened: bool,
    out: &mut Actions,
) -> Rect {
    let p = theme::palette(ctx);
    let skills = matching(view, &session.id, query);
    let moved = navigate(view, state, skills.len(), out) || opened;
    let accept = |skill: &Skill, out: &mut Actions| {
        out.push(Action::AttachSkill(skill.id.clone()));
        out.push(Action::ClosePicker);
        ctx.request_repaint();
    };
    if view.has_key(KeyIntent::PickerAccept) {
        match skills.get(state.selected) {
            Some(skill) => accept(skill, out),
            None => out.push(Action::ClosePicker),
        }
    }
    let phone = view.layout == ScreenLayout::Phone;
    let bottom = anchor.composer.top() - composer::mode_row_above(view.layout) - SKILL_GAP;
    let width = layout::SKILL_PICKER_W.min(anchor.composer.width());
    // Panel = 4 + head + list + keys + 4, under the window header.
    let chrome = 2.0 * space::XS + LABEL_ROW_H * if phone { 1.0 } else { 2.0 };
    let list_h = SKILL_LIST_MAX_H.min(bottom - layout::HEADER_H - chrome);
    let pos = pos2(anchor.composer.left(), bottom);
    panel(
        ctx,
        "rabbit.picker.skill",
        pos,
        Align2::LEFT_BOTTOM,
        width,
        |ui| {
            let row = label_row(ui);
            let y = row.center().y;
            let title = paint_text(
                ui,
                pos2(row.left() + space::SM, y),
                "스킬",
                theme::text::BODY_STRONG,
                p.text,
            );
            let count = format!("{}개", skills.len());
            paint_text(
                ui,
                pos2(title + space::SM, y),
                &count,
                theme::text::META,
                p.text_faint,
            );

            list(ui, list_h, |ui| {
                if skills.is_empty() {
                    let row = label_row(ui);
                    let at = pos2(row.left() + space::SM, row.center().y);
                    paint_text(ui, at, "스킬이 없어요", theme::text::META, p.text_faint);
                }
                let mut last_group = "";
                for (i, skill) in skills.iter().enumerate() {
                    let group = group_of(&skill.source).1;
                    if group != last_group {
                        group_label(ui, group, None, &p);
                        last_group = group;
                    }
                    let response = skill_row(ui, skill, i == state.selected, &p);
                    if moved && i == state.selected {
                        response.scroll_to_me(None);
                    }
                    if hovered_by_pointer(&response) {
                        state.selected = i;
                    }
                    if response.clicked() {
                        accept(skill, out);
                    }
                }
            });
            if !phone {
                key_hints(ui, &p);
            }
        },
    )
}

/// 44 high: wand · name (+ "수동") over a one-line description.
fn skill_row(ui: &mut Ui, skill: &Skill, current: bool, p: &Palette) -> Response {
    let (rect, response) = ui.allocate_exact_size(
        vec2(ui.available_width(), layout::PICKER_ITEM_H),
        Sense::click(),
    );
    let name = format!("/{}", skill.name);
    response.widget_info(|| WidgetInfo::selected(Role::Button, true, current, &name));
    if !ui.is_rect_visible(rect) {
        return response;
    }
    if current {
        highlight(ui, rect);
    }
    let name_y = rect.top() + space::XS + 10.0;
    let icon_y = rect.top() + space::XS + icon::LG / 2.0;
    let left = rect.left() + space::SM;
    let color = if current { p.icon } else { p.icon_muted };
    ui.painter().text(
        pos2(left + icon::LG / 2.0, icon_y),
        Align2::CENTER_CENTER,
        icons::WAND_SPARKLES,
        theme::icon_font(icon::LG),
        color,
    );
    let x = left + icon::LG + space::SM;
    let right = rect.right() - space::SM;
    let mut end = paint_line(
        ui,
        pos2(x, name_y),
        &name,
        theme::text::BODY_STRONG,
        p.text,
        right - x,
    );
    let tags = [
        skill.manual_only.then_some("수동"),
        (skill.support == SkillSupport::Partial).then_some("부분"),
    ];
    for tag in tags.into_iter().flatten() {
        let at = pos2(end + space::SM, name_y);
        end = paint_text(ui, at, tag, theme::text::META, p.text_faint);
    }
    let desc_y = rect.top() + space::XS + 20.0 + 8.0;
    paint_line(
        ui,
        pos2(x, desc_y),
        &skill.description,
        theme::text::META,
        p.text_muted,
        right - x,
    );
    response.on_hover_cursor(CursorIcon::PointingHand)
}

/// "↑ ↓ 이동 · ↵ 붙이기 · esc 닫기"
fn key_hints(ui: &mut Ui, p: &Palette) {
    let row = label_row_at(ui, LABEL_ROW_H);
    let y = row.top() + space::SM + 8.0;
    let mut x = row.left() + space::SM;
    let hints: [(&[char], &str); 3] = [
        (&[icons::ARROW_UP, icons::ARROW_DOWN], "이동"),
        (&[icons::CORNER_DOWN_LEFT], "붙이기"),
        (&[], "esc 닫기"),
    ];
    for (glyphs, label) in hints {
        for glyph_char in glyphs {
            ui.painter().text(
                pos2(x + icon::SM / 2.0, y),
                Align2::CENTER_CENTER,
                glyph_char,
                theme::icon_font(icon::SM),
                p.icon_muted,
            );
            x += icon::SM + space::XS;
        }
        x = paint_text(ui, pos2(x, y), label, theme::text::META, p.text_faint) + space::MD;
    }
}

/// Models of one harness served by one provider, under one mark.
struct ModelGroup<'a> {
    harness: &'a HarnessInfo,
    provider: Provider,
    models: Vec<&'a ModelInfo>,
}

impl ModelGroup<'_> {
    fn name(&self) -> &'static str {
        match self.provider {
            Provider::OllamaCloud => "Ollama Cloud",
            _ => harness_name(self.harness.kind),
        }
    }

    /// Its models switch this session or, for another ready harness, start a
    /// new one.
    fn usable(&self, session: HarnessKind) -> bool {
        self.harness.kind == session
            || matches!(self.harness.availability, Availability::Ready { .. })
    }

    /// How it is reached, and what picking it does or why it cannot be picked.
    fn note(&self, session: &SessionSummary) -> String {
        let via = (self.provider == Provider::OllamaCloud).then_some("OpenCode로 연결");
        let why = if !matches!(self.harness.availability, Availability::Ready { .. }) {
            Some("나중에")
        } else {
            (self.harness.kind != session.harness).then_some("새 세션에서")
        };
        let notes: Vec<&str> = via.into_iter().chain(why).collect();
        notes.join(" · ")
    }
}

/// Every offered model, in the order the menu lists them.
fn model_groups<'a>(view: &View<'a>) -> Vec<ModelGroup<'a>> {
    let mut groups: Vec<ModelGroup<'a>> = Vec::new();
    for harness in &view.store.harnesses {
        for info in &harness.models {
            let provider = model::provider(harness.kind, Some(info));
            let same = groups
                .iter_mut()
                .find(|g| g.harness.kind == harness.kind && g.provider == provider);
            match same {
                Some(group) => group.models.push(info),
                None => groups.push(ModelGroup {
                    harness,
                    provider,
                    models: vec![info],
                }),
            }
        }
    }
    groups
}

/// The models that can be picked from a session of `session` (the keyboard's
/// rows), each with its harness.
fn pickable<'a>(
    groups: &[ModelGroup<'a>],
    session: HarnessKind,
) -> Vec<(HarnessKind, &'a ModelInfo)> {
    groups
        .iter()
        .filter(|g| g.usable(session))
        .flat_map(|g| g.models.iter().map(|m| (g.harness.kind, *m)))
        .collect()
}

fn model_menu(
    ctx: &Context,
    view: &View,
    session: &SessionSummary,
    anchor: Anchor,
    state: &mut PickersState,
    opened: bool,
    out: &mut Actions,
) -> Rect {
    let p = theme::palette(ctx);
    let groups = model_groups(view);
    let current = pickable(&groups, session.harness);
    let moved = navigate(view, state, current.len(), out) || opened;
    let choose = |harness: HarnessKind, model: &str, out: &mut Actions| {
        if harness != session.harness {
            out.request(Request::CreateSession {
                project_id: session.project_id.clone(),
                harness,
                model: model.to_owned(),
            });
        } else if model != session.model {
            out.request(Request::SetModel {
                session_id: session.id.clone(),
                model: model.to_owned(),
            });
        }
        out.push(Action::ClosePicker);
        ctx.request_repaint();
    };
    if view.has_key(KeyIntent::PickerAccept) {
        match current.get(state.selected) {
            Some((harness, model)) => choose(*harness, &model.id, out),
            None => out.push(Action::ClosePicker),
        }
    }
    let phone = view.layout == ScreenLayout::Phone;
    let row_h = if phone {
        layout::ROW_H
    } else {
        layout::MENU_ROW_H
    };
    let effort_h = if phone {
        layout::TOUCH_ICON
    } else {
        layout::EFFORT_H
    };
    let choices = model::effort_choices(view, session);
    // Head, track (pad 4) and 4 under it.
    let foot_h = if choices.is_empty() {
        0.0
    } else {
        EFFORT_HEAD_H + effort_h + 3.0 * space::XS
    };
    let bottom = anchor.composer.top() - layout::MENU_GAP;
    let list_h = bottom - layout::HEADER_H - 2.0 * space::XS - foot_h;
    let pos = pos2(anchor.send_button.right(), bottom);
    panel(
        ctx,
        "rabbit.picker.model",
        pos,
        Align2::RIGHT_BOTTOM,
        layout::MODEL_MENU_W,
        |ui| {
            list(ui, list_h, |ui| {
                let mut next = 0;
                for group in &groups {
                    let usable = group.usable(session.harness);
                    let own = group.harness.kind == session.harness;
                    model_group_label(ui, group, &group.note(session), &p);
                    for model in &group.models {
                        // Index among the keyboard's rows.
                        let index = usable.then(|| {
                            next += 1;
                            next - 1
                        });
                        let row = ModelRow {
                            name: &model.display_name,
                            note: model.description.as_deref().unwrap_or_default(),
                            height: row_h,
                            usable,
                            chosen: own && model.id == session.model,
                            current: index == Some(state.selected),
                        };
                        let response = row.show(ui, &p);
                        if moved && row.current {
                            response.scroll_to_me(None);
                        }
                        if let Some(index) = index {
                            if hovered_by_pointer(&response) {
                                state.selected = index;
                            }
                            if response.clicked() {
                                choose(group.harness.kind, &model.id, out);
                            }
                        }
                    }
                }
            });
            if !choices.is_empty()
                && let Some(effort) = effort_foot(ui, session, &choices, effort_h, &p)
            {
                if effort != session.effort {
                    out.request(Request::SetEffort {
                        session_id: session.id.clone(),
                        effort,
                    });
                }
                out.push(Action::ClosePicker);
                ctx.request_repaint();
            }
        },
    )
}

/// Pad [8,8,4,8]: provider mark · name · note.
fn model_group_label(ui: &mut Ui, group: &ModelGroup, note: &str, p: &Palette) {
    let row = label_row(ui);
    let y = row.top() + space::SM + 8.0;
    let side = layout::PROVIDER_MARK;
    let left = row.left() + space::SM;
    let mark = Rect::from_center_size(pos2(left + side / 2.0, y), Vec2::splat(side));
    logo::provider(ui, mark, group.provider, p.icon_muted);
    let at = pos2(left + side + space::SM, y);
    let end = paint_text(ui, at, group.name(), theme::text::LABEL, p.text_faint);
    if !note.is_empty() {
        let at = pos2(end + space::SM, y);
        paint_text(ui, at, note, theme::text::META, p.text_faint);
    }
}

/// "Effort" and the levels in one track. Returns the clicked one.
fn effort_foot(
    ui: &mut Ui,
    session: &SessionSummary,
    choices: &[Option<Effort>],
    height: f32,
    p: &Palette,
) -> Option<Option<Effort>> {
    let head = label_row_at(ui, EFFORT_HEAD_H);
    let y = head.top() + space::MD + 8.0;
    let at = pos2(head.left() + space::SM, y);
    let end = paint_text(ui, at, "Effort", theme::text::LABEL, p.text_muted);
    let hint = match model::overridden(session) {
        Some(running) => format!("실제 실행은 {}", model::effort_label(Some(running))),
        None => "높을수록 깊게 · 느림".to_owned(),
    };
    let at = pos2(end + space::SM, y);
    paint_text(ui, at, &hint, theme::text::META, p.text_faint);

    let outer = label_row_at(ui, height + 3.0 * space::XS);
    let track = Rect::from_min_max(
        pos2(outer.left() + space::XS, outer.top()),
        pos2(outer.right() - space::XS, outer.bottom() - space::XS),
    );
    let radius = CornerRadius::same(theme::radius::CONTROL as u8);
    ui.painter().rect_filled(track, radius, p.canvas);

    let labels: Vec<_> = choices
        .iter()
        .map(|&choice| {
            ui.painter().layout_no_wrap(
                model::effort_label(choice).to_owned(),
                theme::font(theme::text::LABEL),
                Color32::PLACEHOLDER,
            )
        })
        .collect();
    // Segments as wide as their word (pad [0,6]), spread over the track.
    let inside = track.shrink(space::XS);
    let used: f32 = labels.iter().map(|g| g.size().x + 2.0 * SEGMENT_PAD).sum();
    let gap = (inside.width() - used) / (labels.len().max(2) - 1) as f32;
    let mut x = inside.left();
    let mut clicked = None;
    for (&choice, label) in choices.iter().zip(labels) {
        let size = vec2(label.size().x + 2.0 * SEGMENT_PAD, height);
        let rect = Rect::from_min_size(pos2(x, inside.top()), size);
        x += size.x + gap;
        let word = model::effort_label(choice);
        let response = ui.interact(rect, ui.scope_id().with(word), Sense::click());
        let selected = choice == session.effort;
        response.widget_info(|| {
            WidgetInfo::selected(Role::Button, true, selected, format!("effort {word}"))
        });
        let radius = CornerRadius::same(theme::radius::CHIP as u8);
        if selected {
            ui.painter().rect_filled(rect, radius, p.selected);
        } else if response.hovered() {
            ui.painter().rect_filled(rect, radius, p.hover);
        }
        let color = if selected || response.hovered() {
            p.text
        } else {
            p.text_muted
        };
        ui.painter()
            .galley(rect.center() - label.size() / 2.0, label, color);
        if response.on_hover_cursor(CursorIcon::PointingHand).clicked() {
            clicked = Some(choice);
        }
    }
    clicked
}

struct ModelRow<'a> {
    name: &'a str,
    note: &'a str,
    height: f32,
    usable: bool,
    /// The session's model (check mark).
    chosen: bool,
    /// Keyboard / pointer highlight.
    current: bool,
}

impl ModelRow<'_> {
    /// Check (or a 14 slot) · name · note.
    fn show(&self, ui: &mut Ui, p: &Palette) -> Response {
        let sense = if self.usable {
            Sense::click()
        } else {
            Sense::hover()
        };
        let (rect, response) =
            ui.allocate_exact_size(vec2(ui.available_width(), self.height), sense);
        response.widget_info(|| {
            WidgetInfo::selected(Role::Button, self.usable, self.chosen, self.name)
        });
        if !ui.is_rect_visible(rect) {
            return response;
        }
        if self.current {
            highlight(ui, rect);
        }
        let y = rect.center().y;
        let left = rect.left() + space::SM;
        if self.chosen {
            ui.painter().text(
                pos2(left + icon::LG / 2.0, y),
                Align2::CENTER_CENTER,
                icons::CHECK,
                theme::icon_font(icon::LG),
                p.icon,
            );
        }
        let (style, color) = if self.usable {
            (theme::text::BODY_STRONG, p.text)
        } else {
            (theme::text::BODY, p.text_faint)
        };
        let x = left + icon::LG + space::SM;
        let max = rect.right() - space::SM - x;
        let end = paint_line(ui, pos2(x, y), self.name, style, color, max);
        if !self.note.is_empty() {
            // The harness's own summaries can be long: cut, full text on hover.
            let at = pos2(end + space::SM, y);
            let room = rect.right() - space::SM - at.x;
            // Faint text does not read on a highlighted row.
            let color = if self.current || self.chosen {
                p.text_muted
            } else {
                p.text_faint
            };
            paint_line(ui, at, self.note, theme::text::META, color, room);
        }
        let response = if self.note.is_empty() {
            response
        } else {
            response.on_hover_text(self.note)
        };
        if self.usable {
            response.on_hover_cursor(CursorIcon::PointingHand)
        } else {
            response
        }
    }
}

/// Apply ↑ / ↓ / Esc. True when the highlight moved.
fn navigate(view: &View, state: &mut PickersState, len: usize, out: &mut Actions) -> bool {
    let before = state.selected;
    for intent in view.keys {
        match intent {
            KeyIntent::PickerUp => state.selected = state.selected.saturating_sub(1),
            KeyIntent::PickerDown => state.selected += 1,
            KeyIntent::PickerDismiss => out.push(Action::ClosePicker),
            _ => {}
        }
        state.selected = state.selected.min(len.saturating_sub(1));
    }
    state.selected = state.selected.min(len.saturating_sub(1));
    state.selected != before
}

/// A menu surface at `pos`. Returns its rect.
fn panel(
    ctx: &Context,
    id: &str,
    pos: egui::Pos2,
    pivot: Align2,
    width: f32,
    add: impl FnOnce(&mut Ui),
) -> Rect {
    let p = theme::palette(ctx);
    Area::new(egui::Id::unique(id))
        .order(Order::Foreground)
        .pivot(pivot)
        .fixed_pos(pos)
        .show(ctx, |ui| {
            surface(p.float, theme::radius::CARD, Margin::same(space::XS as i8))
                .shadow(ultima_egui::shadow(shadow::S600))
                .show(ui, |ui| {
                    ui.set_width(width - 2.0 * space::XS);
                    ui.spacing_mut().item_spacing = Vec2::ZERO;
                    add(ui);
                });
        })
        .response
        .rect
}

/// The scrolling part of a menu, as tall as its rows up to `max_h`.
fn list(ui: &mut Ui, max_h: f32, add: impl FnOnce(&mut Ui)) {
    let max_h = max_h.max(layout::PICKER_ITEM_H);
    ScrollArea::vertical()
        .max_height(max_h)
        .min_scrolled_height(max_h)
        .show(ui, add);
}

fn label_row(ui: &mut Ui) -> Rect {
    label_row_at(ui, LABEL_ROW_H)
}

fn label_row_at(ui: &mut Ui, height: f32) -> Rect {
    ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover())
        .0
}

/// Pad [8,8,4,8]: 11 Medium name, optionally followed by a note.
fn group_label(ui: &mut Ui, name: &str, note: Option<&str>, p: &Palette) {
    let row = label_row(ui);
    let y = row.top() + space::SM + 8.0;
    let at = pos2(row.left() + space::SM, y);
    let end = paint_text(ui, at, name, theme::text::LABEL, p.text_faint);
    if let Some(note) = note {
        let at = pos2(end + space::SM, y);
        paint_text(ui, at, note, theme::text::META, p.text_faint);
    }
}

fn highlight(ui: &Ui, rect: Rect) {
    let radius = CornerRadius::same(theme::radius::CONTROL as u8);
    ui.painter()
        .rect_filled(rect, radius, ultima_egui::hover_fill(ui));
}

/// A resting pointer must not override the keyboard highlight.
fn hovered_by_pointer(response: &Response) -> bool {
    response.hovered() && response.ctx.input(|i| i.pointer.delta() != Vec2::ZERO)
}

/// Text vertically centred on `left_center.y`. Returns where it ends.
fn paint_text(ui: &Ui, left_center: egui::Pos2, s: &str, style: TypeStyle, color: Color32) -> f32 {
    paint_line(ui, left_center, s, style, color, f32::INFINITY)
}

/// Like [`paint_text`], cut with "…" at `max_width`.
fn paint_line(
    ui: &Ui,
    left_center: egui::Pos2,
    s: &str,
    style: TypeStyle,
    color: Color32,
    max_width: f32,
) -> f32 {
    let mut job = LayoutJob::simple_singleline(s.to_owned(), theme::font(style), color);
    job.wrap.max_width = max_width;
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    let galley = ui.painter().layout_job(job);
    let size = galley.size();
    ui.painter()
        .galley(left_center - vec2(0.0, size.y / 2.0), galley, color);
    left_center.x + size.x
}
