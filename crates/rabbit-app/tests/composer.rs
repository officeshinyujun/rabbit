//! Composer + pickers, driven through real egui events: the app's key filter,
//! `composer::show`, `pickers::show`, and the picker actions applied as the
//! app applies them. Everything the views ask for is recorded.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use egui::{Event, ImeEvent, Key, Modifiers, RawInput, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use rabbit_app::action::{Action, Actions};
use rabbit_app::fixtures;
use rabbit_app::fmt::Clock;
use rabbit_app::keys::{KeyContext, KeyFilter, KeyIntent};
use rabbit_app::state::Store;
use rabbit_app::ui_state::{Layout, Picker, UiState, View};
use rabbit_app::views::{composer, pickers};
use rabbit_protocol::{
    Availability, DesignDecision, DesignPhase, Effort, EffortApplication, EffortReport,
    HarnessKind, ImageFormat, Mode, Request, SessionId, SessionStatus, SessionSummary,
};

struct Bench {
    store: Store,
    ui: UiState,
    keys: KeyFilter,
    intents: Vec<KeyIntent>,
    log: Vec<Action>,
    composer_h: f32,
}

impl Bench {
    fn draft(&self) -> &str {
        &self.ui.views.composer.draft
    }

    fn requests(&self) -> Vec<&Request> {
        self.log
            .iter()
            .filter_map(|a| match a {
                Action::Request(r) => Some(r),
                _ => None,
            })
            .collect()
    }
}

/// The session screen's composer with an empty input, focused.
fn bench() -> Harness<'static, Bench> {
    let fixture = fixtures::session();
    let mut ui = fixture.ui;
    ui.views.composer.draft.clear();
    ui.views.composer.skill = None;
    let bench = Bench {
        store: fixture.store,
        ui,
        keys: KeyFilter::default(),
        intents: Vec::new(),
        log: Vec::new(),
        composer_h: 0.0,
    };
    let mut installed = false;
    let mut harness = Harness::builder()
        .with_size(vec2(800.0, 800.0))
        .build_ui_state(
            move |ui, b: &mut Bench| {
                if !installed {
                    ultima_egui::install(ui.ctx());
                    installed = true;
                    return;
                }
                let intents = std::mem::take(&mut b.intents);
                let view = View {
                    store: &b.store,
                    nav: &b.ui.nav,
                    keys: &intents,
                    clock: Clock {
                        now: 0,
                        utc_offset_secs: 0,
                    },
                    layout: Layout::Desktop,
                };
                let mut out = Actions::default();
                ui.add_space(560.0);
                let views = &mut b.ui.views;
                let anchor = composer::show(ui, &view, &mut views.composer, &mut out, |_, _| {});
                let query = views.composer.skill_query();
                pickers::show(ui.ctx(), &view, anchor, query, &mut views.pickers, &mut out);
                b.composer_h = anchor.composer.height();
                for action in out.0 {
                    match &action {
                        Action::OpenPicker(picker) => b.ui.nav.picker = Some(*picker),
                        Action::ClosePicker => b.ui.nav.picker = None,
                        Action::AttachSkill(id) => b.ui.views.composer.attach_skill(id.clone()),
                        _ => {}
                    }
                    b.log.push(action);
                }
            },
            bench,
        );
    harness.run_steps(4);
    click(&mut harness, "메시지 보내기");
    assert!(focused(&harness));
    harness
}

fn focused(h: &Harness<Bench>) -> bool {
    h.ctx.memory(|m| m.has_focus(composer::input_id()))
}

