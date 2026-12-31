//! The web client's screens before the app (mockup "원격 접속" 2 and 7):
//! confirm pairing with this device, or a link that no longer works. Drawn
//! here for every target so they can be tested natively; `web` drives them.

use egui::{
    Align, Align2, CornerRadius, Id, Layout, Margin, Rect, RichText, Role, Sense, TextEdit, Ui,
    UiBuilder, WidgetInfo, pos2, vec2,
};
use ultima_egui::icons;
use ultima_egui::tokens::TypeStyle;

use crate::theme::{self, layout, radius, space, text};
use crate::views::{glyph, logo, surface};

/// Content width on a wide window; a phone uses its own less the margins.
const MAX_W: f32 = 342.0;
const SIDE: f32 = space::XL;
const MARK: f32 = 32.0;
const INPUT_H: f32 = layout::TOUCH_ICON;

/// Why there is no way in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dead {
    /// The link expired or was used, or this device was disconnected.
    Link,
    /// Opened without a link and without a token.
    NotPaired,
}

#[derive(Debug, Default)]
pub struct Confirm {
    /// The Mac's name, as in the address.
    pub machine: String,
    /// "이 기기 이름".
    pub name: String,
    /// A phone ("이 폰"), else "이 기기".
    pub phone: bool,
    /// `POST /pair` is on its way.
    pub busy: bool,
    /// Why the last try failed, when trying again can help.
    pub note: Option<&'static str>,
}

/// The pairing screen. True when [연결] was pressed.
pub fn confirm(ui: &mut Ui, state: &mut Confirm) -> bool {
    let p = theme::palette(ui.ctx());
    let device = if state.phone { "폰" } else { "기기" };
    let mut connect = false;
    column(ui, |ui| {
        let question = if state.phone {
            "이 폰을 연결할까요?"
        } else {
            "이 기기를 연결할까요?"
        };
        head(ui, question, &format!("{}의 rabbit", state.machine));

        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = space::XS;
            left(ui, "이 기기 이름", text::META, p.text_muted);
            name_field(ui, state);
        });

        surface(p.card, radius::CARD, Margin::same(space::MD as i8)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = space::SM;
                glyph(ui, icons::SHIELD_ALERT, theme::icon::LG, p.icon_muted);
                left(
                    ui,
                    &format!(
                        "연결하면 이 {device}에서 승인과 터미널을 포함해 Mac의 모든 작업을 할 수 \
                         있어요. Mac 설정에서 언제든 끊을 수 있어요."
                    ),
                    text::META,
                    p.text_muted,
                );
            });
        });

        if let Some(note) = state.note {
            centred(ui, note, text::PHONE_BODY, p.danger);
        }

        let label = if state.busy {
            "연결하는 중…"
        } else {
            "연결"
        };
        let ready = !state.busy && !state.name.trim().is_empty();
        connect = button(ui, label, ready);
    });
    connect
}

/// "이 링크는 더 쓸 수 없어요" and what to do about it.
pub fn dead(ui: &mut Ui, why: Dead) {
    let p = theme::palette(ui.ctx());
    let (title, detail) = match why {
        Dead::Link => (
            "이 링크는 더 쓸 수 없어요",
            "10분이 지났거나 이미 쓴 링크예요.",
        ),
        Dead::NotPaired => (
            "아직 연결되지 않았어요",
            "Mac에서 만든 연결 링크로 열어 주세요.",
        ),
    };
    column(ui, |ui| {
        head(ui, title, detail);
        surface(p.card, radius::CARD, Margin::same(space::MD as i8)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = space::XS;
            left(ui, "새 링크 만들기", text::META, p.text_muted);
            left(
                ui,
                "Mac의 rabbit › 설정 › 원격 접속에서 [연결 링크 만들기]를 누르고 다시 찍으세요.",
                text::PHONE_BODY,
                p.text,
            );
        });
    });
}

