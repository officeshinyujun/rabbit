//! The session diff (FR-12): the project folder now against a snapshot taken at
//! the first turn.
//!
//! A snapshot is a git tree built through a throwaway index, with new objects
//! written to the daemon's data dir. The user's repository (index, working
//! tree, refs, object store) is only read.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use rabbit_protocol::{
    DiffFile, DiffLine, DiffLineKind, DiffState, FileChange, FileDiff, Hunk, SessionDiff,
};

use crate::auth::random_hex;

const MAX_LINES: usize = 5000;
const MAX_LINE: usize = 2000;

/// What the current tree is compared with.
#[derive(Clone, Copy)]
pub enum Base<'a> {
    /// No turn yet: the session has changed nothing.
    NotStarted,
    Missing,
    Tree(&'a str),
}

impl<'a> Base<'a> {
    pub fn new(tree: Option<&'a str>, turns: u32) -> Self {
        match tree {
            Some(tree) => Self::Tree(tree),
            None if turns == 0 => Self::NotStarted,
            None => Self::Missing,
        }
    }
}

/// `git` in `project`, unaffected by repository variables of our own
/// environment and unable to start a file system monitor.
fn command(project: &Path) -> Command {
    let mut command = Command::new("git");
    command.current_dir(project).args([
        "--no-optional-locks",
        "-c",
        "core.fsmonitor=false",
        "-c",
        "core.splitIndex=false",
    ]);
    for name in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_COMMON_DIR",
        "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    ] {
        command.env_remove(name);
    }
    command
}

fn run(mut command: Command) -> Result<Vec<u8>, String> {
    let output = command
        .output()
        .map_err(|e| format!("git did not run: {e}"))?;
    if output.status.success() {
        Ok(output.stdout)
    } else {
        Err(String::from_utf8_lossy(&output.stderr).trim().to_owned())
    }
}

/// A path git names with `rev-parse --git-path`.
fn git_path(project: &Path, name: &str) -> Result<PathBuf, String> {
    let mut command = command(project);
    command.args(["rev-parse", "--git-path", name]);
    let out = String::from_utf8_lossy(&run(command)?).into_owned();
    Ok(project.join(out.trim_end_matches('\n')))
}

/// `git` reading the user's objects and writing only under `store`.
fn private(project: &Path, store: &Path) -> Result<Command, String> {
    let objects = store.join("objects");
    fs::create_dir_all(&objects).map_err(|e| e.to_string())?;
    let mut command = command(project);
    command.env("GIT_OBJECT_DIRECTORY", objects).env(
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        git_path(project, "objects")?,
    );
    Ok(command)
}

/// Write the project folder as it is now to a tree and return its id.
pub fn snapshot(project: &Path, store: &Path) -> Result<String, String> {
    if !is_repository(project)? {
        return Err("not a git repository".into());
    }
    fs::create_dir_all(store).map_err(|e| e.to_string())?;
    let index = store.join(format!("index-{}", random_hex(8)));
    let result = write_tree(project, store, &index);
    // Absent when git failed early.
    let _ = fs::remove_file(&index);
    result
}

fn write_tree(project: &Path, store: &Path, index: &Path) -> Result<String, String> {
    // Starting from a copy of the user's index saves rehashing every file. Its
    // time is kept: git uses it to spot files changed within the same instant.
    let users = git_path(project, "index")?;
    if let Ok(modified) = fs::metadata(&users).and_then(|m| m.modified()) {
        fs::copy(&users, index)
            .and_then(|_| fs::File::options().write(true).open(index))
            .and_then(|copy| copy.set_modified(modified))
            .map_err(|e| e.to_string())?;
    }
    for args in [&["add", "--all", "--", "."][..], &["write-tree"]] {
        let mut command = private(project, store)?;
        command.env("GIT_INDEX_FILE", index).args(args);
        let out = run(command)?;
        if args[0] == "write-tree" {
            return Ok(String::from_utf8_lossy(&out).trim().to_owned());
        }
    }
    Err("no tree written".into())
}

fn is_repository(project: &Path) -> Result<bool, String> {
    let mut command = command(project);
    command.args(["rev-parse", "--is-inside-work-tree"]);
    let output = command
        .output()
        .map_err(|e| format!("git did not run: {e}"))?;
    Ok(output.status.success() && output.stdout.starts_with(b"true"))
}

/// `git diff` between two trees, limited to the project folder.
fn diff_trees(
    project: &Path,
    store: &Path,
    trees: (&str, &str),
    options: &[&str],
    path: Option<&str>,
) -> Result<Vec<u8>, String> {
    let mut command = private(project, store)?;
    command
        .args(["diff", "--no-renames", "--no-color", "--no-ext-diff"])
        .args(["--no-textconv", "--relative"])
        .args(options)
        .args([trees.0, trees.1, "--"]);
    match path {
        Some(path) => command.arg(format!(":(literal){path}")),
        // Design mockups are scratch files, not changes to the project.
        None => command.args([".", ":(exclude).rabbit/mockups"]),
    };
    run(command)
}

