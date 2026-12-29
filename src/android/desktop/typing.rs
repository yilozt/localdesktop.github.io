//! Text: what Android's keyboard writes, when it shows up, and what our own apps copy and paste.

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use egui::{CursorIcon, Event, IMEPurpose, ImeEvent, OutputCommand, Pos2, Vec2};

use super::{
    agents::Hands,
    keys::BACKSPACE,
    server::{input_type, Content, Cursor, Field, Selection},
    Desktop, Over,
};
use crate::android::{
    app::event_loop::{send_event, AppUserEvent},
    clipboard::{AndroidClip, MAX_TEXT},
    external_display,
};

/// How long an app may take to tell that a tap was on a text field.
const ANSWER: Duration = Duration::from_millis(1000);
/// How long it takes at most to change the mouse cursor for what was tapped.
const CURSOR: Duration = Duration::from_millis(250);
/// How long there may be no field before the keyboard goes away: the next one often follows.
const GAP: Duration = Duration::from_millis(250);

/// Of a finger or a pen.
struct Tap {
    at: Pos2,
    time: Instant,
    over: Over,
    /// The window got the keys with it, so a field in it isn't a new one.
    raised: bool,
}

#[derive(Default)]
pub struct Typing {
    field: Option<Field>,
    tapped: Option<Tap>,
    /// Something was clicked, so the cursor may be somewhere else.
    pub clicked: bool,
    /// The keyboard came up for a field, and goes away with it.
    shown: bool,
    hide_at: Option<Instant>,
}

impl Desktop {
    pub(super) fn field(&self) -> Option<Field> {
        if !self.shell.takes_keys(&self.server) {
            return self.server.text_field();
        }
        let ime = self.shell.output.ime?;
        let focused = self.shell.ctx.memory(|it| it.focused())?;
        Some(Field {
            id: focused.value(),
            input_type: match ime.purpose {
                IMEPurpose::Normal | IMEPurpose::Terminal => input_type::TEXT,
                IMEPurpose::Password => input_type::PASSWORD,
            },
            // `read_response` would take away the focus after a click elsewhere.
            area: self
                .shell
                .ctx
                .viewport(|it| Some(it.prev_pass.widgets.get(focused)?.rect))?,
        })
    }

    /// A finger or a pen was lifted from what it pressed.
    pub(super) fn tapped(&mut self, over: Over) {
        self.typing.tapped = self.tap.take().map(|(at, focus)| Tap {
            at,
            time: Instant::now(),
            over,
            raised: focus != self.server.focus,
        });
    }

    /// Bring up Android's keyboard when a finger taps a text field, and put it away again. Returns
    /// when to call this next, if nothing else happens.
    pub(super) fn poll_keyboard(&mut self) -> Option<Instant> {
        let field = self.field();
        let ours = self.shell.takes_keys(&self.server);
        let terminal = ours && self.shell.in_terminal();
        let cursor = self.ime_cursor(field);
        let old_cursor = self.ime_cursor(self.typing.field);
        let typing = &mut self.typing;
        let old = std::mem::replace(&mut typing.field, field);
        let kind = |it: Option<Field>| it.map(|it| (it.id, it.input_type));
        let moved = std::mem::take(&mut typing.clicked) || kind(old) != kind(field);
        if old_cursor != cursor {
            external_display::set_ime_cursor(&self.android_app, cursor.0, cursor.1);
        }
        if moved {
            let input_type = field.map_or(input_type::TEXT, |it| it.input_type);
            external_display::set_input_type(&self.android_app, input_type);
        }
        typing
            .tapped
            .take_if(|it| it.time.elapsed() > ANSWER || (it.over == Over::Client) == ours);
        let mut look_at = None;
        if let (Some(field), Some(tap)) = (field, &typing.tapped) {
            // One that a menu opened, for example. A terminal always is one.
            let is_new = old.map(|it| it.id) != Some(field.id) && !terminal && !tap.raised;
            // Not all apps tell where they moved the text cursor, but the mouse has another one over
            // text.
            let text = Cursor::Icon(CursorIcon::Text);
            let on_text = self.server.seat.cursor == text && tap.time.elapsed() >= CURSOR;
            look_at = Some(tap.time + CURSOR).filter(|it| *it > Instant::now());
            if is_new || field.area.contains(tap.at) || on_text {
                typing.tapped = None;
                typing.shown = true;
                external_display::show_keyboard(&self.android_app);
            }
        }
        if field.is_some() || !typing.shown {
            typing.hide_at = None;
        } else if *typing.hide_at.get_or_insert_with(|| Instant::now() + GAP) <= Instant::now() {
            typing.shown = false;
            typing.hide_at = None;
            external_display::hide_keyboard(&self.android_app);
        }
        [typing.hide_at, look_at].into_iter().flatten().min()
    }

