# Backlog

Work raised and not finished, decisions still open, and gaps in what has been
verified. Delete an entry when it ships; `git log` keeps the history.

## Decisions needed

### Require `CI result` before merging

`main` has no branch protection and no ruleset (checked 2026-11-28 with
`gh api repos/kryptic-sh/krypt/branches/main/protection` and `.../rulesets`), so
nothing makes a pull request wait for CI. Since pull requests now run only the
jobs their changes need, the individual check jobs are the wrong thing to
require: GitHub counts a required check that was skipped by its `if:` as
passing, so one that `changes` skipped would let the merge through, and matrix
job names such as `distro (arch)` make per-job requirements fragile. `CI result`
is the job made for it: it fails when a chosen job did not succeed or an
unchosen one ran. Requiring it would also block dependabot PRs until CI is
green. Whether to protect `main` at all is the owner's call; work lands on it
directly today.

### The distro digests no longer catch a new distro release

The `distro` matrix in `.github/workflows/ci.yml` used to run on rolling tags
(`archlinux:latest`, `debian:stable`, `ubuntu:latest`, `fedora:latest`) on
purpose, so a distro release that broke `krypt deps` turned it red. The images
are now pinned by index digest, so that early warning is gone until someone
refreshes the digests, by hand: nothing bumps them, since Dependabot's docker
ecosystem does not read workflow matrices and `.github/dependabot.yml` has no
docker entry. Options: a scheduled job that runs the same matrix on the rolling
tags, or a periodic digest refresh. Neither was done: the owner's rule pins
every image by digest, which rules out the rolling-tag job, and a refresh
schedule is a decision for the owner.

### `krypt <group> <name>` ignores `[meta] notify_backend`

`dispatch::run_in_group` builds its notifier with
`AutoNotifier::with_backend(NotifyBackend::Stderr)`, so `notify` steps in a
`[[command]]` always print to stderr. `krypt update` hooks build theirs with
`AutoNotifier::new(meta.notify_backend)` and do raise desktop notifications.
Nothing in the README or the schema docs says commands differ.

- **Honour the setting in dispatch too.** Consistent, but see the next entry: on
  Windows `auto` picks a modal dialog, which would stop a command mid-run until
  someone clicks it.
- **Keep stderr and document it.** No surprise dialogs, but `notify` steps in
  commands never reach the desktop, whatever the config says.

Verified by reading both call sites; the original dispatcher commit (`f9a207a`)
introduced the stderr pin without a stated reason.

### Windows notify backend is a blocking `MessageBox`

`notify::command_for(NotifyBackend::PowerShell, ..)` runs
`[System.Windows.Forms.MessageBox]::Show`, a modal dialog that does not return
until dismissed, so a hook or step that notifies waits on the user. A toast
(WinRT `ToastNotificationManager` from Windows PowerShell 5.1, or the BurntToast
module the module docs already rejected) would not block. None of these can be
observed on a headless CI runner, so any choice is verified by hand on a
desktop.

### Steps cannot interact with the terminal

`runner::RealProcessExec` gives every step `stdin` from `/dev/null` (unless it
is a `pipe` step) and captures `stdout`/`stderr`. Output of a `run` step without
`capture` is discarded, and a program that prompts reads EOF. The mxaddict
dotfiles already declare such a command: `system clearkeys` wraps a script whose
comment says it "requires interactive stdin confirm". Options: inherit the
terminal for `run` steps that have no `capture` (changes what users see for
every command), or add a per-step opt-in such as `interactive = true` (schema
change).

### CI lints on the pinned toolchain only

The `linux`, `windows` and `macos` jobs follow `rust-toolchain.toml` (through
`rust-checks`, with no `toolchain` input), so every job that builds Rust, the
`distro` containers and `build` included, runs the pinned release. A lint that
only a newer stable has is not seen until the pin moves. Options: a separate
stable clippy leg (the early warning back, at the cost of a red job whenever a
new lint lands), or leaving it. Nothing was run to measure what a stable leg
would flag today.

### Windows notifications use Windows PowerShell 5.1

`notify::command_for(NotifyBackend::PowerShell, ..)` spawns `powershell`, the
5.1 that ships with Windows, not PowerShell 7 (`pwsh`). The mxaddict dotfiles
standardise on PowerShell 7. `System.Windows.Forms` is available in both on
Windows, so `pwsh` first with a `powershell` fallback would work; it ties into
the MessageBox-versus-toast choice above.

