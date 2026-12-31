//! Window layout: three columns (sidebar 240 · centre lane ≤ 720 · right
//! panel 400, headers 40) or, below `PHONE_MAX_W`, one phone column. Places
//! every view; the app and the snapshot harness both draw through here. The
//! top row doubles as the title bar where there are traffic lights (`chrome`).

use egui::{Align, Layout, Rect, Sense, Ui, UiBuilder, pos2, vec2};

use crate::action::Actions;
use crate::chrome;
use crate::theme::{self, layout, space};
use crate::ui_state::{Layout as ScreenLayout, RightTab, View, ViewStates};
use crate::views::{
    attachments, cards, composer, header, pickers, right_panel, settings, sidebar, timeline,
};

/// Shell-owned layout memory.
#[derive(Debug, Clone, Default)]
pub struct ShellState {
    /// Composer height measured last frame (it is pinned to the bottom).
    pub composer_h: f32,
    /// Insets the OS draws over (phone status bar / home indicator); the
    /// phone fixture sets them so it lines up with the Figma frame.
    pub safe_top: f32,
    pub safe_bottom: f32,
    /// Width of the top row's left end under the traffic lights (macOS window
    /// outside fullscreen, set by the app from `chrome::sync`; else 0).
    pub lights_w: f32,
    /// The conversation this frame, when its composer is on screen: where the
    /// drop overlay goes.
    pub conversation: Option<Rect>,
}

/// Which layout a window of this width gets.
pub fn layout_for(width: f32) -> ScreenLayout {
    if width < layout::PHONE_MAX_W {
        ScreenLayout::Phone
    } else {
        ScreenLayout::Desktop
    }
}

/// Draw the whole window into `ui`. `view.layout` should come from
/// [`layout_for`] on this `ui`'s width.
pub fn show(ui: &mut Ui, view: &View, states: &mut ViewStates, out: &mut Actions) {
    let p = theme::palette(ui.ctx());
    // The whole window, whatever margin the host `ui` has.
    let full = ui.ctx().content_rect();
    let mut root = ui.new_child(UiBuilder::new().max_rect(full));
    let ui = &mut root;
    ui.painter().rect_filled(full, 0.0, p.canvas);
    // A phone with its own status bar has no traffic lights.
    let lights = if states.shell.safe_top > 0.0 {
        0.0
    } else {
        states.shell.lights_w
    };
    chrome::set_lights(ui.ctx(), lights);
    if lights > 0.0 {
        // Under every widget of the top row, so those keep their clicks.
        let row = Rect::from_min_size(full.min, vec2(full.width(), layout::HEADER_H));
        let drag = ui.interact(
            row,
            ui.scope_id().with("title-row"),
            Sense::click_and_drag(),
        );
        chrome::gestures(ui.ctx(), &drag);
    }
    states.shell.conversation = None;
    let anchor = match view.layout {
        ScreenLayout::Desktop => desktop(ui, full, view, states, out),
        ScreenLayout::Phone => phone(ui, full, view, states, out),
    };
    let query = states.composer.skill_query();
    pickers::show(ui.ctx(), view, anchor, query, &mut states.pickers, out);
    if let Some(url) = &view.nav.viewer {
        attachments::viewer(ui.ctx(), view, url, out);
    }
    if let Some(rect) = states.shell.conversation
        && attachments::dragging(ui.ctx())
    {
        attachments::drop_overlay(ui.ctx(), rect);
    }
}

fn child(ui: &mut Ui, rect: Rect) -> Ui {
    let mut child = ui.new_child(
        UiBuilder::new()
            .max_rect(rect)
            .layout(Layout::top_down(Align::Min)),
    );
    child.set_clip_rect(rect);
    child
}

