//! `zwp_text_input_v3`: the text fields of Linux apps, for Android's keyboard to write in.

use egui::{vec2, Rect};
use wayland_protocols::wp::text_input::zv3::server::{
    zwp_text_input_manager_v3::{self, ZwpTextInputManagerV3},
    zwp_text_input_v3::{self, ChangeCause, ContentHint, ContentPurpose, ZwpTextInputV3},
};
use wayland_server::{
    backend::ClientId, protocol::wl_surface::WlSurface, Client, DataInit, Dispatch, DisplayHandle,
    Resource, WEnum,
};

use super::{seat::of, surface::rect, Server};

/// The values of Android's `InputType`.
pub mod input_type {
    pub const TEXT: i32 = 0x1;
    pub const URL: i32 = 0x11;
    pub const EMAIL: i32 = 0x21;
    pub const PASSWORD: i32 = 0x81;
    /// Without suggestions, but still an ordinary text field so IMEs can compose CJK text.
    ///
    /// `TYPE_TEXT_VARIATION_VISIBLE_PASSWORD` (`0x90`) makes Gboard and other IMEs treat the
    /// field as a password and switch to Latin-only input with no composition.
    pub const PLAIN: i32 = 0x80001;
    pub const NUMBER: i32 = 0x3002;
    pub const PIN: i32 = 0x12;
    pub const PHONE: i32 = 0x3;
}

/// Where the user can write.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Field {
    /// Changes when the user goes to another field, or taps this one again.
    pub id: u64,
    /// One of `input_type`.
    pub input_type: i32,
    /// The field or, in a Linux app, the line around the cursor.
    pub area: Rect,
}

#[derive(Clone)]
pub(super) struct State {
    pub(super) enabled: bool,
    input_type: i32,
    pub(super) cursor: Rect,
    pub(super) content: Option<(ContentHint, ContentPurpose)>,
    pub(super) surrounding: Option<(String, i32, i32)>,
    pub(super) cause: ChangeCause,
}

pub(super) struct TextInput {
    pub(super) input: ZwpTextInputV3,
    pending: State,
    pub(super) current: State,
    /// It was enabled again since the last commit.
    asks: bool,
    /// The last cursor that wasn't empty.
    told: Rect,
    pub(super) commits: u32,
}

#[derive(Default)]
pub struct TextInputs {
    pub(super) all: Vec<TextInput>,
    /// How often a field was enabled.
    enabled: u64,
}

const DISABLED: State = State {
    enabled: false,
    input_type: input_type::TEXT,
    cursor: Rect::ZERO,
    content: None,
    surrounding: None,
    cause: ChangeCause::InputMethod,
};

impl Server {
    pub(super) fn leave_text(&mut self, surface: &WlSurface) {
        for text in &mut self.text.all {
            if text.input.id().same_client_as(&surface.id()) {
                text.input.leave(surface);
                text.pending = DISABLED;
                text.current = DISABLED;
            }
        }
        self.refresh_input_method();
    }

    pub(super) fn enter_text(&self, surface: &WlSurface) {
        let inputs = self.text.all.iter().map(|it| &it.input);
        inputs
            .filter(|it| it.id().same_client_as(&surface.id()))
            .for_each(|it| it.enter(surface));
    }

    fn text_input(&self) -> Option<&TextInput> {
        let focus = self.seat.keyboard_focus.as_ref()?.id();
        let mut inputs = self.text.all.iter();
        inputs.find(|it| it.current.enabled && it.input.id().same_client_as(&focus))
    }

    /// The text field of the Linux app that has the keys.
    pub fn text_field(&self) -> Option<Field> {
        let State {
            input_type, cursor, ..
        } = self.text_input()?.current;
        let focus = self.seat.keyboard_focus.as_ref()?;
        // Room for a finger next to the cursor, which is a thin line.
        let line = (self.to_screen(focus)? * cursor).expand2(vec2(40.0, 6.0));
        Some(Field {
            id: self.text.enabled,
            input_type,
            area: line,
        })
    }

    /// Edit the field that has the keys: remove `removed` before the cursor, write `text`, and
    /// show `preedit` underlined with its cursor from `cursor_begin` to `cursor_end` bytes in it
    /// (-1 hides it). Returns whether the app supports text input.
    pub fn edit_text(
        &self,
        removed: &str,
        text: &str,
        preedit: &str,
        cursor_begin: i32,
        cursor_end: i32,
    ) -> bool {
        let Some(TextInput { input, commits, .. }) = self.text_input() else {
            return false;
        };
        if !removed.is_empty() {
            input.delete_surrounding_text(removed.len() as u32, 0);
        }
        if !text.is_empty() {
            input.commit_string(Some(text.into()));
        }
        let (begin, end) = if preedit.is_empty() {
            (0, 0)
        } else {
            preedit_cursor(preedit, cursor_begin, cursor_end)
        };
        input.preedit_string(Some(preedit.into()), begin, end);
        input.done(*commits);
        true
    }

