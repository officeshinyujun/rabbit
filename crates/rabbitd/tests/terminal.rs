//! Project terminals through a real WebSocket, with `/bin/sh` as the shell.

mod common;

use std::path::Path;
use std::time::{Duration, Instant};

use common::{Client, World};
use rabbit_protocol::*;
use rabbitd::Daemon;
use tokio::time::{sleep, timeout};

const SCROLLBACK: usize = 256 * 1024;
const PROMPTLY: Duration = Duration::from_secs(10);

async fn start() -> (World, Daemon, Client) {
    let world = World::new();
    let config = world.config(Path::new("/no/claude"), &[]);
    let daemon = Daemon::start(config).await.unwrap();
    let client = Client::open(&daemon, None).await;
    (world, daemon, client)
}

async fn add_project(client: &mut Client, world: &World, trusted: bool) -> ProjectId {
    let path = world.path("project").display().to_string();
    let request = Request::AddProject { path, trusted };
    match client.request(request).await.unwrap() {
        Reply::ProjectAdded { project_id } => project_id,
        other => panic!("{other:?}"),
    }
}

fn open_request(project_id: &ProjectId) -> Request {
    Request::TerminalOpen {
        project_id: project_id.clone(),
        cols: 80,
        rows: 24,
    }
}

async fn open(client: &mut Client, project: &ProjectId) -> TerminalId {
    match client.request(open_request(project)).await.unwrap() {
        Reply::TerminalOpened { terminal_id } => terminal_id,
        other => panic!("{other:?}"),
    }
}

async fn input(client: &mut Client, id: &TerminalId, text: &str) -> Result<Reply, ProtocolError> {
    let terminal_id = id.clone();
    let data = TerminalBytes(text.as_bytes().to_vec());
    client
        .request(Request::TerminalInput { terminal_id, data })
        .await
}

fn contains(haystack: &[u8], needle: &str) -> bool {
    haystack
        .windows(needle.len())
        .any(|w| w == needle.as_bytes())
}

/// Output of `id` until `needle` has been printed.
async fn read_until(client: &mut Client, id: &TerminalId, needle: &str) -> Vec<u8> {
    let mut seen = Vec::new();
    while !contains(&seen, needle) {
        match client.terminal_frame().await {
            ServerMessage::TerminalOutput {
                terminal_id, data, ..
            } if terminal_id == *id => seen.extend(data.0),
            ServerMessage::TerminalOutput { .. } => {}
            ServerMessage::TerminalExited { terminal_id, .. } if terminal_id != *id => {}
            other => panic!("{other:?} before {needle:?}"),
        }
    }
    seen
}

async fn exit_of(client: &mut Client, id: &TerminalId) -> TerminalExit {
    loop {
        match client.terminal_frame().await {
            ServerMessage::TerminalExited { terminal_id, exit } if terminal_id == *id => {
                return exit;
            }
            _ => {}
        }
    }
}

async fn list(client: &mut Client) -> Vec<TerminalInfo> {
    let request = Request::ListTerminals { project_id: None };
    match client.request(request).await.unwrap() {
        Reply::Terminals { terminals } => terminals,
        other => panic!("{other:?}"),
    }
}

async fn attach(client: &mut Client, id: &TerminalId) -> (TerminalInfo, Vec<u8>, bool) {
    let terminal_id = id.clone();
    let request = Request::TerminalAttach { terminal_id };
    match client.request(request).await.unwrap() {
        Reply::TerminalAttached {
            terminal,
            scrollback,
            truncated,
        } => (terminal, scrollback.0, truncated),
        other => panic!("{other:?}"),
    }
}

/// Background jobs that would outlive a shell that only hung up on them: one
/// ordinary, one ignoring the hangup. Returns their pids and the shell's.
async fn leave_jobs(client: &mut Client, id: &TerminalId) -> Vec<i32> {
    let script = "sleep 600 & echo a=$!=\n\
                  (trap '' HUP; exec sleep 600) & echo b=$!=\n\
                  echo c=$$=; echo do''ne\n";
    input(client, id, script).await.unwrap();
    let output = String::from_utf8_lossy(&read_until(client, id, "done").await).into_owned();
    ["a=", "b=", "c="]
        .iter()
        .map(|key| {
            output
                .split(key)
                .skip(1)
                .find_map(|rest| rest.split_once('=')?.0.parse().ok())
                .unwrap_or_else(|| panic!("no {key} in {output:?}"))
        })
        .collect()
}

