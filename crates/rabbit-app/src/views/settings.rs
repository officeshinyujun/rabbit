//! 설정 page (mockup 8): 하네스 · 모델, 모드 and 원격 접속, in place of the
//! session. Remote access has no events, so its tab asks the daemon again
//! while it is shown. Owner: settings author.

use egui::{
    Align, Color32, CornerRadius, Frame, Layout, Margin, Rect, Role, ScrollArea, Sense, Shape, Ui,
    UiBuilder, WidgetInfo, pos2, vec2,
};
use rabbit_protocol::{
    Device, DeviceKind, Mode, PairingLink, RemoteAccess, Request, TailscaleState, Timestamp,
};
use ultima_egui::icons;
use ultima_egui::prelude::{Button, Size, Switch};
use ultima_egui::tokens::TypeStyle;

use super::header::{connection_label, harness_name, touch_button};
use super::sidebar::{
    Row, SidebarState, availability, note, pair, plain_row, row, section, segment,
};
use super::{glyph, icon_button, mono, surface, text};
use crate::action::{Action, Actions};
use crate::chrome;
use crate::theme::{self, icon, layout, space};
use crate::ui_state::{Layout as ScreenLayout, SettingsTab, View};

/// The centred column.
const COLUMN_W: f32 = 560.0;
/// The QR code's white square.
const QR_SIDE: f32 = 161.0;
/// Below this width the QR code sits above its text.
const QR_BESIDE_W: f32 = 440.0;
const DEVICE_ROW_H: f32 = 32.0;
/// Seconds between questions while the remote tab is shown.
const POLL: f64 = 2.0;
const DAY_MS: u64 = 24 * 60 * 60 * 1000;
/// Say when a device expires once it is this close.
const EXPIRY_NOTICE_DAYS: u64 = 7;

#[derive(Debug, Default)]
pub struct SettingsState {
    /// The device whose 연결 취소 waits for a second click.
    asking: Option<String>,
    /// What the switch was set to, until the daemon answers.
    switching: Option<bool>,
    /// When the daemon was last asked (egui seconds).
    asked_at: Option<f64>,
    /// What the 모든 명령 자동 허용 switch was set to, until the daemon answers.
    allowing: Option<bool>,
}

impl SettingsState {
    /// The daemon answered `SetRemoteAccess`.
    pub fn switched(&mut self) {
        self.switching = None;
    }

    /// The daemon answered `SetAllowAll`.
    pub fn allowed(&mut self) {
        self.allowing = None;
    }
}

/// `ui` is everything right of the sidebar (the whole screen on a phone).
pub fn show(
    ui: &mut Ui,
    view: &View,
    tab: SettingsTab,
    state: &mut SettingsState,
    sidebar: &mut SidebarState,
    out: &mut Actions,
) {
    ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
    let body = head(ui, view, out);
    let mut body = ui.new_child(
        UiBuilder::new()
            .max_rect(body)
            .layout(Layout::top_down(Align::Min)),
    );
    ScrollArea::vertical()
        .id_salt("rabbit.settings")
        .auto_shrink(false)
        .show(&mut body, |ui| {
            let room = ui.available_width() - 2.0 * space::LG;
            let width = room.min(COLUMN_W);
            let left = (ui.available_width() - width) / 2.0;
            let column = Rect::from_min_size(
                ui.cursor().min + vec2(left, space::SM),
                vec2(width, f32::INFINITY),
            );
            let mut column = ui.new_child(
                UiBuilder::new()
                    .max_rect(column)
                    .layout(Layout::top_down(Align::Min)),
            );
            column_of(&mut column, view, tab, state, sidebar, out);
            let used = column.min_rect();
            ui.allocate_rect(used, Sense::hover());
        });
}

fn column_of(
    ui: &mut Ui,
    view: &View,
    tab: SettingsTab,
    state: &mut SettingsState,
    sidebar: &mut SidebarState,
    out: &mut Actions,
) {
    ui.spacing_mut().item_spacing = vec2(space::SM, 0.0);
    tabs(ui, tab, out);
    ui.add_space(space::LG);
    match tab {
        SettingsTab::Harnesses => harnesses(ui, view, sidebar, out),
        SettingsTab::Modes => modes(ui, view),
        SettingsTab::Permissions => permissions(ui, view, state, out),
        SettingsTab::Remote => remote(ui, view, state, out),
    }
    ui.add_space(space::XL);
}

