//! Images on their way into a message: where they come from (the file dialog,
//! ⌘V, drag and drop) and making them what the daemon takes: PNG or JPEG, long
//! side at most [`MAX_SIDE`], at most [`MAX_IMAGE_BYTES`].
//!
//! Converting runs on a thread natively. The browser has one thread: there it
//! runs between frames, so the placeholder is on screen first.
//!
//! ⌘V natively is egui-winit's: with no text on the clipboard it reads the
//! image and sends `Event::PasteImage`. The browser only hands images to a
//! `paste` listener of our own (`watch_paste`).

use std::io::Cursor;
use std::sync::{Arc, Mutex, PoisonError};

use egui::{ColorImage, Context, DroppedFileHandle};
use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use image::{DynamicImage, ImageDecoder, ImageReader};
use rabbit_protocol::{ImageFormat, MAX_IMAGE_BYTES, SessionId};

/// Longest side of an image as sent.
pub const MAX_SIDE: u32 = 2000;
/// A larger file is not read.
const MAX_FILE: u64 = 64 * 1024 * 1024;
/// The composer's square thumbnail, for a 3× screen.
const THUMB: u32 = 168;

const UNSUPPORTED: &str = "PNG · JPEG · GIF · WebP만 첨부할 수 있어요";
const UNREADABLE: &str = "이미지를 읽지 못했어요";
const TOO_LARGE: &str = "파일이 너무 커요";

/// An image someone offered, not looked at yet.
pub enum Source {
    /// ⌘V: the clipboard's pixels.
    Pixels(Arc<ColorImage>),
    /// Dropped on the window.
    Dropped(DroppedFileHandle),
    /// Chosen in the file dialog.
    #[cfg(not(target_arch = "wasm32"))]
    Path(std::path::PathBuf),
    /// Chosen or pasted in the browser.
    #[cfg(target_arch = "wasm32")]
    Web(web_sys::File),
}

/// Converted and ready to upload.
pub struct Prepared {
    pub format: ImageFormat,
    pub data: Vec<u8>,
    pub thumb: ColorImage,
}

/// What comes back to the composer between frames.
pub enum Arrival {
    /// The file dialog's choice, for the session it was opened from.
    Picked {
        session: SessionId,
        sources: Vec<Source>,
    },
    /// The slot `key` is converted, or could not be.
    Done {
        key: u64,
        result: Result<Prepared, String>,
    },
}

/// Filled by threads and browser callbacks, emptied by the composer.
#[derive(Clone, Default)]
pub struct Inbox(Arc<Mutex<Vec<Arrival>>>);

impl std::fmt::Debug for Inbox {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Inbox")
    }
}

impl Inbox {
    fn push(&self, ctx: &Context, arrival: Arrival) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(arrival);
        ctx.request_repaint();
    }

    pub fn take(&self) -> Vec<Arrival> {
        std::mem::take(&mut *self.0.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

/// A new `image_id`: 32 lowercase hex.
#[cfg(not(target_arch = "wasm32"))]
pub fn new_image_id() -> String {
    use std::hash::{BuildHasher, RandomState};
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNT: AtomicU64 = AtomicU64::new(0);
    // Randomly keyed hashes of something never repeated here.
    let half = || {
        let unique = (
            COUNT.fetch_add(1, Ordering::Relaxed),
            std::time::SystemTime::now(),
        );
        RandomState::new().hash_one(unique)
    };
    format!("{:016x}{:016x}", half(), half())
}

#[cfg(target_arch = "wasm32")]
pub fn new_image_id() -> String {
    let word = || (js_sys::Math::random() * f64::from(u32::MAX)) as u32;
    format!("{:08x}{:08x}{:08x}{:08x}", word(), word(), word(), word())
}

/// A file as it came: decoded, turned upright and re-encoded (which also drops
/// what a camera writes beside the picture, such as where it was taken).
pub fn prepare(bytes: &[u8]) -> Result<Prepared, &'static str> {
    if bytes.len() as u64 > MAX_FILE {
        return Err(TOO_LARGE);
    }
    let reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|_| UNREADABLE)?;
    use image::ImageFormat as In;
    if !matches!(
        reader.format(),
        Some(In::Png | In::Jpeg | In::Gif | In::WebP)
    ) {
        return Err(UNSUPPORTED);
    }
    let mut decoder = reader.into_decoder().map_err(|_| UNREADABLE)?;
    let upright = decoder.orientation();
    let mut image = DynamicImage::from_decoder(decoder).map_err(|_| UNREADABLE)?;
    if let Ok(upright) = upright {
        image.apply_orientation(upright);
    }
    finish(image)
}

