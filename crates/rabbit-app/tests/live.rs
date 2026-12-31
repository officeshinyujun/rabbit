//! The whole app against a real `rabbitd` (the binary, started by the app as
//! it starts it for the owner) and the real installed `claude`, driven through
//! the UI. Uses the machine's Claude login and costs a few cents:
//!
//! ```sh
//! cargo test -p rabbit-app --test live -- --ignored --nocapture
//! ```
//!
//! Everything lives in a temporary folder: data dir, project (a git repo) and
//! the home rabbitd reads modes from (tiny `tweak` / `deck` skills). `claude`
//! runs through a wrapper that gives it the real `HOME` (its login) and keeps
//! the owner's settings, hooks and MCP servers out of the run.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use egui::{Event, ImeEvent, Key, Modifiers, RawInput, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use rabbit_app::RabbitApp;
use rabbit_app::net::daemon::DaemonConfig;
use rabbit_app::state::{Connection, Store};
use rabbit_protocol::{
    DesignPhase, DesignTrigger, ItemBody, Mode, ModeBadge, SessionSummary, ToolStatus, TurnOutcome,
};

const TURN: Duration = Duration::from_secs(180);
const CHEAP: &str = "Claude Haiku";

struct Live {
    config: DaemonConfig,
    app: Option<RabbitApp>,
}

type H = Harness<'static, Live>;

fn harness(config: DaemonConfig) -> H {
    let mut installed = false;
    let mut h = Harness::builder()
        .with_size(vec2(1440.0, 900.0))
        // Live content names are not under test here.
        .with_accessibility_check(false)
        .build_ui_state(
            move |ui, live: &mut Live| {
                if !installed {
                    ultima_egui::install(ui.ctx());
                    installed = true;
                }
                let config = live.config.clone();
                let app = live
                    .app
                    .get_or_insert_with(|| RabbitApp::connect(ui.ctx(), config));
                app.frame(ui);
            },
            Live { config, app: None },
        );
    h.run_steps(2);
    h
}

fn app(h: &H) -> &RabbitApp {
    h.state().app.as_ref().unwrap()
}

fn store(h: &H) -> &Store {
    &app(h).store
}

fn session(h: &H) -> SessionSummary {
    let app = app(h);
    let id = app.ui.nav.selected.as_ref().expect("a session is open");
    app.store.session(id).unwrap().clone()
}

fn items(h: &H) -> Vec<rabbit_protocol::TimelineItem> {
    let app = app(h);
    let id = app.ui.nav.selected.as_ref().unwrap();
    app.store
        .timeline(id)
        .map(|t| t.items.clone())
        .unwrap_or_default()
}

/// Frames until `done`, or panic with `what`.
fn wait(h: &mut H, what: &str, limit: Duration, mut done: impl FnMut(&H) -> bool) {
    let deadline = Instant::now() + limit;
    loop {
        h.step();
        if done(h) {
            return;
        }
        assert!(Instant::now() < deadline, "timed out: {what}");
        std::thread::sleep(Duration::from_millis(25));
    }
}

fn has(h: &H, label: &str) -> bool {
    h.query_all_by_label_contains(label).next().is_some()
}

fn click(h: &mut H, label: &str) {
    wait(
        h,
        &format!("`{label}` on screen"),
        Duration::from_secs(30),
        |h| h.query_all_by_label(label).next().is_some(),
    );
    h.query_all_by_label(label).next().unwrap().click();
    h.run_steps(3);
}

fn click_button(h: &mut H, label: &str) {
    use egui::accesskit::Role;
    wait(
        h,
        &format!("button `{label}`"),
        Duration::from_secs(30),
        |h| {
            h.query_all_by_role_and_label(Role::Button, label)
                .next()
                .is_some()
        },
    );
    h.query_all_by_role_and_label(Role::Button, label)
        .next()
        .unwrap()
        .click();
    h.run_steps(3);
}

fn click_contains(h: &mut H, label: &str) {
    wait(
        h,
        &format!("`{label}…` on screen"),
        Duration::from_secs(30),
        |h| has(h, label),
    );
    h.query_all_by_label_contains(label).next().unwrap().click();
    h.run_steps(3);
}

/// One frame of input through the app's key filter, as `raw_input_hook` does.
fn send(h: &mut H, events: Vec<Event>) {
    let ctx = h.ctx.clone();
    let mut raw = RawInput {
        events,
        ..RawInput::default()
    };
    let app = h.state_mut().app.as_mut().unwrap();
    eframe::App::raw_input_hook(app, &ctx, &mut raw);
    h.input_mut().events.extend(raw.events);
    h.step();
    h.run_steps(2);
}