/// The top row: "설정", with a way back where there is no sidebar. Returns
/// what is left below it.
fn head(ui: &mut Ui, view: &View, out: &mut Actions) -> Rect {
    let p = theme::palette(ui.ctx());
    let full = ui.max_rect();
    let phone = view.layout == ScreenLayout::Phone;
    let lights = chrome::lights(ui.ctx());
    let touch = phone && lights == 0.0;
    let height = if touch {
        layout::PHONE_HEADER_H
    } else {
        layout::HEADER_H
    };
    let strip = Rect::from_min_size(full.min, vec2(full.width(), height));
    let left = if phone {
        (strip.left() + space::XS).max(ui.ctx().content_rect().left() + lights)
    } else {
        strip.left() + space::LG
    };
    let inner = Rect::from_min_max(pos2(left, strip.top()), strip.max);
    let mut row = ui.new_child(
        UiBuilder::new()
            .max_rect(inner)
            .layout(Layout::left_to_right(Align::Center)),
    );
    row.spacing_mut().item_spacing.x = space::XS;
    if phone {
        let back = if touch {
            touch_button(&mut row, icons::CHEVRON_LEFT, "뒤로", false)
        } else {
            icon_button(&mut row, icons::CHEVRON_LEFT, "뒤로", false, true)
        };
        if back.clicked() {
            out.push(Action::ShowSettings(None));
        }
    }
    text(&mut row, "설정", theme::text::TITLE, p.text);
    Rect::from_min_max(pos2(full.left(), strip.bottom()), full.max)
}

fn tabs(ui: &mut Ui, shown: SettingsTab, out: &mut Actions) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = space::XS;
        for (tab, label) in [
            (SettingsTab::Harnesses, "하네스 · 모델"),
            (SettingsTab::Modes, "모드"),
            (SettingsTab::Permissions, "권한"),
            (SettingsTab::Remote, "원격 접속"),
        ] {
            if segment(ui, label, tab == shown).clicked() && tab != shown {
                out.push(Action::ShowSettings(Some(tab)));
            }
        }
    });
}

fn button(ui: &mut Ui, button: Button) -> bool {
    ui.add(button.size(Size::Sm)).clicked()
}

fn harnesses(ui: &mut Ui, view: &View, sidebar: &mut SidebarState, out: &mut Actions) {
    section(ui, "연결");
    let machine = view
        .store
        .environment
        .as_ref()
        .map_or("서버", |e| e.name.as_str());
    pair(ui, machine, connection_label(&view.store.connection));

    section(ui, "하네스");
    for harness in &view.store.harnesses {
        pair(
            ui,
            harness_name(harness.kind),
            &availability(&harness.availability),
        );
    }
    ui.add_space(space::XS);
    let recheck = Button::new("다시 확인").soft().enabled(view.can_act());
    if button(ui, recheck) {
        out.request(Request::RefreshHarnesses);
    }

    section(ui, "프로젝트");
    ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
    for project in &view.store.projects {
        let note = if project.trusted {
            project.path.clone()
        } else {
            format!("신뢰 필요 · {}", project.path)
        };
        // A trusted folder is just a line; an untrusted one asks again.
        let response = if project.trusted {
            plain_row(ui, &project.name, &note)
        } else {
            row(
                ui,
                Row::new(&project.name, layout::ROW_H).meta(&note, false),
            )
        };
        if response.on_hover_text(&project.path).clicked() && !project.trusted {
            sidebar.ask_trust(project.path.clone());
        }
    }
    let add = Row::new("프로젝트 추가…", layout::ROW_H).icon(icons::PLUS);
    if row(ui, add).clicked() {
        sidebar.add_project();
    }
}

