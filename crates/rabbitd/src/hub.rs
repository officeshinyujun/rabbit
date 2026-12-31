//! The daemon-wide event stream: sequence numbers, replay log and client queues.

use std::collections::{HashMap, VecDeque};

use rabbit_protocol::{Epoch, Event, ResumeFrom, Seq, ServerMessage};
use tokio::sync::mpsc;

use crate::terminal::Attachment;

pub type ClientId = u64;

/// Events kept for reconnecting clients.
const REPLAY_EVENTS: usize = 10_000;
/// Frames a client may lag behind before it is dropped (it reconnects).
pub const CLIENT_QUEUE: usize = REPLAY_EVENTS * 2;

/// What a connection's task takes from its queue.
pub enum Outgoing {
    Frame(String),
    /// A reply, then that terminal's output. One entry, so that nothing of an
    /// earlier attachment to it can follow the reply.
    Attach {
        reply: String,
        attachment: Attachment,
    },
}

pub struct Hub {
    pub epoch: Epoch,
    pub seq: Seq,
    log: VecDeque<(Seq, String)>,
    clients: HashMap<ClientId, mpsc::Sender<Outgoing>>,
}

impl Hub {
    pub fn new(epoch: Epoch) -> Self {
        Self {
            epoch,
            seq: 0,
            log: VecDeque::new(),
            clients: HashMap::new(),
        }
    }

    pub fn emit(&mut self, event: Event) {
        self.seq += 1;
        let frame = encode(&ServerMessage::Event {
            seq: self.seq,
            event,
        });
        self.clients
            .retain(|_, client| client.try_send(Outgoing::Frame(frame.clone())).is_ok());
        self.log.push_back((self.seq, frame));
        if self.log.len() > REPLAY_EVENTS {
            self.log.pop_front();
        }
    }

    /// The frames after `resume`, or `None` when a snapshot is needed.
    pub fn replay(&self, resume: Option<&ResumeFrom>) -> Option<Vec<String>> {
        let resume = resume?;
        let oldest = self.log.front().map_or(self.seq + 1, |(seq, _)| *seq);
        if resume.epoch != self.epoch || resume.seq > self.seq || resume.seq + 1 < oldest {
            return None;
        }
        Some(
            self.log
                .iter()
                .filter(|(seq, _)| *seq > resume.seq)
                .map(|(_, frame)| frame.clone())
                .collect(),
        )
    }

    pub fn add(&mut self, id: ClientId, client: mpsc::Sender<Outgoing>) {
        self.clients.insert(id, client);
    }

    pub fn remove(&mut self, id: ClientId) {
        self.clients.remove(&id);
    }

    pub fn send(&mut self, id: ClientId, message: &ServerMessage) {
        self.queue(id, Outgoing::Frame(encode(message)));
    }

    pub fn attach(&mut self, id: ClientId, reply: &ServerMessage, attachment: Attachment) {
        let reply = encode(reply);
        self.queue(id, Outgoing::Attach { reply, attachment });
    }

    fn queue(&mut self, id: ClientId, outgoing: Outgoing) {
        if let Some(client) = self.clients.get(&id)
            && client.try_send(outgoing).is_err()
        {
            self.clients.remove(&id);
        }
    }
}

pub fn encode(message: &ServerMessage) -> String {
    // Plain data with string keys only; serialization cannot fail.
    serde_json::to_string(message).expect("protocol messages serialize")
}
