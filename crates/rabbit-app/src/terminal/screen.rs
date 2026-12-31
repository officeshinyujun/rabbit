//! The emulator behind one shell: `alacritty_terminal` fed with the daemon's
//! bytes. The view reads cells from it; scrolling and selection live here too,
//! so they follow the text as output arrives.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use web_time::Instant;

use alacritty_terminal::Term;
use alacritty_terminal::event::{Event, EventListener};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::{Config, RenderableContent, TermMode, viewport_to_point};
use alacritty_terminal::vte::ansi::{Color, NamedColor, Processor, Timeout};
use rabbit_protocol::compose_hangul;

/// Lines kept above the screen.
const HISTORY: usize = 5_000;

/// Answers the emulator owes the program (cursor position, device attributes).
#[derive(Clone, Default)]
pub struct Replies(Arc<Mutex<Vec<u8>>>);

impl Replies {
    fn take(&self) -> Vec<u8> {
        std::mem::take(&mut self.0.lock().unwrap_or_else(|e| e.into_inner()))
    }
}

impl EventListener for Replies {
    fn send_event(&self, event: Event) {
        // Titles, bells and clipboard requests (OSC 52) are ignored.
        if let Event::PtyWrite(text) = event {
            let mut replies = self.0.lock().unwrap_or_else(|e| e.into_inner());
            replies.extend_from_slice(text.as_bytes());
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct Size {
    cols: usize,
    rows: usize,
}

impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        self.rows
    }

    fn screen_lines(&self) -> usize {
        self.rows
    }

    fn columns(&self) -> usize {
        self.cols
    }
}

/// The smallest and largest grid the emulator and the daemon both take.
pub fn clamp_size(cols: u16, rows: u16) -> (u16, u16) {
    (cols.clamp(2, 1000), rows.clamp(1, 1000))
}

/// A cell of the grid on screen: `right` is its right half.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Spot {
    pub col: u16,
    pub row: u16,
    pub right: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectOp {
    Start(Spot, SelectionType),
    Extend(Spot),
    Clear,
}

/// The parser's synchronized-update deadline. Its own uses `std`'s clock, which
/// a browser does not have.
#[derive(Default)]
struct SyncDeadline(Option<Instant>);

impl Timeout for SyncDeadline {
    fn set_timeout(&mut self, duration: Duration) {
        self.0 = Some(Instant::now() + duration);
    }

    fn clear_timeout(&mut self) {
        self.0 = None;
    }

    fn pending_timeout(&self) -> bool {
        self.0.is_some()
    }
}

pub struct Screen {
    term: Term<Replies>,
    parser: Processor<SyncDeadline>,
    replies: Replies,
}

impl std::fmt::Debug for Screen {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (cols, rows) = self.size();
        write!(f, "Screen({cols}×{rows})")
    }
}

impl Screen {
    pub fn new(cols: u16, rows: u16) -> Self {
        let (cols, rows) = clamp_size(cols, rows);
        let config = Config {
            scrolling_history: HISTORY,
            ..Config::default()
        };
        let size = Size {
            cols: cols.into(),
            rows: rows.into(),
        };
        let replies = Replies::default();
        Self {
            term: Term::new(config, &size, replies.clone()),
            parser: Processor::new(),
            replies,
        }
    }

    /// Output bytes, cut anywhere. Returns what the program asked to be told.
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<u8> {
        self.parser.advance(&mut self.term, bytes);
        self.replies.take()
    }

    /// A program that started a synchronized update (DECSET 2026) and never
    /// ended it must not freeze the screen: apply what it sent once the
    /// update times out. `Some`: how long is left to wait.
    pub fn end_stale_sync(&mut self) -> Option<Duration> {
        let deadline = self.parser.sync_timeout().0?;
        let left = deadline.saturating_duration_since(Instant::now());
        if !left.is_zero() {
            return Some(left);
        }
        self.parser.stop_sync(&mut self.term);
        self.replies.take();
        None
    }

    pub fn size(&self) -> (u16, u16) {
        let grid = self.term.grid();
        (grid.columns() as u16, grid.screen_lines() as u16)
    }

    pub fn resize(&mut self, cols: u16, rows: u16) {
        let (cols, rows) = clamp_size(cols, rows);
        if self.size() != (cols, rows) {
            self.term.resize(Size {
                cols: cols.into(),
                rows: rows.into(),
            });
        }
    }

    pub fn content(&self) -> RenderableContent<'_> {
        self.term.renderable_content()
    }

    pub fn mode(&self) -> TermMode {
        *self.term.mode()
    }

    /// Positive `lines` go back into history.
    pub fn scroll(&mut self, lines: i32) {
        self.term.scroll_display(Scroll::Delta(lines));
    }

    pub fn scroll_to_bottom(&mut self) {
        self.term.scroll_display(Scroll::Bottom);
    }

    pub fn display_offset(&self) -> usize {
        self.term.grid().display_offset()
    }

    pub fn select(&mut self, op: SelectOp) {
        let point = |spot: Spot, term: &Term<Replies>| {
            let grid = term.grid();
            let row = usize::from(spot.row).min(grid.screen_lines() - 1);
            let col = usize::from(spot.col).min(grid.columns() - 1);
            let point = Point::new(row, Column(col));
            let side = if spot.right { Side::Right } else { Side::Left };
            (viewport_to_point(grid.display_offset(), point), side)
        };
        match op {
            SelectOp::Start(spot, kind) => {
                let (at, side) = point(spot, &self.term);
                self.term.selection = Some(Selection::new(kind, at, side));
            }
            SelectOp::Extend(spot) => {
                let (at, side) = point(spot, &self.term);
                if let Some(selection) = &mut self.term.selection {
                    selection.update(at, side);
                }
            }
            SelectOp::Clear => self.term.selection = None,
        }
    }

    /// What Cmd+C copies.
    pub fn selection_text(&self) -> Option<String> {
        let text = self.term.selection_to_string()?;
        (!text.is_empty()).then(|| compose_hangul(&text))
    }

    /// Rows from the top of the view down to the last one with anything in it
    /// (text or a coloured background).
    pub fn used_rows(&self) -> u16 {
        let content = self.content();
        let offset = content.display_offset as i32;
        let last = content
            .display_iter
            .filter(|cell| {
                !matches!(cell.c, ' ' | '\t')
                    || cell.bg != Color::Named(NamedColor::Background)
                    || cell.flags.contains(Flags::INVERSE)
            })
            .map(|cell| cell.point.line.0 + offset)
            .max();
        let (_, rows) = self.size();
        last.map_or(0, |row| (row + 1).clamp(0, rows.into()) as u16)
    }

    /// The text of each row on screen, trailing blanks cut.
    pub fn text(&self) -> Vec<String> {
        let content = self.content();
        let offset = content.display_offset as i32;
        let mut rows = vec![String::new(); self.size().1.into()];
        for cell in content.display_iter {
            let spacer = Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER;
            if cell.flags.intersects(spacer) {
                continue;
            }
            let Some(row) = rows.get_mut((cell.point.line.0 + offset) as usize) else {
                continue;
            };
            row.push(cell.c);
            row.extend(cell.zerowidth().unwrap_or_default());
        }
        rows.iter()
            .map(|row| compose_hangul(row.trim_end()))
            .collect()
    }
}
