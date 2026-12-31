//! IME-safe Enter / Tab handling, ported from the S1 spike the owner verified
//! (scratchpad/ime-spike): runs in `eframe::App::raw_input_hook`, before egui
//! sees the events, and takes Enter / Tab (and picker keys) away from the
//! text input.
//!
//! - During Korean composition (preedit, or a commit in the same frame) Enter
//!   and Tab only finish the syllable: they are swallowed and nothing fires.
//! - Otherwise, with the composer focused and no modifiers: Enter → `Send`,
//!   Tab → `ToggleMode` (never indents, never moves focus). With a picker
//!   open, Enter / Tab → `PickerAccept`, ↑ / ↓ → `PickerUp` / `PickerDown`,
//!   Esc → `PickerDismiss`. Shift+Enter is left to egui (new line).
//! - With an image shown large, Esc → `CloseViewer` and nothing else: the
//!   focused field and the shell never see it.
//!
//! A session's name field is egui's own, but for Enter and Esc during
//! composition, which only finish the syllable.
//!
//! With the terminal focused nothing here fires: its keys belong to the shell
//! (see `views::right_panel`). During composition the keys that would reach
//! the shell are swallowed like the composer's Enter.
//!
//! Consumers (composer, pickers) must apply intents *after* drawing the text
//! input in the same frame, so a commit that arrived with the key is already
//! in the draft.

use egui::{Event, ImeEvent, Key, Modifiers, RawInput};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum KeyIntent {
    Send,
    ToggleMode,
    PickerUp,
    PickerDown,
    PickerAccept,
    PickerDismiss,
    /// Close the image shown large.
    CloseViewer,
    /// The add-project path field: ↑ / ↓, Enter, Tab.
    FolderUp,
    FolderDown,
    FolderAccept,
    FolderOpen,
}

/// Focus facts from the previous frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct KeyContext {
    pub composer_focused: bool,
    pub picker_open: bool,
    pub folder_focused: bool,
    pub rename_focused: bool,
    pub terminal_focused: bool,
    /// A sent image is shown large.
    pub viewer_open: bool,
}

#[derive(Debug, Default)]
pub struct KeyFilter {
    preedit: String,
    /// The terminal had focus last time.
    in_terminal: bool,
}

impl KeyFilter {
    /// A syllable is being composed.
    pub fn composing(&self) -> bool {
        !self.preedit.is_empty()
    }

