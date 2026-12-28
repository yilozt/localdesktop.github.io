//! `zwp_input_method_v2` and virtual keyboards: Linux input methods such as IBus.

use egui::{emath::TSTransform, pos2, vec2, Pos2, Rect};
use wayland_protocols_misc::{
    zwp_input_method_v2::server::{
        zwp_input_method_keyboard_grab_v2::{self, ZwpInputMethodKeyboardGrabV2},
        zwp_input_method_manager_v2::{self, ZwpInputMethodManagerV2},
        zwp_input_method_v2::{self, ZwpInputMethodV2},
        zwp_input_popup_surface_v2::{self, ZwpInputPopupSurfaceV2},
    },
    zwp_virtual_keyboard_v1::server::{
        zwp_virtual_keyboard_manager_v1::{self, ZwpVirtualKeyboardManagerV1},
        zwp_virtual_keyboard_v1::{self, ZwpVirtualKeyboardV1},
    },
};
use wayland_server::{
    backend::{ClientId, ObjectId},
    protocol::{wl_keyboard::KeyState, wl_surface::WlSurface},
    Client, DataInit, Dispatch, DisplayHandle, Resource,
};

use super::{surface::Role, Screen, Server};

#[derive(Default)]
pub struct InputMethodState {
    method: Option<InputMethod>,
}

impl InputMethodState {
    pub(super) fn grab(&self) -> Option<&ZwpInputMethodKeyboardGrabV2> {
        self.method.as_ref()?.grab.as_ref()
    }
}

struct InputMethod {
    object: ZwpInputMethodV2,
    /// The text input of the focused app that is enabled, while it is active.
    active: Option<ObjectId>,
    pending: Pending,
    grab: Option<ZwpInputMethodKeyboardGrabV2>,
    popups: Vec<InputPopup>,
}

#[derive(Default)]
struct Pending {
    commit: Option<String>,
    preedit: Option<(String, i32, i32)>,
    delete: Option<(u32, u32)>,
}

struct InputPopup {
    object: ZwpInputPopupSurfaceV2,
    surface: WlSurface,
    /// Where it is on the screen, in points.
    rect: Rect,
    /// The last text input rectangle we told it, relative to itself.
    told: Option<Rect>,
}

impl Server {
    fn focused_text_id(&self) -> Option<ObjectId> {
        let focus = self.seat.keyboard_focus.as_ref()?.id();
        let mut inputs = self.text.all.iter();
        inputs
            .find(|it| it.current.enabled && it.input.id().same_client_as(&focus))
            .map(|it| it.input.id())
    }

    fn send_input_state(&self, id: &ObjectId, im: &ZwpInputMethodV2) {
        let Some(input) = self.text.all.iter().find(|it| it.input.id() == *id) else {
            return;
        };
        let state = &input.current;
        if let Some((text, cursor, anchor)) = &state.surrounding {
            let cursor = (*cursor).max(0) as u32;
            let anchor = (*anchor).max(0) as u32;
            im.surrounding_text(text.clone(), cursor, anchor);
        }
        im.text_change_cause(state.cause.clone());
        if let Some((hint, purpose)) = &state.content {
            im.content_type(hint.clone(), purpose.clone());
        }
    }

    /// Keep the input method in step with the focused text input.
    pub(super) fn refresh_input_method(&mut self) {
        let wanted = self.focused_text_id();
        let Some(mut im) = self.input_method.method.take() else {
            return;
        };
        if im.active == wanted {
            if let Some(id) = &wanted {
                self.send_input_state(id, &im.object);
                im.object.done();
            }
            self.input_method.method = Some(im);
            return;
        }
        if let Some(old) = im.active.take() {
            im.object.deactivate();
            self.send_input_state(&old, &im.object);
            im.object.done();
        }
        if let Some(new) = wanted {
            im.object.activate();
            self.send_input_state(&new, &im.object);
            im.object.done();
            im.active = Some(new);
        }
        self.input_method.method = Some(im);
    }

