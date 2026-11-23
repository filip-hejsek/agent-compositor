# agent-compositor

Decisions already made, with rejected alternatives, are in
planning/DECISIONS.md; plans and open questions are in planning/TODO.md,
and known bugs in planning/BUGS.md. Check them before proposing design
changes, and keep them up to date: when something is done or fixed,
remove it from TODO.md or BUGS.md and record the decisions it involved
in DECISIONS.md. When you find a bug you aren't fixing now, add it to
BUGS.md; when tests fail or something behaves oddly, check BUGS.md first.

Update the planning files in the same commit as the code change they
describe. Keep entries short and current: they describe the code as it
is, not its history.

## Testing

Changes to input, rendering or the MCP tools also need an end-to-end
check with real apps: see testing/README.md (`testing/smoke_test.py`).

## Checks

Before committing, all of these must pass:

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
RUSTDOCFLAGS=-Dwarnings cargo doc --no-deps
```

The tests open Wayland sockets in `XDG_RUNTIME_DIR`, so it must be set to a short
existing directory; without it every compositor test panics in `Tessera::new`.

## Style

- Commits: short imperative subject line; add a body only when the why
  isn't obvious.
- Commit finished work without asking, once the checks pass; a commit can
  be amended if more changes are needed.
