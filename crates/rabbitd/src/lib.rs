//! rabbitd: owns the harness processes and all state; clients are remote
//! controls speaking [`rabbit_protocol`] over a WebSocket on 127.0.0.1.
//!
//! # Remote access
//!
//! Off by default. While on, `tailscale serve` (tailnet only, never funnel)
//! proxies HTTPS to the same port, and paired devices get the web client,
//! `POST /pair` and a WebSocket on `/ws` with their own tokens. The local
//! token is accepted only on direct loopback connections.
//!
//! # Connecting (and starting the daemon from an app)
//!
//! 1. The data dir is `$RABBIT_DATA_DIR`, else
//!    `~/Library/Application Support/rabbit`.
//! 2. `<data dir>/address` holds `127.0.0.1:<port>` while a daemon runs, and
//!    `<data dir>/token` the bearer token. Connect to `ws://<address>/` with
//!    `Authorization: Bearer <token>`; mockup previews are `GET
//!    http://<address><preview_url>` with the same header, and so are the
//!    images of a message (`/attachments/…`).
//! 3. If there is no `address` file or the connection is refused, start the
//!    `rabbitd` binary with no arguments, then retry until it answers. A second
//!    daemon on the same data dir exits with status 1.
//!
//! Environment: `RABBIT_DATA_DIR`, `RABBIT_PORT` (default 47821, 0 picks a
//! free one), `RABBIT_CLAUDE` (else `claude` from `PATH` or the usual install
//! places), `RABBIT_OPENCODE` (likewise `opencode`), `RABBIT_TAILSCALE` (likewise
//! `tailscale`), `RABBIT_WEB_DIR` (the web client, else `web` beside this
//! executable), `SHELL` (for project terminals, else `/bin/zsh`), `HOME`.
//!
//! The daemon outlives the app: start it in its own process group, send its
//! output to a file or `/dev/null` (not a pipe you close), and give it the
//! `PATH` of a login shell, because the agent's commands inherit it (apps
//! started from Finder have a minimal one). `SIGTERM` or `SIGINT` stops it
//! cleanly. `rabbitd design-gate <dir>` is internal (an MCP server for
//! `claude`).

mod app;
mod attachments;
mod auth;
mod design;
mod diff;
mod folders;
pub mod gate_server;
mod harness;
mod http;
mod hub;
mod opencode;
mod remote;
mod server;
mod store;
mod tailscale;
mod terminal;
mod turn;

use std::fs::{self, DirBuilder};
use std::io::Write;
use std::net::{Ipv4Addr, SocketAddr};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rabbit_protocol::{
    EnvironmentId, EnvironmentInfo, Epoch, ItemBody, SessionStatus, ToolStatus, TurnOutcome,
};
use tokio::net::TcpListener;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinHandle;

use app::{App, Msg, SessionState, new_item};
use auth::random_hex;
use hub::Hub;
use remote::Remote;
use store::Store;
use terminal::Terminals;

pub const DEFAULT_PORT: u16 = 47821;
/// For `tailscale` to remove the serve handler on the way out.
const RETIRE_WAIT: std::time::Duration = std::time::Duration::from_secs(10);

/// To stderr. Unlike `eprintln!`, a closed pipe does not panic the daemon.
pub(crate) fn log(message: std::fmt::Arguments<'_>) {
    let _ = writeln!(std::io::stderr(), "rabbitd: {message}");
}

/// Publish where to connect. Renamed into place, so readers never see half.
fn write_address(path: &Path, addr: SocketAddr) -> std::io::Result<()> {
    let temporary = path.with_extension("tmp");
    fs::write(&temporary, addr.to_string())?;
    fs::rename(temporary, path)
}

#[derive(Debug, Clone)]
pub struct Config {
    /// Token and database. Created with mode 0700.
    pub data_dir: PathBuf,
    /// Where `.claude/skills` (modes and skills) are read from, and where
    /// folder suggestions look.
    pub home: PathBuf,
    /// The login shell of project terminals.
    pub shell: PathBuf,
    /// The `claude` program.
    pub claude: PathBuf,
    /// Extra arguments for every session process.
    pub claude_args: Vec<String>,
    /// The `opencode` program.
    pub opencode: PathBuf,
    /// The `tailscale` program, run only for remote access.
    pub tailscale: PathBuf,
    /// The built web client (`index.html`, js, wasm).
    pub web_dir: PathBuf,
    /// A `rabbitd` binary to serve the `design_gate` tool to the agent.
    pub gate_program: Option<PathBuf>,
    /// 0 picks a free port. The address is always 127.0.0.1.
    pub port: u16,
    /// Shown by clients, e.g. "this Mac".
    pub name: String,
}

pub struct Daemon {
    pub addr: SocketAddr,
    /// The file holding the bearer token clients must send.
    pub token_path: PathBuf,
    mailbox: mpsc::UnboundedSender<Msg>,
    app: JoinHandle<()>,
    server: JoinHandle<()>,
    address_path: PathBuf,
    remote: Arc<Remote>,
    /// Locked so that one daemon at a time owns the data dir.
    lock: fs::File,
}