/// One frame of input, through the key filter like `raw_input_hook`.
fn send(h: &mut Harness<Bench>, events: Vec<Event>) {
    let cx = KeyContext {
        composer_focused: focused(h),
        picker_open: h.state().ui.nav.picker.is_some(),
        ..KeyContext::default()
    };
    let mut raw = RawInput {
        events,
        ..RawInput::default()
    };
    let intents = h.state_mut().keys.filter(&mut raw, cx);
    h.state_mut().intents.extend(intents);
    h.input_mut().events.extend(raw.events);
    h.step();
    h.run_steps(3);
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

fn press(h: &mut Harness<Bench>, k: Key) {
    send(h, vec![key(k, Modifiers::NONE)]);
}

fn write(h: &mut Harness<Bench>, text: &str) {
    send(h, vec![Event::Text(text.into())]);
}

fn click(h: &mut Harness<Bench>, label: &str) {
    h.get_by_label(label).click();
    h.run_steps(4);
}

fn pay() -> SessionId {
    SessionId::from("s-pay")
}

fn message(text: &str, skill: Option<&str>) -> Request {
    Request::SendMessage {
        session_id: pay(),
        text: text.into(),
        skill: skill.map(Into::into),
        images: Vec::new(),
    }
}

#[test]
fn enter_sends_and_shift_enter_breaks_the_line() {
    let mut h = bench();
    let one_line = h.state().composer_h;
    write(&mut h, "a");
    send(&mut h, vec![key(Key::Enter, Modifiers::SHIFT)]);
    write(&mut h, "b");
    assert_eq!(h.state().draft(), "a\nb");
    assert!(h.state().requests().is_empty());
    assert_eq!(h.state().composer_h, one_line + 20.0, "grows by a line");

    press(&mut h, Key::Enter);
    assert_eq!(h.state().requests(), [&message("a\nb", None)]);
    assert_eq!(h.state().draft(), "");
    assert_eq!(h.state().composer_h, one_line);
}

#[test]
fn a_long_draft_stops_growing_and_scrolls() {
    let mut h = bench();
    let one_line = h.state().composer_h;
    for _ in 0..20 {
        send(&mut h, vec![key(Key::Enter, Modifiers::SHIFT)]);
    }
    assert_eq!(h.state().composer_h, one_line + 180.0, "ten lines at most");
}

#[test]
fn enter_while_composing_korean_only_commits() {
    let mut h = bench();
    let preedit = Event::Ime(ImeEvent::Preedit {
        text: "한".into(),
        active_range_chars: None,
    });
    send(&mut h, vec![preedit]);
    let commit = Event::Ime(ImeEvent::Commit("한".into()));
    send(&mut h, vec![commit, key(Key::Enter, Modifiers::NONE)]);
    assert!(h.state().requests().is_empty());
    assert_eq!(h.state().draft(), "한");

    press(&mut h, Key::Enter);
    assert_eq!(h.state().requests(), [&message("한", None)]);
}

#[test]
fn tab_toggles_the_mode_only_from_the_input() {
    let mut h = bench();
    write(&mut h, "x");
    press(&mut h, Key::Tab);
    // The fixture session is in deck.
    let tweak = Request::SetMode {
        session_id: pay(),
        mode: Mode::Tweak,
    };
    assert_eq!(h.state().requests(), [&tweak]);
    assert_eq!(h.state().draft(), "x", "no indent");
    assert!(focused(&h), "focus stays");

    h.ctx
        .memory_mut(|m| m.surrender_focus(composer::input_id()));
    press(&mut h, Key::Tab);
    assert_eq!(h.state().requests().len(), 1);
}

#[test]
fn slash_opens_the_skill_picker_and_enter_attaches() {
    let mut h = bench();
    write(&mut h, "/");
    assert_eq!(h.state().ui.nav.picker, Some(Picker::Skill));
    press(&mut h, Key::ArrowDown);
    press(&mut h, Key::Enter);
    let composer = &h.state().ui.views.composer;
    assert_eq!(composer.skill.as_deref(), Some("visual-design"));
    assert_eq!(composer.draft, "");
    assert_eq!(h.state().ui.nav.picker, None);
    assert!(h.state().requests().is_empty(), "picking does not send");
    assert!(focused(&h));

    write(&mut h, "go");
    press(&mut h, Key::Enter);
    assert_eq!(
        h.state().requests(),
        [&message("go", Some("visual-design"))]
    );
}

#[test]
fn tab_accepts_in_the_picker_and_typing_filters() {
    let mut h = bench();
    write(&mut h, "/release");
    press(&mut h, Key::Tab);
    assert_eq!(
        h.state().ui.views.composer.skill.as_deref(),
        Some("release-notes")
    );
    assert!(h.state().requests().is_empty(), "Tab did not switch mode");
    click(&mut h, "스킬 빼기");
    assert_eq!(h.state().ui.views.composer.skill, None);
    assert!(focused(&h));
}

#[test]
fn escape_closes_the_picker_for_good() {
    let mut h = bench();
    write(&mut h, "/");
    press(&mut h, Key::Escape);
    assert_eq!(h.state().ui.nav.picker, None);
    write(&mut h, "v");
    assert_eq!(h.state().ui.nav.picker, None, "stays closed");
    assert!(focused(&h));
    // A new slash opens it again.
    send(&mut h, vec![key(Key::Backspace, Modifiers::NONE)]);
    send(&mut h, vec![key(Key::Backspace, Modifiers::NONE)]);
    write(&mut h, "/");
    assert_eq!(h.state().ui.nav.picker, Some(Picker::Skill));
}

#[test]
fn a_slash_word_without_a_skill_is_a_message() {
    let mut h = bench();
    write(&mut h, "/compact");
    assert_eq!(h.state().ui.nav.picker, None);
    press(&mut h, Key::Enter);
    assert_eq!(h.state().requests(), [&message("/compact", None)]);
}

#[test]
fn the_mode_word_switches_on_click() {
    let mut h = bench();
    click(&mut h, "deck");
    let requests = h.state().requests();
    assert!(matches!(
        requests[..],
        [Request::SetMode {
            mode: Mode::Tweak,
            ..
        }]
    ));
}

#[test]
fn model_menu_by_keyboard_and_pointer() {
    let mut h = bench();
    click(&mut h, "모델 opus 기본");
    assert_eq!(h.state().ui.nav.picker, Some(Picker::Model));
    press(&mut h, Key::ArrowDown);
    press(&mut h, Key::Enter);
    let set = |model: &str| Request::SetModel {
        session_id: pay(),
        model: model.into(),
    };
    assert_eq!(h.state().requests(), [&set("sonnet")]);
    assert_eq!(h.state().ui.nav.picker, None);

    click(&mut h, "모델 opus 기본");
    click(&mut h, "haiku");
    assert_eq!(h.state().requests(), [&set("sonnet"), &set("haiku")]);
    assert_eq!(h.state().ui.nav.picker, None);
    assert!(focused(&h));
}

#[test]
fn another_ready_harness_opens_a_new_session() {
    let mut h = bench();
    let other = &mut h.state_mut().store.harnesses[1];
    other.availability = Availability::Ready {
        version: "2".into(),
    };
    h.run_steps(2);
    click(&mut h, "모델 opus 기본");
    click(&mut h, "deepseek-v3.1");
    let project = h.state().store.sessions.iter().find(|s| s.id == pay());
    let create = Request::CreateSession {
        project_id: project.unwrap().project_id.clone(),
        harness: HarnessKind::OpenCode,
        model: "deepseek-v3.1".into(),
    };
    assert_eq!(h.state().requests(), [&create]);
    assert_eq!(h.state().ui.nav.picker, None);
}

#[test]
fn stop_and_send_buttons() {
    let mut h = bench();
    click(&mut h, "중단");
    assert_eq!(
        h.state().requests(),
        [&Request::Interrupt { session_id: pay() }]
    );
    // Stop takes the send button's place while the turn runs.
    assert!(!has(&h, "보내기"));
    edit(&mut h, |s| s.status = SessionStatus::Idle);
    assert!(!has(&h, "중단"));
    write(&mut h, "hi");
    click(&mut h, "보내기");
    assert_eq!(h.state().requests()[1], &message("hi", None));
    assert!(focused(&h));
}

#[test]
fn a_shield_shows_while_everything_is_allowed_and_opens_its_switch() {
    let mut h = bench();
    assert!(!has(&h, "모든 명령 자동 허용 켜짐"));
    h.state_mut().store.allow_all = true;
    h.run_steps(3);
    click(&mut h, "모든 명령 자동 허용 켜짐");
    assert!(h.state().log.iter().any(|a| matches!(
        a,
        Action::ShowSettings(Some(rabbit_app::ui_state::SettingsTab::Permissions))
    )));
}

#[test]
fn arrow_up_brings_back_sent_messages() {
    let mut h = bench();
    edit(&mut h, |s| s.status = SessionStatus::Idle);
    for text in ["first", "second"] {
        write(&mut h, text);
        press(&mut h, Key::Enter);
    }
    assert_eq!(h.state().draft(), "");
    press(&mut h, Key::ArrowUp);
    assert_eq!(h.state().draft(), "second");
    press(&mut h, Key::ArrowUp);
    assert_eq!(h.state().draft(), "first");
    press(&mut h, Key::ArrowUp);
    assert_eq!(h.state().draft(), "first");
    press(&mut h, Key::ArrowDown);
    assert_eq!(h.state().draft(), "second");
    press(&mut h, Key::ArrowDown);
    assert_eq!(h.state().draft(), "");
    // Text being written keeps its arrows.
    write(&mut h, "typing");
    press(&mut h, Key::ArrowUp);
    assert_eq!(h.state().draft(), "typing");
}

#[test]
fn text_during_mockup_review_asks_for_changes() {
    let mut h = bench();
    let session = &mut h.state_mut().store.sessions;
    let session = session.iter_mut().find(|s| s.id == pay()).unwrap();
    session.design.phase = DesignPhase::AwaitingApproval;
    h.run_steps(2);
    write(&mut h, "bigger");
    press(&mut h, Key::Enter);
    let changes = Request::DecideDesign {
        session_id: pay(),
        decision: DesignDecision::RequestChanges {
            feedback: "bigger".into(),
        },
        images: Vec::new(),
    };
    assert_eq!(h.state().requests(), [&changes]);
}

#[test]
fn each_session_keeps_its_own_draft() {
    let mut h = bench();
    write(&mut h, "for payments");
    h.state_mut().ui.nav.selected = Some(SessionId::from("s-onb"));
    h.run_steps(2);
    assert_eq!(h.state().draft(), "");
    h.state_mut().ui.nav.selected = Some(pay());
    h.run_steps(2);
    assert_eq!(h.state().draft(), "for payments");
}

// ---------------------------------------------------------------------------
// Images

/// ⌘V of an image as the integration delivers it (egui-winit, no text on the
/// clipboard).
fn paste_image(width: usize, height: usize) -> Event {
    let pixels = egui::ColorImage::filled([width, height], egui::Color32::from_rgb(9, 8, 7));
    Event::PasteImage(Arc::new(pixels))
}

/// Converting runs on a thread.
fn converted(h: &mut Harness<Bench>) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        h.run_steps(2);
        if !h.state().ui.views.composer.converting() {
            return;
        }
        assert!(Instant::now() < deadline, "still converting");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn attached(h: &Harness<Bench>) -> usize {
    h.state().ui.views.composer.images.len()
}

fn toasts<'a>(h: &'a Harness<Bench>) -> Vec<&'a str> {
    h.state()
        .log
        .iter()
        .filter_map(|a| match a {
            Action::Toast(t) => Some(t.as_str()),
            _ => None,
        })
        .collect()
}

