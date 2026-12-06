//! Text input (`zwp_text_input_v3`) and input methods (`zwp_input_method_v2`).
//!
//! Tessera itself acts as an input method, as GNOME does with IBus, so apps that
//! support text input (GTK, Qt, Chromium with `--enable-wayland-ime`) enable it on
//! their text fields, which tells what kind of text a field wants
//! ([`Tessera::text_input`]), and take text from it ([`Tessera::commit_text`],
//! [`Tessera::set_preedit`]). Input method clients, such as fcitx5, can run too.

use std::ops::Range;

use smithay::{
    desktop::{PopupKind, PopupManager},
    reexports::{
        wayland_protocols::wp::text_input::zv3::server::zwp_text_input_v3::{
            ContentHint, ContentPurpose,
        },
        wayland_server::protocol::wl_surface::WlSurface,
    },
    utils::{Logical, Rectangle},
    wayland::{
        input_method::{InputMethodHandler, PopupSurface},
        text_input::{TextInputActivation, TextInputSeat},
    },
};

use crate::{InputError, Tessera, WindowId};

/// A text field that takes text from the input method: one the focused client enabled
/// text input on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextInputInfo {
    /// The window with the text field.
    pub window: Option<WindowId>,
    /// What the text is, such as a password, an email address or a number, as the
    /// client said when it enabled text input (`Normal` if it didn't).
    pub purpose: ContentPurpose,
    /// How the text should be handled, such as hiding it or not completing it.
    pub hint: ContentHint,
}

impl Tessera {
    /// The text field that takes text from the input method now, if any: text input
    /// follows keyboard focus, and clients enable it while a text field has focus.
    pub fn text_input(&self) -> Option<TextInputInfo> {
        let mut surface = None;
        (self.seat.text_input()).with_active_text_input(|_, s| surface = Some(s.clone()));
        let surface = surface?;
        let (hint, purpose) = self
            .text_input_content
            .unwrap_or((ContentHint::empty(), ContentPurpose::Normal));
        Some(TextInputInfo {
            window: self.window_of_surface(&surface),
            purpose,
            hint,
        })
    }

    /// Inserts text into the active text field ([`Tessera::text_input`]) as an input
    /// method does when the user picks a word (`commit_string`), replacing the
    /// preedit text, if any.
    pub fn commit_text(&mut self, text: &str) -> Result<(), InputError> {
        self.send_to_text_input(|text_input| text_input.commit_string(Some(text.to_owned())))
    }

    /// Shows text being composed in the active text field ([`Tessera::text_input`]),
    /// as an input method does before the user picks a word (`preedit_string`), with
    /// a cursor or selection as a byte range of it. Empty text removes it.
    pub fn set_preedit(
        &mut self,
        text: &str,
        cursor: Option<Range<usize>>,
    ) -> Result<(), InputError> {
        let (begin, end) =
            cursor.map_or((-1, -1), |cursor| (cursor.start as i32, cursor.end as i32));
        let text = (!text.is_empty()).then(|| text.to_owned());
        self.send_to_text_input(|text_input| text_input.preedit_string(text.clone(), begin, end))
    }

    /// Sends events to the active text input and applies them (`done`).
    fn send_to_text_input(
        &mut self,
        send: impl Fn(
            &smithay::reexports::wayland_protocols::wp::text_input::zv3::server::zwp_text_input_v3::ZwpTextInputV3,
        ),
    ) -> Result<(), InputError> {
        let handle = self.seat.text_input();
        let mut sent = false;
        handle.with_active_text_input(|text_input, _| {
            send(text_input);
            sent = true;
        });
        if !sent {
            return Err(InputError::NoTextInput);
        }
        handle.done(false);
        Ok(())
    }
}

impl TextInputActivation for Tessera {
    fn activated(&mut self, content_type: Option<(ContentHint, ContentPurpose)>) {
        self.text_input_content = content_type;
    }

    fn deactivated(&mut self) {
        self.text_input_content = None;
    }
}

/// Popups of input method clients, such as lists of candidate words, shown next to
/// the text field.
impl InputMethodHandler for Tessera {
    fn new_popup(&mut self, surface: PopupSurface) {
        let _ = self.popups.track_popup(PopupKind::from(surface));
    }

    fn dismiss_popup(&mut self, surface: PopupSurface) {
        if let Some(parent) = surface.get_parent().map(|parent| parent.surface.clone()) {
            let _ = PopupManager::dismiss_popup(&parent, &PopupKind::from(surface));
        }
    }

    fn popup_repositioned(&mut self, _surface: PopupSurface) {}

    fn parent_geometry(&self, parent: &WlSurface) -> Rectangle<i32, Logical> {
        self.window_of_surface(parent)
            .and_then(|id| self.window(id))
            .map(|window| window.geometry())
            .unwrap_or_default()
    }
}
