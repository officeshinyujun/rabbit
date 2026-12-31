//! Composer (spec §6, phone §10): the input box with its toolbar, where the
//! mode is a coloured word. The only roomy area. Owner: composer author.
//!
//! Keys: Enter / Tab never reach the text input; they arrive as
//! `view.keys` ([`crate::keys`]) and must be applied *after* the input is
//! drawn. Keep [`input_id`] on the text input: the app uses it to know the
//! composer has focus. Never `request_focus` while it already has focus
//! (egui 0.37 breaks the Korean composition).
//!
//! Images arrive from the image button, ⌘V and drag and drop ([`crate::attach`])
//! and belong to a session like the draft does. Sending uploads them first and
//! then names them in the message.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use egui::{
    Align, Align2, Color32, CornerRadius, CursorIcon, Id, Key, Layout, Margin, Modifiers, Rect, Response,
    Role,
    ScrollArea, Sense, TextEdit, TextureOptions, Ui, WidgetInfo, pos2, text::LayoutJob, vec2,
};
use rabbit_protocol::{
    DesignDecision, DesignPhase, MAX_IMAGES, Mode, ModeBadge, ModeFailure, Request, SessionId,
    SessionStatus, SessionSummary, TerminalBytes,
};
use ultima_egui::icons;
use ultima_egui::tokens::shadow;

use super::logo::{self, Provider};
use super::{add_project, attachments, glyph, model, pickers, right_panel, sidebar, surface, text};
use crate::action::{Action, Actions, Anchor};
use crate::attach::{self, Arrival, Inbox, Source};
use crate::keys::KeyIntent;
use crate::theme::{self, icon, layout, space};
use crate::ui_state::{Layout as ScreenLayout, Picker, SettingsTab, View};

/// The composer text input's id (focus checks in `raw_input_hook`).
pub fn input_id() -> Id {
    Id::unique("rabbit.composer.input")
}

/// The input grows with its text up to this height, then scrolls.
const INPUT_MAX_H: f32 = 200.0;
/// Skill chip height: 16 line + 4 above and below.
const CHIP_H: f32 = 24.0;
/// An image of the next message, in the order it was attached.
#[derive(Debug)]
pub struct Slot {
    /// Names the slot while its image is converted.
    pub key: u64,
    /// `None` until converted.
    pub image: Option<Attachment>,
}

/// A converted image, waiting to be sent.
pub struct Attachment {
    /// The `image_id` it is uploaded under.
    pub id: String,
    pub format: rabbit_protocol::ImageFormat,
    pub data: Vec<u8>,
    pub thumb: egui::TextureHandle,
}

impl std::fmt::Debug for Attachment {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Attachment({}, {} bytes)", self.id, self.data.len())
    }
}

/// What a session has not sent yet, while another one is open.
#[derive(Debug, Default)]
struct Unsent {
    draft: String,
    skill: Option<String>,
    images: Vec<Slot>,
}

#[derive(Debug, Default)]
pub struct ComposerState {
    pub draft: String,
    /// `Skill::id` attached to the next message.
    pub skill: Option<String>,
    /// Images of the next message.
    pub images: Vec<Slot>,
    /// Focus the input on the next frame (only if it has no focus).
    pub refocus: bool,
    /// Session `draft`, `skill` and `images` belong to.
    owner: Option<SessionId>,
    /// Unsent input of the other sessions.
    parked: HashMap<SessionId, Unsent>,
    /// Converted images and the file dialog's choices.
    inbox: Inbox,
    next_key: u64,
    /// The file dialog is open.
    picking: Arc<AtomicBool>,
    /// The picker seen open last frame.
    open: Option<Picker>,
    /// Skill picker closed by the user while `/query` is still typed.
    dismissed: bool,
    /// Messages sent, oldest first: ↑ on an empty input brings them back.
    history: Vec<String>,
    /// The `history` entry shown in the input, and what was typed before.
    recalled: Option<(usize, String)>,
}

impl ComposerState {
    fn remember(&mut self, text: &str) {
        self.recalled = None;
        if !text.is_empty() && self.history.last().map(String::as_str) != Some(text) {
            self.history.push(text.to_owned());
        }
    }

