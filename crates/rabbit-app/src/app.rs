//! The eframe app: polls the daemon client, runs the IME key filter, draws
//! the shell, then applies the frame's actions.

use std::collections::HashSet;

use rabbit_protocol::{
    ErrorCode, ProjectId, Reply, Request, SessionId, SessionStatus, TerminalBytes,
};

use crate::action::{Action, Actions};
use crate::fixtures::Fixture;
use crate::fmt::Clock;
use crate::keys::{KeyContext, KeyFilter, KeyIntent};
use crate::links;
use crate::net::{Client, EndpointSource, Outcome};
use crate::shell;
use crate::state::Store;
use crate::terminal::{SelectOp, TerminalOp};
use crate::ui_state::{RightTab, UiState, View};
use crate::views::{add_project, composer, right_panel, sidebar};

/// Terminal input per request (the daemon takes at most 64 KiB).
const INPUT_CHUNK: usize = 64 * 1024;

/// Requests the app issues on its own, so each is in flight at most once.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Load {
    Timeline(SessionId),
    Skills(SessionId),
    Diff(SessionId),
    FileDiff(SessionId, String),
}

/// Keeps the open session's id, so a restart returns to it (a file natively,
/// the browser's storage on the web).
type Remember = Box<dyn Fn(&str)>;

pub struct RabbitApp {
    pub store: Store,
    pub ui: UiState,
    keys: KeyFilter,
    intents: Vec<KeyIntent>,
    client: Option<Client>,
    loading: HashSet<Load>,
    /// Notices collected outside a frame (client failures).
    toasts: Vec<String>,
    /// Fixture mode: a frozen clock and no daemon.
    fixed_clock: Option<Clock>,
    remember: Option<Remember>,
    remembered: Option<SessionId>,
    #[cfg(not(target_arch = "wasm32"))]
    daemon: Option<crate::net::daemon::LocalDaemon>,
}

impl RabbitApp {
    fn empty() -> Self {
        Self {
            store: Store::default(),
            ui: UiState::default(),
            keys: KeyFilter::default(),
            intents: Vec::new(),
            client: None,
            loading: HashSet::new(),
            toasts: Vec::new(),
            fixed_clock: None,
            remember: None,
            remembered: None,
            #[cfg(not(target_arch = "wasm32"))]
            daemon: None,
        }
    }

