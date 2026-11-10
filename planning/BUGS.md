# Bugs

Known defects in the current code. Plans are in [TODO.md](TODO.md), decisions in
[DECISIONS.md](DECISIONS.md).

## Rendering and screenshots

- Frame callbacks are only sent when a screenshot is taken, so clients that update
  themselves (animations, clocks, terminals showing output) may show stale content
  in the next screenshot. A fix needs frame callbacks sent independently of
  screenshots, for example on a timer at the output's refresh rate.

## Apps

- Apps started by the compositor keep running after it exits, without a display.
  A fix could kill them when the compositor stops, or have the kernel do it
  (`PR_SET_PDEATHSIG` set in the child).