fn press(h: &mut H, key: Key) {
    send(
        h,
        vec![Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }],
    );
}

/// Korean as the macOS IME delivers it: preedit, then commit, per syllable.
fn type_korean(h: &mut H, text: &str) {
    for c in text.chars() {
        if c.is_ascii() {
            send(h, vec![Event::Text(c.to_string())]);
            continue;
        }
        let preedit = Event::Ime(ImeEvent::Preedit {
            text: c.to_string(),
            active_range_chars: None,
        });
        send(h, vec![preedit]);
        send(h, vec![Event::Ime(ImeEvent::Commit(c.to_string()))]);
    }
}

fn type_text(h: &mut H, text: &str) {
    send(h, vec![Event::Text(text.into())]);
}

fn focus_composer(h: &mut H) {
    let focused = h
        .ctx
        .memory(|m| m.has_focus(rabbit_app::views::composer::input_id()));
    if !focused {
        click_contains(h, "메시지 보내기");
    }
}

fn turns_ended(h: &H) -> usize {
    items(h)
        .iter()
        .filter(|i| matches!(i.body, ItemBody::TurnEnded { .. }))
        .count()
}

fn last_outcome(h: &H) -> Option<TurnOutcome> {
    items(h).iter().rev().find_map(|i| match &i.body {
        ItemBody::TurnEnded { outcome } => Some(outcome.clone()),
        _ => None,
    })
}