    /// ↑ / ↓ in the input: step through `history`. Only while the input is
    /// empty or shows a recalled message, so the arrows still move the cursor
    /// in text being written.
    fn step_history(&mut self, up: bool) -> bool {
        if self
            .recalled
            .as_ref()
            .is_some_and(|(i, _)| self.history[*i] != self.draft)
        {
            // Edited since: the text is the user's again.
            self.recalled = None;
        }
        match (&mut self.recalled, up) {
            (None, true) if self.draft.is_empty() && !self.history.is_empty() => {
                let last = self.history.len() - 1;
                self.recalled = Some((last, String::new()));
                self.draft.clone_from(&self.history[last]);
            }
            (Some((i, _)), true) if *i > 0 => {
                *i -= 1;
                self.draft.clone_from(&self.history[*i]);
            }
            (Some((i, _)), false) if *i + 1 < self.history.len() => {
                *i += 1;
                self.draft.clone_from(&self.history[*i]);
            }
            (Some(_), false) => {
                let (_, before) = self.recalled.take().unwrap_or_default();
                self.draft = before;
            }
            (Some(_), true) => {}
            _ => return false,
        }
        true
    }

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
    }

    /// Each session keeps its own unsent input.
    fn adopt(&mut self, session: &SessionId) {
        if self.owner.as_ref() == Some(session) {
            return;
        }
        if let Some(previous) = self.owner.replace(session.clone()) {
            let unsent = Unsent {
                draft: std::mem::take(&mut self.draft),
                skill: self.skill.take(),
                images: std::mem::take(&mut self.images),
            };
            self.parked.insert(previous, unsent);
            let next = self.parked.remove(session).unwrap_or_default();
            (self.draft, self.skill, self.images) = (next.draft, next.skill, next.images);
            (self.open, self.dismissed) = (None, false);
        }
    }

    /// An image of this session is still being converted.
    pub fn converting(&self) -> bool {
        self.images.iter().any(|s| s.image.is_none())
    }

    /// Take images in for `session`, up to what one message carries.
    pub fn attach(
        &mut self,
        ctx: &egui::Context,
        session: &SessionId,
        mut sources: Vec<Source>,
        out: &mut Actions,
    ) {
        if sources.is_empty() {
            return;
        }
        let slots = if self.owner.as_ref() == Some(session) {
            &mut self.images
        } else {
            &mut self.parked.entry(session.clone()).or_default().images
        };
        let room = MAX_IMAGES.saturating_sub(slots.len());
        if sources.len() > room {
            sources.truncate(room);
            out.push(Action::Toast(format!(
                "이미지는 한 번에 {MAX_IMAGES}장까지 첨부할 수 있어요"
            )));
        }
        let jobs: Vec<_> = sources
            .into_iter()
            .map(|source| {
                self.next_key += 1;
                slots.push(Slot {
                    key: self.next_key,
                    image: None,
                });
                (self.next_key, source)
            })
            .collect();
        attach::convert(ctx, &self.inbox, jobs);
    }

    /// What arrived since the last frame.
    fn receive(&mut self, ctx: &egui::Context, out: &mut Actions) {
        for arrival in self.inbox.take() {
            match arrival {
                Arrival::Picked { session, sources } => self.attach(ctx, &session, sources, out),
                Arrival::Done { key, result } => self.converted(ctx, key, result, out),
            }
        }
    }

    fn converted(
        &mut self,
        ctx: &egui::Context,
        key: u64,
        result: Result<attach::Prepared, String>,
        out: &mut Actions,
    ) {
        let parked = self.parked.values_mut().map(|u| &mut u.images);
        // Not found: removed while it was converted.
        let Some((slots, at)) = std::iter::once(&mut self.images)
            .chain(parked)
            .find_map(|slots| {
                let at = slots.iter().position(|s| s.key == key)?;
                Some((slots, at))
            })
        else {
            return;
        };
        match result {
            Ok(prepared) => {
                let id = attach::new_image_id();
                let thumb = ctx.load_texture(&id, prepared.thumb, TextureOptions::LINEAR);
                slots[at].image = Some(Attachment {
                    id,
                    format: prepared.format,
                    data: prepared.data,
                    thumb,
                });
            }
            Err(why) => {
                slots.remove(at);
                out.push(Action::Toast(why));
            }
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
    state.receive(ui.ctx(), out);
    let offered = offered(ui);
    state.attach(ui.ctx(), &session.id, offered, out);
    state.watch_picker(view.nav.picker);
    let mut anchor = Anchor::default();
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing = vec2(space::XS, space::SM);
        // Text scrolling above is cut here, clear of the input.
        ui.add_space(space::MD);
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

/// Images pasted or dropped this frame. A paste into another text field or the
/// shell is not ours.
fn offered(ui: &Ui) -> Vec<Source> {
    let elsewhere = ui.memory(|m| {
        [
            right_panel::terminal_id(),
            sidebar::rename_id(),
            add_project::path_id(),
        ]
        .into_iter()
        .any(|id| m.has_focus(id))
    });
    let mut sources = attach::take_pasted();
    ui.input(|i| {
        sources.extend(i.events.iter().filter_map(|e| match e {
            egui::Event::PasteImage(pixels) => Some(Source::Pixels(pixels.clone())),
            _ => None,
        }));
        if elsewhere {
            sources.clear();
        }
        sources.extend(i.raw.dropped_files.iter().cloned().map(Source::Dropped));
    });
    sources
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
        Some(Picker::Skill) if !wanted && state.open.is_some() => {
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
        && (!state.draft.trim().is_empty() || !state.images.is_empty())
        && !state.converting()
        && !matches!(session.status, SessionStatus::Error { .. })
        && !matches!(session.mode.badge, ModeBadge::Failed { .. })
}

fn submit(view: &View, session: &SessionSummary, state: &mut ComposerState, out: &mut Actions) {
    if !sendable(view, session, state) {
        return;
    }
    let text = state.draft.trim_end().to_owned();
    state.remember(&text);
    let session_id = session.id.clone();
    // The uploads go first, on the same socket: the message can name them
    // without waiting.
    let mut images = Vec::new();
    for slot in std::mem::take(&mut state.images) {
        let Some(image) = slot.image else {
            continue;
        };
        out.request(Request::UploadImage {
            session_id: session_id.clone(),
            image_id: image.id.clone(),
            format: image.format,
            data: TerminalBytes(image.data),
        });
        images.push(image.id);
    }
    // While mockups wait for a verdict, plain text asks for changes.
    if session.design.phase == DesignPhase::AwaitingApproval && state.skill.is_none() {
        out.request(Request::DecideDesign {
            session_id,
            decision: DesignDecision::RequestChanges { feedback: text },
            images,
        });
    } else {
        out.request(Request::SendMessage {
            session_id,
            text,
            skill: state.skill.take(),
            images,
        });
    }
    state.draft.clear();
    if view.nav.picker.is_some() {
        out.push(Action::ClosePicker);
    }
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
                    if let Some(key) = attachments::tray(ui, phone, &state.images) {
                        state.images.retain(|s| s.key != key);
                        state.refocus = !phone;
                    }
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
            if recall_key(ui, view, state) {
                // Cursor after the recalled text.
                let id = input_id();
                if let Some(mut edit) = TextEdit::load_state(ui.ctx(), id) {
                    let end = egui::text::CCursor::new(state.draft.chars().count());
                    edit.cursor
                        .set_char_range(Some(egui::text::CCursorRange::one(end)));
                    edit.store(ui.ctx(), id);
                }
            }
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

/// ↑ / ↓ with the input focused and no menu open: history. True when the
/// draft changed.
fn recall_key(ui: &mut Ui, view: &View, state: &mut ComposerState) -> bool {
    if view.nav.picker.is_some() || !ui.memory(|m| m.has_focus(input_id())) {
        return false;
    }
    for (key, up) in [(Key::ArrowUp, true), (Key::ArrowDown, false)] {
        let pressed = ui.input_mut(|i| i.key_pressed(key) && i.modifiers.is_none());
        if pressed && state.step_history(up) {
            ui.input_mut(|i| i.consume_key(Modifiers::NONE, key));
            return true;
        }
    }
    false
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
    // Image and send (stop takes the send button's place while running) share
    // the row with the model and the mode word.
    let buttons = 2.0;
    let mode = ModeWord::new(ui, session);
    let room = ui.available_width() - buttons * (height + gap) - gap - mode.width(ui) - gap;
    let note = model::next_turn_note(view, session).filter(|_| running);
    // Everything allowed: the shield (and its words, when there is room).
    let allowed = view.store.allow_all;
    let allow_words = allowed && room - label.width() - gap >= allow_width(ui, true);
    let room = if allowed {
        room - allow_width(ui, allow_words) - gap
    } else {
        room
    };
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
            // Lit while the message carries images.
            let (color, lit) = if state.images.is_empty() {
                (p.icon_muted, Color32::TRANSPARENT)
            } else {
                (p.icon, p.selected)
            };
            let fill = ui.painter().add(egui::Shape::Noop);
            let image = tool_button(ui, icons::PAPERCLIP, "이미지 첨부", height, true, color);
            let radius = button_radius(height);
            ui.painter()
                .set(fill, egui::Shape::rect_filled(image.rect, radius, lit));
            if image.clicked() {
                state.refocus = !phone;
                // Here and now: a browser opens it only during the tap.
                attach::pick(ui.ctx(), &state.inbox, session.id.clone(), &state.picking);
                if cfg!(all(not(target_arch = "wasm32"), not(target_os = "macos"))) {
                    out.push(Action::Toast(
                        "이 플랫폼에서는 끌어다 놓아 첨부해 주세요".into(),
                    ));
                }
            }
            mode.show(ui, view, session, state, height, out);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if running {
                    let stop = stop_button(ui, height, view.can_act());
                    anchor.send_button = stop.rect;
                    if stop.clicked() {
                        state.refocus = !phone;
                        out.request(Request::Interrupt {
                            session_id: session.id.clone(),
                        });
                    }
                } else {
                    let can_send = sendable(view, session, state);
                    let send = tool_button(ui, icons::SEND, "보내기", height, can_send, p.icon);
                    anchor.send_button = send.rect;
                    if send.clicked() {
                        state.refocus = !phone;
                        submit(view, session, state, out);
                    }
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
                if allowed && allow_all_mark(ui, allow_words, view.can_act()).clicked() {
                    out.push(Action::ShowSettings(Some(SettingsTab::Permissions)));
                }
                if let Some(note) = note.as_ref().filter(|_| inline) {
                    next_turn(ui, note);
                }
            });
        },
    );
}

/// The mode as a coloured word: Tab or a click switches it. Beside it, only
/// while the mode is not in force yet, why.
struct ModeWord {
    word: Arc<egui::Galley>,
    note: Option<Arc<egui::Galley>>,
}

impl ModeWord {
    fn new(ui: &Ui, session: &SessionSummary) -> Self {
        let p = theme::palette(ui.ctx());
        let (word, color) = match session.mode.selected {
            Mode::Tweak => ("tweak", p.tweak),
            Mode::Deck => ("deck", p.deck),
        };
        let style = theme::text::BODY_STRONG;
        let note = match &session.mode.badge {
            ModeBadge::Applied | ModeBadge::AppliedAccumulated => None,
            ModeBadge::Pending => Some(("다음 턴부터", p.text_faint)),
            ModeBadge::Partial => Some(("부분 적용", p.text_faint)),
            ModeBadge::Failed { .. } => Some(("적용 실패", p.danger)),
        };
        let lay =
            |text: &str, font, color| ui.painter().layout_no_wrap(text.to_owned(), font, color);
        Self {
            word: lay(word, theme::font(style), color),
            note: note.map(|(text, color)| lay(text, theme::font(theme::text::META), color)),
        }
    }

    /// The word with its padding, and the note after it.
    fn width(&self, ui: &Ui) -> f32 {
        let note = self.note.as_ref();
        let note = note.map_or(0.0, |n| ui.spacing().item_spacing.x + n.size().x);
        self.word.size().x + 2.0 * space::SM + note
    }

    fn show(
        self,
        ui: &mut Ui,
        view: &View,
        session: &SessionSummary,
        state: &mut ComposerState,
        height: f32,
        out: &mut Actions,
    ) {
        let phone = view.layout == ScreenLayout::Phone;
        let enabled = view.can_act();
        let size = vec2(self.word.size().x + 2.0 * space::SM, height);
        let (rect, response) = ui.allocate_exact_size(size, clickable(enabled));
        let label = self.word.text().to_owned();
        response.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, &label));
        if enabled && response.hovered() {
            ui.painter()
                .rect_filled(rect, button_radius(height), ultima_egui::hover_fill(ui));
        }
        let at = rect.center() - self.word.size() / 2.0;
        ui.painter().galley(at, self.word, Color32::PLACEHOLDER);
        let hint = match &session.mode.badge {
            ModeBadge::Failed {
                reason: ModeFailure::SourceMissing { path },
            } => format!("스킬 파일이 없어요: {path}"),
            ModeBadge::Failed {
                reason: ModeFailure::HarnessRestartFailed { message },
            } => message.clone(),
            _ if phone => "눌러서 전환".to_owned(),
            _ => "Tab이나 클릭으로 전환".to_owned(),
        };
        if pointer(response, enabled).on_hover_text(&hint).clicked() {
            state.refocus = !phone;
            let mode = match session.mode.selected {
                Mode::Tweak => Mode::Deck,
                Mode::Deck => Mode::Tweak,
            };
            set_mode(session, mode, out);
        }
        if let Some(note) = self.note {
            let (rect, response) =
                ui.allocate_exact_size(vec2(note.size().x, height), Sense::hover());
            let text = note.text().to_owned();
            response.widget_info(|| WidgetInfo::labeled(Role::Label, true, &text));
            let at = pos2(rect.left(), rect.center().y - note.size().y / 2.0);
            ui.painter().galley(at, note, Color32::PLACEHOLDER);
            response.on_hover_text(hint);
        }
    }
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
        ui.painter()
            .rect_filled(rect, button_radius(side), ultima_egui::hover_fill(ui));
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

