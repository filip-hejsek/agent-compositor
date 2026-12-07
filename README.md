# agent-compositor

A Wayland compositor for AI agents. It runs graphical applications with no physical
screen or input devices, and is meant to let an agent see and drive them through an
embedded [MCP](https://modelcontextprotocol.io) server.

It is built for agents rather than people sitting at a screen. Anything a
human-facing desktop needs but an agent doesn't (real displays, hardware input,
window decorations, a window manager) is left out. Agents are the main focus, but
the same pieces can serve fully automated UI tests too.

> **Status:** early development. Agents can start apps, list their windows, take
> screenshots and send basic mouse and keyboard input over MCP.

## Design

- **Headless.** There is a single virtual output (1280×720 by default), with no real screen
  behind it.
- **No window manager.** Each toplevel window is laid out on its own, together with
  its subsurfaces and popups. Windows don't overlap, stack or move.
- **Normal from the app's point of view.** Apps should behave as they would on a
  regular desktop compositor, including popups such as menus and tooltips.
- **Embedded MCP server** over stdio, through which an agent launches apps, looks at
  their windows and sends them input. The input tools follow the names and parameters
  of Anthropic's computer use tool, with a `window_id` added, since Claude knows them.
- **No GPU required.** Windows are rendered on the CPU with Pixman and exported as PNG images.

The compositor part is called **Tessera**, after the small tiles of a mosaic: each
window is a separate piece.

## Building

Requires Rust 1.90 or newer, `libxkbcommon` and `libpixman`.

```sh
cargo build --release
```

## Running

