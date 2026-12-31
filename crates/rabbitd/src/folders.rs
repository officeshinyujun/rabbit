//! Folders to offer when the owner adds a project. Only names and file
//! metadata are looked at; no file is opened.

use std::collections::{HashSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use rabbit_protocol::{FolderSuggestion, compose_hangul};

const MAX_RECOMMENDED: usize = 6;
const MAX_COMPLETIONS: usize = 8;
/// Directory entries read per request, so a huge tree cannot stall it.
const MAX_VISITED: usize = 20_000;
const MAX_DEPTH: u32 = 3;
/// Under the home folder; scanned if present.
/// macOS asks the owner before the first read of Desktop, Documents and
/// Downloads; they chose to have those prompts and see the projects there.
const DEFAULT_ROOTS: [&str; 8] = [
    "projects",
    "Developer",
    "code",
    "dev",
    "src",
    "Desktop",
    "Documents",
    "Downloads",
];
/// Under the home folder; no projects live here and reading them prompts.
const GUARDED: [&str; 4] = ["Library", "Movies", "Music", "Pictures"];
const MARKERS: [&str; 7] = [
    ".git",
    "Cargo.toml",
    "package.json",
    "pyproject.toml",
    "go.mod",
    "CLAUDE.md",
    ".claude",
];

/// `registered` are the canonical paths of the projects already added.
pub fn suggest(home: &Path, registered: &[PathBuf], query: &str) -> Vec<FolderSuggestion> {
    // Trailing spaces can be part of a folder name being typed.
    let query = query.trim_start();
    let registered: HashSet<&Path> = registered.iter().map(PathBuf::as_path).collect();
    if query.is_empty() {
        recommend(home, &registered, MAX_VISITED, "")
    } else if let Some(rest) = query.strip_prefix("~/") {
        match home.to_str() {
            Some(home_str) => complete(home, &registered, &format!("{home_str}/{rest}")),
            None => Vec::new(),
        }
    } else if query.starts_with('/') {
        complete(home, &registered, query)
    } else {
        // Plain text searches the recommended projects by name.
        recommend(home, &registered, MAX_VISITED, query.trim_end())
    }
}

fn guarded(home: &Path, path: &Path) -> bool {
    GUARDED.iter().any(|name| path.starts_with(home.join(name)))
}

fn suggestion(path: &Path, git: bool) -> Option<FolderSuggestion> {
    Some(FolderSuggestion {
        path: path.to_str()?.to_owned(),
        name: compose_hangul(path.file_name()?.to_str()?),
        git,
    })
}

/// Project folders near the registered ones and in the usual places, most
/// recently modified first. `needle` narrows them to names containing it.
fn recommend(
    home: &Path,
    registered: &HashSet<&Path>,
    budget: usize,
    needle: &str,
) -> Vec<FolderSuggestion> {
    // Canonical, to match what the walk finds against it.
    let home = fs::canonicalize(home).unwrap_or_else(|_| home.to_owned());
    let mut parents: Vec<&Path> = registered.iter().filter_map(|p| p.parent()).collect();
    parents.sort();
    let roots = parents
        .into_iter()
        .map(Path::to_owned)
        .chain(DEFAULT_ROOTS.iter().map(|name| home.join(name)));

    // Breadth first, so a deep tree cannot use up the budget before the
    // shallow folders of the other roots are seen.
    let mut queue = VecDeque::new();
    let mut queued = HashSet::new();
    for root in roots {
        // Checked before resolving, which would already touch the folder.
        if guarded(&home, &root) {
            continue;
        }
        let Ok(root) = fs::canonicalize(root) else {
            continue;
        };
        if !guarded(&home, &root) && queued.insert(root.clone()) {
            queue.push_back((root, 0));
        }
    }

    let mut found: Vec<(SystemTime, PathBuf)> = Vec::new();
    let mut listed = HashSet::new();
    let mut visited = 0;
    'walk: while let Some((dir, depth)) = queue.pop_front() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries {
            if visited == budget {
                break 'walk;
            }
            visited += 1;
            let Ok(entry) = entry else {
                continue;
            };
            // Does not follow symlinks.
            if !entry.file_type().is_ok_and(|t| t.is_dir()) {
                continue;
            }
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with('.') || name == "node_modules" || name == "target" {
                continue;
            }
            let path = entry.path();
            if guarded(&home, &path) || registered.contains(path.as_path()) {
                continue;
            }
            // The home folder has a `.claude` of its own but is no project.
            if path != home && MARKERS.iter().any(|m| path.join(m).exists()) {
                if listed.insert(path.clone()) {
                    let modified = entry.metadata().and_then(|m| m.modified());
                    found.push((modified.unwrap_or(SystemTime::UNIX_EPOCH), path));
                }
            } else if depth + 1 < MAX_DEPTH && queued.insert(path.clone()) {
                queue.push_back((path, depth + 1));
            }
        }
    }

    let fold = |s: &str| compose_hangul(s).to_lowercase();
    let needle = fold(needle);
    found.retain(|(_, path)| {
        let name = path.file_name().and_then(|n| n.to_str());
        name.is_some_and(|n| fold(n).contains(&needle))
    });
    found.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    found
        .into_iter()
        .filter_map(|(_, path)| suggestion(&path, path.join(".git").exists()))
        .take(MAX_RECOMMENDED)
        .collect()
}

