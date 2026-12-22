//! Compatibility for Smithay 0.7's IME serial mismatch behavior.
//! A cursor-rectangle commit can advance the IME serial while Mozc is
//! converting a key. Smithay sends text-input done(0) in that case and foot
//! ignores the committed text. Track the server's done sequence and only
//! accept an older serial from the current activation, not a previous app.
use std::collections::HashMap;

use smithay::{
    reexports::wayland_server::{
        backend::{ClientId, ObjectId},
        protocol::wl_surface::WlSurface,
    },
    wayland::text_input::TextInputSeat,
};

use crate::ViWm;

#[derive(Default)]
pub(crate) struct ImeSerial {
    pub live: bool,
    done: u32,
    activation: Option<u32>,
    focus: Option<WlSurface>,
    pub(crate) clients: HashMap<ClientId, usize>,
    pub(crate) pending_enable: HashMap<ObjectId, bool>,
    pub(crate) batch: ImeBatch,
}

#[derive(Default)]
pub(crate) struct ImeBatch {
    pub(crate) preedit: Option<(String, i32, i32)>,
    pub(crate) commit: Option<String>,
    pub(crate) delete: Option<(u32, u32)>,
}

impl ImeSerial {
    pub(crate) fn started(&mut self, focus: Option<WlSurface>) {
        self.live = true;
        self.done = 0;
        self.activation = None;
        self.focus = focus;
        self.batch = ImeBatch::default();
    }

    pub(crate) fn stopped(&mut self) {
        self.live = false;
        self.invalidate();
        self.pending_enable.clear();
    }

    pub(crate) fn invalidate(&mut self) {
        self.activation = None;
        self.batch = ImeBatch::default();
    }

    pub(crate) fn advance(&mut self) {
        if self.live {
            self.done = self.done.wrapping_add(1);
        }
    }

    // Smithay 0.7 sends deactivate/done on both keyboard leave and enter.
    // SeatHandler notifies enter but does not notify a transition to None.
    pub(crate) fn entered(&mut self, focus: &WlSurface) {
        if self.focus.is_some() {
            self.advance();
        }
        self.advance();
        self.focus = Some(focus.clone());
        self.invalidate();
    }

    pub(crate) fn sync_focus(&mut self, focus: Option<WlSurface>) {
        if self.focus != focus {
            if self.focus.is_some() {
                self.advance();
            }
            if focus.is_some() {
                self.advance();
            }
            self.focus = focus;
            self.invalidate();
        }
    }

    pub(crate) fn text_commit(&mut self, enabled: Option<bool>, active: bool) {
        match enabled {
            Some(true) => {
                self.advance();
                self.activation = Some(self.done);
                self.batch = ImeBatch::default();
            }
            Some(false) => {
                self.advance();
                self.invalidate();
            }
            None if active => self.advance(),
            None => {}
        }
    }

    pub(crate) fn accepts(&self, serial: u32) -> bool {
        self.live
            && self
                .activation
                .is_some_and(|start| serial.wrapping_sub(start) <= self.done.wrapping_sub(start))
    }
}

impl ViWm {
    pub(crate) fn sync_ime_focus(&mut self) {
        if self.ime_enabled {
            let focus = self
                .seat
                .get_keyboard()
                .and_then(|keyboard| keyboard.current_focus());
            self.ime_serial.sync_focus(focus);
        }
    }

    pub(crate) fn active_text_input_id(&self) -> Option<ObjectId> {
        use smithay::reexports::wayland_server::Resource;
        let mut id = None;
        self.seat
            .text_input()
            .with_active_text_input(|input, _| id = Some(input.id()));
        id
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn older_cursor_serial_is_accepted_only_inside_the_current_activation() {
        let mut state = ImeSerial::default();
        state.started(None);
        state.text_commit(Some(true), false);
        let first = state.done;
        state.text_commit(None, true);
        state.text_commit(None, true);
        assert!(state.accepts(first));
        assert!(state.accepts(state.done));
        assert!(!state.accepts(state.done + 1));
        state.text_commit(Some(false), true);
        assert!(!state.accepts(first));
        state.text_commit(Some(true), false);
        assert!(!state.accepts(first));
        assert!(state.accepts(state.done));
        state.invalidate();
        assert!(!state.accepts(state.done));
    }
}
