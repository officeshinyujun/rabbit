//! Mockup preview images. `Mockup::preview_url` is a server-relative path on the
//! daemon: it is fetched over HTTP with the socket's token, decoded off the UI
//! thread and cached as a texture per egui context. Previews get a new random
//! name whenever they change, so a loaded one never goes stale.
//!
//! Views only need [`paint`] (the review card, the 시안 tab).

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use egui::{
    Align2, Color32, ColorImage, Context, CornerRadius, Id, Image, Rect, TextureHandle,
    TextureOptions, Ui, pos2, vec2,
};
use ultima_egui::icons;

use crate::net::Endpoint;
use crate::theme::{self, icon, space};

/// Longest texture side; larger previews are scaled down.
const MAX_SIDE: u32 = 1440;
/// The daemon never serves more.
#[cfg(not(target_arch = "wasm32"))]
const MAX_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Clone)]
pub enum Preview {
    Loading,
    Ready(TextureHandle),
    Failed(String),
}

#[derive(Default)]
struct Cache {
    source: Option<Endpoint>,
    previews: HashMap<String, Preview>,
}

#[derive(Clone, Default)]
struct Images(Arc<Mutex<Cache>>);

impl Images {
    fn of(ctx: &Context) -> Self {
        ctx.data_mut(|d| {
            d.get_temp_mut_or_default::<Self>(Id::unique("rabbit.images"))
                .clone()
        })
    }

    fn lock(&self) -> MutexGuard<'_, Cache> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Where previews come from: the endpoint the socket connected to. A new one
/// (daemon restart) retries what failed.
pub fn set_source(ctx: &Context, endpoint: &Endpoint) {
    let images = Images::of(ctx);
    let mut cache = images.lock();
    if cache.source.as_ref() != Some(endpoint) {
        cache.source = Some(endpoint.clone());
        cache
            .previews
            .retain(|_, p| !matches!(p, Preview::Failed(_)));
    }
}

/// Put an image in the cache without fetching (fixtures).
pub fn insert(ctx: &Context, url: &str, image: ColorImage) {
    let texture = ctx.load_texture(url, image, TextureOptions::LINEAR);
    Images::of(ctx)
        .lock()
        .previews
        .insert(url.to_owned(), Preview::Ready(texture));
}

/// The preview's state; the first call for a `url` starts the fetch.
pub fn preview(ctx: &Context, url: &str) -> Preview {
    let images = Images::of(ctx);
    let source = {
        let mut cache = images.lock();
        if let Some(preview) = cache.previews.get(url) {
            return preview.clone();
        }
        let Some(source) = cache.source.clone() else {
            return Preview::Loading;
        };
        cache.previews.insert(url.to_owned(), Preview::Loading);
        source
    };
    fetch(ctx.clone(), images, source, url.to_owned());
    Preview::Loading
}

/// Forget a failed preview so the next [`preview`] fetches it again.
pub fn retry(ctx: &Context, url: &str) {
    Images::of(ctx).lock().previews.remove(url);
}

/// Draw the preview into `rect` on a surface-3 ground. Landscape images fill
/// it from the top, portrait ones fit inside. Loading shows a spinner; a
/// failure says so (the caller retries on click).
pub fn paint(ui: &mut Ui, rect: Rect, radius: f32, url: &str) -> Preview {
    let p = theme::palette(ui.ctx());
    let corner = CornerRadius::same(radius as u8);
    let state = preview(ui.ctx(), url);
    ui.painter().rect_filled(rect, corner, p.raised);
    if !ui.is_rect_visible(rect) {
        return state;
    }
    match &state {
        Preview::Ready(texture) => {
            let [w, h] = texture.size().map(|v| v.max(1) as f32);
            let (mut target, mut uv) = (rect, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)));
            if w >= h {
                let ratio = (w / h) / (rect.width() / rect.height());
                if ratio > 1.0 {
                    let side = (1.0 - 1.0 / ratio) / 2.0;
                    uv = Rect::from_min_max(pos2(side, 0.0), pos2(1.0 - side, 1.0));
                } else {
                    uv.max.y = ratio;
                }
            } else {
                let scale = (rect.width() / w).min(rect.height() / h);
                target = Rect::from_center_size(rect.center(), vec2(w, h) * scale);
            }
            Image::new((texture.id(), target.size()))
                .uv(uv)
                .corner_radius(corner)
                .paint_at(ui, target);
        }
        Preview::Loading => {
            let time = ui.input(|i| i.time);
            let track = p.icon_muted.gamma_multiply(0.3);
            ultima_egui::paint_spinner(ui.painter(), rect.center(), 7.0, 1.5, track, p.icon, time);
            ui.ctx().request_repaint();
        }
        Preview::Failed(_) => {
            let painter = ui.painter();
            painter.text(
                rect.center() - vec2(0.0, space::MD),
                Align2::CENTER_CENTER,
                icons::IMAGE_OFF,
                theme::icon_font(icon::COMPONENT),
                p.icon_muted,
            );
            painter.text(
                rect.center() + vec2(0.0, space::SM),
                Align2::CENTER_CENTER,
                "불러오지 못했어요 · 눌러서 다시 시도",
                theme::font(theme::text::META),
                p.text_muted,
            );
        }
    }
    state
}

/// `ws://host:port/` + `/mockups/…` → `http://host:port/mockups/…`. Anything
/// but a path is refused: the token must not leave this origin.
fn http_url(socket_url: &str, path: &str) -> Option<String> {
    if !path.starts_with('/') {
        return None;
    }
    let (scheme, rest) = socket_url.split_once("://")?;
    let scheme = match scheme {
        "ws" => "http",
        "wss" => "https",
        _ => return None,
    };
    let host = rest.split('/').next()?;
    Some(format!("{scheme}://{host}{path}"))
}

