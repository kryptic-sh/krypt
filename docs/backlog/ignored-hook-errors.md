# An ignored hook failure logs no reason

2026-12-24

A hook with `ignore_failure = true` that fails logs only "hook failed
(ignore_failure = true) — continuing". The step's exit status and stderr are in
the runner's error, but the branch in `runner.rs` that absorbs it only counts
it, so the warning in `hooks.rs` has nothing to show. On a Windows machine this
hid why an installer hook failed, and the hook had to be run again by hand.

Fix: keep the failed step's status and the end of its stderr in the run report,
and log them with the hook's name. Mind that stderr can hold a secret or be
long: cap it.