/// The clipboard's pixels.
pub fn prepare_pixels(pixels: &ColorImage) -> Result<Prepared, &'static str> {
    let [w, h] = pixels.size;
    let rgba = pixels
        .pixels
        .iter()
        .flat_map(|p| p.to_srgba_unmultiplied())
        .collect();
    let image = image::RgbaImage::from_raw(w as u32, h as u32, rgba).ok_or(UNREADABLE)?;
    finish(DynamicImage::ImageRgba8(image))
}

fn finish(image: DynamicImage) -> Result<Prepared, &'static str> {
    if image.width() == 0 || image.height() == 0 {
        return Err(UNREADABLE);
    }
    let (format, data, image) = encode(image, MAX_SIDE, MAX_IMAGE_BYTES)?;
    let thumb = color_image(&image.resize_to_fill(THUMB, THUMB, FilterType::Triangle));
    Ok(Prepared {
        format,
        data,
        thumb,
    })
}

pub(crate) fn color_image(image: &DynamicImage) -> ColorImage {
    let rgba = image.to_rgba8();
    let size = [rgba.width() as usize, rgba.height() as usize];
    ColorImage::from_rgba_unmultiplied(size, rgba.as_raw())
}

/// Scaled to `max_side`, then PNG; JPEG when that is over `max_bytes`, and
/// smaller until it fits.
fn encode(
    mut image: DynamicImage,
    max_side: u32,
    max_bytes: usize,
) -> Result<(ImageFormat, Vec<u8>, DynamicImage), &'static str> {
    if image.width().max(image.height()) > max_side {
        image = image.resize(max_side, max_side, FilterType::Triangle);
    }
    // Eight bits, and no alpha channel that says nothing.
    let rgba = image.to_rgba8();
    image = if rgba.pixels().all(|p| p.0[3] == u8::MAX) {
        DynamicImage::ImageRgb8(image.to_rgb8())
    } else {
        DynamicImage::ImageRgba8(rgba)
    };
    let mut png = Cursor::new(Vec::new());
    image
        .write_to(&mut png, image::ImageFormat::Png)
        .map_err(|_| UNREADABLE)?;
    if png.get_ref().len() <= max_bytes {
        return Ok((ImageFormat::Png, png.into_inner(), image));
    }
    // JPEG has no alpha: what showed through is white.
    if image.color().has_alpha() {
        image = DynamicImage::ImageRgb8(on_white(&image));
    }
    loop {
        for quality in [85, 70] {
            let mut jpeg = Vec::new();
            JpegEncoder::new_with_quality(&mut jpeg, quality)
                .encode_image(&image)
                .map_err(|_| UNREADABLE)?;
            if jpeg.len() <= max_bytes {
                return Ok((ImageFormat::Jpeg, jpeg, image));
            }
        }
        let side = image.width().max(image.height()) * 4 / 5;
        if side == 0 {
            return Err(TOO_LARGE);
        }
        image = image.resize(side, side, FilterType::Triangle);
    }
}

fn on_white(image: &DynamicImage) -> image::RgbImage {
    let rgba = image.to_rgba8();
    image::RgbImage::from_fn(rgba.width(), rgba.height(), |x, y| {
        let [r, g, b, a] = rgba.get_pixel(x, y).0;
        let over = |c: u8| {
            let (c, a) = (u32::from(c), u32::from(a));
            ((c * a + 255 * (255 - a)) / 255) as u8
        };
        image::Rgb([over(r), over(g), over(b)])
    })
}

// ---------------------------------------------------------------------------
// Converting off the frame

#[cfg(not(target_arch = "wasm32"))]
pub fn convert(ctx: &Context, inbox: &Inbox, jobs: Vec<(u64, Source)>) {
    let (ctx, inbox) = (ctx.clone(), inbox.clone());
    std::thread::spawn(move || {
        for (key, source) in jobs {
            // A decoder that panics must not leave the slot spinning for ever.
            let load = std::panic::AssertUnwindSafe(|| load(source));
            let result = std::panic::catch_unwind(load).unwrap_or_else(|_| Err(UNREADABLE.into()));
            inbox.push(&ctx, Arrival::Done { key, result });
        }
    });
}

