//! Project terminals: a login shell on a pty per terminal.
//!
//! Output never passes through the app task or the event journal. A reader
//! thread appends it to a bounded scrollback, and each attached connection
//! pulls from there with its own cursor at the pace its socket takes it. A
//! client that falls more than the scrollback behind loses the oldest bytes and
//! is told how many, so neither a slow client nor a flooding program can grow
//! memory or stall the daemon.

use std::collections::VecDeque;
use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::BorrowedFd;
use std::path::Path;
use std::process::Command;
use std::sync::mpsc::{self, SyncSender, TrySendError};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use portable_pty::{CommandBuilder, MasterPty, PtySize, native_pty_system};
use rabbit_protocol::*;
use tokio::sync::watch;

use crate::app::{fail, now};
use crate::auth::random_hex;

/// Output kept per terminal for reattaching and for lagging clients.
const SCROLLBACK: usize = 256 * 1024;
/// Terminals at once, across projects, exited ones included.
const MAX_TERMINALS: usize = 16;
/// Output bytes per frame.
const CHUNK: usize = 64 * 1024;
/// Input bytes per request.
const MAX_INPUT: usize = 64 * 1024;
/// Input requests waiting for a program that is not reading.
const INPUT_QUEUE: usize = 64;
const MAX_DIMENSION: u16 = 1000;
/// Between `SIGHUP` and `SIGKILL`.
const HANGUP_GRACE: Duration = Duration::from_millis(200);
/// For the reader to deliver what the shell wrote last.
const DRAIN_WAIT: Duration = Duration::from_secs(1);
const UTF8_LOCALE: &str = "en_US.UTF-8";

struct Ring {
    bytes: VecDeque<u8>,
    /// Bytes ever appended; the ring holds the last `bytes.len()` of them.
    end: u64,
    /// Once set, nothing more is appended.
    exit: Option<TerminalExit>,
}

/// What a terminal printed, shared with its reader and the connections.
struct Output {
    ring: Mutex<Ring>,
    /// Shared by all terminals; wakes the connections.
    changed: Arc<watch::Sender<()>>,
}

impl Output {
    fn ring(&self) -> MutexGuard<'_, Ring> {
        // Every update leaves the ring consistent.
        self.ring.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// `false` once the terminal has ended and takes nothing more.
    fn push(&self, bytes: &[u8]) -> bool {
        {
            let mut ring = self.ring();
            if ring.exit.is_some() {
                return false;
            }
            ring.end += bytes.len() as u64;
            ring.bytes.extend(bytes);
            let excess = ring.bytes.len().saturating_sub(SCROLLBACK);
            ring.bytes.drain(..excess);
        }
        self.changed.send_replace(());
        true
    }

    /// The first caller decides how it ended.
    fn finish(&self, exit: TerminalExit) {
        self.ring().exit.get_or_insert(exit);
        self.changed.send_replace(());
    }

    fn exit(&self) -> Option<TerminalExit> {
        self.ring().exit.clone()
    }
}

/// One connection's view of one terminal.
pub struct Attachment {
    pub id: TerminalId,
    output: Arc<Output>,
    cursor: u64,
}

pub struct Pulled {
    pub messages: Vec<ServerMessage>,
    /// There is more to send right away.
    pub more: bool,
    /// The exit was delivered; drop the attachment.
    pub done: bool,
}

impl Attachment {
    /// The next frames for this connection.
    pub fn pull(&mut self) -> Pulled {
        let mut messages = Vec::new();
        let ring = self.output.ring();
        let oldest = ring.end - ring.bytes.len() as u64;
        let skipped = oldest.saturating_sub(self.cursor);
        self.cursor = self.cursor.max(oldest);
        let from = (self.cursor - oldest) as usize;
        let length = (ring.bytes.len() - from).min(CHUNK);
        if length > 0 {
            self.cursor += length as u64;
            let data = ring.bytes.range(from..from + length).copied().collect();
            messages.push(ServerMessage::TerminalOutput {
                terminal_id: self.id.clone(),
                data: TerminalBytes(data),
                skipped,
            });
        }
        let more = self.cursor < ring.end;
        let exit = ring.exit.clone().filter(|_| !more);
        let done = exit.is_some();
        if let Some(exit) = exit {
            messages.push(ServerMessage::TerminalExited {
                terminal_id: self.id.clone(),
                exit,
            });
        }
        Pulled {
            messages,
            more,
            done,
        }
    }
}

struct Pty {
    master: Box<dyn MasterPty + Send>,
    input: SyncSender<Vec<u8>>,
}