    fn apply_input_method_commit(&mut self, id: &ObjectId, pending: Pending) {
        let input = self
            .text
            .all
            .iter()
            .find(|it| it.input.id() == *id && it.current.enabled);
        let Some(input) = input else {
            return;
        };
        let (preedit, begin, end) = pending.preedit.unwrap_or_else(|| (String::new(), 0, 0));
        input.input.preedit_string(Some(preedit), begin, end);
        if let Some(commit) = pending.commit.filter(|it| !it.is_empty()) {
            input.input.commit_string(Some(commit));
        }
        if let Some((before, after)) = pending.delete {
            if before > 0 || after > 0 {
                input.input.delete_surrounding_text(before, after);
            }
        }
        input.input.done(input.commits);
    }

    pub(super) fn forget_input_popup(&mut self, surface: &WlSurface) {
        let Some(im) = &mut self.input_method.method else {
            return;
        };
        let before = im.popups.len();
        im.popups.retain(|it| it.surface != *surface);
        if im.popups.len() != before {
            self.stale_layout = true;
        }
    }

    /// Put the input method's popups near the text cursor.
    pub fn layout_input_popups(&mut self) {
        let Some(mut im) = self.input_method.method.take() else {
            return;
        };
        let mut changed = None;
        let active = im.active.clone();
        let focus = self.seat.keyboard_focus.clone();
        if let (Some(active), Some(focus)) = (active, focus) {
            let input = self.text.all.iter().find(|it| it.input.id() == active);
            let place = self.to_screen(&focus);
            if let (Some(input), Some(to_screen)) = (input, place) {
                let cursor = input.current.cursor;
                let cursor = if cursor != Rect::ZERO {
                    to_screen * cursor
                } else {
                    // A text input that doesn't tell us: keep it at the pointer.
                    Rect::from_min_size(self.seat.pointer, vec2(1.0, 1.0))
                };
                let window = self.window_of_surface(&focus);
                let screen = window
                    .and_then(|id| self.find(id))
                    .map_or(0, |it| it.screen);
                let bounds = self.screen(screen).rect();
                for popup in &mut im.popups {
                    let size = self
                        .surfaces
                        .get(&popup.surface.id())
                        .map_or(egui::Vec2::ZERO, |it| it.size);
                    if size.x <= 0.0 || size.y <= 0.0 {
                        continue;
                    }
                    let mut at = pos2(cursor.left(), cursor.bottom() + 4.0);
                    if at.y + size.y > bounds.bottom() {
                        at.y = (cursor.top() - size.y - 4.0).max(bounds.top());
                    }
                    at.x =
                        at.x.clamp(bounds.left(), (bounds.right() - size.x).max(bounds.left()));
                    at.y =
                        at.y.clamp(bounds.top(), (bounds.bottom() - size.y).max(bounds.top()));
                    let rect = Rect::from_min_size(at, size);
                    if popup.rect != rect {
                        popup.rect = rect;
                        changed = window;
                    }
                    let relative = Rect::from_min_size(cursor.min - at.to_vec2(), cursor.size());
                    if popup.told != Some(relative) {
                        popup.object.text_input_rectangle(
                            relative.min.x as i32,
                            relative.min.y as i32,
                            relative.width() as i32,
                            relative.height() as i32,
                        );
                        popup.told = Some(relative);
                    }
                }
            }
        }
        self.input_method.method = Some(im);
        if let Some(window) = changed {
            self.mark_stale(Some(window));
        }
    }

