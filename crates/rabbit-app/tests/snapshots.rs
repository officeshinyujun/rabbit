//! Renders the five approved screens from `fixtures` through the real shell
//! (offscreen wgpu, 2×) in dark and light:
//!
//! ```sh
//! RABBIT_SNAPSHOT_DIR=<dir> RABBIT_FIGMA_DIR=<scratchpad>/mockup/figma \
//!   cargo test -p rabbit-app --test snapshots -- --nocapture
//! ```
//!
//! Writes `<name>-<theme>.png` (2880×1800, phone 780×1688) to
//! `$RABBIT_SNAPSHOT_DIR`, else `$CARGO_TARGET_DIR/rabbit-snapshots`. With
//! `RABBIT_FIGMA_DIR` it also writes `compare-<name>-<theme>.png`: ours left,
//! Figma right.

use std::path::PathBuf;

use egui_kittest::Harness;
use rabbit_app::ui_state::Picker;
use rabbit_app::{RabbitApp, fixtures};
use ultima_egui::Theme;

fn out_dir() -> PathBuf {
    let var = |name| {
        std::env::var_os(name)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    var("RABBIT_SNAPSHOT_DIR").unwrap_or_else(|| {
        var("CARGO_TARGET_DIR")
            .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target"))
            .join("rabbit-snapshots")
    })
}

#[test]
fn five_screens() {
    let dir = out_dir();
    std::fs::create_dir_all(&dir).unwrap();
    let figma = std::env::var_os("RABBIT_FIGMA_DIR").map(PathBuf::from);
    for n in 1..=5 {
        for theme in [Theme::Dark, Theme::Light] {
            let fixture = fixtures::by_number(n).unwrap();
            let (name, size) = (fixture.name, fixture.size);
            let mut app = RabbitApp::fixture(fixture);
            let mut first = true;
            let mut harness = Harness::builder()
                .with_size(size)
                .with_pixels_per_point(2.0)
                .build_ui(move |ui| {
                    if first {
                        ultima_egui::install(ui.ctx());
                        first = false;
                    }
                    ultima_egui::set_theme(ui.ctx(), theme);
                    app.frame(ui);
                });
            harness.run_steps(6);
            let image = harness.render().expect("render");
            assert_eq!(
                (image.width(), image.height()),
                ((size.x * 2.0) as u32, (size.y * 2.0) as u32)
            );
            let stem = format!("{name}-{}", theme.as_str());
            let path = dir.join(format!("{stem}.png"));
            image.save(&path).unwrap();
            println!("snapshot: {}", path.display());

            let Some(reference) = figma
                .as_ref()
                .map(|d| d.join(format!("{stem}.png")))
                .and_then(|p| image::open(p).ok())
            else {
                continue;
            };
            let reference = reference.to_rgba8();
            let mut both = image::RgbaImage::new(
                image.width() + reference.width(),
                image.height().max(reference.height()),
            );
            image::imageops::replace(&mut both, &image, 0, 0);
            image::imageops::replace(&mut both, &reference, i64::from(image.width()), 0);
            let path = dir.join(format!("compare-{stem}.png"));
            both.save(&path).unwrap();
            println!("compare:  {}", path.display());
        }
    }
}

/// The three states of the add-project dialog, dark and light.
#[test]
fn add_project_dialog() {
    use egui_kittest::kittest::Queryable;
    use rabbit_protocol::FolderSuggestion;

    let dir = out_dir();
    std::fs::create_dir_all(&dir).unwrap();
    let home = std::env::var("HOME").unwrap();
    let folder = |path: &str, git| FolderSuggestion {
        path: format!("{home}/{path}"),
        name: path.rsplit('/').next().unwrap().into(),
        git,
    };
    let recommended = vec![
        folder("projects/ultima", true),
        folder("projects/blog", true),
        folder("projects/landing", true),
        folder("scripts", true),
        folder("code/playground", true),
        folder("Documents/notes", false),
    ];
    let typed = vec![
        folder("projects/landing", true),
        folder("projects/lab-notes", false),
        folder("projects/launcher", true),
    ];
    let states = [
        ("a", "", recommended),
        ("b", "~/projects/la", typed),
        ("c", "~/projects/zz", Vec::new()),
    ];
    for theme in [Theme::Dark, Theme::Light] {
        for (name, query, folders) in &states {
            let fixture = fixtures::by_number(1).unwrap();
            let size = fixture.size;
            let mut first = true;
            let mut harness = Harness::builder()
                .with_size(size)
                .with_pixels_per_point(2.0)
                .build_ui_state(
                    move |ui, app: &mut RabbitApp| {
                        if std::mem::take(&mut first) {
                            ultima_egui::install(ui.ctx());
                        }
                        ultima_egui::set_theme(ui.ctx(), theme);
                        app.frame(ui);
                    },
                    RabbitApp::fixture(fixture),
                );
            harness.run_steps(4);
            for label in ["새 세션", "프로젝트 추가…"] {
                harness.get_by_label(label).click();
                harness.run_steps(4);
            }
            if !query.is_empty() {
                harness.event(egui::Event::Text((*query).into()));
                harness.run_steps(4);
            }
            let sidebar = &mut harness.state_mut().ui.views.sidebar;
            sidebar.folders_arrived(query, folders.clone());
            harness.run_steps(4);
            let image = harness.render().expect("render");
            let path = dir.join(format!("6-add-project-{name}-{}.png", theme.as_str()));
            image.save(&path).unwrap();
            println!("snapshot: {}", path.display());
        }
    }
}

/// The model button and menu with effort, as in the approved mockup
/// (9-effort-overview): open menu, a change waiting for the next turn
/// (desktop and phone) and a model without effort.
#[test]
fn model_and_effort() {
    use rabbit_protocol::{Effort, EffortApplication, EffortReport};

    let dir = out_dir();
    std::fs::create_dir_all(&dir).unwrap();
    for theme in [Theme::Dark, Theme::Light] {
        for name in ["menu", "next-turn", "no-effort", "phone", "phone-menu"] {
            let mut fixture = fixtures::session();
            if name.starts_with("phone") {
                let phone = fixtures::phone();
                fixture.size = phone.size;
                fixture.ui.views.shell = phone.ui.views.shell;
                fixture.ui.nav.phone_in_session = true;
            }
            let claude = &mut fixture.store.harnesses[0].models;
            for (model, shown) in claude
                .iter_mut()
                .zip(["Opus 5.5", "Sonnet 5.6", "Haiku 5.5"])
            {
                model.display_name = shown.into();
            }
            if name == "no-effort" {
                claude[2].effort_levels = Some(Vec::new());
            }
            let pay = fixture
                .store
                .sessions
                .iter_mut()
                .find(|s| s.id.0 == "s-pay");
            let pay = pay.unwrap();
            pay.status = rabbit_protocol::SessionStatus::Running;
            pay.model = "sonnet".into();
            let applied = pay.model_state.applied.as_mut().unwrap();
            applied.model = "sonnet".into();
            applied.reported = "claude-sonnet-5-6".into();
            pay.effort = Some(Effort::High);
            pay.effort_state.applied = Some(EffortApplication {
                selected: pay.effort,
                report: EffortReport::Level {
                    effort: Effort::High,
                },
                turn: 2,
            });
            match name {
                "menu" | "phone-menu" => fixture.ui.nav.picker = Some(Picker::Model),
                "next-turn" | "phone" => {
                    pay.effort = Some(Effort::Max);
                    pay.effort_state.pending = true;
                }
                _ => {
                    pay.model = "haiku".into();
                    let applied = pay.model_state.applied.as_mut().unwrap();
                    applied.model = "haiku".into();
                    applied.reported = "claude-haiku-5-5".into();
                    fixture.ui.nav.picker = Some(Picker::Model);
                }
            }
            let size = fixture.size;
            let mut app = RabbitApp::fixture(fixture);
            let mut first = true;
            let mut harness = Harness::builder()
                .with_size(size)
                .with_pixels_per_point(2.0)
                .build_ui(move |ui| {
                    if std::mem::take(&mut first) {
                        ultima_egui::install(ui.ctx());
                    }
                    ultima_egui::set_theme(ui.ctx(), theme);
                    app.frame(ui);
                });
            harness.run_steps(6);
            let image = harness.render().expect("render");
            let path = dir.join(format!("7-effort-{name}-{}.png", theme.as_str()));
            image.save(&path).unwrap();
            println!("snapshot: {}", path.display());
        }
    }
}

/// The bytes behind the terminal mockup (7): a test run and `git status`.
const SHELL_OUTPUT: &str = "\x1b[90mapi % \x1b[0mnpm test -- webhook\r\n\
\x1b[2m> vitest run webhook\x1b[0m\r\n\
\r\n \x1b[32m✓\x1b[0m webhook.test.ts (2)\r\n   \x1b[32m✓\x1b[0m \x1b[2m서명이 맞으면 200\x1b[0m\r\n   \
\x1b[32m✓\x1b[0m \x1b[2m재전송된 이벤트는 한 번만 처리\x1b[0m\r\n \x1b[31m✗\x1b[0m stripe.test.ts (1)\r\n   \
\x1b[31m✗\x1b[0m 서명이 없으면 401\r\n     \x1b[2m기대값 401, 받은 값 500\x1b[0m\r\n\r\n \
Tests  1 failed | 2 passed (3)\r\n\r\n\x1b[90mapi % \x1b[0mgit status --short\r\n \
M src/payments/charge.ts\r\n M src/payments/retry.ts\r\n?? src/payments/webhook/\r\n\
\x1b[90mapi % \x1b[0mgit commit -m \"웹훅 서명 검";

/// Colours and attributes a program may use beyond the mockup.
const PALETTE_OUTPUT: &str = "\x1b[30m30 \x1b[31m31 \x1b[32m32 \x1b[33m33 \x1b[34m34 \
\x1b[35m35 \x1b[36m36 \x1b[37m37\x1b[0m\r\n\x1b[90m90 \x1b[91m91 \x1b[92m92 \x1b[93m93 \
\x1b[94m94 \x1b[95m95 \x1b[96m96 \x1b[97m97\x1b[0m\r\n\x1b[40m 40 \x1b[41m 41 \
\x1b[42;30m 42 \x1b[0;43;30m 43 \x1b[0;44m 44 \x1b[45m 45 \x1b[46;30m 46 \x1b[0;47;30m 47 \
\x1b[0m\r\n\x1b[38;5;208m256:208 \x1b[38;2;120;200;255mtruecolor \x1b[48;2;60;40;90m bg \x1b[0m\r\n\
\x1b[1mbold\x1b[0m \x1b[3mitalic\x1b[0m \x1b[4munder\x1b[0m \x1b[9mstrike\x1b[0m \x1b[7minverse\x1b[0m\r\n\
wide: 한글 漢字 かな 👍 ✅ 🚀|\r\nascii 0123456789012345|\r\n\
┌──────┬──────┐\r\n│ box  │ ⠋⠙⠹  │\r\n└──────┴──────┘ ▀▄█▌▐░▒▓ ➜ ❯ λ\r\n\
\x1b[7m selected? \x1b[0m$ ";

/// The four states of the 터미널 tab in mockup 7, dark and light.
#[test]
fn terminal_tab() {
    use egui_kittest::kittest::Queryable;
    use rabbit_app::ui_state::RightTab;
    use rabbit_protocol::{TerminalExit, TerminalInfo};

    let dir = out_dir();
    std::fs::create_dir_all(&dir).unwrap();
    let home = std::env::var("HOME").unwrap();
    let ended = "\x1b[90mapi % \x1b[0mgit push\r\nTo github.com:me/api.git\r\n   \
                 4f1c2aa..9be07d1  main -> main\r\n\x1b[90mapi % \x1b[0mexit\r\n";
    let states = [
        ("running", Some((SHELL_OUTPUT, false)), false),
        ("wide", Some((SHELL_OUTPUT, false)), true),
        ("ended", Some((ended, true)), false),
        ("closed", None, false),
        ("palette", Some((PALETTE_OUTPUT, false)), false),
    ];
    for theme in [Theme::Dark, Theme::Light] {
        for (name, shell, wide) in states {
            let mut fixture = fixtures::by_number(1).unwrap();
            let size = fixture.size;
            let project = fixture.store.sessions.iter().find(|s| s.id.0 == "s-pay");
            let project = project.unwrap().project_id.clone();
            let known = fixture.store.projects.iter_mut().find(|p| p.id == project);
            known.unwrap().path = format!("{home}/projects/api");
            fixture.ui.nav.right_tab = RightTab::Terminal;
            fixture.ui.nav.terminal_wide = wide;
            if let Some((bytes, over)) = shell {
                let info = TerminalInfo {
                    id: "t1".into(),
                    project_id: project,
                    cols: 56,
                    rows: 40,
                    created_at: 0,
                    exited: over.then_some(TerminalExit {
                        code: Some(0),
                        signal: None,
                    }),
                };
                fixture.store.terminals.attached(&info, bytes.as_bytes());
            }
            let mut first = true;
            // The palette has characters no bundled font has. The app gets them from
            // the system's fonts (eframe adds those); this harness draws boxes.
            let mut harness = Harness::builder()
                .allow_missing_glyphs()
                .with_size(size)
                .with_pixels_per_point(2.0)
                .build_ui_state(
                    move |ui, app: &mut RabbitApp| {
                        if std::mem::take(&mut first) {
                            ultima_egui::install(ui.ctx());
                        }
                        ultima_egui::set_theme(ui.ctx(), theme);
                        app.frame(ui);
                    },
                    RabbitApp::fixture(fixture),
                );
            harness.run_steps(6);
            if matches!(name, "running" | "wide") {
                // Focused, with a syllable still composing.
                harness.get_by_label("셸 화면").click();
                harness.run_steps(3);
                harness.event(egui::Event::Ime(egui::ImeEvent::Preedit {
                    text: "증".into(),
                    active_range_chars: None,
                }));
                harness.run_steps(3);
            }
            let image = harness.render().expect("render");
            let path = dir.join(format!("7-terminal-{name}-{}.png", theme.as_str()));
            image.save(&path).unwrap();
            println!("snapshot: {}", path.display());
        }
    }
}

/// The top row beside the traffic lights (mockup 10-titlebar): panel open and
/// closed, fullscreen, the narrow window, the expanded terminal and a dialog.
/// The lights are the OS's: their place (x 12..72) stays empty here.
#[test]
fn title_bar() {
    use egui_kittest::kittest::Queryable;
    use rabbit_app::theme::layout::LIGHTS_W;
    use rabbit_app::ui_state::RightTab;

    let dir = out_dir();
    std::fs::create_dir_all(&dir).unwrap();
    let narrow = egui::vec2(390.0, 720.0);
    let smallest = egui::vec2(360.0, 480.0);
    for theme in [Theme::Dark, Theme::Light] {
        for name in [
            "open",
            "closed",
            "fullscreen",
            "narrow-list",
            "narrow-session",
            "smallest-session",
            "terminal-wide",
            "dialog",
        ] {
            let mut fixture = fixtures::session();
            fixture.ui.views.shell.lights_w = if name == "fullscreen" { 0.0 } else { LIGHTS_W };
            match name {
                "closed" => fixture.ui.nav.right_open = false,
                "narrow-list" => fixture.size = narrow,
                "narrow-session" | "smallest-session" => {
                    fixture.size = if name == "narrow-session" {
                        narrow
                    } else {
                        smallest
                    };
                    fixture.ui.nav.phone_in_session = true;
                }
                "terminal-wide" => {
                    fixture.ui.nav.right_tab = RightTab::Terminal;
                    fixture.ui.nav.terminal_wide = true;
                }
                _ => {}
            }
            let size = fixture.size;
            let mut first = true;
            let mut harness = Harness::builder()
                .with_size(size)
                .with_pixels_per_point(2.0)
                .build_ui_state(
                    move |ui, app: &mut RabbitApp| {
                        if std::mem::take(&mut first) {
                            ultima_egui::install(ui.ctx());
                        }
                        ultima_egui::set_theme(ui.ctx(), theme);
                        app.frame(ui);
                    },
                    RabbitApp::fixture(fixture),
                );
            harness.run_steps(6);
            if name == "dialog" {
                harness.get_by_label("새 세션").click();
                harness.run_steps(6);
            }
            let image = harness.render().expect("render");
            let path = dir.join(format!("10-titlebar-{name}-{}.png", theme.as_str()));
            image.save(&path).unwrap();
            println!("snapshot: {}", path.display());
        }
    }
}

/// 설정 › 원격 접속 as in mockup 8 (on with a link, off, Tailscale down, the
/// revoke question, before a link), its error states, the other tabs and the
/// narrow window.
#[test]
fn settings_screen() {
    use egui_kittest::kittest::Queryable;
    use rabbit_app::ui_state::SettingsTab;
    use rabbit_protocol::{
        Device, DeviceKind, PairingLink, PendingPairing, RemoteAccess, TailscaleState,
    };

    const DAY: u64 = 24 * 60 * 60 * 1000;
    let dir = out_dir();
    std::fs::create_dir_all(&dir).unwrap();
    let host = "https://mac-studio.tail1a2b.ts.net";
    for theme in [Theme::Dark, Theme::Light] {
        for name in [
            "on-link",
            "off",
            "tailscale-off",
            "revoke",
            "before-link",
            "consent",
            "not-installed",
            "harnesses",
            "modes",
            "phone",
        ] {
            let mut fixture = fixtures::session();
            let now = fixture.clock.now;
            let device = |id: &str, name: &str, kind, ago: u64, connected| Device {
                id: id.into(),
                name: name.into(),
                kind,
                last_seen: now - ago,
                expires_at: now - ago + 30 * DAY,
                connected,
            };
            let mut remote = RemoteAccess {
                enabled: true,
                tailscale: TailscaleState::Connected,
                address: Some(host.into()),
                devices: vec![
                    device("a", "iPhone", DeviceKind::Phone, 0, true),
                    device("b", "회사 MacBook", DeviceKind::Computer, 2 * DAY, false),
                    device("c", "iPad", DeviceKind::Phone, 24 * DAY, false),
                ],
                ..RemoteAccess::default()
            };
            if matches!(name, "off" | "tailscale-off" | "not-installed" | "consent") {
                remote = RemoteAccess {
                    tailscale: TailscaleState::Connected,
                    ..RemoteAccess::default()
                };
            }
            match name {
                "on-link" | "phone" => {
                    let expires_at = now + 582_000;
                    remote.pairing = Some(PendingPairing {
                        id: "p".into(),
                        expires_at,
                    });
                    fixture.store.pairing = Some(PairingLink {
                        id: "p".into(),
                        link: format!("{host}/pair#k7QmZt41bX9sLw2nD8vHcR5yJ3fUaE6g"),
                        expires_at,
                    });
                }
                "tailscale-off" => remote.tailscale = TailscaleState::NotConnected,
                "not-installed" => remote.tailscale = TailscaleState::NotInstalled,
                "consent" => {
                    remote.problem = Some(
                        "이 tailnet에서 Tailscale Serve가 꺼져 있어요. 관리 페이지에서 켠 뒤 다시 시도하세요"
                            .into(),
                    );
                    remote.help_url = Some("https://login.tailscale.com/f/serve".into());
                }
                _ => {}
            }
            fixture.store.remote = Some(remote);
            fixture.ui.nav.settings = Some(match name {
                "harnesses" => SettingsTab::Harnesses,
                "modes" => SettingsTab::Modes,
                _ => SettingsTab::Remote,
            });
            if name == "phone" {
                fixture.size = egui::vec2(390.0, 844.0);
                fixture.ui.views.shell = fixtures::phone().ui.views.shell;
            }
            let size = fixture.size;
            let mut first = true;
            let mut harness = Harness::builder()
                .with_size(size)
                .with_pixels_per_point(2.0)
                .build_ui_state(
                    move |ui, app: &mut RabbitApp| {
                        if std::mem::take(&mut first) {
                            ultima_egui::install(ui.ctx());
                        }
                        ultima_egui::set_theme(ui.ctx(), theme);
                        app.frame(ui);
                    },
                    RabbitApp::fixture(fixture),
                );
            harness.run_steps(6);
            if name == "revoke" {
                let cancel = harness.get_all_by_label("연결 취소").last().unwrap();
                cancel.click();
                harness.run_steps(6);
            }
            let image = harness.render().expect("render");
            let path = dir.join(format!("8-remote-{name}-{}.png", theme.as_str()));
            image.save(&path).unwrap();
            println!("snapshot: {}", path.display());
        }
    }
}
