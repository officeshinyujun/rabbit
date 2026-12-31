//! The design-first stage (FR-22..25): mockup, approval, implementation.
//!
//! While a mockup is pending the adapter's write gate keeps file edits inside
//! `.rabbit/mockups/<session>/`. PNG previews found there are copied into the
//! data dir, so every version stays viewable.

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::time::UNIX_EPOCH;

use rabbit_protocol::*;
use serde_json::Value;

use crate::app::{App, fail};
use crate::attachments;
use crate::auth::random_hex;
use crate::store::SeenFile;

/// The tool served by `rabbitd design-gate`.
pub const GATE_TOOL: &str = "mcp__rabbit__design_gate";
const EDIT_TOOLS: [&str; 4] = ["Edit", "Write", "MultiEdit", "NotebookEdit"];
const MAX_PREVIEW: u64 = 16 * 1024 * 1024;
const MAX_SIDECAR: u64 = 4096;

/// Used unless the project has `.rabbit/screens` (one glob per line).
const DEFAULT_SCREENS: [&str; 11] = [
    "**/ui/**",
    "**/views/**",
    "**/screens/**",
    "**/components/**",
    "**/*.tsx",
    "**/*.jsx",
    "**/*.vue",
    "**/*.svelte",
    "**/*.css",
    "**/*.scss",
    "**/*.html",
];

pub fn mockup_dir(session: &SessionId) -> PathBuf {
    Path::new(".rabbit/mockups").join(&session.0)
}

pub fn gated(phase: DesignPhase) -> bool {
    matches!(phase, DesignPhase::Mockup | DesignPhase::AwaitingApproval)
}

/// What the agent is told when the stage turns on.
pub fn instructions(dir: &Path) -> String {
    let dir = dir.display();
    format!(
        "디자인 단계(시안)다. 화면 시안을 Figma에 그리고 PNG 미리보기를 `{dir}/`에 내보내라. \
         방향이 다른 시안이 여럿이면 PNG를 하나씩 내보내라. \
         PNG마다 같은 이름의 파일을 함께 써라(`home.png`라면): `home.url`에 Figma 노드 링크, \
         `home.caption`에 그 시안을 구별하는 짧은 제목 한 줄, \
         `home.notes`에 주인에게 알릴 점을 한 줄에 하나씩. \
         그다음 턴을 끝내고 주인의 승인을 기다려라. 승인 전에는 그 폴더 밖의 파일을 고치지 마라."
    )
}

fn skip_reason(value: &str) -> Option<SkipReason> {
    serde_json::from_value(Value::String(value.into())).ok()
}

fn skip_label(reason: SkipReason) -> &'static str {
    match reason {
        SkipReason::OwnerAsked => "주인이 건너뛰라고 했다",
        SkipReason::NoVisibleChange => "화면에 보이는 변화가 없다",
        SkipReason::SpecifiedValue => "값이 정해진 수정",
        SkipReason::MatchesExistingDesign => "기존 디자인에 맞추는 수정",
        SkipReason::Urgent => "급한 수정",
    }
}

/// `*` matches within one path segment, `**` any number of segments.
fn glob(pattern: &str, path: &str) -> bool {
    fn segment(pattern: &[u8], name: &[u8]) -> bool {
        match pattern.split_first() {
            None => name.is_empty(),
            Some((b'*', rest)) => (0..=name.len()).any(|i| segment(rest, &name[i..])),
            Some((c, rest)) => name.first() == Some(c) && segment(rest, &name[1..]),
        }
    }
    fn walk(pattern: &[&str], path: &[&str]) -> bool {
        match pattern.split_first() {
            None => path.is_empty(),
            Some((&"**", rest)) => (0..=path.len()).any(|i| walk(rest, &path[i..])),
            Some((first, rest)) => path.split_first().is_some_and(|(name, tail)| {
                segment(first.as_bytes(), name.as_bytes()) && walk(rest, tail)
            }),
        }
    }
    walk(
        &pattern.split('/').collect::<Vec<_>>(),
        &path.split('/').collect::<Vec<_>>(),
    )
}