/// The folders whose name starts with the last segment of `typed`, an absolute
/// path. Paths keep the parent as typed.
fn complete(home: &Path, registered: &HashSet<&Path>, typed: &str) -> Vec<FolderSuggestion> {
    let Some((parent, prefix)) = typed.rsplit_once('/') else {
        return Vec::new();
    };
    let parent = PathBuf::from(format!("{parent}/"));
    let Ok(entries) = fs::read_dir(&parent) else {
        return Vec::new();
    };
    let hidden = prefix.starts_with('.');
    let prefix = compose_hangul(prefix).to_lowercase();
    let mut matches: Vec<(String, String)> = entries
        .take(MAX_VISITED)
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let folded = compose_hangul(&name).to_lowercase();
            if (name.starts_with('.') && !hidden) || !folded.starts_with(&prefix) {
                return None;
            }
            // A link to a folder completes like a folder, as in a shell.
            let kind = entry.file_type().ok()?;
            let is_dir = kind.is_dir() || (kind.is_symlink() && entry.path().is_dir());
            is_dir.then_some((folded, name))
        })
        .collect();
    matches.sort();

    // Looking inside a guarded folder would prompt; typing into one is asking.
    let asked = guarded(home, &parent);
    matches
        .into_iter()
        .filter_map(|(_, name)| {
            let path = parent.join(name);
            // Compared by components, so `parent`'s trailing slash is moot.
            let real = fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
            if registered.contains(real.as_path()) {
                return None;
            }
            let git = (asked || !guarded(home, &path)) && path.join(".git").exists();
            suggestion(&path, git)
        })
        .take(MAX_COMPLETIONS)
        .collect()
}

#[cfg(test)]
mod tests {
    use std::fs::File;
    use std::os::unix::fs::symlink;
    use std::time::Duration;

    use tempfile::TempDir;

    use super::*;

    /// A temporary home folder, by its canonical path.
    struct Home {
        _dir: TempDir,
        path: PathBuf,
    }

    impl Home {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let path = fs::canonicalize(dir.path()).unwrap();
            Self { _dir: dir, path }
        }

        fn dir(&self, relative: &str) -> PathBuf {
            let path = self.path.join(relative);
            fs::create_dir_all(&path).unwrap();
            path
        }

        fn project(&self, relative: &str) -> PathBuf {
            let path = self.dir(relative);
            fs::write(path.join("Cargo.toml"), "").unwrap();
            path
        }

        /// Set a folder's modification time, seconds after the epoch.
        fn touched(&self, relative: &str, at: u64) {
            let time = SystemTime::UNIX_EPOCH + Duration::from_secs(at);
            let folder = File::open(self.path.join(relative)).unwrap();
            folder.set_modified(time).unwrap();
        }

        /// Suggested paths relative to this home.
        fn ask(&self, registered: &[PathBuf], query: &str) -> Vec<String> {
            suggest(&self.path, registered, query)
                .into_iter()
                .map(|f| {
                    let path = Path::new(&f.path).strip_prefix(&self.path).unwrap();
                    path.to_str().unwrap().to_owned()
                })
                .collect()
        }

