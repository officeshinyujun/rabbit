//! Session header (spec §3, phone §10): title, "harness · model · 연결 상태",
//! design stage (시안 › 승인 › 구현), more menu and right-panel toggle.
//! Also owns the disconnected banner (IA §6). Owner: header author.

use std::sync::Arc;

use egui::{
    Align, Align2, Area, Color32, CornerRadius, Galley, Id, Label, Layout, Margin, Order, Popup,
    PopupCloseBehavior, Rect, RectAlign, Response, Role, Sense, Ui, UiBuilder, WidgetInfo, pos2,
    text::LayoutJob, text::TextWrapping, vec2,
};
use rabbit_protocol::{DesignPhase, HarnessKind, Request, SessionStatus, SessionSummary};
use ultima_egui::icons;
use ultima_egui::tokens::TypeStyle;

use super::{glyph, icon_button, surface, text};
use crate::action::{Action, Actions};
use crate::chrome;
use crate::state::Connection;
use crate::theme::{self, icon, layout, space};
use crate::ui_state::{Layout as ScreenLayout, View};

const MENU_W: f32 = 200.0;
/// Glyph in a 44 touch button (Ultima IconButton lg).
const TOUCH_GLYPH: f32 = 18.0;

#[derive(Debug, Default)]
pub struct HeaderState {
    /// The "…" menu is open.
    pub more_open: bool,
}

/// `ui` is the header strip: the 720 column × 40 on desktop, full width × 48
/// on the phone.
pub fn show(ui: &mut Ui, view: &View, state: &mut HeaderState, out: &mut Actions) {
    let p = theme::palette(ui.ctx());
    let strip = ui.max_rect();
    let session = view.session();
    match session {
        Some(session) if view.layout == ScreenLayout::Phone => {
            phone(ui, view, session, state, out);
        }
        Some(session) => desktop(ui, view, session, state, out),
        None => {
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                text(
                    ui,
                    connection_label(&view.store.connection),
                    theme::text::META,
                    p.text_faint,
                );
            });
        }
    }
    banner(ui.ctx(), strip, view, session);
}

fn desktop(
    ui: &mut Ui,
    view: &View,
    session: &SessionSummary,
    state: &mut HeaderState,
    out: &mut Actions,
) {
    let p = theme::palette(ui.ctx());
    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
        ui.spacing_mut().item_spacing = vec2(space::SM, 0.0);
        let sub = galley(
            ui,
            &subtitle(view, session),
            theme::text::META,
            p.text_faint,
            ui.available_width() * 0.5,
        );
        // A long title gives way to the subtitle, the stage and the buttons.
        let actions = 2.0 * layout::ICON_BUTTON + space::XS;
        let stage_w = match session.design.phase {
            DesignPhase::None => 0.0,
            _ => 180.0,
        };
        let title_w = ui.available_width() - sub.size().x - stage_w - actions - 2.0 * space::SM;
        let title = galley(ui, &session.title, theme::text::TITLE, p.text, title_w);
        ui.add(Label::new(title).selectable(false));
        ui.add(Label::new(sub).selectable(false));
        stage(ui, session);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = space::XS;
            let open = view.nav.right_open;
            if icon_button(ui, icons::PANEL_RIGHT, "보조 창", open, true).clicked() {
                out.push(Action::ToggleRightPanel);
            }
            let more = icon_button(ui, icons::ELLIPSIS, "더 보기", state.more_open, true);
            more_menu(&more, view, session, state, out);
        });
    });
}

