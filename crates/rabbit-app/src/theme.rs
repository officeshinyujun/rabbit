//! Design constants from the approved Figma screens.
//!
//! Source of truth: the PNGs in `scratchpad/mockup/figma/` and the script that
//! drew them, `scratchpad/fig/desktop.js` (+ `lib.js`, `phone.js`). Direction:
//! dense, very few colours, one accent (amber = "needs you"), no borders —
//! surfaces are told apart by tone only. Use [`palette`] for colour; never
//! hard-code `Color32` and never draw a stroke around a surface.

use egui::{Color32, Context, FontId};
use ultima_egui::Theme;
use ultima_egui::tokens::TypeStyle;
use ultima_egui::{col, colors};

/// Claude's brand orange, for its provider mark only.
pub const CLAUDE_ORANGE: Color32 = Color32::from_rgb(0xD9, 0x77, 0x57);

/// Column and control sizes (logical points).
pub mod layout {
    pub const SIDEBAR_W: f32 = 240.0;
    /// Right panel (시안 / Diff / 터미널 / 에이전트).
    pub const AUX_W: f32 = 400.0;
    /// The narrowest the centre column and the right panel get side by side;
    /// with less room than both the panel covers the conversation.
    pub const CENTRE_MIN_W: f32 = 360.0;
    pub const AUX_MIN_W: f32 = 280.0;
    /// Centre lane: header, timeline, mode tabs and composer share this width
    /// and left edge, centred in the space between the side columns.
    pub const COLUMN_MAX: f32 = 720.0;
    /// All three column headers (= tab height), and the macOS title bar they
    /// share it with.
    pub const HEADER_H: f32 = 40.0;
    /// Left end of the top row the traffic lights take (14 wide at x = 12, 35,
    /// 58): the first thing beside them starts here.
    pub const LIGHTS_W: f32 = 84.0;
    /// Below this window width the app shows one column (phone layout).
    pub const PHONE_MAX_W: f32 = 640.0;
    /// Phone header (back, title over subtitle, more).
    pub const PHONE_HEADER_H: f32 = 48.0;
    /// Phone status bar and home indicator (drawn only in fixtures/mockups).
    pub const PHONE_STATUS_H: f32 = 47.0;
    pub const PHONE_HOME_H: f32 = 34.0;
    /// Side margin of the phone column.
    pub const PHONE_MARGIN: f32 = 16.0;
    /// Phone bubble max width and tool row height.
    pub const PHONE_BUBBLE_MAX_W: f32 = 300.0;
    pub const PHONE_TOOL_ROW_H: f32 = 32.0;
    /// Sidebar rows, changed-file rows, phone model menu rows.
    pub const ROW_H: f32 = 32.0;
    /// Model menu rows (desktop).
    pub const MENU_ROW_H: f32 = 28.0;
    /// Effort levels at the foot of the model menu (phone: a touch target).
    pub const EFFORT_H: f32 = 24.0;
    /// Provider mark beside a model or a model group.
    pub const PROVIDER_MARK: f32 = 14.0;
    /// Tool call rows and subagent rows in the timeline.
    pub const TOOL_ROW_H: f32 = 28.0;
    /// Diff lines.
    pub const DIFF_LINE_H: f32 = 20.0;
    /// Width of the tool-name column in tool rows ("Read", "Edit", "Bash").
    pub const TOOL_NAME_W: f32 = 40.0;
    /// Desktop icon buttons (size/control/xs) with a 16 glyph.
    pub const ICON_BUTTON: f32 = 24.0;
    /// Ultima Button sm: 28 high, pad [0,10], gap 4.
    pub const BUTTON_SM_H: f32 = 28.0;
    /// Mode segments (desktop): 28 high, pad [0,16].
    pub const SEGMENT_H: f32 = 28.0;
    /// Skill picker items.
    pub const PICKER_ITEM_H: f32 = 44.0;
    /// Phone touch targets: icon buttons 44, buttons and mode tabs 48.
    pub const TOUCH_ICON: f32 = 44.0;
    pub const TOUCH_BUTTON: f32 = 48.0;
    /// User message bubble.
    pub const BUBBLE_MAX_W: f32 = 560.0;
    pub const SKILL_PICKER_W: f32 = 480.0;
    pub const MODEL_MENU_W: f32 = 280.0;
    /// Gap between the composer and a menu floating above it.
    pub const MENU_GAP: f32 = 4.0;
    /// Mockup thumbnails: review card 344×192, right panel 376×235.
    pub const THUMB_H: f32 = 192.0;
    pub const AUX_THUMB_H: f32 = 235.0;
    /// Diff gutter: two number cells of this width.
    pub const DIFF_NUMBER_W: f32 = 16.0;
}

