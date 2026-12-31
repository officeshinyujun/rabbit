//! Mode and skill resolution for rabbit.
//!
//! - [`load_mode`] reads the canonical `SKILL.md` for `tweak` or `deck` at call
//!   time, strips its frontmatter, and returns the body, canonical path,
//!   SHA-256 of the raw file, and modification time. Nothing is cached or copied.
//! - [`discover_skills`] lists Claude skills from user, project, and installed
//!   plugin locations. Broken skills are reported, not fatal.

mod frontmatter;
mod mode;
mod skills;

pub use mode::{LoadedMode, Mode, ModeError, UnknownMode, load_mode, mode_skill_path};
pub use skills::{Discovery, SkillInfo, SkillSource, SkipReport, discover_skills};
