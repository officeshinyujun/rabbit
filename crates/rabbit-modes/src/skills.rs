//! Skill discovery across user, project and installed-plugin locations.
//!
//! Only `name`, `description`, source, the manual-only flag and the canonical
//! path are returned. Skill bodies are never read into the result. Broken
//! skills are skipped and listed in [`Discovery::skipped`] instead of failing
//! the whole scan.

use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde_json::Value as Json;

use crate::frontmatter;

/// Skill names that belong to modes and never appear in the skill list.
const MODE_NAMES: [&str; 2] = ["tweak", "deck"];

/// Where a skill was found.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SkillSource {
    /// `<home>/.claude/skills/*/SKILL.md`.
    User,
    /// `<project>/.claude/skills/*/SKILL.md`.
    Project,
    /// A skill shipped by an installed plugin, identified by the plugin name.
    Plugin(String),
}

/// One discovered skill. The body is deliberately not included.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillInfo {
    /// Frontmatter `name`, or the directory name when that is missing.
    pub name: String,
    /// Frontmatter `description`.
    pub description: String,
    /// Where the skill was found.
    pub source: SkillSource,
    /// True when `disable-model-invocation` is set (manual-only skill).
    pub manual_only: bool,
    /// Canonical path of the `SKILL.md` (symlinks resolved).
    pub path: PathBuf,
}

/// A skill or location that was skipped, with the reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkipReport {
    /// The path that could not be used.
    pub path: PathBuf,
    /// Where the path was being scanned.
    pub source: SkillSource,
    /// Why it was skipped.
    pub reason: String,
}

/// The result of a discovery pass.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Discovery {
    /// Valid skills, sorted by source, then name.
    pub skills: Vec<SkillInfo>,
    /// Skipped skills and locations. Never fatal.
    pub skipped: Vec<SkipReport>,
}

/// Discovers skills for a home directory and an optional project.
///
/// Sources scanned:
/// - `<home>/.claude/skills/*/SKILL.md`
/// - `<project>/.claude/skills/*/SKILL.md` when `project` is given
/// - each plugin in `<home>/.claude/plugins/installed_plugins.json`. Its skill
///   directories come from `<installPath>/.claude-plugin/plugin.json`
///   (`skills` field, default `./skills/`).
///
/// Symlinks are followed. Hidden entries are ignored. `tweak` and `deck` are
/// excluded. A skill that appears under the same canonical path twice is listed
/// once, under the earliest source.
pub fn discover_skills(home: &Path, project: Option<&Path>) -> Discovery {
    let mut out = Discovery::default();
    let mut seen: HashSet<PathBuf> = HashSet::new();

    scan_root(
        &home.join(".claude").join("skills"),
        &SkillSource::User,
        false,
        &mut out,
        &mut seen,
    );
    if let Some(project) = project {
        scan_root(
            &project.join(".claude").join("skills"),
            &SkillSource::Project,
            false,
            &mut out,
            &mut seen,
        );
    }
    for plugin in installed_plugins(home, project, &mut out) {
        scan_plugin(&plugin, &mut out, &mut seen);
    }

    out.skills
        .sort_by(|a, b| (&a.source, &a.name, &a.path).cmp(&(&b.source, &b.name, &b.path)));
    out
}

/// One installed plugin entry that applies to the current project.
struct PluginInstall {
    source: SkillSource,
    install_path: PathBuf,
}