/// The error names the file it is about.
#[cfg(not(target_arch = "wasm32"))]
fn load(source: Source) -> Result<Prepared, String> {
    use std::path::Path;

    let named = |path: &Path, why: &str| match path.file_name() {
        Some(name) => format!("{why} · {}", name.to_string_lossy()),
        None => why.to_owned(),
    };
    let size = |path: &Path| std::fs::metadata(path).map_or(0, |m| m.len());
    match source {
        Source::Pixels(pixels) => prepare_pixels(&pixels).map_err(str::to_owned),
        Source::Dropped(file) => {
            let path = file.path();
            if size(path) > MAX_FILE {
                return Err(named(path, TOO_LARGE));
            }
            let bytes = file.bytes().map_err(|_| named(path, UNREADABLE))?;
            prepare(&bytes).map_err(|why| named(path, why))
        }
        Source::Path(path) => {
            if size(&path) > MAX_FILE {
                return Err(named(&path, TOO_LARGE));
            }
            let bytes = std::fs::read(&path).map_err(|_| named(&path, UNREADABLE))?;
            prepare(&bytes).map_err(|why| named(&path, why))
        }
    }
}

#[cfg(target_arch = "wasm32")]
pub fn convert(ctx: &Context, inbox: &Inbox, jobs: Vec<(u64, Source)>) {
    let (ctx, inbox) = (ctx.clone(), inbox.clone());
    wasm_bindgen_futures::spawn_local(async move {
        for (key, source) in jobs {
            // Long enough for the frame with the placeholder to be painted.
            pause(30).await;
            let result = load(source).await;
            inbox.push(&ctx, Arrival::Done { key, result });
        }
    });
}

#[cfg(target_arch = "wasm32")]
async fn pause(millis: i32) {
    let promise = js_sys::Promise::new(&mut |done, _| {
        if let Some(window) = web_sys::window() {
            let _ = window.set_timeout_with_callback_and_timeout_and_arguments_0(&done, millis);
        }
    });
    let _ = wasm_bindgen_futures::JsFuture::from(promise).await;
}

#[cfg(target_arch = "wasm32")]
async fn load(source: Source) -> Result<Prepared, String> {
    let named = |name: String, why: &str| format!("{why} · {name}");
    match source {
        Source::Pixels(pixels) => prepare_pixels(&pixels).map_err(str::to_owned),
        Source::Dropped(file) => {
            let name = file.path().display().to_string();
            let bytes = file.bytes_async().await;
            let bytes = bytes.map_err(|_| named(name.clone(), UNREADABLE))?;
            prepare(&bytes).map_err(|why| named(name, why))
        }
        Source::Web(file) => {
            let name = file.name();
            if file.size() > MAX_FILE as f64 {
                return Err(named(name, TOO_LARGE));
            }
            let buffer = wasm_bindgen_futures::JsFuture::from(file.array_buffer()).await;
            let buffer = buffer.map_err(|_| named(name.clone(), UNREADABLE))?;
            let bytes = js_sys::Uint8Array::new(&buffer).to_vec();
            prepare(&bytes).map_err(|why| named(name, why))
        }
    }
}

// ---------------------------------------------------------------------------
// The file dialog

/// Open the system's file dialog; the choice arrives in `inbox` for `session`.
/// `open` keeps it to one dialog at a time.
#[cfg(target_os = "macos")]
pub fn pick(
    ctx: &Context,
    inbox: &Inbox,
    session: SessionId,
    open: &Arc<std::sync::atomic::AtomicBool>,
) {
    use std::sync::atomic::Ordering;

    if open.swap(true, Ordering::Relaxed) {
        return;
    }
    // A sheet on the window: asked for here (the main thread), awaited aside.
    let chosen = rfd::AsyncFileDialog::new()
        .add_filter("이미지", &["png", "jpg", "jpeg", "gif", "webp"])
        .pick_files();
    let (ctx, inbox, open) = (ctx.clone(), inbox.clone(), open.clone());
    std::thread::spawn(move || {
        let files = block_on(chosen).unwrap_or_default();
        open.store(false, Ordering::Relaxed);
        let sources = files
            .iter()
            .map(|file| Source::Path(file.path().to_owned()))
            .collect();
        inbox.push(&ctx, Arrival::Picked { session, sources });
    });
}

#[cfg(target_os = "macos")]
fn block_on<F: std::future::Future>(future: F) -> F::Output {
    use std::task::{Context as Cx, Poll, Wake, Waker};

    struct Unpark(std::thread::Thread);
    impl Wake for Unpark {
        fn wake(self: Arc<Self>) {
            self.0.unpark();
        }
    }
    let waker = Waker::from(Arc::new(Unpark(std::thread::current())));
    let mut cx = Cx::from_waker(&waker);
    let mut future = std::pin::pin!(future);
    loop {
        if let Poll::Ready(value) = future.as_mut().poll(&mut cx) {
            return value;
        }
        std::thread::park();
    }
}