## Bugs

Found by reading the code for [plan 02](plan/02-refactor.md), all in v0.8.0.
None was reproduced by running anything. The data-loss entries are being fixed
on `fix/data-loss`, for 0.8.1: delete them when it lands. The panic is in
plan 02.

### Data loss: `krypt relink` removes every file before it reads the config

`deploy::relink` runs `unlink`, then `link`, and only `link` loads
`.krypt.toml`. Triggers: a syntax error or unknown key, an unknown `${VAR}`, a
missing `src`, or no config at all (`resolve_config` returns `./.krypt.toml`, or
a `--config` path, without checking it). Lost: every deployed file still as
krypt wrote it, and with `--force` the edited ones too. Edited `[[template]]`
destinations are kept. A clean file has a copy in the repo, or in its history
when the missing `src` is the trigger. An edit removed by `--force` has none.

### Data loss: `krypt init --force` deletes the old repo before cloning

`init::prepare_repo_path` calls `remove_dir_all` first, then `gix_clone` runs.
Triggers: being offline, a mistyped URL or an SSH URL (gix has no SSH).
`--repo-path` may name any directory, `$HOME` included, and the "already exists"
error itself suggests `--force`. Lost: the whole directory. Unpushed commits,
uncommitted and untracked files have no copy.

### Data loss: `link` and `update` prune files that are still wanted

`deploy::prune` deletes each manifest entry the plan no longer produces, if the
file is still as krypt wrote it. Triggers:

- A literal `include` file, the directory of an include glob (`.krypt/*.toml`),
  or a `src_glob` directory, renamed upstream matches nothing, which is no
  error: `krypt update` deletes everything it declared. The content is in the
  repo under the new name.
- `krypt link` inside another checkout prunes the first repository's files,
  since the manifest is global. The sources are still in the first repository.
- A file just taken in by `krypt adopt`, and not yet in a `[[link]]` or (for a
  glob) not yet tracked, is deleted from `$HOME` by the next `link`. The only
  copy left is the one in the repo, untracked until it is added.
- A case-only rename of a source, on macOS or Windows: `link` writes the new
  name and then prunes the old one, which is the same file. A second `link`
  should write it back from the repo.
- `copy::plan_link` and `include::expand_includes_inner` drop glob errors with
  `filter_map(|r| r.ok())`, so an unreadable directory looks empty.
- `expand_includes_inner` does not escape the repo path in its glob, as
  `copy::literal_glob_root` does for `src_glob`. A repo moved to a path holding
  `[`, `*` or `?` matches no include.

A renamed plain `src` is safe: `SourceMissing` is returned before `prune`.

### Data loss: `krypt update` overwrites untracked files in the repo

`ensure_clean` uses `is_dirty`, which ignores untracked files, and the gix
checkout truncates whatever is at a path it writes. Trigger: upstream adds a
path that exists untracked in the local repo, such as a file `adopt` imported
and nobody committed. Lost: the local content, with no copy.

### Data loss: `krypt setup` writers drop content

- `write_gitconfig` drops comments, blank lines, keys with no `=`, and lines
  before the first section.
- `write_env` replaces the whole file with the answers. It also quotes only
  values with whitespace and escapes nothing, so `"`, `$`, `;` or a backtick in
  an answer changes what the shell runs.
- `generic_template` renders the repo's template over the destination again, so
  edits made there since the last `setup` are lost.
- `atomic_write` creates a new file, so the destination's mode is reset.

Lines that came from the template have a copy in the repo. Local edits and
additions have none.

### `krypt setup` drops the answers of a section with no template

A `[prompts.*]` section that no `[[template]]` names is asked, counted as run
and never written.

### `krypt doctor` does not check `src_glob` sources

`doctor::check_link_sources` reads only `src`. A `src_glob` directory that is
gone still reports "all N exist".

### `[paths]` overrides do not reach step args or command predicates

`include::load_with_includes` calls `resolve_step_vars` with a plain
`Resolver::new()`. A `${NAME}` defined only under `[paths]` fails the load as an
unknown variable, and an overridden built-in keeps its default.
`dispatch::run_in_group_with` and `dry_run_plan` build `DefaultPredicateEnv`
without the overrides too; `hooks` applies them.