fn changed_files(
    project: &Path,
    store: &Path,
    trees: (&str, &str),
) -> Result<Vec<DiffFile>, String> {
    let list = |option| {
        diff_trees(project, store, trees, &[option, "-z"], None)
            .map(|out| String::from_utf8_lossy(&out).into_owned())
    };
    let counts = list("--numstat")?;
    let names = list("--name-status")?;
    let mut states = names.split_terminator('\0');
    let mut changes = std::collections::HashMap::new();
    while let (Some(state), Some(path)) = (states.next(), states.next()) {
        let change = match state {
            "A" => FileChange::Added,
            "D" => FileChange::Deleted,
            _ => FileChange::Modified,
        };
        changes.insert(path, change);
    }
    Ok(counts
        .split_terminator('\0')
        .filter_map(|entry| {
            let mut fields = entry.splitn(3, '\t');
            let (added, deleted, path) = (fields.next()?, fields.next()?, fields.next()?);
            Some(DiffFile {
                path: path.to_owned(),
                change: *changes.get(path)?,
                additions: added.parse().unwrap_or(0),
                deletions: deleted.parse().unwrap_or(0),
                // git prints `-` for both counts of a binary file.
                binary: added == "-",
            })
        })
        .collect())
}

pub fn summary(project: &Path, store: &Path, base: Base<'_>) -> SessionDiff {
    let empty = |state| SessionDiff {
        state,
        files: Vec::new(),
    };
    match is_repository(project) {
        Ok(true) => {}
        Ok(false) => return empty(DiffState::NotARepository),
        Err(message) => return empty(DiffState::Unavailable { message }),
    }
    let base = match base {
        Base::NotStarted => return empty(DiffState::Ready),
        Base::Missing => {
            return empty(DiffState::Unavailable {
                message: "the start of this session was not recorded".into(),
            });
        }
        Base::Tree(base) => base,
    };
    match snapshot(project, store).and_then(|now| changed_files(project, store, (base, &now))) {
        Ok(files) => SessionDiff {
            state: DiffState::Ready,
            files,
        },
        Err(message) => empty(DiffState::Unavailable { message }),
    }
}

/// The diff of one changed file; `None` when `path` is not among the changes.
pub fn file(project: &Path, store: &Path, base: Base<'_>, path: &str) -> Option<FileDiff> {
    let Base::Tree(base) = base else {
        return None;
    };
    let now = snapshot(project, store).ok()?;
    let trees = (base, now.as_str());
    let file = changed_files(project, store, trees)
        .ok()?
        .into_iter()
        .find(|f| f.path == path)?;
    let patch = diff_trees(project, store, trees, &["--unified=3"], Some(path)).ok()?;
    let (hunks, truncated) = parse(&String::from_utf8_lossy(&patch));
    Some(FileDiff {
        file,
        hunks,
        truncated,
    })
}

/// `@@ -12,3 +14 @@` gives (12, 14).
fn hunk_start(header: &str) -> Option<(u32, u32)> {
    let mut ranges = header.strip_prefix("@@ ")?.split(' ');
    let mut start = |sign| {
        let range = ranges.next()?.strip_prefix(sign)?;
        range.split(',').next()?.parse().ok()
    };
    Some((start('-')?, start('+')?))
}

