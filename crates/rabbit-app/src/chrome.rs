//! The window without a title bar (macOS): the app's content fills the whole
//! window and the traffic lights sit on its own top row.
//!
//! An empty toolbar in the compact unified style makes AppKit's title bar 40
//! points high (= `layout::HEADER_H`) and centre the lights in it, so nothing
//! here positions them. What AppKit's title bar did for free is done by hand:
//! the views keep clear of the lights ([`lights`]) and the top row moves and
//! zooms the window ([`gestures`]).

use egui::{Context, Id, PointerButton, Response, ViewportBuilder, ViewportCommand};
#[cfg(target_os = "macos")]
use objc2_app_kit::NSEvent;

use crate::theme::layout;

/// Content under a title bar that draws nothing of its own.
pub fn viewport(builder: ViewportBuilder) -> ViewportBuilder {
    builder
        .with_fullsize_content_view(true)
        .with_titlebar_shown(false)
        .with_title_shown(false)
}

fn lights_id() -> Id {
    Id::unique("rabbit.chrome.lights")
}

/// The shell says, each frame, how much of the top row's left end the traffic
/// lights cover in this window.
pub(crate) fn set_lights(ctx: &Context, width: f32) {
    ctx.data_mut(|d| d.insert_temp(lights_id(), width));
}

/// That width: 0 without lights (fullscreen, phone, web), and then the top row
/// is not a title bar either.
pub(crate) fn lights(ctx: &Context) -> f32 {
    ctx.data(|d| d.get_temp(lights_id())).unwrap_or(0.0)
}

/// Title bar gestures on the top row: a drag moves the window, a double click
/// zooms it. `area` is what lies under the row's widgets (the shell's drag
/// area, or a dialog's backdrop). True when `area` itself was clicked on the
/// row, which is no click outside a dialog.
pub(crate) fn gestures(ctx: &Context, area: &Response) -> bool {
    if lights(ctx) <= 0.0 {
        return false;
    }
    let in_row = |pos: Option<egui::Pos2>| pos.is_some_and(|p| p.y < layout::HEADER_H);
    let (pressed, origin) = ctx.input(|i| (i.pointer.primary_pressed(), i.pointer.press_origin()));
    if pressed {
        // A click-only button on the row leaves the drag to what is under it,
        // so only a press whose click would also land on `area` may move.
        let bare = ctx.viewport(|v| v.hits.click.is_none_or(|w| w.id == area.id));
        ctx.data_mut(|d| d.insert_temp(area.id, bare && in_row(origin)));
    }
    if area.drag_started_by(PointerButton::Primary)
        && ctx.data(|d| d.get_temp(area.id)).unwrap_or(false)
    {
        ctx.send_viewport_cmd(ViewportCommand::StartDrag);
        // AppKit takes the mouse from here and may never send the release.
        ctx.stop_dragging();
    }
    let on_row = in_row(area.interact_pointer_pos());
    if on_row && area.double_clicked() {
        let zoomed = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
        ctx.send_viewport_cmd(ViewportCommand::Maximized(!zoomed));
    }
    on_row && area.clicked()
}

/// Once, on the new window.
#[cfg(target_os = "macos")]
pub fn install(window: &impl raw_window_handle::HasWindowHandle) {
    use objc2::{MainThreadMarker, MainThreadOnly, sel};
    use objc2_app_kit::{NSTitlebarSeparatorStyle, NSToolbar, NSWindowToolbarStyle};
    use objc2_foundation::{NSObjectProtocol, ns_string};

    let (Some(window), Some(mtm)) = (macos::window(window), MainThreadMarker::new()) else {
        return;
    };
    let toolbar = NSToolbar::initWithIdentifier(NSToolbar::alloc(mtm), ns_string!("rabbit"));
    // No "Icon and Text" menu on a right click: there is nothing in it (macOS 15).
    if toolbar.respondsToSelector(sel!(setAllowsDisplayModeCustomization:)) {
        toolbar.setAllowsDisplayModeCustomization(false);
    }
    window.setToolbar(Some(&toolbar));
    window.setToolbarStyle(NSWindowToolbarStyle::UnifiedCompact);
    window.setTitlebarSeparatorStyle(NSTitlebarSeparatorStyle::None);
}

/// Before each frame is drawn: keeps the toolbar out of fullscreen, keeps
/// AppKit from dragging the window by the app's buttons, and returns how wide
/// the left end of the top row is that the lights cover.
#[cfg(target_os = "macos")]
pub fn sync(window: &impl raw_window_handle::HasWindowHandle, ctx: &Context) -> f32 {
    let Some(window) = macos::window(window) else {
        return 0.0;
    };
    let fullscreen = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
    if let Some(toolbar) = window.toolbar()
        && toolbar.isVisible() == fullscreen
    {
        toolbar.setVisible(!fullscreen);
    }
    // AppKit would move the window from anywhere in its title bar, the app's
    // tabs and buttons included: not while the pointer is on the top row, where
    // `gestures` decides. Elsewhere it stays movable, so the system can still
    // place it (display changes, tiling). Left alone while the button is down:
    // a drag may be under way.
    if NSEvent::pressedMouseButtons() & 1 == 0 {
        let row = layout::HEADER_H.max(layout::HEADER_H / ctx.zoom_factor());
        let on_row = ctx.input(|i| i.pointer.latest_pos().is_some_and(|p| p.y < row));
        let movable = fullscreen || !on_row;
        if window.isMovable() != movable {
            window.setMovable(movable);
        }
    }
    if fullscreen {
        0.0
    } else {
        // AppKit's points do not grow with egui's zoom.
        layout::LIGHTS_W / ctx.zoom_factor()
    }
}

/// After the frame is drawn: a drag it asked for needs a movable window.
#[cfg(target_os = "macos")]
pub fn after_frame(window: &impl raw_window_handle::HasWindowHandle, ctx: &Context) {
    let dragging = ctx.viewport(|v| v.commands.contains(&ViewportCommand::StartDrag));
    if dragging && let Some(window) = macos::window(window) {
        window.setMovable(true);
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use objc2::rc::Retained;
    use objc2_app_kit::{NSView, NSWindow};
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    pub fn window(handle: &impl HasWindowHandle) -> Option<Retained<NSWindow>> {
        let RawWindowHandle::AppKit(handle) = handle.window_handle().ok()?.as_raw() else {
            return None;
        };
        // SAFETY: the handle borrows a live window's view for this call, and
        // AppKit objects are only reached from the main thread (eframe's).
        let view = unsafe { handle.ns_view.cast::<NSView>().as_ref() };
        view.window()
    }
}