/// Apply `..` and symlinks, so another spelling of a path does not slip past a
/// pattern. The tail need not exist yet.
fn resolve(path: &Path) -> PathBuf {
    let mut resolved = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                resolved.pop();
            }
            other => {
                resolved.push(other);
                if let Ok(real) = resolved.canonicalize() {
                    resolved = real;
                }
            }
        }
    }
    resolved
}

/// Does this tool call edit one of the project's screen files?
pub fn edits_screen(project: &Path, tool: &str, input: &Value) -> bool {
    if !EDIT_TOOLS.contains(&tool) {
        return false;
    }
    let Some(target) = input["file_path"]
        .as_str()
        .or_else(|| input["notebook_path"].as_str())
    else {
        return false;
    };
    let target = resolve(&project.join(target));
    let Some(relative) = target
        .strip_prefix(resolve(project))
        .ok()
        .and_then(Path::to_str)
    else {
        return false;
    };
    // Our own folder: mockups may well be HTML.
    if relative.starts_with(".rabbit/") {
        return false;
    }
    match fs::read_to_string(project.join(".rabbit/screens")) {
        Ok(text) => text
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty() && !l.starts_with('#'))
            .any(|pattern| glob(pattern, relative)),
        Err(_) => DEFAULT_SCREENS.iter().any(|p| glob(p, relative)),
    }
}

