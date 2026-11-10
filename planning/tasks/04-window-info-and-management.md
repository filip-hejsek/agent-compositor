# 04 Window info and management

## Goal

Tell the agent more about windows, and let it close and resize them:

1. `list_windows` gains `size`, `parent` and `has_popups`.
2. `screenshot` results start with a short text: the window and the image size.
3. New tools `close_window` and `resize_window`.
4. Two small cleanups from TODO.md: consistent PID types, and consistent errors
   when the compositor has stopped.

## 1. `list_windows` fields

Each entry becomes:

```jsonc
{ "id": 3, "title": "...", "app_id": "...", "pid": 1234,
  "size": [668, 458],     // what a screenshot would be now, in pixels
  "parent": 1,            // or null: the window this one is a dialog of
  "has_popups": false }   // a menu or other popup is open
```

- `size`: the screenshot bounds (window geometry plus popups, clipped to the
  output; `screenshot_bounds` in `src/screenshot.rs`) times the output scale. So it
  matches the next screenshot's size. Factor the bounds calculation so it can be used
  without rendering.
- `parent`: `ToplevelSurface::parent()` gives the parent's `wl_surface`; map it to a
  `WindowId` through `Tessera::windows`. Dialogs (file choosers, "save changes?")
  set it. `XdgShellHandler::parent_changed` exists if events are ever needed.
- `has_popups`: `PopupManager::popups_for_surface(toplevel).next().is_some()`.
- Add these to `WindowInfo` in the library (`src/state.rs`), not only to the MCP
  struct. Keep the doc comments on `WindowEntry`, since they become the output
  schema's descriptions.

## 2. Screenshot text

Before the image, add a text block like `Window 3, 668×458 pixels.` (Text before the
image is the computer use tool's advice.) The proposal also suggested reporting the
toplevel's offset inside the image; here it is always (0, 0), because popups are kept
right of and below the window geometry, so leave it out.

## 3. New tools

`close_window` (`window_id`):

- Sends `xdg_toplevel.close` (`ToplevelSurface::send_close`). The app decides: it may
  close, ask to save first (a new dialog window), or ignore it. The result says that:
  `Asked window 3 to close.`
- Don't kill processes; `start_app`'s PID is available if a kill tool is ever needed.
- Default annotations (destructive).

`resize_window` (`window_id`, `size`: `[width, height]` in screenshot pixels):

- Sends a configure with the new size: `toplevel.with_pending_state(|s| s.size =
  Some(...))` then `toplevel.send_pending_configure()` (or `send_configure`). Convert
  pixels to logical with the output scale.
- Clamp to the output size; anything larger is clipped from screenshots anyway.
  Reject sizes below 1.
- Apps may ignore the request or pick a different size (minimum sizes, fixed-size
  dialogs). The result says what was requested; the agent sees the outcome in the
  next screenshot, and the stale-screenshot check forces it to take one.
- Consider also unsetting `Maximized`/`Fullscreen` states if they are ever set;
  currently they never are.

Open question to record: should new windows start at the output size (configure
them maximized-like)? Today apps choose their own size, which is usually small and
fine. Don't change it in this task.

## 4. Cleanups

- PIDs: `start_app` returns `u32`, `list_windows` `Option<i32>`. Use `u32`
  everywhere (convert the credentials' `i32`).
- Stopped compositor: `start_app` reports it as a tool error, the other tools as a
  protocol error (`Server::run` returns `McpError`). Use protocol errors everywhere:
  the agent can't do anything about it, and the server is unusable.

## Testing

- GTK test app: add a menu item that opens a dialog (`gtk_dialog_new` with
  `gtk_window_set_transient_for`) and check `parent`; open the File menu and check
  `has_popups` and that `size` grows to include the menu.
- `close_window` on the GTK test app closes it (`WindowDestroyed` in the log, gone
  from `list_windows`); on a Chromium window too.
- `resize_window` on Chromium: next screenshot has the new size; a click before the
  new screenshot fails with the "resized" error.
- Extend `smoke_test.py` with these checks.

## Done when

- Fields, text, tools and cleanups are in, README.md's tool table is updated, and
  the two TODO.md items are removed.