fn parse(patch: &str) -> (Vec<Hunk>, bool) {
    let mut hunks: Vec<Hunk> = Vec::new();
    let (mut old, mut new) = (0, 0);
    let mut truncated = false;
    let mut total = 0;
    for line in patch.split_terminator('\n') {
        if let Some((first_old, first_new)) = hunk_start(line) {
            (old, new) = (first_old, first_new);
            hunks.push(Hunk {
                header: line.to_owned(),
                lines: Vec::new(),
            });
            continue;
        }
        // Everything before the first hunk is the file header.
        let Some(hunk) = hunks.last_mut() else {
            continue;
        };
        let (kind, text) = match line.split_at_checked(1) {
            Some(("+", text)) => (DiffLineKind::Added, text),
            Some(("-", text)) => (DiffLineKind::Removed, text),
            Some((" ", text)) => (DiffLineKind::Context, text),
            // "\ No newline at end of file"
            _ => continue,
        };
        if total == MAX_LINES {
            truncated = true;
            break;
        }
        total += 1;
        let cut = text.floor_char_boundary(MAX_LINE);
        truncated |= cut < text.len();
        let (old_number, new_number) = match kind {
            DiffLineKind::Added => (None, Some(new)),
            DiffLineKind::Removed => (Some(old), None),
            DiffLineKind::Context => (Some(old), Some(new)),
        };
        old += u32::from(old_number.is_some());
        new += u32::from(new_number.is_some());
        hunk.lines.push(DiffLine {
            kind,
            old_number,
            new_number,
            text: text[..cut].to_owned(),
        });
    }
    (hunks, truncated)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn git(project: &Path, args: &[&str]) {
        let mut command = command(project);
        command
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(args);
        run(command).unwrap();
    }

    fn tree_of(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
        let mut found = Vec::new();
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                found.extend(tree_of(&path));
            } else {
                found.push((path.clone(), fs::read(path).unwrap()));
            }
        }
        found.sort();
        found
    }

    #[test]
    fn changes_since_the_snapshot_without_touching_the_repository() {
        let root = tempfile::tempdir().unwrap();
        let (repo, store) = (root.path().join("repo"), root.path().join("store"));
        // The project is a subfolder of the repository.
        let project = repo.join("app");
        fs::create_dir_all(&project).unwrap();
        git(&repo, &["init", "-q"]);
        let write = |name: &str, text: &str| fs::write(project.join(name), text).unwrap();
        write("keep.txt", "one\ntwo\nthree\n");
        write("gone.txt", "bye\n");
        fs::write(repo.join("outside.txt"), "x").unwrap();
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "-qm", "init"]);
        // Already dirty, staged and untracked before the session.
        write("staged.txt", "staged\n");
        git(&repo, &["add", "app/staged.txt"]);
        write("before.txt", "mine\n");

        let user_files = tree_of(&repo);
        let base = snapshot(&project, &store).unwrap();
        let untouched = summary(&project, &store, Base::Tree(&base));
        assert_eq!(untouched.state, DiffState::Ready);
        assert_eq!(untouched.files, []);
        assert_eq!(tree_of(&repo), user_files, "the repository was written");

        write("keep.txt", "one\n2\nthree\nfour\n");
        fs::remove_file(project.join("gone.txt")).unwrap();
        fs::write(project.join("image.bin"), [0, 1, 2]).unwrap();
        write("new [1].txt", "hello\n");
        fs::write(repo.join("outside.txt"), "changed").unwrap();
        fs::create_dir_all(project.join(".rabbit/mockups")).unwrap();
        write(".rabbit/mockups/a.html", "x");
        let user_files = tree_of(&repo);

        let diff = summary(&project, &store, Base::Tree(&base));
        let rows: Vec<_> = diff
            .files
            .iter()
            .map(|f| {
                (
                    f.path.as_str(),
                    f.change,
                    f.additions,
                    f.deletions,
                    f.binary,
                )
            })
            .collect();
        assert_eq!(
            rows,
            [
                ("gone.txt", FileChange::Deleted, 0, 1, false),
                ("image.bin", FileChange::Added, 0, 0, true),
                ("keep.txt", FileChange::Modified, 2, 1, false),
                ("new [1].txt", FileChange::Added, 1, 0, false),
            ]
        );
        let kept = file(&project, &store, Base::Tree(&base), "keep.txt").unwrap();
        let lines: Vec<_> = kept.hunks[0]
            .lines
            .iter()
            .map(|l| (l.old_number, l.new_number, l.text.as_str()))
            .collect();
        assert_eq!(
            lines,
            [
                (Some(1), Some(1), "one"),
                (Some(2), None, "two"),
                (None, Some(2), "2"),
                (Some(3), Some(3), "three"),
                (None, Some(4), "four"),
            ]
        );
        let odd = file(&project, &store, Base::Tree(&base), "new [1].txt").unwrap();
        assert_eq!(odd.hunks[0].lines.len(), 1);
        for path in ["../outside.txt", "staged.txt", "nope"] {
            assert!(file(&project, &store, Base::Tree(&base), path).is_none());
        }
        assert_eq!(tree_of(&repo), user_files, "the repository was written");
    }

    #[test]
    fn says_when_there_is_nothing_to_compare_with() {
        let dir = tempfile::tempdir().unwrap();
        let (project, store) = (dir.path().join("p"), dir.path().join("s"));
        fs::create_dir_all(&project).unwrap();
        let state = |base| summary(&project, &store, base).state;
        assert_eq!(state(Base::NotStarted), DiffState::NotARepository);
        git(&project, &["init", "-q"]);
        assert_eq!(state(Base::NotStarted), DiffState::Ready);
        assert!(matches!(
            state(Base::Missing),
            DiffState::Unavailable { .. }
        ));
    }
}
