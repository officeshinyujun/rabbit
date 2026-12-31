//! 시안 tab: A/B switch (one pick with the review card), caption and
//! enlarge, the preview image, its file name and size, the agent's notes and
//! the change request this round of mockups answers.

use egui::{
    Context, CornerRadius, CursorIcon, Frame, Id, Modal, Rect, Role, ScrollArea, Sense, Ui,
    UiBuilder, WidgetInfo, pos2, vec2,
};
use rabbit_protocol::{Mockup, SessionId, SessionSummary};
use ultima_egui::icons;
use ultima_egui::tokens::shadow;

use super::{RightPanelState, focus_ring, galley, line_at, notice};
use crate::action::{Action, Actions};
use crate::chrome;
use crate::images::{self, Preview};
use crate::theme::{self, layout, space};
use crate::ui_state::{Nav, View};
use crate::views::icon_button;
use ultima_egui::tokens::TypeStyle;

/// File name line under the preview.
const NAME_LINE: f32 = 19.0;

#[derive(Debug, Default)]
pub(super) struct MockupCache {
    /// The round on screen: a new one starts at A again.
    round: Option<(SessionId, String)>,
    enlarged: bool,
}

/// The mockups up for review, lettered as on the review card: those after the
/// last one the owner asked to change (all of them if none came since).
pub(super) fn round(mockups: &[Mockup]) -> &[Mockup] {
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

fn letter(i: usize) -> String {
    char::from(b'A' + (i % 26) as u8).to_string()
}

pub(super) fn show(
    ui: &mut Ui,
    view: &View,
    session: &SessionSummary,
    state: &mut RightPanelState,
    out: &mut Actions,
) {
    let mockups = &session.design.mockups;
    let current = round(mockups);
    let Some(first) = current.first() else {
        notice(ui, "아직 시안이 없어요");
        return;
    };
    let key = (session.id.clone(), first.preview_url.clone());
    if state.mockup_view.round.as_ref() != Some(&key) {
        state.mockup_view.round = Some(key);
        state.mockup_view.enlarged = false;
    }
    // The same pick as the review card's.
    let chosen = view.nav.mockup_choice(session, current.len());
    let mockup = &current[chosen];

    ui.add_space(space::SM);
    switch(ui, session, current.len(), chosen, mockup, state, out);
    ui.add_space(space::SM);

    let url = mockup.preview_url.as_str();
    let (row, response) = ui.allocate_exact_size(
        vec2(ui.available_width(), layout::AUX_THUMB_H),
        Sense::click(),
    );
    let rect = row.shrink2(vec2(space::MD, 0.0));
    let name = format!("시안 {} 크게 보기", letter(chosen));
    response.widget_info(|| WidgetInfo::labeled(Role::Button, true, name.as_str()));
    let preview = images::paint(ui, rect, theme::radius::CONTROL, url);
    focus_ring(ui, &response, rect);
    if response.on_hover_cursor(CursorIcon::PointingHand).clicked() {
        if matches!(preview, Preview::Failed(_)) {
            images::retry(ui.ctx(), url);
        } else {
            state.mockup_view.enlarged = true;
        }
    }

    ui.add_space(space::SM);
    file_name(ui, mockup);

    if !mockup.notes.is_empty() {
        notes(ui, &mockup.notes);
    }

    // What the owner asked to change in the version before this round.
    let asked = mockups[..mockups.len() - current.len()]
        .last()
        .and_then(|m| m.feedback.as_deref());
    if let Some(feedback) = asked {
        change_request(ui, &session.id, feedback);
    }

    if state.mockup_view.enlarged && enlarged(ui.ctx(), url) {
        state.mockup_view.enlarged = false;
    }
}

/// `A  B  caption  ⤢`, 28 high.
fn switch(
    ui: &mut Ui,
    session: &SessionSummary,
    count: usize,
    chosen: usize,
    mockup: &Mockup,
    state: &mut RightPanelState,
    out: &mut Actions,
) {
    let p = theme::palette(ui.ctx());
    ScrollArea::horizontal()
        .id_salt(("mockup-switch", &session.id))
        .auto_shrink([false, true])
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.set_height(layout::SEGMENT_H);
                ui.spacing_mut().item_spacing.x = space::XS;
                ui.add_space(space::MD);
                for i in 0..count {
                    let selected = chosen == i;
                    let font = theme::font(theme::text::BODY_STRONG);
                    let label = galley(ui, &letter(i), font, p.text);
                    let width = label.size().x + 2.0 * space::LG;
                    let (rect, response) =
                        ui.allocate_exact_size(vec2(width, layout::SEGMENT_H), Sense::click());
                    let name = format!("시안 {}", letter(i));
                    response.widget_info(|| {
                        WidgetInfo::selected(Role::Button, true, selected, name.as_str())
                    });
                    let radius = CornerRadius::same(theme::radius::CONTROL as u8);
                    if selected {
                        ultima_egui::paint_shadow(ui.painter(), rect, radius, shadow::S100);
                        ui.painter().rect_filled(rect, radius, p.raised);
                    } else if response.hovered() {
                        ui.painter().rect_filled(rect, radius, p.hover);
                    }
                    let color = if selected || response.hovered() {
                        p.text
                    } else {
                        p.text_muted
                    };
                    ui.painter().galley_with_override_text_color(
                        rect.center() - label.size() / 2.0,
                        label,
                        color,
                    );
                    focus_ring(ui, &response, rect);
                    if response.clicked()
                        && let Some(pick) = Nav::pick_for(session, i)
                    {
                        out.push(Action::PickMockup(pick));
                    }
                }
                if let Some(caption) = &mockup.caption {
                    let font = theme::font(theme::text::META);
                    let label = galley(ui, caption, font, p.text_muted);
                    let size = vec2(label.size().x + 2.0 * space::XS, layout::SEGMENT_H);
                    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
                    response.widget_info(|| WidgetInfo::labeled(Role::Label, true, caption));
                    ui.painter().galley(
                        pos2(
                            rect.left() + space::XS,
                            rect.center().y - label.size().y / 2.0,
                        ),
                        label,
                        p.text_muted,
                    );
                }
                let size = vec2(layout::ICON_BUTTON, layout::ICON_BUTTON);
                let (slot, _) = ui.allocate_exact_size(size, Sense::hover());
                let mut spot = ui.new_child(UiBuilder::new().max_rect(slot));
                if icon_button(&mut spot, icons::MAXIMIZE_2, "크게 보기", false, true).clicked()
                {
                    state.mockup_view.enlarged = true;
                }
            });
        });
}

