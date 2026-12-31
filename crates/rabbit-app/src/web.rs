//! The web client: pairing, the token in `localStorage`, and the same
//! [`RabbitApp`] talking to the rabbitd that served the page (`web/`).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, channel};

use wasm_bindgen::prelude::*;

use crate::RabbitApp;
use crate::net::pair::{self, Answer};
use crate::net::{Endpoint, EndpointSource};
use crate::views::pairing::{self, Confirm, Dead};

/// `localStorage` keys.
const TOKEN: &str = "rabbit.token";
const LAST_SESSION: &str = "rabbit.last-session";
/// The `<canvas>` in `web/index.html`.
const CANVAS: &str = "rabbit_canvas";
/// A real preview's path shape that names no file: 401 for a dead token, else
/// 404.
const PROBE: &str = "/mockups/0/0.png";
/// Away longer than this, the socket is not trusted any more.
const AWAY_MS: f64 = 10_000.0;

pub fn start() {
    eframe::WebLogger::init(log::LevelFilter::Warn).ok();
    wasm_bindgen_futures::spawn_local(async {
        let canvas = window()
            .document()
            .and_then(|d| d.get_element_by_id(CANVAS))
            .and_then(|e| e.dyn_into::<web_sys::HtmlCanvasElement>().ok());
        let Some(canvas) = canvas else {
            return report("canvas가 없어요");
        };
        let started = eframe::WebRunner::new()
            .start(
                canvas,
                eframe::WebOptions::default(),
                Box::new(|cc| {
                    ultima_egui::install(&cc.egui_ctx);
                    crate::attach::watch_paste(&cc.egui_ctx);
                    Ok(Box::new(WebApp::new(&cc.egui_ctx)))
                }),
            )
            .await;
        match started {
            Ok(()) => report(""),
            Err(error) => report(&error.as_string().unwrap_or_else(|| format!("{error:?}"))),
        }
    });
}

/// Tell the page (`boot.js`) that the app runs, or why it does not.
fn report(error: &str) {
    let Ok(callback) = js_sys::Reflect::get(&window(), &"rabbitStarted".into()) else {
        return;
    };
    if let Some(callback) = callback.dyn_ref::<js_sys::Function>() {
        let _ = callback.call1(&JsValue::NULL, &error.into());
    }
}

fn window() -> web_sys::Window {
    web_sys::window().expect("a browser window")
}

/// Private browsing can refuse storage; then pairing lasts as long as the tab.
fn storage() -> Option<web_sys::Storage> {
    window().local_storage().ok().flatten()
}

fn stored(key: &str) -> Option<String> {
    storage()?.get_item(key).ok().flatten()
}

fn store(key: &str, value: &str) {
    if let Some(storage) = storage() {
        let _ = storage.set_item(key, value);
    }
}

fn forget(key: &str) {
    if let Some(storage) = storage() {
        let _ = storage.remove_item(key);
    }
}

/// The page's own origin is the daemon; each attempt also asks over HTTP
/// whether the token is still good, which a failed WebSocket does not say.
struct Origin {
    endpoint: Endpoint,
    revoked: Arc<AtomicBool>,
    ctx: egui::Context,
}

impl EndpointSource for Origin {
    fn resolve(&mut self) -> Result<Endpoint, String> {
        let mut request = ehttp::Request::get(PROBE);
        if let Some(token) = &self.endpoint.token {
            request
                .headers
                .insert("Authorization", format!("Bearer {token}"));
        }
        let (revoked, ctx) = (self.revoked.clone(), self.ctx.clone());
        ehttp::fetch(request, move |response| {
            if response.is_ok_and(|r| r.status == 401) {
                revoked.store(true, Ordering::Relaxed);
                ctx.request_repaint();
            }
        });
        Ok(self.endpoint.clone())
    }
}

enum Screen {
    Confirm {
        code: String,
        form: Confirm,
        /// The `POST /pair` under way.
        answer: Option<Receiver<Result<Answer, ()>>>,
    },
    Dead(Dead),
    App {
        app: Box<RabbitApp>,
        token: String,
        revoked: Arc<AtomicBool>,
    },
}

struct WebApp {
    screen: Screen,
    /// Back from the background, or the network came back.
    refresh: Arc<AtomicBool>,
}

impl WebApp {
    fn new(ctx: &egui::Context) -> Self {
        let refresh = Arc::new(AtomicBool::new(false));
        watch_wake_ups(ctx, &refresh);
        let location = window().location();
        let code = pair::code(
            &location.pathname().unwrap_or_default(),
            &location.hash().unwrap_or_default(),
        );
        // The code is a secret: out of the address bar and the history.
        if location.hash().is_ok_and(|h| !h.is_empty())
            && let Ok(history) = window().history()
        {
            let _ = history.replace_state_with_url(&JsValue::NULL, "", Some("/"));
        }
        let screen = match (code, stored(TOKEN)) {
            (Some(code), _) => {
                let agent = window().navigator().user_agent().unwrap_or_default();
                let name = pair::device_name(&agent);
                let host = location.hostname().unwrap_or_default();
                Screen::Confirm {
                    code,
                    form: Confirm {
                        machine: pair::machine(&host).to_owned(),
                        name: name.to_owned(),
                        phone: matches!(name, "iPhone" | "Android 폰"),
                        ..Confirm::default()
                    },
                    answer: None,
                }
            }
            (None, Some(token)) => connect(ctx, token),
            (None, None) => Screen::Dead(Dead::NotPaired),
        };
        Self { screen, refresh }
    }
}