fn installed_plugins(home: &Path, project: Option<&Path>, out: &mut Discovery) -> Vec<PluginInstall> {
    let manifest = home.join(".claude").join("plugins").join("installed_plugins.json");
    let text = match fs::read_to_string(&manifest) {
        Ok(t) => t,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Vec::new(),
        Err(e) => {
            out.skipped.push(SkipReport {
                path: manifest,
                source: SkillSource::User,
                reason: format!("cannot read plugin manifest: {e}"),
            });
            return Vec::new();
        }
    };
    let json: Json = match serde_json::from_str(&text) {
        Ok(j) => j,
        Err(e) => {
            out.skipped.push(SkipReport {
                path: manifest,
                source: SkillSource::User,
                reason: format!("plugin manifest is not valid JSON: {e}"),
            });
            return Vec::new();
        }
    };
    let Some(plugins) = json.get("plugins").and_then(Json::as_object) else {
        return Vec::new();
    };

    let mut installs = Vec::new();
    for (key, entries) in plugins {
        let plugin_name = key.split('@').next().unwrap_or(key).to_owned();
        let Some(entries) = entries.as_array() else { continue };
        for entry in entries {
            let scope = entry.get("scope").and_then(Json::as_str).unwrap_or("user");
            if scope != "user" {
                // Project-scoped installs only apply inside that project.
                let applies = match (project, entry.get("projectPath").and_then(Json::as_str)) {
                    (Some(p), Some(pp)) => p.starts_with(pp),
                    _ => false,
                };
                if !applies {
                    continue;
                }
            }
            let Some(install_path) = entry.get("installPath").and_then(Json::as_str) else {
                continue;
            };
            installs.push(PluginInstall {
                source: SkillSource::Plugin(plugin_name.clone()),
                install_path: PathBuf::from(install_path),
            });
        }
    }
    installs.sort_by(|a, b| a.install_path.cmp(&b.install_path));
    installs
}

fn scan_plugin(plugin: &PluginInstall, out: &mut Discovery, seen: &mut HashSet<PathBuf>) {
    let root = &plugin.install_path;
    if !root.is_dir() {
        out.skipped.push(SkipReport {
            path: root.clone(),
            source: plugin.source.clone(),
            reason: "plugin install path is missing".to_owned(),
        });
        return;
    }

    let manifest_path = root.join(".claude-plugin").join("plugin.json");
    let manifest: Option<Json> = match fs::read_to_string(&manifest_path) {
        Ok(text) => match serde_json::from_str(&text) {
            Ok(j) => Some(j),
            Err(e) => {
                out.skipped.push(SkipReport {
                    path: manifest_path,
                    source: plugin.source.clone(),
                    reason: format!("plugin.json is not valid JSON, using default skills dir: {e}"),
                });
                None
            }
        },
        Err(_) => None,
    };

    let dirs: Vec<String> = match manifest.as_ref().and_then(|m| m.get("skills")) {
        Some(Json::String(s)) => vec![s.clone()],
        Some(Json::Array(items)) => items
            .iter()
            .filter_map(|v| v.as_str().map(str::to_owned))
            .collect(),
        _ => vec!["./skills/".to_owned()],
    };

    for rel in dirs {
        scan_root(&root.join(rel), &plugin.source, true, out, seen);
    }
}

/// Scans one skills root.
///
/// `direct` is set for plugin manifest entries that may point straight at one
/// skill directory. If the root itself holds a `SKILL.md`, it is treated as a
/// single skill. Otherwise each child directory is checked.
fn scan_root(
    root: &Path,
    source: &SkillSource,
    direct: bool,
    out: &mut Discovery,
    seen: &mut HashSet<PathBuf>,
) {
    if direct && has_skill_file(root) {
        let dir_name = root
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        add_skill(root, &dir_name, source, out, seen);
        return;
    }

    let entries = match fs::read_dir(root) {
        Ok(e) => e,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return,
        Err(e) => {
            out.skipped.push(SkipReport {
                path: root.to_path_buf(),
                source: source.clone(),
                reason: format!("cannot read skills dir: {e}"),
            });
            return;
        }
    };

    for entry in entries.flatten() {
        let file_name = entry.file_name().to_string_lossy().into_owned();
        if file_name.starts_with('.') {
            continue;
        }
        let candidate = entry.path();
        match fs::metadata(&candidate) {
            Ok(m) if m.is_dir() => {}
            Ok(_) => continue,
            Err(e) => {
                out.skipped.push(SkipReport {
                    path: candidate,
                    source: source.clone(),
                    reason: format!("cannot follow entry: {e}"),
                });
                continue;
            }
        }
        if has_skill_file(&candidate) {
            add_skill(&candidate, &file_name, source, out, seen);
        }
    }
}