`agent-compositor` is an MCP server on stdio: the MCP client starts it and talks to it
over stdin and stdout. It exits when the client disconnects (`agent-compositor serve`
runs it without MCP; see [Standalone mode](#standalone-mode-serve)). For example,
with Claude Code:

```sh
claude mcp add agent-compositor -- /path/to/agent-compositor
```

| Tool | Effect |
| --- | --- |
| `start_app` | Starts a program (`program`, optional `args`) in the compositor and returns its PID and first window, once it has drawn. |
| `list_windows` | Lists open windows with their ID, title, app ID, client, PID, screenshot size, parent window (for dialogs), whether it is a modal dialog and whether a popup is open. |
| `list_clients` | Lists the clients (Wayland connections) with their ID, PID, process name and windows. |
| `screenshot` | Returns a PNG of a window (`window_id`), including its popups, after a line with its size. |
| `close_window` | Asks a window to close; the app may ask first or ignore it. |
| `resize_window` | Asks a window to change to `size` (`[width, height]` in full-resolution pixels, at most the output). |
| `left_click`, `right_click`, `middle_click`, `double_click`, `triple_click` | Clicks at `coordinate`, or where the pointer last was in the window. `text` holds modifier keys, such as `ctrl+shift`. |
| `left_click_drag` | Drags with the left button from `start_coordinate` to `coordinate`. |
| `mouse_move` | Moves the pointer to `coordinate`. |
| `scroll` | Scrolls `scroll_amount` wheel clicks in `scroll_direction` (`up`, `down`, `left`, `right`). |
| `type` | Types `text`. |
| `insert_text` | Inserts `text` literally through the input method, without key presses; fails if the focused field doesn't support text input. |
| `key` | Presses a key or combination (`text`, such as `Return` or `ctrl+s`), `repeat` times. |
| `hold_key` | Holds a key or combination (`text`) down for `duration` seconds (up to 300), then releases it. |
| `left_mouse_down`, `left_mouse_up` | Presses or releases the left button where the pointer is; move it with `mouse_move` in between. |
| `zoom` | Returns an enlarged image of `region` (`[x0, y0, x1, y1]` in screenshot pixels), to read small text. |
| `cursor_position` | Returns the pointer's position in the window, in screenshot pixels, and the cursor the app named (`text`, `pointer`, ...). |
| `wait` | Waits `duration` seconds (up to 300). |
| `get_clipboard` | Returns the clipboard's text (up to 1 MiB). All windows share one clipboard. With `selection: "primary"`, returns the primary selection (the text last selected in an app) instead. |
| `set_clipboard` | Puts `text` on the clipboard, for apps to paste with `ctrl+v`, or with `selection: "primary"` on the primary selection, which `middle_click` pastes. |
| `run_actions` | Runs up to 20 input actions (`actions`: `{action, input}` with a tool name and its parameters) in order, stopping at the first failure, then returns a line per action and a screenshot of the last window acted on (unless `screenshot_after` is false). |

Every input tool takes a `window_id`. While a mouse button or keys are held in one
window, actions that would move the pointer or keyboard focus to another window fail. `start_app`, `resize_window` and the input tools also take
`screenshot`: if true, the result includes a screenshot of the window, taken once the
action has settled, saving a separate `screenshot` call. Coordinates are `[x, y]` in the pixels of the
window's latest screenshot, so a window needs a screenshot before its first click, and
a new one if it was resized since.

### Options

| Option | Default | Effect |
| --- | --- | --- |
| `--output-size WxH` | `1280x720` | The output's size in logical pixels, the largest a window can be. |
| `--scale N` | `1` | The output's scale, an integer from 1 to 4. Apps draw at N times the logical size, so screenshots are N times as large and sharper. Fractional scales aren't supported. |
| `--max-screenshot N` | `1568` | The most pixels on a screenshot's long edge. |
| `--max-screenshot-tokens N` | `1450` | The most image tokens in a screenshot, counted as ⌈w/28⌉ × ⌈h/28⌉. |
| `--server-side-decorations` | off | Offers to draw windows' title bars, as KDE does, so apps that support it leave theirs out. None are drawn, so such windows have no title bar; `tessera window decorations` sets the mode per window. |

Screenshots (and zoomed images) beyond either limit are scaled down, and the
screenshot's text line says so (`Window 3, 1400×788 pixels (scaled down from
2560×1440).`). Coordinates are always in the pixels of the image the agent got; `zoom`
renders at full resolution, so it shows more detail of a scaled-down screenshot. The
defaults suit all Claude models, and keep the default output's screenshots unscaled;
Claude Opus 4.7 and later accept up to 2576 pixels and 4784 tokens, though each
screenshot then costs more of the context. `resize_window` takes sizes in
full-resolution pixels (the size before scaling down).

Every result ends with notes about what happened since the previous one, such as
a dialog opened by a click or an app that crashed:

```
New window: id=7 app_id="org.gnome.Nautilus" title="Open File" parent=3 pid=4242
Window 5 closed.
App exited: pid=4242 code=1
```

`XDG_RUNTIME_DIR` must be set, because the Wayland socket is created there.
Programs started by the compositor get `WAYLAND_DISPLAY` pointing at it,
`TESSERA_SOCKET` (see below) and an xdg-activation token, which tells their windows apart from other apps'. Their stdin
is `/dev/null`; their stdout and stderr are kept for `tessera logs` (the last MiB of
each app) and copied to the compositor's stderr. When `start_app` finds that an app
exited without a window, its result ends with the app's last lines. When the compositor
exits, they and every process they started (even detached ones) get `SIGTERM`, and
`SIGKILL` two seconds later.

Logs go to stderr. Set `RUST_LOG` (for example `RUST_LOG=debug`) to control them.

### Command line (`tessera`)

The MCP tools are kept few, since each costs tokens in every request. The `tessera`
command, built next to `agent-compositor`, controls the same running compositor
from a shell, on the same windows, and suits scripts:

```sh
cargo build && tessera run target/debug/myapp   # pid=4242 window=3 app_id=...
tessera click 3 --at 120,40 && tessera type 3 "hello" && tessera key 3 Return
tessera screenshot 3 -o /tmp/after.png          # id=1 path="/tmp/after.png" size=...
tessera click 3 --at 240,80 --screenshot 1      # in that screenshot's pixels
tessera events --window 3          # one line per event, until interrupted
tessera logs 4242 -n 20            # the app's last lines of stdout and stderr
tessera --json windows | jq '.[].title'
```

| Command | Effect |
| --- | --- |
| `windows`, `clients` | List the open windows or the clients, one per line. |
| `run PROGRAM [ARGS]...` | Starts a program in the current directory (`-e NAME=VALUE` adds variables) and waits for its first window to draw and settle; fails if none does within `--timeout` seconds (default 5). `--no-wait` returns at once. |
| `apps`, `logs PID` | List the apps started in the compositor (PID, running or exit status, first window, command line), or print what one wrote to stdout and stderr, exactly as written: `--stdout` or `--stderr` for one stream, `-n N` for the last lines, `--follow` to go on until every process of the app has exited (or `--timeout`). |
| `screenshot WINDOW -o FILE` | Saves a PNG of the window at full resolution, or scaled down to the MCP screenshot limits with `--fit`, and prints its ID for `--screenshot`. It doesn't change which screenshot the MCP tools' coordinates refer to. |
| `window focus`, `window close`, `window resize WINDOW WxH` | Give a window keyboard focus, ask it to close (prints `closed` or `open`), or ask for a size in logical pixels. |
| `window dismiss-popups WINDOW` | Sends the window's popups (menus, tooltips) `popup_done`, as a click elsewhere would, and prints how many, plus `popups` if some stayed open. |
| `window decorations WINDOW [client\|server\|app]` | Prints or sets who draws the window's title bar (setting needs `--server-side-decorations`). |
| `click`, `move`, `drag`, `mouse down`, `mouse up`, `scroll WINDOW DIRECTION [CLICKS]` | Pointer input at `--at X,Y` (`--from`, `--to` for `drag`), or where the pointer last was in the window. `--button`, `--count`, `--mods ctrl+shift`. |
| `scroll ... --source finger` | Touchpad scrolling: `--pixels` (15 per click by default) in `--steps` frames 10 ms apart, then a stop, after which apps may scroll on kinetically (`--no-stop` leaves it out). Also `continuous` and `wheel-tilt`; `--steps N` splits wheel clicks as a high-resolution wheel does; `--natural`. |
| `mouse position WINDOW` | Prints where the pointer last was in the window, and the cursor the app chose. |
| `pointer-gesture swipe\|pinch\|hold WINDOW` | Touchpad gestures where the pointer is (`--at X,Y`): a swipe `--by DX,DY` (3 fingers), a pinch by `--scale` (above 1 zooms in), `--rotate` degrees and `--by` (2 fingers), or fingers resting for `--seconds`. `--fingers`, `--cancel`; `--no-end` leaves the fingers down for the next command to go on with. |
| `touch tap`, `touch swipe`, `touch points WINDOW CHANGE...`, `touch cancel` | Touchscreen input: a tap at `--at X,Y`, a swipe `--from` `--to`, or touch points put down, moved and lifted in one frame (`down:0@10,20 down:1@50,20`, `move:0@12,20`, `up:0`). Needs a touchscreen: `device add touch`. |
| `device list`, `device add`, `device remove DEVICE` | Lists the input devices or plugs one in or out (`pointer`, `keyboard`, `touch`); apps see them come and go. |
| `type`, `ime insert WINDOW [TEXT]` | Types text as key presses, or inserts it through the input method; text from stdin if omitted. |
| `key WINDOW KEYS...` | Presses keys or combinations in turn (`ctrl+a Delete`), or holds one down with `--hold SECONDS`. |
| `ime preedit WINDOW TEXT`, `ime status [WINDOW]` | Shows text being composed in a text field, as an input method does (`--cursor`); prints the field that takes text from the input method and what it wants (`purpose=password hints=hidden-text`). |
| `clipboard get`, `clipboard set [TEXT]` | Read or set the clipboard (`--primary` for the primary selection). |
| `events` | Prints window and app events as they happen (`--window ID` to filter, `--timeout` to stop); `--commits` adds every surface commit with its buffer and damage. |
| `wait window` | Waits for a window matching `--app-id`, `--title` (a substring), `--pid` or `--parent` to draw and settle, and prints it; `--new` ignores windows already open. |
| `wait idle WINDOW`, `wait closed WINDOW`, `wait exit PID` | Wait until a window hasn't drawn for 200 ms, is closed, or an app started in the compositor exits. |
| `instances` | Lists the running compositors and which one `tessera` uses. |

Positions are logical pixels from the window's top-left corner (the same as
screenshot pixels at scale 1 and without `--fit`), or pixels of a screenshot named
with `--screenshot ID`; they are never taken from the latest screenshot implicitly,
so a screenshot added to a script doesn't change what its positions mean. Input
commands wait for the window to settle, like the MCP tools, unless `--no-wait`.
Results are text lines of `key=value`, or JSON with `--json`; errors go to stderr
with exit status 1. Waits give up after `--timeout` seconds (default 10).
`tessera help <command>` has the details.

`tessera` finds the compositor by itself: the one in `TESSERA_SOCKET` (set for apps
started in it), else the one started by the same MCP host as the shell (or by the
shell itself), else the only one running; `--socket` picks one. Each compositor listens on
`$XDG_RUNTIME_DIR/agent-compositor/<pid>.sock`, one JSON request per connection
(see `control::protocol`), so other clients are easy to write.

### Standalone mode (`serve`)

`agent-compositor serve` runs the compositor with the control socket and no MCP
server, for scripts and CI, and for trying apps by hand. It takes the same options.
Given a command, it runs it with `WAYLAND_DISPLAY` and `TESSERA_SOCKET` set, and
exits with its status once it exits (128 plus the signal's number if a signal killed
it), stopping the apps started in it:

```sh
agent-compositor serve ./ui-test.sh
agent-compositor serve --scale 2 -- sh -c 'tessera run ./myapp && tessera screenshot 1 -o app.png'
```

The command keeps the compositor's stdin, stdout and working directory; `SIGTERM`
and `SIGHUP` are passed on to it. Without a command, it prints a line once ready and
runs until `SIGINT`, `SIGTERM` or `SIGHUP`:

```
$ agent-compositor serve &
display="wayland-1" socket="/run/user/1000/agent-compositor/4242.sock"
$ tessera run weston-terminal
$ tessera events
```

### Library

The compositor is a library, in three layers:

- `Tessera`, the compositor itself, is exact and unopinionated, for testing GUI apps:
  positions in logical coordinates, input sent as asked, full-resolution screenshots.
  It runs on a calloop event loop and can be driven directly, as the tests in
  `tests/` do. For tests it can report every commit with its damage
  (`report_commits`), record a window as a frame after every commit that changed it
  (`record_window`), and run on a manual clock that sends frame callbacks and
  presentation feedback only when asked (`FrameClock::Manual`).
- `agent::Agent` owns a `Tessera` and adds what an agent looking at screenshots
  needs: images scaled down to the limits, positions in screenshot pixels, and
  errors for input mistakes such as releasing a button that isn't pressed.
- `agent_compositor::mcp::run_stdio(config, image_limits)` runs the MCP server and
  the control socket on an `Agent`, and `control::run_standalone` the control socket
  alone. They run on a tokio runtime on a second thread and send work to the
  compositor over a channel.

## Testing

`cargo test` runs the unit tests. End-to-end tests drive real apps (GTK and Chromium)
through the MCP server; see [testing/README.md](testing/README.md).

## Acknowledgements

Built with [Smithay](https://github.com/Smithay/smithay). The code started as a copy of
Smithay's `smallvil` example compositor.

## License

[MIT](LICENSE). Code derived from `smallvil` keeps Smithay's copyright notice, which is
included in the same file.