        fn sorted(&self, registered: &[PathBuf], query: &str) -> Vec<String> {
            let mut found = self.ask(registered, query);
            found.sort();
            found
        }
    }

    #[test]
    fn every_marker_makes_a_project() {
        for marker in MARKERS {
            let home = Home::new();
            let path = home.dir("code/app");
            fs::write(path.join(marker), "").unwrap();
            let expected = FolderSuggestion {
                path: path.to_str().unwrap().to_owned(),
                name: "app".into(),
                git: marker == ".git",
            };
            assert_eq!(suggest(&home.path, &[], "  "), [expected], "{marker}");
        }
    }

    #[test]
    fn scans_the_usual_roots_and_the_neighbours_of_projects() {
        let home = Home::new();
        for root in DEFAULT_ROOTS {
            home.project(&format!("{root}/in-{root}"));
        }
        home.project("elsewhere/unrelated");
        home.project("work/neighbour");
        let mine = home.project("work/mine");
        // Asked one name at a time, since only six come back at once.
        for root in DEFAULT_ROOTS {
            let found = home.ask(std::slice::from_ref(&mine), &format!("in-{root}"));
            assert!(found.contains(&format!("{root}/in-{root}")), "{found:?}");
        }
        let ask = |query| home.ask(std::slice::from_ref(&mine), query);
        assert_eq!(ask("neighbour"), ["work/neighbour"]);
        // `unrelated` is near nothing, `mine` is registered already.
        assert_eq!(ask("unrelated"), [""; 0]);
        assert_eq!(ask("mine"), [""; 0]);
    }

    #[test]
    fn newest_first_at_most_six_without_duplicates() {
        let home = Home::new();
        for i in 0..8 {
            home.project(&format!("code/p{i}"));
            home.touched(&format!("code/p{i}"), 1_000 + i);
        }
        // `code` is both a usual root and the parent of a project.
        let mine = home.project("code/mine");
        assert_eq!(
            home.ask(&[mine], ""),
            [
                "code/p7", "code/p6", "code/p5", "code/p4", "code/p3", "code/p2"
            ]
        );
    }

    #[test]
    fn walk_stops_at_depth_projects_hidden_dirs_and_links() {
        let home = Home::new();
        home.project("code/a/b/third");
        home.project("code/a/b/c/fourth");
        home.project("code/outer");
        home.project("code/outer/inner");
        home.project("code/.hidden/x");
        home.project("code/node_modules/x");
        home.project("code/target/x");
        home.project("outside/linked/x");
        symlink(
            home.path.join("outside/linked"),
            home.path.join("code/link"),
        )
        .unwrap();
        assert_eq!(home.sorted(&[], ""), ["code/a/b/third", "code/outer"]);
    }

    #[test]
    fn a_project_that_is_also_a_root_is_still_suggested() {
        let home = Home::new();
        home.project("code/tool");
        let part = home.project("code/tool/part");
        assert_eq!(home.ask(&[part], ""), ["code/tool"]);
    }

    #[test]
    fn a_project_in_home_does_not_reach_guarded_folders() {
        let home = Home::new();
        home.dir(".claude");
        for name in GUARDED {
            home.project(&format!("{name}/secret"));
        }
        home.project("near");
        let mine = home.project("mine");
        assert_eq!(home.ask(&[mine], ""), ["near"]);
    }

    #[test]
    fn walk_is_bounded() {
        let home = Home::new();
        for i in 0..10 {
            home.project(&format!("code/p{i}"));
        }
        assert_eq!(recommend(&home.path, &HashSet::new(), 3, "").len(), 3);
    }

    #[test]
    fn completes_the_last_segment() {
        let home = Home::new();
        home.dir("w/Alpha/.git");
        home.dir("w/alps");
        home.dir("w/beta");
        home.dir("w/.alt");
        home.dir("elsewhere/target-of-link");
        fs::write(home.path.join("w/alfile"), "").unwrap();
        symlink(home.path.join("elsewhere"), home.path.join("w/allink")).unwrap();
        let typed = format!("{}/w/AL", home.path.display());
        assert_eq!(home.ask(&[], &typed), ["w/allink", "w/Alpha", "w/alps"]);
        assert_eq!(
            home.ask(&[], "~/w/"),
            ["w/allink", "w/Alpha", "w/alps", "w/beta"]
        );
        assert_eq!(home.ask(&[], "~/w/."), ["w/.alt"]);
        let found = suggest(&home.path, &[], "~/w/alp");
        let git: Vec<_> = found.iter().map(|f| (f.name.as_str(), f.git)).collect();
        assert_eq!(git, [("Alpha", true), ("alps", false)]);
    }

    #[test]
    fn completion_skips_registered_projects_and_keeps_eight() {
        let home = Home::new();
        for i in 0..10 {
            home.dir(&format!("w/p{i}"));
        }
        let mine = home.path.join("w/p0");
        let found = home.ask(&[mine], "~/w/p");
        assert_eq!(found.len(), 8);
        assert_eq!((found[0].as_str(), found[7].as_str()), ("w/p1", "w/p8"));
    }

    #[test]
    fn guarded_folders_are_not_looked_into_unless_typed() {
        let home = Home::new();
        home.dir("Music/.git");
        home.dir("Music/notes/.git");
        assert!(!suggest(&home.path, &[], "~/Mus")[0].git);
        assert!(suggest(&home.path, &[], "~/Music/")[0].git);
    }

    #[test]
    fn plain_text_searches_project_names() {
        let home = Home::new();
        home.project("Documents/My-App");
        home.project("code/other");
        assert_eq!(home.ask(&[], "app "), ["Documents/My-App"]);
    }

    #[test]
    fn nothing_for_a_missing_parent_or_unknown_name() {
        let home = Home::new();
        home.project("code/app");
        assert_eq!(home.ask(&[], "~/nowhere/"), [""; 0]);
        for query in ["zz", "~", "code/app", "./code"] {
            assert_eq!(home.ask(&[], query), [""; 0], "{query}");
        }
    }
}