### `krypt setup --dry-run` ignores `read_var`

`cmd_setup` passes empty destinations under `--dry-run`, so `resolve_default`
cannot read the current value. With `--yes`, a field whose only default is
`read_var` fails in the dry run and works in the real one.

### `adopt --src` can suggest the wrong `dst`

`adopt::build_link_suggestion` prints `${HOME}/<src>` whenever the destination
ends with `src`. `krypt adopt /etc/pacman.conf --src etc/pacman.conf` suggests
`${HOME}/etc/pacman.conf`.

### `krypt <group>` flag handling

`cmd_external` rejects `--all`, which its own listing tells the user to pass,
and `--help`, which the `Command::description` docs promise. A trailing
`--config` with no value is ignored. `krypt paths --config` with a missing file
is ignored too.

### A typo in `krypt deps` selects nothing and succeeds

`--group` with an unknown name installs nothing and exits 0. A
`required_platforms` value such as `"Linux"` filters the group out everywhere:
nothing validates it.

### `krypt doctor` exits 0 with a check that needs attention

`DoctorReport::is_all_green` leaves out `hooks` and `package_manager`, while
`render_text` counts their warnings. A hook that never runs prints "1/11 checks
need attention" and exits 0.

### A non-UTF-8 environment variable panics krypt

`Resolver::new` and `Resolver::for_platform` collect `std::env::vars`, which
panics on a key or value that is not valid Unicode.

### `krypt update` ignores checkout collisions

`gix_ff_pull` discards the outcome of `gix::worktree::state::checkout`, which
lists collisions there and does not return an error for them. It also moves the
branch ref before the checkout, so a failed checkout leaves a tree that the next
run calls dirty. No test covers a successful fast-forward.

### `file://` clones need `git-upload-pack` on `PATH`

gix's local transport spawns `git-upload-pack`, so `krypt init <file://...>`
(and `init::tests::clone_from_local_file_url`) fails with "program not found"
where only `git` is on `PATH`. Scoop's git is such a case: it shims `git` but
not `git-upload-pack`, which sits in its `cmd` folder; Git for Windows' own
installer puts that folder on `PATH`. Seen on a Windows machine after moving
from winget's git to scoop's. Options: find `git-upload-pack` next to the `git`
on `PATH` (following a scoop shim), or document it. HTTPS clones are unaffected.

## Deferred

### Styled output and progress indicators

Raised 2026-11-28: command output is plain `println!` text and looks bland, and
the slow steps show nothing while they run. Wanted: styled output (colour,
symbols, aligned status lines) across the commands, and progress indicators on
the steps that take a while: the clone in `krypt init`, the fetch and checkout
in `krypt update`, package installs in `krypt deps`, and any other long step.

What exists today: every gix call passes `gix::progress::Discard` (`init.rs`,
`update.rs`), so gix's own progress reporting is thrown away rather than shown.
Package installs go through `PackageManager::run` in `krypt-pkg`. `console`,
`anstyle` / `anstream` and `owo-colors` are already in `Cargo.lock` through
clap, dialoguer and color-eyre, but `krypt-cli` does not depend on any of them
directly, and a progress-bar crate such as `indicatif` would be a new
dependency, which is the user's call.

Constraints: colour and spinners must turn off when stdout is not a terminal and
under `NO_COLOR`, so piped output and CI logs stay clean. The `insta` snapshot
tests in `krypt-cli` pin the current text and will need updating alongside.
Package managers that prompt (`sudo`, `paru`) must keep the terminal to
themselves while they run, so a spinner cannot draw over them.

### Release workflow trusts moving action tags

`.github/workflows/ci.yml` pins the kryptic-sh/actions steps to an exact commit,
but the third-party actions it still uses float on major tags
(`actions/checkout`, `actions/upload-artifact`, `actions/download-artifact`,
`Swatinem/rust-cache`); `actions/download-artifact` runs in the job that holds
`contents: write`. Pinning them to commit SHAs (with Dependabot bumping them)
would close it. Raised while ruling out a compromised release; nothing was found
wrong.

### `link` does not name the conflicts it skips