fn modes(ui: &mut Ui, view: &View) {
    let p = theme::palette(ui.ctx());
    for mode in [Mode::Tweak, Mode::Deck] {
        let name = match mode {
            Mode::Tweak => "tweak",
            Mode::Deck => "deck",
        };
        let source = view
            .store
            .sessions
            .iter()
            .filter_map(|s| s.mode.applied.as_ref())
            .filter(|a| a.mode == mode)
            .max_by_key(|a| a.source_modified_at)
            .map_or("첫 턴 뒤에 원본 경로가 보여요", |a| {
                &a.source_path
            });
        pair(ui, name, source);
    }
    ui.add_space(space::SM);
    let how = "입력창에서 Tab으로 전환해요";
    note(ui, how, theme::text::META, p.text_faint);
}

// ---------------------------------------------------------------------------
// 권한
// ---------------------------------------------------------------------------

fn permissions(ui: &mut Ui, view: &View, state: &mut SettingsState, out: &mut Actions) {
    let p = theme::palette(ui.ctx());
    let current = view.store.allow_all;
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = space::MD;
        let mut on = state.allowing.unwrap_or(current);
        let enabled = view.can_act() && state.allowing.is_none();
        let toggle = Switch::without_label(&mut on, "모든 명령 자동 허용").enabled(enabled);
        if ui.add(toggle).changed() {
            state.allowing = Some(on);
            out.request(Request::SetAllowAll { enabled: on });
        }
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = space::SM;
            let title = if current {
                "모든 명령 자동 허용 켜짐"
            } else {
                "모든 명령 자동 허용 꺼짐"
            };
            text(ui, title, theme::text::BODY_STRONG, p.text);
            let what = if current {
                "승인 카드 없이 모든 도구를 바로 실행해요. 질문 카드는 계속 떠요."
            } else {
                "지금은 Claude Code가 파일 수정이나 명령 실행 전에 승인 카드로 물어봐요. 켜면 묻지 않고 모두 허용해요."
            };
            wrapped(ui, what, theme::text::META, p.text_muted);
            if current {
                ui.add_space(space::SM);
                ui.horizontal(|ui| {
                    glyph(ui, icons::SHIELD_ALERT, icon::LG, p.danger);
                    let full = "묻지 않고 파일을 고치고 명령을 실행해요. 이 Mac 전체 권한과 같아요.";
                    wrapped(ui, full, theme::text::META, p.text_muted);
                });
            }
        });
    });
}

// ---------------------------------------------------------------------------
// 원격 접속
// ---------------------------------------------------------------------------

fn remote(ui: &mut Ui, view: &View, state: &mut SettingsState, out: &mut Actions) {
    let p = theme::palette(ui.ctx());
    if cfg!(target_arch = "wasm32") {
        let here = "원격 접속 설정은 Mac의 rabbit에서만 바꿀 수 있어요.";
        note(ui, here, theme::text::META, p.text_muted);
        return;
    }
    poll(ui, view, state, out);
    let Some(access) = &view.store.remote else {
        let waiting = if view.can_act() {
            "원격 접속 상태를 확인하고 있어요"
        } else {
            "서버에 연결되면 보여요"
        };
        note(ui, waiting, theme::text::META, p.text_faint);
        return;
    };
    switch(ui, view, access, state, out);
    let connected = access.tailscale == TailscaleState::Connected;
    if access.enabled {
        ui.add_space(space::LG);
        address(ui, access, out);
    }
    if trouble(access).is_some() || access.problem.is_some() {
        ui.add_space(space::LG);
        problem(ui, view, access, out);
    }
    if access.enabled && connected {
        ui.add_space(space::LG);
        pairing(ui, view, access, out);
    }
    if !access.devices.is_empty() {
        ui.add_space(space::LG);
        devices(ui, view, &access.devices, state, out);
    } else if access.enabled {
        ui.add_space(space::LG);
        note(ui, "연결된 기기가 없어요", theme::text::META, p.text_faint);
    }
    if access.enabled || !access.devices.is_empty() {
        ui.add_space(space::LG);
        ui.horizontal(|ui| {
            ui.add_space(space::MD);
            glyph(ui, icons::SHIELD_ALERT, icon::LG, p.icon_muted);
            let full = "연결된 기기는 터미널까지 열 수 있어요. 이 Mac 전체 권한과 같아요.";
            wrapped(ui, full, theme::text::META, p.text_muted);
        });
    }
}