/// The uploads of `requests`: their ids and the images' sizes, checked to be
/// what the protocol asks for.
fn uploads(requests: &[&Request]) -> Vec<(String, (u32, u32))> {
    requests
        .iter()
        .filter_map(|r| match r {
            Request::UploadImage {
                session_id,
                image_id,
                format,
                data,
            } => {
                assert_eq!(session_id, &pay());
                assert_eq!(*format, ImageFormat::Png);
                assert_eq!(image_id.len(), 32);
                assert!(image_id.bytes().all(|c| b"0123456789abcdef".contains(&c)));
                let image = image::load_from_memory(&data.0).unwrap();
                Some((image_id.clone(), (image.width(), image.height())))
            }
            _ => None,
        })
        .collect()
}

fn sent_images<'a>(requests: &[&'a Request]) -> (&'a str, &'a [String]) {
    match requests.last() {
        Some(Request::SendMessage { text, images, .. }) => (text, images),
        other => panic!("the message goes last: {other:?}"),
    }
}

#[test]
fn an_image_alone_can_be_sent_and_the_uploads_go_first() {
    let mut h = bench();
    edit(&mut h, |s| s.status = SessionStatus::Idle);
    // Nothing to send yet.
    click(&mut h, "보내기");
    assert!(h.state().requests().is_empty());

    send(&mut h, vec![paste_image(3, 2)]);
    send(&mut h, vec![paste_image(5, 4)]);
    converted(&mut h);
    assert_eq!(attached(&h), 2);
    click(&mut h, "보내기");

    let requests = h.state().requests();
    assert_eq!(requests.len(), 3, "{requests:?}");
    assert!(matches!(requests[0], Request::UploadImage { .. }));
    assert!(matches!(requests[1], Request::UploadImage { .. }));
    let uploaded = uploads(&requests);
    assert_eq!([uploaded[0].1, uploaded[1].1], [(3, 2), (5, 4)]);
    assert_ne!(uploaded[0].0, uploaded[1].0);
    let (text, images) = sent_images(&requests);
    assert_eq!(text, "");
    assert_eq!(images, [uploaded[0].0.clone(), uploaded[1].0.clone()]);
    assert_eq!(attached(&h), 0);
}

