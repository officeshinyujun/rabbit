//! Mode tabs + composer (spec §6, phone §10). The only roomy area. Owner:
//! composer author.
//!
//! Keys: Enter / Tab never reach the text input; they arrive as
//! `view.keys` ([`crate::keys`]) and must be applied *after* the input is
//! drawn. Keep [`input_id`] on the text input: the app uses it to know the
//! composer has focus. Never `request_focus` while it already has focus
//! (egui 0.37 breaks the Korean composition).
//!
//! No attach button: `Request::SendMessage` carries text and a skill only.

use std::collections::HashMap;

use egui::{
    Align, Align2, Color32, CornerRadius, CursorIcon, Id, Layout, Margin, Rect, Response, Role,
    ScrollArea, Sense, TextEdit, Ui, WidgetInfo, pos2, text::LayoutJob, vec2,
};
use rabbit_protocol::{
    DesignDecision, DesignPhase, Mode, ModeBadge, ModeFailure, Request, SessionId, SessionStatus,
    SessionSummary,
};
use ultima_egui::icons;
use ultima_egui::tokens::shadow;

use super::logo::{self, Provider};
use super::{glyph, model, pickers, surface, text};
use crate::action::{Action, Actions, Anchor};
use crate::keys::KeyIntent;
use crate::theme::{self, icon, layout, space};
use crate::ui_state::{Layout as ScreenLayout, Picker, View};

/// The composer text input's id (focus checks in `raw_input_hook`).
pub fn input_id() -> Id {
    Id::unique("rabbit.composer.input")
}

/// The input grows with its text up to this height, then scrolls.
const INPUT_MAX_H: f32 = 200.0;
/// Skill chip height: 16 line + 4 above and below.
const CHIP_H: f32 = 24.0;
/// Phone mode segments (spec §10): 44 high, fixed widths.
const PHONE_SEGMENT_W: [f32; 2] = [72.0, 64.0];

/// Height of the mode tabs and the gap under them: what sits between the top of
/// the composer and the top of its input box (the skill picker floats above it).
pub fn mode_row_above(layout: ScreenLayout) -> f32 {
    segment_height(layout) + mode_gap(layout)
}

fn segment_height(layout: ScreenLayout) -> f32 {
    match layout {
        ScreenLayout::Desktop => layout::SEGMENT_H,
        ScreenLayout::Phone => layout::TOUCH_ICON,
    }
}

fn mode_gap(layout: ScreenLayout) -> f32 {
    match layout {
        ScreenLayout::Desktop => space::SM,
        ScreenLayout::Phone => space::SM,
    }
}

#[derive(Debug, Default)]
pub struct ComposerState {
    pub draft: String,
    /// `Skill::id` attached to the next message.
    pub skill: Option<String>,
    /// Focus the input on the next frame (only if it has no focus).
    pub refocus: bool,
    /// Session `draft` and `skill` belong to.
    owner: Option<SessionId>,
    /// Unsent input of the other sessions.
    parked: HashMap<SessionId, (String, Option<String>)>,
    /// The picker seen open last frame.
    open: Option<Picker>,
    /// Skill picker opened from the button: stays open whatever is typed.
    manual: bool,
    /// Skill picker closed by the user while `/query` is still typed.
    dismissed: bool,
}

impl ComposerState {
    /// `/query` while typing a skill name (opens the skill picker).
    pub fn skill_query(&self) -> Option<&str> {
        self.draft
            .strip_prefix('/')
            .filter(|q| !q.contains(char::is_whitespace))
    }

    /// From the skill picker: attach as a chip and drop the typed `/query`.
    pub fn attach_skill(&mut self, id: String) {
        if self.skill_query().is_some() {
            self.draft.clear();
        }
        self.skill = Some(id);
        self.refocus = true;
        self.manual = false;
    }

    /// Each session keeps its own unsent input.
    fn adopt(&mut self, session: &SessionId) {
        if self.owner.as_ref() == Some(session) {
            return;
        }
        if let Some(previous) = self.owner.replace(session.clone()) {
            let unsent = (std::mem::take(&mut self.draft), self.skill.take());
            self.parked.insert(previous, unsent);
            (self.draft, self.skill) = self.parked.remove(session).unwrap_or_default();
            (self.open, self.manual, self.dismissed) = (None, false, false);
        }
    }