/// Spacing scale. Defaults: 4/8 between related things, 12 inside cards and
/// between timeline entries, 16 between mode tabs and composer.
pub mod space {
    pub const XS: f32 = 4.0;
    pub const SM: f32 = 8.0;
    pub const MD: f32 = 12.0;
    pub const LG: f32 = 16.0;
    pub const XL: f32 = 24.0;
    /// Sidebar inner padding; text starts at `SIDEBAR_PAD + MD` (= 20).
    pub const SIDEBAR_PAD: f32 = 8.0;
    /// Timeline: padding above the first and below the last entry.
    pub const TIMELINE_TOP: f32 = 8.0;
    pub const TIMELINE_BOTTOM: f32 = 12.0;
    /// Composer box padding: top, sides, bottom. Text is indented 4 more so it
    /// lines up with the toolbar glyphs (x = 16).
    pub const COMPOSER_PAD_TOP: f32 = 16.0;
    pub const COMPOSER_PAD_X: f32 = 12.0;
    pub const COMPOSER_PAD_BOTTOM: f32 = 12.0;
    pub const COMPOSER_TEXT_INSET: f32 = 4.0;
    /// Space under the composer to the window edge (generous on purpose).
    pub const COMPOSER_BOTTOM: f32 = 24.0;
}

/// Corner radii.
pub mod radius {
    /// Skill chips.
    pub const CHIP: f32 = 6.0;
    /// Controls, list rows, command box, thumbnails.
    pub const CONTROL: f32 = 8.0;
    /// Cards, bubbles, composer, menus.
    pub const CARD: f32 = 12.0;
}

/// Type roles (spec §0). Desktop text is one px under the ultima tokens
/// (B3 14 → 13, C1 12 → 11); the phone uses the tokens as they are.
pub mod text {
    use super::TypeStyle;
    const fn style(size: f32, line_height: f32, weight: u16) -> TypeStyle {
        TypeStyle {
            size,
            line_height,
            weight,
            uppercase: false,
        }
    }
    /// Session title, "rabbit" wordmark: 14 / 20 SemiBold.
    pub const TITLE: TypeStyle = style(14.0, 20.0, 600);
    /// Messages, list titles, composer text: 13 / 20.
    pub const BODY: TypeStyle = style(13.0, 20.0, 400);
    /// Card titles, running subagent names, picker names, segments: 13 / 20 Medium.
    pub const BODY_STRONG: TypeStyle = style(13.0, 20.0, 500);
    /// Times, counts, hints, statuses next to a title: 11 / 16.
    pub const META: TypeStyle = style(11.0, 16.0, 400);
    /// Agent name, tool names, group labels, chips, buttons sm: 11 / 16 Medium.
    pub const LABEL: TypeStyle = style(11.0, 16.0, 500);
    /// Phone body and bubbles (ultima B3): 14 / 20.
    pub const PHONE_BODY: TypeStyle = style(14.0, 20.0, 400);
    /// Phone card titles (ultima B4): 14 / 20 Medium.
    pub const PHONE_BODY_STRONG: TypeStyle = style(14.0, 20.0, 500);
    /// Tool rows, paths, diff lines: mono 11 (line 19 in rows, 20 in diffs).
    pub const MONO_SM: f32 = 11.0;
    /// Command box in approval cards: mono 12 / 20.
    pub const MONO_MD: f32 = 12.0;
}

/// Icon glyph sizes (spec §0): 16 inside components, 14 / 12 / 11 standalone.
pub mod icon {
    pub const COMPONENT: f32 = 16.0;
    pub const LG: f32 = 14.0;
    pub const MD: f32 = 12.0;
    pub const SM: f32 = 11.0;
}

/// egui font for a type role.
pub fn font(style: TypeStyle) -> FontId {
    ultima_egui::font(style)
}

/// Monospace font (Hack via egui default fonts, Wanted Sans for Hangul).
pub fn mono(size: f32) -> FontId {
    FontId::monospace(size)
}

/// Lucide icon font.
pub fn icon_font(size: f32) -> FontId {
    ultima_egui::icon_font(size)
}

/// The terminal screen (mockup 7): 11 pt mono on 16 pt lines.
pub mod term {
    pub const FONT: f32 = super::text::MONO_SM;
    /// Two-cell characters (Hangul, CJK).
    pub const WIDE_FONT: f32 = 12.0;
    pub const LINE_H: f32 = 16.0;
    pub const PAD_X: f32 = 12.0;
    pub const PAD_TOP: f32 = 8.0;
    pub const PAD_BOTTOM: f32 = 12.0;
    pub const CURSOR_H: f32 = 14.0;
    /// Path and shell line above the screen.
    pub const HEAD_H: f32 = 32.0;
}

