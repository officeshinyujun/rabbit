//! Client-side mirror of one rabbitd environment. Only [`crate::net::Client`]
//! (and fixtures) write it; views read it through [`crate::ui_state::View`].
//!
//! Rules from the protocol: the server is the only truth; events are applied
//! in gapless `seq` order; timelines are loaded on demand and events for a
//! timeline that is still loading are buffered and replayed past `as_of_seq`.

use std::collections::HashMap;

use rabbit_protocol::{
    EnvironmentInfo, Epoch, Event, FileDiff, HarnessInfo, HarnessKind, ItemBody, ItemId,
    PairingLink, Project, ProjectId, RemoteAccess, Seq, SessionDiff, SessionId, SessionSummary,
    Skill, Snapshot, TimelineItem,
};

use crate::terminal::Terminals;

/// Connection to the daemon, as the header shows it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Connection {
    /// Not started (fixtures, tests).
    #[default]
    Offline,
    /// Looking for, or starting, the daemon; or opening the socket.
    Connecting,
    Connected,
    /// Lost; retrying. Input and approvals are blocked (IA §6).
    Reconnecting {
        attempt: u32,
        error: String,
    },
    /// The daemon speaks another protocol version; no retry helps.
    Incompatible {
        message: String,
    },
}

impl Connection {
    pub fn is_live(&self) -> bool {
        matches!(self, Connection::Connected)
    }
}

/// Loaded items of one session's timeline.
#[derive(Debug, Clone, Default)]
pub struct Timeline {
    /// In timeline order (oldest first).
    pub items: Vec<TimelineItem>,
    /// Older items exist on the server (`GetTimeline { before }`).
    pub has_more: bool,
    index: HashMap<ItemId, usize>,
    /// `Some` while the first page is in flight: events to replay on arrival.
    loading: Option<Vec<(Seq, Event)>>,
}

impl Timeline {
    pub fn is_loading(&self) -> bool {
        self.loading.is_some()
    }

    pub fn item(&self, id: &ItemId) -> Option<&TimelineItem> {
        self.index.get(id).map(|&i| &self.items[i])
    }

    /// Items whose `parent` is `id` (a subagent's work), in order.
    pub fn children<'a>(&'a self, id: &'a ItemId) -> impl Iterator<Item = &'a TimelineItem> + 'a {
        self.items
            .iter()
            .filter(move |item| item.parent.as_ref() == Some(id))
    }

    /// Fixtures and tests: a loaded timeline from items.
    pub fn from_items(items: Vec<TimelineItem>, has_more: bool) -> Self {
        let mut timeline = Self {
            items,
            has_more,
            ..Self::default()
        };
        timeline.reindex();
        timeline
    }

    fn reindex(&mut self) {
        self.index = self
            .items
            .iter()
            .enumerate()
            .map(|(i, item)| (item.id.clone(), i))
            .collect();
    }

    fn upsert(&mut self, item: TimelineItem) {
        match self.index.get(&item.id) {
            Some(&i) => self.items[i] = item,
            None => {
                self.index.insert(item.id.clone(), self.items.len());
                self.items.push(item);
            }
        }
    }

    fn append_text(&mut self, id: &ItemId, delta: &str) {
        if let Some(&i) = self.index.get(id)
            && let ItemBody::AssistantText { text, .. } = &mut self.items[i].body
        {
            text.push_str(delta);
        }
    }

    fn apply(&mut self, seq: Seq, event: Event) {
        if let Some(buffer) = &mut self.loading {
            buffer.push((seq, event));
            return;
        }
        match event {
            Event::ItemAdded { item, .. } | Event::ItemUpdated { item, .. } => self.upsert(item),
            Event::TextDelta { item_id, text, .. } => self.append_text(&item_id, &text),
            _ => {}
        }
    }
}

/// `GetDiff` result for a session, plus whether it is out of date.
#[derive(Debug, Clone)]
pub struct DiffEntry {
    pub diff: SessionDiff,
    /// A turn ended or a tool finished since it was fetched; ask again.
    pub stale: bool,
}

/// The seq stream broke: reconnect with resume.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SeqGap {
    pub expected: Seq,
    pub got: Seq,
}

