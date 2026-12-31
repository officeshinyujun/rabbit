//! Screen areas, one file per author. Shared helpers below are foundation:
//! add to them only if every view needs it; otherwise keep helpers private
//! in your own file.

pub mod add_project;
pub mod attachments;
pub mod cards;
pub mod composer;
pub mod header;
pub mod logo;
pub mod model;
pub mod pairing;
pub mod pickers;
pub mod right_panel;
pub mod settings;
pub mod sidebar;
pub mod timeline;

use egui::{
    Align2, Color32, CornerRadius, Frame, Label, Margin, Response, RichText, Role, Sense, Ui, Vec2,
    WidgetInfo,
};
use ultima_egui::tokens::TypeStyle;

use crate::theme::{self, layout};

/// Non-selectable text in a type role.
pub fn text(ui: &mut Ui, s: impl Into<String>, style: TypeStyle, color: Color32) -> Response {
    let rich = RichText::new(s.into())
        .font(theme::font(style))
        .color(color);
    ui.add(Label::new(rich).selectable(false))
}

/// Monospace text (paths, commands).
pub fn mono(ui: &mut Ui, s: impl Into<String>, size: f32, color: Color32) -> Response {
    let rich = RichText::new(s.into()).font(theme::mono(size)).color(color);
    ui.add(Label::new(rich).selectable(false))
}

/// A lucide glyph as a fixed square, vertically centred in the row.
pub fn glyph(ui: &mut Ui, icon: char, size: f32, color: Color32) -> Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    ui.painter().text(
        rect.center(),
        Align2::CENTER_CENTER,
        icon,
        theme::icon_font(size),
        color,
    );
    response
}

/// Ghost icon button, 24 × 24 with a 16 glyph (spec: IconButton Ghost 24).
/// `label` is the accessible name and tooltip.
pub fn icon_button(
    ui: &mut Ui,
    icon: char,
    label: &str,
    selected: bool,
    enabled: bool,
) -> Response {
    let p = theme::palette(ui.ctx());
    let size = layout::ICON_BUTTON;
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(size), sense);
    response.widget_info(|| WidgetInfo::selected(Role::Button, enabled, selected, label));
    let fill = if selected {
        p.selected
    } else if enabled && response.hovered() {
        ultima_egui::hover_fill(ui)
    } else {
        Color32::TRANSPARENT
    };
    let fg = match (enabled, selected || response.hovered()) {
        (false, _) => ultima_egui::fade(p.icon_muted, 0.4),
        (true, true) => p.icon,
        (true, false) => p.icon_muted,
    };
    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::same(theme::radius::CONTROL as u8), fill);
    painter.text(
        rect.center(),
        Align2::CENTER_CENTER,
        icon,
        theme::icon_font(theme::icon::COMPONENT),
        fg,
    );
    response.on_hover_text(label)
}

/// A borderless surface: fill + radius + padding (cards, bubbles, menus).
pub fn surface(fill: Color32, radius: f32, pad: Margin) -> Frame {
    Frame::new()
        .fill(fill)
        .corner_radius(CornerRadius::same(radius as u8))
        .inner_margin(pad)
}