fn last_reply(h: &H) -> String {
    let items = items(h);
    let start = items
        .iter()
        .rposition(|i| matches!(i.body, ItemBody::UserMessage { .. }))
        .unwrap_or(0);
    items[start..]
        .iter()
        .filter_map(|i| match &i.body {
            ItemBody::AssistantText { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[derive(Default)]
struct TurnSeen {
    streamed: bool,
    approvals: usize,
}

/// Wait for the turn after `ended_before` turns to end, answering approval
/// cards through their buttons (`allow`: 허용, else 거부).
fn finish_turn(h: &mut H, ended_before: usize, allow: bool) -> TurnSeen {
    let mut seen = TurnSeen::default();
    let deadline = Instant::now() + TURN;
    loop {
        h.step();
        seen.streamed |= items(h).iter().any(|i| {
            matches!(&i.body, ItemBody::AssistantText { text, streaming: true } if !text.is_empty())
        });
        let open = items(h).iter().any(|i| {
            matches!(
                &i.body,
                ItemBody::ToolCall {
                    status: ToolStatus::AwaitingApproval { .. },
                    ..
                }
            )
        });
        if open && has(h, "허용") {
            seen.approvals += 1;
            let button = if allow { "허용" } else { "거부" };
            h.query_all_by_label(button).next().unwrap().click();
            h.run_steps(3);
            // The answer has to reach the daemon before the card goes.
            wait(h, "approval answered", Duration::from_secs(30), |h| {
                !items(h).iter().any(|i| {
                    matches!(
                        &i.body,
                        ItemBody::ToolCall {
                            status: ToolStatus::AwaitingApproval { .. },
                            ..
                        }
                    )
                })
            });
        }
        // A mockup waiting for the owner's verdict leaves the session
        // `AwaitingUser` with no turn running.
        if turns_ended(h) > ended_before
            && !open
            && session(h).status != rabbit_protocol::SessionStatus::Running
        {
            return seen;
        }
        assert!(Instant::now() < deadline, "turn did not end");
        std::thread::sleep(Duration::from_millis(25));
    }
}

/// Type `text` (Korean through the IME path) and press Enter.
fn say(h: &mut H, text: &str) -> usize {
    focus_composer(h);
    let before = turns_ended(h);
    type_korean(h, text);
    press(h, Key::Enter);
    wait(h, "message accepted", Duration::from_secs(30), |h| {
        app(h).ui.views.composer.draft.is_empty()
            && items(h)
                .iter()
                .any(|i| matches!(&i.body, ItemBody::UserMessage { text: t, .. } if t.contains(text.trim())))
    });
    before
}

fn rabbitd_binary() -> PathBuf {
    if let Some(path) = std::env::var_os("RABBITD").filter(|v| !v.is_empty()) {
        return path.into();
    }
    let target = std::env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target"))
        .join("rabbitd-for-app-tests");
    let status = Command::new(env!("CARGO"))
        .args(["build", "--quiet", "-p", "rabbitd", "--bin", "rabbitd"])
        .arg("--target-dir")
        .arg(&target)
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .status()
        .expect("cargo");
    assert!(status.success(), "building rabbitd failed");
    target.join("debug/rabbitd")
}

fn real_claude() -> PathBuf {
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path)
        .map(|d| d.join("claude"))
        .find(|p| p.is_file())
        .expect("claude on PATH")
}

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn git(dir: &Path, args: &[&str]) {
    let ok = Command::new("git")
        .args(args)
        .current_dir(dir)
        .status()
        .unwrap()
        .success();
    assert!(ok, "git {args:?}");
}

struct World {
    _root: tempfile::TempDir,
    project: PathBuf,
    config: DaemonConfig,
    png: PathBuf,
}

fn world() -> World {
    let root = tempfile::tempdir().unwrap();
    let base = root.path().canonicalize().unwrap();
    let home = base.join("home");
    for (mode, mark) in [("tweak", "[TWEAK]"), ("deck", "[DECK]")] {
        write(
            &home.join(format!(".claude/skills/{mode}/SKILL.md")),
            &format!(
                "---\nname: {mode}\ndescription: {mode} mode\n---\nKeep replies very short. End every reply with {mark}.\n"
            ),
        );
    }
    let project = base.join("project");
    write(
        &project.join(".claude/skills/rabbit-ping/SKILL.md"),
        "---\nname: rabbit-ping\ndescription: Answers with a fixed word\n---\nReply with exactly the word PONGRABBIT and nothing else.\n",
    );
    write(&project.join("README.md"), "# demo\n");
    git(&project, &["init", "-q"]);
    git(&project, &["add", "."]);
    git(
        &project,
        &[
            "-c",
            "user.email=t@t",
            "-c",
            "user.name=t",
            "commit",
            "-qm",
            "init",
        ],
    );

    let claude = real_claude();
    let real_home = std::env::var("HOME").unwrap();
    let wrapper = base.join("bin/claude");
    write(
        &wrapper,
        &format!(
            "#!/bin/sh\nexport HOME='{real_home}'\ncase \"$1\" in --version|auth) exec '{c}' \"$@\";; esac\n\
             exec '{c}' --setting-sources project --strict-mcp-config --permission-mode default \"$@\"\n",
            c = claude.display()
        ),
    );
    Command::new("chmod")
        .args(["+x"])
        .arg(&wrapper)
        .status()
        .unwrap();

    let png = base.join("home-mockup.png");
    image::RgbaImage::from_pixel(160, 100, image::Rgba([40, 40, 48, 255]))
        .save(&png)
        .unwrap();

    let config = DaemonConfig {
        data_dir: base.join("data"),
        program: Some(rabbitd_binary()),
        env: vec![
            ("RABBIT_PORT".into(), "0".into()),
            ("RABBIT_CLAUDE".into(), wrapper.into()),
            ("RABBIT_OPENCODE".into(), base.join("no-opencode").into()),
            ("HOME".into(), home.into()),
        ],
    };
    World {
        _root: root,
        project,
        config,
        png,
    }
}

fn report(step: &str, ok: bool, detail: impl std::fmt::Display) {
    let mark = if ok { "observed" } else { "FAILED" };
    eprintln!("[live] {mark}: {step} — {detail}");
}

/// Closes the app as the window would: `on_exit` stops the daemon it started.
fn close(mut h: H) {
    let mut app = h.state_mut().app.take().unwrap();
    eframe::App::on_exit(&mut app);
    drop(app);
    drop(h);
}

#[test]
#[ignore = "uses the real claude CLI and the owner's subscription"]
fn the_whole_flow_with_real_claude() {
    let w = world();
    let mut h = harness(w.config.clone());
    wait(&mut h, "connected", Duration::from_secs(60), |h| {
        store(h).connection == Connection::Connected && !store(h).harnesses.is_empty()
    });
    let availability = store(&h).harnesses[0].availability.clone();
    assert!(
        matches!(availability, rabbit_protocol::Availability::Ready { .. }),
        "{availability:?}"
    );

    // 1. Add the project, trusting it.
    click(&mut h, "프로젝트 추가");
    type_text(&mut h, &w.project.display().to_string());
    click_button(&mut h, "다음");
    click(&mut h, "신뢰하고 추가");
    wait(&mut h, "project added", Duration::from_secs(30), |h| {
        store(h).projects.iter().any(|p| p.trusted)
    });
    report("add project with trust", true, w.project.display());

    // 2. New session: defaults to tweak, pending until the first turn.
    click(&mut h, "새 세션");
    click(&mut h, CHEAP);
    click(&mut h, "세션 만들기");
    wait(&mut h, "session open", Duration::from_secs(30), |h| {
        app(h).ui.nav.selected.is_some()
            && app(h)
                .store
                .timeline(app(h).ui.nav.selected.as_ref().unwrap())
                .is_some_and(|t| !t.is_loading())
    });
    let s = session(&h);
    assert_eq!(s.mode.selected, Mode::Tweak);
    assert!(has(&h, "대기 · 다음 턴부터"), "badge before the first turn");

    // 3. Korean text, streamed reply, tweak applied.
    let before = say(&mut h, "안녕! 한 단어로 인사해 줘.");
    let seen = finish_turn(&mut h, before, true);
    let reply = last_reply(&h);
    let s = session(&h);
    let tweak_ok = s.mode.badge == ModeBadge::Applied && has(&h, "적용됨 · Tab으로 전환");
    report(
        "new session defaults to tweak and shows applied",
        tweak_ok && reply.contains("[TWEAK]"),
        format!("badge {:?}, reply {reply:?}", s.mode.badge),
    );
    report("send Korean text", true, "IME preedit/commit → Enter");
    report(
        "streaming reply",
        seen.streamed,
        "TextDelta grew an open AssistantText",
    );
    assert!(tweak_ok);
    eprintln!("[live] models: {:?}", store(&h).harnesses[0].models);

    // 4. Tab switches to deck: pending now, applied on the next turn.
    focus_composer(&mut h);
    press(&mut h, Key::Tab);
    wait(&mut h, "deck selected", Duration::from_secs(10), |h| {
        session(h).mode.selected == Mode::Deck
    });
    let pending = has(&h, "대기 · 다음 턴부터");

    // 5. Change the model (next turn).
    let other = store(&h).harnesses[0]
        .models
        .iter()
        .find(|m| m.id != session(&h).model && m.display_name.to_lowercase().contains("sonnet"))
        .map(|m| (m.id.clone(), m.display_name.clone()))
        .expect("a sonnet model");
    click_contains(&mut h, "모델 ");
    click(&mut h, &other.1);
    wait(&mut h, "model selected", Duration::from_secs(10), |h| {
        session(h).model == other.0
    });
    let next_turn = has(&h, "다음 턴부터 · 연결됨") && session(&h).model_state.pending;

    // 6. Pick a skill with `/`.
    focus_composer(&mut h);
    type_text(&mut h, "/rabbit-p");
    wait(&mut h, "skill picker", Duration::from_secs(10), |h| {
        has(h, "/rabbit-ping")
    });
    press(&mut h, Key::Enter);
    wait(&mut h, "skill chip", Duration::from_secs(10), |h| {
        app(h).ui.views.composer.skill.is_some()
    });
    let before = say(&mut h, "지금 해 줘.");
    finish_turn(&mut h, before, true);
    let s = session(&h);
    let reply = last_reply(&h);
    let deck_ok = s.mode.badge == ModeBadge::Applied
        && s.mode
            .applied
            .as_ref()
            .is_some_and(|a| a.mode == Mode::Deck)
        && has(&h, "deck으로 전환");
    report(
        "Tab to deck, applied on the next turn",
        pending && deck_ok,
        format!("pending shown {pending}, reply {reply:?}"),
    );
    let reported = s.model_state.applied.as_ref().map(|a| a.reported.clone());
    report(
        "change model",
        next_turn
            && !s.model_state.pending
            && reported.as_deref().is_some_and(|r| r.contains("sonnet")),
        format!("{:?} → reported {reported:?}", other.0),
    );
    let chip = items(&h).iter().any(|i| {
        matches!(&i.body, ItemBody::UserMessage { skill: Some(chip), .. } if chip.name == "rabbit-ping")
    });
    report(
        "pick a skill with /",
        chip && reply.contains("PONGRABBIT"),
        format!("chip {chip}, reply {reply:?}"),
    );
    // Back to the cheap model for the rest.
    click_contains(&mut h, "모델 ");
    let cheap = store(&h).harnesses[0]
        .models
        .iter()
        .find(|m| m.display_name.to_lowercase().contains("haiku"))
        .map(|m| m.display_name.clone())
        .unwrap();
    click(&mut h, &cheap);

    // 7. A tool request, allowed from its card; the diff shows the file.
    let before = say(
        &mut h,
        "Write 도구로 note.txt 파일을 만들고 내용은 hi 한 줄로 해. 질문하지 마.",
    );
    let seen = finish_turn(&mut h, before, true);
    let written = w.project.join("note.txt").exists();
    report(
        "approve a tool request",
        seen.approvals > 0 && written,
        format!("{} card(s), note.txt exists {written}", seen.approvals),
    );
    click(&mut h, "보조 창");
    wait(
        &mut h,
        "diff lists note.txt",
        Duration::from_secs(30),
        |h| has(h, "note.txt"),
    );
    report("diff appears", true, "Diff tab lists note.txt");

    // 8. Interrupt a long reply.
    let before = say(&mut h, "1부터 300까지 한 줄에 하나씩 한국어로 세어 줘.");
    wait(&mut h, "reply streaming", TURN, |h| {
        items(h).iter().any(|i| {
            matches!(&i.body, ItemBody::AssistantText { text, streaming: true } if text.len() > 20)
        })
    });
    let stop = Instant::now();
    click_button(&mut h, "중단");
    wait(&mut h, "interrupted", Duration::from_secs(10), |h| {
        turns_ended(h) > before
    });
    let took = stop.elapsed();
    let stopped = last_outcome(&h) == Some(TurnOutcome::Interrupted) && has(&h, "중단됨");
    report(
        "interrupt",
        stopped && took < Duration::from_secs(3),
        format!("{took:?}"),
    );
    finish_turn(&mut h, before, false);

    // 9. Design stage: a screen-file edit opens it; approving unlocks edits.
    let screen = w.project.join("src/ui/home.html");
    let before = say(
        &mut h,
        "Write 도구로 src/ui/home.html 파일을 만들고 내용은 <h1>hi</h1> 로 해. 질문하지 마.",
    );
    // Shell commands stay refused until the mockup is approved.
    finish_turn(&mut h, before, false);
    let s = session(&h);
    let opened = s.design.phase == DesignPhase::Mockup
        && s.design.trigger == Some(DesignTrigger::PatternGuard)
        && has(&h, "시안")
        && !screen.exists();
    report(
        "screen-file edit opens the stage",
        opened,
        format!(
            "phase {:?}, trigger {:?}, problem {:?}",
            s.design.phase, s.design.trigger, s.design.problem
        ),
    );
    // Stand-in for the Figma export (no Figma bridge in this run).
    let folder = w.project.join(".rabbit/mockups").join(&s.id.0);
    fs::create_dir_all(&folder).unwrap();
    fs::copy(&w.png, folder.join("home.png")).unwrap();
    write(&folder.join("home.caption"), "제목 하나\n");
    let before = say(&mut h, "시안 PNG를 내보냈어. ok 라고만 답해.");
    finish_turn(&mut h, before, false);
    wait(&mut h, "review card", Duration::from_secs(30), |h| {
        session(h).design.phase == DesignPhase::AwaitingApproval && has(h, "시안을 확인해 주세요")
    });
    let ended = turns_ended(&h);
    click_button(&mut h, "승인");
    wait(&mut h, "implementing", Duration::from_secs(30), |h| {
        session(h).design.phase == DesignPhase::Implementing
    });
    // The daemon tells the agent to go on; its edit now gets an ordinary card.
    finish_turn(&mut h, ended, true);
    let mut unlocked = screen.exists();
    if !unlocked {
        let before = say(&mut h, "이제 src/ui/home.html 을 Write 도구로 만들어 줘.");
        finish_turn(&mut h, before, true);
        unlocked = screen.exists();
    }
    report(
        "approve unlocks the stage",
        unlocked,
        format!("src/ui/home.html exists {unlocked}"),
    );

    // 10. Restart the app (and so its daemon) and reopen the session.
    let id = session(&h).id;
    let title = session(&h).title;
    let count = items(&h).len();
    close(h);
    let mut h = harness(w.config.clone());
    wait(&mut h, "reconnected", Duration::from_secs(60), |h| {
        store(h).connection == Connection::Connected && store(h).session(&id).is_some()
    });
    click_contains(&mut h, &title.chars().take(8).collect::<String>());
    wait(&mut h, "timeline back", Duration::from_secs(30), |h| {
        app(h).ui.nav.selected.as_ref() == Some(&id) && items(h).len() >= count
    });
    let before = say(
        &mut h,
        "내가 맨 처음 보낸 메시지의 첫 단어만 그대로 말해 줘.",
    );
    finish_turn(&mut h, before, true);
    let reply = last_reply(&h);
    report(
        "restart the app and reopen the session",
        reply.contains("안녕"),
        format!("{count} items back, reply {reply:?}"),
    );
    close(h);
}