/// Everything the client knows about one environment.
#[derive(Debug, Default)]
pub struct Store {
    pub connection: Connection,
    pub environment: Option<EnvironmentInfo>,
    /// Resume token: epoch + last applied seq.
    pub epoch: Option<Epoch>,
    pub seq: Seq,
    pub harnesses: Vec<HarnessInfo>,
    pub projects: Vec<Project>,
    /// Server order; views sort as they need.
    pub sessions: Vec<SessionSummary>,
    pub timelines: HashMap<SessionId, Timeline>,
    /// `ListSkills` per session.
    pub skills: HashMap<SessionId, Vec<Skill>>,
    /// `GetDiff` per session (no events: re-requested when `stale`).
    pub diffs: HashMap<SessionId, DiffEntry>,
    /// `GetFileDiff` per (session, path).
    pub file_diffs: HashMap<(SessionId, String), FileDiff>,
    /// Attached project shells and their screens.
    pub terminals: Terminals,
    /// `GetRemoteAccess` (no events: asked again while shown).
    pub remote: Option<RemoteAccess>,
    /// `GetAllowAll`: Claude Code's tool approvals are answered with yes.
    pub allow_all: bool,
    /// The pairing link this window made; a secret.
    pub pairing: Option<PairingLink>,
}

impl Store {
    pub fn session(&self, id: &SessionId) -> Option<&SessionSummary> {
        self.sessions.iter().find(|s| s.id == *id)
    }

    pub fn project(&self, id: &ProjectId) -> Option<&Project> {
        self.projects.iter().find(|p| p.id == *id)
    }

    pub fn harness(&self, kind: HarnessKind) -> Option<&HarnessInfo> {
        self.harnesses.iter().find(|h| h.kind == kind)
    }

    pub fn timeline(&self, id: &SessionId) -> Option<&Timeline> {
        self.timelines.get(id)
    }

    pub fn diff(&self, id: &SessionId) -> Option<&DiffEntry> {
        self.diffs.get(id)
    }

    pub fn file_diff(&self, id: &SessionId, path: &str) -> Option<&FileDiff> {
        self.file_diffs.get(&(id.clone(), path.to_owned()))
    }

    /// `Start::Snapshot`: drop everything for this environment and rebuild.
    pub fn reset(
        &mut self,
        environment: EnvironmentInfo,
        epoch: Epoch,
        seq: Seq,
        snapshot: Snapshot,
    ) {
        let connection = std::mem::take(&mut self.connection);
        *self = Self {
            connection,
            environment: Some(environment),
            epoch: Some(epoch),
            seq,
            harnesses: snapshot.harnesses,
            projects: snapshot.projects,
            sessions: snapshot.sessions,
            ..Self::default()
        };
    }

    /// Apply one event. Old seqs (replay overlap) are ignored; a gap is an error.
    pub fn apply(&mut self, seq: Seq, event: Event) -> Result<(), SeqGap> {
        if seq <= self.seq {
            return Ok(());
        }
        if seq != self.seq + 1 {
            return Err(SeqGap {
                expected: self.seq + 1,
                got: seq,
            });
        }
        self.seq = seq;
        match event {
            Event::HarnessUpdated { harness } => {
                match self.harnesses.iter_mut().find(|h| h.kind == harness.kind) {
                    Some(slot) => *slot = harness,
                    None => self.harnesses.push(harness),
                }
            }
            Event::ProjectUpdated { project } => {
                match self.projects.iter_mut().find(|p| p.id == project.id) {
                    Some(slot) => *slot = project,
                    None => self.projects.push(project),
                }
            }
            Event::SessionUpdated { session } => {
                match self.sessions.iter_mut().find(|s| s.id == session.id) {
                    Some(slot) => *slot = *session,
                    None => self.sessions.push(*session),
                }
            }
            Event::SessionRemoved { session_id } => {
                self.sessions.retain(|s| s.id != session_id);
                self.timelines.remove(&session_id);
                self.diffs.remove(&session_id);
            }
            Event::ItemAdded {
                ref session_id,
                ref item,
            }
            | Event::ItemUpdated {
                ref session_id,
                ref item,
            } => {
                let finished = matches!(
                    item.body,
                    ItemBody::TurnEnded { .. } | ItemBody::ToolCall { .. }
                );
                if finished && let Some(entry) = self.diffs.get_mut(session_id) {
                    entry.stale = true;
                }
                let session_id = session_id.clone();
                if let Some(timeline) = self.timelines.get_mut(&session_id) {
                    timeline.apply(seq, event);
                }
            }
            Event::TextDelta { ref session_id, .. } => {
                let session_id = session_id.clone();
                if let Some(timeline) = self.timelines.get_mut(&session_id) {
                    timeline.apply(seq, event);
                }
            }
        }
        Ok(())
    }