impl Daemon {
    pub async fn start(config: Config) -> Result<Self, Box<dyn std::error::Error + Send + Sync>> {
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&config.data_dir)?;
        fs::set_permissions(&config.data_dir, fs::Permissions::from_mode(0o700))?;
        let lock = fs::File::create(config.data_dir.join("lock"))?;
        lock.try_lock()
            .map_err(|_| "another rabbitd is using this data dir")?;
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, config.port)).await?;
        let addr = listener.local_addr()?;
        let token_path = config.data_dir.join("token");
        let token: Arc<str> = auth::load_or_create_token(&token_path)?.into();

        let remote = Arc::new(Remote::load(
            config.data_dir.join("remote.json"),
            config.tailscale.clone(),
            addr.port(),
        )?);
        let site = server::Site {
            token,
            previews: config.data_dir.join("mockups"),
            attachments: attachments::root(&config.data_dir),
            web: config.web_dir.clone(),
            port: addr.port(),
            remote: remote.clone(),
        };
        let address_path = config.data_dir.join("address");
        let harness = harness::check_claude(&config.claude, &config.data_dir).await;
        let (mailbox, inbox) = mpsc::unbounded_channel();
        let (terminal_output, terminal_changed) = watch::channel(());
        let store = Store::open(&config.data_dir.join("rabbit.db"))?;
        let environment = EnvironmentInfo {
            id: EnvironmentId(store.meta("environment_id", &random_hex(8))?),
            name: config.name.clone(),
        };
        let allow_all = store.meta("allow_all", "0")? == "1";
        let mut app = App {
            projects: store.projects()?,
            sessions: Vec::new(),
            config: Arc::new(config),
            store,
            hub: Hub::new(Epoch(random_hex(8))),
            mailbox: mailbox.clone(),
            environment,
            harness,
            remote: remote.clone(),
            allow_all,
            opencode: None,
            opencode_commands: Vec::new(),
            checking_opencode: false,
            cli_models: Vec::new(),
            resolved: Default::default(),
            terminals: Terminals::new(Arc::new(terminal_output)),
        };
        restore(&mut app)?;
        // Not waited for: it starts `opencode`, which takes a few seconds.
        app.check_opencode();
        write_address(&address_path, addr)?;
        // Not waited for either: the serve handler is put back if it is gone.
        let resumed = remote.clone();
        tokio::spawn(async move { resumed.resume().await });

        Ok(Self {
            addr,
            token_path,
            address_path,
            remote,
            lock,
            server: tokio::spawn(server::accept(
                listener,
                site,
                mailbox.clone(),
                terminal_changed,
            )),
            app: tokio::spawn(app.run(inbox)),
            mailbox,
        })
    }

    pub fn token_path(&self) -> &Path {
        &self.token_path
    }

    /// Stop accepting, take the serve handler down, kill the harness and
    /// terminal processes and drop every client.
    pub async fn shutdown(self) {
        // Already gone is as good as removed.
        let _ = fs::remove_file(&self.address_path);
        self.server.abort();
        // Beside the rest: `tailscale` may be slow, and the processes must go
        // whether or not it answers.
        let retired = tokio::time::timeout(RETIRE_WAIT, self.remote.retire());
        let stopped = async {
            let (done, finished) = oneshot::channel();
            if self.mailbox.send(Msg::Shutdown(done)).is_ok() {
                let _ = finished.await;
            }
            let _ = self.app.await;
        };
        let (retired, ()) = tokio::join!(retired, stopped);
        if retired.is_err() {
            log(format_args!("the serve handler stays until the next start"));
        }
        // Explicit: a child being spawned right now holds a copy of the file
        // for an instant, which would keep the lock past closing it.
        if let Err(error) = self.lock.unlock() {
            log(format_args!("could not unlock the data dir: {error}"));
        }
    }
}

/// Load sessions and close whatever was still open when the daemon stopped.
fn restore(app: &mut App) -> rusqlite::Result<()> {
    for row in app.store.sessions()? {
        let mut state = SessionState::new(row);
        let session = state.id();
        let busy = state.row.summary.status != SessionStatus::Idle;
        let items = app.store.items(&session)?;
        let mut ended = false;
        for mut item in items {
            let stale = match &mut item.body {
                ItemBody::UserMessage { queued: true, .. } => {
                    state.queue.push_back(item);
                    continue;
                }
                ItemBody::AssistantText { streaming, .. } => std::mem::take(streaming),
                ItemBody::ToolCall { status, .. }
                    if busy
                        && matches!(
                            status,
                            ToolStatus::Running | ToolStatus::AwaitingApproval { .. }
                        ) =>
                {
                    *status = ToolStatus::Cancelled;
                    true
                }
                ItemBody::Question { answers, .. } if answers.is_none() => {
                    *answers = Some(Vec::new());
                    true
                }
                ItemBody::TurnEnded { .. } => {
                    ended |= item.turn == Some(state.row.turn);
                    false
                }
                _ => false,
            };
            if stale {
                app.store.save_item(&session, &item)?;
            }
        }
        if busy && !ended {
            let outcome = TurnOutcome::Interrupted;
            let item = new_item(Some(state.row.turn), None, ItemBody::TurnEnded { outcome });
            app.store.save_item(&session, &item)?;
        }
        state.held = !state.queue.is_empty();
        app.sessions.push(state);
        let i = app.sessions.len() - 1;
        // Nothing has been delivered by this process yet.
        if busy {
            app.changed(i);
        } else {
            app.refresh_badge(i);
        }
    }
    Ok(())
}
