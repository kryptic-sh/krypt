# 01 — Shared CI and release actions

Move `.github/workflows/ci.yml` onto the composite actions of
`kryptic-sh/actions`, pinned to an exact commit that Dependabot bumps, following
the org's migration plan. Nothing a user installs changes: the same archives,
checksums, crates and package channels are published.

## What moved

- Checks: `rust-checks`, in one job each for Linux, Windows and macOS. It
  follows `rust-toolchain.toml`, so clippy and the tests no longer run on latest
  stable. Formatting, cargo-machete, cargo-deny and cargo-audit run in the Linux
  job, the last two only when `changes` selects them. `distro` is as before: it
  runs in distro containers, which the actions cannot express.
- Release: a `preflight` job (tag against the workspace version, and a
  `github-release` dry run), `github-release` for the release itself, then
  `crates-publish` with a crates.io confirmation, and `aur-bin`, `brew-tap` and
  `scoop-bucket` in generated mode (the old templates under `pkg/` are gone).
  From actions v0.8.0 they read krypt-cli's `Cargo.toml` for the package's
  metadata; `aur-bin` writes the AUR repository's `LICENSE`, and
  `pkg/aur/.gitignore` still goes there.
- A `rehearse-release` job on `main` runs every publish action in dry-run, and
  `tag-release-status` gives the tag's verdict.

## Still open

- The first tag through the actions is the proof; see the backlog.
- The publish secrets move from organisation secrets to the `release`
  environment, set by the owner.

Delete this phase once a release has gone out through the actions.
