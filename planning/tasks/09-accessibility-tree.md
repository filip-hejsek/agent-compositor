# 09 Accessibility tree (spike)

## Goal

Find out whether the compositor can give the agent each window's accessibility tree
(AT-SPI), so it can find controls by role and name instead of pixels, and click them
reliably. This is research first: the outcome is a write-up and, if it works, a
prototype tool. The model isn't trained on such a tool, so its description has to
carry the explanation.

Timebox it. If it doesn't work reliably for GTK and Chromium, record why in
DECISIONS.md (rejected, with reasons) and stop.

## Background

- AT-SPI2 runs over D-Bus: apps register on the accessibility bus (started by
  `at-spi-bus-launcher`, found through the session bus). Toolkits: GTK 3 (via ATK
  bridge), GTK 4, Qt (`QT_ACCESSIBILITY=1` sometimes needed), Chromium and Electron
  (`--force-renderer-accessibility`), Firefox.
- This container has no session bus (Chromium logs D-Bus errors). The compositor
  would start a private `dbus-daemon --session` (and the AT-SPI bus) and put
  `DBUS_SESSION_BUS_ADDRESS` (and `AT_SPI_BUS_ADDRESS` if needed) into
  `Tessera::command`'s environment. `dbus-daemon`, `dbus-broker` and
  `/usr/lib/at-spi-bus-launcher` are installed here; anything else missing needs
  Filip.
- Rust client: the `atspi` crate (on `zbus`). Async, fits the MCP server's tokio
  runtime.

## Questions to answer

1. Can every test app's tree be read? Which env vars or flags are needed?
2. Mapping windows to accessible objects: by PID (the D-Bus connection's credentials
   or the application's `Id`/process), then by the frame's name matching the window
   title. How reliable is that with several windows per process (Chromium)?
3. Coordinates: on Wayland, screen coordinates are meaningless, but
   `GetExtents(ATSPI_COORD_TYPE_WINDOW)` should be relative to the window. Relative
   to what exactly: the window geometry (without client-side shadows) or the
   surface? Compare with screenshots in GTK 3, GTK 4 and Chromium.
4. Size: how big are real trees (a browser page)? What filtering keeps them useful
   (only visible/showing objects, only interactive roles, depth limit), and how many
   tokens does a typical window cost?
5. Actions: can elements be activated through AT-SPI (`Action.DoAction`) instead of
   clicking? Is that more reliable, and does it bypass anything an agent shouldn't?

## Prototype (if the answers are good)

- `accessibility_tree` (`window_id`, optional filters): a compact text tree, one
  line per element, e.g. `button "Click me" [0, 69, 400, 32] focusable`, with
  bounds in screenshot pixels so they work with the input tools. `read_only_hint`.
- Maybe `click_element` by a path or ID from that tree, if extents prove unreliable
  or actions prove better.

## Deliverable

- Findings in DECISIONS.md (what works, what doesn't, chosen approach or
  rejection), and TODO.md updated with follow-ups.
- If prototyped: the tool, documented, with a smoke test.
