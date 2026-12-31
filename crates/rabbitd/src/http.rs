//! The little HTTP the daemon speaks beside the WebSocket: the web client's
//! files, `POST /pair`, mockup previews and message images. One request per
//! connection.

use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use serde::Deserialize;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;

use crate::attachments;
use crate::remote::{PairError, Remote};

pub const READ_TIMEOUT: Duration = Duration::from_secs(10);
/// A large wasm file on a slow phone link.
const WRITE_TIMEOUT: Duration = Duration::from_secs(300);
/// A client that takes nothing for this long has stopped reading.
const STALL_TIMEOUT: Duration = Duration::from_secs(15);
/// Held in memory per answer under way, whatever the file's size.
const CHUNK: usize = 64 * 1024;
/// Sent with everything. The web client keeps its token where any script of
/// this origin can read it, so only our own files may run.
const SECURITY_HEADERS: &str = "Content-Security-Policy: default-src 'self'; \
    script-src 'self' 'wasm-unsafe-eval'; style-src 'self' 'unsafe-inline'; \
    img-src 'self' data: blob:; connect-src 'self'; object-src 'none'; base-uri 'none'; \
    frame-ancestors 'none'\r\n\
    X-Content-Type-Options: nosniff\r\nX-Frame-Options: DENY\r\n\
    Referrer-Policy: no-referrer\r\n";
const MAX_HEAD: usize = 16 * 1024;
const MAX_HEADERS: usize = 64;
const MAX_PAIR_BODY: usize = 4096;

pub struct Head {
    pub method: String,
    /// Without the query.
    pub path: String,
    /// Names in lower case.
    headers: Vec<(String, Vec<u8>)>,
    len: usize,
}

impl Head {
    /// `Ok(None)`: more bytes are needed.
    fn parse(bytes: &[u8]) -> Result<Option<Self>, httparse::Error> {
        let mut headers = [httparse::EMPTY_HEADER; MAX_HEADERS];
        let mut request = httparse::Request::new(&mut headers);
        let httparse::Status::Complete(len) = request.parse(bytes)? else {
            return Ok(None);
        };
        let target = request.path.unwrap_or_default();
        Ok(Some(Self {
            method: request.method.unwrap_or_default().to_owned(),
            path: target
                .split(['?', '#'])
                .next()
                .unwrap_or_default()
                .to_owned(),
            headers: request
                .headers
                .iter()
                .map(|h| (h.name.to_ascii_lowercase(), h.value.to_vec()))
                .collect(),
            len,
        }))
    }

    pub fn header(&self, name: &str) -> Option<&[u8]> {
        self.headers
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, value)| value.as_slice())
    }

    /// Every comma separated value of a header that may repeat.
    pub fn list(&self, name: &str) -> impl Iterator<Item = &str> {
        self.headers
            .iter()
            .filter(move |(n, _)| n == name)
            .filter_map(|(_, value)| std::str::from_utf8(value).ok())
            .flat_map(|value| value.split(','))
            .map(str::trim)
    }

    pub fn is_websocket(&self) -> bool {
        self.list("upgrade")
            .any(|value| value.eq_ignore_ascii_case("websocket"))
    }
}

/// The request head, left in the socket for the WebSocket handshake.
pub async fn peek_head(stream: &TcpStream) -> Option<Head> {
    let mut buffer = vec![0; MAX_HEAD];
    let peek = async {
        loop {
            let n = stream.peek(&mut buffer).await.ok()?;
            if n == 0 {
                return None;
            }
            match Head::parse(&buffer[..n]) {
                Ok(Some(head)) => return Some(head),
                Ok(None) if n < MAX_HEAD => tokio::time::sleep(Duration::from_millis(5)).await,
                _ => return None,
            }
        }
    };
    timeout(READ_TIMEOUT, peek).await.ok().flatten()
}

async fn consume(stream: &mut TcpStream, len: usize) -> Option<Vec<u8>> {
    let mut bytes = vec![0; len];
    timeout(READ_TIMEOUT, stream.read_exact(&mut bytes))
        .await
        .ok()?
        .ok()?;
    Some(bytes)
}

/// When a connection last got somewhere: the one that has not for longest is
/// the first to go when there are too many.
#[derive(Clone)]
pub struct Progress(Arc<Mutex<Instant>>);

impl Progress {
    pub fn new() -> Self {
        Self(Arc::new(Mutex::new(Instant::now())))
    }