    /// The Android keyboard now covers the bottom of the phone's screen by this many pixels, and by
    /// `end` once it came to rest. Only a low toolbar resizes the desktop, see `Shell::pan`.
    pub fn set_keyboard_inset(&mut self, covered: i32, end: i32) {
        if end > 0 {
            self.typing.shown |= self.typing.field.is_some();
        } else if self.shell.keyboard > 0.0 || self.toolbar > 0 || self.trackpad {
            self.typing.shown = false;
        }
        let window = self.android_app.native_window();
        let Some(window) = window.filter(|_| !self.trackpad) else {
            return;
        };
        let toolbar = if end > window.height() / 5 { 0 } else { end };
        if std::mem::replace(&mut self.toolbar, toolbar) != toolbar {
            self.resize();
        }
        let screen = &self.server.screens[0];
        let covered = screen.height - (window.height() - covered);
        let covered = covered.max(0) as f32 / screen.scale;
        if self.shell.keyboard != covered {
            self.shell.keyboard = covered;
            self.shell.repaint();
            if self.has_pad() {
                // Out from behind it.
                self.move_by(Vec2::ZERO);
            }
        }
    }

    /// Where the text cursor is, in thousandths of the screen, for the Android IME's candidate
    /// window.
    fn ime_cursor(&self, field: Option<Field>) -> (i32, i32) {
        let Some(field) = field else {
            return (500, 350);
        };
        if self.trackpad || self.server.screens.len() != 1 {
            return (500, 350);
        }
        let rect = self.server.screens[0].rect();
        let at = field.area.center();
        let scale = |value: f32| ((value * 1000.0).round() as i32).clamp(0, 1000);
        (
            scale((at.x - rect.min.x) / rect.width()),
            scale((at.y - rect.min.y) / rect.height()),
        )
    }

    /// Android's input method edited the field: it removed `removed` before the cursor, wrote
    /// `text`, and shows `preedit` underlined with its cursor from `cursor_begin` to `cursor_end`
    /// bytes in it (-1 when hidden).
    pub fn ime_edit(
        &mut self,
        removed: &str,
        text: &str,
        preedit: &str,
        cursor_begin: i32,
        cursor_end: i32,
    ) {
        self.used();
        self.user_came(true);
        if self.shell.takes_keys(&self.server) {
            self.ime_edit_ours(removed, text, preedit, cursor_begin, cursor_end);
        } else if !self
            .server
            .edit_text(removed, text, preedit, cursor_begin, cursor_end)
        {
            // The app has no text-input: it hears keys, and shows no preedit.
            self.server.type_text_fallback(removed, text);
        }
    }

    /// Our own apps take egui's text and IME events; the Terminal converts text to its bytes.
    fn ime_edit_ours(
        &mut self,
        removed: &str,
        text: &str,
        preedit: &str,
        cursor_begin: i32,
        cursor_end: i32,
    ) {
        let removed = removed.chars().count();
        if removed > 0 || !text.is_empty() {
            self.shell.events.push(Event::Ime(ImeEvent::Preedit {
                text: String::new(),
                active_range_chars: None,
            }));
        }
        for _ in 0..removed {
            self.key(BACKSPACE, true);
            self.key(BACKSPACE, false);
        }
        if !text.is_empty() {
            self.shell.events.push(Event::Text(text.to_string()));
        }
        if preedit.is_empty() {
            if removed == 0 && text.is_empty() {
                self.shell.events.push(Event::Ime(ImeEvent::Preedit {
                    text: String::new(),
                    active_range_chars: None,
                }));
            }
        } else {
            let range = if cursor_begin < 0 || cursor_end < 0 {
                None
            } else {
                let start = char_index(preedit, cursor_begin);
                let end = char_index(preedit, cursor_end).max(start);
                Some(start..end)
            };
            self.shell.events.push(Event::Ime(ImeEvent::Preedit {
                text: preedit.to_string(),
                active_range_chars: range,
            }));
        }
    }