`krypt link` and `krypt update` print only a count ("conflicts skipped: N"), so
finding which destinations those are means re-deriving every entry's destination
by hand. `krypt diff` does not help for a destination krypt never recorded,
since it walks only the manifest. Listing each skipped `dst` (at least under
`--dry-run`) would make the count actionable.

### Pruning leaves empty destination directories behind

When a `[[link]]` entry is dropped from the repo, `link`/`update` prune its
deployed files but not the directories krypt created for them: retiring the
mxaddict dotfiles' `.config/swaync/**/*` link on 2026-11-02 left an empty
`~/.config/swaync/`. Removing a directory after a prune only when it is empty
and krypt created it would need the manifest to record created directories,
which it does not today.

### Upgrade `gix` past 0.84

`krypt-core` pins `gix` 0.84, the release the old stash fork was based on.
crates.io has 0.91, which replaces the per-module error types
(`gix::open::Error`, `gix::clone::Error`, `gix::remote::fetch::Error`, …) with a
single `gix::Error`, so `UpdateError` and `InitError` need reworking and their
variants mostly collapse. Checked 2026-11-27 by building against 0.91: the
compile errors were all in `update.rs`, `init.rs` and `copy.rs`.

It would also clear the heapless 0.8.0 unsound advisories (RUSTSEC-2026-0574 to
-0582), which reach `krypt-core` through `gix` → `gix-hash` → `faster-hex` 0.10
and are patched only in heapless 0.9.4; they are allowed warnings, so
cargo-audit and cargo-deny pass. Whether a newer `gix` moves to `faster-hex` 2.x
was not checked.

### Battery reading on macOS and Windows

`battery::default_reader` returns `UnsupportedReader` off Linux, so
`krypt battery report` / `log` only work there. Needs an IOKit reader (macOS)
and `GetSystemPowerStatus` (Windows); neither is observable on CI runners, which
have no battery.

### `krypt battery log` timestamps shell out to `date(1)`

`format_timestamp_local` runs `date "+%Y-%m-%d %H:%M:%S"` to match the old bash
script, and writes `epoch:<secs>` when that fails. Windows has no `date`
executable unless Git's `usr\bin` is on `PATH` (the GitHub runner has it, so CI
never sees the fallback). Formatting local time natively needs a time-zone
crate; `jiff` is already in `Cargo.lock` through `gix`, but depending on it
directly is a new direct dependency and needs a yes first. Low impact today,
since logging a battery reading only works on Linux.

### README and CONTRIBUTING.md lag the code

The architecture table in `README.md` calls `krypt-platform` a placeholder that
exposes only a version constant, but it has the `process` module. The pre-push
commands under "Development" in `CONTRIBUTING.md` are weaker than CI's: no
`--locked` or `--all-features`, `cargo test` instead of nextest, and no machete,
deny, audit or `ci-scope.py --self-test`.

## Unverified

- **Scoop's behaviour is pinned by hand, not by CI.** Everything `Scoop` relies
  on — exit 0 on every failure, `scoop export` JSON, `scoop cat` printing JSON
  only for a known app, one unknown app aborting a multi-app `scoop install` —
  was observed against Scoop 0.5.3 on one Windows 11 machine and is encoded in
  mocks. No CI job installs scoop, so a scoop release that changes any of it
  goes unnoticed. The `Install failed` filter in `scoop::export` comes from
  reading `scoop-list.ps1`, not from a failed install.
- **The Windows `PATH` refresh in `krypt deps` has not been seen end to end.**
  `RealRunner::refresh_path` is tested against the real registry (a runner
  started with only `System32` finds `powershell` after it), and `install_deps`
  is tested to refresh between an install and a later `cargo:` entry, but no
  real run has installed rustup through scoop and then built a `cargo:` entry.
  The refresh only appends: a directory an install removed from the registry
  `PATH` stays until krypt exits.
- **Untrusted Homebrew taps in `--check`.** Homebrew ignores formulae from a tap
  until `brew trust --tap <tap>`. On Linuxbrew 4.6.20 `brew tap` of an untrusted
  tap exits 1, so `Brew::exists` reports its packages missing; on the 2026-09-15
  macOS runner the same check found them, while `brew install` would have
  skipped them. Not reproduced on a Mac; a trust check (e.g.
  `brew trust --json`) would make the answer independent of the brew version.