    fn touch(&self) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Instant::now();
    }

    pub fn last(&self) -> Instant {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

enum Body {
    Bytes(Vec<u8>),
    /// Read a chunk at a time, this many bytes of it.
    File(fs::File, u64),
}

impl Body {
    fn len(&self) -> u64 {
        match self {
            Self::Bytes(bytes) => bytes.len() as u64,
            Self::File(_, len) => *len,
        }
    }
}

pub struct Response {
    status: &'static str,
    content_type: &'static str,
    cache: &'static str,
    body: Body,
}

impl Response {
    pub fn new(status: &'static str, content_type: &'static str, body: Vec<u8>) -> Self {
        Self {
            status,
            content_type,
            cache: "private, no-store",
            body: Body::Bytes(body),
        }
    }

    /// The file as it is now: one rebuilt or removed meanwhile does not change
    /// what this answer sends.
    fn file(content_type: &'static str, path: &Path) -> Option<Self> {
        let file = fs::File::open(path).ok()?;
        let metadata = file.metadata().ok()?;
        metadata.is_file().then(|| Self {
            body: Body::File(file, metadata.len()),
            ..Self::new("200 OK", content_type, Vec::new())
        })
    }

    pub fn empty(status: &'static str) -> Self {
        Self::new(status, "text/plain; charset=utf-8", Vec::new())
    }

    fn json(status: &'static str, value: serde_json::Value) -> Self {
        Self::new(status, "application/json", value.to_string().into_bytes())
    }
}

/// Fails if the client takes nothing for `stall`.
async fn put(
    stream: &mut TcpStream,
    mut bytes: &[u8],
    stall: Duration,
    progress: &Progress,
) -> io::Result<()> {
    while !bytes.is_empty() {
        let written = timeout(stall, stream.write(bytes)).await??;
        if written == 0 {
            return Err(io::ErrorKind::WriteZero.into());
        }
        bytes = &bytes[written..];
        progress.touch();
    }
    Ok(())
}

async fn send(
    stream: &mut TcpStream,
    response: Response,
    with_body: bool,
    stall: Duration,
    progress: &Progress,
) -> io::Result<()> {
    let header = format!(
        "HTTP/1.1 {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nCache-Control: {}\r\n\
         {SECURITY_HEADERS}Connection: close\r\n\r\n",
        response.status,
        response.content_type,
        response.body.len(),
        response.cache,
    );
    put(stream, header.as_bytes(), stall, progress).await?;
    match response.body {
        _ if !with_body => {}
        Body::Bytes(bytes) => put(stream, &bytes, stall, progress).await?,
        Body::File(mut file, mut left) => {
            let mut chunk = vec![0; CHUNK];
            while left > 0 {
                let want = chunk.len().min(usize::try_from(left).unwrap_or(CHUNK));
                let n = file.read(&mut chunk[..want])?;
                // Cut short while being rewritten in place.
                if n == 0 {
                    return Err(io::ErrorKind::UnexpectedEof.into());
                }
                put(stream, &chunk[..n], stall, progress).await?;
                left -= n as u64;
            }
        }
    }
    stream.shutdown().await
}

/// Answer and close. `with_body` is false for `HEAD`.
async fn write(mut stream: TcpStream, response: Response, with_body: bool, progress: &Progress) {
    let send = send(&mut stream, response, with_body, STALL_TIMEOUT, progress);
    // The client may have gone away.
    if !matches!(timeout(WRITE_TIMEOUT, send).await, Ok(Ok(()))) {
        return;
    }
    // Closing with unread input would reset the connection and lose the answer.
    let drain = async {
        let mut chunk = [0; 1024];
        while matches!(stream.read(&mut chunk).await, Ok(n) if n > 0) {}
    };
    let _ = timeout(Duration::from_secs(1), drain).await;
}

/// Refuse a request without acting on it.
pub async fn refuse(mut stream: TcpStream, head: &Head, status: &'static str, progress: &Progress) {
    if consume(&mut stream, head.len).await.is_some() {
        write(stream, Response::empty(status), true, progress).await;
    }
}

/// `<session>/<name>.png`, both generated by us, so nothing else is reachable.
fn preview_file(previews: &Path, path: &str) -> Option<PathBuf> {
    let (session, name) = path.strip_prefix("/mockups/")?.split_once('/')?;
    let hex = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_hexdigit());
    (hex(session) && name.strip_suffix(".png").is_some_and(hex))
        .then(|| previews.join(session).join(name))
}

/// A mockup image; the caller says whether the request may have it.
pub async fn preview(
    stream: TcpStream,
    head: &Head,
    allowed: bool,
    previews: &Path,
    progress: &Progress,
) {
    let found = preview_file(previews, &head.path).map(|file| (file, "image/png"));
    image(stream, head, allowed, found, progress).await;
}

/// An image of a message, under the same rule as a preview.
pub async fn attachment(
    stream: TcpStream,
    head: &Head,
    allowed: bool,
    root: &Path,
    progress: &Progress,
) {
    let found = attachments::file(root, &head.path);
    image(stream, head, allowed, found, progress).await;
}

