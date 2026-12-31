//! rabbit client: eframe + ultima-egui, a macOS app and (`web`, wasm32) a page
//! the daemon serves. The daemon owns all state; this app
//! renders what [`state::Store`] holds and sends requests back.
//!
//! # Ownership (one module per author)
//!
//! | module | owns |
//! |---|---|
//! | `views::sidebar` | projects and sessions list, new session, settings entry |
//! | `views::header` | session title, harness · model · connection, design stage, panel toggle |
//! | `views::timeline` | scrolling lane, grouping (tool rows, subagents), messages, markers |
//! | `views::cards` | approval, question, mockup review, subagent group, stage problem cards |
//! | `views::composer` | mode tabs + badge, skill chip, attached images, text input, model button, send / stop |
//! | `views::attachments` | how images look: composer thumbnails, sent ones, large view, drop overlay |
//! | `views::pickers` | skill picker and model menu overlays |
//! | `views::right_panel` | 시안 / Diff / 터미널 / 에이전트 tabs |
//! | `views::settings` | 설정 page: harnesses, projects, modes, remote access |
//!
//! Shared (foundation, change only with care): [`theme`], [`state`], [`ui_state`],
//! [`action`], [`keys`], [`net`], [`shell`], [`fixtures`], [`app`].
//! [`attach`] takes images in and converts them; [`images`] fetches those the
//! daemon serves.
//! [`terminal`] holds the project shells (the store's part of the 터미널 tab).
//!
//! Every view has the same shape:
//! `show(ui, &View, &mut ItsOwnState, &mut Actions)`. It reads [`ui_state::View`]
//! (store, navigation, key intents, clock) and pushes [`action::Action`]s; it
//! never mutates shared state itself. Local UI state lives in the view's own
//! `*State` struct, defined in its own file.

pub mod action;
pub mod app;
pub mod attach;
pub mod chrome;
pub mod fixtures;
pub mod fmt;
pub mod images;
pub mod keys;
pub mod links;
pub mod net;
pub mod shell;
pub mod state;
pub mod terminal;
pub mod theme;
pub mod ui_state;
pub mod views;
#[cfg(target_arch = "wasm32")]
pub mod web;

pub use app::RabbitApp;
