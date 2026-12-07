# Bugs

Known defects in the current code. Plans are in [TODO.md](TODO.md), decisions in
[DECISIONS.md](DECISIONS.md).

- GTK 3's scrolled list in `gtk-test-app` doesn't scroll when dragged by touch
  (`tessera touch swipe`), though `wl_touch` events arrive as expected (down, motions 10 ms
  apart, up, each with a frame) and the press reaches the app; Chromium's list
  scrolls and flings. Unknown whether it is ours: not yet compared with a real
  compositor. The smoke test checks swipes with Chromium.
- Opening Chromium's `<select>` popup logs Smithay's `ERROR surface missing from
  known popups`: Smithay handles the popup's grab at its commit and can't find it
  in `XdgShellState`'s known popups. The popup works and Tessera ignores grabs
  anyway; not investigated.
