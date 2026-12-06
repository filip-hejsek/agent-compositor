# End-to-end testing

Tools for driving the compositor through its MCP server with real apps. `cargo test`
has unit tests and a few protocol-level tests with a minimal Wayland client
(`tests/`); anything involving real apps is tested with these.

- `mcp_client.py`: a minimal MCP client over stdio (`Client(args=[...])` passes
  options to the compositor, `Client.call`, `call_all` for
  concurrent calls, `start_app`,
  `windows`, `wait_for_window`, `screenshot`, and `save_image` for images in any result). Apps started with `start_app` run in this
  directory.
- `smoke_test.py`: checks `start_app`, `zoom`, `preview_windows`, the window tools, the
  input tools, `run_actions`, the clipboard and primary selection, file dialogs through the portal, the event notes in results, and scale 2
  and a large output with scaled-down screenshots against both test apps. Run it after any
  change to input or rendering.
- `gtk-test-app.c`: a GTK 3 window (menu bar whose File → Dialog opens a dialog,
  entry, button, scrolled list of a fixed height, so that the wheel step doesn't
  depend on the fonts; F3 opens a file chooser) that
  prints what it receives as `APP ...` lines into the compositor log.
- `test-page.html`, opened by `chromium.sh`: a Chromium app window (entry, button,
  `<select>`, scrolled list, a button that changes the page after 150 ms and one
  that starts an endless animation; F2 resizes the window, F3 opens the file input's
  picker) that reports events in its window title, which
  `list_windows` shows, and at the bottom of the page.

## Running

```sh
cargo build
cc -o testing/gtk-test-app testing/gtk-test-app.c $(pkg-config --cflags --libs gtk+-3.0)
export XDG_RUNTIME_DIR=$(mktemp -d /tmp/xdg.XXXX)
python3 testing/smoke_test.py      # or: smoke_test.py start_app / gtk / notes / ...
```

Logs and screenshots are written to the current directory, so run it from a scratch
directory if you don't want them in the checkout.

For a one-off experiment, write a short script:

```python
import sys

sys.path.insert(0, "testing")
from mcp_client import Client

with Client(log="run.log") as c:
    wid = c.start_app("./chromium.sh")["id"]  # returns once it has drawn
    c.screenshot(wid, "shot.png")
    c.call("left_click", window_id=wid, coordinate=[150, 42])
```

## Pitfalls

- The compositor gives apps a private D-Bus session bus, so `dbus-daemon` must be
  installed, and `at-spi-bus-launcher` (at-spi2-core) for `accessibility_tree`. On
  Ubuntu the latter is in `/usr/libexec`.
- `XDG_RUNTIME_DIR` must be short: the Wayland socket path inside it has to fit in a
  Unix socket address (about 107 bytes).
- GTK loads icons (SVG) through glycin, which runs its loaders in a bwrap sandbox.
  In containers without user namespaces this fails and GTK aborts with
  `ensure_surface_for_gicon: assertion failed`; `GLYCIN_DISABLE_SANDBOX=1` didn't
  help (glycin 2.2.6). The GTK test app avoids icons by having no title bar, whose
  close button is one. Other GTK apps may crash this way in such containers.
- `chromium.sh` runs the first of `chromium`, `chromium-browser` and `google-chrome`
  on `PATH`, adding `--no-sandbox` as root. Chrome for Testing works too:
  `--disable-infobars` hides its banner, which would move the page down. Chromium's
  D-Bus and GPU errors in the log are harmless.
- Two Chromium windows in one profile belong to one process, so quick clicks at the
  same position in both count as a double click.
- GTK 3 ignores a click on a menu item within about 0.5 s of the menu opening (as
  it would for a person), and the menu stays open. Settling after the click that
  opened the menu takes less than that.
- In Chromium, pressing the mouse button on selected text starts dragging the text
  rather than a new selection.
