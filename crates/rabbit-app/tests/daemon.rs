//! The client against a real rabbitd on a temporary data dir: handshake,
//! snapshot into the store, a request with its event, daemon restart and
//! reconnect; and starting / stopping the `rabbitd` binary.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use rabbit_app::net::daemon::{DaemonConfig, LocalDaemon};
use rabbit_app::net::{Client, Outcome};
use rabbit_app::state::{Connection, Store};
use rabbit_protocol::{Reply, Request};
use rabbitd::{Config, Daemon};

const WAIT: Duration = Duration::from_secs(20);

fn daemon_config(root: &Path, port: u16) -> Config {
    Config {
        data_dir: root.join("data"),
        home: root.join("home"),
        claude: root.join("bin/claude-missing"),
        shell: "/bin/sh".into(),
        claude_args: Vec::new(),
        opencode: root.join("bin/opencode-missing"),
        gate_program: None,
        // Tests never run the real one.
        tailscale: root.join("bin/tailscale-missing"),
        web_dir: root.join("web"),
        port,
        name: "test".into(),
    }
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

/// Poll until `done` holds; returns every outcome seen.
async fn until(
    client: &mut Client,
    store: &mut Store,
    mut done: impl FnMut(&Store, &[Outcome]) -> bool,
) -> Vec<Outcome> {
    let deadline = Instant::now() + WAIT;
    let mut seen = Vec::new();
    loop {
        seen.extend(client.poll(store));
        if done(store, &seen) {
            return seen;
        }
        assert!(
            Instant::now() < deadline,
            "timed out; connection {:?}, outcomes {seen:?}",
            store.connection
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn client_follows_a_real_daemon() {
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(root.path().join("project")).unwrap();
    // The daemon stores canonical paths (/var → /private/var on macOS).
    let project = root.path().join("project").canonicalize().unwrap();
    let port = free_port();
    let daemon = Daemon::start(daemon_config(root.path(), port))
        .await
        .unwrap();

    // Attach only: this app did not start the daemon and must never stop it.
    let local = LocalDaemon::new(DaemonConfig {
        data_dir: root.path().join("data"),
        program: None,
        env: Vec::new(),
    });
    let mut client = Client::new(local.clone(), || {});
    let mut store = Store::default();
    let seen = until(&mut client, &mut store, |s, _| {
        s.connection == Connection::Connected
    })
    .await;
    assert!(seen.contains(&Outcome::Welcome { snapshot: true }));
    assert_eq!(store.environment.as_ref().unwrap().name, "test");
    assert!(!store.harnesses.is_empty(), "snapshot carries harnesses");
    let first_epoch = store.epoch.clone().unwrap();

    let path = project.display().to_string();
    client.request(Request::AddProject {
        path: path.clone(),
        trusted: true,
    });
    let seen = until(&mut client, &mut store, |_, seen| {
        seen.iter().any(|o| {
            matches!(
                o,
                Outcome::Replied {
                    reply: Reply::ProjectAdded { .. },
                    ..
                }
            )
        })
    })
    .await;
    let Some(Outcome::Replied {
        reply: Reply::ProjectAdded { project_id },
        ..
    }) = seen.last()
    else {
        panic!("{seen:?}");
    };
    // Replies come after the events they caused.
    assert_eq!(store.project(project_id).unwrap().path, path);

    // Restart: the client notices, retries, and rebuilds from a new snapshot.
    daemon.shutdown().await;
    until(&mut client, &mut store, |s, _| {
        matches!(s.connection, Connection::Reconnecting { .. })
    })
    .await;
    let daemon = Daemon::start(daemon_config(root.path(), port))
        .await
        .unwrap();
    let seen = until(&mut client, &mut store, |s, _| {
        s.connection == Connection::Connected
    })
    .await;
    assert!(
        seen.contains(&Outcome::Welcome { snapshot: true }),
        "new epoch → snapshot"
    );
    assert_ne!(store.epoch.as_ref(), Some(&first_epoch));
    assert!(
        store.projects.iter().any(|p| p.path == path),
        "project survives the restart"
    );

    local.on_exit(false);
    assert!(
        client.is_live(),
        "on_exit never stops a daemon it did not start"
    );
    daemon.shutdown().await;
}

/// `$CARGO_TARGET_DIR/rabbitd-for-app-tests/debug/rabbitd`, built on demand
/// (a separate target dir: the running `cargo test` holds the main one).
fn rabbitd_binary() -> PathBuf {
    if let Some(path) = std::env::var_os("RABBITD").filter(|v| !v.is_empty()) {
        return path.into();
    }
    let target = std::env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target"))
        .join("rabbitd-for-app-tests");
    let status = Command::new(env!("CARGO"))
        .args([
            "build",
            "--quiet",
            "-p",
            "rabbitd",
            "--bin",
            "rabbitd",
            "--target-dir",
        ])
        .arg(&target)
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .status()
        .expect("cargo");
    assert!(status.success(), "building rabbitd failed");
    target.join("debug/rabbitd")
}

/// Running and not a zombie (an unreaped child of this test counts as gone).
fn alive(pid: u32) -> bool {
    let out = Command::new("ps")
        .args(["-o", "stat=", "-p", &pid.to_string()])
        .output()
        .expect("ps");
    let stat = String::from_utf8_lossy(&out.stdout);
    let stat = stat.trim();
    !stat.is_empty() && !stat.starts_with('Z')
}

#[tokio::test(flavor = "multi_thread")]
async fn starts_rabbitd_and_stops_only_its_own() {
    let program = rabbitd_binary();
    let root = tempfile::tempdir().unwrap();
    let config = DaemonConfig {
        data_dir: root.path().join("data"),
        program: Some(program),
        env: vec![
            ("RABBIT_PORT".into(), "0".into()),
            (
                "RABBIT_CLAUDE".into(),
                root.path().join("claude-missing").into(),
            ),
            (
                "RABBIT_OPENCODE".into(),
                root.path().join("opencode-missing").into(),
            ),
        ],
    };

    // Idle at exit: the daemon this app started is stopped.
    let local = LocalDaemon::new(config.clone());
    let mut client = Client::new(local.clone(), || {});
    let mut store = Store::default();
    until(&mut client, &mut store, |s, _| {
        s.connection == Connection::Connected
    })
    .await;
    let pid = local.started_pid().expect("this app started rabbitd");
    assert!(alive(pid));
    local.on_exit(false);
    assert!(!alive(pid), "stopped on exit");
    drop(client);

    // Busy at exit: it keeps running for the sessions, and the next launch
    // re-attaches to it through the address file instead of starting another.
    let local = LocalDaemon::new(config.clone());
    let mut client = Client::new(local.clone(), || {});
    let mut store = Store::default();
    until(&mut client, &mut store, |s, _| {
        s.connection == Connection::Connected
    })
    .await;
    let pid = local.started_pid().unwrap();
    local.on_exit(true);
    assert!(alive(pid), "kept while sessions run");
    drop(client);

    let again = LocalDaemon::new(config);
    let mut client = Client::new(again.clone(), || {});
    let mut store = Store::default();
    until(&mut client, &mut store, |s, _| {
        s.connection == Connection::Connected
    })
    .await;
    assert_eq!(again.started_pid(), None, "attached, not started");
    drop(client);

    let _ = Command::new("kill")
        .args(["-TERM", &pid.to_string()])
        .status();
    let deadline = Instant::now() + WAIT;
    while alive(pid) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(!alive(pid));
}