    /// The input method's popups, while it is active and has pixels to show.
    pub fn input_popups(&self) -> impl Iterator<Item = (&WlSurface, Rect, &Screen)> + '_ {
        let screen = self.focused_window().map(|it| self.screen(it.screen));
        let method = self.input_method.method.as_ref();
        let method = method.filter(|it| it.active.is_some());
        let popups = method.into_iter().flat_map(|it| it.popups.iter());
        popups.filter_map(move |popup| {
            let screen = screen?;
            let state = self.surfaces.get(&popup.surface.id())?;
            state
                .has_pixels()
                .then_some((&popup.surface, popup.rect, screen))
        })
    }

    /// The input method popup under a point, if one is visible.
    pub fn input_popup_at(&self, at: Pos2) -> Option<(WlSurface, TSTransform)> {
        let method = self.input_method.method.as_ref()?;
        if method.active.is_none() {
            return None;
        }
        method.popups.iter().rev().find_map(|popup| {
            let state = self.surfaces.get(&popup.surface.id())?;
            (state.has_pixels() && popup.rect.contains(at)).then(|| {
                let place = TSTransform::from_translation(popup.rect.min.to_vec2());
                (popup.surface.clone(), place)
            })
        })
    }
}

impl Dispatch<ZwpInputMethodManagerV2, ()> for Server {
    fn request(
        server: &mut Self,
        _: &Client,
        _: &ZwpInputMethodManagerV2,
        request: zwp_input_method_manager_v2::Request,
        _: &(),
        _: &DisplayHandle,
        init: &mut DataInit<'_, Self>,
    ) {
        if let zwp_input_method_manager_v2::Request::GetInputMethod {
            seat: _,
            input_method,
        } = request
        {
            let method = init.init(input_method, ());
            if server.input_method.method.is_some() {
                method.unavailable();
            } else {
                server.input_method.method = Some(InputMethod {
                    object: method,
                    active: None,
                    pending: Pending::default(),
                    grab: None,
                    popups: Vec::new(),
                });
                server.refresh_input_method();
            }
        }
    }
}

impl Dispatch<ZwpInputMethodV2, ()> for Server {
    fn request(
        server: &mut Self,
        _: &Client,
        input: &ZwpInputMethodV2,
        request: zwp_input_method_v2::Request,
        _: &(),
        _: &DisplayHandle,
        init: &mut DataInit<'_, Self>,
    ) {
        let Some(mut im) = server.input_method.method.take() else {
            match request {
                zwp_input_method_v2::Request::GetInputPopupSurface { id, .. } => {
                    init.init(id, ());
                }
                zwp_input_method_v2::Request::GrabKeyboard { keyboard } => {
                    init.init(keyboard, ());
                }
                _ => {}
            }
            return;
        };
        if im.object.id() != input.id() {
            server.input_method.method = Some(im);
            match request {
                zwp_input_method_v2::Request::GetInputPopupSurface { id, .. } => {
                    init.init(id, ());
                }
                zwp_input_method_v2::Request::GrabKeyboard { keyboard } => {
                    init.init(keyboard, ());
                }
                _ => {}
            }
            return;
        }
        let mut commit = None;
        match request {
            zwp_input_method_v2::Request::CommitString { text } => {
                im.pending.commit = Some(text);
            }
            zwp_input_method_v2::Request::SetPreeditString {
                text,
                cursor_begin,
                cursor_end,
            } => {
                im.pending.preedit = Some((text, cursor_begin, cursor_end));
            }
            zwp_input_method_v2::Request::DeleteSurroundingText {
                before_length,
                after_length,
            } => {
                im.pending.delete = Some((before_length, after_length));
            }
            zwp_input_method_v2::Request::Commit { serial: _ } => {
                let pending = std::mem::take(&mut im.pending);
                commit = Some((im.active.clone(), pending));
            }
            zwp_input_method_v2::Request::GetInputPopupSurface { id, surface } => {
                let popup = init.init(id, ());
                if server.set_role(&surface, Role::InputPopup) {
                    im.popups.push(InputPopup {
                        object: popup,
                        surface,
                        rect: Rect::ZERO,
                        told: None,
                    });
                    server.stale_layout = true;
                }
            }
            zwp_input_method_v2::Request::GrabKeyboard { keyboard } => {
                let grab = init.init(keyboard, ());
                if im.grab.is_none() {
                    im.grab = Some(grab.clone());
                    let serial = server.serial();
                    server.tell_grab(&grab, serial);
                }
            }
            zwp_input_method_v2::Request::Destroy => {}
            _ => {}
        }
        server.input_method.method = Some(im);
        if let Some((Some(id), pending)) = commit {
            server.apply_input_method_commit(&id, pending);
        }
    }

