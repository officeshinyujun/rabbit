//! Project terminals as this client mirrors them: one shell per project, its
//! screen kept here so it survives session switches and tab changes. Only
//! [`crate::net::Client`] and the app write it (see the protocol crate,
//! "Terminals").

pub mod input;
pub mod screen;

use std::collections::HashMap;
use std::time::Duration;

use rabbit_protocol::{ProjectId, TerminalExit, TerminalId, TerminalInfo};

pub use screen::{Screen, SelectOp, Spot};

/// What the terminal tab asks the app to do for a project.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TerminalOp {
    /// Start a shell of this size (again, if the last one ended).
    Open {
        cols: u16,
        rows: u16,
    },
    /// Keyboard and paste bytes.
    Input(Vec<u8>),
    /// The panel now has room for this many cells.
    Resize {
        cols: u16,
        rows: u16,
    },
    /// Positive goes back into history.
    Scroll(i32),
    Select(SelectOp),
}

#[derive(Debug)]
pub struct ProjectTerminal {
    /// `None` while the daemon is starting the shell.
    pub id: Option<TerminalId>,
    pub screen: Screen,
    /// `Some` once the shell is gone; the screen stays.
    pub exit: Option<TerminalExit>,
    /// The size the daemon's pty has, as far as we know.
    server_size: (u16, u16),
}

impl ProjectTerminal {
    fn new(cols: u16, rows: u16) -> Self {
        let screen = Screen::new(cols, rows);
        Self {
            id: None,
            server_size: screen.size(),
            screen,
            exit: None,
        }
    }

    /// Takes input.
    pub fn running(&self) -> bool {
        self.id.is_some() && self.exit.is_none()
    }
}

#[derive(Debug, Default)]
pub struct Terminals(HashMap<ProjectId, ProjectTerminal>);

impl Terminals {
    pub fn get(&self, project: &ProjectId) -> Option<&ProjectTerminal> {
        self.0.get(project)
    }

    pub fn get_mut(&mut self, project: &ProjectId) -> Option<&mut ProjectTerminal> {
        self.0.get_mut(project)
    }

    fn by_id(&mut self, id: &TerminalId) -> Option<&mut ProjectTerminal> {
        self.0.values_mut().find(|t| t.id.as_ref() == Some(id))
    }

    /// No shell and none on the way.
    pub fn can_open(&self, project: &ProjectId) -> bool {
        self.0.get(project).is_none_or(|t| t.exit.is_some())
    }

    /// A `TerminalOpen` is being sent. Returns the ended terminal it replaces,
    /// for the daemon to forget.
    pub fn opening(&mut self, project: ProjectId, cols: u16, rows: u16) -> Option<TerminalId> {
        let old = self.0.insert(project, ProjectTerminal::new(cols, rows));
        old.and_then(|t| t.id)
    }

    pub fn opened(&mut self, project: &ProjectId, id: TerminalId) {
        if let Some(terminal) = self.0.get_mut(project) {
            terminal.id.get_or_insert(id);
        }
    }

    pub fn open_failed(&mut self, project: &ProjectId) {
        if self.0.get(project).is_some_and(|t| t.id.is_none()) {
            self.0.remove(project);
        }
    }

    /// The daemon's list, oldest first: which terminals to attach to. A
    /// project keeps the one it shows; else its newest running one, else its
    /// newest. Shown terminals the daemon no longer has are over.
    pub fn listed(&mut self, list: &[TerminalInfo]) -> Vec<TerminalId> {
        let mut pick: HashMap<&ProjectId, &TerminalInfo> = HashMap::new();
        for info in list {
            let shown = self.0.get(&info.project_id).and_then(|t| t.id.as_ref());
            let best = pick.entry(&info.project_id).or_insert(info);
            if shown != Some(&best.id)
                && (shown == Some(&info.id) || info.exited.is_none() || best.exited.is_some())
            {
                *best = info;
            }
        }
        for (project, terminal) in &mut self.0 {
            if terminal.id.is_some() && !pick.contains_key(project) {
                terminal.exit.get_or_insert_default();
            }
        }
        let opening = |project| self.0.get(project).is_some_and(|t| t.id.is_none());
        pick.into_iter()
            .filter(|(project, _)| !opening(project))
            .map(|(_, info)| info.id.clone())
            .collect()
    }

    /// `Reply::TerminalAttached`: a fresh screen fed with the scrollback.
    pub fn attached(&mut self, info: &TerminalInfo, scrollback: &[u8]) {
        let current = self.0.get(&info.project_id);
        if current.is_some_and(|t| t.id.is_none()) {
            return;
        }
        let mut terminal = ProjectTerminal::new(info.cols, info.rows);
        terminal.id = Some(info.id.clone());
        terminal.exit.clone_from(&info.exited);
        // Questions in old output were answered when it was new.
        terminal.screen.feed(scrollback);
        self.0.insert(info.project_id.clone(), terminal);
    }

    /// Live output. Returns what the program asked to be told.
    pub fn output(&mut self, id: &TerminalId, data: &[u8], skipped: u64) -> Vec<u8> {
        let Some(terminal) = self.by_id(id) else {
            return Vec::new();
        };
        if skipped > 0 {
            // CAN: drop an escape sequence the gap cut in two.
            terminal.screen.feed(b"\x18");
        }
        terminal.screen.feed(data)
    }

    pub fn exited(&mut self, id: &TerminalId, exit: TerminalExit) {
        if let Some(terminal) = self.by_id(id) {
            terminal.exit.get_or_insert(exit);
        }
    }

    /// Running shells whose pty is not the size of their screen; counted as
    /// told from here on.
    pub fn take_resizes(&mut self) -> Vec<(TerminalId, u16, u16)> {
        self.0
            .values_mut()
            .filter(|t| t.running() && t.screen.size() != t.server_size)
            .filter_map(|t| {
                t.server_size = t.screen.size();
                let (cols, rows) = t.server_size;
                Some((t.id.clone()?, cols, rows))
            })
            .collect()
    }

    /// See [`Screen::end_stale_sync`].
    pub fn end_stale_syncs(&mut self) -> Option<Duration> {
        self.0
            .values_mut()
            .filter_map(|t| t.screen.end_stale_sync())
            .min()
    }
}

#[cfg(test)]
mod tests;
