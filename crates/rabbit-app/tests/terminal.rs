//! The 터미널 tab in the whole app against a real `rabbitd` with `/bin/sh`,
//! driven with egui events through the app's key filter. No model calls:
//! sessions are made with the daemon tests' scripted `claude`.
//!
//! With `RABBIT_PANEL_SNAPSHOT_DIR` set, the states are written there as PNGs.

use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use egui::{Event, ImeEvent, Key, Modifiers, RawInput, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use rabbit_app::RabbitApp;
use rabbit_app::net::Client;
use rabbit_app::net::daemon::{DaemonConfig, LocalDaemon};
use rabbit_app::state::{Connection, Store};
use rabbit_app::ui_state::RightTab;
use rabbit_app::views::right_panel::terminal_id;
use rabbit_protocol::{HarnessKind, Mode, ProjectId, Request, SessionId};
use rabbitd::{Config, Daemon};

const WAIT: Duration = Duration::from_secs(20);

struct Term {
    config: DaemonConfig,
    app: Option<RabbitApp>,
    copied: Vec<String>,
}

type H = Harness<'static, Term>;

fn harness(data_dir: &Path) -> H {
    let config = DaemonConfig {
        data_dir: data_dir.into(),
        program: None,
        env: Vec::new(),
    };
    let mut installed = false;
    Harness::builder()
        .with_size(vec2(1440.0, 900.0))
        .with_pixels_per_point(2.0)
        .with_accessibility_check(false)
        .build_ui_state(
            move |ui, t: &mut Term| {
                if !installed {
                    ultima_egui::install(ui.ctx());
                    installed = true;
                }
                ultima_egui::set_theme(ui.ctx(), ultima_egui::Theme::Dark);
                let config = t.config.clone();
                let app = t
                    .app
                    .get_or_insert_with(|| RabbitApp::connect(ui.ctx(), config));
                app.frame(ui);
                ui.ctx().output(|o| {
                    for command in &o.commands {
                        if let egui::OutputCommand::CopyText(text) = command {
                            t.copied.push(text.clone());
                        }
                    }
                });
            },
            Term {
                config,
                app: None,
                copied: Vec::new(),
            },
        )
}

fn app(h: &H) -> &RabbitApp {
    h.state().app.as_ref().unwrap()
}

fn app_mut(h: &mut H) -> &mut RabbitApp {
    h.state_mut().app.as_mut().unwrap()
}

/// Frames until `done`, or panic with `what` and the screen.
fn wait(h: &mut H, what: &str, mut done: impl FnMut(&H) -> bool) {
    let deadline = Instant::now() + WAIT;
    loop {
        h.step();
        if done(h) {
            // Settle: what arrived is drawn and acted on.
            for _ in 0..3 {
                h.step();
            }
            return;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {what}; {:?}; screen: {:#?}",
            app(h).store.connection,
            app(h)
                .store
                .terminals
                .get(&project_of(h))
                .map(|t| t.screen.text())
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn project_of(h: &H) -> ProjectId {
    let app = app(h);
    let id = app.ui.nav.selected.as_ref().expect("a session is open");
    app.store.session(id).unwrap().project_id.clone()
}

/// The open project's screen rows.
fn screen(h: &H) -> Vec<String> {
    let project = project_of(h);
    app(h)
        .store
        .terminals
        .get(&project)
        .map(|t| t.screen.text())
        .unwrap_or_default()
}

fn size(h: &H) -> (u16, u16) {
    let project = project_of(h);
    let terminal = app(h).store.terminals.get(&project).unwrap();
    terminal.screen.size()
}

fn has_row(h: &H, row: &str) -> bool {
    screen(h).iter().any(|r| r == row)
}

fn rows_with(h: &H, text: &str) -> usize {
    screen(h).iter().filter(|r| r.contains(text)).count()
}

/// One frame of input through the app's key filter, as `raw_input_hook` does.
fn send(h: &mut H, events: Vec<Event>) {
    let ctx = h.ctx.clone();
    let mut raw = RawInput {
        events,
        ..RawInput::default()
    };
    eframe::App::raw_input_hook(app_mut(h), &ctx, &mut raw);
    h.input_mut().events.extend(raw.events);
    h.step();
    h.run_steps(2);
}

fn key(key: Key, modifiers: Modifiers) -> Event {
    Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers,
    }
}

fn press(h: &mut H, k: Key) {
    send(h, vec![key(k, Modifiers::NONE)]);
}

fn write(h: &mut H, text: &str) {
    send(h, vec![Event::Text(text.into())]);
}

fn preedit(text: &str) -> Event {
    Event::Ime(ImeEvent::Preedit {
        text: text.into(),
        active_range_chars: None,
    })
}

fn commit(text: &str) -> Event {
    Event::Ime(ImeEvent::Commit(text.into()))
}

/// Korean as the macOS IME delivers it: the syllable grows in the preedit,
/// then is committed as the next one starts.
fn type_korean(h: &mut H, syllables: &[&[&str]]) {
    for steps in syllables {
        for step in *steps {
            send(h, vec![preedit(step)]);
        }
        let done = steps.last().unwrap();
        send(h, vec![preedit(""), commit(done)]);
    }
}

/// Type a command and run it.
fn run(h: &mut H, line: &str) {
    write(h, line);
    press(h, Key::Enter);
}

fn click(h: &mut H, label: &str) {
    wait(h, label, |h| h.query_all_by_label(label).next().is_some());
    h.query_all_by_label(label).next().unwrap().click();
    h.run_steps(4);
}

fn focused(h: &H) -> bool {
    h.ctx.memory(|m| m.has_focus(terminal_id()))
}

fn snapshot(h: &mut H, name: &str) {
    let Some(dir) = std::env::var_os("RABBIT_PANEL_SNAPSHOT_DIR") else {
        return;
    };
    let dir = PathBuf::from(dir);
    std::fs::create_dir_all(&dir).unwrap();
    let image = h.render().expect("render");
    image.save(dir.join(format!("live-{name}.png"))).unwrap();
}

/// Forwards to the daemon until cut.
struct Proxy {
    down: Arc<AtomicBool>,
    open: Arc<Mutex<Vec<TcpStream>>>,
}

impl Proxy {
    fn start(listener: TcpListener, to: std::net::SocketAddr) -> Self {
        let down = Arc::new(AtomicBool::new(false));
        let open = Arc::new(Mutex::new(Vec::new()));
        let (refuse, kept) = (down.clone(), open.clone());
        std::thread::spawn(move || {
            for client in listener.incoming() {
                let Ok(client) = client else { break };
                if refuse.load(Ordering::SeqCst) {
                    continue;
                }
                let Ok(server) = TcpStream::connect(to) else {
                    continue;
                };
                for (mut from, mut into) in [
                    (client.try_clone().unwrap(), server.try_clone().unwrap()),
                    (server.try_clone().unwrap(), client.try_clone().unwrap()),
                ] {
                    std::thread::spawn(move || {
                        let mut buffer = [0; 16 * 1024];
                        while let Ok(n @ 1..) = from.read(&mut buffer) {
                            if into.write_all(&buffer[..n]).is_err() {
                                break;
                            }
                        }
                        let _ = into.shutdown(Shutdown::Both);
                    });
                }
                kept.lock().unwrap().extend([client, server]);
            }
        });
        Self { down, open }
    }

    fn cut(&self) {
        self.down.store(true, Ordering::SeqCst);
        for stream in self.open.lock().unwrap().drain(..) {
            let _ = stream.shutdown(Shutdown::Both);
        }
    }

    fn restore(&self) {
        self.down.store(false, Ordering::SeqCst);
    }
}

/// Two projects with sessions, made the way the app would.
fn prepare(data_dir: &Path, projects: [&Path; 2]) -> [SessionId; 3] {
    let daemon = LocalDaemon::new(DaemonConfig {
        data_dir: data_dir.into(),
        program: None,
        env: Vec::new(),
    });
    let mut client = Client::new(daemon, || {});
    let mut store = Store::default();
    // The store as it is once `done` holds.
    let mut until = |client: &mut Client, done: &dyn Fn(&Store) -> bool| {
        let deadline = Instant::now() + WAIT;
        while !done(&store) {
            client.poll(&mut store);
            assert!(Instant::now() < deadline, "{store:?}");
            std::thread::sleep(Duration::from_millis(10));
        }
        (
            store.projects.clone(),
            store.harnesses.clone(),
            store.sessions.clone(),
        )
    };
    until(&mut client, &|s| s.connection == Connection::Connected);
    let mut sessions: Vec<SessionId> = Vec::new();
    for path in [projects[0], projects[0], projects[1]] {
        let path = path.display().to_string();
        client.request(Request::AddProject {
            path: path.clone(),
            trusted: true,
        });
        let (projects, harnesses, _) =
            until(&mut client, &|s| s.projects.iter().any(|p| p.path == path));
        let project = projects.iter().find(|p| p.path == path).unwrap();
        client.request(Request::CreateSession {
            project_id: project.id.clone(),
            harness: HarnessKind::ClaudeCode,
            model: harnesses[0].models[0].id.clone(),
        });
        let count = sessions.len() + 1;
        let (.., made) = until(&mut client, &|s| s.sessions.len() == count);
        let new = made.iter().find(|s| !sessions.contains(&s.id));
        sessions.push(new.unwrap().id.clone());
    }
    sessions.try_into().unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_terminal_tab_against_a_real_daemon() {
    let root = tempfile::tempdir().unwrap();
    let base = root.path().canonicalize().unwrap();
    let (project, other) = (base.join("api"), base.join("web"));
    for dir in [&project, &other, &base.join("home"), &base.join("bin")] {
        std::fs::create_dir_all(dir).unwrap();
    }
    std::fs::write(base.join("home/.profile"), "PS1='api % '\n").unwrap();
    let fake = Path::new(env!("CARGO_MANIFEST_DIR")).join("../rabbitd/tests/fake-claude.sh");
    let claude = base.join("bin/claude");
    std::fs::copy(fake, &claude).unwrap();
    std::fs::set_permissions(&claude, std::fs::Permissions::from_mode(0o755)).unwrap();
    let data = base.join("data");
    let daemon = Daemon::start(Config {
        data_dir: data.clone(),
        home: base.join("home"),
        claude,
        shell: "/bin/sh".into(),
        claude_args: Vec::new(),
        opencode: base.join("bin/opencode-missing"),
        gate_program: None,
        // Tests never run the real one.
        tailscale: base.join("bin/tailscale-missing"),
        web_dir: base.join("web"),
        port: 0,
        name: "test".into(),
    })
    .await
    .unwrap();
    let [first, second, elsewhere] = prepare(&data, [&project, &other]);

    // The app reaches the daemon through a proxy, so the line can be cut.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let via = base.join("via");
    std::fs::create_dir_all(&via).unwrap();
    std::fs::write(
        via.join("address"),
        listener.local_addr().unwrap().to_string(),
    )
    .unwrap();
    std::fs::copy(data.join("token"), via.join("token")).unwrap();
    let proxy = Proxy::start(listener, daemon.addr);

    let mut h = harness(&via);
    h.step();
    wait(&mut h, "connected", |h| {
        app(h).store.connection == Connection::Connected && app(h).store.sessions.len() == 3
    });
    let nav = &mut app_mut(&mut h).ui.nav;
    nav.selected = Some(first.clone());
    nav.right_open = true;
    nav.right_tab = RightTab::Terminal;
    h.run_steps(4);

    // Not opened: nothing runs until asked.
    h.get_by_label("이 프로젝트의 터미널을 아직 안 열었어요");
    assert!(h.query_by_label("넓히기").is_none());
    snapshot(&mut h, "1-not-opened");
    click(&mut h, "터미널 열기");
    wait(&mut h, "a prompt", |h| has_row(h, "api %"));
    assert!(focused(&h), "opening is asking to type");
    let (cols, rows) = size(&h);
    assert!((50..=60).contains(&cols) && rows > 30, "{cols}×{rows}");
    run(&mut h, "stty size");
    wait(&mut h, "the pty size", |h| {
        has_row(h, &format!("{rows} {cols}"))
    });
    // A focused, quiet shell asks for no further frames.
    h.try_run().expect("idle");

    // Korean through the IME: each syllable once.
    write(&mut h, "echo ");
    type_korean(&mut h, &[&["ㅇ", "아", "안"], &["ㄴ", "녀", "녕"]]);
    wait(&mut h, "echoed", |h| has_row(h, "api % echo 안녕"));
    press(&mut h, Key::Enter);
    wait(&mut h, "the output", |h| has_row(h, "안녕"));

    // Composing shows at the cursor and is not sent yet.
    write(&mut h, "echo 검");
    send(&mut h, vec![preedit("즈")]);
    send(&mut h, vec![preedit("증")]);
    wait(&mut h, "the typed part", |h| has_row(h, "api % echo 검"));
    snapshot(&mut h, "2-composing");
    // Enter that only finishes the syllable does not run the line.
    send(
        &mut h,
        vec![preedit(""), commit("증"), key(Key::Enter, Modifiers::NONE)],
    );
    wait(&mut h, "committed", |h| has_row(h, "api % echo 검증"));
    std::thread::sleep(Duration::from_millis(200));
    h.run_steps(3);
    assert!(!has_row(&h, "검증"), "{:#?}", screen(&h));
    press(&mut h, Key::Enter);
    wait(&mut h, "run", |h| has_row(h, "검증"));

    // Keys are the shell's: no mode switch, no focus movement.
    let mode = |h: &H| app(h).store.session(&first).unwrap().mode.selected;
    let before: Mode = mode(&h);
    for k in [Key::Tab, Key::Escape, Key::ArrowLeft, Key::ArrowDown] {
        press(&mut h, k);
        assert!(focused(&h), "{k:?} moved focus");
    }
    send(&mut h, vec![key(Key::C, Modifiers::CTRL)]);
    wait(&mut h, "interrupted", |h| {
        screen(h)
            .iter()
            .rfind(|r| !r.is_empty())
            .is_some_and(|r| r == "api %")
    });
    assert_eq!(mode(&h), before);
    // History with the arrow, then run it again.
    run(&mut h, "clear");
    run(&mut h, "echo ag''ain");
    wait(&mut h, "printed", |h| has_row(h, "again"));
    press(&mut h, Key::ArrowUp);
    press(&mut h, Key::Enter);
    wait(&mut h, "recalled", |h| {
        screen(h).iter().filter(|r| *r == "again").count() == 2
    });

    // Paste: line breaks run lines.
    run(&mut h, "clear");
    send(&mut h, vec![Event::Paste("echo p1\necho p2\n".into())]);
    wait(&mut h, "both ran", |h| has_row(h, "p1") && has_row(h, "p2"));

    // Drag to select, Cmd+C copies.
    run(&mut h, "clear; echo copy-me");
    wait(&mut h, "printed", |h| has_row(h, "copy-me"));
    let area = h.get_by_label("셸 화면").rect();
    let row = screen(&h).iter().position(|r| r == "copy-me").unwrap();
    let y = area.top() + 8.0 + row as f32 * 16.0 + 8.0;
    h.drag_at(egui::pos2(area.left() + 13.0, y));
    h.step();
    h.hover_at(egui::pos2(area.left() + 200.0, y));
    h.step();
    h.drop_at(egui::pos2(area.left() + 200.0, y));
    h.run_steps(3);
    send(&mut h, vec![Event::Copy]);
    assert_eq!(h.state().copied.last().map(String::as_str), Some("copy-me"));

    // Scrollback with the wheel; typing returns to the bottom.
    run(&mut h, "clear; seq 200");
    wait(&mut h, "counted", |h| has_row(h, "200"));
    h.hover_at(area.center());
    h.event(egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: vec2(0.0, 800.0),
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Wheel,
        modifiers: Modifiers::NONE,
    });
    h.run_steps(30);
    let offset = |h: &H| {
        let terminals = &app(h).store.terminals;
        terminals
            .get(&project_of(h))
            .unwrap()
            .screen
            .display_offset()
    };
    assert!(offset(&h) > 10, "{}", offset(&h));
    write(&mut h, " ");
    assert_eq!(offset(&h), 0);
    press(&mut h, Key::Backspace);

    // Expanded: the centre column is covered and the pty follows.
    run(&mut h, "clear");
    click(&mut h, "넓히기");
    wait(&mut h, "wider", |h| size(h).0 > 150);
    assert!(h.query_by_label("보내기").is_none(), "composer is covered");
    let (cols, rows) = size(&h);
    run(&mut h, "stty size");
    wait(&mut h, "the new size", |h| {
        has_row(h, &format!("{rows} {cols}"))
    });
    snapshot(&mut h, "3-wide");
    click(&mut h, "원래 크기");
    wait(&mut h, "narrow again", |h| size(h).0 < 80);

    // The same shell in another session of the project, none in another's.
    run(&mut h, "clear; X=kept; echo mark''er");
    wait(&mut h, "marked", |h| has_row(h, "marker"));
    app_mut(&mut h).ui.nav.selected = Some(second);
    h.run_steps(4);
    assert!(has_row(&h, "marker"));
    app_mut(&mut h).ui.nav.selected = Some(elsewhere);
    h.run_steps(4);
    h.get_by_label("이 프로젝트의 터미널을 아직 안 열었어요");
    app_mut(&mut h).ui.nav.selected = Some(first.clone());
    h.run_steps(4);

    // A composition left behind is typed once.
    h.get_by_label("셸 화면").click();
    h.run_steps(3);
    write(&mut h, "echo ");
    send(&mut h, vec![preedit("끝")]);
    h.ctx.memory_mut(|m| m.surrender_focus(terminal_id()));
    // eframe runs the key filter every frame, input or not.
    send(&mut h, Vec::new());
    wait(&mut h, "typed", |h| has_row(h, "api % echo 끝"));
    assert_eq!(rows_with(&h, "끝끝"), 0);
    h.get_by_label("셸 화면").click();
    h.run_steps(3);
    send(&mut h, vec![key(Key::C, Modifiers::CTRL)]);

    // The connection drops; the shell keeps going and the screen comes back.
    run(&mut h, "clear; (sleep 1; echo la''ter) &");
    wait(&mut h, "started", |h| rows_with(h, "[1]") == 1);
    proxy.cut();
    assert_eq!(rows_with(&h, "later"), 0);
    wait(&mut h, "lost", |h| {
        app(h).store.connection != Connection::Connected
    });
    write(&mut h, "dropped");
    std::thread::sleep(Duration::from_millis(1500));
    proxy.restore();
    wait(&mut h, "reattached", |h| rows_with(h, "later") == 1);
    assert_eq!(rows_with(&h, "dropped"), 0, "not sent while offline");
    assert_eq!(rows_with(&h, "[1]"), 1, "not doubled");
    run(&mut h, "echo still-$X");
    wait(&mut h, "same shell", |h| has_row(h, "still-kept"));

    // A restarted app finds it too.
    drop(h);
    let mut h = harness(&via);
    h.step();
    wait(&mut h, "connected", |h| {
        app(h).store.connection == Connection::Connected
    });
    let nav = &mut app_mut(&mut h).ui.nav;
    nav.selected = Some(first);
    nav.right_open = true;
    nav.right_tab = RightTab::Terminal;
    wait(&mut h, "attached", |h| has_row(h, "still-kept"));

    // Ended: the screen stays, and it can be opened again.
    h.get_by_label("셸 화면").click();
    h.run_steps(3);
    run(&mut h, "exit 3");
    wait(&mut h, "ended", |h| {
        h.query_by_label("셸이 끝났어요 · 종료 코드 3").is_some()
    });
    assert!(has_row(&h, "still-kept"), "{:#?}", screen(&h));
    snapshot(&mut h, "4-ended");
    click(&mut h, "다시 열기");
    wait(&mut h, "a new shell", |h| {
        has_row(h, "api %") && !has_row(h, "still-kept")
    });
    assert!(focused(&h));
    run(&mut h, "echo new-$X");
    wait(&mut h, "fresh", |h| has_row(h, "new-"));

    daemon.shutdown().await;
}