    /// Remove handled key events from `raw` and return what they meant.
    pub fn filter(&mut self, raw: &mut RawInput, cx: KeyContext) -> Vec<KeyIntent> {
        let mut intents = Vec::new();
        let mut committed = false;
        // A composition left in the terminal ends with it (its view sends the
        // text); it must not make the next field think one is going on.
        if std::mem::replace(&mut self.in_terminal, cx.terminal_focused) && !cx.terminal_focused {
            self.preedit.clear();
        }
        // A browser loses the end of a composition when a tap takes the
        // field's focus (the text is already in the field): no field, nothing
        // composing, or the next Enter would be swallowed.
        let in_field =
            cx.composer_focused || cx.folder_focused || cx.rename_focused || cx.terminal_focused;
        if cfg!(target_arch = "wasm32") && !in_field {
            self.preedit.clear();
        }
        let events = std::mem::take(&mut raw.events);
        for event in events {
            let mut keep = true;
            match &event {
                Event::Key {
                    key: Key::Escape,
                    pressed: true,
                    ..
                } if cx.viewer_open => {
                    keep = false;
                    if !(self.composing() || committed) {
                        intents.push(KeyIntent::CloseViewer);
                    }
                }
                Event::Ime(ImeEvent::Preedit { text, .. }) => self.preedit.clone_from(text),
                Event::Ime(ImeEvent::Commit(text)) => {
                    self.preedit.clear();
                    committed |= !text.is_empty();
                }
                Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } if cx.composer_focused && *modifiers == Modifiers::NONE => {
                    let composing = self.composing() || committed;
                    let picker = cx.picker_open;
                    let intent = match key {
                        Key::Enter | Key::Tab => {
                            keep = false;
                            match (composing, picker, key) {
                                (true, _, _) => None,
                                (false, true, _) => Some(KeyIntent::PickerAccept),
                                (false, false, Key::Enter) => Some(KeyIntent::Send),
                                (false, false, _) => Some(KeyIntent::ToggleMode),
                            }
                        }
                        Key::ArrowUp if picker => Some(KeyIntent::PickerUp),
                        Key::ArrowDown if picker => Some(KeyIntent::PickerDown),
                        Key::Escape if picker => Some(KeyIntent::PickerDismiss),
                        _ => None,
                    };
                    if let Some(intent) = intent {
                        keep = false;
                        intents.push(intent);
                    }
                }
                Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } if cx.folder_focused && *modifiers == Modifiers::NONE => {
                    if let Some(intent) = crate::views::add_project::intent(*key) {
                        keep = false;
                        if !(self.composing() || committed) {
                            intents.push(intent);
                        }
                    }
                }
                Event::Key {
                    key: Key::Enter | Key::Escape,
                    pressed: true,
                    ..
                } if cx.rename_focused && (self.composing() || committed) => keep = false,
                Event::Key {
                    key, pressed: true, ..
                } if cx.terminal_focused && (self.composing() || committed) => {
                    keep = !matches!(
                        key,
                        Key::Enter
                            | Key::Tab
                            | Key::Escape
                            | Key::Backspace
                            | Key::ArrowUp
                            | Key::ArrowDown
                            | Key::ArrowLeft
                            | Key::ArrowRight
                    );
                }
                _ => {}
            }
            if keep {
                raw.events.push(event);
            }
        }
        intents
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(key: Key, modifiers: Modifiers) -> Event {
        Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }
    }

    fn run(
        filter: &mut KeyFilter,
        cx: KeyContext,
        events: Vec<Event>,
    ) -> (Vec<KeyIntent>, Vec<Event>) {
        let mut raw = RawInput {
            events,
            ..RawInput::default()
        };
        let intents = filter.filter(&mut raw, cx);
        (intents, raw.events)
    }

    #[test]
    fn composition_swallows_enter_and_tab() {
        let focused = KeyContext {
            composer_focused: true,
            ..KeyContext::default()
        };
        let mut f = KeyFilter::default();
        let pre = Event::Ime(ImeEvent::Preedit {
            text: "한".into(),
            active_range_chars: None,
        });
        let (intents, rest) = run(&mut f, focused, vec![pre, key(Key::Tab, Modifiers::NONE)]);
        assert!(intents.is_empty());
        assert_eq!(rest.len(), 1, "Tab removed, preedit kept");

        let commit = Event::Ime(ImeEvent::Commit("한".into()));
        let (intents, _) = run(
            &mut f,
            focused,
            vec![commit, key(Key::Enter, Modifiers::NONE)],
        );
        assert!(intents.is_empty(), "Enter with a commit only commits");

        let (intents, _) = run(&mut f, focused, vec![key(Key::Enter, Modifiers::NONE)]);
        assert_eq!(intents, [KeyIntent::Send]);
        let (intents, _) = run(&mut f, focused, vec![key(Key::Tab, Modifiers::NONE)]);
        assert_eq!(intents, [KeyIntent::ToggleMode]);
        let (intents, rest) = run(&mut f, focused, vec![key(Key::Enter, Modifiers::SHIFT)]);
        assert!(
            intents.is_empty() && rest.len() == 1,
            "Shift+Enter is a new line"
        );
    }

    #[test]
    fn terminal_keys_pass_except_while_composing() {
        let terminal = KeyContext {
            terminal_focused: true,
            ..KeyContext::default()
        };
        let mut f = KeyFilter::default();
        let special = || {
            vec![
                key(Key::Tab, Modifiers::NONE),
                key(Key::Enter, Modifiers::NONE),
                key(Key::Escape, Modifiers::NONE),
                key(Key::ArrowUp, Modifiers::NONE),
                key(Key::C, Modifiers::CTRL),
            ]
        };
        let (intents, rest) = run(&mut f, terminal, special());
        assert!(intents.is_empty() && rest.len() == 5);

        let pre = Event::Ime(ImeEvent::Preedit {
            text: "한".into(),
            active_range_chars: None,
        });
        let (_, rest) = run(&mut f, terminal, [vec![pre.clone()], special()].concat());
        assert_eq!(rest.len(), 2, "the preedit and Ctrl+C");
        let commit = Event::Ime(ImeEvent::Commit("한".into()));
        let (_, rest) = run(
            &mut f,
            terminal,
            vec![commit, key(Key::Enter, Modifiers::NONE)],
        );
        assert_eq!(rest.len(), 1, "Enter with a commit only commits");

        // Focus leaves mid-syllable: the next field is not composing.
        run(&mut f, terminal, vec![pre]);
        let composer = KeyContext {
            composer_focused: true,
            ..KeyContext::default()
        };
        let (intents, _) = run(&mut f, composer, vec![key(Key::Enter, Modifiers::NONE)]);
        assert_eq!(intents, [KeyIntent::Send]);
    }

    #[test]
    fn esc_closes_the_large_view_and_reaches_nothing_else() {
        for cx in [
            KeyContext::default(),
            KeyContext {
                composer_focused: true,
                picker_open: true,
                ..KeyContext::default()
            },
            KeyContext {
                terminal_focused: true,
                ..KeyContext::default()
            },
        ] {
            let cx = KeyContext {
                viewer_open: true,
                ..cx
            };
            let mut f = KeyFilter::default();
            let (intents, rest) = run(&mut f, cx, vec![key(Key::Escape, Modifiers::NONE)]);
            assert_eq!(intents, [KeyIntent::CloseViewer]);
            assert!(rest.is_empty());
        }
    }

    #[test]
    fn picker_keys_and_focus() {
        let mut f = KeyFilter::default();
        let picker = KeyContext {
            composer_focused: true,
            picker_open: true,
            ..KeyContext::default()
        };
        let events = vec![
            key(Key::ArrowDown, Modifiers::NONE),
            key(Key::Enter, Modifiers::NONE),
            key(Key::Escape, Modifiers::NONE),
        ];
        let (intents, rest) = run(&mut f, picker, events);
        assert_eq!(
            intents,
            [
                KeyIntent::PickerDown,
                KeyIntent::PickerAccept,
                KeyIntent::PickerDismiss
            ]
        );
        assert!(rest.is_empty());
        let (intents, rest) = run(
            &mut f,
            KeyContext::default(),
            vec![key(Key::Tab, Modifiers::NONE)],
        );
        assert!(
            intents.is_empty() && rest.len() == 1,
            "unfocused Tab moves focus"
        );
    }
}