fn fetch(ctx: Context, images: Images, source: Endpoint, url: String) {
    let repaint = ctx.clone();
    let key = url.clone();
    let done = move |bytes: Result<Vec<u8>, String>| {
        let preview = match bytes.and_then(|bytes| decode(&bytes)) {
            Ok(image) => Preview::Ready(ctx.load_texture(&key, image, TextureOptions::LINEAR)),
            Err(error) => Preview::Failed(error),
        };
        images.lock().previews.insert(key, preview);
        repaint.request_repaint();
    };
    match http_url(&source.url, &url) {
        Some(address) => download(address, source.token, done),
        None => done(Err(format!("unusable preview url: {url}"))),
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn download(
    url: String,
    token: Option<String>,
    done: impl FnOnce(Result<Vec<u8>, String>) + Send + 'static,
) {
    let run = move || {
        // No proxy and no redirects: the token is for this daemon only.
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .proxy(None)
            .max_redirects(0)
            .timeout_global(Some(std::time::Duration::from_secs(20)))
            .build()
            .into();
        let mut request = agent.get(&url);
        if let Some(token) = token {
            request = request.header("Authorization", format!("Bearer {token}"));
        }
        done(
            request
                .call()
                .and_then(|mut response| {
                    response
                        .body_mut()
                        .with_config()
                        .limit(MAX_BYTES)
                        .read_to_vec()
                })
                .map_err(|e| e.to_string()),
        );
    };
    std::thread::spawn(run);
}

#[cfg(target_arch = "wasm32")]
fn download(
    url: String,
    token: Option<String>,
    done: impl FnOnce(Result<Vec<u8>, String>) + Send + 'static,
) {
    let mut request = ehttp::Request::get(url);
    if let Some(token) = token {
        request
            .headers
            .insert("Authorization", format!("Bearer {token}"));
    }
    ehttp::fetch(request, move |response| {
        done(response.and_then(|r| {
            if r.ok {
                Ok(r.bytes)
            } else {
                Err(format!("http status {}", r.status))
            }
        }));
    });
}

fn decode(bytes: &[u8]) -> Result<ColorImage, String> {
    let mut image = image::load_from_memory_with_format(bytes, image::ImageFormat::Png)
        .map_err(|e| e.to_string())?;
    if image.width().max(image.height()) > MAX_SIDE {
        image = image.thumbnail(MAX_SIDE, MAX_SIDE);
    }
    let rgba = image.to_rgba8();
    let size = [rgba.width() as usize, rgba.height() as usize];
    Ok(ColorImage::from_rgba_unmultiplied(size, rgba.as_raw()))
}

/// Flat rectangles for [`crate::fixtures`]' stand-in previews.
pub(crate) fn fill(image: &mut ColorImage, rect: Rect, color: Color32) {
    let [w, h] = image.size;
    for y in (rect.top() as usize)..(rect.bottom() as usize).min(h) {
        for x in (rect.left() as usize)..(rect.right() as usize).min(w) {
            image.pixels[y * w + x] = image.pixels[y * w + x].blend(color);
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;

    fn wait(ctx: &Context, url: &str) -> Preview {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            match preview(ctx, url) {
                Preview::Loading if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                state => return state,
            }
        }
    }

    /// Against a real rabbitd: its token check, and a retry on a new source.
    #[tokio::test(flavor = "multi_thread")]
    async fn fetches_previews_from_rabbitd() {
        let root = tempfile::tempdir().unwrap();
        let data_dir = root.path().join("data");
        let daemon = rabbitd::Daemon::start(rabbitd::Config {
            data_dir: data_dir.clone(),
            home: root.path().join("home"),
            claude: root.path().join("claude-missing"),
            shell: "/bin/sh".into(),
            claude_args: Vec::new(),
            opencode: root.path().join("opencode-missing"),
            gate_program: None,
            // Tests never run the real one.
            tailscale: root.path().join("tailscale-missing"),
            web_dir: root.path().join("web"),
            port: 0,
            name: "test".into(),
        })
        .await
        .unwrap();
        let endpoint = crate::net::daemon::endpoint(&data_dir).unwrap();
        let folder = data_dir.join("mockups/0a");
        std::fs::create_dir_all(&folder).unwrap();
        image::RgbaImage::from_pixel(3, 2, image::Rgba([1, 2, 3, 255]))
            .save(folder.join("1b.png"))
            .unwrap();

        let ctx = Context::default();
        let url = "/mockups/0a/1b.png";
        set_source(
            &ctx,
            &Endpoint {
                token: Some("wrong".into()),
                ..endpoint.clone()
            },
        );
        assert!(matches!(wait(&ctx, url), Preview::Failed(_)));
        set_source(&ctx, &endpoint);
        let Preview::Ready(texture) = wait(&ctx, url) else {
            panic!("not loaded");
        };
        assert_eq!(texture.size(), [3, 2]);
        drop(daemon);
    }

    #[test]
    fn only_paths_on_the_daemon() {
        assert_eq!(
            http_url("ws://127.0.0.1:9/", "/mockups/a/b.png").as_deref(),
            Some("http://127.0.0.1:9/mockups/a/b.png")
        );
        assert_eq!(http_url("ws://127.0.0.1:9/", "@evil.example/x"), None);
        assert_eq!(http_url("ws://127.0.0.1:9/", "http://evil.example/x"), None);
    }
}