/// True when `dir/SKILL.md` exists as a file, a symlink (even a dangling one).
fn has_skill_file(dir: &Path) -> bool {
    dir.join("SKILL.md").symlink_metadata().is_ok()
}

fn add_skill(
    dir: &Path,
    dir_name: &str,
    source: &SkillSource,
    out: &mut Discovery,
    seen: &mut HashSet<PathBuf>,
) {
    match load_skill(dir, dir_name) {
        Ok(info) => {
            if MODE_NAMES.contains(&info.name.as_str()) {
                return;
            }
            if !seen.insert(info.path.clone()) {
                return;
            }
            // Plugin skills are invoked as `/plugin:skill`, so the name carries the prefix.
            let name = match source {
                SkillSource::Plugin(plugin) => format!("{plugin}:{}", info.name),
                _ => info.name,
            };
            out.skills.push(SkillInfo {
                name,
                source: source.clone(),
                description: info.description,
                manual_only: info.manual_only,
                path: info.path,
            });
        }
        Err(reason) => out.skipped.push(SkipReport {
            path: dir.join("SKILL.md"),
            source: source.clone(),
            reason,
        }),
    }
}

/// Reads one skill's frontmatter. The body is read only to validate the file.
fn load_skill(dir: &Path, dir_name: &str) -> Result<SkillInfo, String> {
    let expected = dir.join("SKILL.md");
    let path = fs::canonicalize(&expected).map_err(|e| format!("cannot resolve SKILL.md: {e}"))?;
    let bytes = fs::read(&path).map_err(|e| format!("cannot read SKILL.md: {e}"))?;
    let text = std::str::from_utf8(&bytes).map_err(|e| format!("SKILL.md is not UTF-8: {e}"))?;
    let split = frontmatter::split(text)?;
    let yaml = split
        .yaml
        .ok_or_else(|| "SKILL.md has no frontmatter".to_owned())?;
    let front = frontmatter::parse_front(yaml)?;
    let description = front
        .description
        .filter(|d| !d.trim().is_empty())
        .ok_or_else(|| "frontmatter has no description".to_owned())?;
    let name = front
        .name
        .filter(|n| !n.trim().is_empty())
        .unwrap_or_else(|| dir_name.to_owned());
    Ok(SkillInfo {
        name,
        description,
        source: SkillSource::User,
        manual_only: front.manual_only,
        path,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn skill(root: &Path, dir: &str, body: &str) {
        let d = root.join(dir);
        fs::create_dir_all(&d).unwrap();
        fs::write(d.join("SKILL.md"), body).unwrap();
    }

    fn fm(name: &str, extra: &str) -> String {
        format!("---\nname: {name}\ndescription: \"desc of {name}\"\n{extra}---\nbody\n")
    }

    #[test]
    fn user_and_project_skills_with_manual_flag() {
        let home = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        skill(&home.path().join(".claude/skills"), "alpha", &fm("alpha", ""));
        skill(
            &home.path().join(".claude/skills"),
            "beta",
            &fm("beta", "disable-model-invocation: true\n"),
        );
        skill(&project.path().join(".claude/skills"), "gamma", &fm("gamma", ""));

        let d = discover_skills(home.path(), Some(project.path()));
        assert!(d.skipped.is_empty(), "{:?}", d.skipped);
        let names: Vec<_> = d.skills.iter().map(|s| (s.name.as_str(), &s.source)).collect();
        assert_eq!(
            names,
            vec![
                ("alpha", &SkillSource::User),
                ("beta", &SkillSource::User),
                ("gamma", &SkillSource::Project),
            ]
        );
        assert!(!d.skills[0].manual_only);
        assert!(d.skills[1].manual_only);
        assert_eq!(d.skills[0].description, "desc of alpha");
    }

    #[test]
    fn excludes_modes_and_broken_skills_are_reported() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().join(".claude/skills");
        skill(&root, "tweak", &fm("tweak", ""));
        skill(&root, "deck", &fm("deck", ""));
        skill(&root, "ok", &fm("ok", ""));
        skill(&root, "nodesc", "---\nname: nodesc\n---\nx\n");
        skill(&root, "nofm", "no frontmatter here\n");
        skill(&root, "badyaml", "---\nname: [unclosed\n---\nx\n");
        fs::create_dir_all(root.join("emptydir")).unwrap();
        fs::create_dir_all(root.join(".trash")).unwrap();

        let d = discover_skills(home.path(), None);
        let names: Vec<_> = d.skills.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, vec!["ok"]);
        assert_eq!(d.skipped.len(), 3, "{:?}", d.skipped);
    }

    #[test]
    fn name_falls_back_to_directory_name() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().join(".claude/skills");
        skill(&root, "dirname", "---\ndescription: d\n---\nx\n");
        let d = discover_skills(home.path(), None);
        assert_eq!(d.skills[0].name, "dirname");
    }

    #[test]
    fn follows_symlinked_skill_directories() {
        let home = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        skill(elsewhere.path(), "real", &fm("linked", ""));
        let root = home.path().join(".claude/skills");
        fs::create_dir_all(&root).unwrap();
        std::os::unix::fs::symlink(elsewhere.path().join("real"), root.join("linked")).unwrap();
        std::os::unix::fs::symlink(elsewhere.path().join("missing"), root.join("dangling")).unwrap();

        let d = discover_skills(home.path(), None);
        assert_eq!(d.skills.len(), 1);
        assert_eq!(
            d.skills[0].path,
            fs::canonicalize(elsewhere.path().join("real/SKILL.md")).unwrap()
        );
    }

    #[test]
    fn plugin_skills_use_manifest_and_scope() {
        let home = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        let plugins = home.path().join(".claude/plugins");
        let install = plugins.join("cache/mkt/pluga/1.0");
        fs::create_dir_all(install.join(".claude-plugin")).unwrap();
        fs::write(
            install.join(".claude-plugin/plugin.json"),
            r#"{"name":"pluga","skills":"./.claude/skills/"}"#,
        )
        .unwrap();
        skill(&install.join(".claude/skills"), "p1", &fm("p1", ""));
        skill(&install.join(".claude/skills"), "tweak", &fm("tweak", ""));

        let other = plugins.join("cache/mkt/plugb/2.0");
        fs::create_dir_all(&other).unwrap();
        skill(&other.join("skills"), "p2", &fm("p2", ""));

        let proj_install = plugins.join("cache/mkt/plugc/3.0");
        skill(&proj_install.join("skills"), "p3", &fm("p3", ""));

        fs::write(
            plugins.join("installed_plugins.json"),
            serde_json::json!({
                "version": 2,
                "plugins": {
                    "pluga@mkt": [{"scope": "user", "installPath": install}],
                    "plugb@mkt": [{"scope": "user", "installPath": other}],
                    "plugc@mkt": [{"scope": "project", "projectPath": project.path(), "installPath": proj_install}],
                    "gone@mkt": [{"scope": "user", "installPath": plugins.join("cache/nope")}]
                }
            })
            .to_string(),
        )
        .unwrap();

        let d = discover_skills(home.path(), None);
        let names: Vec<_> = d.skills.iter().map(|s| (s.name.as_str(), s.source.clone())).collect();
        assert_eq!(
            names,
            vec![
                ("pluga:p1", SkillSource::Plugin("pluga".into())),
                ("plugb:p2", SkillSource::Plugin("plugb".into())),
            ]
        );
        assert_eq!(d.skipped.len(), 1);

        let d = discover_skills(home.path(), Some(project.path()));
        assert!(d.skills.iter().any(|s| s.name == "plugc:p3"));
    }

    #[test]
    fn missing_home_is_empty_not_error() {
        let home = tempfile::tempdir().unwrap();
        let d = discover_skills(&home.path().join("nope"), None);
        assert_eq!(d, Discovery::default());
    }
}