fn poll(ui: &Ui, view: &View, state: &mut SettingsState, out: &mut Actions) {
    if !view.can_act() {
        state.asked_at = None;
        return;
    }
    let now = ui.input(|i| i.time);
    let since = state.asked_at.map(|at| now - at);
    if since.is_none_or(|s| s >= POLL) {
        // Coming to the tab looks at Tailscale; staying on it may use what
        // was seen a moment ago.
        let refresh = since.is_none_or(|s| s >= 2.0 * POLL);
        out.request(Request::GetRemoteAccess { refresh });
        state.asked_at = Some(now);
    }
    ui.ctx()
        .request_repaint_after(std::time::Duration::from_secs_f64(POLL));
}

/// Text that wraps to the width left.
fn wrapped(ui: &mut Ui, s: &str, style: TypeStyle, color: Color32) {
    let rich = egui::RichText::new(s).font(theme::font(style)).color(color);
    ui.add(egui::Label::new(rich).wrap().selectable(false));
}

fn switch(
    ui: &mut Ui,
    view: &View,
    access: &RemoteAccess,
    state: &mut SettingsState,
    out: &mut Actions,
) {
    let p = theme::palette(ui.ctx());
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = space::MD;
        let mut on = state.switching.unwrap_or(access.enabled);
        let enabled = view.can_act() && state.switching.is_none();
        let toggle = Switch::without_label(&mut on, "원격 접속").enabled(enabled);
        if ui.add(toggle).changed() {
            state.switching = Some(on);
            state.asking = None;
            out.request(Request::SetRemoteAccess { enabled: on });
        }
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = space::SM;
            let title = match (state.switching, access.enabled) {
                (Some(true), false) => "원격 접속 켜는 중…",
                (Some(false), true) => "원격 접속 끄는 중…",
                (_, true) => "원격 접속 켜짐",
                (_, false) => "원격 접속 꺼짐",
            };
            text(ui, title, theme::text::BODY_STRONG, p.text);
            let what = if access.enabled {
                "내 Tailscale 네트워크 안의 기기만 들어올 수 있어요. 공인 포트는 열지 않아요."
            } else {
                "지금은 이 Mac에서만 열 수 있어요. 켜면 내 Tailscale 네트워크의 기기에서도 열려요."
            };
            wrapped(ui, what, theme::text::META, p.text_muted);
            if access.enabled {
                let left = "충돌이나 정전 뒤에는 Tailscale serve 설정이 남아 있을 수 있어요.";
                wrapped(ui, left, theme::text::META, p.text_muted);
            }
        });
    });
}

/// A group on its own surface.
fn group(ui: &mut Ui, contents: impl FnOnce(&mut Ui)) {
    let p = theme::palette(ui.ctx());
    let pad = Margin::same(space::MD as i8);
    surface(p.card, theme::radius::CARD, pad).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing = vec2(space::SM, space::SM);
        // Rows are as high as their text or button.
        ui.spacing_mut().interact_size.y = theme::text::META.line_height;
        contents(ui);
    });
}

fn address(ui: &mut Ui, access: &RemoteAccess, out: &mut Actions) {
    let p = theme::palette(ui.ctx());
    let Some(address) = &access.address else {
        return;
    };
    group(ui, |ui| {
        ui.horizontal(|ui| {
            text(ui, "주소", theme::text::LABEL, p.text_muted);
            let (mark, state) = match access.tailscale {
                TailscaleState::Connected => (icons::CHECK, "Tailscale 연결됨"),
                TailscaleState::Unknown => (icons::REFRESH_CW, "Tailscale 확인 중"),
                _ => (icons::UNPLUG, "Tailscale 연결 안 됨"),
            };
            glyph(ui, mark, icon::MD, p.icon_muted);
            text(ui, state, theme::text::META, p.text_muted);
        });
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = space::XS;
            ui.set_height(layout::ICON_BUTTON);
            mono(ui, address.as_str(), theme::text::MONO_MD + 1.0, p.text);
            if icon_button(ui, icons::COPY, "주소 복사", false, true).clicked() {
                out.push(Action::CopyText(address.clone()));
                out.push(Action::Toast("주소를 복사했어요".into()));
            }
        });
    });
}