    /// Connect to the local rabbitd, starting it if needed.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn connect(ctx: &egui::Context, config: crate::net::daemon::DaemonConfig) -> Self {
        let remember = config.data_dir.join("last-session");
        let daemon = crate::net::daemon::LocalDaemon::new(config);
        let last = std::fs::read_to_string(&remember).ok();
        // Losing it only means picking the session again.
        let keep = move |id: &str| drop(std::fs::write(&remember, id));
        let mut app = Self::remote(ctx, daemon.clone(), last, keep);
        app.daemon = Some(daemon);
        app
    }

    /// Connect to the rabbitd `source` names. `last` is the session open last
    /// time; `remember` is told each newly opened one.
    pub fn remote(
        ctx: &egui::Context,
        source: impl EndpointSource + 'static,
        last: Option<String>,
        remember: impl Fn(&str) + 'static,
    ) -> Self {
        let wake = ctx.clone();
        let mut app = Self::empty();
        app.client = Some(Client::new(source, move || wake.request_repaint()));
        if let Some(id) = last {
            app.ui.nav.selected = Some(SessionId(id.trim().to_owned()));
            app.remembered = app.ui.nav.selected.clone();
        }
        app.remember = Some(Box::new(remember));
        app
    }

    /// Reconnect now (see [`Client::refresh`]).
    pub fn refresh(&mut self) {
        if let Some(client) = &mut self.client {
            client.refresh();
        }
    }

    /// Offline, showing a fixture (for working on views without a daemon).
    pub fn fixture(fixture: Fixture) -> Self {
        let mut app = Self::empty();
        app.store = fixture.store;
        app.ui = fixture.ui;
        app.fixed_clock = Some(fixture.clock);
        app
    }

    fn clock(&self) -> Clock {
        self.fixed_clock.unwrap_or_else(Clock::system)
    }

    /// Any session the daemon is still working on or waiting in.
    pub fn busy(&self) -> bool {
        self.store.sessions.iter().any(|s| {
            matches!(
                s.status,
                SessionStatus::Running | SessionStatus::AwaitingUser
            )
        })
    }

    /// One frame: poll, draw, apply. Shared by eframe and tests.
    pub fn frame(&mut self, ui: &mut egui::Ui) {
        self.poll();
        match &self.client {
            Some(client) => {
                if let Some(endpoint) = client.endpoint() {
                    crate::images::set_source(ui.ctx(), endpoint);
                }
            }
            None if self.fixed_clock.is_some() => crate::fixtures::install_images(ui.ctx()),
            None => {}
        }
        let intents = std::mem::take(&mut self.intents);
        let view = View {
            store: &self.store,
            nav: &self.ui.nav,
            keys: &intents,
            clock: self.clock(),
            layout: shell::layout_for(ui.max_rect().width()),
        };
        let mut out = Actions::default();
        shell::show(ui, &view, &mut self.ui.views, &mut out);
        for action in out.0 {
            self.apply(ui.ctx(), action);
        }
        self.sync_terminals(ui.ctx());
        self.remember_session();
        self.ensure_loaded();
        for text in self.toasts.drain(..) {
            ultima_egui::toast(ui.ctx(), ultima_egui::Toast::new(text));
        }
        ultima_egui::show_toasts(ui.ctx());
        if let Some(wait) = self.client.as_ref().and_then(Client::next_poll) {
            ui.ctx().request_repaint_after(wait);
        }
    }

    fn remember_session(&mut self) {
        if self.ui.nav.selected == self.remembered {
            return;
        }
        self.remembered.clone_from(&self.ui.nav.selected);
        if let (Some(remember), Some(id)) = (&self.remember, &self.remembered) {
            remember(&id.0);
        }
    }

    fn poll(&mut self) {
        let Some(client) = &mut self.client else {
            return;
        };
        let nav = &mut self.ui.nav;
        let open = nav.selected.clone();
        let open = open.filter(|id| self.store.session(id).is_some());
        let outcomes = client.poll(&mut self.store);
        // Deleted, here or from another device: nothing is open any more.
        if open.is_some_and(|id| self.store.session(&id).is_none()) {
            nav.selected = None;
            nav.phone_in_session = false;
            nav.picker = None;
            nav.viewer = None;
        }
        for outcome in outcomes {
            match outcome {
                Outcome::Welcome { .. } => {
                    self.loading.clear();
                    // Whether remote access is on decides what `on_exit` does.
                    #[cfg(not(target_arch = "wasm32"))]
                    {
                        self.send(Request::GetRemoteAccess { refresh: false });
                        self.send(Request::GetAllowAll);
                    }
                }
                Outcome::Replied { request, reply } => {
                    self.loaded(&request);
                    if matches!(request, Request::SetRemoteAccess { .. }) {
                        self.ui.views.settings.switched();
                    }
                    if matches!(request, Request::SetAllowAll { .. }) {
                        self.ui.views.settings.allowed();
                    }
                    if let (
                        Request::SuggestFolders { query },
                        Reply::FolderSuggestions { folders },
                    ) = (&request, &reply)
                    {
                        let sidebar = &mut self.ui.views.sidebar;
                        sidebar.folders_arrived(query, folders.clone());
                    }
                    match reply {
                        Reply::SessionCreated { session_id } => {
                            self.ui.nav.selected = Some(session_id);
                        }
                        Reply::ProjectAdded { .. } | Reply::Ok | Reply::MessageAccepted { .. } => {}
                        Reply::Timeline { .. }
                        | Reply::Skills { .. }
                        | Reply::Diff { .. }
                        | Reply::FileDiff { .. }
                        | Reply::FolderSuggestions { .. }
                        | Reply::TerminalOpened { .. }
                        | Reply::TerminalAttached { .. }
                        | Reply::Terminals { .. }
                        | Reply::RemoteAccess { .. }
                        | Reply::AllowAll { .. }
                        | Reply::PairingCreated { .. } => {}
                    }
                }
                Outcome::Failed { request, error } => {
                    if let Some(request) = &request {
                        self.loaded(request);
                    }
                    if matches!(request, Some(Request::SetRemoteAccess { .. })) {
                        self.ui.views.settings.switched();
                    }
                    if matches!(request, Some(Request::SetAllowAll { .. })) {
                        self.ui.views.settings.allowed();
                    }
                    if !request.is_some_and(|r| quiet(&r, error.code)) {
                        self.toasts.push(error.message);
                    }
                }
                Outcome::Lost { .. } => self.loading.clear(),
            }
        }
    }

    fn loaded(&mut self, request: &Request) {
        let key = match request {
            Request::GetTimeline {
                session_id,
                before: None,
                ..
            } => Load::Timeline(session_id.clone()),
            Request::ListSkills { session_id } => Load::Skills(session_id.clone()),
            Request::GetDiff { session_id } => Load::Diff(session_id.clone()),
            Request::GetFileDiff { session_id, path } => {
                Load::FileDiff(session_id.clone(), path.clone())
            }
            _ => return,
        };
        self.loading.remove(&key);
    }

    fn send(&mut self, request: Request) {
        if let Some(client) = &mut self.client {
            client.request(request);
        }
    }

    /// Fetch what the selected session's screen needs.
    fn ensure_loaded(&mut self) {
        let Some(client) = &mut self.client else {
            return;
        };
        if !client.is_live() {
            return;
        }
        let Some(id) = self.ui.nav.selected.clone() else {
            return;
        };
        if self.store.session(&id).is_none() {
            return;
        }
        if self.store.timeline(&id).is_none() && self.loading.insert(Load::Timeline(id.clone())) {
            self.store.begin_timeline(&id);
            client.request(Request::GetTimeline {
                session_id: id.clone(),
                before: None,
                limit: None,
            });
        }
        if !self.store.skills.contains_key(&id) && self.loading.insert(Load::Skills(id.clone())) {
            client.request(Request::ListSkills {
                session_id: id.clone(),
            });
        }
        let stale = self.store.diff(&id).is_none_or(|d| d.stale);
        if stale && self.ui.nav.right_open && self.loading.insert(Load::Diff(id.clone())) {
            client.request(Request::GetDiff { session_id: id });
        }
    }

    /// What the terminals need besides what the views ask for.
    fn sync_terminals(&mut self, ctx: &egui::Context) {
        // A syllable still composing when the terminal lost focus is typed.
        let focused = ctx.memory(|m| m.has_focus(right_panel::terminal_id()));
        let panel = &mut self.ui.views.right_panel;
        if let Some((project, text)) = panel.terminal.take_blurred(focused) {
            let op = TerminalOp::Input(text.into_bytes());
            self.terminal(ctx, project, op);
        }
        if self.store.connection.is_live() {
            for (terminal_id, cols, rows) in self.store.terminals.take_resizes() {
                self.send(Request::TerminalResize {
                    terminal_id,
                    cols,
                    rows,
                });
            }
        }
        if let Some(wait) = self.store.terminals.end_stale_syncs() {
            ctx.request_repaint_after(wait);
        }
    }

    fn terminal(&mut self, ctx: &egui::Context, project: ProjectId, op: TerminalOp) {
        let live = self.store.connection.is_live();
        let terminals = &mut self.store.terminals;
        match op {
            TerminalOp::Open { cols, rows } => {
                if !live || !terminals.can_open(&project) {
                    return;
                }
                if let Some(terminal_id) = terminals.opening(project.clone(), cols, rows) {
                    self.send(Request::TerminalClose { terminal_id });
                }
                self.send(Request::TerminalOpen {
                    project_id: project,
                    cols,
                    rows,
                });
            }
            TerminalOp::Input(bytes) => {
                let Some(terminal) = terminals.get_mut(&project) else {
                    return;
                };
                let Some(terminal_id) = terminal.id.clone() else {
                    return;
                };
                if !live || !terminal.running() {
                    return;
                }
                terminal.screen.select(SelectOp::Clear);
                terminal.screen.scroll_to_bottom();
                for chunk in bytes.chunks(INPUT_CHUNK) {
                    self.send(Request::TerminalInput {
                        terminal_id: terminal_id.clone(),
                        data: TerminalBytes(chunk.to_vec()),
                    });
                }
            }
            TerminalOp::Resize { cols, rows } => {
                if let Some(terminal) = terminals.get_mut(&project) {
                    terminal.screen.resize(cols, rows);
                }
            }
            TerminalOp::Scroll(lines) => {
                if let Some(terminal) = terminals.get_mut(&project) {
                    terminal.screen.scroll(lines);
                }
            }
            TerminalOp::Select(select) => {
                if let Some(terminal) = terminals.get_mut(&project) {
                    terminal.screen.select(select);
                }
            }
        }
        // This frame is drawn already.
        ctx.request_repaint();
    }

    fn apply(&mut self, ctx: &egui::Context, action: Action) {
        let nav = &mut self.ui.nav;
        match action {
            Action::Request(request) => self.send(request),
            Action::SelectSession(id) => {
                // Picking a session is asking to see it.
                nav.terminal_wide = false;
                nav.settings = None;
                nav.selected = Some(id);
                nav.phone_in_session = true;
                nav.picker = None;
                nav.viewer = None;
            }
            Action::Back => nav.phone_in_session = false,
            Action::ShowSettings(tab) => {
                nav.settings = tab;
                nav.picker = None;
                nav.terminal_wide = false;
                ctx.request_repaint();
            }
            Action::PickMockup(pick) => nav.mockup_pick = Some(pick),
            Action::ToggleRightPanel => {
                nav.right_open = !nav.right_open;
                nav.terminal_wide = false;
            }
            Action::ShowRightTab(tab) => {
                nav.terminal_wide &= tab == RightTab::Terminal;
                nav.right_open = true;
                nav.right_tab = tab;
            }
            Action::OpenPicker(picker) => nav.picker = Some(picker),
            Action::ClosePicker => nav.picker = None,
            Action::ViewImage(url) => {
                nav.viewer = url;
                ctx.request_repaint();
            }
            Action::AttachSkill(id) => self.ui.views.composer.attach_skill(id),
            Action::LoadOlder { session, before } => self.send(Request::GetTimeline {
                session_id: session,
                before: Some(before),
                limit: None,
            }),
            Action::OpenFileDiff { session, path } => {
                self.ui.views.right_panel.select_file(path.clone());
                let missing = self.store.file_diff(&session, &path).is_none();
                if missing
                    && self
                        .loading
                        .insert(Load::FileDiff(session.clone(), path.clone()))
                {
                    self.send(Request::GetFileDiff {
                        session_id: session,
                        path,
                    });
                }
            }
            Action::Terminal { project, op } => self.terminal(ctx, project, op),
            Action::ToggleTerminalWide => {
                nav.terminal_wide = !nav.terminal_wide;
                nav.picker = None;
                ctx.request_repaint();
            }
            Action::CopyText(text) => ctx.copy_text(text),
            Action::OpenUrl(url) => links::open(ctx, &url),
            Action::Toast(text) => self.toasts.push(text),
        }
    }
}

