//! Sent images in the whole app: thumbnails above the bubble, the large view
//! and how it closes.

use egui::{Event, Key, Modifiers, PointerButton, RawInput, pos2, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use rabbit_app::state::Timeline;
use rabbit_app::views::composer;
use rabbit_app::{RabbitApp, fixtures};
use rabbit_protocol::{ItemBody, TimelineItem};

const URL: &str = "/attachments/s-pay/0123456789abcdef0123456789abcdef.png";

/// The session screen with one sent message: an image and `text`.
fn app(text: &str) -> Harness<'static, RabbitApp> {
    let mut fixture = fixtures::session();
    let id = fixture.ui.nav.selected.clone().unwrap();
    let message = TimelineItem {
        id: "m".into(),
        turn: Some(1),
        parent: None,
        created_at: 0,
        body: ItemBody::UserMessage {
            text: text.into(),
            skill: None,
            queued: false,
            images: vec![URL.into()],
        },
    };
    let timeline = Timeline::from_items(vec![message], false);
    fixture.store.timelines.insert(id, timeline);
    let mut first = true;
    let mut harness = Harness::builder()
        .with_size(vec2(1200.0, 800.0))
        .build_ui_state(
            move |ui, app: &mut RabbitApp| {
                if std::mem::take(&mut first) {
                    ultima_egui::install(ui.ctx());
                    let image = egui::ColorImage::filled([400, 300], egui::Color32::GRAY);
                    rabbit_app::images::insert(ui.ctx(), URL, image);
                }
                app.frame(ui);
            },
            RabbitApp::fixture(fixture),
        );
    harness.run_steps(6);
    harness
}

fn viewing(h: &Harness<RabbitApp>) -> bool {
    h.state().ui.nav.viewer.as_deref() == Some(URL)
}

fn open(h: &mut Harness<RabbitApp>) {
    h.get_by_label("첨부 이미지 1 크게 보기").click();
    h.run_steps(4);
    assert!(viewing(h));
}

/// One frame of keys, through the app's hook as eframe runs it.
fn key(h: &mut Harness<RabbitApp>, key: Key) {
    let mut raw = RawInput {
        events: vec![Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }],
        ..RawInput::default()
    };
    let ctx = h.ctx.clone();
    eframe::App::raw_input_hook(h.state_mut(), &ctx, &mut raw);
    h.input_mut().events.extend(raw.events);
    h.step();
    h.run_steps(3);
}

fn click_at(h: &mut Harness<RabbitApp>, pos: egui::Pos2) {
    for pressed in [true, false] {
        h.event(Event::PointerMoved(pos));
        h.event(Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        });
    }
    h.run_steps(4);
}

#[test]
fn the_large_view_closes_by_cross_esc_and_a_click_beside_it() {
    let mut h = app("이 화면 왜 겹치지?");
    open(&mut h);
    h.get_by_label("이미지 닫기").click();
    h.run_steps(4);
    assert!(!viewing(&h));

    open(&mut h);
    // On the picture: stays.
    click_at(&mut h, pos2(600.0, 400.0));
    assert!(viewing(&h));
    click_at(&mut h, pos2(60.0, 400.0));
    assert!(!viewing(&h));

    open(&mut h);
    key(&mut h, Key::Escape);
    assert!(!viewing(&h));
}

/// Esc with the large view open closes it and does nothing else: the composer
/// keeps its focus and its text.
#[test]
fn esc_reaches_nothing_behind_the_large_view() {
    let mut h = app("hi");
    h.state_mut().ui.views.composer.draft = "draft".into();
    h.ctx.memory_mut(|m| m.request_focus(composer::input_id()));
    h.run_steps(2);
    h.state_mut().ui.nav.viewer = Some(URL.into());
    // The same frame the view appears: the field still has focus.
    key(&mut h, Key::Escape);
    assert!(!viewing(&h));
    assert_eq!(h.state().ui.views.composer.draft, "draft");
}

#[test]
fn a_message_without_text_has_no_bubble() {
    let h = app("");
    let with_text = app("보이는 글");
    assert!(with_text.query_by_label("보이는 글").is_some());
    let thumb = h.get_by_label("첨부 이미지 1 크게 보기").rect();
    let above = with_text.get_by_label("첨부 이미지 1 크게 보기").rect();
    // Nothing under the image but the usual space: it sits a bubble lower.
    assert!(thumb.top() > above.top() + 30.0, "{thumb:?} {above:?}");
    assert_eq!(thumb.right(), above.right());
}
