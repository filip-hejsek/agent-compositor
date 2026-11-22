# Decisions

Decisions already made, with their reasons, and rejected alternatives worth
remembering. Plans and open questions are in [TODO.md](TODO.md), known bugs in
[BUGS.md](BUGS.md).

## Overall

- Built for agents, not for humans at a screen. Anything a human-facing desktop
  needs but an agent doesn't (real displays, hardware input, window decorations, a
  window manager) is left out.
- The main use case is agents testing GUI apps interactively: an agent reacts to
  what it sees, so it needs the right information to act on. That needs ways to
  simulate conditions (input devices, protocols, timing) and to capture everything
  an app outputs, more than the streamlined MCP tools give. Such features are built
  into Tessera first and tested with in-process Rust tests (`tests/`); an agent
  interface for them waits until it's clear what agents need (see TODO.md, task 10).
  Fully automated tests are not the focus, but features that also serve them are
  welcome.
- End-to-end tests are Python scripts in `testing/` (an MCP client and test apps),
  not `cargo test`, because they need GTK and Chromium installed and are checked by
  looking at screenshots as much as by assertions. Compositor behaviour that a few
  protocol requests can show is tested in `tests/` with a `wayland-client` client on
  a socketpair. Those tests need `XDG_RUNTIME_DIR`, since `Tessera::new` opens the
  listening socket.
- The code started as a copy of Smithay's `smallvil` example, stripped down: no winit
  backend, no input handling, no stacking window manager.
- The compositor (`Tessera`) is a library with a small API: `command()`, `spawn()`,
  `app_exit()`, `app_window()`, `insert_client()`, `clients()`, `set_clipboard()`, `request_clipboard()`, `take_events()`, `window_info()`, `commits()`, `screenshot()`, `zoom()`, `preview()`, `close_window()`, `resize_window()`, `refresh()`, and the input methods
  (`focus_window()`, `pointer_move()`, `pointer_button()`, `key()`, ...). Drivers (the
  MCP server, `examples/stdin.rs`) are built only on that API.

## Compositor

- A single virtual output, configured with `Config` (`Tessera::new`) and the binary's
  options (`--output-size`, `--scale`, `--max-screenshot`,
  `--max-screenshot-tokens`, parsed by hand: clap isn't worth it for four options).
  The default is 1280×720 at scale 1; the size is arbitrary. The size is logical, so
  a scale changes how sharp windows are, not how much fits.
- Only integer scales (1 to 4), set on the output as `Scale::Integer`; clients learn
  it from `wl_output.scale` (`wl_compositor` stays at version 5, so no
  `preferred_buffer_scale`). Fractional scales were rejected: they need
  `wp_fractional_scale_v1` and `wp_viewporter`, which are more trouble than they are
  worth.
- No window manager: each toplevel is laid out on its own at the output's top-left
  corner, together with its subsurfaces and popups. Windows don't overlap, stack or
  move. Apps should still behave as they would on a regular desktop compositor.
- Popups are kept inside the output, treating each window's geometry as if its
  top-left corner were at the output's top-left corner. So a popup is never to the
  left of or above its window's geometry.
- Window IDs are assigned by the compositor (`u64`, starting at 1) and never reused.
- Client (Wayland connection) IDs likewise (`ClientId`), assigned in
  `Tessera::insert_client`, which the listening socket and the tests use, and kept
  in the client's `ClientState`. `Tessera::clients()` lists the connected clients
  from wayland-backend's own client list, so nothing has to be removed on
  disconnect. Each has its PID (socket credentials), process name
  (`/proc/<pid>/comm`) and windows.
- Every toplevel is marked activated, since each is the only window on its own
  screen. Screenshots then show windows as focused, whichever has keyboard focus.
- `WindowCreated` is reported at the window's first commit, not when the toplevel is
  created, so that its title and app ID are already known. Windows that never commit
  are never announced, and neither is their destruction.

## Rendering and screenshots

- Software rendering with Pixman, so no GPU is needed. The renderer is created on
  the first screenshot. `render_window()` works with any Smithay renderer.
- A screenshot covers the window geometry (so it leaves out client-side shadows),
  extended right and down to fit open popups, and clipped to the output.
- Screenshots are unpremultiplied RGBA, encoded as PNG with the `png` crate.
- Screenshots are rendered at the output's scale and then scaled down, if needed, to
  the image limits (`ImageLimits`: at most 1568 pixels on the long edge and 1450
  tokens, ⌈w/28⌉ × ⌈h/28⌉, by default), with `resample`. The Claude API rejects
  oversized images rather than shrinking them, and hosts can't be counted on to.
  The defaults are within every Claude model's limits (earlier models: 1568 pixels,
  about 1.15 megapixels) and leave the default output's screenshots (1280×720, 1196
  tokens) unscaled. The factor is per image, not fixed for the output, so small
  windows stay at full resolution. `Tessera` does it (not the MCP layer), so
  `screenshot_size`, `preview` and pointer mapping agree on one pixel space.
