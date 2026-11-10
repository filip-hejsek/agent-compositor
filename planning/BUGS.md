# Bugs

Known defects in the current code. Plans are in [TODO.md](TODO.md), decisions in
[DECISIONS.md](DECISIONS.md).

## Apps

- Apps started by the compositor keep running after it exits, without a display.
  A fix could kill them when the compositor stops, or have the kernel do it
  (`PR_SET_PDEATHSIG` set in the child).