/// What keeps Tailscale from serving.
fn trouble(access: &RemoteAccess) -> Option<&'static str> {
    Some(match access.tailscale {
        TailscaleState::Unknown | TailscaleState::Connected => return None,
        TailscaleState::NotInstalled => {
            "Tailscale이 설치되어 있지 않아요. 설치하고 로그인한 뒤 다시 확인하세요."
        }
        TailscaleState::NotConnected => {
            "Tailscale에 연결되어 있지 않아요. Tailscale을 켠 뒤 다시 확인하세요."
        }
        TailscaleState::HttpsDisabled => {
            "tailnet에 HTTPS 인증서가 꺼져 있어요. Tailscale 관리 페이지의 DNS에서 MagicDNS와 HTTPS를 켠 뒤 다시 확인하세요."
        }
    })
}

fn problem(ui: &mut Ui, view: &View, access: &RemoteAccess, out: &mut Actions) {
    let p = theme::palette(ui.ctx());
    group(ui, |ui| {
        for (mark, line) in [
            (icons::UNPLUG, trouble(access)),
            (icons::TRIANGLE_ALERT, access.problem.as_deref()),
        ] {
            let Some(line) = line else {
                continue;
            };
            ui.horizontal(|ui| {
                glyph(ui, mark, icon::LG, p.icon_muted);
                wrapped(ui, line, theme::text::META, p.text);
            });
        }
        ui.horizontal(|ui| {
            let again = Button::new("다시 확인")
                .soft()
                .leading_icon(icons::REFRESH_CW)
                .enabled(view.can_act());
            if button(ui, again) {
                out.request(Request::GetRemoteAccess { refresh: true });
            }
            if let Some(url) = &access.help_url
                && button(ui, Button::new("관리 페이지 열기").ghost())
            {
                out.push(Action::OpenUrl(url.clone()));
            }
        });
    });
}

/// The link this window made, while the daemon still takes it.
fn open_link<'a>(view: &View<'a>, access: &RemoteAccess) -> Option<&'a PairingLink> {
    let link = view.store.pairing.as_ref()?;
    let pending = access.pairing.as_ref()?;
    (pending.id == link.id && link.expires_at > view.clock.now).then_some(link)
}

fn pairing(ui: &mut Ui, view: &View, access: &RemoteAccess, out: &mut Actions) {
    let p = theme::palette(ui.ctx());
    let link = open_link(view, access);
    group(ui, |ui| {
        text(ui, "새 기기 연결", theme::text::LABEL, p.text_muted);
        let Some(link) = link else {
            ui.horizontal(|ui| {
                let make = Button::new("연결 링크 만들기")
                    .leading_icon(icons::QR_CODE)
                    .enabled(view.can_act());
                if button(ui, make) {
                    out.request(Request::CreatePairing);
                }
                let once = "10분 안에 한 번만 쓸 수 있어요";
                text(ui, once, theme::text::META, p.text_muted);
            });
            return;
        };
        // The countdown.
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_secs(1));
        let how = |ui: &mut Ui, out: &mut Actions| {
            ui.spacing_mut().item_spacing = vec2(space::SM, space::SM);
            let scan = "폰 카메라로 찍거나 링크를 보내세요";
            text(ui, scan, theme::text::BODY, p.text);
            let short = egui::RichText::new(shortened(&link.link))
                .font(theme::mono(theme::text::MONO_MD))
                .color(p.text_muted);
            ui.add(egui::Label::new(short).truncate().selectable(false));
            let left = link
                .expires_at
                .saturating_sub(view.clock.now)
                .div_ceil(1000);
            let count = format!("{}:{:02} 남음 · 한 번만 쓸 수 있어요", left / 60, left % 60);
            text(ui, count, theme::text::META, p.text_muted);
            ui.horizontal(|ui| {
                let copy = Button::new("링크 복사").soft().leading_icon(icons::COPY);
                if button(ui, copy) {
                    out.push(Action::CopyText(link.link.clone()));
                    out.push(Action::Toast("링크를 복사했어요".into()));
                }
                if button(ui, Button::new("닫기").ghost()) {
                    out.request(Request::CancelPairing);
                }
            });
            let secret = "링크는 비밀번호처럼 다루세요";
            text(ui, secret, theme::text::META, p.text_faint);
        };
        if ui.available_width() >= QR_BESIDE_W {
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = space::LG;
                qr(ui, &link.link);
                ui.vertical(|ui| how(ui, out));
            });
        } else {
            qr(ui, &link.link);
            how(ui, out);
        }
    });
}

