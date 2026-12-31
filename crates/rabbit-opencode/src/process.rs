//! Process groups and the temporary instruction file. Kept like the copy in
//! `rabbit-claude`.

use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

fn signal_group(group: i32, signal: i32) {
    // Never 0 (our own group) or 1.
    if group > 1 {
        // SAFETY: killpg takes plain integers; a vanished group is just ESRCH.
        unsafe { libc::killpg(group, signal) };
    }
}

/// The process group `opencode` leads. Killed on drop, which also covers the
/// runtime shutting down under the reader task.
pub(crate) struct GroupGuard(i32);

impl GroupGuard {
    pub(crate) fn new(leader: Option<u32>) -> Self {
        Self(leader.and_then(|pid| pid.try_into().ok()).unwrap_or(0))
    }

    pub(crate) fn terminate(&self) {
        signal_group(self.0, libc::SIGTERM);
    }

    pub(crate) fn kill(&self) {
        signal_group(self.0, libc::SIGKILL);
    }
}

impl Drop for GroupGuard {
    fn drop(&mut self) {
        self.kill();
        // Once killed and reaped the number may be reused.
        self.0 = 0;
    }
}

/// Process groups of `root` and all its descendants, other than our own.
pub(crate) async fn tree_groups(root: u32) -> Vec<i32> {
    let listing = tokio::process::Command::new("ps")
        .args(["-A", "-o", "pid=,ppid=,pgid="])
        .output()
        .await;
    let Ok(listing) = listing else {
        return Vec::new();
    };
    let rows: Vec<(u32, u32, i32)> = String::from_utf8_lossy(&listing.stdout)
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            Some((
                fields.next()?.parse().ok()?,
                fields.next()?.parse().ok()?,
                fields.next()?.parse().ok()?,
            ))
        })
        .collect();
    // SAFETY: getpgrp has no arguments and cannot fail.
    let own = unsafe { libc::getpgrp() };
    let mut tree = vec![root];
    let mut groups = Vec::new();
    let mut at = 0;
    while at < tree.len() {
        for &(pid, parent, group) in &rows {
            if parent == tree[at] && !tree.contains(&pid) {
                tree.push(pid);
                if group != own && !groups.contains(&group) {
                    groups.push(group);
                }
            }
        }
        at += 1;
    }
    groups
}

pub(crate) fn kill_groups(groups: &[i32]) {
    for &group in groups {
        signal_group(group, libc::SIGKILL);
    }
}

/// Owner-only file holding the instructions for one process; removed on drop.
pub(crate) struct InstructionFile(PathBuf);

impl InstructionFile {
    pub(crate) fn create(text: &str) -> std::io::Result<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let path = std::env::temp_dir().join(format!(
            "rabbit-opencode-{}-{nanos}-{}.md",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        // `create_new` refuses to follow anything already there.
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)?;
        let guard = Self(path);
        file.write_all(text.as_bytes())?;
        Ok(guard)
    }

    pub(crate) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for InstructionFile {
    fn drop(&mut self) {
        // Nothing to do about a failure; it is in the temp folder.
        let _ = std::fs::remove_file(&self.0);
    }
}