    /// Notice a picker that was closed since last frame (Esc, click outside,
    /// picked): give the input its focus back.
    fn watch_picker(&mut self, now: Option<Picker>) {
        if let Some(was) = self.open
            && now != Some(was)
        {
            self.refocus = true;
            if was == Picker::Skill {
                self.manual = false;
                self.dismissed = self.skill_query().is_some();
            }
        }
        self.open = now;
    }
}

/// `ui` is the column below the timeline. `above_input` draws what waits for
/// an answer right on top of the input. Returns where pickers anchor.
pub fn show(
    ui: &mut Ui,
    view: &View,
    state: &mut ComposerState,
    out: &mut Actions,
    above_input: impl FnOnce(&mut Ui, &mut Actions),
) -> Anchor {
    let Some(session) = view.session() else {
        return Anchor::default();
    };
    state.adopt(&session.id);
    state.watch_picker(view.nav.picker);
    let mut anchor = Anchor::default();
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing = vec2(space::XS, mode_gap(view.layout));
        // Text scrolling above is cut here, clear of the tabs.
        ui.add_space(space::MD);
        mode_row(ui, view, session, state, out);
        above_input(ui, out);
        input_box(ui, view, session, state, &mut anchor, out);
    });

    // After the input: this frame's committed text is in the draft.
    for intent in view.keys {
        match intent {
            KeyIntent::Send => submit(view, session, state, out),
            KeyIntent::ToggleMode if view.can_act() => {
                let mode = match session.mode.selected {
                    Mode::Tweak => Mode::Deck,
                    Mode::Deck => Mode::Tweak,
                };
                set_mode(session, mode, out);
            }
            _ => {}
        }
    }
    follow_slash(view, session, state, out);
    if state.refocus {
        ui.ctx().request_repaint();
    }
    anchor
}

/// Open and close the skill picker as `/query` is typed.
fn follow_slash(
    view: &View,
    session: &SessionSummary,
    state: &mut ComposerState,
    out: &mut Actions,
) {
    if state.skill_query().is_none() {
        state.dismissed = false;
    }
    let query = state.skill_query();
    // A `/word` that matches no skill is just text: Enter sends it.
    let wanted = query.is_some() && !pickers::matching(view, &session.id, query).is_empty();
    match view.nav.picker {
        None if wanted && !state.dismissed => out.push(Action::OpenPicker(Picker::Skill)),
        Some(Picker::Skill) if !wanted && !state.manual && state.open.is_some() => {
            // Closed by typing, not by the user: it may reopen.
            state.open = None;
            out.push(Action::ClosePicker);
        }
        _ => {}
    }
}

fn set_mode(session: &SessionSummary, mode: Mode, out: &mut Actions) {
    out.request(Request::SetMode {
        session_id: session.id.clone(),
        mode,
    });
}

/// The daemon refuses a message while the harness or the mode skill is broken;
/// keep the text in the input then.
fn sendable(view: &View, session: &SessionSummary, state: &ComposerState) -> bool {
    view.can_act()
        && !state.draft.trim().is_empty()
        && !matches!(session.status, SessionStatus::Error { .. })
        && !matches!(session.mode.badge, ModeBadge::Failed { .. })
}

fn submit(view: &View, session: &SessionSummary, state: &mut ComposerState, out: &mut Actions) {
    if !sendable(view, session, state) {
        return;
    }
    let text = state.draft.trim_end().to_owned();
    let session_id = session.id.clone();
    // While mockups wait for a verdict, plain text asks for changes.
    if session.design.phase == DesignPhase::AwaitingApproval && state.skill.is_none() {
        out.request(Request::DecideDesign {
            session_id,
            decision: DesignDecision::RequestChanges { feedback: text },
        });
    } else {
        out.request(Request::SendMessage {
            session_id,
            text,
            skill: state.skill.take(),
        });
    }
    state.draft.clear();
    if view.nav.picker.is_some() {
        out.push(Action::ClosePicker);
    }
}

