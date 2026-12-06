# Bugs

Known defects in the current code. Plans are in [TODO.md](TODO.md), decisions in
[DECISIONS.md](DECISIONS.md).

- `smoke_test.py gtk`: the `scroll` check expects the list at 75 after three wheel
  clicks, but the GTK test app reports 50, 100, 150 here (50 per click), so the
  fixed-height list doesn't keep the step independent of the environment after all.
- `smoke_test.py scale`: the `cursor_position` check expects only `X=…, Y=…`, but
  since cursor-shape support the tool adds a `Cursor: default` block for GTK; the
  check is out of date.
