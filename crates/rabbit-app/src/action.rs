//! What views ask for. Views push [`Action`]s; [`crate::app::RabbitApp`]
//! applies them after the frame (requests go to the daemon, the rest change
//! [`crate::ui_state::Nav`] or another view's state through its methods).

use egui::Rect;
use rabbit_protocol::{ItemId, ProjectId, Request, SessionId};

use crate::terminal::TerminalOp;
use crate::ui_state::{MockupPick, Picker, RightTab, SettingsTab};

#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    /// To the daemon. Results arrive as events / store updates.
    Request(Request),
    /// Open a session (loads timeline, skills and diff if missing).
    SelectSession(SessionId),
    /// Phone: back from a session to the list.
    Back,
    /// Open the 설정 page on a tab, or leave it.
    ShowSettings(Option<SettingsTab>),
    ToggleRightPanel,
    /// Also opens the panel.
    ShowRightTab(RightTab),
    /// Float a picker above the composer (see [`Anchor`]).
    OpenPicker(Picker),
    ClosePicker,
    /// Show a sent image large (its daemon path), or close it.
    ViewImage(Option<String>),
    /// Pick a mockup of the round under review (review card and 시안 tab).
    PickMockup(MockupPick),
    /// From the skill picker: put this `Skill::id` on the composer as a chip.
    AttachSkill(String),
    /// Load the page before this item (scrolled to the top).
    LoadOlder {
        session: SessionId,
        before: ItemId,
    },
    /// Show one file in the Diff tab (fetches `GetFileDiff` if missing).
    OpenFileDiff {
        session: SessionId,
        path: String,
    },
    /// From the 터미널 tab, for this project's shell.
    Terminal {
        project: ProjectId,
        op: TerminalOp,
    },
    /// The 터미널 tab covers the centre column, or goes back.
    ToggleTerminalWide,
    CopyText(String),
    OpenUrl(String),
    /// Short notice at the bottom (ultima toast).
    Toast(String),
}

/// Collected per frame.
#[derive(Debug, Default)]
pub struct Actions(pub Vec<Action>);

impl Actions {
    pub fn push(&mut self, action: Action) {
        self.0.push(action);
    }

    pub fn request(&mut self, request: Request) {
        self.0.push(Action::Request(request));
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// Where a floating picker anchors: the composer box and its buttons as laid
/// out this frame (`composer::show` returns it, the shell hands it to
/// `pickers::show`). `Rect::NOTHING` when there is no composer.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Anchor {
    pub composer: Rect,
    pub model_button: Rect,
    pub send_button: Rect,
}

impl Default for Anchor {
    fn default() -> Self {
        Self {
            composer: Rect::NOTHING,
            model_button: Rect::NOTHING,
            send_button: Rect::NOTHING,
        }
    }
}
