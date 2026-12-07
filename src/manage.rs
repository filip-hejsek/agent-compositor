//! Closing and resizing windows and dismissing their popups ([`Tessera::close_window`],
//! [`Tessera::resize_window`], [`Tessera::dismiss_popups`]).

use std::{error::Error, fmt};

use smithay::{
    desktop::{PopupKind, PopupManager},
    utils::{Logical, Size},
};

use crate::{Tessera, WindowId};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WindowError {
    NoSuchWindow(WindowId),
    /// A requested size is less than 1 pixel wide or high.
    TooSmall,
}

impl fmt::Display for WindowError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoSuchWindow(id) => write!(f, "no window with ID {id}"),
            Self::TooSmall => write!(f, "width and height must be at least 1"),
        }
    }
}

impl Error for WindowError {}

impl Tessera {
    /// Asks a window to close. The app decides what to do: close it, ask first (in
    /// a new window), or ignore the request.
    pub fn close_window(&mut self, id: WindowId) -> Result<(), WindowError> {
        let window = self.window(id).ok_or(WindowError::NoSuchWindow(id))?;
        window.toplevel().unwrap().send_close();
        Ok(())
    }

    /// Tells a window's popups (menus, tooltips, ...) that they were dismissed, as a
    /// compositor does when a click lands outside a grabbing popup, by sending
    /// `xdg_popup.popup_done` to each, topmost first. Returns how many were sent.
    ///
    /// The popups stay until the app destroys them, so screenshots and
    /// [`WindowInfo::has_popups`](crate::WindowInfo::has_popups) show whether it did.
    /// Input method popups are left alone: they belong to the input method.
    pub fn dismiss_popups(&mut self, id: WindowId) -> Result<usize, WindowError> {
        let window = self.window(id).ok_or(WindowError::NoSuchWindow(id))?;
        let surface = window.toplevel().unwrap().wl_surface();
        let mut dismissed = 0;
        // Children come before their parents, newest first
        for (popup, _) in PopupManager::popups_for_surface(surface) {
            if let PopupKind::Xdg(popup) = popup {
                popup.send_popup_done();
                dismissed += 1;
            }
        }
        Ok(dismissed)
    }

    /// Asks a window to change its size to `size`, in logical pixels, by sending a
    /// configure with it. The app may ignore the request or pick another size.
    pub fn resize_window(
        &mut self,
        id: WindowId,
        size: Size<i32, Logical>,
    ) -> Result<(), WindowError> {
        if size.w < 1 || size.h < 1 {
            return Err(WindowError::TooSmall);
        }
        let toplevel = self
            .window(id)
            .ok_or(WindowError::NoSuchWindow(id))?
            .toplevel()
            .unwrap()
            .clone();
        toplevel.with_pending_state(|state| state.size = Some(size));
        // Before the first commit, the size goes out with the initial configure
        if toplevel.is_initial_configure_sent() {
            toplevel.send_pending_configure();
        }
        Ok(())
    }
}