/// A hidden `<input type=file>`: on a phone it opens the photo library or the
/// camera. The browser opens it only from a user's tap, so call this in the
/// frame that saw the click (eframe runs that one inside the event).
#[cfg(target_arch = "wasm32")]
pub fn pick(
    ctx: &Context,
    inbox: &Inbox,
    session: SessionId,
    _open: &Arc<std::sync::atomic::AtomicBool>,
) {
    use wasm_bindgen::prelude::*;

    const ID: &str = "rabbit_file";
    let Some(document) = web_sys::window().and_then(|w| w.document()) else {
        return;
    };
    // One left by a dialog that was cancelled.
    if let Some(old) = document.get_element_by_id(ID) {
        old.remove();
    }
    let input = document
        .create_element("input")
        .ok()
        .and_then(|e| e.dyn_into::<web_sys::HtmlInputElement>().ok());
    let (Some(input), Some(body)) = (input, document.body()) else {
        return;
    };
    input.set_id(ID);
    input.set_type("file");
    input.set_accept("image/*");
    input.set_multiple(true);
    let _ = input.set_attribute("style", "display:none");
    let (ctx, inbox, chosen) = (ctx.clone(), inbox.clone(), input.clone());
    let on_change = Closure::once_into_js(move || {
        let sources = chosen.files().map_or_else(Vec::new, |files| {
            (0..files.length())
                .filter_map(|i| files.get(i))
                .map(Source::Web)
                .collect()
        });
        inbox.push(&ctx, Arrival::Picked { session, sources });
        chosen.remove();
    });
    input.set_onchange(Some(on_change.unchecked_ref()));
    // Some iOS versions want it in the page.
    if body.append_child(&input).is_ok() {
        input.click();
    }
}

#[cfg(all(not(target_arch = "wasm32"), not(target_os = "macos")))]
pub fn pick(
    _ctx: &Context,
    _inbox: &Inbox,
    _session: SessionId,
    _open: &Arc<std::sync::atomic::AtomicBool>,
) {
}

// ---------------------------------------------------------------------------
// Pasting in the browser

#[cfg(target_arch = "wasm32")]
thread_local! {
    static PASTED: std::cell::RefCell<Vec<web_sys::File>> = Default::default();
}

/// Keep the images of a paste that carries no text (text is eframe's, as
/// before). Listens for the life of the page.
#[cfg(target_arch = "wasm32")]
pub fn watch_paste(ctx: &Context) {
    use wasm_bindgen::prelude::*;

    let Some(window) = web_sys::window() else {
        return;
    };
    let ctx = ctx.clone();
    let listener = Closure::<dyn FnMut(web_sys::ClipboardEvent)>::new(
        move |event: web_sys::ClipboardEvent| {
            let Some(data) = event.clipboard_data() else {
                return;
            };
            if data.get_data("text/plain").is_ok_and(|t| !t.is_empty()) {
                return;
            }
            let items = data.items();
            let files: Vec<_> = (0..items.length())
                .filter_map(|i| items.get(i))
                .filter(|item| item.kind() == "file" && item.type_().starts_with("image/"))
                .filter_map(|item| item.get_as_file().ok().flatten())
                .collect();
            if !files.is_empty() {
                event.prevent_default();
                PASTED.with(|p| p.borrow_mut().extend(files));
                ctx.request_repaint();
            }
        },
    );
    // Capturing: eframe stops the event further down.
    let _ = window.add_event_listener_with_callback_and_bool(
        "paste",
        listener.as_ref().unchecked_ref(),
        true,
    );
    listener.forget();
}

/// What the browser pasted since the last call.
pub fn take_pasted() -> Vec<Source> {
    #[cfg(target_arch = "wasm32")]
    return PASTED.with(|p| p.take().into_iter().map(Source::Web).collect());
    #[cfg(not(target_arch = "wasm32"))]
    Vec::new()
}

#[cfg(test)]
mod tests {
    use image::{Rgb, RgbImage, Rgba, RgbaImage};

    use super::*;