/// `host/pair#k7Qm…`: enough to recognise, not enough to use.
fn shortened(link: &str) -> String {
    let link = link.strip_prefix("https://").unwrap_or(link);
    match link.split_once('#') {
        Some((page, code)) => format!("{page}#{}…", code.chars().take(4).collect::<String>()),
        None => link.to_owned(),
    }
}

/// Black on white whatever the theme: it is for a camera.
fn qr(ui: &mut Ui, link: &str) {
    let (rect, response) = ui.allocate_exact_size(vec2(QR_SIDE, QR_SIDE), Sense::hover());
    response.widget_info(|| WidgetInfo::labeled(Role::Image, true, "연결 QR 코드"));
    let corner = CornerRadius::same(theme::radius::CONTROL as u8);
    ui.painter().rect_filled(rect, corner, Color32::WHITE);
    let Ok(code) = qrcode::QrCode::new(link) else {
        return;
    };
    let side = code.width();
    // Whole pixels per module, at least 8 points of white around.
    let ppp = ui.ctx().pixels_per_point();
    let module = ((QR_SIDE - 2.0 * space::SM) / side as f32 * ppp).floor() / ppp;
    let start = rect.center() - vec2(module, module) * side as f32 / 2.0;
    let start = pos2((start.x * ppp).round() / ppp, (start.y * ppp).round() / ppp);
    let dark = code.to_colors();
    let modules = dark
        .iter()
        .enumerate()
        .filter(|(_, color)| **color == qrcode::Color::Dark)
        .map(|(i, _)| {
            let cell = vec2((i % side) as f32, (i / side) as f32) * module;
            let square = Rect::from_min_size(start + cell, vec2(module, module));
            Shape::rect_filled(square, 0.0, Color32::BLACK)
        });
    ui.painter().extend(modules.collect::<Vec<_>>());
}

/// "지금 연결됨", "2일 전", "24일 전 · 6일 뒤 만료".
fn used(device: &Device, now: Timestamp) -> String {
    if device.connected {
        return "지금 연결됨".into();
    }
    let minutes = now.saturating_sub(device.last_seen) / 60_000;
    let ago = match minutes {
        0 => "방금".into(),
        1..60 => format!("{minutes}분 전"),
        60..1440 => format!("{}시간 전", minutes / 60),
        _ => format!("{}일 전", minutes / 1440),
    };
    let left = device.expires_at.saturating_sub(now).div_ceil(DAY_MS);
    if left <= EXPIRY_NOTICE_DAYS {
        format!("{ago} · {left}일 뒤 만료")
    } else {
        ago
    }
}