/// Failures nobody needs to hear about: terminal traffic that lost a race with
/// the shell's end or with the connection (the screen shows that already).
fn quiet(request: &Request, code: ErrorCode) -> bool {
    let traffic = matches!(
        request,
        Request::TerminalInput { .. }
            | Request::TerminalResize { .. }
            | Request::TerminalClose { .. }
            | Request::TerminalAttach { .. }
            | Request::ListTerminals { .. }
    );
    // A background question about remote access is asked again anyway.
    let poll = matches!(request, Request::GetRemoteAccess { .. });
    poll || (traffic && code != ErrorCode::TerminalBusy)
}

impl eframe::App for RabbitApp {
    /// Before egui sees input: take Enter / Tab away from the composer (IME-safe).
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        let cx = KeyContext {
            composer_focused: ctx.memory(|m| m.has_focus(composer::input_id())),
            picker_open: self.ui.nav.picker.is_some(),
            folder_focused: ctx.memory(|m| m.has_focus(add_project::path_id())),
            rename_focused: ctx.memory(|m| m.has_focus(sidebar::rename_id())),
            terminal_focused: ctx.memory(|m| m.has_focus(right_panel::terminal_id())),
            viewer_open: self.ui.nav.viewer.is_some(),
        };
        self.intents.extend(self.keys.filter(raw, cx));
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        #[cfg(target_os = "macos")]
        {
            self.ui.views.shell.lights_w = crate::chrome::sync(frame, ui.ctx());
        }
        #[cfg(not(target_os = "macos"))]
        let _ = frame;
        self.frame(ui);
        #[cfg(target_os = "macos")]
        crate::chrome::after_frame(frame, ui.ctx());
    }

    // Natively only: the web build (glow) declares another signature, and a
    // closed tab has no daemon to stop.
    #[cfg(not(target_arch = "wasm32"))]
    fn on_exit(&mut self) {
        if let Some(daemon) = &self.daemon {
            // Paired devices reach the daemon while the app is closed.
            let remote = self.store.remote.as_ref().is_some_and(|r| r.enabled);
            daemon.on_exit(self.busy() || remote);
        }
    }
}