fn mode_row(
    ui: &mut Ui,
    view: &View,
    session: &SessionSummary,
    state: &mut ComposerState,
    out: &mut Actions,
) {
    let p = theme::palette(ui.ctx());
    let height = segment_height(view.layout);
    let phone = view.layout == ScreenLayout::Phone;
    ui.allocate_ui_with_layout(
        vec2(ui.available_width(), height),
        Layout::left_to_right(Align::Center),
        |ui| {
            ui.spacing_mut().item_spacing.x = space::XS;
            let tabs = [(Mode::Tweak, "tweak"), (Mode::Deck, "deck")];
            for ((mode, label), phone_w) in tabs.into_iter().zip(PHONE_SEGMENT_W) {
                let selected = session.mode.selected == mode;
                let min_w = if phone { phone_w } else { 0.0 };
                if segment(ui, label, selected, view.can_act(), vec2(min_w, height)).clicked() {
                    state.refocus = !phone;
                    if !selected {
                        set_mode(session, mode, out);
                    }
                }
            }
            ui.add_space(space::SM);
            let (badge, glyph_char) = match &session.mode.badge {
                ModeBadge::Applied => ("적용됨", icons::CHECK),
                ModeBadge::AppliedAccumulated => ("적용됨 · 누적", icons::CHECK),
                ModeBadge::Pending => ("대기 · 다음 턴부터", icons::CLOCK),
                ModeBadge::Partial => ("부분 적용", icons::CIRCLE_ALERT),
                ModeBadge::Failed { .. } => ("적용 실패", icons::CIRCLE_X),
            };
            let mark = glyph(ui, glyph_char, icon::MD, p.icon_muted);
            let hint = if phone {
                badge.to_owned()
            } else {
                format!("{badge} · Tab으로 전환")
            };
            let label = text(ui, hint, theme::text::META, p.text_faint);
            if let ModeBadge::Failed { reason } = &session.mode.badge {
                let why = match reason {
                    ModeFailure::SourceMissing { path } => format!("스킬 파일이 없어요: {path}"),
                    ModeFailure::HarnessRestartFailed { message } => message.clone(),
                };
                mark.union(label).on_hover_text(why);
            }
        },
    );
}

/// One mode tab: 13 Medium, pad [0,16]; selected = surface-3 + Shadow/100.
fn segment(ui: &mut Ui, label: &str, selected: bool, enabled: bool, min: egui::Vec2) -> Response {
    let p = theme::palette(ui.ctx());
    let galley = ui.painter().layout_no_wrap(
        label.to_owned(),
        theme::font(theme::text::BODY_STRONG),
        Color32::PLACEHOLDER,
    );
    let size = vec2((galley.size().x + 2.0 * space::LG).max(min.x), min.y);
    let (rect, response) = ui.allocate_exact_size(size, clickable(enabled));
    response.widget_info(|| WidgetInfo::selected(Role::Button, enabled, selected, label));
    let radius = CornerRadius::same(theme::radius::CONTROL as u8);
    let hovered = enabled && response.hovered();
    if selected {
        ultima_egui::paint_shadow(ui.painter(), rect, radius, shadow::S100);
        ui.painter().rect_filled(rect, radius, p.raised);
    } else if hovered {
        ui.painter().rect_filled(rect, radius, p.hover);
    }
    let color = if selected || hovered {
        p.text
    } else {
        p.text_muted
    };
    ui.painter()
        .galley(rect.center() - galley.size() / 2.0, galley, color);
    pointer(response, enabled)
}

fn input_box(
    ui: &mut Ui,
    view: &View,
    session: &SessionSummary,
    state: &mut ComposerState,
    anchor: &mut Anchor,
    out: &mut Actions,
) {
    let p = theme::palette(ui.ctx());
    let phone = view.layout == ScreenLayout::Phone;
    let pad = if phone {
        Margin {
            left: space::MD as i8,
            right: space::XS as i8,
            top: space::MD as i8,
            bottom: space::XS as i8,
        }
    } else {
        Margin {
            left: space::COMPOSER_PAD_X as i8,
            right: space::COMPOSER_PAD_X as i8,
            top: space::COMPOSER_PAD_TOP as i8,
            bottom: space::COMPOSER_PAD_BOTTOM as i8,
        }
    };
    let response = surface(p.float, theme::radius::CARD, pad)
        .shadow(ultima_egui::shadow(shadow::S200))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing =
                vec2(space::XS, if phone { space::SM } else { space::MD });
            // Text starts at the same x as the toolbar glyphs.
            let inset = if phone {
                0
            } else {
                space::COMPOSER_TEXT_INSET as i8
            };
            egui::Frame::NONE
                .inner_margin(Margin::symmetric(inset, 0))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.spacing_mut().item_spacing.y = space::SM;
                    if let Some(skill) = state.skill.clone() {
                        chip(ui, view, session, &skill, state);
                    }
                    input(ui, view, session, state);
                });
            toolbar(ui, view, session, state, anchor, out);
        });
    anchor.composer = response.response.rect;
}

