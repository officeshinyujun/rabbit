//! Remote access through real sockets, with a fake `tailscale`. Requests that
//! `tailscale serve` would proxy are imitated with its headers.

mod common;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::time::Duration;

use common::{Client, World, connect, receive, send};
use futures_util::StreamExt;
use rabbit_protocol::*;
use rabbitd::{Config, Daemon};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::{Error, Message};

const HOST: &str = "mac.tail1a2b.ts.net";
const ORIGIN: &str = "https://mac.tail1a2b.ts.net";

struct Home {
    world: World,
    config: Config,
}

impl Home {
    fn new() -> Self {
        let world = World::new();
        let dir = world.path("ts");
        fs::create_dir_all(&dir).unwrap();
        let tailscale = dir.join("tailscale");
        fs::write(&tailscale, include_str!("fake-tailscale.sh")).unwrap();
        fs::set_permissions(&tailscale, fs::Permissions::from_mode(0o755)).unwrap();
        let config = Config {
            tailscale,
            ..world.config(&world.path("no-claude"), &[])
        };
        Self { world, config }
    }

    async fn start(&self) -> Daemon {
        Daemon::start(self.config.clone()).await.unwrap()
    }

    fn flag(&self, name: &str, value: Option<&str>) {
        let path = self.world.path("ts").join(name);
        match value {
            Some(value) => fs::write(path, value).unwrap(),
            None => fs::remove_file(path).unwrap(),
        }
    }

    /// What the fake serves at `/` on an HTTPS port.
    fn served(&self, port: u16) -> Option<String> {
        fs::read_to_string(self.world.path(&format!("ts/port-{port}"))).ok()
    }

    fn calls(&self) -> String {
        fs::read_to_string(self.world.path("ts/args.log")).unwrap_or_default()
    }

    fn token(&self) -> String {
        fs::read_to_string(self.world.path("data/token")).unwrap()
    }
}

async fn access(client: &mut Client, request: Request) -> RemoteAccess {
    match client.request(request).await {
        Ok(Reply::RemoteAccess { access }) => access,
        other => panic!("{other:?}"),
    }
}

async fn turn(client: &mut Client, enabled: bool) -> RemoteAccess {
    access(client, Request::SetRemoteAccess { enabled }).await
}

async fn status(client: &mut Client) -> RemoteAccess {
    access(client, Request::GetRemoteAccess { refresh: true }).await
}

async fn new_link(client: &mut Client) -> PairingLink {
    match client.request(Request::CreatePairing).await {
        Ok(Reply::PairingCreated { pairing }) => pairing,
        other => panic!("{other:?}"),
    }
}

fn code(link: &PairingLink) -> &str {
    link.link.split_once("/pair#").unwrap().1
}

/// One raw HTTP exchange: status, head and body.
async fn http(daemon: &Daemon, request: String) -> (u16, String, Vec<u8>) {
    let mut stream = TcpStream::connect(daemon.addr).await.unwrap();
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut bytes = Vec::new();
    stream.read_to_end(&mut bytes).await.unwrap();
    let end = bytes.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
    let head = String::from_utf8(bytes[..end].to_vec()).unwrap();
    let status = head.split(' ').nth(1).unwrap().parse().unwrap();
    (status, head, bytes[end + 4..].to_vec())
}

/// A request as `tailscale serve` forwards it from the phone.
fn proxied(method: &str, path: &str, headers: &str, body: &str) -> String {
    format!(
        "{method} {path} HTTP/1.1\r\nHost: {HOST}\r\nX-Forwarded-Host: {HOST}\r\n\
         X-Forwarded-For: 100.64.0.7\r\n{headers}Content-Length: {}\r\n\r\n{body}",
        body.len()
    )
}

async fn post_pair(daemon: &Daemon, code: &str, name: &str) -> (u16, Value) {
    let body = json!({ "code": code, "name": name }).to_string();
    let headers = format!(
        "Origin: {ORIGIN}\r\nContent-Type: application/json\r\n\
         User-Agent: Mozilla/5.0 (iPhone; CPU iPhone OS 26_0 like Mac OS X)\r\n"
    );
    let (status, _, body) = http(daemon, proxied("POST", "/pair", &headers, &body)).await;
    (status, serde_json::from_slice(&body).unwrap_or(Value::Null))
}

