# 05 Report window and app events

## Goal

Tell the agent about windows opening and closing and apps exiting, without it having
to poll `list_windows`:

```
OK
New window: id=7 app_id="org.gnome.Nautilus" title="Open File" parent=3
Window 5 closed.
App exited: pid=4242 code=1
```

This also solves the TODO.md item "Tell the agent when an app exits": today an app
that fails at startup leaves the agent calling `list_windows` in vain.

## Background

- `Tessera` queues `Event`s (`WindowCreated`, `WindowTitleChanged`,
  `WindowDestroyed`); the driver takes them after each event loop iteration. In
  `src/mcp/mod.rs`, `run_stdio` only logs them (`log_event`).
- `WindowCreated` is reported at a window's first commit, when its title and app ID
  are known (DECISIONS.md).
- App exits are logged by a reaper thread per app (`start_app` in `src/mcp/mod.rs`),
  which also sends the status over a oneshot channel to the `start_app` tool, so it
  can report an exit while it waits for the first window (DECISIONS.md). The stdin
  example has its own spawn code and its own exit channel; TODO.md notes the
  duplication.

## Design

1. **App exits become compositor events.** Add `Tessera::spawn(command: Command) ->
   io::Result<u32>` (or a builder on top of `Tessera::command`) that sets stdin to
   `/dev/null`, stdout to stderr, spawns, and starts the reaper thread. The thread
   sends `(pid, ExitStatus)` over a calloop channel registered in `Tessera::new`;
   its callback pushes `Event::AppExited { pid, status }`. `start_app` still needs
   the exit of its own process while it waits; keep a way to get it. Use it from `src/mcp/mod.rs` and
   `examples/stdin.rs` and delete their copies (closes the TODO item about
   duplicated spawn code). With spawning in one place, also fix the BUGS.md entry
   about apps outliving the compositor if it's simple: `PR_SET_PDEATHSIG` in a
   `pre_exec` hook covers the started process (not its children; a process group
   killed on exit covers those too). Check that Chromium's helper processes go
   away.
2. **Forward events to the server.** In `run_stdio`'s loop callback, format each
   event (it needs `window_info` for titles, so do it on the compositor thread) and
   append it to a queue shared with the server, e.g. `Arc<Mutex<Vec<String>>>` or
   structured entries if task 06 wants them.
3. **Attach notes to results.** Every tool result (including `list_windows`,
   `screenshot` and errors) drains the queue and appends the notes as one text block
   after its content. Draining on any result reports everything exactly once, also
   events that happened while the agent was thinking (an app crashing), and windows
   that appear some time after `start_app`.
   - Drain after settling (`Server::settle`) so a dialog opened by a click is reported with
     that click, when it appears in time.
   - For `screenshot`, put the notes in a text block before the image.
   - Skip `WindowTitleChanged`; it is noisy (terminals, browsers loading). The
     title is in `list_windows`.
   - Concurrent calls: whichever finishes first gets the notes. Acceptable.
4. **Match `start_app`'s window to the app.** `start_app` returns the first window
   created after the start, so apps started at the same time (concurrent calls, or
   an earlier app opening a window late) can get each other's windows. Find out what
   works with the test apps and implement the best of these, falling back to the
   next one:
   - xdg-activation-v1: create a token per `start_app`, pass it as
     `XDG_ACTIVATION_TOKEN` (and `DESKTOP_STARTUP_ID`), and take the window that
     activates with it. GTK and Chromium may use it for their first window, and
     single-instance apps may forward it to the running instance, which would cover
     handovers. Check what each does.
   - Process tree: a window whose client is the started process or a descendant of
     it (`/proc/<pid>/stat` parent chain), for wrapper scripts.
   - The current rule (first new window), for handovers without a token.

   Also tell other windows that appear later apart from the app's first one in the
   notes (step 3), e.g. with `pid=`.

Formatting: one line per event, values quoted like the stdin example does
(`{title:?}`). Exit status: `code=N`, or `signal=N` (`ExitStatusExt::signal`).

Rejected: MCP notifications (`notifications/message` logging). Hosts don't show them
to the model.

## Testing

- An app that exits later (`sh -c 'sleep 6; exit 1'`, after `start_app` gave up
  waiting) is reported on the next tool result as `App exited: pid=… code=1`.
- GTK test app: a menu item that opens a dialog (shared with task 04), clicking it
  reports `New window: ... parent=N`; closing reports `Window N closed.`
- Chromium: `key ctrl+w` reports the window closed (and the app exit).
- Update the stdin example's output and README.md's example session if its format
  changes.

## Done when

- Notes appear in tool results, the spawn code exists once, and the TODO items about
  app exits and spawn duplication are removed. DECISIONS.md records the
  queue-on-any-result rule.
- `start_app` returns its own app's window when another app opens one at the same
  time (test: start an app with a delayed window, e.g. `sh -c 'sleep 0.3; exec
  ./gtk-test-app'`, then Chromium at once), and DECISIONS.md records the rule.