#[test]
fn enter_waits_until_every_image_is_converted() {
    let mut h = bench();
    write(&mut h, "look");
    let waiting = composer::Slot {
        key: u64::MAX,
        image: None,
    };
    h.state_mut().ui.views.composer.images.push(waiting);
    press(&mut h, Key::Enter);
    assert!(h.state().requests().is_empty());
    assert_eq!(h.state().draft(), "look");
}

#[test]
fn the_cross_takes_one_image_out() {
    let mut h = bench();
    send(&mut h, vec![paste_image(3, 2), paste_image(5, 4)]);
    converted(&mut h);
    click(&mut h, "이미지 1 빼기");
    assert_eq!(attached(&h), 1);
    write(&mut h, "이거");
    press(&mut h, Key::Enter);
    let requests = h.state().requests();
    let uploaded = uploads(&requests);
    assert_eq!(uploaded.len(), 1);
    assert_eq!(uploaded[0].1, (5, 4));
    assert_eq!(
        sent_images(&requests),
        ("이거", &[uploaded[0].0.clone()][..])
    );
}

#[test]
fn each_session_keeps_its_own_images() {
    let mut h = bench();
    send(&mut h, vec![paste_image(3, 2)]);
    // Left before the conversion is taken in: it still lands on its session.
    let other = SessionId::from("s-onb");
    h.state_mut().ui.nav.selected = Some(other.clone());
    h.run_steps(2);
    assert_eq!(attached(&h), 0);
    std::thread::sleep(Duration::from_millis(500));
    h.run_steps(2);
    assert_eq!(attached(&h), 0);
    h.state_mut().ui.nav.selected = Some(pay());
    h.run_steps(2);
    converted(&mut h);
    assert_eq!(attached(&h), 1);
    assert!(h.state().ui.views.composer.images[0].image.is_some());
}