async fn pair(daemon: &Daemon, client: &mut Client, name: &str) -> String {
    let link = new_link(client).await;
    let (status, body) = post_pair(daemon, code(&link), name).await;
    assert_eq!(status, 200, "{body}");
    body["token"].as_str().unwrap().to_owned()
}

/// A WebSocket upgrade with the headers given; `Ok` is the socket and the
/// subprotocol the server chose.
async fn upgrade(
    daemon: &Daemon,
    path: &str,
    headers: &[(&'static str, String)],
) -> Result<(common::Socket, Option<String>), u16> {
    let mut request = format!("ws://{}{path}", daemon.addr)
        .into_client_request()
        .unwrap();
    for (name, value) in headers {
        request.headers_mut().insert(*name, value.parse().unwrap());
    }
    match tokio_tungstenite::connect_async(request).await {
        Ok((socket, response)) => {
            let chosen = response.headers().get("sec-websocket-protocol");
            Ok((socket, chosen.map(|v| v.to_str().unwrap().to_owned())))
        }
        Err(Error::Http(response)) => Err(response.status().as_u16()),
        Err(other) => panic!("{other}"),
    }
}

/// The web client's upgrade, through the proxy.
fn browser(token: &str) -> [(&'static str, String); 4] {
    [
        ("host", HOST.into()),
        ("origin", ORIGIN.into()),
        ("x-forwarded-for", "100.64.0.7".into()),
        ("sec-websocket-protocol", format!("rabbit, bearer.{token}")),
    ]
}

async fn web_socket(daemon: &Daemon, token: &str) -> Result<common::Socket, u16> {
    let (mut socket, chosen) = upgrade(daemon, "/ws", &browser(token)).await?;
    // Never the protocol that carries the token.
    assert_eq!(chosen.as_deref(), Some("rabbit"));
    let hello = ClientMessage::Hello(Hello {
        protocol_version: PROTOCOL_VERSION,
        resume: None,
    });
    send(&mut socket, &hello).await;
    assert!(matches!(
        receive(&mut socket).await,
        ServerMessage::Welcome(_)
    ));
    Ok(socket)
}

async fn closed(socket: &mut common::Socket) {
    let end = async {
        loop {
            match socket.next().await {
                Some(Ok(Message::Close(frame))) => break frame.map(|f| u16::from(f.code)),
                Some(Ok(_)) => {}
                _ => break None,
            }
        }
    };
    let code = timeout(Duration::from_secs(5), end)
        .await
        .expect("still open");
    assert_eq!(code, Some(4001));
}

async fn preview_status(daemon: &Daemon, token: &str) -> u16 {
    let headers = format!("Authorization: Bearer {token}\r\n");
    let mockup = proxied("GET", "/mockups/0a/1b.png", &headers, "");
    let status = http(daemon, mockup).await.0;
    // Message images are under the same rule.
    let image = proxied("GET", "/attachments/0a/1b.png", &headers, "");
    assert_eq!(http(daemon, image).await.0, status);
    status
}

#[tokio::test]
async fn off_by_default_then_on_and_off_again() {
    let home = Home::new();
    let daemon = home.start().await;
    let target = format!("http://{}", daemon.addr);
    // Nothing is run until someone looks.
    assert_eq!(home.calls(), "");
    let mut client = Client::open(&daemon, None).await;
    let quiet = access(&mut client, Request::GetRemoteAccess { refresh: false }).await;
    assert_eq!(quiet.tailscale, TailscaleState::Unknown);
    assert_eq!(home.calls(), "");
    let seen = status(&mut client).await;
    assert!(!seen.enabled && seen.address.is_none() && seen.devices.is_empty());
    assert_eq!(seen.tailscale, TailscaleState::Connected);
    assert!(client.request(Request::CreatePairing).await.is_err());
    // Off: the tailnet name is neither an origin nor a host that is let in.
    let (code_, _, _) = http(&daemon, proxied("GET", "/", "", "")).await;
    assert_eq!(code_, 403);
    let origin = connect(&daemon, Some(&home.token()), Some(ORIGIN)).await;
    assert!(matches!(origin, Err(Error::Http(r)) if r.status() == 403));

    let on = turn(&mut client, true).await;
    assert!(on.enabled, "{on:?}");
    assert_eq!(on.address.as_deref(), Some(ORIGIN));
    assert_eq!(home.served(443), Some(target.clone()));
    assert!(
        home.calls()
            .contains(&format!("serve --bg --https=443 {target}\n"))
    );
    let (code_, _, _) = http(&daemon, proxied("GET", "/", "", "")).await;
    assert_eq!(code_, 503, "let in, with no web bundle");

    let off = turn(&mut client, false).await;
    assert!(!off.enabled && off.address.is_none() && off.problem.is_none());
    assert_eq!(home.served(443), None);
    assert!(
        home.calls()
            .contains("serve --https=443 --set-path=/ off\n")
    );
    assert!(!home.calls().contains("funnel") && !home.calls().contains("reset"));
    let (code_, _, _) = http(&daemon, proxied("GET", "/", "", "")).await;
    assert_eq!(code_, 403);
    daemon.shutdown().await;
}

#[tokio::test]
async fn another_serve_config_is_left_alone() {
    let home = Home::new();
    home.flag("port-443", Some("http://127.0.0.1:3000"));
    let daemon = home.start().await;
    let mut client = Client::open(&daemon, None).await;

    let on = turn(&mut client, true).await;
    let address = format!("{ORIGIN}:8443");
    assert_eq!(on.address.as_deref(), Some(address.as_str()));
    assert_eq!(home.served(443).as_deref(), Some("http://127.0.0.1:3000"));
    assert_eq!(home.served(8443), Some(format!("http://{}", daemon.addr)));
    assert!(
        new_link(&mut client)
            .await
            .link
            .starts_with(&format!("{address}/pair#"))
    );

    turn(&mut client, false).await;
    assert_eq!(home.served(443).as_deref(), Some("http://127.0.0.1:3000"));
    assert_eq!(home.served(8443), None);

    // Every port taken: it stays off and says why.
    for port in ["port-8443", "port-10000"] {
        home.flag(port, Some("http://127.0.0.1:3000"));
    }
    let refused = turn(&mut client, true).await;
    assert!(!refused.enabled && refused.problem.is_some());
    daemon.shutdown().await;
}

#[tokio::test]
async fn never_public() {
    let home = Home::new();
    home.flag("funnel-443", Some(""));
    let daemon = home.start().await;
    let mut client = Client::open(&daemon, None).await;
    // A funneled port is not used.
    let on = turn(&mut client, true).await;
    assert_eq!(on.address, Some(format!("{ORIGIN}:8443")));
    assert_eq!(home.served(443), None);

    // A request that came from the internet is refused outright.
    let funnel = format!("Host: {HOST}:8443\r\nTailscale-Funnel-Request: ?1\r\n");
    let request = format!("GET / HTTP/1.1\r\n{funnel}\r\n");
    assert_eq!(http(&daemon, request).await.0, 403);

    // Funnel switched on for our port later: remote access turns itself off.
    home.flag("funnel-8443", Some(""));
    let seen = status(&mut client).await;
    assert!(!seen.enabled && seen.problem.unwrap().contains("Funnel"));
    assert_eq!(home.served(8443), None);
    daemon.shutdown().await;
}

#[tokio::test]
async fn tailscale_that_cannot_serve_is_reported() {
    let mut home = Home::new();
    home.flag("down", Some(""));
    let daemon = home.start().await;
    let mut client = Client::open(&daemon, None).await;
    let refused = turn(&mut client, true).await;
    assert!(!refused.enabled);
    assert_eq!(refused.tailscale, TailscaleState::NotConnected);

    home.flag("down", None);
    home.flag("nohttps", Some(""));
    let refused = turn(&mut client, true).await;
    assert_eq!(refused.tailscale, TailscaleState::HttpsDisabled);

    home.flag("nohttps", None);
    home.flag("consent", Some(""));
    let refused = turn(&mut client, true).await;
    assert!(!refused.enabled);
    assert_eq!(
        refused.help_url.as_deref(),
        Some("https://login.tailscale.com/f/serve?node=abc")
    );
    daemon.shutdown().await;

    home.config.tailscale = home.world.path("not-installed");
    let daemon = home.start().await;
    let mut client = Client::open(&daemon, None).await;
    let refused = turn(&mut client, true).await;
    assert!(!refused.enabled);
    assert_eq!(refused.tailscale, TailscaleState::NotInstalled);
    daemon.shutdown().await;
}

#[tokio::test]
async fn pairing_then_revoking() {
    let home = Home::new();
    let daemon = home.start().await;
    let mut owner = Client::open(&daemon, None).await;
    turn(&mut owner, true).await;

    let link = new_link(&mut owner).await;
    assert_eq!(status(&mut owner).await.pairing.unwrap().id, link.id);
    let ten_minutes = 10 * 60 * 1000;
    let now = std::time::UNIX_EPOCH.elapsed().unwrap().as_millis() as u64;
    assert!(link.expires_at.abs_diff(now + ten_minutes) < 5_000);

    let (code_, body) = post_pair(&daemon, "0000", "x").await;
    assert_eq!((code_, body["error"].as_str()), (400, Some("invalid")));
    let (code_, body) = post_pair(&daemon, code(&link), "폰").await;
    assert_eq!(code_, 200);
    let token = body["token"].as_str().unwrap().to_owned();
    let (code_, body) = post_pair(&daemon, code(&link), "x").await;
    assert_eq!((code_, body["error"].as_str()), (409, Some("used")));
    let replaced = new_link(&mut owner).await;
    owner.request(Request::CancelPairing).await.unwrap();
    let (code_, body) = post_pair(&daemon, code(&replaced), "x").await;
    assert_eq!((code_, body["error"].as_str()), (410, Some("expired")));

    let other = pair(&daemon, &mut owner, "회사 MacBook").await;
    let mut socket = web_socket(&daemon, &token).await.unwrap();
    let mut kept = web_socket(&daemon, &other).await.unwrap();
    let devices = status(&mut owner).await.devices;
    assert_eq!(devices.len(), 2);
    assert_eq!(
        (devices[0].name.as_str(), devices[0].kind),
        ("폰", DeviceKind::Phone)
    );
    assert!(devices[0].connected && devices[1].connected);
    assert_eq!(
        preview_status(&daemon, &token).await,
        404,
        "let in, no image"
    );

    // A paired device cannot manage remote access.
    let manage = [
        Request::GetRemoteAccess { refresh: false },
        Request::SetRemoteAccess { enabled: false },
        Request::CreatePairing,
        Request::CancelPairing,
        Request::RevokeDevice {
            device_id: devices[1].id.clone(),
        },
    ];
    for (id, request) in manage.into_iter().enumerate() {
        let id = id as u64 + 1;
        send(&mut socket, &ClientMessage::Request { id, request }).await;
        loop {
            match receive(&mut socket).await {
                ServerMessage::Failure {
                    id: Some(got),
                    error,
                } if got == id => {
                    assert_eq!(error.code, ErrorCode::LocalOnly);
                    break;
                }
                ServerMessage::Reply { id: got, reply } if got == id => panic!("{reply:?}"),
                _ => {}
            }
        }
    }

    let revoke = Request::RevokeDevice {
        device_id: devices[0].id.clone(),
    };
    let left = access(&mut owner, revoke).await;
    assert_eq!(left.devices.len(), 1);
    // FR-15: the open socket drops and the next request gets 401.
    closed(&mut socket).await;
    assert_eq!(web_socket(&daemon, &token).await.err(), Some(401));
    assert_eq!(preview_status(&daemon, &token).await, 401);
    // The other device is untouched.
    let request = Request::ListTerminals { project_id: None };
    send(&mut kept, &ClientMessage::Request { id: 9, request }).await;
    while !matches!(receive(&mut kept).await, ServerMessage::Reply { id: 9, .. }) {}

    // Off drops devices; they stay paired for the next time.
    turn(&mut owner, false).await;
    closed(&mut kept).await;
    assert_eq!(preview_status(&daemon, &other).await, 403);
    let protocol = [("sec-websocket-protocol", format!("rabbit, bearer.{other}"))];
    assert_eq!(upgrade(&daemon, "/ws", &protocol).await.err(), Some(401));
    turn(&mut owner, true).await;
    web_socket(&daemon, &other).await.unwrap();

    // Secrets reach neither the command line nor the disk.
    let saved = fs::read_to_string(home.world.path("data/remote.json")).unwrap();
    for secret in [&token, &other, code(&link), code(&replaced), &home.token()] {
        assert!(!saved.contains(secret) && !home.calls().contains(secret));
    }
    daemon.shutdown().await;
}

#[tokio::test]
async fn pairing_is_rate_limited() {
    let home = Home::new();
    let daemon = home.start().await;
    let mut owner = Client::open(&daemon, None).await;
    turn(&mut owner, true).await;
    let link = new_link(&mut owner).await;
    for _ in 0..10 {
        assert_eq!(post_pair(&daemon, "guess", "x").await.0, 400);
    }
    let (code_, body) = post_pair(&daemon, "guess", "x").await;
    assert_eq!((code_, body["error"].as_str()), (429, Some("rate_limited")));
    // Ten junk requests from a stranger do not keep the owner's phone out.
    let (code_, body) = post_pair(&daemon, code(&link), "x").await;
    assert_eq!(code_, 200, "{body}");
    daemon.shutdown().await;
}

#[tokio::test]
async fn kept_across_restarts_and_expired_after_thirty_days() {
    let home = Home::new();
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let mut config = home.config.clone();
    config.port = port;
    let daemon = Daemon::start(config.clone()).await.unwrap();
    let mut owner = Client::open(&daemon, None).await;
    turn(&mut owner, true).await;
    let fresh = pair(&daemon, &mut owner, "fresh").await;
    let stale = pair(&daemon, &mut owner, "stale").await;
    daemon.shutdown().await;

    // One device has not been used for 30 days.
    let path = home.world.path("data/remote.json");
    let mut saved: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let old = saved["devices"][1]["last_seen"].as_u64().unwrap() - 30 * 24 * 60 * 60 * 1000;
    saved["devices"][1]["last_seen"] = old.into();
    fs::write(&path, saved.to_string()).unwrap();
    assert_eq!(home.served(443), None);

    let daemon = Daemon::start(config).await.unwrap();
    assert_eq!(web_socket(&daemon, &stale).await.err(), Some(401));
    assert_eq!(preview_status(&daemon, &stale).await, 401);
    web_socket(&daemon, &fresh).await.unwrap();
    let mut owner = Client::open(&daemon, None).await;
    let seen = status(&mut owner).await;
    assert!(seen.enabled);
    assert_eq!(seen.devices.len(), 1);
    assert_eq!(
        seen.devices[0].expires_at - seen.devices[0].last_seen,
        30 * 24 * 60 * 60 * 1000
    );
    assert_eq!(home.served(443), Some(format!("http://{}", daemon.addr)));
    daemon.shutdown().await;
}

#[tokio::test]
async fn who_may_use_which_token() {
    let home = Home::new();
    let daemon = home.start().await;
    let mut owner = Client::open(&daemon, None).await;
    turn(&mut owner, true).await;
    let device = pair(&daemon, &mut owner, "d").await;
    let local = home.token();
    let bearer = |token: &str| ("authorization", format!("Bearer {token}"));

    // The local token works directly, never through the tailnet.
    assert!(upgrade(&daemon, "/", &[bearer(&local)]).await.is_ok());
    let through = [bearer(&local), ("host", HOST.into())];
    assert_eq!(upgrade(&daemon, "/ws", &through).await.err(), Some(401));
    let forwarded = [bearer(&local), ("x-forwarded-for", "100.64.0.7".into())];
    assert_eq!(upgrade(&daemon, "/ws", &forwarded).await.err(), Some(401));
    assert_eq!(preview_status(&daemon, &local).await, 401);
    // And never as a subprotocol.
    let protocol = [("sec-websocket-protocol", format!("rabbit, bearer.{local}"))];
    assert_eq!(upgrade(&daemon, "/ws", &protocol).await.err(), Some(401));

    // A device token may use the header too.
    assert!(upgrade(&daemon, "/ws", &[bearer(&device)]).await.is_ok());

    // Origin and Host must be this machine or the tailnet name.
    for (name, value) in [
        ("origin", "https://evil.example"),
        ("origin", "http://mac.tail1a2b.ts.net"),
        ("host", "evil.example"),
    ] {
        let mut headers = browser(&device).to_vec();
        headers.retain(|(n, _)| *n != name);
        headers.push((name, value.into()));
        assert_eq!(
            upgrade(&daemon, "/ws", &headers).await.err(),
            Some(403),
            "{value}"
        );
    }
    let foreign = "Origin: https://evil.example\r\n";
    let request = proxied("POST", "/pair", foreign, "{}");
    assert_eq!(http(&daemon, request).await.0, 403);
    assert_eq!(
        upgrade(&daemon, "/elsewhere", &browser(&device))
            .await
            .err(),
        Some(404)
    );
    daemon.shutdown().await;
}

#[tokio::test]
async fn serves_the_web_bundle() {
    let home = Home::new();
    let daemon = home.start().await;
    let local = format!("Host: {}\r\n", daemon.addr);
    let get = |path: &str| format!("GET {path} HTTP/1.1\r\n{local}\r\n");

    let (status, _, body) = http(&daemon, get("/")).await;
    assert_eq!(
        (status, body.as_slice()),
        (503, &b"web bundle not built\n"[..])
    );
    assert_eq!(http(&daemon, get("/pair")).await.0, 503);

    let web = home.world.path("web");
    fs::create_dir_all(web.join("pkg")).unwrap();
    fs::write(web.join("index.html"), "<!doctype html>rabbit").unwrap();
    fs::write(web.join("pkg/rabbit_bg.wasm"), vec![7; 300_000]).unwrap();
    fs::write(web.join("pkg/rabbit.js"), "export {}").unwrap();
    for path in ["/", "/pair", "/pair?x=1", "/index.html"] {
        let (status, head, body) = http(&daemon, get(path)).await;
        assert_eq!(
            (status, body.as_slice()),
            (200, &b"<!doctype html>rabbit"[..]),
            "{path}"
        );
        assert!(head.contains("Content-Type: text/html"), "{head}");
    }
    let (status, head, body) = http(&daemon, get("/pkg/rabbit_bg.wasm")).await;
    assert_eq!((status, body.len()), (200, 300_000));
    assert!(head.contains("Content-Type: application/wasm"), "{head}");
    let (_, head, _) = http(&daemon, get("/")).await;
    for header in [
        "Content-Security-Policy: default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; \
         style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; connect-src 'self'; \
         object-src 'none'; base-uri 'none'; frame-ancestors 'none'",
        "X-Content-Type-Options: nosniff",
        "Referrer-Policy: no-referrer",
    ] {
        assert!(head.lines().any(|line| line == header), "{header}: {head}");
    }
    let (_, head, _) = http(&daemon, get("/pkg/rabbit.js")).await;
    assert!(head.contains("Content-Type: text/javascript"), "{head}");
    let head_only = format!("HEAD /pkg/rabbit.js HTTP/1.1\r\n{local}\r\n");
    let (status, head, body) = http(&daemon, head_only).await;
    assert!(status == 200 && head.contains("Content-Length: 9") && body.is_empty());

    for path in [
        "/nope",
        "/../data/token",
        "/%2e%2e/data/token",
        "/pkg",
        "/ws",
    ] {
        let (status, _, body) = http(&daemon, get(path)).await;
        assert_eq!((status, body.len()), (404, 0), "{path}");
    }
    let put = format!("PUT / HTTP/1.1\r\n{local}\r\n");
    assert_eq!(http(&daemon, put).await.0, 405);
    // A preview still needs a token.
    assert_eq!(http(&daemon, get("/mockups/0a/1b.png")).await.0, 401);
    assert_eq!(http(&daemon, get("/attachments/0a/1b.png")).await.0, 401);
    // Rebuilt as `web/build.sh` does it, under a running daemon.
    fs::remove_dir_all(&web).unwrap();
    fs::create_dir_all(&web).unwrap();
    fs::write(web.join("index.html"), "<!doctype html>rebuilt").unwrap();
    let (status, _, body) = http(&daemon, get("/")).await;
    assert_eq!(
        (status, body.as_slice()),
        (200, &b"<!doctype html>rebuilt"[..])
    );
    daemon.shutdown().await;
}

async fn request(socket: &mut common::Socket, id: u64, request: Request) -> Reply {
    send(socket, &ClientMessage::Request { id, request }).await;
    loop {
        match receive(socket).await {
            ServerMessage::Reply { id: got, reply } if got == id => return reply,
            ServerMessage::Failure { error, .. } => panic!("{error:?}"),
            _ => {}
        }
    }
}

/// An unpaired peer asks for the large file again and again and reads nothing.
#[tokio::test]
async fn strangers_who_stop_reading_shut_nobody_out() {
    const BIG: usize = 8 << 20;
    const FLOOD: usize = 200;
    let home = Home::new();
    let daemon = home.start().await;
    let mut owner = Client::open(&daemon, None).await;
    turn(&mut owner, true).await;
    let device = pair(&daemon, &mut owner, "d").await;
    let web = home.world.path("web");
    fs::create_dir_all(&web).unwrap();
    fs::write(web.join("rabbit_bg.wasm"), vec![7; BIG]).unwrap();
    let mut kept = web_socket(&daemon, &device).await.unwrap();

    let get = proxied("GET", "/rabbit_bg.wasm", "", "");
    let mut stalled = Vec::new();
    for _ in 0..FLOOD {
        let mut stream = TcpStream::connect(daemon.addr).await.unwrap();
        stream.write_all(get.as_bytes()).await.unwrap();
        stalled.push(stream);
    }

    // Open sockets are untouched and new ones get in, as does pairing.
    let terminals = Request::ListTerminals { project_id: None };
    request(&mut kept, 1, terminals).await;
    let mut late = Client::open(&daemon, None).await;
    web_socket(&daemon, &device).await.unwrap();
    pair(&daemon, &mut late, "late").await;

    // All but the last few were closed to make room, long before their answer
    // was through.
    let mut whole = 0;
    let mut chunk = vec![0; 64 * 1024];
    for mut stream in stalled {
        let mut got = 0;
        let drain = async {
            while let Ok(n @ 1..) = stream.read(&mut chunk).await {
                got += n;
            }
        };
        timeout(Duration::from_secs(10), drain)
            .await
            .expect("still open");
        whole += usize::from(got > BIG);
    }
    assert!(whole <= 32, "{whole} of {FLOOD} were still being served");
    daemon.shutdown().await;
}

#[tokio::test]
async fn the_serve_handler_does_not_outlive_the_daemon() {
    let home = Home::new();
    let other = "http://127.0.0.1:3000";
    home.flag("port-443", Some(other));
    let daemon = home.start().await;
    let mut owner = Client::open(&daemon, None).await;
    let address = format!("{ORIGIN}:8443");
    assert_eq!(turn(&mut owner, true).await.address, Some(address.clone()));
    daemon.shutdown().await;
    assert_eq!(home.served(8443), None);
    assert_eq!(home.served(443).as_deref(), Some(other));

    // Back on, at the same address although 443 is free by now: phones keep
    // their token per address.
    home.flag("port-443", None);
    let daemon = home.start().await;
    let mut owner = Client::open(&daemon, None).await;
    let seen = status(&mut owner).await;
    assert!(seen.enabled);
    assert_eq!(seen.address, Some(address));
    assert_eq!(home.served(8443), Some(format!("http://{}", daemon.addr)));
    assert_eq!(home.served(443), None);
    daemon.shutdown().await;

    // Someone funnels that port while we serve nothing: leave it to them.
    home.flag("funnel-8443", Some(""));
    let daemon = home.start().await;
    let mut owner = Client::open(&daemon, None).await;
    let seen = status(&mut owner).await;
    assert!(seen.enabled, "{seen:?}");
    assert_eq!(seen.address.as_deref(), Some(ORIGIN));
    assert_eq!(home.served(8443), None);
    daemon.shutdown().await;

    // Tailscale still coming up when the daemon starts: the handler follows
    // without anyone opening the settings screen.
    home.flag("down", Some(""));
    let daemon = home.start().await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(home.served(443), None);
    home.flag("down", None);
    let back = async {
        while home.served(443).is_none() {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    };
    timeout(Duration::from_secs(20), back)
        .await
        .expect("not served");
    daemon.shutdown().await;
    assert_eq!(home.served(443), None);
}

fn alive(pid: i32) -> bool {
    // SAFETY: signal 0 only asks whether the process is there.
    unsafe { libc::kill(pid, 0) == 0 }
}

#[tokio::test]
async fn revoking_closes_the_terminals_the_device_opened() {
    let home = Home::new();
    let daemon = home.start().await;
    let mut owner = Client::open(&daemon, None).await;
    turn(&mut owner, true).await;
    let path = home.world.path("project").display().to_string();
    let add = Request::AddProject {
        path,
        trusted: true,
    };
    let Ok(Reply::ProjectAdded { project_id }) = owner.request(add).await else {
        panic!("no project");
    };
    let open = || Request::TerminalOpen {
        project_id: project_id.clone(),
        cols: 80,
        rows: 24,
    };
    let Ok(Reply::TerminalOpened { terminal_id: local }) = owner.request(open()).await else {
        panic!("no terminal");
    };

    // Two devices, a terminal each; the first leaves something running.
    let mut sockets = Vec::new();
    let mut terminals = Vec::new();
    for name in ["lost", "kept"] {
        let token = pair(&daemon, &mut owner, name).await;
        let mut socket = web_socket(&daemon, &token).await.unwrap();
        let Reply::TerminalOpened { terminal_id } = request(&mut socket, 1, open()).await else {
            panic!("no terminal");
        };
        sockets.push(socket);
        terminals.push(terminal_id);
    }
    let pid_file = home.world.path("pid");
    let script = format!("sh -c 'echo $$ > {}; exec sleep 600'\n", pid_file.display());
    let input = Request::TerminalInput {
        terminal_id: terminals[0].clone(),
        data: TerminalBytes(script.into_bytes()),
    };
    request(&mut sockets[0], 2, input).await;
    let started = async {
        loop {
            let text = fs::read_to_string(&pid_file).unwrap_or_default();
            if let Ok(pid) = text.trim().parse::<i32>() {
                break pid;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    let pid = timeout(Duration::from_secs(10), started).await.unwrap();

    let lost = status(&mut owner).await.devices[0].id.clone();
    let revoke = Request::RevokeDevice { device_id: lost };
    access(&mut owner, revoke).await;
    let list = Request::ListTerminals { project_id: None };
    let Ok(Reply::Terminals { terminals: left }) = owner.request(list.clone()).await else {
        panic!("no list");
    };
    let left: Vec<_> = left.into_iter().map(|t| t.id).collect();
    assert_eq!(left, [local.clone(), terminals[1].clone()]);
    let gone = async {
        while alive(pid) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    timeout(Duration::from_secs(10), gone)
        .await
        .expect("still running");

    // Turning access off revokes nobody, so it closes nothing.
    turn(&mut owner, false).await;
    let Ok(Reply::Terminals { terminals: left }) = owner.request(list).await else {
        panic!("no list");
    };
    assert_eq!(left.len(), 2);
    daemon.shutdown().await;
}
