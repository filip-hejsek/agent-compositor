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
- App exits are only logged, by a reaper thread per app (`start_app` in `src/mcp/mod.rs`).
  The stdin example has its own spawn code and its own exit channel; TODO.md notes
  the duplication.

## Design

1. **App exits become compositor events.** Add `Tessera::spawn(command: Command) ->
   io::Result<u32>` (or a builder on top of `Tessera::command`) that sets stdin to
   `/dev/null`, stdout to stderr, spawns, and starts the reaper thread. The thread
   sends `(pid, ExitStatus)` over a calloop channel registered in `Tessera::new`;
   its callback pushes `Event::AppExited { pid, status }`. Use it from `src/mcp/mod.rs` and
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
4. **`start_app` waits for the app.** Optionally (decide by trying it): wait up to
   ~5 s until a new window appears or the started process exits, and report which.
   Don't match windows by PID: wrapper scripts and single-instance apps (a second
   `chromium` hands over to the first process and exits) break that. Report "no
   window yet" after the timeout. This makes the INSTRUCTIONS sentence about calling
   `list_windows` again mostly unnecessary; update it.

Formatting: one line per event, values quoted like the stdin example does
(`{title:?}`). Exit status: `code=N`, or `signal=N` (`ExitStatusExt::signal`).

Rejected: MCP notifications (`notifications/message` logging). Hosts don't show them
to the model.

## Testing

- `start_app` with a program that exits at once (`false`) reports `App exited: pid=…
  code=1`; with a missing program it is still a `start_app` error.
- GTK test app: a menu item that opens a dialog (shared with task 04), clicking it
  reports `New window: ... parent=N`; closing reports `Window N closed.`
- Chromium: `key ctrl+w` reports the window closed (and the app exit).
- Update the stdin example's output and README.md's example session if its format
  changes.

## Done when

- Notes appear in tool results, the spawn code exists once, and the TODO items about
  app exits and spawn duplication are removed. DECISIONS.md records the
  queue-on-any-result rule.