fn input(ui: &mut Ui, view: &View, session: &SessionSummary, state: &mut ComposerState) {
    let style = if view.layout == ScreenLayout::Phone {
        theme::text::PHONE_BODY
    } else {
        theme::text::BODY
    };
    let hint = if session.design.phase == DesignPhase::AwaitingApproval {
        "고칠 점을 적으면 수정 요청으로 보내요"
    } else {
        "메시지 보내기"
    };
    let faint = theme::palette(ui.ctx()).text_faint;
    let font = theme::font(style);
    let row = ui.fonts_mut(|f| f.row_height(&font));
    // 20 high lines, keeping egui's own layouter (and so its IME handling).
    ui.spacing_mut().extra_text_line_spacing = (style.line_height - row).max(0.0);
    ui.spacing_mut().interact_size.y = style.line_height;
    // The edge fade shows up over the one line while a Korean syllable is
    // composing and goes again after: the text blinks as you type.
    ui.spacing_mut().scroll.fade.strength = 0.0;
    ScrollArea::vertical()
        .id_salt("rabbit.composer.scroll")
        .max_height(INPUT_MAX_H)
        // The composer is laid out in last frame's height: grow past it.
        .min_scrolled_height(INPUT_MAX_H)
        .show(ui, |ui| {
            let input = ui.add(
                TextEdit::multiline(&mut state.draft)
                    .id(input_id())
                    .frame(egui::Frame::NONE)
                    .font(font.clone())
                    .desired_rows(1)
                    .desired_width(f32::INFINITY),
            );
            ui.ctx()
                .accesskit_node_builder(input.id, |node| node.set_label(hint));
            // Painted here: egui's own hint ignores the 20 high line and colour.
            if state.draft.is_empty() {
                let at = input.rect.left_top() + vec2(0.0, style.line_height / 2.0);
                ui.painter()
                    .text(at, Align2::LEFT_CENTER, hint, font, faint);
            }
            if std::mem::take(&mut state.refocus) && !input.has_focus() {
                input.request_focus();
            }
        });
}

fn chip(
    ui: &mut Ui,
    view: &View,
    session: &SessionSummary,
    skill_id: &str,
    state: &mut ComposerState,
) {
    let p = theme::palette(ui.ctx());
    let name = view
        .store
        .skills
        .get(&session.id)
        .and_then(|skills| skills.iter().find(|s| s.id == skill_id))
        .map_or(skill_id, |s| s.name.as_str());
    let galley = ui.painter().layout_no_wrap(
        format!("/{name}"),
        theme::font(theme::text::LABEL),
        p.text_muted,
    );
    // pad 8 · wand 12 · 4 · name · 4 · x 12 · pad 8
    let width = 2.0 * space::SM + 2.0 * icon::MD + 2.0 * space::XS + galley.size().x;
    let (rect, _) = ui.allocate_exact_size(vec2(width, CHIP_H), Sense::hover());
    let radius = CornerRadius::same(theme::radius::CHIP as u8);
    ui.painter().rect_filled(rect, radius, p.raised);
    let y = rect.center().y;
    let mut x = rect.left() + space::SM;
    paint_icon(
        ui,
        pos2(x + icon::MD / 2.0, y),
        icons::WAND_SPARKLES,
        icon::MD,
        p.icon_muted,
    );
    x += icon::MD + space::XS;
    ui.painter()
        .galley(pos2(x, y - galley.size().y / 2.0), galley, p.text_muted);

    let target = Rect::from_min_max(pos2(rect.right() - CHIP_H, rect.top()), rect.max);
    let close = ui.interact(target, ui.scope_id().with("remove-skill"), Sense::click());
    close.widget_info(|| WidgetInfo::labeled(Role::Button, true, "스킬 빼기"));
    let color = if close.hovered() {
        p.icon
    } else {
        p.icon_muted
    };
    let center = pos2(rect.right() - space::SM - icon::MD / 2.0, y);
    paint_icon(ui, center, icons::X, icon::MD, color);
    if pointer(close, true).clicked() {
        state.skill = None;
        state.refocus = true;
    }
}