struct Terminal {
    /// `exited` stays `None` here; `output` knows.
    info: TerminalInfo,
    output: Arc<Output>,
    /// Released once the shell is gone.
    pty: Option<Pty>,
    /// The shell's pid, which is also its session and process group.
    leader: i32,
    /// The paired device that opened it; `None` for the app on this machine.
    device: Option<String>,
}

impl Terminal {
    fn info(&self) -> TerminalInfo {
        TerminalInfo {
            exited: self.output.exit(),
            ..self.info.clone()
        }
    }
}

impl Drop for Terminal {
    /// Covers the daemon going away without `shutdown`. `close` and a shell
    /// that exited have set the exit already.
    fn drop(&mut self) {
        if self.output.exit().is_none() {
            sweep(self.leader);
        }
    }
}

pub struct Terminals {
    /// Oldest first.
    list: Vec<Terminal>,
    changed: Arc<watch::Sender<()>>,
    /// Waiting for shells and killing what they leave behind.
    threads: Vec<JoinHandle<()>>,
}

fn size(cols: u16, rows: u16) -> Result<PtySize, ProtocolError> {
    let valid = 1..=MAX_DIMENSION;
    if valid.contains(&cols) && valid.contains(&rows) {
        Ok(PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        })
    } else {
        Err(fail(ErrorCode::BadRequest, "invalid terminal size"))
    }
}

fn not_found() -> ProtocolError {
    fail(ErrorCode::NotFound, "no such terminal")
}

fn internal(error: impl std::fmt::Display) -> ProtocolError {
    fail(ErrorCode::Internal, format!("terminal: {error}"))
}

/// `$SHELL -l` in `cwd`, with a terminal type and a UTF-8 character set.
fn command(shell: &Path, home: &Path, cwd: &Path) -> CommandBuilder {
    let mut command = CommandBuilder::new(shell);
    command.arg("-l");
    command.cwd(cwd);
    command.env("SHELL", shell);
    command.env("HOME", home);
    command.env("TERM", "xterm-256color");
    // Describe whatever terminal the daemon was started from.
    for name in ["COLUMNS", "LINES", "TERMCAP", "TERM_PROGRAM"] {
        command.env_remove(name);
    }
    let value = |name| {
        let value = command.get_env(name)?.to_str()?;
        (!value.is_empty()).then(|| value.to_ascii_lowercase())
    };
    let effective = value("LC_ALL")
        .or_else(|| value("LC_CTYPE"))
        .or_else(|| value("LANG"));
    let utf8 = effective.is_some_and(|v| v.contains("utf-8") || v.contains("utf8"));
    let lang = value("LANG").is_some();
    if !utf8 {
        command.env_remove("LC_ALL");
        command.env("LC_CTYPE", UTF8_LOCALE);
        if !lang {
            command.env("LANG", UTF8_LOCALE);
        }
    }
    command
}

impl Terminals {
    pub fn new(changed: Arc<watch::Sender<()>>) -> Self {
        Self {
            list: Vec::new(),
            changed,
            threads: Vec::new(),
        }
    }

    fn position(&self, id: &TerminalId) -> Result<usize, ProtocolError> {
        self.list
            .iter()
            .position(|t| t.info.id == *id)
            .ok_or_else(not_found)
    }