fn alive(pid: i32) -> bool {
    // SAFETY: signal 0 only asks whether the process exists.
    unsafe { libc::kill(pid, 0) == 0 }
}

async fn assert_gone(pids: &[i32]) {
    let deadline = Instant::now() + PROMPTLY;
    while pids.iter().any(|&pid| alive(pid)) {
        assert!(Instant::now() < deadline, "still running: {pids:?}");
        sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn echo_resize_and_exit() {
    let (world, daemon, mut client) = start().await;
    let project = add_project(&mut client, &world, true).await;
    let id = open(&mut client, &project).await;

    // Quotes keep the typed line from matching what it prints.
    let line = "echo \"<$TERM|$(pwd -P)|\"한''글\"|$LC_ALL$LC_CTYPE$LANG>\"; echo en''d\n";
    input(&mut client, &id, line).await.unwrap();
    let output = read_until(&mut client, &id, "end\r\n").await;
    let output = String::from_utf8_lossy(&output);
    let folder = world.path("project").canonicalize().unwrap();
    let want = format!("<xterm-256color|{}|한글|", folder.display());
    assert!(output.contains(&want), "{output}");
    assert!(output.to_lowercase().contains("utf-8"), "{output}");

    let resize = |cols, rows| Request::TerminalResize {
        terminal_id: id.clone(),
        cols,
        rows,
    };
    let error = client.request(resize(0, 30)).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::BadRequest);
    client.request(resize(100, 30)).await.unwrap();
    input(&mut client, &id, "stty size\n").await.unwrap();
    read_until(&mut client, &id, "30 100").await;
    let info = list(&mut client).await.remove(0);
    assert_eq!((info.cols, info.rows, info.exited), (100, 30, None));

    input(&mut client, &id, "echo la''st; exit 3\n")
        .await
        .unwrap();
    read_until(&mut client, &id, "last").await;
    let exit = exit_of(&mut client, &id).await;
    assert_eq!((exit.code, exit.signal), (Some(3), None));
    let error = input(&mut client, &id, "x").await.unwrap_err();
    assert_eq!(error.code, ErrorCode::NotRunning);

    // It stays readable until closed.
    let (info, scrollback, truncated) = attach(&mut client, &id).await;
    assert_eq!(info.exited.unwrap().code, Some(3));
    assert!(contains(&scrollback, "last") && !truncated);
    assert_eq!(exit_of(&mut client, &id).await.code, Some(3));
    let terminal_id = id.clone();
    client
        .request(Request::TerminalClose { terminal_id })
        .await
        .unwrap();
    assert!(list(&mut client).await.is_empty());
    let error = input(&mut client, &id, "x").await.unwrap_err();
    assert_eq!(error.code, ErrorCode::NotFound);
    daemon.shutdown().await;
}

#[tokio::test]
async fn survives_a_disconnect_and_replays() {
    let (world, daemon, mut first) = start().await;
    let project = add_project(&mut first, &world, true).await;
    let id = open(&mut first, &project).await;
    input(&mut first, &id, "echo be''fore; X=kept\n")
        .await
        .unwrap();
    read_until(&mut first, &id, "before").await;
    let resume = ResumeFrom {
        epoch: first.welcome.epoch.clone(),
        seq: first.seq,
    };
    drop(first);

    // Terminal output is not part of the resumed event stream: the helpers
    // would panic on an unexpected frame, and a new connection gets none.
    let mut second = Client::open(&daemon, Some(resume)).await;
    assert!(matches!(second.welcome.start, Start::Replay));
    let terminals = list(&mut second).await;
    assert_eq!(terminals.len(), 1);
    assert_eq!(
        (&terminals[0].id, &terminals[0].project_id),
        (&id, &project)
    );
    assert!(second.terminal.is_empty());
    let (_, scrollback, truncated) = attach(&mut second, &id).await;
    assert!(contains(&scrollback, "before") && !truncated);

    // Attaching twice does not double the output.
    attach(&mut second, &id).await;
    let mut third = Client::open(&daemon, None).await;
    attach(&mut third, &id).await;
    input(&mut second, &id, "echo af''ter-$X; echo en''d\n")
        .await
        .unwrap();
    for client in [&mut second, &mut third] {
        let output = read_until(client, &id, "end\r\n").await;
        let output = String::from_utf8_lossy(&output);
        assert_eq!(output.matches("after-kept").count(), 1, "{output}");
    }
    daemon.shutdown().await;
}

#[tokio::test]
async fn only_trusted_projects_and_only_so_many() {
    let (world, daemon, mut client) = start().await;
    let error = client
        .request(open_request(&"nope".into()))
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::NotFound);
    let project = add_project(&mut client, &world, false).await;
    let error = client.request(open_request(&project)).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::ProjectNotTrusted);
    assert!(list(&mut client).await.is_empty());

    add_project(&mut client, &world, true).await;
    let first = open(&mut client, &project).await;
    for _ in 1..16 {
        open(&mut client, &project).await;
    }
    let error = client.request(open_request(&project)).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::TerminalLimit);
    // An exited one makes room.
    input(&mut client, &first, "exit\n").await.unwrap();
    exit_of(&mut client, &first).await;
    let last = open(&mut client, &project).await;
    assert_eq!(list(&mut client).await.len(), 16);

    // Taking trust back ends the project's terminals.
    let jobs = leave_jobs(&mut client, &last).await;
    add_project(&mut client, &world, false).await;
    assert!(list(&mut client).await.is_empty());
    assert_eq!(exit_of(&mut client, &last).await, TerminalExit::default());
    assert_gone(&jobs).await;
    daemon.shutdown().await;
}