/// `onboarding-a.png · 1440x900` under the preview.
fn file_name(ui: &mut Ui, mockup: &Mockup) {
    let p = theme::palette(ui.ctx());
    let url = mockup.preview_url.as_str();
    let name = if mockup.file_name.is_empty() {
        url.rsplit('/').next().unwrap_or(url)
    } else {
        mockup.file_name.as_str()
    };
    let line = match mockup.size {
        Some(size) => format!("{name} · {}x{}", size.width, size.height),
        None => name.to_owned(),
    };
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), NAME_LINE), Sense::hover());
    response.widget_info(|| WidgetInfo::labeled(Role::Label, true, line.as_str()));
    line_at(
        ui,
        rect.left() + space::MD,
        rect.center().y,
        &line,
        theme::mono(theme::text::MONO_SM),
        p.text_faint,
    );
}

/// 에이전트 메모 (spec §9): pad [8,12,12,12], gap 4; title 11 Medium, lines 13.
fn notes(ui: &mut Ui, notes: &[String]) {
    let p = theme::palette(ui.ctx());
    ui.add_space(space::LG);
    paragraph(ui, "에이전트 메모", theme::text::LABEL, p.text_muted);
    for note in notes {
        ui.add_space(space::XS);
        paragraph(ui, note, theme::text::BODY, p.text);
    }
}

/// Wrapped text in the panel's text column, on the role's line height.
fn paragraph(ui: &mut Ui, s: &str, style: TypeStyle, color: egui::Color32) {
    let mut format = egui::TextFormat::simple(theme::font(style), color);
    format.line_height = Some(style.line_height);
    format.valign = egui::Align::Center;
    let mut job = egui::text::LayoutJob::single_section(s.to_owned(), format);
    job.wrap.max_width = ui.available_width() - 2.0 * space::MD;
    let galley = ui.painter().layout_job(job);
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), galley.size().y), Sense::hover());
    response.widget_info(|| WidgetInfo::labeled(Role::Label, true, s));
    ui.painter()
        .galley(pos2(rect.left() + space::MD, rect.top()), galley, color);
}

fn change_request(ui: &mut Ui, session: &SessionId, feedback: &str) {
    let p = theme::palette(ui.ctx());
    ui.add_space(space::LG);
    paragraph(ui, "수정 요청", theme::text::LABEL, p.text_muted);
    ui.add_space(space::XS);
    ScrollArea::vertical()
        .id_salt(("mockup-feedback", session))
        .auto_shrink([false, true])
        .show(ui, |ui| paragraph(ui, feedback, theme::text::BODY, p.text));
}

/// The whole image over the window. True once it should close (click or Esc).
fn enlarged(ctx: &Context, url: &str) -> bool {
    let room = ctx.content_rect().size() - vec2(2.0 * space::XL, 2.0 * space::XL);
    let aspect = match images::preview(ctx, url) {
        Preview::Ready(texture) => {
            let [w, h] = texture.size().map(|v| v.max(1) as f32);
            w / h
        }
        Preview::Loading | Preview::Failed(_) => 16.0 / 10.0,
    };
    let width = room.x.min(room.y * aspect);
    let size = vec2(width, width / aspect);
    let mut clicked = false;
    let modal = Modal::new(Id::unique("rabbit.mockup.enlarged"))
        .frame(Frame::new())
        .show(ctx, |ui| {
            let (rect, response) = ui.allocate_exact_size(size, Sense::click());
            response.widget_info(|| WidgetInfo::labeled(Role::Button, true, "닫고 돌아가기"));
            // Portrait images fit inside the box; `paint` handles both.
            images::paint(ui, Rect::from_min_size(rect.min, size), 0.0, url);
            clicked = response.clicked();
        });
    let on_title_row = chrome::gestures(ctx, &modal.backdrop_response);
    clicked || (!on_title_row && modal.should_close())
}