/// One of the 16 ANSI colours a program asks for by number, as a text colour
/// or as a background. Mapped to tokens where one fits; behind text the greys
/// are surface tones and the hues are tinted toward the screen, so both the
/// default and the black text a program puts on them stay readable. Colours 16
/// and up are used as sent.
pub fn ansi(ctx: &Context, index: u8, background: bool) -> Color32 {
    let p = palette(ctx);
    let dark = ultima_egui::theme(ctx) == Theme::Dark;
    let pick = |on_dark, on_light| if dark { on_dark } else { on_light };
    let color = match (index % 16, background) {
        (0, true) => p.raised,
        (0, false) => pick(p.raised, p.text),
        (7, true) => pick(p.text_muted, p.selected),
        (15, true) => pick(p.text, p.selected),
        (7, false) => p.text_muted,
        (8, true) => p.selected,
        (8, false) => p.text_faint,
        (15, false) => p.text,
        (1 | 9, _) => p.removed,
        (2 | 10, _) => p.added,
        (3 | 11, _) => p.accent,
        (4 | 12, _) => col(colors(ctx).feedback_info),
        // No token has these two hues.
        (5 | 13, _) => pick(
            Color32::from_rgb(0xc5, 0x8a, 0xf9),
            Color32::from_rgb(0x8a, 0x3f, 0xc7),
        ),
        _ => pick(
            Color32::from_rgb(0x4e, 0xc9, 0xc0),
            Color32::from_rgb(0x0b, 0x7a, 0x75),
        ),
    };
    if background && matches!(index % 16, 1..=6 | 9..=14) {
        color.lerp_to_gamma(p.well, if dark { 0.25 } else { 0.6 })
    } else {
        color
    }
}

/// Every colour a view may use, resolved for the current theme.
#[derive(Debug, Clone, Copy)]
pub struct Palette {
    // Surfaces (no borders: tone only).
    pub canvas: Color32,
    pub sidebar: Color32,
    /// Right panel.
    pub aux: Color32,
    /// Cards in the timeline (subagents, approval, mockup review).
    pub card: Color32,
    /// User message bubble, skill chip, selected segment, thumbnails.
    /// On it (and on `selected`) use `text_muted`, never `text_faint`.
    pub raised: Color32,
    /// Composer box and floating menus.
    pub float: Color32,
    /// Selected list row, selected icon button.
    pub selected: Color32,
    /// Hover on canvas surfaces (inside menus use `ultima_egui::hover_fill`).
    pub hover: Color32,
    /// Command box inside an approval card.
    pub well: Color32,
    // Text and icons.
    pub text: Color32,
    pub text_muted: Color32,
    pub text_faint: Color32,
    pub icon: Color32,
    pub icon_muted: Color32,
    /// The one accent: "needs you". Only for approval / mockup card icon +
    /// title and the sidebar "승인 대기" / "시안 검토" meta.
    pub accent: Color32,
    /// Primary button fill and its label.
    pub action: Color32,
    pub on_action: Color32,
    // Diff only.
    pub added: Color32,
    pub removed: Color32,
    pub added_bg: Color32,
    pub removed_bg: Color32,
    pub danger: Color32,
    // The mode word in the composer.
    pub tweak: Color32,
    pub deck: Color32,
}

/// Palette of the theme `ctx` currently shows.
pub fn palette(ctx: &Context) -> Palette {
    let c = colors(ctx);
    // Diff tints: feedback backgrounds at 40% (dark) / 70% (light), spec §9.
    let opacity = match ultima_egui::theme(ctx) {
        Theme::Dark => 0.4,
        Theme::Light => 0.7,
    };
    let tint = |bg| ultima_egui::fade(col(bg), opacity);
    let dark = ultima_egui::theme(ctx) == Theme::Dark;
    // No token has these two hues.
    let pick = |on_dark, on_light| if dark { on_dark } else { on_light };
    Palette {
        tweak: pick(
            Color32::from_rgb(0x4e, 0xc9, 0xc0),
            Color32::from_rgb(0x0b, 0x7a, 0x75),
        ),
        deck: pick(
            Color32::from_rgb(0xc5, 0x8a, 0xf9),
            Color32::from_rgb(0x8a, 0x3f, 0xc7),
        ),
        canvas: col(c.bg_canvas),
        sidebar: col(c.bg_sidebar),
        aux: col(c.bg_surface_1),
        card: col(c.bg_surface_1),
        raised: col(c.bg_surface_3),
        float: col(c.bg_surface_2),
        selected: col(c.state_selected),
        hover: col(c.state_hover),
        well: col(c.bg_canvas),
        text: col(c.text_primary),
        text_muted: col(c.text_secondary),
        text_faint: col(c.text_tertiary),
        icon: col(c.icon_primary),
        icon_muted: col(c.icon_secondary),
        accent: col(c.feedback_warning),
        action: col(c.action_primary),
        on_action: col(c.text_on_action),
        added: col(c.feedback_success),
        removed: col(c.feedback_danger),
        added_bg: tint(c.feedback_success_bg),
        removed_bg: tint(c.feedback_danger_bg),
        danger: col(c.feedback_danger),
    }
}