    /// Start a shell in `cwd`. The caller has checked that the project is
    /// trusted. `exited` runs once the shell is gone.
    #[allow(clippy::too_many_arguments)]
    pub fn open(
        &mut self,
        project_id: ProjectId,
        cwd: &Path,
        shell: &Path,
        home: &Path,
        cols: u16,
        rows: u16,
        device: Option<String>,
        exited: impl FnOnce(TerminalId) + Send + 'static,
    ) -> Result<TerminalId, ProtocolError> {
        let size = size(cols, rows)?;
        // `portable-pty` would start in the home folder instead.
        if !cwd.is_dir() {
            return Err(fail(ErrorCode::NotFound, "the project folder is gone"));
        }
        if self.list.len() >= MAX_TERMINALS {
            let old = self.list.iter().position(|t| t.output.exit().is_some());
            let old = old.ok_or_else(|| {
                fail(
                    ErrorCode::TerminalLimit,
                    format!("{MAX_TERMINALS} terminals are open; close one first"),
                )
            })?;
            self.list.remove(old);
        }
        let pair = native_pty_system().openpty(size).map_err(internal)?;
        let mut reader = pair.master.try_clone_reader().map_err(internal)?;
        // Not `take_writer`: dropping that one types a newline and EOF, which
        // would run whatever half-typed line a closed terminal holds.
        let fd = pair
            .master
            .as_raw_fd()
            .ok_or_else(|| internal("the pty has no descriptor"))?;
        // SAFETY: `pair.master` owns `fd` and outlives this borrow.
        let writer = unsafe { BorrowedFd::borrow_raw(fd) }
            .try_clone_to_owned()
            .map_err(internal)?;
        let mut writer = File::from(writer);
        let mut child = pair
            .slave
            .spawn_command(command(shell, home, cwd))
            .map_err(internal)?;
        drop(pair.slave);
        let leader = child.process_id().and_then(|pid| i32::try_from(pid).ok());
        let Some(leader) = leader else {
            let _ = child.kill();
            return Err(internal("the shell has no pid"));
        };

        let id = TerminalId(random_hex(8));
        let output = Arc::new(Output {
            ring: Mutex::new(Ring {
                bytes: VecDeque::new(),
                end: 0,
                exit: None,
            }),
            changed: self.changed.clone(),
        });
        let (input, queued) = mpsc::sync_channel::<Vec<u8>>(INPUT_QUEUE);
        // Ends when the terminal drops its sender, or the pty is gone.
        thread::spawn(move || {
            for bytes in queued {
                if writer.write_all(&bytes).is_err() {
                    break;
                }
            }
        });
        let (drained, drain) = mpsc::channel::<()>();
        let sink = output.clone();
        // Always drains, attached or not, so the program never blocks on us.
        thread::spawn(move || {
            let _drained = drained;
            let mut buffer = [0; 8 * 1024];
            loop {
                match reader.read(&mut buffer) {
                    Ok(0) => break,
                    // Something that escaped the session may print forever.
                    Ok(n) if !sink.push(&buffer[..n]) => break,
                    Ok(_) => {}
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                    Err(_) => break,
                }
            }
        });
        let (sink, waited) = (output.clone(), id.clone());
        self.threads.retain(|t| !t.is_finished());
        self.threads.push(thread::spawn(move || {
            let status = child.wait();
            // Background jobs must not outlive their terminal.
            sweep(leader);
            // Fails when the reader finishes; times out if something that
            // escaped the session still holds the pty.
            let _ = drain.recv_timeout(DRAIN_WAIT);
            sink.finish(match status {
                Ok(status) => TerminalExit {
                    code: status.signal().is_none().then(|| status.exit_code()),
                    signal: status.signal().map(str::to_owned),
                },
                Err(_) => TerminalExit::default(),
            });
            exited(waited);
        }));
        self.list.push(Terminal {
            info: TerminalInfo {
                id: id.clone(),
                project_id,
                cols,
                rows,
                created_at: now(),
                exited: None,
            },
            output,
            pty: Some(Pty {
                master: pair.master,
                input,
            }),
            leader,
            device,
        });
        Ok(id)
    }

    pub fn list(&self, project: Option<&ProjectId>) -> Vec<TerminalInfo> {
        self.list
            .iter()
            .filter(|t| project.is_none_or(|p| t.info.project_id == *p))
            .map(Terminal::info)
            .collect()
    }

    /// An attachment that continues where the returned scrollback ends.
    /// The `bool`: the scrollback has lost its beginning.
    pub fn attach(
        &self,
        id: &TerminalId,
    ) -> Result<(TerminalInfo, Vec<u8>, bool, Attachment), ProtocolError> {
        let terminal = &self.list[self.position(id)?];
        let ring = terminal.output.ring();
        let (head, tail) = ring.bytes.as_slices();
        let scrollback = [head, tail].concat();
        let truncated = ring.end > ring.bytes.len() as u64;
        let attachment = Attachment {
            id: id.clone(),
            output: terminal.output.clone(),
            cursor: ring.end,
        };
        let info = TerminalInfo {
            exited: ring.exit.clone(),
            ..terminal.info.clone()
        };
        Ok((info, scrollback, truncated, attachment))
    }

    /// An attachment from the very first byte, for the client that opened it.
    pub fn follow(&self, id: &TerminalId) -> Result<Attachment, ProtocolError> {
        let terminal = &self.list[self.position(id)?];
        Ok(Attachment {
            id: id.clone(),
            output: terminal.output.clone(),
            cursor: 0,
        })
    }

    fn running(&self, id: &TerminalId) -> Result<(usize, &Pty), ProtocolError> {
        let i = self.position(id)?;
        let terminal = &self.list[i];
        terminal
            .pty
            .as_ref()
            .filter(|_| terminal.output.exit().is_none())
            .map(|pty| (i, pty))
            .ok_or_else(|| fail(ErrorCode::NotRunning, "the shell has exited"))
    }

