//! Bytes into the screen model, and the daemon's messages into [`Terminals`].

use alacritty_terminal::selection::SelectionType;
use alacritty_terminal::term::TermMode;
use rabbit_protocol::{TerminalExit, TerminalInfo};

use super::*;

fn screen(cols: u16, rows: u16, bytes: &str) -> Screen {
    let mut screen = Screen::new(cols, rows);
    screen.feed(bytes.as_bytes());
    screen
}

fn spot(col: u16, row: u16, right: bool) -> Spot {
    Spot { col, row, right }
}

#[test]
fn bytes_cut_anywhere_make_the_same_screen() {
    let bytes = "\x1b[32m✓\x1b[0m 서명 👍\r\nnext".as_bytes();
    let mut whole = Screen::new(20, 4);
    whole.feed(bytes);
    let mut split = Screen::new(20, 4);
    for byte in bytes {
        split.feed(std::slice::from_ref(byte));
    }
    assert_eq!(whole.text(), split.text());
    assert_eq!(whole.text(), ["✓ 서명 👍", "next", "", ""]);
    assert_eq!(whole.used_rows(), 2);
}

#[test]
fn wide_characters_take_two_cells() {
    let screen = screen(20, 2, "a한b");
    let cursor = screen.content().cursor.point;
    assert_eq!(cursor.column.0, 4, "a + 2 + b");
}

#[test]
fn decomposed_hangul_from_file_names_reads_composed() {
    // What `ls` prints for a Korean file name on macOS.
    let screen = screen(20, 2, "\u{1112}\u{1161}\u{11ab}.txt");
    assert_eq!(screen.text()[0], "한.txt");
    assert_eq!(screen.content().cursor.point.column.0, 6);
}

#[test]
fn a_program_asking_for_the_cursor_is_answered() {
    let mut screen = Screen::new(20, 4);
    assert_eq!(screen.feed(b"ab\x1b[6n"), b"\x1b[1;3R");
    assert!(screen.feed(b"c").is_empty());
}

#[test]
fn modes_follow_the_program() {
    let mut screen = Screen::new(20, 4);
    assert!(!screen.mode().contains(TermMode::APP_CURSOR));
    screen.feed(b"\x1b[?1h\x1b[?2004h");
    assert!(screen.mode().contains(TermMode::APP_CURSOR));
    assert!(screen.mode().contains(TermMode::BRACKETED_PASTE));
}

#[test]
fn scrollback_and_reflow() {
    let lines: String = (1..=30).map(|n| format!("\r\nline {n}")).collect();
    let mut screen = screen(20, 4, &lines);
    assert_eq!(screen.text()[3], "line 30");
    screen.scroll(10);
    assert_eq!(screen.text()[3], "line 20");
    // New output does not move what is being read.
    screen.feed(b"\r\nline 31");
    assert_eq!(screen.text()[3], "line 20");
    screen.scroll_to_bottom();
    assert_eq!(screen.text()[3], "line 31");

    screen.feed(b"\r\nabcdefghij0123456789");
    screen.resize(10, 4);
    assert_eq!(screen.text()[2..], ["abcdefghij", "0123456789"]);
    screen.resize(20, 4);
    assert_eq!(screen.text()[3], "abcdefghij0123456789");
}

#[test]
fn selecting_copies_the_text() {
    let mut screen = screen(20, 3, "git status\r\n한글 파일.md");
    assert_eq!(screen.selection_text(), None);
    screen.select(SelectOp::Start(spot(4, 0, false), SelectionType::Simple));
    screen.select(SelectOp::Extend(spot(3, 1, true)));
    assert_eq!(screen.selection_text().as_deref(), Some("status\n한글"));
    // A word, from a double click.
    screen.select(SelectOp::Start(spot(5, 1, false), SelectionType::Semantic));
    assert_eq!(screen.selection_text().as_deref(), Some("파일.md"));
    screen.select(SelectOp::Clear);
    assert_eq!(screen.selection_text(), None);
}

