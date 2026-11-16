# Bugs

Known defects in the current code. Plans are in [TODO.md](TODO.md), decisions in
[DECISIONS.md](DECISIONS.md).

- `apps::tests::group_signal_after_reaping` fails where PID 1 is slow to reap
  orphans (seen in cloud containers): the killed `sleep` stays a zombie in the group
  for seconds, so the group isn't empty within the test's 1 s.
- The smoke test's GTK `scroll` check expects exactly `APP scroll 150`, but GTK's
  wheel step is the list's page size to the power 2/3, and the page size depends on
  the fonts: with Inter (cloud containers) three steps reach 151.