fn devices(
    ui: &mut Ui,
    view: &View,
    devices: &[Device],
    state: &mut SettingsState,
    out: &mut Actions,
) {
    let p = theme::palette(ui.ctx());
    let count = format!("연결된 기기 {}", devices.len());
    note(ui, &count, theme::text::LABEL, p.text_muted);
    ui.add_space(space::XS);
    for device in devices {
        let asking = state.asking.as_deref() == Some(&device.id);
        let fill = if asking {
            p.float
        } else {
            Color32::TRANSPARENT
        };
        let pad = Margin {
            left: space::MD as i8,
            right: space::SM as i8,
            top: 0,
            bottom: if asking { space::SM as i8 } else { 0 },
        };
        Frame::new()
            .fill(fill)
            .corner_radius(CornerRadius::same(theme::radius::CONTROL as u8))
            .inner_margin(pad)
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                let line = vec2(ui.available_width(), DEVICE_ROW_H);
                ui.allocate_ui_with_layout(line, Layout::left_to_right(Align::Center), |ui| {
                    ui.set_min_height(DEVICE_ROW_H);
                    ui.spacing_mut().item_spacing.x = space::SM;
                    let mark = match device.kind {
                        DeviceKind::Phone => icons::SMARTPHONE,
                        DeviceKind::Computer => icons::LAPTOP,
                    };
                    glyph(ui, mark, icon::LG, p.icon_muted);
                    text(ui, &device.name, theme::text::BODY, p.text);
                    let color = if asking { p.text_muted } else { p.text_faint };
                    text(ui, used(device, view.clock.now), theme::text::META, color);
                    if !asking {
                        ui.add_space(space::XS);
                        let cancel = Button::new("연결 취소").ghost().enabled(view.can_act());
                        if button(ui, cancel) {
                            state.asking = Some(device.id.clone());
                        }
                    }
                });
                if asking {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = space::SM;
                        // Under the name.
                        ui.add_space(icon::LG + space::SM);
                        let what = "끊으면 다음 요청부터 막혀요";
                        text(ui, what, theme::text::META, p.text_muted);
                        let cut = Button::new("연결 끊기").danger().enabled(view.can_act());
                        if button(ui, cut) {
                            out.request(Request::RevokeDevice {
                                device_id: device.id.clone(),
                            });
                            state.asking = None;
                        }
                        if button(ui, Button::new("그대로 두기").ghost()) {
                            state.asking = None;
                        }
                    });
                    ui.horizontal(|ui| {
                        // Under the name.
                        ui.add_space(icon::LG + space::SM);
                        let more = "해킹된 기기라면 끊는 것만으론 부족해요. 이 Mac도 점검하세요.";
                        wrapped(ui, more, theme::text::META, p.text_muted);
                    });
                }
            });
    }
}

#[cfg(test)]
mod tests {
    use egui_kittest::{Harness, kittest::Queryable};
    use rabbit_protocol::PendingPairing;

    use super::*;
    use crate::fixtures::{self, Fixture};

    const LINK: &str = "https://mac.tail1a2b.ts.net/pair#k7QmZt41bX9sLw2nD8vHcR5yJ3fUaE6g";

    struct Screen {
        fixture: Fixture,
        tab: SettingsTab,
        state: SettingsState,
        sidebar: SidebarState,
        sent: Vec<Action>,
    }