#[test]
fn no_more_than_six_and_unreadable_files_are_told() {
    let mut h = bench();
    h.input_mut()
        .dropped_files
        .push(file("notes.pdf", b"%PDF-1.7"));
    h.run_steps(2);
    converted(&mut h);
    assert_eq!(attached(&h), 0);
    assert_eq!(
        toasts(&h),
        ["PNG · JPEG · GIF · WebP만 첨부할 수 있어요 · notes.pdf"]
    );

    h.state_mut().log.clear();
    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbImage::new(2, 2)
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    for n in 0..8 {
        let dropped = file(&format!("{n}.png"), png.get_ref());
        h.input_mut().dropped_files.push(dropped);
    }
    h.run_steps(2);
    converted(&mut h);
    assert_eq!(attached(&h), 6);
    assert_eq!(toasts(&h), ["이미지는 한 번에 6장까지 첨부할 수 있어요"]);
}

#[test]
fn a_paste_into_the_shell_is_not_attached() {
    let mut h = bench();
    let terminal = rabbit_app::views::right_panel::terminal_id();
    h.ctx.memory_mut(|m| m.request_focus(terminal));
    h.input_mut().events.push(paste_image(3, 2));
    h.step();
    assert_eq!(attached(&h), 0);
}

#[test]
fn a_change_request_takes_images_along() {
    let mut h = bench();
    let session = &mut h.state_mut().store.sessions;
    let session = session.iter_mut().find(|s| s.id == pay()).unwrap();
    session.design.phase = DesignPhase::AwaitingApproval;
    h.run_steps(2);
    send(&mut h, vec![paste_image(3, 2)]);
    converted(&mut h);
    write(&mut h, "bigger");
    press(&mut h, Key::Enter);
    let requests = h.state().requests();
    let ids: Vec<_> = uploads(&requests).into_iter().map(|u| u.0).collect();
    assert_eq!(ids.len(), 1);
    let changes = Request::DecideDesign {
        session_id: pay(),
        decision: DesignDecision::RequestChanges {
            feedback: "bigger".into(),
        },
        images: ids,
    };
    assert_eq!(requests.last(), Some(&&changes));
}