fn toolbar(
    ui: &mut Ui,
    view: &View,
    session: &SessionSummary,
    state: &mut ComposerState,
    anchor: &mut Anchor,
    out: &mut Actions,
) {
    let p = theme::palette(ui.ctx());
    let phone = view.layout == ScreenLayout::Phone;
    let height = if phone {
        layout::TOUCH_ICON
    } else {
        layout::ICON_BUTTON
    };
    // A mockup waiting for a verdict is not a running turn.
    let running = match session.status {
        SessionStatus::Running => true,
        SessionStatus::AwaitingUser => session.design.phase != DesignPhase::AwaitingApproval,
        _ => false,
    };
    let gap = if phone { 0.0 } else { space::XS };
    let label = ModelLabel::new(ui, view, session);
    // Skill, send and (while running) stop share the row with the model.
    let buttons = if running { 3.0 } else { 2.0 };
    let room = ui.available_width() - buttons * (height + gap) - gap;
    let note = model::next_turn_note(view, session).filter(|_| running);
    // Too narrow for the note beside the button (phone): a line of its own.
    let inline = note
        .as_ref()
        .is_some_and(|note| label.width() + gap + note_width(ui, note) <= room);
    if let Some(note) = note.as_ref().filter(|_| !inline) {
        ui.allocate_ui_with_layout(
            vec2(ui.available_width(), theme::text::META.line_height),
            Layout::right_to_left(Align::Center),
            |ui| {
                ui.add_space(space::SM);
                next_turn(ui, note);
            },
        );
    }

    ui.allocate_ui_with_layout(
        vec2(ui.available_width(), height),
        Layout::left_to_right(Align::Center),
        |ui| {
            ui.spacing_mut().item_spacing.x = gap;
            let skills_open = view.nav.picker == Some(Picker::Skill);
            if tool_button(ui, icons::SQUARE_SLASH, "스킬", height, true, p.icon_muted).clicked()
            {
                state.refocus = true;
                if skills_open {
                    out.push(Action::ClosePicker);
                } else {
                    state.manual = true;
                    state.dismissed = false;
                    out.push(Action::OpenPicker(Picker::Skill));
                }
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let can_send = sendable(view, session, state);
                let send = tool_button(ui, icons::SEND, "보내기", height, can_send, p.icon);
                anchor.send_button = send.rect;
                if send.clicked() {
                    state.refocus = !phone;
                    submit(view, session, state, out);
                }
                let picker_open = view.nav.picker == Some(Picker::Model);
                let button = model_button(ui, view, label, height, room, picker_open);
                anchor.model_button = button.rect;
                if button.clicked() {
                    // Keys reach the menu only while the input has focus.
                    state.refocus = true;
                    out.push(match view.nav.picker {
                        Some(Picker::Model) => Action::ClosePicker,
                        _ => Action::OpenPicker(Picker::Model),
                    });
                }
                if let Some(note) = note.as_ref().filter(|_| inline) {
                    next_turn(ui, note);
                }
                if running
                    && tool_button(
                        ui,
                        icons::CIRCLE_STOP,
                        "중단",
                        height,
                        view.can_act(),
                        p.icon_muted,
                    )
                    .clicked()
                {
                    state.refocus = !phone;
                    out.request(Request::Interrupt {
                        session_id: session.id.clone(),
                    });
                }
            });
        },
    );
}

/// Ghost icon button: 24 with a 16 glyph, or a 44 touch target with 18.
fn tool_button(
    ui: &mut Ui,
    glyph_char: char,
    label: &str,
    side: f32,
    enabled: bool,
    color: Color32,
) -> Response {
    let p = theme::palette(ui.ctx());
    let touch = side >= layout::TOUCH_ICON;
    let (rect, response) = ui.allocate_exact_size(egui::Vec2::splat(side), clickable(enabled));
    response.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, label));
    let hovered = enabled && response.hovered();
    if hovered {
        let radius = if touch {
            theme::radius::CARD
        } else {
            theme::radius::CONTROL
        };
        ui.painter().rect_filled(
            rect,
            CornerRadius::same(radius as u8),
            ultima_egui::hover_fill(ui),
        );
    }
    let color = match (enabled, hovered) {
        (false, _) => ultima_egui::fade(p.icon_muted, 0.4),
        (true, true) => p.icon,
        (true, false) => color,
    };
    let size = if touch { 18.0 } else { icon::COMPONENT };
    paint_icon(ui, rect.center(), glyph_char, size, color);
    pointer(response, enabled).on_hover_text(label)
}

/// What the model button says: provider mark, model, effort.
struct ModelLabel {
    provider: Provider,
    name: String,
    effort: Option<&'static str>,
    name_w: f32,
    effort_w: f32,
}