    fn screen(tab: SettingsTab, remote: RemoteAccess) -> Harness<'static, Screen> {
        let mut fixture = fixtures::session();
        fixture.store.remote = Some(remote);
        let screen = Screen {
            fixture,
            tab,
            state: SettingsState::default(),
            sidebar: SidebarState::default(),
            sent: Vec::new(),
        };
        let mut first = true;
        let mut harness = Harness::builder()
            .with_size(vec2(900.0, 900.0))
            .build_ui_state(
                move |ui, screen: &mut Screen| {
                    if std::mem::take(&mut first) {
                        ultima_egui::install(ui.ctx());
                    }
                    let view = View {
                        store: &screen.fixture.store,
                        nav: &screen.fixture.ui.nav,
                        keys: &[],
                        clock: screen.fixture.clock,
                        layout: ScreenLayout::Desktop,
                    };
                    let mut out = Actions::default();
                    show(
                        ui,
                        &view,
                        screen.tab,
                        &mut screen.state,
                        &mut screen.sidebar,
                        &mut out,
                    );
                    screen.sent.extend(out.0);
                },
                screen,
            );
        harness.run_steps(3);
        harness
    }

    fn on() -> RemoteAccess {
        RemoteAccess {
            enabled: true,
            tailscale: TailscaleState::Connected,
            address: Some("https://mac.tail1a2b.ts.net".into()),
            devices: vec![Device {
                id: "d1".into(),
                name: "iPhone".into(),
                kind: DeviceKind::Phone,
                last_seen: 0,
                expires_at: 0,
                connected: true,
            }],
            ..RemoteAccess::default()
        }
    }

    /// Clicks the last widget with this label: a tab and the switch share one.
    fn click(harness: &mut Harness<'static, Screen>, label: &str) {
        harness.get_all_by_label(label).last().unwrap().click();
        harness.run_steps(3);
    }

    /// What was sent, without the questions the tab asks on its own.
    fn sent(harness: &Harness<'static, Screen>) -> Vec<Action> {
        let polls = |a: &&Action| !matches!(a, Action::Request(Request::GetRemoteAccess { .. }));
        harness.state().sent.iter().filter(polls).cloned().collect()
    }

    #[test]
    fn the_permissions_tab_switches_allow_all() {
        let mut h = screen(SettingsTab::Permissions, RemoteAccess::default());
        assert!(h.query_by_label("모든 명령 자동 허용 꺼짐").is_some());
        click(&mut h, "모든 명령 자동 허용");
        assert_eq!(
            sent(&h),
            [Action::Request(Request::SetAllowAll { enabled: true })]
        );
        // Until the daemon answers, a second click does nothing.
        click(&mut h, "모든 명령 자동 허용");
        assert_eq!(sent(&h).len(), 1);

        h.state_mut().state.allowed();
        h.state_mut().fixture.store.allow_all = true;
        h.run_steps(3);
        assert!(h.query_by_label("모든 명령 자동 허용 켜짐").is_some());
    }

    #[test]
    fn the_harness_tab_checks_the_harnesses_again() {
        let mut h = screen(SettingsTab::Harnesses, on());
        click(&mut h, "다시 확인");
        assert_eq!(h.state().sent, [Action::Request(Request::RefreshHarnesses)]);
    }

    #[test]
    fn a_leftover_serve_entry_is_mentioned_while_on() {
        let h = screen(SettingsTab::Remote, on());
        h.get_by_label_contains("serve 설정이 남아 있을 수 있어요");
        let h = screen(SettingsTab::Remote, RemoteAccess::default());
        let off = h.query_by_label_contains("serve 설정이 남아 있을 수 있어요");
        assert!(off.is_none());
    }

    #[test]
    fn the_switch_asks_the_daemon() {
        let mut h = screen(SettingsTab::Remote, RemoteAccess::default());
        let look = Action::Request(Request::GetRemoteAccess { refresh: true });
        assert_eq!(h.state().sent.first(), Some(&look));
        click(&mut h, "원격 접속");
        let want = Action::Request(Request::SetRemoteAccess { enabled: true });
        assert_eq!(sent(&h), [want]);
    }

    #[test]
    fn a_link_is_made_copied_in_full_and_closed() {
        let mut h = screen(SettingsTab::Remote, on());
        click(&mut h, "연결 링크 만들기");
        assert_eq!(sent(&h), [Action::Request(Request::CreatePairing)]);

        let store = &mut h.state_mut().fixture.store;
        let expires_at = u64::MAX;
        store.pairing = Some(PairingLink {
            id: "p".into(),
            link: LINK.into(),
            expires_at,
        });
        store.remote.as_mut().unwrap().pairing = Some(PendingPairing {
            id: "p".into(),
            expires_at,
        });
        h.state_mut().sent.clear();
        h.run_steps(3);
        click(&mut h, "링크 복사");
        click(&mut h, "닫기");
        let sent = sent(&h);
        assert_eq!(sent.first(), Some(&Action::CopyText(LINK.into())));
        assert_eq!(sent.last(), Some(&Action::Request(Request::CancelPairing)));
    }

    #[test]
    fn a_device_is_cut_off_only_after_the_second_click() {
        let mut h = screen(SettingsTab::Remote, on());
        click(&mut h, "연결 취소");
        h.get_by_label_contains("끊는 것만으론 부족해요");
        click(&mut h, "그대로 두기");
        assert_eq!(sent(&h), []);
        click(&mut h, "연결 취소");
        click(&mut h, "연결 끊기");
        let want = Action::Request(Request::RevokeDevice {
            device_id: "d1".into(),
        });
        assert_eq!(sent(&h), [want]);
    }

    #[test]
    fn the_shown_link_is_not_enough_to_use() {
        assert_eq!(shortened(LINK), "mac.tail1a2b.ts.net/pair#k7Qm…");
    }
}
