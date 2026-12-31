//! Daemon connection: a polling WebSocket client ([`client`] over [`socket`],
//! native and wasm), on macOS finding or starting the local rabbitd
//! ([`daemon`]), and in the browser pairing this device ([`pair`]).

pub mod client;
#[cfg(not(target_arch = "wasm32"))]
pub mod daemon;
pub mod pair;
pub mod socket;

pub use client::{Client, Endpoint, EndpointSource, Outcome};