- Frame callbacks are sent to all windows on a timer at the output's refresh rate
  (60 Hz), as if a real screen were refreshing. Sending them only on screenshots
  left clients showing old content, for example after input.

## Input

- One seat, so one keyboard focus and one pointer, moved to the window each action
  addresses. Separate seats per window were rejected for now: toolkit support for
  several seats is uneven. One seat per client, each visible only to its client,
  avoids that and was considered, but deferred because Smithay's seat global
  can't be hidden from other clients (see TODO.md).
- Pointer positions are in the pixel space of the window's last screenshot (whose
  origin is the window geometry's top-left corner). Positions need a screenshot
  first, and are rejected if the window changed size or scale since, rather than
  rescaled, because the layout may have reflowed. Positions outside the last
  screenshot are rejected. The screenshot's frame (`ScreenshotFrame`) records its
  image pixels per logical pixel on each axis (output scale times the downscale
  factor), which `pointer_move`, `cursor_position` and `zoom` map through.
- Each window remembers where the pointer last was in it, so clicks without a
  position work after the pointer was used in another window.
- Keys are found in the seat's keymap (US), preferring keycodes up to 255 (some
  clients, such as Chromium, ignore higher ones) and then keys without Shift. Typed
  characters that aren't on such a key are sent with Smithay's
  `inject_text_keysyms`, which switches the client to a temporary keymap.
- Key names are X keysym names (case-insensitive as a fallback), single characters,
  and a few aliases (`ctrl`, `super`, `enter`, `esc`, ...), as in the computer use
  tool.
- While a mouse button is pressed, the pointer can't move to another window
  (`InputError::ButtonHeld`): Smithay's implicit grab keeps sending motion to the
  surface where the button went down, and the pointer's location would be in the
  other window's coordinate space. `Tessera` tracks the pressed buttons and the
  pointer's window itself (`SeatInput`), because Smithay's `PointerHandle` has no
  public list of pressed buttons outside a grab. Pressing a pressed button or
  releasing a released one is an error, so mistakes such as `left_mouse_up` without
  `left_mouse_down` are visible. When the pointer's window closes, its buttons are
  released.
- While keys are held (`Tessera::hold_keys`), keyboard focus can't move to another
  window (`InputError::KeysHeld`): `wl_keyboard.enter` would tell that window the
  keys are down, and their releases would go there. Actions on the same window
  still work, so holding Shift while clicking is possible. The keys are released
  even if their window closed meanwhile.

## MCP server

- stdio transport only, because it was the simplest to start with. HTTP is an open
  question in TODO.md.
- The compositor runs on calloop (as Smithay expects) on the main thread, and the
  MCP server (`rmcp`, which is async) on a current-thread tokio runtime on a second
  thread. Tool calls are sent to the compositor as closures over a calloop channel,
  and results come back over a tokio oneshot channel.