/// One centred column, 16 between its parts. Centred with the height measured
/// last frame; a screen too short for it (keyboard up) scrolls.
fn column(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    let p = theme::palette(ui.ctx());
    let full = ui.ctx().content_rect();
    ui.painter().rect_filled(full, 0.0, p.canvas);
    let id = Id::unique("rabbit.pairing.height");
    let was: f32 = ui.data(|d| d.get_temp(id)).unwrap_or(0.0);
    let width = MAX_W.min(full.width() - 2.0 * SIDE);
    let mut root = ui.new_child(UiBuilder::new().max_rect(full));
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(&mut root, |ui| {
            let top = ((full.height() - was) / 2.0).max(space::LG);
            let rect = Rect::from_min_size(
                pos2(full.center().x - width / 2.0, ui.cursor().top() + top),
                vec2(width, f32::INFINITY),
            );
            let mut column = ui.new_child(
                UiBuilder::new()
                    .max_rect(rect)
                    .layout(Layout::top_down(Align::Center)),
            );
            column.spacing_mut().item_spacing = vec2(space::SM, space::LG);
            add(&mut column);
            let height = column.min_rect().height();
            ui.allocate_space(vec2(full.width(), top + height + space::LG));
            if (height - was).abs() > 0.5 {
                ui.data_mut(|d| d.insert_temp(id, height));
                ui.ctx().request_discard("pairing column height changed");
            }
        });
}

/// Mark, title, subtitle.
fn head(ui: &mut Ui, title: &str, detail: &str) {
    let p = theme::palette(ui.ctx());
    ui.vertical_centered(|ui| {
        ui.spacing_mut().item_spacing.y = space::SM;
        let (mark, _) = ui.allocate_exact_size(vec2(MARK, MARK), Sense::hover());
        logo::paint(ui, mark, p.icon);
        centred(ui, title, text::TITLE, p.text);
        centred(ui, detail, text::PHONE_BODY, p.text_muted);
    });
}

fn rich(s: &str, style: TypeStyle, color: egui::Color32) -> RichText {
    RichText::new(s)
        .font(theme::font(style))
        .line_height(Some(style.line_height))
        .color(color)
}

fn centred(ui: &mut Ui, s: &str, style: TypeStyle, color: egui::Color32) {
    let label = egui::Label::new(rich(s, style, color))
        .selectable(false)
        .halign(Align::Center)
        .wrap();
    ui.add(label);
}

fn left(ui: &mut Ui, s: &str, style: TypeStyle, color: egui::Color32) {
    ui.with_layout(Layout::top_down(Align::Min), |ui| {
        let label = egui::Label::new(rich(s, style, color))
            .selectable(false)
            .wrap();
        ui.add(label);
    });
}

fn name_field(ui: &mut Ui, state: &mut Confirm) {
    let p = theme::palette(ui.ctx());
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), INPUT_H), Sense::hover());
    ui.painter()
        .rect_filled(rect, CornerRadius::same(radius::CONTROL as u8), p.float);
    let inner = rect.shrink2(vec2(space::MD, 0.0));
    let edit = TextEdit::singleline(&mut state.name)
        .id_salt("rabbit.pairing.name")
        .frame(egui::Frame::NONE)
        .margin(Margin::ZERO)
        .font(theme::font(text::PHONE_BODY))
        .text_color(p.text)
        .char_limit(40)
        .desired_width(inner.width())
        .min_size(inner.size())
        .align(Align2::LEFT_CENTER)
        .interactive(!state.busy);
    let response = ui.put(inner, edit);
    response.widget_info(|| WidgetInfo::labeled(Role::TextInput, true, "이 기기 이름"));
}

/// The full-width primary button.
fn button(ui: &mut Ui, label: &str, enabled: bool) -> bool {
    let p = theme::palette(ui.ctx());
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let size = vec2(ui.available_width(), INPUT_H);
    let (rect, response) = ui.allocate_exact_size(size, sense);
    response.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, label));
    let (fill, color) = if enabled {
        (p.action, p.on_action)
    } else {
        (p.raised, p.text_muted)
    };
    ui.painter()
        .rect_filled(rect, CornerRadius::same(radius::CONTROL as u8), fill);
    ui.painter().text(
        rect.center(),
        Align2::CENTER_CENTER,
        label,
        theme::font(text::TITLE),
        color,
    );
    response.clicked()
}