    pub fn input(&self, id: &TerminalId, bytes: Vec<u8>) -> Result<(), ProtocolError> {
        if bytes.len() > MAX_INPUT {
            return Err(fail(ErrorCode::BadRequest, "input too large; split it"));
        }
        let (_, pty) = self.running(id)?;
        pty.input.try_send(bytes).map_err(|error| match error {
            TrySendError::Full(_) => {
                fail(ErrorCode::TerminalBusy, "the program is not reading input")
            }
            TrySendError::Disconnected(_) => fail(ErrorCode::NotRunning, "the shell has exited"),
        })
    }

    pub fn resize(&mut self, id: &TerminalId, cols: u16, rows: u16) -> Result<(), ProtocolError> {
        let size = size(cols, rows)?;
        let (i, pty) = self.running(id)?;
        pty.master.resize(size).map_err(internal)?;
        (self.list[i].info.cols, self.list[i].info.rows) = (cols, rows);
        Ok(())
    }

    /// The pty of a shell that exited is no longer needed.
    pub fn release(&mut self, id: &TerminalId) {
        if let Ok(i) = self.position(id) {
            self.list[i].pty = None;
        }
    }

    /// Forget a terminal and kill everything in it, away from this thread.
    pub fn close(&mut self, id: &TerminalId) -> Result<(), ProtocolError> {
        let i = self.position(id)?;
        self.remove(i);
        Ok(())
    }

    /// Close what a device opened, once `gone` says it lost its pairing.
    pub fn close_devices(&mut self, gone: impl Fn(&str) -> bool) {
        while let Some(i) = self
            .list
            .iter()
            .position(|t| t.device.as_deref().is_some_and(&gone))
        {
            self.remove(i);
        }
    }

    pub fn close_project(&mut self, project: &ProjectId) {
        while let Some(i) = self.list.iter().position(|t| t.info.project_id == *project) {
            self.remove(i);
        }
    }

    fn remove(&mut self, i: usize) {
        let terminal = self.list.remove(i);
        if terminal.output.exit().is_none() {
            // Tells the attached clients, and disarms `Drop`.
            terminal.output.finish(TerminalExit::default());
            let leader = terminal.leader;
            self.threads.retain(|t| !t.is_finished());
            self.threads.push(thread::spawn(move || sweep(leader)));
        }
    }

    /// Close everything. Join the returned threads to know the processes are
    /// gone.
    pub fn close_all(&mut self) -> Vec<JoinHandle<()>> {
        while !self.list.is_empty() {
            self.remove(0);
        }
        std::mem::take(&mut self.threads)
    }
}

/// Process groups of every process in the session `leader` started, and of its
/// descendants: an interactive shell gives each job a group of its own.
fn groups(leader: i32) -> Vec<i32> {
    let listing = Command::new("ps").args(["-A", "-o", "pid=,ppid="]).output();
    let Ok(listing) = listing else {
        return vec![leader];
    };
    let rows: Vec<(i32, i32)> = String::from_utf8_lossy(&listing.stdout)
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            Some((fields.next()?.parse().ok()?, fields.next()?.parse().ok()?))
        })
        .collect();
    // SAFETY: getsid takes a plain integer; a vanished process is just ESRCH.
    let in_session = |pid| unsafe { libc::getsid(pid) } == leader;
    let mut members: Vec<i32> = rows
        .iter()
        .map(|&(pid, _)| pid)
        .filter(|&pid| pid == leader || in_session(pid))
        .collect();
    let mut at = 0;
    while at < members.len() {
        for &(pid, parent) in &rows {
            if parent == members[at] && !members.contains(&pid) {
                members.push(pid);
            }
        }
        at += 1;
    }
    // SAFETY: getpgrp has no arguments and cannot fail.
    let own = unsafe { libc::getpgrp() };
    let mut groups = Vec::new();
    for pid in members {
        // SAFETY: as above.
        let group = unsafe { libc::getpgid(pid) };
        // Never 0 (our own group) or 1.
        if group > 1 && group != own && !groups.contains(&group) {
            groups.push(group);
        }
    }
    groups
}

fn signal(groups: &[i32], signal: i32) {
    for &group in groups {
        // SAFETY: killpg takes plain integers; a vanished group is just ESRCH.
        unsafe { libc::killpg(group, signal) };
    }
}

/// Hang up on a shell's session, then kill what stayed.
fn sweep(leader: i32) {
    if leader <= 1 {
        return;
    }
    let mut found = groups(leader);
    if found.is_empty() {
        return;
    }
    signal(&found, libc::SIGHUP);
    thread::sleep(HANGUP_GRACE);
    // Both lists: descendants that left the session are no longer findable
    // once their parent died, and new ones may have appeared.
    found.extend(groups(leader));
    signal(&found, libc::SIGKILL);
    signal(&groups(leader), libc::SIGKILL);
}