- The compositor stops when the MCP client disconnects (the job channel closes).
- `screenshot` returns the PNG inline as base64 image content, rather than saving it
  to a path: the agent sees the image directly, without a separate file read, and
  the client doesn't need to share a filesystem with the compositor.
- PNG encoding runs in `spawn_blocking`, because it is slow for big windows.
- Failures the agent can act on (a program that can't be started, a missing window,
  a window with no content yet, bad input) are tool errors (`isError: true`), not
  protocol errors.
- Tool definitions are cleaned up once at startup (`src/mcp/schema.rs`): `$ref`s
  are inlined, because some MCP hosts don't resolve them, and line breaks from
  wrapped doc comments are joined. Doc comments can stay wrapped in the code.
- The input tools copy the names and parameters of Anthropic's computer use tool
  (`computer_toolset_20260801`), with a `window_id` added, because Claude is trained
  on them. All of them exist. `cursor_position` returns `X=…, Y=…` in
  screenshot pixels, rounded. `left_mouse_down` and `left_mouse_up` act at the
  pointer's position, as in the computer use tool. `hold_key` and `wait` take
  durations in seconds as floats, more than 0 and at most 300 (the computer use
  tool's limit), checked in code since `schemars(range)` only documents them.
  `hold_key` sleeps on the server and releases the keys in a spawned task, so they
  are released even if the call is cancelled; clients repeat held keys themselves
  (25/s after 200 ms). `hold_key` and the mouse button tools take `screenshot` like
  the other input tools.
- Input tools wait for the window to settle before returning, so a screenshot
  right after shows the effect, and the next action doesn't race the UI. Built in,
  without a parameter or a separate tool. The compositor counts commits per window
  on all its surfaces (subsurfaces and nested popups too, so a menu opening counts)
  and remembers the last one's time (`Tessera::commits`). The tool reads the count
  in the same job as the input, then polls every 10 ms, without blocking the
  compositor thread, until one of:
  - the window committed and was then idle for 200 ms (`SETTLE_IDLE`);
  - it didn't commit within 300 ms (`SETTLE_FIRST_COMMIT`): the action changed
    nothing visible, or opened another window;
  - 1 s passed (`SETTLE_MAX`): it is animating;
  - the window is gone.

  Measured with the test apps: the first commit comes 10–30 ms after input. Typical
  actions return after 200–300 ms, actions that start a transition (GTK focus and
  button animations, about 200 ms at 60 Hz) after about 400 ms, actions that change
  nothing after 300 ms, and actions in an animating window (GTK smooth scrolling and
  overlay scrollbars, CSS animations) after 1 s. The idle time is 200 ms rather than
  100 ms because Chromium redraws a pressed button at once and a change 150 ms later
  (`setTimeout`, the test page's Later button) would be missed. It stays below
  cursor blink intervals (GTK 3: 400 ms off and 800 ms on, starting about 1 s after
  input; Chromium: 600 ms), so blinking ends the wait rather than extending it to
  `SETTLE_MAX`. Polling is fine at this granularity; a notification per window
  wasn't needed.
- `start_app` and the input tools take an optional `screenshot` (default false)
  that adds a screenshot of the window to the result, after settling, to save a
  round trip. It is a real screenshot: it records the frame for later coordinates.
  Failed actions get one too, since a fresh screenshot is what fixes stale or
  out-of-bounds coordinates. If the screenshot can't be taken, a successful result
  says why in a text block (the action may have closed the window); a failed one
  just keeps its error. Opt-in rather than default, because each image costs about
  1,000–1,800 tokens and the agent often doesn't need one (typing, several key
  presses in a row). `start_app` then returns structured content plus an image, so
  its output schema is set explicitly (`schema_for_output`) rather than through
  `Json`.
- `run_actions` runs a batch of input actions in order and stops at the first
  failure, because MCP has no batching semantics: a host may run several tool calls
  of one turn concurrently and doesn't stop after a failure. The standalone tools
  stay, since models are better at single calls. Each action is an `Action`
  (`src/mcp/actions.rs`), parsed into the standalone tool's params struct, and
  performed by one function (`Server::perform`) for both. Its schema is loose
  (`{action, input}`, with `input` any object), since inlining every action's
  schema would cost thousands of tokens in every request; inputs are checked in
  code, rejecting unknown parameters and `screenshot` (the batch has
  `screenshot_after`, default true). The whole batch is validated before anything
  runs (parameters, window IDs, key names, text, coordinates against the last
  screenshots, with `Tessera::check_position` and `check_text`), and every invalid
  step is reported, the rest "Not executed". Failures that depend on earlier steps
  (a held button, a window an earlier step closed, a resize making coordinates
  stale) show when the step runs. Each step settles like a standalone tool. The
  result is a numbered line per step (`2. type (window 3): OK`, `ERROR: ...`, or
  `Not executed: an earlier action in this batch failed.`, after the computer use
  tool's halt text), then the event notes and a real screenshot of the last window
  among the steps up to the failure (`wait` has none), or a line saying why there
  is none. At most 20 steps. Overlapping tool calls can interleave with a batch;
  there is no lock.
- `zoom` takes `region` as `[x0, y0, x1, y1]` in the pixel space of the window's
  latest screenshot, with `x1, y1` exclusive, as in most image APIs. It needs a
  valid screenshot (same check as pointer positions, `Tessera::screenshot_frame`)
  but doesn't record one, so later coordinates still refer to the full screenshot,
  as in the computer use tool. It renders the window anew rather than cropping the
  last screenshot, which the server doesn't keep; pixels outside the new render (a
  popup closed since) are transparent. The region is scaled to fit the output's size
  in pixels with its aspect ratio kept, by at most 8× (`MAX_ZOOM`, relative to the
  screenshot's pixels), since tiny regions only become big blurs, and then to the
  image limits. It renders at full resolution, so it shows more detail of a
  scaled-down screenshot. The result is a text line (`Region [x0, y0, x1, y1]
  at 4.27×`) and the PNG.
- Images are scaled with a hand-written separable cubic filter on premultiplied
  pixels (`src/resample.rs`), rather than the `image` or `fast_image_resize`
  crates: about 100 lines and no dependency. Each axis uses Catmull-Rom when
  enlarged and Hermite (B = 0, C = 0, widened by the factor) when shrunk.
  Compared on GTK list text at 6×, nearest neighbour showed blocky, uneven glyphs;
  Catmull-Rom reads cleanly. When shrinking, Catmull-Rom's negative lobes undershoot
  next to bright lines (a unit test checks Hermite doesn't); on the test apps'
  previews the two look nearly the same (RMSE 0.5%), Catmull-Rom a bit crisper with
  faint halos. Zoom factors aren't rounded to an integer, so the image fills the
  output.
- `preview_windows` is for an overview of many windows (after an app opened
  several, or when the agent lost track), not for reading them, so it should be
  called rarely. It returns, per window, a text line (`Window 3: "Title" (app ID
  …), 1280×720`, the full screenshot size) and then the image, rather than one
  combined image: the cost in image tokens is the same (they scale with area), the
  text ties each image to its window without labels drawn into pixels, and a grid
  could exceed image size limits and get shrunk unpredictably. Each image fits into
  320×180 (a quarter of the default output per side, about 75 tokens), never enlarged; text
  is often unreadable at that size, which is acceptable. At most 16 windows
  (`MAX_PREVIEWS`) get images per call, since every image counts against the host's
  limits on images per conversation; the rest are listed by ID. `window_ids` picks
  windows, by default all. Like `zoom`, a preview doesn't record a screenshot frame.
- `list_windows` gives each window's `size` (what a screenshot would be now, after
  scaling down: `Tessera::screenshot_size`, computed without rendering, null before
  the window has drawn), `client` (its client ID), `parent` (the toplevel's `xdg_toplevel.set_parent`, which dialogs
  set) and `has_popups`. PIDs are `u32` everywhere. `list_clients` lists clients with `id`,
  `pid`, `name` and `windows`, including those without windows; one process can have
  several. The event notes don't mention clients.
- `screenshot` results, including those of `screenshot: true`, start with a text
  line `Window 3, 668×458 pixels.`, before the image, as the computer use tool
  advises. A scaled-down one adds the full size: `Window 3, 1400×788 pixels (scaled
  down from 2560×1440).`, which is the unit `resize_window` takes. The toplevel's offset in the image isn't reported: it is always (0, 0).
- `close_window` sends `xdg_toplevel.close`, like a close button; it never kills the
  process. It waits for the window to settle and then says whether the window is
  gone (`Window 3 closed.`) or still open, since the app may ask first in a dialog
  or ignore the request.
- `resize_window` takes `size` in full-resolution pixels (as in a screenshot that
  isn't scaled down), converted to logical with the output scale and clamped to the
  output (anything larger would be clipped from screenshots); below 1 is an error.
  Not in scaled-down screenshot pixels, since the downscale factor depends on the
  size; sizes within the image limits are the same either way. It sends a configure with that size and
  settles. The app may pick another size; the result says what was requested
  (and if it was clamped), and the stale-screenshot check makes the agent take a
  new screenshot. It takes `screenshot` like the input tools; `close_window` doesn't,
  since the window is usually gone afterwards.
- When the compositor has stopped, every tool fails with a protocol error, since the
  agent can't do anything about it.
- Every tool result, errors included, ends with notes about events since the
  previous result, one line each, in a text block after the text and before the
  first image and its caption: `New window: id=7 app_id="…" title="…" parent=3
  pid=4242`, `Window 5 closed.`, `App exited: pid=4242 code=1` (or `signal=N`).
  So the agent learns about windows and exits without polling `list_windows`, also
  about those that happened while it was thinking, and each exactly once. The
  driver's loop callback formats the events on the compositor thread (titles need
  `window_info`) into a queue shared with the server (`Notes`); `call_tool` drains
  it after the tool, so after settling, and a dialog opened by a click is reported
  with that click. Concurrent calls: whichever finishes first gets the notes.
  Protocol errors leave the queue for the next result. Title changes aren't
  reported: they are frequent (terminals, page loads), and `list_windows` has
  titles. Notes that the result itself says are dropped: `start_app`'s window and
  exit, and `close_window`'s window. Rejected: MCP notifications
  (`notifications/message`), since hosts don't show them to the model.
- One clipboard, shared by all windows, since there is one seat, and likewise one
  primary selection (`zwp_primary_selection`; select to copy, middle click to
  paste). Both work the same way, through `Selection`: the tools take
  `selection: "clipboard" | "primary"`, defaulting to the clipboard, rather than
  having separate primary tools. The primary selection's focus follows the keyboard
  focus, as the clipboard's does. Rejected: the GTK-private
  `gtk_primary_selection`, since GTK 3.24 and Chromium use
  `zwp_primary_selection`. GNOME turns middle click paste off by default
  (`gtk-enable-primary-paste`), and GTK and Chromium follow it, so the test apps
  turn it on; selecting still sets the primary selection with it off.
  `set_clipboard` makes the compositor own the selection, offered as
  `text/plain;charset=utf-8`, `UTF8_STRING`, `text/plain`, `TEXT` and `STRING`
  (X11-style names for Xwayland and some toolkits). `get_clipboard` returns the
  stored text if the compositor owns the clipboard, and otherwise asks the owning
  client for the best text type it offers (in that order, compared without case
  and spaces), remembered from `SelectionHandler::new_selection`. Data goes through
  pipes, written on a thread per transfer (set to blocking; a closed pipe is
  ignored) and read in `spawn_blocking`, never on the compositor thread: the
  client only writes once the request is flushed after the job, and a big text
  must not block the compositor. Reading stops after 2 s (a tool error) or 1 MiB
  (the result says it was cut, at a character boundary). Invalid UTF-8 is decoded
  lossily and the result says so. An empty clipboard or one without text is a tool
  error. The text is returned as its own text block, with any remarks in separate
  blocks, so it is exact.
- `left_click_drag` moves the pointer in 10 steps, 10 ms apart, so apps see a drag
  and have time to start drag and drop. Other actions send all their events at once.

## Apps

- Apps are started by `Tessera::spawn`, for every driver. They get
  `WAYLAND_DISPLAY` pointing at the compositor. Their stdin is `/dev/null` and their
  stdout goes to the compositor's stderr, because the compositor's stdin and stdout
  belong to the driver (the MCP connection).
- A thread per app waits for it to exit, so it doesn't linger as a zombie, and sends
  the status over a calloop channel, which queues `Event::AppExited` and records it
  for `Tessera::app_exit`.
- Apps don't outlive the compositor: each runs in a process group of its own, which
  gets `SIGTERM` when `Tessera` is dropped, and `PR_SET_PDEATHSIG` (`SIGTERM`) covers
  the started process when the compositor is killed. The death signal fires when the
  thread that spawned the app exits, so `spawn` must be called on the event loop's
  thread. Checked with Chromium: its helper processes go away in both cases.
- Groups are signalled even after the started process exited, since its children
  may still run. To never hit a reused PID, they are signalled through a pidfd
  (`pidfd_send_signal` with `PIDFD_SIGNAL_PROCESS_GROUP`, Linux 6.9), opened before
  the process can be reaped: it refers to the process, not its number, and fails
  with `ESRCH` once the group is empty. A pidfd is closed when its app has exited
  and its group is empty (checked at every exit), so the open ones are about as
  many as the apps' Wayland connections. Without pidfd support the group is killed
  by number, and only while the started process hasn't exited. Rejected: not
  reaping the process until the compositor exits (zombies pile up, and exit
  statuses would need `waitid` with `WNOWAIT`), and a supervisor process per app
  that starts it (an extra process each, and more code).
- `start_app` waits for the app: it polls every 20 ms, for up to 5 s, until the
  app's window (`Tessera::app_window`) has drawn, then settles it like an input tool
  (with up to 2 s instead of 1 s, since apps draw a few times while starting) and
  returns it, so the agent can take a screenshot at once. It returns early if the
  process exits unsuccessfully; a successful exit doesn't end the wait, since the
  app may have handed over to a running instance. The result has `pid`, `window`
  (null if none yet) and `exit` (null if still running). Measured: GTK test app
  0.3–0.5 s, Chromium 0.7–0.8 s, a handover 0.5 s.
- An app's window is, of the windows created since it was started: the first one
  activated with its xdg-activation token, or else the first one whose client is
  the started process or a descendant (`/proc/<pid>/stat`, for wrapper scripts
  without the token), or else the first one that isn't another started app's
  window by these two rules. `spawn` creates the token and passes it as
  `XDG_ACTIVATION_TOKEN` and `DESKTOP_STARTUP_ID`; a token activates one window and
  expires after a minute. Measured: GTK 3 and Chromium activate their first window
  with it; a second Chromium handing over to a running one doesn't pass it on, so
  handovers take the last rule. The first rule alone was rejected, since apps
  without xdg-activation support would get nothing; matching only by process, since
  handovers would break. The smoke test starts a delayed GTK app and Chromium at
  once, with and without the token, and each gets its own window. Activation
  requests don't change anything else: every window is always activated.

## stdin driver

- Kept as `examples/stdin.rs` for debugging, once the MCP server became the main
  binary.
- stdin is read on a separate thread, because that works for any kind of stdin (a
  pipe, a terminal, a regular file), unlike polling it.