fn desktop(
    ui: &mut Ui,
    full: Rect,
    view: &View,
    states: &mut ViewStates,
    out: &mut Actions,
) -> crate::action::Anchor {
    let p = theme::palette(ui.ctx());
    let side = Rect::from_min_size(full.min, vec2(layout::SIDEBAR_W, full.height()));
    // The panel narrows first. With no room for both it covers the
    // conversation until closed; the sidebar stays.
    let room = full.width() - layout::SIDEBAR_W;
    let cramped = room < layout::CENTRE_MIN_W + layout::AUX_MIN_W;
    // The terminal can take the centre column too.
    let expanded = view.nav.right_tab == RightTab::Terminal && view.nav.terminal_wide;
    let wide = view.nav.right_open && (cramped || expanded) && view.session().is_some();
    let aux_w = if wide {
        room
    } else if view.nav.right_open && !cramped {
        layout::AUX_W.min(room - layout::CENTRE_MIN_W)
    } else {
        0.0
    };
    states.right_panel.covering = cramped;
    let aux = Rect::from_min_max(pos2(full.right() - aux_w, full.top()), full.max);
    let centre = Rect::from_min_max(
        pos2(side.right(), full.top()),
        pos2(aux.left(), full.bottom()),
    );

    ui.painter().rect_filled(side, 0.0, p.sidebar);
    let pad = space::SIDEBAR_PAD;
    let side_inner = Rect::from_min_max(
        pos2(side.left() + pad, side.top()),
        pos2(side.right() - pad, side.bottom() - pad),
    );
    sidebar::show(&mut child(ui, side_inner), view, &mut states.sidebar, out);

    if let Some(tab) = view.nav.settings {
        let page = Rect::from_min_max(pos2(side.right(), full.top()), full.max);
        let page = &mut child(ui, page);
        settings::show(
            page,
            view,
            tab,
            &mut states.settings,
            &mut states.sidebar,
            out,
        );
        return crate::action::Anchor::default();
    }

    if aux_w > 0.0 {
        ui.painter().rect_filled(aux, 0.0, p.aux);
        right_panel::show(&mut child(ui, aux), view, &mut states.right_panel, out);
    }
    if wide {
        return crate::action::Anchor::default();
    }

    let lane_w = layout::COLUMN_MAX.min(centre.width() - 2.0 * space::XL);
    let lane_x = centre.center().x - lane_w / 2.0;
    // The header spans the whole centre pane, not just the text column.
    let head = Rect::from_min_max(
        pos2(centre.left() + space::LG, centre.top()),
        pos2(centre.right() - space::LG, centre.top() + layout::HEADER_H),
    );
    header::show(&mut child(ui, head), view, &mut states.header, out);
    if view.session().is_some() {
        let below = pos2(centre.left(), head.bottom());
        states.shell.conversation = Some(Rect::from_min_max(below, centre.max));
    }

    let body = Rect::from_min_max(
        pos2(lane_x, head.bottom()),
        pos2(lane_x + lane_w, centre.bottom() - space::COMPOSER_BOTTOM),
    );
    lane(ui, body, view, states, out)
}

fn phone(
    ui: &mut Ui,
    full: Rect,
    view: &View,
    states: &mut ViewStates,
    out: &mut Actions,
) -> crate::action::Anchor {
    if let Some(tab) = view.nav.settings {
        let safe = Rect::from_min_max(
            full.min + vec2(0.0, states.shell.safe_top),
            full.max - vec2(0.0, states.shell.safe_bottom),
        );
        let page = &mut child(ui, safe);
        settings::show(
            page,
            view,
            tab,
            &mut states.settings,
            &mut states.sidebar,
            out,
        );
        sidebar::dialog(page, view, &mut states.sidebar, out);
        return crate::action::Anchor::default();
    }
    if !view.nav.phone_in_session || view.session().is_none() {
        let list = full.shrink2(vec2(space::SM, 0.0));
        sidebar::show(&mut child(ui, list), view, &mut states.sidebar, out);
        return crate::action::Anchor::default();
    }
    let full = Rect::from_min_max(
        full.min + vec2(0.0, states.shell.safe_top),
        full.max - vec2(0.0, states.shell.safe_bottom),
    );
    // Beside the traffic lights the header is the desktop's height, edge to edge.
    let head = if chrome::lights(ui.ctx()) > 0.0 {
        Rect::from_min_size(full.min, vec2(full.width(), layout::HEADER_H))
    } else {
        Rect::from_min_size(
            full.min + vec2(space::XS, 0.0),
            vec2(full.width() - space::SM, layout::PHONE_HEADER_H),
        )
    };
    header::show(&mut child(ui, head), view, &mut states.header, out);
    states.shell.conversation = Some(Rect::from_min_max(
        pos2(full.left(), head.bottom()),
        full.max,
    ));
    let m = layout::PHONE_MARGIN;
    let body = Rect::from_min_max(
        pos2(full.left() + m, head.bottom()),
        pos2(full.right() - m, full.bottom() - space::MD),
    );
    lane(ui, body, view, states, out)
}

/// Timeline above, composer pinned to the bottom of `rect`. The composer's
/// height is last frame's measurement; a change asks for one more frame.
fn lane(
    ui: &mut Ui,
    rect: Rect,
    view: &View,
    states: &mut ViewStates,
    out: &mut Actions,
) -> crate::action::Anchor {
    let guess = states.shell.composer_h.min(rect.height());
    let slot = Rect::from_min_max(pos2(rect.left(), rect.bottom() - guess), rect.max);
    let mut column = ui.new_child(
        UiBuilder::new()
            .max_rect(slot)
            .layout(Layout::top_down(Align::Min)),
    );
    let cards = &mut states.cards;
    let max = rect.height() * 0.6;
    let anchor = composer::show(&mut column, view, &mut states.composer, out, |ui, out| {
        cards::pending_prompts(ui, view, cards, out, max);
    });
    let measured = column.min_rect().height();
    if (measured - states.shell.composer_h).abs() > 0.5 {
        states.shell.composer_h = measured;
        ui.ctx().request_discard("composer height changed");
    }
    let rest = Rect::from_min_max(rect.min, pos2(rect.right(), slot.top()));
    let mut timeline_ui = child(ui, rest);
    timeline::show(
        &mut timeline_ui,
        view,
        &mut states.timeline,
        &mut states.cards,
        out,
    );
    anchor
}