/// Back · title over "project · harness" · more.
fn phone(
    ui: &mut Ui,
    view: &View,
    session: &SessionSummary,
    state: &mut HeaderState,
    out: &mut Actions,
) {
    if chrome::lights(ui.ctx()) > 0.0 {
        return narrow(ui, view, session, state, out);
    }
    let p = theme::palette(ui.ctx());
    let rect = ui.max_rect();
    let button = vec2(layout::TOUCH_ICON, layout::TOUCH_ICON);
    let back = Rect::from_min_size(pos2(rect.left(), rect.center().y - button.y / 2.0), button);
    let more = Rect::from_min_size(pos2(rect.right() - button.x, back.top()), button);
    let at = |ui: &mut Ui, rect: Rect| ui.new_child(UiBuilder::new().max_rect(rect));

    if touch_button(&mut at(ui, back), icons::CHEVRON_LEFT, "뒤로", false).clicked() {
        out.push(Action::Back);
    }
    let response = touch_button(
        &mut at(ui, more),
        icons::ELLIPSIS,
        "더 보기",
        state.more_open,
    );
    more_menu(&response, view, session, state, out);

    let x = back.right() + space::XS;
    let width = more.left() - space::XS - x;
    let project = view
        .store
        .project(&session.project_id)
        .map_or("", |p| &p.name);
    // Model and connection are in the composer / banner on a phone.
    let sub = format!("{project} · {}", harness_name(session.harness));
    let title = galley(ui, &session.title, theme::text::TITLE, p.text, width);
    let sub = galley(ui, &sub, theme::text::META, p.text_faint, width);
    // Centred as two line boxes of the type roles (20 over 16), not as glyphs.
    let (above, below) = (
        theme::text::TITLE.line_height,
        theme::text::META.line_height,
    );
    let top = rect.center().y - (above + below) / 2.0;
    let title_y = top + (above - title.size().y) / 2.0;
    let sub_y = top + above + (below - sub.size().y) / 2.0;
    ui.painter().galley(pos2(x, title_y), title, p.text);
    ui.painter().galley(pos2(x, sub_y), sub, p.text_faint);
    ui.allocate_rect(rect, Sense::hover());
}

/// A narrow window with traffic lights: one 40 row, lights · back · title and
/// "project · harness" · more.
fn narrow(
    ui: &mut Ui,
    view: &View,
    session: &SessionSummary,
    state: &mut HeaderState,
    out: &mut Actions,
) {
    let p = theme::palette(ui.ctx());
    let rect = ui.max_rect();
    let button = egui::Vec2::splat(layout::ICON_BUTTON);
    let top = rect.center().y - button.y / 2.0;
    let back = Rect::from_min_size(pos2(rect.left() + chrome::lights(ui.ctx()), top), button);
    let more = Rect::from_min_size(pos2(rect.right() - space::SM - button.x, top), button);
    let at = |ui: &mut Ui, rect: Rect| ui.new_child(UiBuilder::new().max_rect(rect));

    if icon_button(&mut at(ui, back), icons::CHEVRON_LEFT, "뒤로", false, true).clicked() {
        out.push(Action::Back);
    }
    let mut corner = at(ui, more);
    let response = icon_button(
        &mut corner,
        icons::ELLIPSIS,
        "더 보기",
        state.more_open,
        true,
    );
    more_menu(&response, view, session, state, out);

    let x = back.right() + space::XS;
    let width = more.left() - space::SM - x;
    let project = view
        .store
        .project(&session.project_id)
        .map_or("", |p| &p.name);
    let sub = format!("{project} · {}", harness_name(session.harness));
    let sub = galley(ui, &sub, theme::text::META, p.text_faint, width * 0.5);
    let title_w = width - sub.size().x - space::SM;
    let title = galley(ui, &session.title, theme::text::TITLE, p.text, title_w);
    let sub_x = x + title.size().x + space::SM;
    let y = |g: &Galley| rect.center().y - g.size().y / 2.0;
    ui.painter().galley(pos2(x, y(&title)), title, p.text);
    ui.painter().galley(pos2(sub_x, y(&sub)), sub, p.text_faint);
}

/// One line in a type role, cut with "…" at `width`.
fn galley(ui: &Ui, s: &str, style: TypeStyle, color: Color32, width: f32) -> Arc<Galley> {
    let mut job = LayoutJob::simple_singleline(s.to_owned(), theme::font(style), color);
    job.wrap = TextWrapping::truncate_at_width(width.max(0.0));
    ui.painter().layout_job(job)
}

/// Phone icon button: 44 × 44, radius 12, 18 glyph.
pub(super) fn touch_button(ui: &mut Ui, glyph: char, label: &str, selected: bool) -> Response {
    let p = theme::palette(ui.ctx());
    let (rect, response) =
        ui.allocate_exact_size(egui::Vec2::splat(layout::TOUCH_ICON), Sense::click());
    response.widget_info(|| WidgetInfo::selected(Role::Button, true, selected, label));
    let fill = if selected {
        p.selected
    } else if response.hovered() {
        ultima_egui::hover_fill(ui)
    } else {
        Color32::TRANSPARENT
    };
    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::same(theme::radius::CARD as u8), fill);
    painter.text(
        rect.center(),
        Align2::CENTER_CENTER,
        glyph,
        theme::icon_font(TOUCH_GLYPH),
        p.icon_muted,
    );
    response
}