    /// Write in the field, in place of what is `removed` before its cursor. Returns whether there
    /// is one.
    pub fn write_text(&self, removed: &str, text: &str) -> bool {
        self.edit_text(removed, text, "", 0, 0)
    }
}

impl Dispatch<ZwpTextInputManagerV3, ()> for Server {
    fn request(
        server: &mut Self,
        _: &Client,
        _: &ZwpTextInputManagerV3,
        request: zwp_text_input_manager_v3::Request,
        _: &(),
        _: &DisplayHandle,
        init: &mut DataInit<'_, Self>,
    ) {
        if let zwp_text_input_manager_v3::Request::GetTextInput { id, .. } = request {
            let input = init.init(id, ());
            if let Some(focus) = &server.seat.keyboard_focus {
                of(std::slice::from_ref(&input), focus).for_each(|it| it.enter(focus));
            }
            server.text.all.push(TextInput {
                input,
                pending: DISABLED,
                current: DISABLED,
                asks: false,
                told: Rect::ZERO,
                commits: 0,
            });
        }
    }
}

impl Dispatch<ZwpTextInputV3, ()> for Server {
    fn request(
        server: &mut Self,
        _: &Client,
        input: &ZwpTextInputV3,
        request: zwp_text_input_v3::Request,
        _: &(),
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
        let TextInputs { all, enabled } = &mut server.text;
        let Some(text) = all.iter_mut().find(|it| it.input == *input) else {
            return;
        };
        let new = &mut text.pending;
        let committed = match request {
            zwp_text_input_v3::Request::Enable => {
                *new = DISABLED;
                new.enabled = true;
                text.asks = true;
                false
            }
            zwp_text_input_v3::Request::Disable => {
                *new = DISABLED;
                false
            }
            zwp_text_input_v3::Request::SetSurroundingText {
                text,
                cursor,
                anchor,
            } => {
                new.surrounding = Some((text, cursor, anchor));
                false
            }
            zwp_text_input_v3::Request::SetTextChangeCause {
                cause: WEnum::Value(cause),
            } => {
                new.cause = cause;
                false
            }
            zwp_text_input_v3::Request::SetContentType {
                hint: WEnum::Value(hint),
                purpose: WEnum::Value(purpose),
            } => {
                new.input_type = input_type(hint.clone(), purpose.clone());
                new.content = Some((hint, purpose));
                false
            }
            zwp_text_input_v3::Request::SetCursorRectangle {
                x,
                y,
                width,
                height,
            } => {
                new.cursor = rect(x, y, width, height);
                false
            }
            zwp_text_input_v3::Request::Commit => {
                text.commits = text.commits.wrapping_add(1);
                text.current = new.clone();
                *enabled += std::mem::take(&mut text.asks) as u64;
                // Until something is typed, Firefox tells none or that of the last field.
                let cursor = text.current.cursor;
                if cursor.height() > 0.0 && cursor != text.told {
                    text.told = cursor;
                    server.seat.pressed = None;
                }
                // The windows may have to move for it.
                server.stale_layout |= server.covered > 0.0;
                true
            }
            _ => false,
        };
        if committed {
            server.refresh_input_method();
        }
    }

    fn destroyed(server: &mut Self, _: ClientId, input: &ZwpTextInputV3, _: &()) {
        let before = server.text.all.len();
        server.text.all.retain(|it| it.input != *input);
        if server.text.all.len() != before {
            server.refresh_input_method();
        }
    }
}

fn preedit_cursor(text: &str, begin: i32, end: i32) -> (i32, i32) {
    if begin < 0 || end < 0 {
        return (-1, -1);
    }
    let clamp = |offset: i32| {
        let mut at = (offset as usize).min(text.len());
        while !text.is_char_boundary(at) {
            at -= 1;
        }
        at as i32
    };
    let (begin, end) = (clamp(begin), clamp(end));
    if begin <= end {
        (begin, end)
    } else {
        (end, begin)
    }
}

fn input_type(hint: ContentHint, purpose: ContentPurpose) -> i32 {
    match purpose {
        ContentPurpose::Password => input_type::PASSWORD,
        ContentPurpose::Pin => input_type::PIN,
        ContentPurpose::Digits | ContentPurpose::Number => input_type::NUMBER,
        ContentPurpose::Phone => input_type::PHONE,
        ContentPurpose::Url => input_type::URL,
        ContentPurpose::Email => input_type::EMAIL,
        ContentPurpose::Terminal => input_type::PLAIN,
        _ if hint.intersects(ContentHint::HiddenText | ContentHint::SensitiveData) => {
            input_type::PASSWORD
        }
        _ => input_type::TEXT,
    }
}