#[tokio::test]
async fn a_flood_stays_bounded() {
    let (world, daemon, mut client) = start().await;
    let project = add_project(&mut client, &world, true).await;
    let id = open(&mut client, &project).await;
    input(&mut client, &id, "yes flooding\n").await.unwrap();
    // Not reading: the connection fills up and the terminal drops the rest.
    sleep(Duration::from_secs(2)).await;

    let mut other = Client::open(&daemon, None).await;
    let project_reply = timeout(PROMPTLY, add_project(&mut other, &world, true)).await;
    assert_eq!(project_reply.expect("stalled"), project);
    let (_, scrollback, truncated) = timeout(PROMPTLY, attach(&mut other, &id))
        .await
        .expect("stalled");
    assert!(truncated);
    assert_eq!(scrollback.len(), SCROLLBACK);
    drop(other);

    let skipped = timeout(PROMPTLY, async {
        loop {
            match client.terminal_frame().await {
                ServerMessage::TerminalOutput { data, skipped, .. } => {
                    assert!(data.0.len() <= 64 * 1024);
                    if skipped > 0 {
                        break skipped;
                    }
                }
                other => panic!("{other:?}"),
            }
        }
    })
    .await;
    assert!(skipped.expect("nothing was dropped") > 0);

    // Still interruptible, and closable while flooding.
    input(&mut client, &id, "\u{3}").await.unwrap();
    input(&mut client, &id, "echo ca''lm\n").await.unwrap();
    timeout(PROMPTLY, read_until(&mut client, &id, "calm"))
        .await
        .expect("no prompt after ctrl-c");
    input(&mut client, &id, "yes\n").await.unwrap();
    let terminal_id = id.clone();
    client
        .request(Request::TerminalClose { terminal_id })
        .await
        .unwrap();
    timeout(PROMPTLY, exit_of(&mut client, &id))
        .await
        .expect("no exit after close");
    daemon.shutdown().await;
}

#[tokio::test]
async fn closing_and_shutting_down_leave_no_process() {
    let (world, daemon, mut client) = start().await;
    let project = add_project(&mut client, &world, true).await;
    let closed = open(&mut client, &project).await;
    let jobs = leave_jobs(&mut client, &closed).await;
    let kept = open(&mut client, &project).await;
    let mut running = leave_jobs(&mut client, &kept).await;
    assert!(jobs.iter().chain(&running).all(|&pid| alive(pid)));

    let terminal_id = closed.clone();
    client
        .request(Request::TerminalClose { terminal_id })
        .await
        .unwrap();
    assert_gone(&jobs).await;
    assert!(running.iter().all(|&pid| alive(pid)));

    // A job left by a shell that exited goes with it.
    let exited = open(&mut client, &project).await;
    running.extend(leave_jobs(&mut client, &exited).await);
    input(&mut client, &exited, "exit\n").await.unwrap();

    // Also with something in the foreground that ignores the hangup.
    input(&mut client, &kept, "trap '' HUP; sleep 600\n")
        .await
        .unwrap();
    sleep(Duration::from_millis(200)).await;
    timeout(PROMPTLY, daemon.shutdown())
        .await
        .expect("shutdown hung");
    assert_gone(&running).await;
}
