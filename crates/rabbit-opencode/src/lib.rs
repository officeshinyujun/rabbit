//! OpenCode adapter: drives the installed `opencode` CLI over the Agent Client
//! Protocol (newline-delimited JSON-RPC on the stdio of `opencode acp`).
//!
//! ```no_run
//! # async fn demo() -> Result<(), rabbit_opencode::Error> {
//! use rabbit_opencode::{Event, Session, SessionOptions};
//!
//! let mut options = SessionOptions::new("/path/to/project");
//! options.model = Some("anthropic/claude-sonnet-5-5".into());
//! options.instructions = Some("mode instructions".into());
//! let (session, mut events) = Session::spawn(options).await?;
//! session.send_user_message("hello").await?;
//! while let Some(event) = events.recv().await {
//!     if let Event::TurnEnd(_) = event {
//!         break;
//!     }
//! }
//! session.close().await;
//! # Ok(())
//! # }
//! ```
//!
//! OpenCode allows every tool unless told otherwise, so by default a session
//! adds rules that make file edits, commands, web fetches and MCP tools ask
//! first. What the user's own configuration denies stays denied. See
//! [`SessionOptions::permission_rules`].
//!
//! Unlike `rabbit-claude` there is no write gate, no edit review and no
//! agent questions. Unix only.

mod config;
mod event;
mod process;
mod rules;
mod session;
mod translate;

pub use config::{Effect, PermissionRule, ask_before_changes};
pub use event::{
    Choice, CommandInfo, Config, Event, OptionKind, PermissionOption, PermissionRequest,
    TokenUsage, ToolCall, TurnEnd,
};
pub use session::{Error, Events, Image, McpServer, PermissionDecision, Session, SessionOptions};