    fn destroyed(server: &mut Self, _: ClientId, input: &ZwpInputMethodV2, _: &()) {
        let ours = server
            .input_method
            .method
            .as_ref()
            .is_some_and(|it| it.object.id() == input.id());
        if !ours {
            return;
        }
        let Some(im) = server.input_method.method.take() else {
            return;
        };
        for popup in &im.popups {
            server.end_role(&popup.surface);
        }
        server.stale_layout = true;
        if im.grab.is_some() {
            server.send_modifiers();
        }
    }
}

impl Dispatch<ZwpInputMethodKeyboardGrabV2, ()> for Server {
    fn request(
        _server: &mut Self,
        _: &Client,
        _: &ZwpInputMethodKeyboardGrabV2,
        _request: zwp_input_method_keyboard_grab_v2::Request,
        _: &(),
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
    }

    fn destroyed(server: &mut Self, _: ClientId, grab: &ZwpInputMethodKeyboardGrabV2, _: &()) {
        let mut released = false;
        if let Some(im) = &mut server.input_method.method {
            if im.grab.as_ref().is_some_and(|it| it.id() == grab.id()) {
                im.grab = None;
                released = true;
            }
        }
        if released {
            server.send_modifiers();
        }
    }
}

impl Dispatch<ZwpInputPopupSurfaceV2, ()> for Server {
    fn request(
        _server: &mut Self,
        _: &Client,
        _: &ZwpInputPopupSurfaceV2,
        _request: zwp_input_popup_surface_v2::Request,
        _: &(),
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
    }

    fn destroyed(server: &mut Self, _: ClientId, popup: &ZwpInputPopupSurfaceV2, _: &()) {
        let Some(im) = &mut server.input_method.method else {
            return;
        };
        let Some(index) = im.popups.iter().position(|it| it.object.id() == popup.id()) else {
            return;
        };
        let removed = im.popups.remove(index);
        server.end_role(&removed.surface);
        server.stale_layout = true;
    }
}

impl Dispatch<ZwpVirtualKeyboardManagerV1, ()> for Server {
    fn request(
        _server: &mut Self,
        _: &Client,
        _: &ZwpVirtualKeyboardManagerV1,
        request: zwp_virtual_keyboard_manager_v1::Request,
        _: &(),
        _: &DisplayHandle,
        init: &mut DataInit<'_, Self>,
    ) {
        if let zwp_virtual_keyboard_manager_v1::Request::CreateVirtualKeyboard { seat: _, id } =
            request
        {
            init.init(id, ());
        }
    }
}

impl Dispatch<ZwpVirtualKeyboardV1, ()> for Server {
    fn request(
        server: &mut Self,
        _: &Client,
        _: &ZwpVirtualKeyboardV1,
        request: zwp_virtual_keyboard_v1::Request,
        _: &(),
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
        match request {
            zwp_virtual_keyboard_v1::Request::Keymap { .. } => {}
            zwp_virtual_keyboard_v1::Request::Key { time, key, state } => {
                let state = match state {
                    0 => KeyState::Released,
                    _ => KeyState::Pressed,
                };
                server.send_virtual_key(time, key, state);
            }
            zwp_virtual_keyboard_v1::Request::Modifiers {
                mods_depressed,
                mods_latched,
                mods_locked,
                group,
            } => {
                server.send_virtual_modifiers(mods_depressed, mods_latched, mods_locked, group);
            }
            zwp_virtual_keyboard_v1::Request::Destroy => {}
            _ => {}
        }
    }
}
