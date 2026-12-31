use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;

use rabbitd::{Config, DEFAULT_PORT, Daemon};
use tokio::signal::unix::{SignalKind, signal};

/// The program from `PATH`, else where its installers put it: an app started
/// from Finder has a minimal `PATH`.
fn find(name: &str, installs: &[PathBuf]) -> PathBuf {
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path)
        .chain(installs.iter().cloned())
        .chain(["/opt/homebrew/bin".into(), "/usr/local/bin".into()])
        .map(|dir| dir.join(name))
        .find(|program| program.is_file())
        .unwrap_or_else(|| name.into())
}

/// Settings come from the environment so launchd can set them.
fn config() -> Result<Config, String> {
    let var = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty());
    let home: PathBuf = var("HOME").ok_or("HOME is not set")?.into();
    let port = match var("RABBIT_PORT") {
        Some(port) => port
            .to_str()
            .and_then(|p| p.parse().ok())
            .ok_or("RABBIT_PORT is not a port number")?,
        None => DEFAULT_PORT,
    };
    Ok(Config {
        data_dir: var("RABBIT_DATA_DIR").map_or_else(
            || home.join("Library/Application Support/rabbit"),
            PathBuf::from,
        ),
        claude: var("RABBIT_CLAUDE").map_or_else(
            || {
                let installs = [home.join(".local/bin"), home.join(".claude/local")];
                find("claude", &installs)
            },
            PathBuf::from,
        ),
        opencode: var("RABBIT_OPENCODE").map_or_else(
            || {
                let installs = [".opencode/bin", ".local/bin", ".bun/bin"].map(|d| home.join(d));
                find("opencode", &installs)
            },
            PathBuf::from,
        ),
        tailscale: var("RABBIT_TAILSCALE").map_or_else(
            || {
                // Where the Mac app keeps it when no command was installed.
                find(
                    "tailscale",
                    &["/Applications/Tailscale.app/Contents/MacOS".into()],
                )
            },
            PathBuf::from,
        ),
        web_dir: var("RABBIT_WEB_DIR").map_or_else(
            || {
                let beside = std::env::current_exe().ok();
                let beside = beside.as_deref().and_then(std::path::Path::parent);
                beside.map_or_else(|| "web".into(), |dir| dir.join("web"))
            },
            PathBuf::from,
        ),
        shell: var("SHELL").map_or_else(|| "/bin/zsh".into(), PathBuf::from),
        claude_args: Vec::new(),
        gate_program: std::env::current_exe().ok(),
        home,
        port,
        name: "this Mac".into(),
    })
}

async fn serve() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let mut terminate = signal(SignalKind::terminate())?;
    let daemon = Daemon::start(config()?).await?;
    // Not `println!`: whoever started us may have closed the pipe.
    let _ = writeln!(
        std::io::stdout(),
        "rabbitd listening on ws://{} (token file: {})",
        daemon.addr,
        daemon.token_path().display()
    );
    tokio::select! {
        result = tokio::signal::ctrl_c() => result?,
        _ = terminate.recv() => {}
    }
    daemon.shutdown().await;
    Ok(())
}

#[tokio::main]
async fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    match args.next().as_deref() {
        None => {}
        // The MCP server `claude` starts for one session.
        Some("design-gate") => {
            let dir = args.next().unwrap_or_default();
            rabbitd::gate_server::serve(dir.as_ref(), std::io::stdin().lock(), std::io::stdout());
            return ExitCode::SUCCESS;
        }
        Some(other) => {
            let _ = writeln!(std::io::stderr(), "rabbitd: takes no argument `{other}`");
            return ExitCode::FAILURE;
        }
    }
    match serve().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            let _ = writeln!(std::io::stderr(), "rabbitd: {error}");
            ExitCode::FAILURE
        }
    }
}
