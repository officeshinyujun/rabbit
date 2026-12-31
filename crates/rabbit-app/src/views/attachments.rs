//! How images look: the composer's thumbnails, the ones of a sent message, one
//! of them large over the window, and the drop overlay. Getting them in is
//! [`crate::attach`]'s, fetching sent ones [`crate::images`]'.
//!
//! Thumbnails have a hairline around them, unlike other surfaces: a picture
//! as dark as the canvas would have no edge (approved mockup).

use egui::{
    Align2, Color32, Context, CornerRadius, CursorIcon, Frame, Id, Image, LayerId, Modal, Order,
    Pos2, Rect, Role, Sense, Shape, Stroke, StrokeKind, Ui, Vec2, WidgetInfo, pos2, vec2,
};
use rabbit_protocol::MAX_IMAGES;
use ultima_egui::{Theme, icons};

use super::composer::Slot;
use crate::action::{Action, Actions};
use crate::keys::KeyIntent;
use crate::theme::{self, layout, space};
use crate::ui_state::{Layout as ScreenLayout, View};
use crate::{chrome, images};

/// A thumbnail in the composer.
const TRAY: f32 = 56.0;
/// The × on its corner.
const REMOVE: f32 = 18.0;
/// A thumbnail above a sent message.
const SENT: Vec2 = vec2(112.0, 84.0);
/// Between a sent message's images and its bubble.
pub const STRIP_GAP: f32 = 6.0;
/// Text and icons on the large view's black scrim, in either theme.
const ON_SCRIM: Color32 = Color32::from_gray(0xed);

fn outline(ui: &Ui, rect: Rect) {
    let p = theme::palette(ui.ctx());
    ui.painter().rect_stroke(
        rect,
        CornerRadius::same(theme::radius::CONTROL as u8),
        Stroke::new(1.0, p.selected),
        StrokeKind::Inside,
    );
}

/// The images of the next message, above its text. Returns the key of the one
/// taken out with ×.
pub fn tray(ui: &mut Ui, phone: bool, slots: &[Slot]) -> Option<u64> {
    if slots.is_empty() {
        return None;
    }
    let p = theme::palette(ui.ctx());
    let mut removed = None;
    ui.horizontal_wrapped(|ui| {
        // Room for the × that sticks out over each corner.
        ui.spacing_mut().item_spacing = vec2(space::SM, space::SM + 2.0);
        ui.spacing_mut().interact_size.y = TRAY;
        for (n, slot) in slots.iter().enumerate() {
            let (rect, _) = ui.allocate_exact_size(Vec2::splat(TRAY), Sense::hover());
            let corner = CornerRadius::same(theme::radius::CONTROL as u8);
            match &slot.image {
                Some(image) => Image::new((image.thumb.id(), rect.size()))
                    .corner_radius(corner)
                    .paint_at(ui, rect),
                None => {
                    ui.painter().rect_filled(rect, corner, p.raised);
                    images::spin(ui, rect.center());
                }
            }
            outline(ui, rect);
            let center = rect.right_top() + vec2(-REMOVE / 6.0, REMOVE / 6.0);
            let target = if phone { 36.0 } else { REMOVE };
            let id = ui.scope_id().with(("remove-image", slot.key));
            let target = Rect::from_center_size(center, Vec2::splat(target));
            let close = ui.interact(target, id, Sense::click());
            let label = format!("이미지 {} 빼기", n + 1);
            close.widget_info(|| WidgetInfo::labeled(Role::Button, true, &label));
            ui.painter().circle_filled(center, REMOVE / 2.0, p.text);
            ui.painter().text(
                center,
                Align2::CENTER_CENTER,
                icons::X,
                theme::icon_font(theme::icon::MD),
                p.canvas,
            );
            if close.on_hover_cursor(CursorIcon::PointingHand).clicked() {
                removed = Some(slot.key);
            }
        }
    });
    removed
}

fn per_row(width: f32) -> usize {
    ((width + space::SM) / (SENT.x + space::SM))
        .floor()
        .max(1.0) as usize
}

/// Height of [`strip`] and the gap under it, for a lane not drawn yet.
pub fn strip_height(count: usize, width: f32) -> f32 {
    match count.div_ceil(per_row(width)) {
        0 => 0.0,
        rows => rows as f32 * (SENT.y + space::SM) - space::SM + STRIP_GAP,
    }
}

/// A sent message's images, right aligned in rows no wider than `width`.
pub fn strip(ui: &mut Ui, urls: &[String], width: f32, out: &mut Actions) {
    let per_row = per_row(width);
    for (r, row) in urls.chunks(per_row).enumerate() {
        if r > 0 {
            ui.add_space(space::SM);
        }
        let size = vec2(ui.available_width(), SENT.y);
        let (line, _) = ui.allocate_exact_size(size, Sense::hover());
        let row_w = row.len() as f32 * (SENT.x + space::SM) - space::SM;
        for (i, url) in row.iter().enumerate() {
            let n = r * per_row + i;
            let x = line.right() - row_w + i as f32 * (SENT.x + space::SM);
            let rect = Rect::from_min_size(pos2(x, line.top()), SENT);
            let id = ui.scope_id().with(("sent-image", n));
            let response = ui.interact(rect, id, Sense::click());
            let label = format!("첨부 이미지 {} 크게 보기", n + 1);
            response.widget_info(|| WidgetInfo::labeled(Role::Button, true, &label));
            let state = images::paint_thumbnail(ui, rect, theme::radius::CONTROL, url);
            outline(ui, rect);
            if response.on_hover_cursor(CursorIcon::PointingHand).clicked() {
                if matches!(state, images::Preview::Failed(_)) {
                    images::retry(ui.ctx(), url);
                } else {
                    out.push(Action::ViewImage(Some(url.clone())));
                }
            }
        }
    }
}