impl ModelLabel {
    fn new(ui: &Ui, view: &View, session: &SessionSummary) -> Self {
        let info = model::info(view, session.harness, &session.model);
        let name = info.map_or(session.model.as_str(), |m| m.display_name.as_str());
        let effort = model::effort_word(view, session);
        let width = |s: &str, style| {
            let galley =
                ui.painter()
                    .layout_no_wrap(s.to_owned(), theme::font(style), Color32::PLACEHOLDER);
            galley.size().x
        };
        Self {
            provider: model::provider(session.harness, info),
            name_w: width(name, theme::text::LABEL),
            effort_w: effort.map_or(0.0, |e| width(e, theme::text::META)),
            name: name.to_owned(),
            effort,
        }
    }

    /// Everything but the name: pad 8 · mark 14 · 4 · … · 4 · effort · pad 8.
    fn frame_width(&self) -> f32 {
        let effort = self.effort.map_or(0.0, |_| space::XS + self.effort_w);
        2.0 * space::SM + layout::PROVIDER_MARK + space::XS + effort
    }

    fn width(&self) -> f32 {
        self.frame_width() + self.name_w
    }
}

/// One borderless button. A long name is cut to keep it within `max_width`.
fn model_button(
    ui: &mut Ui,
    view: &View,
    label: ModelLabel,
    height: f32,
    max_width: f32,
    open: bool,
) -> Response {
    let p = theme::palette(ui.ctx());
    let enabled = view.can_act();
    let dim = |color| {
        if enabled {
            color
        } else {
            ultima_egui::fade(color, 0.4)
        }
    };
    let mut job = LayoutJob::simple_singleline(
        label.name.clone(),
        theme::font(theme::text::LABEL),
        dim(p.text),
    );
    job.wrap.max_width = (max_width - label.frame_width()).max(0.0);
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    let name = ui.painter().layout_job(job);
    let width = label.frame_width() + name.size().x;
    let (rect, response) = ui.allocate_exact_size(vec2(width, height), clickable(enabled));
    let spoken = match label.effort {
        Some(effort) => format!("모델 {} {effort}", label.name),
        None => format!("모델 {}", label.name),
    };
    response.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, &spoken));
    let radius = CornerRadius::same(theme::radius::CONTROL as u8);
    if open {
        ui.painter().rect_filled(rect, radius, p.selected);
    } else if enabled && response.hovered() {
        ui.painter()
            .rect_filled(rect, radius, ultima_egui::hover_fill(ui));
    }
    let y = rect.center().y;
    let mut x = rect.left() + space::SM;
    let side = layout::PROVIDER_MARK;
    let mark = Rect::from_center_size(pos2(x + side / 2.0, y), egui::Vec2::splat(side));
    logo::provider(ui, mark, label.provider, dim(p.icon));
    x += side + space::XS;
    let name_w = name.size().x;
    ui.painter()
        .galley(pos2(x, y - name.size().y / 2.0), name, p.text);
    if let Some(effort) = label.effort {
        let color = if open { p.text_muted } else { p.text_faint };
        ui.painter().text(
            pos2(x + name_w + space::XS, y),
            Align2::LEFT_CENTER,
            effort,
            theme::font(theme::text::META),
            dim(color),
        );
    }
    pointer(response, enabled)
}

/// Clock 14 · 4 · note, 4 ahead of it.
fn note_width(ui: &Ui, note: &str) -> f32 {
    let galley = ui.painter().layout_no_wrap(
        note.to_owned(),
        theme::font(theme::text::META),
        Color32::PLACEHOLDER,
    );
    space::XS + icon::LG + space::XS + galley.size().x
}

/// "다음 턴부터 · 지금 High", in a right-to-left row.
fn next_turn(ui: &mut Ui, note: &str) {
    let p = theme::palette(ui.ctx());
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.x = space::XS;
        text(ui, note, theme::text::META, p.text_muted);
        glyph(ui, icons::CLOCK, icon::LG, p.icon_muted);
    });
}

fn paint_icon(ui: &Ui, center: egui::Pos2, glyph_char: char, size: f32, color: Color32) {
    ui.painter().text(
        center,
        Align2::CENTER_CENTER,
        glyph_char,
        theme::icon_font(size),
        color,
    );
}

fn clickable(enabled: bool) -> Sense {
    if enabled {
        Sense::click()
    } else {
        Sense::hover()
    }
}

fn pointer(response: Response, enabled: bool) -> Response {
    if enabled {
        response.on_hover_cursor(CursorIcon::PointingHand)
    } else {
        response
    }
}
