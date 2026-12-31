//! Claude Code adapter: drives the installed `claude` CLI over stream-json.
//!
//! ```no_run
//! # async fn demo() -> Result<(), rabbit_claude::Error> {
//! use rabbit_claude::{Event, Session, SessionOptions};
//!
//! let mut options = SessionOptions::new("/path/to/project");
//! options.mode_file = Some("/path/to/SKILL.md".into());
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
//! The write gate ([`Session::set_write_gate`]) holds back file edits and
//! commands for the design-first stage. Unix only.
//!
//! To switch modes, `close()` between turns, wait for [`Event::Exited`], then
//! spawn again with `resume` and the new `mode_text` or `mode_file`. The adapter always passes
//! `--system-prompt-snapshot off`; without it a resumed session keeps the old
//! mode's instructions.

mod event;
mod gate;
mod process;
mod session;

pub use event::{
    CommandInfo, Event, PermissionRequest, Question, QuestionOption, SessionInit, ToolCall,
    TurnEnd, parse_line,
};
pub use session::{Error, Events, FileEdit, Image, PermissionDecision, Session, SessionOptions};
