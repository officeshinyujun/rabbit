//! Find the local rabbitd, or start it (rabbitd crate docs, "Connecting").
//!
//! 1. Data dir: `$RABBIT_DATA_DIR`, else `~/Library/Application Support/rabbit`.
//! 2. `<data>/address` (`127.0.0.1:<port>`) + `<data>/token` → endpoint.
//! 3. No address, or the port refuses → start `rabbitd` (no arguments) in
//!    its own process group, output to `<data>/rabbitd.log`, with a login
//!    shell's `PATH` (the agent's commands inherit it), then retry.
//!
//! Lifetime: the daemon is meant to outlive the app (sessions keep running
//! when the window closes, PRD §5) and is always findable through the
//! address file and its data-dir lock, so the next launch re-attaches to it.
//! A daemon *this app started* is stopped when the app exits, unless a
//! session is still running or waiting for the owner ([`LocalDaemon::on_exit`]).

use std::ffi::OsString;
use std::fs::{self, File};
use std::io::Read;
use std::net::{SocketAddr, TcpStream};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use super::client::{Endpoint, EndpointSource};

const RESPAWN_EVERY: Duration = Duration::from_secs(5);
const STOP_WAIT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone)]
pub struct DaemonConfig {
    pub data_dir: PathBuf,
    /// The `rabbitd` binary; `None` = never start one (attach only).
    pub program: Option<PathBuf>,
    /// Extra environment for a started daemon (e.g. `RABBIT_PORT=0` in tests).
    pub env: Vec<(OsString, OsString)>,
}

impl DaemonConfig {
    /// From the environment: `RABBIT_DATA_DIR`; the binary from `RABBITD`,
    /// else next to this executable, else `rabbitd` on the login `PATH`.
    pub fn from_env() -> Self {
        let var = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty());
        let home = var("HOME").map(PathBuf::from).unwrap_or_default();
        let sibling = std::env::current_exe()
            .ok()
            .and_then(|exe| Some(exe.parent()?.join("rabbitd")))
            .filter(|path| path.is_file());
        Self {
            data_dir: var("RABBIT_DATA_DIR").map_or_else(
                || home.join("Library/Application Support/rabbit"),
                PathBuf::from,
            ),
            program: Some(
                var("RABBITD")
                    .map(PathBuf::from)
                    .or(sibling)
                    .unwrap_or_else(|| "rabbitd".into()),
            ),
            env: Vec::new(),
        }
    }
}

struct Inner {
    config: DaemonConfig,
    /// The daemon this app started, if any.
    child: Option<Child>,
    spawned_at: Option<Instant>,
}

/// Shared handle: one clone goes into the [`super::Client`] as its endpoint
/// source, the app keeps another for [`LocalDaemon::on_exit`].
#[derive(Clone)]
pub struct LocalDaemon(Arc<Mutex<Inner>>);

impl LocalDaemon {
    pub fn new(config: DaemonConfig) -> Self {
        Self(Arc::new(Mutex::new(Inner {
            config,
            child: None,
            spawned_at: None,
        })))
    }

    fn inner(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Process id of the daemon this app started and that is still running.
    pub fn started_pid(&self) -> Option<u32> {
        let mut inner = self.inner();
        let child = inner.child.as_mut()?;
        matches!(child.try_wait(), Ok(None)).then(|| child.id())
    }

    /// App is closing. Stops the daemon this app started unless `busy` (a
    /// session is running or waiting for the owner): then it keeps working
    /// and the next launch re-attaches. Never touches a daemon it did not start.
    pub fn on_exit(&self, busy: bool) {
        let mut inner = self.inner();
        let Some(mut child) = inner.child.take() else {
            return;
        };
        if busy || !matches!(child.try_wait(), Ok(None)) {
            return;
        }
        // SIGTERM: rabbitd stops its harness processes and exits cleanly.
        let _ = Command::new("kill")
            .args(["-TERM", &child.id().to_string()])
            .status();
        let deadline = Instant::now() + STOP_WAIT;
        while Instant::now() < deadline {
            if !matches!(child.try_wait(), Ok(None)) {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let _ = child.kill();
        let _ = child.wait();
    }
}

impl EndpointSource for LocalDaemon {
    fn resolve(&mut self) -> Result<Endpoint, String> {
        let mut inner = self.inner();
        match endpoint(&inner.config.data_dir) {
            Ok(endpoint) => Ok(endpoint),
            Err(why) => {
                inner.start_if_needed()?;
                Err(format!("rabbitd를 시작하는 중이에요 ({why})"))
            }
        }
    }
}

impl Inner {
    fn start_if_needed(&mut self) -> Result<(), String> {
        let Some(program) = self.config.program.clone() else {
            return Err("rabbitd가 실행 중이 아니에요".into());
        };
        if let Some(child) = &mut self.child
            && matches!(child.try_wait(), Ok(None))
        {
            return Ok(());
        }
        if self
            .spawned_at
            .is_some_and(|at| at.elapsed() < RESPAWN_EVERY)
        {
            return Ok(());
        }
        self.spawned_at = Some(Instant::now());
        fs::create_dir_all(&self.config.data_dir).map_err(|e| e.to_string())?;
        let log = File::options()
            .create(true)
            .append(true)
            .open(self.config.data_dir.join("rabbitd.log"))
            .map_err(|e| format!("rabbitd.log: {e}"))?;
        let err = log.try_clone().map_err(|e| e.to_string())?;
        let mut command = Command::new(&program);
        command
            .env("RABBIT_DATA_DIR", &self.config.data_dir)
            .envs(self.config.env.iter().map(|(k, v)| (k, v)))
            .stdin(Stdio::null())
            .stdout(log)
            .stderr(err)
            // Own group: Ctrl-C in the app's terminal does not reach it.
            .process_group(0);
        if let Some(path) = login_path() {
            command.env("PATH", path);
        }
        let child = command
            .spawn()
            .map_err(|e| format!("{} 실행 실패: {e}", program.display()))?;
        self.child = Some(child);
        Ok(())
    }
}

/// Endpoint of a daemon that is up and accepting connections.
pub fn endpoint(data_dir: &Path) -> Result<Endpoint, String> {
    let address = fs::read_to_string(data_dir.join("address")).map_err(|_| "주소 파일 없음")?;
    let addr: SocketAddr = address.trim().parse().map_err(|_| "주소 파일이 이상함")?;
    TcpStream::connect_timeout(&addr, Duration::from_millis(300)).map_err(|_| "연결 거부")?;
    let token = fs::read_to_string(data_dir.join("token")).map_err(|_| "토큰 파일 없음")?;
    Ok(Endpoint {
        url: format!("ws://{addr}/"),
        token: Some(token.trim().to_owned()),
    })
}

/// `PATH` of the user's login shell (apps started from Finder get a minimal one).
fn login_path() -> Option<OsString> {
    let shell = std::env::var_os("SHELL").unwrap_or_else(|| "/bin/zsh".into());
    let mut child = Command::new(shell)
        .args(["-l", "-c", "printf %s \"$PATH\""])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => break,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
    let mut path = String::new();
    child.stdout.take()?.read_to_string(&mut path).ok()?;
    let path = path.trim();
    (!path.is_empty()).then(|| path.into())
}