#[derive(Debug)]
struct Dropped {
    path: PathBuf,
    bytes: Vec<u8>,
}

impl egui::DroppedFile for Dropped {
    fn path(&self) -> &Path {
        &self.path
    }

    fn bytes(&self) -> Result<Vec<u8>, String> {
        Ok(self.bytes.clone())
    }
}

fn file(name: &str, bytes: &[u8]) -> egui::DroppedFileHandle {
    Arc::new(Dropped {
        path: name.into(),
        bytes: bytes.to_vec(),
    })
}

/// Change the fixture's session ("s-pay", running turn 2, model "opus").
fn edit(h: &mut Harness<Bench>, change: impl FnOnce(&mut SessionSummary)) {
    let sessions = &mut h.state_mut().store.sessions;
    change(sessions.iter_mut().find(|s| s.id == pay()).unwrap());
    h.run_steps(3);
}

/// What `opus` says it takes.
fn levels(h: &mut Harness<Bench>, levels: Option<&[Effort]>) {
    let models = &mut h.state_mut().store.harnesses[0].models;
    let opus = models.iter_mut().find(|m| m.id == "opus").unwrap();
    opus.effort_levels = levels.map(<[_]>::to_vec);
    h.run_steps(3);
}

/// The harness confirmed `turn` with `selected` and runs `report`.
fn ran(s: &mut SessionSummary, selected: Option<Effort>, report: EffortReport, turn: u32) {
    s.effort_state.applied = Some(EffortApplication {
        selected,
        report,
        turn,
    });
}

fn has(h: &Harness<Bench>, label: &str) -> bool {
    h.query_by_label(label).is_some()
}

