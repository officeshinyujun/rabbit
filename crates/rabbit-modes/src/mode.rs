//! Mode resolution: reads the canonical `SKILL.md` for `tweak` or `deck` at call time.
//!
//! Nothing here caches the body or writes a copy. Every call reads the file
//! again, so an edit to the original takes effect on the next application.

use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::time::SystemTime;

use sha2::{Digest, Sha256};

use crate::frontmatter;

/// A session mode. Each mode is one canonical `SKILL.md`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Mode {
    /// Small-job mode. The default for new sessions.
    #[default]
    Tweak,
    /// Long-running orchestrator mode.
    Deck,
}

impl Mode {
    /// Every mode, in display order.
    pub const ALL: [Mode; 2] = [Mode::Tweak, Mode::Deck];

    /// The directory name under `<home>/.claude/skills/`.
    pub fn as_str(self) -> &'static str {
        match self {
            Mode::Tweak => "tweak",
            Mode::Deck => "deck",
        }
    }
}

impl fmt::Display for Mode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Mode {
    type Err = UnknownMode;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "tweak" => Ok(Mode::Tweak),
            "deck" => Ok(Mode::Deck),
            other => Err(UnknownMode(other.to_owned())),
        }
    }
}

/// Returned when a string is not a known mode name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnknownMode(pub String);

impl fmt::Display for UnknownMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "unknown mode `{}`", self.0)
    }
}

impl std::error::Error for UnknownMode {}

/// A mode read from its canonical file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedMode {
    /// Which mode was loaded.
    pub mode: Mode,
    /// Canonical path of the `SKILL.md` (symlinks resolved).
    pub path: PathBuf,
    /// File body with the YAML frontmatter removed.
    pub body: String,
    /// Lowercase hex SHA-256 of the raw file bytes, frontmatter included.
    pub content_hash: String,
    /// Modification time of the canonical file at the moment of reading.
    pub modified: SystemTime,
}

/// Errors from resolving or reading a mode file.
#[derive(Debug)]
pub enum ModeError {
    /// No `SKILL.md` exists at the expected location.
    NotFound {
        /// The path that was looked up.
        path: PathBuf,
    },
    /// The file exists but could not be read or decoded.
    Io {
        /// The path that failed.
        path: PathBuf,
        /// The underlying error.
        source: io::Error,
    },
    /// The frontmatter block is malformed.
    Frontmatter {
        /// The file with the malformed block.
        path: PathBuf,
        /// What is wrong with it.
        reason: String,
    },
}

impl fmt::Display for ModeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ModeError::NotFound { path } => {
                write!(f, "mode file not found: {}", path.display())
            }
            ModeError::Io { path, source } => {
                write!(f, "cannot read mode file {}: {source}", path.display())
            }
            ModeError::Frontmatter { path, reason } => {
                write!(f, "bad frontmatter in {}: {reason}", path.display())
            }
        }
    }
}

impl std::error::Error for ModeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            ModeError::Io { source, .. } => Some(source),
            _ => None,
        }
    }
}

/// The expected location of a mode's canonical file: `<home>/.claude/skills/<mode>/SKILL.md`.
pub fn mode_skill_path(home: &Path, mode: Mode) -> PathBuf {
    home.join(".claude")
        .join("skills")
        .join(mode.as_str())
        .join("SKILL.md")
}

/// Reads the canonical `SKILL.md` for `mode` under `home`.
///
/// The file is read on every call. Symlinks are followed, and the canonical
/// path is reported. A missing file yields [`ModeError::NotFound`].
pub fn load_mode(home: &Path, mode: Mode) -> Result<LoadedMode, ModeError> {
    let expected = mode_skill_path(home, mode);
    let path = fs::canonicalize(&expected).map_err(|e| classify(expected.clone(), e))?;
    let bytes = fs::read(&path).map_err(|e| classify(path.clone(), e))?;
    let modified = fs::metadata(&path)
        .and_then(|m| m.modified())
        .map_err(|e| classify(path.clone(), e))?;
    let text = std::str::from_utf8(&bytes).map_err(|e| ModeError::Io {
        path: path.clone(),
        source: io::Error::new(io::ErrorKind::InvalidData, e),
    })?;
    let split = frontmatter::split(text).map_err(|reason| ModeError::Frontmatter {
        path: path.clone(),
        reason,
    })?;
    Ok(LoadedMode {
        mode,
        body: split.body.to_owned(),
        content_hash: sha256_hex(&bytes),
        modified,
        path,
    })
}

