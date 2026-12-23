# README, CONTRIBUTING, SECURITY and the migration guide lag the code

2026-12-23

- `README.md`'s architecture table calls `krypt-platform` a placeholder that
  exposes only a version constant; it has the `process` module. The `krypt-core`
  row lacks `hooks`.
- `README.md` says roadmap and open work live in issues, and `CONTRIBUTING.md`
  points at the phase milestones there; open work is in this backlog.
- The pre-push commands under "Development" in `CONTRIBUTING.md` are weaker than
  CI's: no `--locked` or `--all-features`, `cargo test` instead of nextest, and
  no machete, deny, audit or `ci-scope.py --self-test`.
- `docs/migrating-from-bash.md` points at a README note about crates.io trailing
  the repository that is not there, calls `krypt battery` cross-platform
  ([it is Linux-only](battery-off-linux.md)), and says the `gitconfig` writer
  writes via `git config`.
- `SECURITY.md` says the same of that writer. It edits the file itself; `git` is
  run for a `default_from = "git:…"` default.
- `SECURITY.md` lists only `post-update` hooks as run automatically, though
  `krypt setup` runs `post-setup` ones, and says `notify` steps spawn a notifier
  ([they do not](command-notify-backend.md)).