/// One image large over the window. ×, Esc ([`KeyIntent::CloseViewer`]) or a
/// click beside the picture closes it.
pub fn viewer(ctx: &Context, view: &View, url: &str, out: &mut Actions) {
    if view.has_key(KeyIntent::CloseViewer) {
        out.push(Action::ViewImage(None));
        return;
    }
    let screen = ctx.content_rect();
    let side = match view.layout {
        ScreenLayout::Desktop => space::XL * 2.0,
        ScreenLayout::Phone => space::MD,
    };
    let margin = vec2(side, layout::TOUCH_ICON + space::MD);
    let room = screen.shrink2(margin);
    let size = match images::preview(ctx, url) {
        images::Preview::Ready(texture) => {
            let size = texture.size_vec2();
            let fit = (room.width() / size.x).min(room.height() / size.y);
            size * fit.min(1.0)
        }
        _ => room.size().min(vec2(320.0, 240.0)),
    };
    let picture = Rect::from_center_size(room.center(), size);
    let mut close = false;
    Modal::new(Id::unique("rabbit.attachment.viewer"))
        .frame(Frame::NONE)
        .backdrop_color(Color32::from_black_alpha(224))
        .show(ctx, |ui| {
            // Widgets added later are on top: backdrop, picture, ×.
            let (_, beside) = ui.allocate_exact_size(screen.size(), Sense::click());
            let on_title_row = chrome::gestures(ctx, &beside);
            close |= beside.clicked() && !on_title_row;

            let on_picture = ui.interact(picture, ui.scope_id().with("picture"), Sense::click());
            let state = images::paint(ui, picture, 0.0, url);
            if on_picture.clicked() && matches!(state, images::Preview::Failed(_)) {
                images::retry(ctx, url);
            }

            let target = Rect::from_min_size(
                pos2(
                    screen.right() - layout::TOUCH_ICON - space::XS,
                    screen.top() + space::XS,
                ),
                Vec2::splat(layout::TOUCH_ICON),
            );
            let button = ui.interact(target, ui.scope_id().with("close"), Sense::click());
            button.widget_info(|| WidgetInfo::labeled(Role::Button, true, "이미지 닫기"));
            ui.painter().text(
                target.center(),
                Align2::CENTER_CENTER,
                icons::X,
                theme::icon_font(20.0),
                ON_SCRIM,
            );
            close |= button.on_hover_cursor(CursorIcon::PointingHand).clicked();
        });
    if close {
        out.push(Action::ViewImage(None));
    }
}

/// Files that may be images are being dragged over the window.
pub fn dragging(ctx: &Context) -> bool {
    ctx.input(|i| {
        // A browser names the type while dragging (Safari may not); natively
        // there is only the path.
        i.raw
            .hovered_files
            .iter()
            .any(|f| f.mime.is_empty() || f.mime.starts_with("image/"))
    })
}

/// "여기에 놓으면 첨부돼요" over the conversation in `area`.
pub fn drop_overlay(ctx: &Context, area: Rect) {
    let p = theme::palette(ctx);
    let id = Id::unique("rabbit.attachment.drop");
    let painter = ctx.layer_painter(LayerId::new(Order::Foreground, id));
    let rect = area.shrink(space::SM);
    // The mockup's 82% over the dark canvas. A light one needs more, or the
    // text behind runs into the overlay's own.
    let opacity = match ultima_egui::theme(ctx) {
        Theme::Dark => 0.82,
        Theme::Light => 0.95,
    };
    painter.rect_filled(
        rect,
        CornerRadius::same(theme::radius::CARD as u8),
        ultima_egui::fade(p.canvas, opacity),
    );
    let edge = rounded(rect, theme::radius::CARD);
    let stroke = Stroke::new(1.5, p.text_faint);
    painter.extend(Shape::dashed_line(&edge, stroke, 6.0, 4.0));
    let line = |dy: f32, s: String, font, color| {
        let at = rect.center() + vec2(0.0, dy);
        painter.text(at, Align2::CENTER_CENTER, s, font, color);
    };
    line(
        -26.0,
        icons::PAPERCLIP.to_string(),
        theme::icon_font(24.0),
        p.text,
    );
    let body = theme::font(theme::text::BODY);
    line(4.0, "여기에 놓으면 첨부돼요".into(), body, p.text);
    let hint = format!("PNG · JPEG · GIF · WebP, 한 번에 {MAX_IMAGES}장까지");
    line(30.0, hint, theme::font(theme::text::META), p.text_faint);
}

/// The closed outline of a rounded rectangle, for a dashed stroke.
fn rounded(rect: Rect, radius: f32) -> Vec<Pos2> {
    let inner = rect.shrink(radius);
    let corners = [
        (inner.right_top(), -0.25),
        (inner.right_bottom(), 0.0),
        (inner.left_bottom(), 0.25),
        (inner.left_top(), 0.5),
    ];
    let mut points: Vec<Pos2> = corners
        .into_iter()
        .flat_map(|(center, turn)| {
            (0..=8).map(move |step| {
                let angle = std::f32::consts::TAU * (turn + step as f32 / 32.0);
                center + radius * Vec2::angled(angle)
            })
        })
        .collect();
    points.extend(points.first().copied());
    points
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sent_images_wrap_to_the_bubble_width() {
        assert_eq!((per_row(560.0), per_row(300.0), per_row(50.0)), (4, 2, 1));
        assert_eq!(strip_height(0, 560.0), 0.0);
        assert_eq!(strip_height(2, 560.0), SENT.y + STRIP_GAP);
        assert_eq!(strip_height(6, 300.0), 3.0 * SENT.y + 16.0 + STRIP_GAP);
    }
}