/// Stop: a filled red button with a white square, in the send button's place.
fn stop_button(ui: &mut Ui, side: f32, enabled: bool) -> Response {
    let p = theme::palette(ui.ctx());
    let (rect, response) = ui.allocate_exact_size(egui::Vec2::splat(side), clickable(enabled));
    response.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, "중단"));
    let fill = match (enabled, response.hovered()) {
        (false, _) => ultima_egui::fade(p.danger, 0.4),
        (true, true) => ultima_egui::fade(p.danger, 0.85),
        (true, false) => p.danger,
    };
    ui.painter().rect_filled(rect, button_radius(side), fill);
    let mark = egui::Rect::from_center_size(rect.center(), egui::Vec2::splat(side * 0.36));
    ui.painter()
        .rect_filled(mark, CornerRadius::same(2), Color32::WHITE);
    pointer(response, enabled).on_hover_text("중단")
}

fn button_radius(side: f32) -> CornerRadius {
    let radius = if side >= layout::TOUCH_ICON {
        theme::radius::CARD
    } else {
        theme::radius::CONTROL
    };
    CornerRadius::same(radius as u8)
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
const ALLOW_WORDS: &str = "모두 허용";

fn allow_width(ui: &Ui, words: bool) -> f32 {
    if !words {
        return icon::LG;
    }
    let galley = ui.painter().layout_no_wrap(
        ALLOW_WORDS.to_owned(),
        theme::font(theme::text::META),
        Color32::PLACEHOLDER,
    );
    icon::LG + space::XS + galley.size().x
}

/// "모든 명령 자동 허용" is on: a faint shield, and a click opens its switch.
fn allow_all_mark(ui: &mut Ui, words: bool, enabled: bool) -> Response {
    let p = theme::palette(ui.ctx());
    let height = theme::text::META.line_height;
    let width = allow_width(ui, words);
    let (rect, response) = ui.allocate_exact_size(vec2(width, height), clickable(enabled));
    response.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, "모든 명령 자동 허용 켜짐"));
    let center = pos2(rect.left() + icon::LG / 2.0, rect.center().y);
    paint_icon(ui, center, icons::SHIELD_ALERT, icon::LG, p.icon_muted);
    if words {
        let galley = ui.painter().layout_no_wrap(
            ALLOW_WORDS.to_owned(),
            theme::font(theme::text::META),
            p.text_faint,
        );
        let at = pos2(
            rect.left() + icon::LG + space::XS,
            rect.center().y - galley.size().y / 2.0,
        );
        ui.painter().galley(at, galley, Color32::PLACEHOLDER);
    }
    pointer(response, enabled).on_hover_text("모든 명령 자동 허용 켜짐 · 눌러서 설정 열기")
}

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