    /// A first-page `GetTimeline` was sent: buffer this session's events.
    pub fn begin_timeline(&mut self, session: &SessionId) {
        self.timelines.insert(
            session.clone(),
            Timeline {
                loading: Some(Vec::new()),
                ..Timeline::default()
            },
        );
    }

    /// `Reply::Timeline`. `before` is the request's cursor: `None` for the
    /// first page (replaces, then replays buffered events past `as_of_seq`),
    /// `Some` for an older page (prepended).
    pub fn finish_timeline(
        &mut self,
        session: &SessionId,
        before: Option<&ItemId>,
        items: Vec<TimelineItem>,
        has_more: bool,
        as_of_seq: Seq,
    ) {
        let timeline = self.timelines.entry(session.clone()).or_default();
        if before.is_some() {
            let mut older: Vec<_> = items
                .into_iter()
                .filter(|item| !timeline.index.contains_key(&item.id))
                .collect();
            older.append(&mut timeline.items);
            timeline.items = older;
            timeline.has_more = has_more;
            timeline.reindex();
            return;
        }
        let buffered = timeline.loading.take().unwrap_or_default();
        timeline.items = items;
        timeline.has_more = has_more;
        timeline.reindex();
        for (seq, event) in buffered {
            if seq > as_of_seq {
                timeline.apply(seq, event);
            }
        }
    }

    /// The first-page request failed: forget the half-loaded timeline.
    pub fn abort_timeline(&mut self, session: &SessionId) {
        if self
            .timelines
            .get(session)
            .is_some_and(Timeline::is_loading)
        {
            self.timelines.remove(session);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rabbit_protocol::{TimelineItem, TurnOutcome};

    fn text(id: &str, text: &str) -> TimelineItem {
        TimelineItem {
            id: id.into(),
            turn: Some(1),
            parent: None,
            created_at: 0,
            body: ItemBody::AssistantText {
                text: text.into(),
                streaming: true,
            },
        }
    }

    fn added(item: TimelineItem) -> Event {
        Event::ItemAdded {
            session_id: "s".into(),
            item,
        }
    }

    #[test]
    fn buffered_events_replay_past_as_of_seq() {
        let mut store = Store::default();
        let s = SessionId::from("s");
        store.begin_timeline(&s);
        store.apply(1, added(text("a", "old"))).unwrap();
        let delta = Event::TextDelta {
            session_id: s.clone(),
            item_id: "a".into(),
            text: "+new".into(),
        };
        store.apply(2, delta).unwrap();
        // The page was taken at seq 1, so it already contains "old".
        store.finish_timeline(&s, None, vec![text("a", "old")], false, 1);
        let ItemBody::AssistantText { text, .. } = &store.timeline(&s).unwrap().items[0].body
        else {
            panic!();
        };
        assert_eq!(text, "old+new");
    }

    #[test]
    fn gaps_and_duplicates() {
        let mut store = Store::default();
        let ended = TimelineItem {
            body: ItemBody::TurnEnded {
                outcome: TurnOutcome::Completed,
            },
            ..text("t", "")
        };
        store.apply(1, added(ended.clone())).unwrap();
        store.apply(1, added(ended.clone())).unwrap();
        assert_eq!(
            store.apply(3, added(ended)),
            Err(SeqGap {
                expected: 2,
                got: 3
            })
        );
        assert_eq!(store.seq, 1);
    }
}