async fn image(
    mut stream: TcpStream,
    head: &Head,
    allowed: bool,
    found: Option<(PathBuf, &'static str)>,
    progress: &Progress,
) {
    if consume(&mut stream, head.len).await.is_none() {
        return;
    }
    let response = if !allowed {
        Response::empty("401 Unauthorized")
    } else {
        found
            .and_then(|(file, content_type)| Response::file(content_type, &file))
            .unwrap_or_else(|| Response::empty("404 Not Found"))
    };
    write(stream, response, head.method != "HEAD", progress).await;
}

pub async fn pair(mut stream: TcpStream, head: &Head, remote: &Remote, progress: &Progress) {
    if consume(&mut stream, head.len).await.is_none() {
        return;
    }
    let length = head
        .header("content-length")
        .and_then(|v| std::str::from_utf8(v).ok()?.trim().parse::<usize>().ok())
        .filter(|&n| n <= MAX_PAIR_BODY);
    let body = match length {
        Some(length) => consume(&mut stream, length).await.unwrap_or_default(),
        None => Vec::new(),
    };

    #[derive(Default, Deserialize)]
    struct Body {
        code: String,
        #[serde(default)]
        name: String,
    }
    // An unreadable body is a wrong code, and counts as an attempt.
    let body: Body = serde_json::from_slice(&body).unwrap_or_default();
    let agent = head.header("user-agent").unwrap_or_default();
    let agent = String::from_utf8_lossy(agent);
    let response = match remote.pair(&body.code, &body.name, &agent) {
        Ok(token) => Response::json("200 OK", serde_json::json!({ "token": token })),
        Err(error) => {
            let (status, error) = match error {
                PairError::Expired => ("410 Gone", "expired"),
                PairError::Used => ("409 Conflict", "used"),
                PairError::Invalid => ("400 Bad Request", "invalid"),
                PairError::RateLimited => ("429 Too Many Requests", "rate_limited"),
                PairError::Internal => ("500 Internal Server Error", "invalid"),
            };
            Response::json(status, serde_json::json!({ "error": error }))
        }
    };
    write(stream, response, true, progress).await;
}

/// The file under `web` a path names. Only plain names, and nothing that
/// resolves outside the folder.
fn web_file(web: &Path, path: &str) -> Option<PathBuf> {
    let relative = match path {
        "/" | "/pair" => "index.html",
        _ => path.strip_prefix('/')?,
    };
    let plain = |segment: &str| {
        !segment.is_empty()
            && !segment.starts_with('.')
            && segment
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    };
    if !relative.split('/').all(plain) {
        return None;
    }
    let root = web.canonicalize().ok()?;
    let file = root.join(relative).canonicalize().ok()?;
    (file.starts_with(&root) && file.is_file()).then_some(file)
}

fn content_type(file: &Path) -> &'static str {
    match file
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
    {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "wasm" => "application/wasm",
        "css" => "text/css; charset=utf-8",
        "json" | "map" => "application/json",
        "webmanifest" => "application/manifest+json",
        "png" => "image/png",
        "svg" => "image/svg+xml",
        "ico" => "image/x-icon",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "txt" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

/// `GET` of the web client. Public: it holds no secrets.
pub async fn files(mut stream: TcpStream, head: &Head, web: &Path, progress: &Progress) {
    if consume(&mut stream, head.len).await.is_none() {
        return;
    }
    let found =
        web_file(web, &head.path).and_then(|file| Response::file(content_type(&file), &file));
    let mut response = found.unwrap_or_else(|| {
        let built = web_file(web, "/").is_some();
        if !built && matches!(head.path.as_str(), "/" | "/pair" | "/index.html") {
            let text = b"web bundle not built\n".to_vec();
            Response::new("503 Service Unavailable", "text/plain; charset=utf-8", text)
        } else {
            Response::empty("404 Not Found")
        }
    });
    // Names do not change with content, so ask every time.
    response.cache = "no-cache";
    write(stream, response, head.method != "HEAD", progress).await;
}

#[cfg(test)]
mod tests {
    use tokio::net::TcpListener;

    use super::*;

    #[tokio::test]
    async fn a_client_that_stops_reading_is_given_up_on() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("big");
        // Far more than the socket buffers hold.
        fs::write(&file, vec![0; 32 * 1024 * 1024]).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let _reader = TcpStream::connect(listener.local_addr().unwrap())
            .await
            .unwrap();
        let (mut stream, _) = listener.accept().await.unwrap();
        let response = Response::file("application/wasm", &file).unwrap();
        let progress = Progress::new();
        let stall = Duration::from_millis(200);
        let sending = send(&mut stream, response, true, stall, &progress);
        let sent = timeout(Duration::from_secs(10), sending)
            .await
            .expect("still writing");
        assert_eq!(sent.unwrap_err().kind(), io::ErrorKind::TimedOut);
    }

    #[test]
    fn only_files_inside_the_bundle() {
        let dir = tempfile::tempdir().unwrap();
        let web = dir.path().join("web");
        fs::create_dir_all(web.join("pkg")).unwrap();
        for name in ["index.html", "pkg/a_bg.wasm", ".env"] {
            fs::write(web.join(name), "x").unwrap();
        }
        fs::write(dir.path().join("secret"), "s").unwrap();
        std::os::unix::fs::symlink(dir.path().join("secret"), web.join("link")).unwrap();

        for ok in ["/", "/pair", "/index.html", "/pkg/a_bg.wasm"] {
            assert!(web_file(&web, ok).is_some(), "{ok}");
        }
        for no in [
            "/../secret",
            "/pkg/../../secret",
            "/%2e%2e/secret",
            "//etc/passwd",
            "/link",
            "/.env",
            "/pkg",
            "/pkg/",
            "secret",
            "/a\\..\\secret",
        ] {
            assert!(web_file(&web, no).is_none(), "{no}");
        }
    }
}