#[test]
fn an_unfinished_synchronized_update_still_appears() {
    let mut screen = Screen::new(20, 2);
    screen.feed(b"\x1b[?2026hhidden");
    assert_eq!(screen.text()[0], "");
    let left = screen.end_stale_sync().expect("still waiting");
    std::thread::sleep(left);
    assert_eq!(screen.end_stale_sync(), None);
    assert_eq!(screen.text()[0], "hidden");
}

fn info(id: &str, project: &str, exited: bool) -> TerminalInfo {
    TerminalInfo {
        id: id.into(),
        project_id: project.into(),
        cols: 40,
        rows: 5,
        created_at: 0,
        exited: exited.then(TerminalExit::default),
    }
}

#[test]
fn open_output_exit_and_open_again() {
    let mut terminals = Terminals::default();
    let project = ProjectId::from("p");
    assert!(terminals.can_open(&project));
    assert_eq!(terminals.opening(project.clone(), 40, 5), None);
    assert!(!terminals.can_open(&project), "one shell per project");
    terminals.opened(&project, "t1".into());

    terminals.output(&"t1".into(), b"hi", 0);
    terminals.output(&"other".into(), b"nope", 0);
    assert_eq!(terminals.get(&project).unwrap().screen.text()[0], "hi");

    let exit = TerminalExit {
        code: Some(2),
        signal: None,
    };
    terminals.exited(&"t1".into(), exit.clone());
    let terminal = terminals.get(&project).unwrap();
    assert_eq!(
        (terminal.exit.as_ref(), terminal.running()),
        (Some(&exit), false)
    );
    assert!(terminals.can_open(&project));
    assert_eq!(terminals.opening(project, 40, 5), Some("t1".into()));
}

#[test]
fn a_failed_open_leaves_nothing() {
    let mut terminals = Terminals::default();
    let project = ProjectId::from("p");
    terminals.opening(project.clone(), 40, 5);
    terminals.open_failed(&project);
    assert!(terminals.get(&project).is_none());
}

#[test]
fn reattaching_resets_the_screen_to_the_scrollback() {
    let mut terminals = Terminals::default();
    let list = [
        info("old", "p", true),
        info("live", "p", false),
        info("newer-dead", "p", true),
        info("q1", "q", true),
    ];
    let mut picked = terminals.listed(&list);
    picked.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(picked, ["live".into(), "q1".into()]);

    terminals.attached(&list[1], b"before\r\n\x1b[6n");
    // The one on screen stays the one, even if it has ended meanwhile.
    let later = [info("live", "p", true), info("other", "p", false)];
    assert_eq!(terminals.listed(&later), ["live".into()]);
    terminals.attached(&list[1], b"before again");
    let project = ProjectId::from("p");
    let screen = &terminals.get(&project).unwrap().screen;
    assert_eq!(screen.text()[0], "before again");
    assert_eq!(screen.size(), (40, 5));

    // Closed elsewhere while we were away.
    assert!(terminals.listed(&[]).is_empty());
    assert!(terminals.get(&project).unwrap().exit.is_some());
}

#[test]
fn a_new_size_is_told_once_and_only_to_a_running_shell() {
    let mut terminals = Terminals::default();
    let project = ProjectId::from("p");
    terminals.opening(project.clone(), 40, 5);
    let resize = |terminals: &mut Terminals, cols| {
        terminals.get_mut(&project).unwrap().screen.resize(cols, 5);
    };
    // Resized while the shell was starting: told once it has an id.
    resize(&mut terminals, 60);
    assert!(terminals.take_resizes().is_empty());
    terminals.opened(&project, "t".into());
    assert_eq!(terminals.take_resizes(), [("t".into(), 60, 5)]);
    assert!(terminals.take_resizes().is_empty());
    terminals.exited(&"t".into(), TerminalExit::default());
    resize(&mut terminals, 30);
    assert!(terminals.take_resizes().is_empty());
}