    /// See `AppUserEvent::Copied`.
    pub fn copied(&mut self, types: Option<String>, secret: bool) {
        let old = self.server.data.selection.as_ref();
        // Android forgets it after an hour, but what we have can still be pasted.
        let is_theirs = match old {
            Some(Selection::Android(_)) => true,
            Some(Selection::Ours(content)) => content.secret,
            _ => false,
        };
        if types.is_none() && !is_theirs {
            return;
        }
        let selection = types.map(|types| {
            let (app, ctx) = (self.android_app.clone(), self.shell.ctx.clone());
            Selection::Android(Arc::new(AndroidClip::new(app, ctx, &types, secret)))
        });
        self.server.put(selection);
    }

    /// See `AppUserEvent::Known`.
    pub fn known(&mut self, selection: &Selection, content: Arc<Content>) {
        self.server.keep(selection, content.clone());
        if !self.server.is_guest {
            self.shell.shared.history.add(content);
            self.shell.repaint();
        }
    }

    /// What our own apps want to copy, paste or open.
    pub(super) fn run_commands(&mut self) {
        for keys in std::mem::take(&mut self.shell.presses) {
            let named = self.server.seat.keyboard.named(&keys);
            if let Some(named) = named.filter(|_| self.may_press(&keys)) {
                self.press_keys(&named);
            }
        }
        for command in std::mem::take(&mut self.shell.output.commands) {
            match command {
                OutputCommand::CopyText(text) => {
                    self.server.select(Some(text.into()));
                }
                OutputCommand::TextSelectionSettled(text) => {
                    self.server.select_primary(Some(text.into()));
                }
                OutputCommand::OpenUrl(_) | OutputCommand::CopyImage(_) => {}
            }
        }
    }

    /// Paste what was copied into our own app that has the keys.
    pub(super) fn paste(&self) {
        fetch(&self.server.data.selection, None);
    }

    /// Paste the selected text at the pointer.
    pub(super) fn paste_primary(&self) {
        fetch(&self.server.data.primary, Some(self.server.seat.pointer));
    }

    pub fn pasted(&mut self, text: String, at: Option<Pos2>) {
        self.shell.events.push(match at {
            Some(pos) => Event::MiddleClickPaste { pos, text },
            None => Event::Paste(text),
        });
    }
}

/// Type `text` in place of what is `removed` before the cursor. Returns the characters that nothing
/// types.
pub(super) fn write(hands: &mut impl Hands, removed: &str, text: &str) -> String {
    let keyboard = &hands.server().seat.keyboard;
    let keys: Vec<_> = text.chars().map(|it| (it, keyboard.keys_for(it))).collect();
    // Keys work everywhere, but not all characters have one. Not some of them each way: apps
    // don't keep the order between the two.
    let by_keys = keys.iter().all(|(_, keys)| keys.is_some());
    if !by_keys && hands.ours().is_some() {
        for _ in removed.chars() {
            hands.press_keys(&[BACKSPACE]);
        }
        for (char, keys) in keys {
            if let Some(keys) = keys {
                hands.press_keys(&keys);
            } else if let Some(events) = hands.ours() {
                events.push(Event::Text(char.into()));
            }
        }
        return String::new();
    }
    if !by_keys {
        if hands.server().write_text(removed, text) {
            return String::new();
        }
        // No text-input: keys, with a temporary keymap for characters the layout lacks.
        return hands.server().type_text_fallback(removed, text);
    }
    for _ in removed.chars() {
        hands.press_keys(&[BACKSPACE]);
    }
    for (_, keys) in keys {
        if let Some(keys) = keys {
            hands.press_keys(&keys);
        }
    }
    String::new()
}

/// The character index in `text` at its byte offset `bytes`.
fn char_index(text: &str, bytes: i32) -> usize {
    let mut at = (bytes.max(0) as usize).min(text.len());
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    text[..at].chars().count()
}

/// Read the text without waiting for the app that has it.
fn fetch(selection: &Option<Selection>, at: Option<Pos2>) {
    let Some(selection) = selection else { return };
    if let Some(text) = selection.text_type() {
        selection.read(text, MAX_TEXT, move |content| {
            let text = String::from_utf8_lossy(&content).into_owned();
            send_event(AppUserEvent::Paste { text, at });
        });
    }
}