fn git(project: &Path, args: &[&str]) -> Option<String> {
    let output = Command::new("git")
        .arg("--no-optional-locks")
        .args(args)
        .current_dir(project)
        .output()
        .ok()
        .filter(|o| o.status.success())?;
    Some(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// The working tree's changes, detailed enough to notice further edits.
pub struct WorkTree {
    head: String,
    changed: BTreeMap<String, (String, u64, u128)>,
}

fn stamp(path: &Path) -> (u64, u128) {
    fs::symlink_metadata(path).map_or((0, 0), |m| {
        let modified = m.modified().ok();
        let nanos = modified.and_then(|t| t.duration_since(UNIX_EPOCH).ok());
        (m.len(), nanos.map_or(0, |d| d.as_nanos()))
    })
}

impl WorkTree {
    /// `None` outside a git repository.
    pub fn read(project: &Path) -> Option<Self> {
        let top = git(project, &["rev-parse", "--show-toplevel"])?;
        let top = PathBuf::from(top.trim_end_matches('\n'));
        let status = git(
            project,
            &[
                "status",
                "--porcelain",
                "-z",
                "--no-renames",
                "--untracked-files=all",
                "--",
                ".",
            ],
        )?;
        let changed = status
            .split_terminator('\0')
            .filter_map(|entry| Some((entry.get(3..)?, entry.get(..2)?)))
            .filter(|(path, _)| !path.split('/').any(|part| part == ".rabbit"))
            .map(|(path, state)| {
                let (len, modified) = stamp(&top.join(path));
                (path.to_owned(), (state.to_owned(), len, modified))
            })
            .collect();
        Some(Self {
            head: git(project, &["rev-parse", "HEAD"]).unwrap_or_default(),
            changed,
        })
    }

    /// Paths that differ between two readings, commits included.
    pub fn changes_since(&self, before: &Self, project: &Path) -> Vec<String> {
        let mut paths: Vec<String> = self
            .changed
            .iter()
            .filter(|(path, state)| before.changed.get(*path) != Some(state))
            .map(|(path, _)| path.clone())
            .chain(
                before
                    .changed
                    .keys()
                    .filter(|path| !self.changed.contains_key(*path))
                    .cloned(),
            )
            .collect();
        if self.head != before.head && !before.head.is_empty() {
            let range = [before.head.trim(), self.head.trim()];
            let names = git(project, &["diff", "--name-only", "-z", range[0], range[1]]);
            let names = names.unwrap_or_default();
            paths.extend(names.split_terminator('\0').map(str::to_owned));
        }
        paths.sort();
        paths.dedup();
        paths
    }
}

/// Create the folder and keep it out of git without touching tracked files.
fn prepare_folder(project: &Path, dir: &Path) {
    if let Err(error) = fs::create_dir_all(project.join(dir)) {
        crate::log(format_args!("cannot create the mockup folder: {error}"));
    }
    let Some(exclude) = git(project, &["rev-parse", "--git-path", "info/exclude"]) else {
        return;
    };
    let exclude = project.join(exclude.trim_end_matches('\n'));
    let text = fs::read_to_string(&exclude).unwrap_or_default();
    if text.lines().any(|line| line == ".rabbit/mockups/") {
        return;
    }
    let gap = if text.is_empty() || text.ends_with('\n') {
        ""
    } else {
        "\n"
    };
    let written = exclude
        .parent()
        .map_or(Ok(()), fs::create_dir_all)
        .and_then(|()| fs::write(&exclude, format!("{text}{gap}.rabbit/mockups/\n")));
    if let Err(error) = written {
        crate::log(format_args!("cannot update git exclude: {error}"));
    }
}

/// A regular PNG file of reasonable size; symlinks are not followed.
fn read_png(path: &Path) -> Option<Vec<u8>> {
    let metadata = fs::symlink_metadata(path).ok()?;
    if !metadata.is_file() || metadata.len() > MAX_PREVIEW {
        return None;
    }
    let mut bytes = Vec::new();
    fs::File::open(path)
        .ok()?
        .take(MAX_PREVIEW)
        .read_to_end(&mut bytes)
        .ok()?;
    bytes.starts_with(b"\x89PNG\r\n\x1a\n").then_some(bytes)
}

/// Width and height from the PNG header.
fn png_size(bytes: &[u8]) -> Option<ImageSize> {
    let field = |at: usize| {
        let bytes = bytes.get(at..at + 4)?.try_into().ok()?;
        Some(u32::from_be_bytes(bytes))
    };
    (bytes.get(12..16)? == b"IHDR").then_some(())?;
    Some(ImageSize {
        width: field(16)?,
        height: field(20)?,
    })
}

/// The non-empty lines of the file next to `png`; symlinks are not followed.
fn sidecar(png: &Path, extension: &str) -> Vec<String> {
    let path = png.with_extension(extension);
    if !fs::symlink_metadata(&path).is_ok_and(|m| m.is_file()) {
        return Vec::new();
    }
    let mut bytes = Vec::new();
    let read = fs::File::open(path).and_then(|f| f.take(MAX_SIDECAR).read_to_end(&mut bytes));
    if read.is_err() {
        return Vec::new();
    }
    String::from_utf8_lossy(&bytes)
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect()
}

fn figma_url(png: &Path) -> Option<String> {
    let lines = sidecar(png, "url");
    let url = lines.first()?.split_whitespace().next()?;
    ["https://www.figma.com/", "https://figma.com/"]
        .iter()
        .any(|prefix| url.starts_with(prefix))
        .then(|| url.to_owned())
}

/// Take what the sidecars say now; a missing one changes nothing.
fn describe(mockup: &mut Mockup, png: &Path) {
    if let Some(url) = figma_url(png) {
        mockup.figma_url = Some(url);
    }
    if let Some(caption) = sidecar(png, "caption").into_iter().next() {
        mockup.caption = Some(caption);
    }
    let notes = sidecar(png, "notes");
    if !notes.is_empty() {
        mockup.notes = notes;
    }
}

/// Where the mockups not yet answered with a change request begin.
fn unanswered(mockups: &[Mockup]) -> usize {
    mockups
        .iter()
        .rposition(|m| m.feedback.is_some())
        .map_or(0, |i| i + 1)
}

/// The mockups under review: the unanswered ones, else all of them.
fn under_review(mockups: &[Mockup]) -> &[Mockup] {
    match &mockups[unanswered(mockups)..] {
        [] => mockups,
        round => round,
    }
}

/// How the agent is told which one was picked.
fn picked(mockups: &[Mockup], chosen: &str) -> Option<String> {
    let round = under_review(mockups);
    let i = round.iter().position(|m| m.preview_url == chosen)?;
    let mockup = &round[i];
    let letter = char::from(b'A' + (i % 26) as u8);
    let mut text = format!(" 주인이 고른 시안은 {letter} `{}`", mockup.file_name);
    if let Some(caption) = &mockup.caption {
        text += &format!(" ({caption})");
    }
    text += "이다.";
    if let Some(url) = &mockup.figma_url {
        text += &format!(" Figma: {url}");
    }
    Some(text)
}

impl App {
    fn project_path(&self, i: usize) -> Option<PathBuf> {
        self.project(&self.sessions[i].row.summary.project_id)
            .map(|p| PathBuf::from(&p.path))
    }

    /// A file edit inside the mockup folder while the gate is on.
    pub fn edits_mockup(&self, i: usize, tool: &str, input: &Value) -> bool {
        let (Some(project), Some(dir)) = (self.project_path(i), self.gate_dir(i)) else {
            return false;
        };
        let target = input["file_path"]
            .as_str()
            .or_else(|| input["notebook_path"].as_str());
        EDIT_TOOLS.contains(&tool)
            && target.is_some_and(|t| {
                let path = project.join(t);
                path.starts_with(project.join(dir))
                    && !path.components().any(|c| c.as_os_str() == "..")
            })
    }

    /// The folder edits are confined to right now.
    pub fn gate_dir(&self, i: usize) -> Option<PathBuf> {
        let state = &self.sessions[i];
        gated(state.row.summary.design.phase).then(|| mockup_dir(&state.row.summary.id))
    }

    fn apply_gate(&self, i: usize) {
        if let Some(proc) = &self.sessions[i].proc {
            proc.handle.set_write_gate(self.gate_dir(i));
        }
    }

    /// Remember the tree as it is, to report what a mockup turn changed.
    pub fn take_baseline(&mut self, i: usize) {
        let tree = self
            .gate_dir(i)
            .and(self.project_path(i))
            .and_then(|path| WorkTree::read(&path));
        self.sessions[i].baseline = tree;
    }

    /// Enter the mockup phase unless already there.
    pub fn enter_stage(&mut self, i: usize, trigger: DesignTrigger) {
        let Some(project) = self.project_path(i) else {
            return;
        };
        let state = &mut self.sessions[i];
        if gated(state.row.summary.design.phase) {
            return;
        }
        state.row.summary.design = DesignStage {
            phase: DesignPhase::Mockup,
            trigger: Some(trigger),
            ..DesignStage::default()
        };
        state.row.stage_files.clear();
        prepare_folder(&project, &mockup_dir(&state.row.summary.id));
        self.check_figma(i);
        self.apply_gate(i);
        if self.sessions[i].active.is_some() {
            self.take_baseline(i);
        }
        self.changed(i);
    }

    /// The mockups are drawn in Figma; say so when it is not connected.
    pub fn check_figma(&mut self, i: usize) {
        let state = &mut self.sessions[i];
        let design = &mut state.row.summary.design;
        design.problem =
            (gated(design.phase) && state.figma == Some(false)).then(|| StageProblem {
                code: StageProblemCode::FigmaNotConnected,
                message: "Figma가 연결되어 있지 않습니다. claude에서 Figma MCP를 연결하세요".into(),
            });
    }

    /// The agent called `design_gate`.
    pub fn agent_declared(&mut self, i: usize, input: &Value) {
        self.enter_stage(i, DesignTrigger::AgentDeclared);
        if let Some(reason) = input["skip_reason"].as_str().and_then(skip_reason) {
            self.sessions[i].row.summary.design.skip_requested = Some(reason);
            self.changed(i);
        }
    }

    /// Copy new or rewritten previews and list them. True when something changed.
    pub fn scan_mockups(&mut self, i: usize) -> bool {
        if !gated(self.sessions[i].row.summary.design.phase) {
            return false;
        }
        let Some(project) = self.project_path(i) else {
            return false;
        };
        let session = self.sessions[i].id();
        let folder = project.join(mockup_dir(&session));
        let Ok(entries) = fs::read_dir(&folder) else {
            return false;
        };
        let mut files: Vec<_> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("png")))
            .map(|p| (stamp(&p), p))
            .collect();
        files.sort_by_key(|((_, modified), path)| (*modified, path.clone()));

        let mut changed = false;
        for ((len, modified), path) in files {
            let Some(file) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            let seen = SeenFile {
                file: file.to_owned(),
                len,
                modified: modified.to_string(),
            };
            if self.sessions[i].row.seen.contains(&seen) {
                continue;
            }
            let Some(bytes) = read_png(&path) else {
                continue;
            };
            let size = png_size(&bytes);
            let name = format!("{}.png", random_hex(8));
            let target = self.config.data_dir.join("mockups").join(&session.0);
            let copied =
                fs::create_dir_all(&target).and_then(|()| fs::write(target.join(&name), bytes));
            if let Err(error) = copied {
                crate::log(format_args!("cannot keep a mockup preview: {error}"));
                continue;
            }
            let row = &mut self.sessions[i].row;
            row.seen.retain(|s| s.file != seen.file);
            row.seen.push(seen);
            row.stage_files.push(file.to_owned());
            let mockups = &mut row.summary.design.mockups;
            mockups.push(Mockup {
                version: mockups.len() as u32 + 1,
                preview_url: format!("/mockups/{session}/{name}"),
                file_name: file.to_owned(),
                size,
                ..Mockup::default()
            });
            changed = true;
        }
        // Sidecars may be written after their image. Versions already answered,
        // or drawn over by a newer file of the same name, keep what they had.
        let row = &mut self.sessions[i].row;
        let start = unanswered(&row.summary.design.mockups);
        let mockups = row.summary.design.mockups.iter_mut().zip(&row.stage_files);
        let mut newer = HashSet::new();
        for (mockup, file) in mockups.skip(start).rev() {
            if newer.insert(file) {
                let before = mockup.clone();
                describe(mockup, &folder.join(file));
                changed |= *mockup != before;
            }
        }
        changed
    }

    /// Post-turn checks: new previews, edits outside the folder, approval card.
    pub fn design_turn_end(&mut self, i: usize, mockups_before: usize) {
        let baseline = self.sessions[i].baseline.take();
        if !gated(self.sessions[i].row.summary.design.phase) {
            return;
        }
        self.scan_mockups(i);
        if let (Some(before), Some(project)) = (baseline, self.project_path(i))
            && let Some(after) = WorkTree::read(&project)
        {
            let violations = &mut self.sessions[i].row.summary.design.violations;
            violations.extend(after.changes_since(&before, &project));
            violations.sort();
            violations.dedup();
        }
        let design = &mut self.sessions[i].row.summary.design;
        if design.mockups.len() > mockups_before || design.skip_requested.is_some() {
            design.phase = DesignPhase::AwaitingApproval;
        }
    }

    pub fn start_design(&mut self, session: &SessionId) -> Result<Reply, ProtocolError> {
        let i = self.find(session)?;
        let harness = self.sessions[i].row.summary.harness;
        // Without a write gate the stage could not keep the sources untouched.
        if self
            .harness_info(harness)
            .is_none_or(|h| !h.capabilities.design_gate)
        {
            return Err(fail(
                ErrorCode::BadRequest,
                "this agent has no design stage",
            ));
        }
        if !gated(self.sessions[i].row.summary.design.phase) {
            let notice = instructions(&mockup_dir(session));
            self.sessions[i].row.notice = Some(format!("[rabbit] {notice}"));
            self.enter_stage(i, DesignTrigger::Owner);
        }
        Ok(Reply::Ok)
    }

    pub fn decide_design(
        &mut self,
        session: &SessionId,
        decision: DesignDecision,
        images: &[String],
    ) -> Result<Reply, ProtocolError> {
        let i = self.find(session)?;
        if !images.is_empty() && !matches!(decision, DesignDecision::RequestChanges { .. }) {
            return Err(fail(
                ErrorCode::BadRequest,
                "images go with a change request only",
            ));
        }
        let images = attachments::resolve(&self.config.data_dir, session, images)?;
        // A preview written a moment ago counts as newer than what was seen.
        if self.scan_mockups(i) {
            self.changed(i);
        }
        let state = &mut self.sessions[i];
        let design = &mut state.row.summary.design;
        match design.phase {
            DesignPhase::None => {
                return Err(fail(ErrorCode::BadRequest, "no design stage is open"));
            }
            DesignPhase::Implementing => {
                return Err(fail(ErrorCode::AlreadyResolved, "already decided"));
            }
            DesignPhase::Mockup | DesignPhase::AwaitingApproval => {}
        }
        let reviewable = !design.mockups.is_empty()
            && (design.phase == DesignPhase::AwaitingApproval || state.active.is_none());
        if let DesignDecision::Approve { mockup, .. } = &decision
            && design
                .mockups
                .last()
                .is_some_and(|m| m.preview_url != *mockup)
        {
            return Err(fail(
                ErrorCode::BadRequest,
                "a newer mockup exists; review it before approving",
            ));
        }
        if !reviewable && !matches!(decision, DesignDecision::Skip { .. }) {
            return Err(fail(
                ErrorCode::BadRequest,
                "there is no mockup to review yet",
            ));
        }
        let message = match decision {
            DesignDecision::Approve { chosen, .. } => {
                let choice = match chosen {
                    Some(url) => picked(&design.mockups, &url).ok_or_else(|| {
                        fail(ErrorCode::BadRequest, "that mockup is not under review")
                    })?,
                    None => String::new(),
                };
                design.phase = DesignPhase::Implementing;
                format!("[rabbit] 시안이 승인되었다. 구현을 시작해도 된다.{choice}")
            }
            DesignDecision::Skip { reason } => {
                design.phase = DesignPhase::Implementing;
                format!(
                    "[rabbit] 시안을 건너뛴다(사유: {}). 구현을 시작해도 된다.",
                    skip_label(reason)
                )
            }
            DesignDecision::RequestChanges { feedback } => {
                if feedback.trim().is_empty() && images.is_empty() {
                    return Err(fail(ErrorCode::BadRequest, "say what to change"));
                }
                design.phase = DesignPhase::Mockup;
                design.skip_requested = None;
                if let Some(last) = design.mockups.last_mut() {
                    last.feedback = Some(feedback.clone());
                }
                feedback
            }
        };
        design.problem = None;
        state.row.notice = None;
        state.held = false;
        self.check_figma(i);
        self.apply_gate(i);
        // Also the timeline record of the decision.
        self.queue_message(i, message, None, images);
        Ok(Reply::Ok)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn screen_patterns() {
        assert!(glob("src/ui/**", "src/ui/a/b.rs"));
        assert!(glob("**/*.tsx", "a.tsx"));
        assert!(glob("**/*.tsx", "web/app/a.tsx"));
        assert!(!glob("src/*.rs", "src/ui/a.rs"));

        let dir = tempfile::tempdir().unwrap();
        let project = dir.path();
        let edit = |tool, path: &str| edits_screen(project, tool, &json!({"file_path": path}));
        assert!(edit("Write", "src/ui/a.rs"));
        assert!(edit("Edit", project.join("web/a.css").to_str().unwrap()));
        assert!(!edit("Write", "src/server.rs"));
        assert!(!edit("Read", "src/ui/a.rs"));
        assert!(!edit("Write", "/elsewhere/ui/a.css"));
        assert!(!edit("Write", ".rabbit/mockups/s/a.html"));
        assert!(edit("Write", "x/../web/a.css"));
        fs::create_dir_all(project.join(".rabbit")).unwrap();
        fs::write(project.join(".rabbit/screens"), "# mine\nfront/**\n").unwrap();
        assert!(edit("Write", "front/x.rs"));
        assert!(!edit("Write", "src/ui/a.rs"));
    }

    #[test]
    fn only_new_changes_are_violations() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path();
        assert!(WorkTree::read(project).is_none());
        git(project, &["init", "-q"]).unwrap();
        fs::write(project.join("dirty.txt"), "before").unwrap();
        prepare_folder(project, Path::new(".rabbit/mockups/s"));
        let before = WorkTree::read(project).unwrap();
        fs::write(project.join(".rabbit/mockups/s/a.png"), "x").unwrap();
        fs::write(project.join("new.txt"), "x").unwrap();
        let after = WorkTree::read(project).unwrap();
        assert_eq!(after.changes_since(&before, project), ["new.txt"]);
    }
}