fn classify(path: PathBuf, err: io::Error) -> ModeError {
    if err.kind() == io::ErrorKind::NotFound {
        ModeError::NotFound { path }
    } else {
        ModeError::Io { path, source: err }
    }
}

pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_mode(home: &Path, mode: &str, text: &str) -> PathBuf {
        let dir = home.join(".claude/skills").join(mode);
        fs::create_dir_all(&dir).unwrap();
        let p = dir.join("SKILL.md");
        fs::write(&p, text).unwrap();
        p
    }

    #[test]
    fn default_mode_is_tweak() {
        assert_eq!(Mode::default(), Mode::Tweak);
        assert_eq!("deck".parse::<Mode>().unwrap(), Mode::Deck);
        assert!("ultrawork".parse::<Mode>().is_err());
    }

    #[test]
    fn loads_body_hash_and_canonical_path() {
        let home = tempfile::tempdir().unwrap();
        let text = "---\nname: tweak\n---\nBODY LINE\n";
        let p = write_mode(home.path(), "tweak", text);
        let loaded = load_mode(home.path(), Mode::Tweak).unwrap();
        assert_eq!(loaded.body, "BODY LINE\n");
        assert_eq!(loaded.path, fs::canonicalize(&p).unwrap());
        assert_eq!(loaded.content_hash, sha256_hex(text.as_bytes()));
        assert_eq!(loaded.content_hash.len(), 64);
        assert_eq!(loaded.modified, fs::metadata(&p).unwrap().modified().unwrap());
    }

    #[test]
    fn reads_at_call_time_without_caching() {
        let home = tempfile::tempdir().unwrap();
        let p = write_mode(home.path(), "deck", "---\nname: deck\n---\nfirst\n");
        let a = load_mode(home.path(), Mode::Deck).unwrap();
        fs::write(&p, "---\nname: deck\n---\nsecond\n").unwrap();
        let b = load_mode(home.path(), Mode::Deck).unwrap();
        assert_eq!(a.body, "first\n");
        assert_eq!(b.body, "second\n");
        assert_ne!(a.content_hash, b.content_hash);
    }

    #[test]
    fn missing_file_is_typed_error() {
        let home = tempfile::tempdir().unwrap();
        match load_mode(home.path(), Mode::Tweak) {
            Err(ModeError::NotFound { path }) => {
                assert!(path.ends_with(".claude/skills/tweak/SKILL.md"));
            }
            other => panic!("expected NotFound, got {other:?}"),
        }
    }

    #[test]
    fn follows_symlink_to_canonical_file() {
        let home = tempfile::tempdir().unwrap();
        let real = tempfile::tempdir().unwrap();
        let real_file = write_mode(real.path(), "tweak", "---\nname: tweak\n---\nLINKED\n");
        let dir = home.path().join(".claude/skills/tweak");
        fs::create_dir_all(&dir).unwrap();
        std::os::unix::fs::symlink(&real_file, dir.join("SKILL.md")).unwrap();
        let loaded = load_mode(home.path(), Mode::Tweak).unwrap();
        assert_eq!(loaded.body, "LINKED\n");
        assert_eq!(loaded.path, fs::canonicalize(&real_file).unwrap());
    }

    #[test]
    fn malformed_frontmatter_is_typed_error() {
        let home = tempfile::tempdir().unwrap();
        write_mode(home.path(), "tweak", "---\nname: tweak\nno close\n");
        assert!(matches!(
            load_mode(home.path(), Mode::Tweak),
            Err(ModeError::Frontmatter { .. })
        ));
    }
}