/// The "…" menu: what this session can do beyond the composer.
fn more_menu(
    trigger: &Response,
    view: &View,
    session: &SessionSummary,
    state: &mut HeaderState,
    out: &mut Actions,
) {
    if trigger.clicked() {
        state.more_open = !state.more_open;
    }
    let ctx = trigger.ctx.clone();
    let p = theme::palette(&ctx);
    let row_h = if view.layout == ScreenLayout::Phone {
        layout::TOUCH_ICON
    } else {
        layout::ROW_H
    };
    let frame = surface(p.float, theme::radius::CARD, Margin::same(space::XS as i8))
        .shadow(ultima_egui::shadow(ultima_egui::tokens::shadow::S600));
    Popup::menu(trigger)
        .open_bool(&mut state.more_open)
        .close_behavior(PopupCloseBehavior::CloseOnClick)
        .align(RectAlign::BOTTOM_END)
        .gap(space::XS)
        .width(MENU_W - 2.0 * space::XS)
        .frame(frame)
        .show(|ui| {
            ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
            let live = view.can_act();
            // Screen work only gets a stage when the agent or the owner asks.
            let gated = view
                .store
                .harness(session.harness)
                .is_some_and(|h| h.capabilities.design_gate);
            if gated
                && session.design.phase == DesignPhase::None
                && menu_item(ui, icons::IMAGES, "시안부터 만들기", row_h, live)
            {
                out.request(Request::StartDesign {
                    session_id: session.id.clone(),
                });
            }
            if let Some(project) = view.store.project(&session.project_id)
                && menu_item(ui, icons::COPY, "프로젝트 경로 복사", row_h, true)
            {
                out.push(Action::CopyText(project.path.clone()));
                out.push(Action::Toast("경로를 복사했어요".into()));
            }
            if menu_item(ui, icons::REFRESH_CW, "하네스 다시 확인", row_h, live) {
                out.request(Request::RefreshHarnesses);
            }
        });
}

fn menu_item(ui: &mut Ui, icon_char: char, label: &str, height: f32, enabled: bool) -> bool {
    let p = theme::palette(ui.ctx());
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), height), sense);
    response.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, label));
    if enabled && response.hovered() {
        let radius = CornerRadius::same(theme::radius::CONTROL as u8);
        ui.painter()
            .rect_filled(rect, radius, ultima_egui::hover_fill(ui));
    }
    let (fg, glyph_color) = if enabled {
        (p.text, p.icon_muted)
    } else {
        (p.text_faint, p.text_faint)
    };
    let x = rect.left() + space::SM;
    let painter = ui.painter();
    painter.text(
        pos2(x, rect.center().y),
        Align2::LEFT_CENTER,
        icon_char,
        theme::icon_font(icon::LG),
        glyph_color,
    );
    painter.text(
        pos2(x + icon::LG + space::SM, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        theme::font(theme::text::BODY),
        fg,
    );
    response.clicked()
}

/// A floating line under the header while nothing can be sent: the daemon is
/// gone, or this session's harness is.
fn banner(ctx: &egui::Context, strip: Rect, view: &View, session: Option<&SessionSummary>) {
    let Some((icon_char, message, detail)) = trouble(view, session) else {
        return;
    };
    let p = theme::palette(ctx);
    Area::new(Id::unique("rabbit.header.banner"))
        .order(Order::Middle)
        .pivot(Align2::CENTER_TOP)
        .fixed_pos(pos2(strip.center().x, strip.bottom()))
        .show(ctx, |ui| {
            let pad = Margin::symmetric(space::MD as i8, space::SM as i8);
            let response = surface(p.float, theme::radius::CONTROL, pad)
                .shadow(ultima_egui::shadow(ultima_egui::tokens::shadow::S200))
                .show(ui, |ui| {
                    ui.set_max_width(strip.width() - 2.0 * space::MD);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = space::SM;
                        glyph(ui, icon_char, icon::LG, p.icon_muted);
                        text(ui, message, theme::text::META, p.text);
                    });
                })
                .response;
            if !detail.is_empty() {
                response.on_hover_text(detail);
            }
        });
}

