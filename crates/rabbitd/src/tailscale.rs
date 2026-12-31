//! The `tailscale` command, as far as remote access needs it: read the state,
//! and add or remove one `serve` handler. Nothing here runs `funnel` or changes
//! any other setting. No argument carries a secret.

use std::collections::BTreeMap;
use std::io;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use serde::Deserialize;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;
use tokio::time::timeout;

const READ_TIMEOUT: Duration = Duration::from_secs(5);
/// `serve` asks the control server, and waits for a browser when the tailnet
/// has the feature off.
const WRITE_TIMEOUT: Duration = Duration::from_secs(20);
const MAX_OUTPUT: u64 = 1024 * 1024;
const CONSENT_URL: &str = "https://login.tailscale.com/";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    NotInstalled,
    NotConnected,
    HttpsDisabled,
    /// This machine's MagicDNS name, without the trailing dot.
    Connected {
        name: String,
    },
}

/// Why a command did not do what was asked, for the owner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    pub message: String,
    /// A Tailscale page that fixes it.
    pub help_url: Option<String>,
}

impl Failure {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            help_url: None,
        }
    }
}

/// `tailscale serve status --json`.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct ServeConfig {
    #[serde(rename = "TCP")]
    tcp: BTreeMap<String, serde_json::Value>,
    #[serde(rename = "Web")]
    web: BTreeMap<String, WebServer>,
    #[serde(rename = "AllowFunnel")]
    funnel: BTreeMap<String, bool>,
    /// Configs of `serve` processes running in a terminal.
    #[serde(rename = "Foreground")]
    foreground: BTreeMap<String, ServeConfig>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct WebServer {
    #[serde(rename = "Handlers")]
    handlers: BTreeMap<String, Handler>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Handler {
    #[serde(rename = "Proxy")]
    proxy: Option<String>,
}

fn on_port(key: &str, port: u16) -> bool {
    key.rsplit_once(':')
        .is_some_and(|(_, p)| p.parse() == Ok(port))
}

impl ServeConfig {
    /// Open to the whole internet.
    pub fn funneled(&self, port: u16) -> bool {
        self.funnel
            .iter()
            .any(|(key, on)| *on && on_port(key, port))
            || self.foreground.values().any(|c| c.funneled(port))
    }

    /// `/` on `name:port` goes to `target`.
    pub fn proxies(&self, name: &str, port: u16, target: &str) -> bool {
        self.web
            .get(&format!("{name}:{port}"))
            .and_then(|server| server.handlers.get("/"))
            .is_some_and(|handler| handler.proxy.as_deref() == Some(target))
    }

    /// Nothing at all is served on the port.
    pub fn free(&self, port: u16) -> bool {
        !self.tcp.contains_key(&port.to_string())
            && !self.web.keys().any(|key| on_port(key, port))
            && !self.funneled(port)
            && self.foreground.values().all(|c| c.free(port))
    }
}

pub struct Cli {
    program: PathBuf,
}

struct Ran {
    ok: bool,
    timed_out: bool,
    stdout: String,
    stderr: String,
}

async fn drain(pipe: Option<impl AsyncRead + Unpin>) -> String {
    let mut bytes = Vec::new();
    if let Some(pipe) = pipe {
        // What arrived before an error is still worth reading.
        let _ = pipe.take(MAX_OUTPUT).read_to_end(&mut bytes).await;
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

impl Cli {
    pub fn new(program: PathBuf) -> Self {
        Self { program }
    }

    async fn run(&self, args: &[&str], limit: Duration) -> io::Result<Ran> {
        let mut child = Command::new(&self.program)
            .args(args)
            // The binary inside Tailscale.app is the app unless told otherwise.
            .env("TAILSCALE_BE_CLI", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            // The installed command can be a shell script around the real
            // one: both have to stop on a timeout.
            .process_group(0)
            .spawn()?;
        let group = child.id().and_then(|id| i32::try_from(id).ok());
        let stdout = tokio::spawn(drain(child.stdout.take()));
        let stderr = tokio::spawn(drain(child.stderr.take()));
        let status = timeout(limit, child.wait()).await;
        let timed_out = status.is_err();
        if timed_out {
            if let Some(group) = group {
                // SAFETY: a signal to the group made above; no memory involved.
                unsafe { libc::kill(-group, libc::SIGKILL) };
            }
            child.kill().await?;
        }
        let collect = |task| async {
            match timeout(Duration::from_secs(1), task).await {
                Ok(Ok(text)) => text,
                _ => String::new(),
            }
        };
        Ok(Ran {
            ok: matches!(status, Ok(Ok(status)) if status.success()),
            timed_out,
            stdout: collect(stdout).await,
            stderr: collect(stderr).await,
        })
    }

    pub async fn state(&self) -> State {
        #[derive(Deserialize)]
        #[serde(rename_all = "PascalCase")]
        struct Status {
            backend_state: String,
            #[serde(rename = "Self")]
            this: Option<Node>,
            cert_domains: Option<Vec<String>>,
        }
        #[derive(Deserialize)]
        struct Node {
            #[serde(rename = "DNSName", default)]
            dns_name: String,
        }
        let ran = match self.run(&["status", "--json"], READ_TIMEOUT).await {
            Ok(ran) => ran,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return State::NotInstalled,
            Err(_) => return State::NotConnected,
        };
        let Ok(status) = serde_json::from_str::<Status>(&ran.stdout) else {
            return State::NotConnected;
        };
        let name = status.this.map(|node| node.dns_name).unwrap_or_default();
        let name = name.trim_end_matches('.').to_ascii_lowercase();
        // It becomes part of a link and of the origin that is let in.
        let plain = |b: u8| b.is_ascii_alphanumeric() || b == b'-' || b == b'.';
        if status.backend_state != "Running" || name.is_empty() || !name.bytes().all(plain) {
            State::NotConnected
        } else if status.cert_domains.unwrap_or_default().is_empty() {
            State::HttpsDisabled
        } else {
            State::Connected { name }
        }
    }

    pub async fn serve_config(&self) -> Result<ServeConfig, Failure> {
        let failed = || Failure::new("Tailscale의 serve 설정을 읽지 못했어요");
        let args = ["serve", "status", "--json"];
        let ran = self.run(&args, READ_TIMEOUT).await.map_err(|_| failed())?;
        if !ran.ok {
            return Err(failed());
        }
        serde_json::from_str(&ran.stdout).map_err(|_| failed())
    }

    /// HTTPS on the tailnet at `port`, proxied to `target` on this machine.
    pub async fn add(&self, port: u16, target: &str) -> Result<(), Failure> {
        let https = format!("--https={port}");
        self.change(&["serve", "--bg", &https, target]).await
    }

    /// Only the `/` handler of `port`: others on it are not ours.
    pub async fn remove(&self, port: u16) -> Result<(), Failure> {
        let https = format!("--https={port}");
        self.change(&["serve", &https, "--set-path=/", "off"]).await
    }

    async fn change(&self, args: &[&str]) -> Result<(), Failure> {
        let ran = self
            .run(args, WRITE_TIMEOUT)
            .await
            .map_err(|_| Failure::new("tailscale 명령을 실행하지 못했어요"))?;
        if ran.ok {
            return Ok(());
        }
        let output = format!("{}\n{}", ran.stdout, ran.stderr);
        let help_url = output
            .split_whitespace()
            .find(|word| word.starts_with(CONSENT_URL))
            .map(str::to_owned);
        let message = if help_url.is_some() {
            "이 tailnet에서 Tailscale Serve가 꺼져 있어요. 관리 페이지에서 켠 뒤 다시 시도하세요"
                .into()
        } else if ran.timed_out {
            "tailscale serve가 응답하지 않아요".into()
        } else {
            let why = ran
                .stderr
                .lines()
                .map(str::trim)
                .find(|line| !line.is_empty());
            let why: String = why.unwrap_or("이유 없음").chars().take(200).collect();
            format!("tailscale serve가 실패했어요: {why}")
        };
        Err(Failure { message, help_url })
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    fn config(json: &str) -> ServeConfig {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn reads_what_is_served() {
        let other = config(
            r#"{"TCP":{"443":{"HTTPS":true}},
                "Web":{"mac.ts.net:443":{"Handlers":{"/":{"Proxy":"http://127.0.0.1:3000"}}}}}"#,
        );
        assert!(!other.free(443) && other.free(8443));
        assert!(!other.proxies("mac.ts.net", 443, "http://127.0.0.1:47821"));
        assert!(other.proxies("mac.ts.net", 443, "http://127.0.0.1:3000"));
        assert!(!other.funneled(443));

        let public = config(r#"{"AllowFunnel":{"mac.ts.net:8443":true}}"#);
        assert!(public.funneled(8443) && !public.free(8443) && public.free(443));

        let foreground = config(
            r#"{"Foreground":{"abc":{"TCP":{"10000":{"HTTPS":true}},"AllowFunnel":{"m:10000":true}}}}"#,
        );
        assert!(!foreground.free(10000) && foreground.funneled(10000));
        assert!(config("{}").free(443));
    }

    #[tokio::test]
    async fn a_hung_command_behind_a_script_is_stopped_and_its_output_kept() {
        let dir = tempfile::tempdir().unwrap();
        let program = dir.path().join("tailscale");
        // Like the Mac app's wrapper: the real program is a child of the shell.
        let script = "#!/bin/sh\necho 'visit https://login.tailscale.com/f/serve?node=x'\n\
                      sleep 30\necho late\n";
        std::fs::write(&program, script).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        let started = std::time::Instant::now();
        let ran = Cli::new(program)
            .run(&[], Duration::from_secs(2))
            .await
            .unwrap();
        assert!(ran.timed_out && !ran.ok);
        assert!(ran.stdout.contains("https://login.tailscale.com/f/serve"));
        // Not the second it takes to give up on a pipe someone still holds.
        assert!(started.elapsed() < Duration::from_millis(2800));
    }
}