    /// Pixels no compressor makes much smaller.
    fn noise(w: u32, h: u32) -> DynamicImage {
        let mut seed = 0x2545_F491_u32;
        DynamicImage::ImageRgb8(RgbImage::from_fn(w, h, |_, _| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            let [r, g, b, _] = seed.to_le_bytes();
            Rgb([r, g, b])
        }))
    }

    fn file(image: &DynamicImage, format: image::ImageFormat) -> Vec<u8> {
        let mut bytes = Cursor::new(Vec::new());
        image.write_to(&mut bytes, format).unwrap();
        bytes.into_inner()
    }

    fn size(data: &[u8]) -> (u32, u32) {
        let image = image::load_from_memory(data).unwrap();
        (image.width(), image.height())
    }

    #[test]
    fn the_long_side_is_at_most_2000() {
        let wide = DynamicImage::ImageRgb8(RgbImage::new(4000, 1000));
        let sent = prepare(&file(&wide, image::ImageFormat::Png)).unwrap();
        assert_eq!(sent.format, ImageFormat::Png);
        assert_eq!(size(&sent.data), (2000, 500));
        assert_eq!(sent.thumb.size, [THUMB as usize; 2]);

        let small = DynamicImage::ImageRgb8(RgbImage::new(30, 20));
        let sent = prepare(&file(&small, image::ImageFormat::Png)).unwrap();
        assert_eq!(size(&sent.data), (30, 20), "never enlarged");
    }

    #[test]
    fn every_accepted_format_comes_out_as_png_or_jpeg() {
        let image = DynamicImage::ImageRgba8(RgbaImage::from_pixel(8, 6, Rgba([1, 2, 3, 255])));
        for format in [
            image::ImageFormat::Png,
            image::ImageFormat::Jpeg,
            image::ImageFormat::Gif,
            image::ImageFormat::WebP,
        ] {
            let input = if format == image::ImageFormat::Jpeg {
                file(&DynamicImage::ImageRgb8(image.to_rgb8()), format)
            } else {
                file(&image, format)
            };
            let sent = prepare(&input).unwrap_or_else(|e| panic!("{format:?}: {e}"));
            assert!(sent.data.starts_with(b"\x89PNG"), "{format:?}");
        }
        assert_eq!(
            prepare(b"BM not a picture we take").err(),
            Some(UNSUPPORTED)
        );
        assert_eq!(prepare(b"").err(), Some(UNSUPPORTED));
        let cut = &file(&image, image::ImageFormat::Png)[..20];
        assert_eq!(prepare(cut).err(), Some(UNREADABLE));
    }

    #[test]
    fn too_many_bytes_of_png_become_jpeg_and_shrink_until_it_fits() {
        let big = noise(1200, 900);
        let png = file(&big, image::ImageFormat::Png);
        assert!(png.len() > MAX_IMAGE_BYTES);
        let sent = prepare(&png).unwrap();
        assert_eq!(sent.format, ImageFormat::Jpeg);
        assert!(sent.data.starts_with(b"\xff\xd8\xff"));
        assert!(sent.data.len() <= MAX_IMAGE_BYTES);

        // A limit JPEG quality alone cannot meet: the picture gets smaller.
        let (format, data, _) = encode(noise(400, 300), MAX_SIDE, 8_000).unwrap();
        assert_eq!(format, ImageFormat::Jpeg);
        assert!(data.len() <= 8_000);
        assert!(size(&data).0 < 400);
        assert_eq!(encode(noise(4, 4), MAX_SIDE, 10).err(), Some(TOO_LARGE));
    }

    #[test]
    fn transparency_is_kept_in_png_and_white_in_jpeg() {
        let clear = DynamicImage::ImageRgba8(RgbaImage::new(64, 64));
        let (_, data, _) = encode(clear.clone(), MAX_SIDE, MAX_IMAGE_BYTES).unwrap();
        assert!(image::load_from_memory(&data).unwrap().color().has_alpha());
        assert_eq!(on_white(&clear).get_pixel(0, 0), &Rgb([255, 255, 255]));
    }

    #[test]
    fn clipboard_pixels_become_a_png() {
        let pixels = ColorImage::filled([3, 2], egui::Color32::from_rgb(10, 20, 30));
        let sent = prepare_pixels(&pixels).unwrap();
        let image = image::load_from_memory(&sent.data).unwrap().to_rgb8();
        assert_eq!(image.dimensions(), (3, 2));
        assert_eq!(image.get_pixel(0, 0), &Rgb([10, 20, 30]));
    }

    #[test]
    fn ids_are_32_lowercase_hex_and_new_each_time() {
        let (a, b) = (new_image_id(), new_image_id());
        assert_ne!(a, b);
        for id in [a, b] {
            assert_eq!(id.len(), 32);
            assert!(id.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f')));
        }
    }
}