/// Banner icon, message and hover detail.
fn trouble(view: &View, session: Option<&SessionSummary>) -> Option<(char, String, String)> {
    match &view.store.connection {
        Connection::Reconnecting { attempt, error } => Some((
            icons::WIFI_OFF,
            format!("연결이 끊겨 다시 연결 중이에요 ({attempt}번째) · 입력과 승인은 잠겨요"),
            error.clone(),
        )),
        Connection::Incompatible { message } => Some((
            icons::TRIANGLE_ALERT,
            "rabbitd 버전이 달라 연결할 수 없어요".into(),
            message.clone(),
        )),
        _ => match &session?.status {
            SessionStatus::Error { message } => {
                Some((icons::CIRCLE_ALERT, message.clone(), String::new()))
            }
            _ => None,
        },
    }
}

/// "Claude Code · opus · 연결됨". The model is what the harness reported for
/// the last turn (FR-28); a model picked since says "다음 턴부터".
pub fn subtitle(view: &View, session: &SessionSummary) -> String {
    format!(
        "{} · {} · {}",
        harness_name(session.harness),
        model_label(view, session),
        connection_label(&view.store.connection)
    )
}

fn model_label(view: &View, session: &SessionSummary) -> String {
    let selected = view
        .store
        .harness(session.harness)
        .and_then(|h| h.models.iter().find(|m| m.id == session.model))
        .map_or(session.model.as_str(), |m| m.display_name.as_str());
    match &session.model_state.applied {
        Some(_) if session.model_state.pending => format!("{selected} · 다음 턴부터"),
        Some(applied) => short_model(&applied.reported),
        None => selected.to_owned(),
    }
}

/// `claude-haiku-4-5-20251001` → `haiku-4-5`, `ollama-cloud/qwen` → `qwen`.
fn short_model(reported: &str) -> String {
    let id = reported
        .split_once('/')
        .map_or(reported, |(_, model)| model);
    let name = id.strip_prefix("claude-").unwrap_or(id);
    match name.rsplit_once('-') {
        Some((head, date)) if date.len() == 8 && date.bytes().all(|b| b.is_ascii_digit()) => {
            head.to_owned()
        }
        _ => name.to_owned(),
    }
}

pub fn harness_name(kind: HarnessKind) -> &'static str {
    match kind {
        HarnessKind::ClaudeCode => "Claude Code",
        HarnessKind::OpenCode => "OpenCode",
        HarnessKind::Codex => "Codex",
    }
}

pub fn connection_label(connection: &Connection) -> &'static str {
    match connection {
        Connection::Offline => "오프라인",
        Connection::Connecting => "연결 중",
        Connection::Connected => "연결됨",
        Connection::Reconnecting { .. } => "다시 연결 중",
        Connection::Incompatible { .. } => "버전 다름",
    }
}

/// 시안 › 승인 › 구현, only while a design stage is active (screen work).
fn stage(ui: &mut Ui, session: &SessionSummary) {
    let p = theme::palette(ui.ctx());
    let current = match session.design.phase {
        DesignPhase::None => return,
        DesignPhase::Mockup => 0,
        DesignPhase::AwaitingApproval => 1,
        DesignPhase::Implementing => 2,
    };
    ui.add_space(space::SM);
    ui.spacing_mut().item_spacing.x = space::XS;
    for (i, name) in ["시안", "승인", "구현"].into_iter().enumerate() {
        if i > 0 {
            glyph(ui, icons::CHEVRON_RIGHT, icon::SM, p.icon_muted);
        }
        if i < current {
            glyph(ui, icons::CHECK, icon::MD, p.icon_muted);
        }
        let (style, color) = match i.cmp(&current) {
            std::cmp::Ordering::Less => (theme::text::META, p.text_muted),
            std::cmp::Ordering::Equal => (theme::text::LABEL, p.text),
            std::cmp::Ordering::Greater => (theme::text::META, p.text_faint),
        };
        text(ui, name, style, color);
    }
    ui.spacing_mut().item_spacing.x = space::SM;
}

#[cfg(test)]
mod tests {
    #[test]
    fn reported_models_are_shortened() {
        assert_eq!(super::short_model("claude-haiku-4-5-20251001"), "haiku-4-5");
        assert_eq!(super::short_model("claude-opus"), "opus");
        assert_eq!(super::short_model("gpt-oss:120b"), "gpt-oss:120b");
    }
}
