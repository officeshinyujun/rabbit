//! Remote access (PRD FR-15): the tailnet address, pairing links and paired
//! devices. Only a client with the daemon's local token may send these
//! requests; paired devices get [`ErrorCode::LocalOnly`](crate::ErrorCode).
//! There are no events for this state: a screen that shows it asks again.
//!
//! # Pairing (plain HTTP on the daemon, not this protocol)
//!
//! The link is `https://<tailnet host>/pair#<code>`. The device sends `POST
//! /pair` with JSON `{"code": "…", "name": "…"}` and gets `{"token": "…"}`, or
//! a 4xx with `{"error": "expired" | "used" | "invalid" | "rate_limited"}`.
//! With the token it opens a WebSocket on `/ws` offering the subprotocols
//! `rabbit` and `bearer.<token>` (the server picks `rabbit`), and fetches
//! previews with `Authorization: Bearer <token>`.

use serde::{Deserialize, Serialize};

use crate::Timestamp;

/// What the 설정 › 원격 접속 screen shows.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RemoteAccess {
    pub enabled: bool,
    pub tailscale: TailscaleState,
    /// `https://<tailnet host>` while on.
    pub address: Option<String>,
    /// Why the last change did not happen, for the owner.
    pub problem: Option<String>,
    /// A Tailscale page that fixes `problem`.
    pub help_url: Option<String>,
    /// The link that can still be used, if any.
    pub pairing: Option<PendingPairing>,
    /// Oldest first.
    pub devices: Vec<Device>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TailscaleState {
    /// Not checked yet.
    #[default]
    Unknown,
    NotInstalled,
    /// Stopped or logged out.
    NotConnected,
    /// The tailnet has no HTTPS certificates, which `tailscale serve` needs.
    HttpsDisabled,
    Connected,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingPairing {
    /// Matches [`PairingLink::id`].
    pub id: String,
    pub expires_at: Timestamp,
}

/// A one-time link. The link is a secret: `Debug` leaves it out.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairingLink {
    pub id: String,
    pub link: String,
    pub expires_at: Timestamp,
}

impl std::fmt::Debug for PairingLink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PairingLink")
            .field("id", &self.id)
            .field("expires_at", &self.expires_at)
            .finish_non_exhaustive()
    }
}

/// A paired device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Device {
    pub id: String,
    /// Chosen on the device when pairing.
    pub name: String,
    pub kind: DeviceKind,
    pub last_seen: Timestamp,
    /// Unused until then, it has to pair again.
    pub expires_at: Timestamp,
    /// It has a socket open now.
    pub connected: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeviceKind {
    Phone,
    Computer,
}
