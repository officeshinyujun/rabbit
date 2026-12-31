//! Client-only UI state. [`Nav`] is shared (changed only through actions);
//! [`ViewStates`] holds each view's private state, defined in the view's own
//! file so authors never edit a shared struct to add a field.

use rabbit_protocol::{SessionId, SessionSummary};

use crate::fmt::Clock;
use crate::keys::KeyIntent;
use crate::state::{Store, Timeline};
use crate::views::{
    cards::CardsState, composer::ComposerState, header::HeaderState, pickers::PickersState,
    right_panel::RightPanelState, settings::SettingsState, sidebar::SidebarState,
    timeline::TimelineState,
};

/// Right panel tabs, in display order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum RightTab {
    /// 시안
    Mockup,
    #[default]
    Diff,
    /// 터미널
    Terminal,
    /// 에이전트
    Agents,
}

/// 설정 tabs, in display order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum SettingsTab {
    /// 하네스 · 모델
    #[default]
    Harnesses,
    /// 모드
    Modes,
    /// 권한
    Permissions,
    /// 원격 접속
    Remote,
}

/// Floating menus over the composer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Picker {
    Skill,
    Model,
}

/// Desktop = three columns; phone = one column (window narrower than
/// `theme::layout::PHONE_MAX_W`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Layout {
    #[default]
    Desktop,
    Phone,
}

/// Shared navigation. Changed by the app when it applies actions.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Nav {
    pub selected: Option<SessionId>,
    /// The 설정 page covers the session (and the right panel) with this tab.
    pub settings: Option<SettingsTab>,
    pub right_open: bool,
    pub right_tab: RightTab,
    /// The 터미널 tab also covers the centre column (desktop).
    pub terminal_wide: bool,
    pub picker: Option<Picker>,
    /// The sent image shown large over the window (its daemon path).
    pub viewer: Option<String>,
    /// Phone: showing the session (true) or the list (false).
    pub phone_in_session: bool,
    /// The mockup picked for review, shared by the review card and the 시안
    /// tab (see [`Nav::mockup_choice`]).
    pub mockup_pick: Option<MockupPick>,
}

/// Which mockup of a review round is picked. A round is named by its session
/// and its newest `preview_url`; a pick of an older round no longer counts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MockupPick {
    pub session: SessionId,
    pub newest: String,
    pub index: usize,
}

impl Nav {
    /// Index into the round under review (A = 0) for this session; 0 until
    /// the owner picks one, and again when new mockups arrive.
    pub fn mockup_choice(&self, session: &SessionSummary, round_len: usize) -> usize {
        let newest = session
            .design
            .mockups
            .last()
            .map(|m| m.preview_url.as_str());
        self.mockup_pick
            .as_ref()
            .filter(|p| p.session == session.id && Some(p.newest.as_str()) == newest)
            .map_or(0, |p| p.index)
            .min(round_len.saturating_sub(1))
    }

    /// The pick for `index` in this session's current round.
    pub fn pick_for(session: &SessionSummary, index: usize) -> Option<MockupPick> {
        let newest = session.design.mockups.last()?.preview_url.clone();
        Some(MockupPick {
            session: session.id.clone(),
            newest,
            index,
        })
    }
}

/// Every view's private state.
#[derive(Debug, Default)]
pub struct ViewStates {
    pub sidebar: SidebarState,
    pub header: HeaderState,
    pub timeline: TimelineState,
    pub cards: CardsState,
    pub composer: ComposerState,
    pub pickers: PickersState,
    pub right_panel: RightPanelState,
    pub settings: SettingsState,
    /// Not a view: the shell's own layout memory.
    pub shell: crate::shell::ShellState,
}

#[derive(Debug, Default)]
pub struct UiState {
    pub nav: Nav,
    pub views: ViewStates,
}

/// What every view reads in a frame.
#[derive(Clone, Copy)]
pub struct View<'a> {
    pub store: &'a Store,
    pub nav: &'a Nav,
    /// Enter / Tab / picker keys taken out of egui's input this frame
    /// (see [`crate::keys`]). Apply them after drawing the text input.
    pub keys: &'a [KeyIntent],
    pub clock: Clock,
    pub layout: Layout,
}

impl<'a> View<'a> {
    pub fn session(&self) -> Option<&'a SessionSummary> {
        self.store.session(self.nav.selected.as_ref()?)
    }

    pub fn timeline(&self) -> Option<&'a Timeline> {
        self.store.timeline(self.nav.selected.as_ref()?)
    }

    /// Input and approvals are blocked while disconnected (IA §6).
    pub fn can_act(&self) -> bool {
        self.store.connection.is_live()
    }

    pub fn has_key(&self, intent: KeyIntent) -> bool {
        self.keys.contains(&intent)
    }
}