/// The app, talking to this origin with `token`.
fn connect(ctx: &egui::Context, token: String) -> Screen {
    let location = window().location();
    let secure = location.protocol().is_ok_and(|p| p == "https:");
    let scheme = if secure { "wss" } else { "ws" };
    let host = location.host().unwrap_or_default();
    let revoked = Arc::new(AtomicBool::new(false));
    let origin = Origin {
        endpoint: Endpoint {
            url: format!("{scheme}://{host}/ws"),
            token: Some(token.clone()),
        },
        revoked: revoked.clone(),
        ctx: ctx.clone(),
    };
    let remember = |id: &str| store(LAST_SESSION, id);
    let app = RabbitApp::remote(ctx, origin, stored(LAST_SESSION), remember);
    Screen::App {
        app: Box::new(app),
        token,
        revoked,
    }
}

fn post_pair(ctx: &egui::Context, code: &str, name: &str) -> Receiver<Result<Answer, ()>> {
    let mut request = ehttp::Request::post("/pair", pair::request_body(code, name));
    request.headers = ehttp::Headers::new(&[
        ("Accept", "application/json"),
        ("Content-Type", "application/json"),
    ]);
    let (tx, rx) = channel();
    let ctx = ctx.clone();
    ehttp::fetch(request, move |response| {
        let answer = response
            .map(|r| pair::answer(r.status, &r.bytes))
            .map_err(drop);
        let _ = tx.send(answer);
        ctx.request_repaint();
    });
    rx
}

/// Ask for a reconnect when the page comes back after a while or the network
/// returns. The listeners live as long as the page.
fn watch_wake_ups(ctx: &egui::Context, refresh: &Arc<AtomicBool>) {
    let Some(document) = window().document() else {
        return;
    };
    let wake = {
        let (ctx, refresh) = (ctx.clone(), refresh.clone());
        move || {
            refresh.store(true, Ordering::Relaxed);
            ctx.request_repaint();
        }
    };
    let online = Closure::<dyn FnMut()>::new(wake.clone());
    let _ = window().add_event_listener_with_callback("online", online.as_ref().unchecked_ref());
    online.forget();

    let watched = document.clone();
    let mut hidden_at = None;
    let visibility = Closure::<dyn FnMut()>::new(move || {
        if watched.visibility_state() == web_sys::VisibilityState::Hidden {
            hidden_at = Some(js_sys::Date::now());
        } else if let Some(at) = hidden_at.take()
            && js_sys::Date::now() - at > AWAY_MS
        {
            wake();
        }
    });
    let _ = document
        .add_event_listener_with_callback("visibilitychange", visibility.as_ref().unchecked_ref());
    visibility.forget();
}

impl eframe::App for WebApp {
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        if let Screen::App { app, .. } = &mut self.screen {
            eframe::App::raw_input_hook(app.as_mut(), ctx, raw);
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let next = match &mut self.screen {
            Screen::App {
                app,
                token,
                revoked,
            } => {
                if revoked.load(Ordering::Relaxed) {
                    // Another tab may have paired again meanwhile.
                    match stored(TOKEN).filter(|newer| newer != token) {
                        Some(newer) => Some(connect(&ctx, newer)),
                        None => {
                            forget(TOKEN);
                            forget(LAST_SESSION);
                            Some(Screen::Dead(Dead::Link))
                        }
                    }
                } else {
                    if self.refresh.swap(false, Ordering::Relaxed) {
                        app.refresh();
                    }
                    app.frame(ui);
                    None
                }
            }
            Screen::Dead(why) => {
                pairing::dead(ui, *why);
                None
            }
            Screen::Confirm { code, form, answer } => {
                let arrived = answer.as_ref().and_then(|rx| rx.try_recv().ok());
                if arrived.is_some() {
                    *answer = None;
                    form.busy = false;
                }
                let next = match arrived {
                    Some(Ok(Answer::Token(token))) => {
                        store(TOKEN, &token);
                        forget(LAST_SESSION);
                        Some(connect(&ctx, token))
                    }
                    Some(Ok(Answer::DeadLink)) => Some(Screen::Dead(Dead::Link)),
                    Some(Ok(Answer::RateLimited)) => {
                        form.note = Some("시도가 너무 많아요. 잠시 뒤 다시 눌러 주세요.");
                        None
                    }
                    Some(Ok(Answer::Unexpected) | Err(())) => {
                        form.note = Some("Mac에 연결하지 못했어요. 다시 눌러 주세요.");
                        None
                    }
                    None => None,
                };
                if next.is_none() && pairing::confirm(ui, form) {
                    form.busy = true;
                    form.note = None;
                    *answer = Some(post_pair(&ctx, code, form.name.trim()));
                    ctx.request_repaint();
                }
                next
            }
        };
        // Pasted with no composer on screen: not kept for a later one.
        drop(crate::attach::take_pasted());
        if let Some(screen) = next {
            self.screen = screen;
            ctx.request_repaint();
        }
    }
}
