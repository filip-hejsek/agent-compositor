# Bugs

Known defects in the current code. Plans are in [TODO.md](TODO.md), decisions in
[DECISIONS.md](DECISIONS.md).

- `apps::tests::group_signal_after_reaping` fails where PID 1 is slow to reap
  orphans (seen in cloud containers): the killed `sleep` stays a zombie in the group
  for seconds, so the group isn't empty within the test's 1 s.
