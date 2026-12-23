# `krypt deps` is barely tried on brew, scoop and winget

2026-09-15

No CI job here runs `krypt deps` against brew, scoop, winget or `cargo:`
entries. The dotfiles repository's `deps` workflow runs `--check` and installs
its `core` group with brew on macOS and Scoop on Windows, using a published
krypt, so a change here is not tried before its release. Not covered:

- **winget.** No workflow here or in the dotfiles repository runs it.
- **Scoop's behaviour.** What `scoop.rs` relies on was observed against Scoop
  0.5.3 on one Windows 11 machine and is encoded in mocks. The `Install failed`
  filter comes from reading `scoop-list.ps1`, not from a failed install.
- **The Windows `PATH` refresh.** `RealRunner::refresh_path` is tested against
  the real registry, and `install_deps` is tested to refresh before a later
  `cargo:` entry, but no real run has installed rustup through Scoop and then
  built one. The refresh only appends: a directory an install removed from the
  registry `PATH` stays until krypt exits.
- **Untrusted Homebrew taps in `--check`.** Homebrew ignores formulae from a tap
  until `brew trust --tap <tap>`. On Linuxbrew 4.6.20 `brew tap` of an untrusted
  tap exits 1, so `Brew::exists` reports its packages missing; on the 2026-09-15
  macOS runner the same check found them, while `brew install` would have
  skipped them. Not reproduced on a Mac. A trust check (e.g.
  `brew trust --json`) would make the answer independent of the brew version.
- **Casks as installed.** `Brew::is_installed` runs `brew list --versions` for
  casks too. The dotfiles `core` brew list, the one installed, has no cask, so
  no job tries this on a real one.