- **Brew casks as installed.** `Brew::is_installed` runs `brew list --versions`
  for casks too; verified by the dotfiles deps workflow's idempotent `core`
  install on macOS (Alacritty is a cask), not by a krypt test.
- **Re-deploying over a read-only file on Windows.** `copy::copy_atomic`
  finishes with `fs::rename(tmp, dst)`. `fs::copy` carries the read-only
  attribute across, and renaming over a read-only destination fails on Windows,
  so a repo file marked read-only may deploy once and then fail on every later
  `link`. Inferred from the code; not reproduced.

- **Close phase 01.** v0.8.0 went out through the shared actions (run
  51203300281), so delete `docs/plan/01-shared-actions.md`, mark its line in the
  index done, and drop the pointer to it in the header comment of `ci.yml`.
- **The publish secrets move to the `release` environment.**
  `CARGO_REGISTRY_TOKEN`, `AUR_SSH_KEY`, `BREW_SSH_KEY` and `SCOOP_SSH_KEY` are
  organisation secrets today. The jobs that read them run in the `release`
  environment, which only `v*` tags may deploy to; the owner moves each secret
  into that environment's secrets.

  `tag-release-status` only runs for `event_name == 'push'`, so a
  `workflow_dispatch` on a `v*` tag publishes with no verdict (the same in lyr
  and tmxr).

  `.github/scripts/ci-scope.py` still has `pkg/homebrew/krypt.rb.in`, now a file
  that does not exist, as a self-test path (harmless: it only has to be a `pkg/`
  path).

## Not bugs

- **`cargo audit` warns about `heapless` 0.8.0 being unsound** (nine advisories,
  RUSTSEC-2026-0574 onward). It comes in through gix-hash → `faster-hex` 0.10.1,
  which declares heapless under
  `[target.'cfg(not(feature = "alloc"))'.dependencies]`. Cargo does not evaluate
  features in a target cfg, so heapless always lands in `Cargo.lock`, but
  gix-hash builds faster-hex with `std` (which enables `alloc`), so faster-hex's
  only heapless use (`String`/`Vec` in `encode.rs`, under
  `#[cfg(not(feature = "alloc"))]`) is compiled out. The advisories cover
  `Deque`, `IndexMap`, `Spsc` and other types nothing in the tree uses. Checked
  2026-11-28 against faster-hex 0.10.1 and gix-hash 0.25.1; it goes away with
  the gix upgrade if newer gix-hash moves to faster-hex 2.x.
- **Defender quarantines the v0.6.0 and v0.6.1 Windows `krypt.exe`** as
  `Trojan:Win32/Bearfoos.B!ml`, a false positive. Checked on 2026-11-13: the
  release zip is what CI built for the tag (hash matches `SHA256SUMS`, the
  release job log and scoop-bucket), and two rebuilds of the same source on the
  `test/defender-rebuild` branch, one restoring the release job's `rust-cache`
  entry and one with no cache, both scan clean and differ from the release only
  in the link timestamp and PDB GUID; `.text` and every other section match byte
  for byte. The verdict is tied to the release file's hash, not its code.
  Machines that hit it need the detection allowed in Windows Security; a
  submission to Microsoft as a false positive or code-signing the Windows build
  would stop it recurring.
- **`paru` reinstalls the old `krypt-bin` right after a release.** The `aur-bin`
  job pushes the new PKGBUILD to the AUR git repo, but the AUR RPC (and cgit)
  kept reporting the previous version for a while after v0.5.0, and
  `paru -S krypt-bin` trusted it and reinstalled 0.4.4.
  `paru -S --redownload --rebuild krypt-bin` refetches the PKGBUILD and gets the
  new one. To check what was actually pushed, read
  `git ls-remote https://aur.archlinux.org/krypt-bin.git`, not the RPC.

## Coverage gaps

- **Not reviewed** beyond a scan for platform-specific code (`cfg`, direct env
  reads, process spawns, path separators): `update` (gix pull), `setup` template
  writers, `adopt`, `doctor`, `deploy` manifest handling, `include`.
- The `x86_64-unknown-linux-musl` and `aarch64-unknown-linux-gnu` release
  targets are compiled by the `build` job but no tests run on them.
- `unix_mode_is_preserved` in `tests/copy_engine.rs` is Unix-only by nature
  (Windows has no mode bits); no Windows counterpart checks file attributes.