fn set_effort(effort: Option<Effort>) -> Request {
    Request::SetEffort {
        session_id: pay(),
        effort,
    }
}

#[test]
fn the_menu_sets_the_effort_and_the_button_says_it() {
    let mut h = bench();
    click(&mut h, "모델 opus 기본");
    for word in ["기본", "Low", "Medium", "High", "XHigh", "Max"] {
        assert!(has(&h, &format!("effort {word}")), "{word}");
    }
    // Picking what is already selected asks for nothing.
    click(&mut h, "effort 기본");
    assert!(h.state().requests().is_empty());
    assert_eq!(h.state().ui.nav.picker, None);

    click(&mut h, "모델 opus 기본");
    click(&mut h, "effort High");
    assert_eq!(h.state().requests(), [&set_effort(Some(Effort::High))]);
    assert_eq!(h.state().ui.nav.picker, None);
    assert!(focused(&h));

    edit(&mut h, |s| s.effort = Some(Effort::High));
    click(&mut h, "모델 opus High");
    click(&mut h, "effort 기본");
    assert_eq!(h.state().requests()[1], &set_effort(None));
}

#[test]
fn only_the_reported_levels_are_offered() {
    let mut h = bench();
    levels(&mut h, Some(&[Effort::Low, Effort::High]));
    click(&mut h, "모델 opus 기본");
    for word in ["기본", "Low", "High"] {
        assert!(has(&h, &format!("effort {word}")), "{word}");
    }
    for word in ["Medium", "XHigh", "Max"] {
        assert!(!has(&h, &format!("effort {word}")), "{word}");
    }
}

#[test]
fn a_model_without_effort_shows_none() {
    let mut h = bench();
    levels(&mut h, Some(&[]));
    click(&mut h, "모델 opus");
    assert_eq!(h.state().ui.nav.picker, Some(Picker::Model));
    assert!(!has(&h, "effort 기본") && !has(&h, "effort High"));

    // Or the harness says so only once it has run it.
    levels(&mut h, None);
    assert!(has(&h, "effort High"));
    edit(&mut h, |s| ran(s, None, EffortReport::Unsupported, 2));
    assert!(!has(&h, "effort High"));
    assert!(has(&h, "모델 opus"));
}

#[test]
fn a_change_during_a_turn_says_what_runs_now() {
    let mut h = bench();
    let note = "다음 턴부터 · 지금 High";
    let high = EffortReport::Level {
        effort: Effort::High,
    };
    edit(&mut h, |s| {
        ran(s, Some(Effort::High), high, 2);
        s.effort = Some(Effort::Max);
        s.effort_state.pending = true;
    });
    assert!(has(&h, "모델 opus Max"));
    assert!(has(&h, note));

    // Not while idle.
    edit(&mut h, |s| s.status = SessionStatus::Idle);
    assert!(!has(&h, note));

    // Before the harness confirms the running turn (2), `applied` is the
    // previous turn's and says nothing about this one.
    edit(&mut h, |s| {
        s.status = SessionStatus::Running;
        ran(s, Some(Effort::High), high, 1);
    });
    assert!(!has(&h, note));

    // A model picked during the turn, too.
    edit(&mut h, |s| {
        ran(s, Some(Effort::Max), high, 2);
        s.model = "sonnet".into();
        s.model_state.pending = true;
    });
    assert!(has(&h, "다음 턴부터 · 지금 opus"));
}

#[test]
fn a_capped_effort_shows_what_runs() {
    let mut h = bench();
    edit(&mut h, |s| {
        s.effort = Some(Effort::Max);
        let high = EffortReport::Level {
            effort: Effort::High,
        };
        ran(s, Some(Effort::Max), high, 2);
    });
    assert!(has(&h, "모델 opus High"));
    assert!(!has(&h, "다음 턴부터 · 지금 High"), "nothing is waiting");
}
