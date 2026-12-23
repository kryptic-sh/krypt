# Changelog

All notable changes to this project will be documented in this file. The format
is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/). This
project adheres to [Semantic Versioning](https://semver.org/) once it reaches
0.1.0; the 0.0.x series is a churn phase where breaking changes may land on
patch bumps.

## [Unreleased]

## [0.8.1] - 2026-12-23

**This release fixes cases in which krypt deleted or overwrote your files.
Install 0.8.1 before you run krypt again.**

### What to do

"The repo krypt deploys from" is the one `krypt link` or `update` uses outside
any checkout: usually the one `krypt init` recorded, or your only checkout.

1. **Until 0.8.1 is installed, do not run:**
   - `krypt relink`, or `krypt init --force`;
   - `krypt link` or `update` from a second checkout; with the repo moved; with
     an `include` or `src_glob` that matches nothing or cannot be read; with
     adopted files that are not declared and tracked yet; or after renaming a
     destination only in case or to another path to the same file;
   - `krypt link`, `update` or `unlink` while a directory you deploy into is a
     link into a repo;
   - `krypt unlink` with adopted files that were never deployed;
   - `krypt update` with untracked files in the repo, or `krypt setup` over a
     file holding lines of your own;
   - `krypt adopt` with uncommitted changes to sources in the repo, from a
     checkout other than the one krypt deploys from, or after a `link` or
     `update` that failed.
2. **If you moved your repo and changed files in it,** run `krypt diff` before
   the first `link` or `update`, and copy aside what it lists as `drifted`, and
   any file the repo newly declares that already exists. That first run drops
   the records of conflicting files, so `diff` no longer lists them.
3. **If you ran `krypt adopt` from a checkout other than the repo krypt deploys
   from,** read `git status` and `git diff` there first, and restore what you
   did not change yourself: 0.8.0 may have deleted or overwritten sources
   through a linked directory. Then commit and push, before the first `link`,
   `update` or `relink`.
4. **Files you imported with `krypt adopt` and have not deployed since:** 0.8.1
   cannot recognise those that 0.8.0 or earlier imported. Before you run `link`,
   `update`, `relink` or `unlink`, keep a copy of them, add their `[[link]]`,
   and get it and the files, tracked, into the repo krypt deploys from: from
   another checkout, commit and push them.
5. **Then deploy.** If krypt deploys from its own clone and you work in another
   checkout, run `krypt update`, not `krypt link`; otherwise run `krypt link` in
   your checkout. After a move (step 2), `krypt link --force`, in the repo krypt
   deploys from, then replaces what still conflicts with the repo's version,
   once: it overwrites every conflict, a linked repo's own files included.
6. **If files are already missing or changed,** see `Fixed`.
7. **You are done** when `krypt link --dry-run`, in the repo krypt deploys from,
   shows no `conflicts skipped`, and `would write` equals
   `idempotent re-deploys` (a missing line means 0). A conflict that is left is
   a file that differs from the repo's, often one you edited: take it in with
   `krypt adopt <file>` (from another checkout, then commit, push and
   `krypt update`), or leave it. `--force` overwrites it. If `adopt` answers
   `repo already has …` or prints a `[[link]]` block, krypt has no record of the
   file: merge the two by hand.

### Changed

What 0.8.0 did and this release refuses or holds back:

- **`link`, `update` and `relink` delete nothing, and say why, while the config
  may be missing entries you still want:** the deployed files came from another
  repo that is still there, an `include` matches no file, or a `src_glob` they
  came from matches none. Run krypt from the other repo, restore what is
  missing, or remove the `include` or `[[link]]` you no longer want; an optional
  `include` needs an empty file that matches it. If this repo replaces the other
  one and is the one `krypt init` recorded, run `krypt update`: it holds that
  one run, and later runs prune, so first copy or declare what you want to keep.
  `LinkReport::pruned_kept` counts held destinations too.
- **`link`, `update` and `relink` leave on disk the files of a repo that the
  manifest records and that has since been moved or deleted**, and one that
  differs from what the current repo declares is a conflict. **`krypt unlink`
  still deletes those you have not edited**, perhaps the only copies. If you
  moved your repo and changed files in it, follow steps 2 and 5 of `What to do`.
- **A destination whose `src` is an absolute path outside the repo is no longer
  pruned** when you drop it from the config: delete it yourself.
- **A directory that a `src_glob` or `include` cannot read is an error.** In a
  git repository, a `src_glob` still skips one that holds no tracked file.
- **`krypt update` stops at untracked files in its way** (see `Fixed`).
- **`krypt adopt` adopts nothing, and says why,** for a source edited in the
  repo since the deploy; for a file the manifest records with a source in
  another checkout, as a `link` run there can leave it; or, outside the recorded
  repo, for a file that is its own source through a linked directory. For the
  last two, pass `--repo-path` with the repo it was deployed from.
- **`unlink`, with `--force` or not, and `relink` without it, remove neither** a
  file `krypt adopt` imported that no deploy has written yet, nor a repo's own
  file reached through a linked directory. `link --force` and `relink --force`
  still overwrite both with a source that differs.

### Fixed

- **`krypt relink` no longer removes deployed files before it has loaded the
  config and opened every source** (since 0.1.0). A syntax error, an unknown
  `${VAR}`, a missing source or no config left them deleted. Fix the config and
  run `krypt link` to restore them; edits that `relink --force` removed are
  lost. A write that fails later still leaves files missing until its cause is
  fixed.
- **Pruning no longer deletes files whose entries only look removed** (since
  0.4.4): after `link` or `update` from another checkout or a moved repo, with
  an `include` or `src_glob` that matched nothing, with a directory that could
  not be read, or with `include` patterns in a repo whose path contains `[`, `*`
  or `?`. `relink` from another checkout did the same (since 0.1.0). Only files
  still as krypt had written them were deleted.
  - To tell: the run printed `pruned: N (removed …)`. With 0.8.1,
    `krypt link --dry-run` in the repo that declares the files writes nothing,
    and `would write` minus `idempotent re-deploys` counts those missing from
    disk (no `idempotent re-deploys` line means 0).
  - To restore: make sure the repo krypt deploys from declares them, and run
    `krypt link` there, or commit and push the change from your checkout and run
    `krypt update`. If the repo that had their sources is gone, they are only in
    whatever copy of it you have.
- **`krypt relink --platform` for another platform removes only what it writes
  again** (since 0.1.0). It removed every deployed file first; `krypt link`
  restores them.
- **Renaming a destination no longer deletes it** when the new name is the same
  file: only the case differs (macOS, Windows), or the path leads there through
  a linked directory (any system; since 0.4.4). Run `krypt link` again to
  restore it.
- **A file `krypt adopt` imported is no longer deleted or overwritten before it
  is deployed.** `unlink` and `relink` removed it (since 0.1.0), and so did a
  `link` or `update` in which no `[[link]]` produced it (since 0.4.4). The copy
  `adopt` made is in the repo, untracked unless you added it: look in
  `git status` and copy it back. A deploy now overwrites such a file with a
  differing source only with `--force`. Downgrading to 0.8.0 brings the old
  behaviour back. Library users can ask `ManifestEntry::is_never_deployed`.
- **krypt no longer deletes a repo's own files through a linked directory**,
  such as `~/.config/nvim` linked into the recorded repo or another checkout
  with a `.krypt.toml`, **nor, without `--force`, writes over uncommitted work
  there**, except edits that `adopt` in 0.8.0 or earlier took in there, which
  count as deployed (step 3 of `What to do`). `relink` and `unlink` (since
  0.1.0) and pruning (since 0.4.4) removed the sources, and deploying another
  repo wrote over them. `git status` and `git diff` in the linked repo show what
  was deleted or changed. `git restore <file>` brings back the last commit's
  version and discards what is there now, so read the diff first. Uncommitted
  changes that were lost cannot be restored.
- **`krypt init --force` no longer deletes the old repo** (since 0.1.0). It
  removed it before cloning, with every unpushed commit and uncommitted or
  untracked file; those are lost unless you have another copy. It now clones
  first, then moves the old directory aside to `<repo>.old` (`.old.1` and so on)
  for you to delete. A failed clone changes nothing.
- **`krypt update` no longer overwrites untracked files in the repo** (since
  0.1.0), such as one `krypt adopt` imported and you had not committed. krypt
  kept no copy. It now names each file in the way and stops before changing the
  branch or the working tree, unless the content is the same. It also stops at
  an untracked file or directory the checkout could not write past, which it
  used to report as updated, and replaces a tracked directory that a new commit
  turns into a file.
- **`krypt setup` no longer drops what only this machine has** (since 0.1.0).
  The `gitconfig` writer dropped comments, blank lines and keys with no value,
  the `env` writer every line it was not writing, and `generic_template`
  replaced the whole file, all with no copy kept. `gitconfig` and `env` now
  change only the lines of your answers (an `env` question left empty or skipped
  by `requires` loses its line). `generic_template` still replaces the file.
  Every writer now first copies a file it changes to `<file>.krypt-bak`
  (`.krypt-bak.1` and so on), keeping its mode.
- **`krypt adopt` no longer overwrites a source you edited in the repo** with
  the deployed file (since 0.1.0, then as `adopt-edits`). A source that changed
  since the deploy and differs is skipped with a warning: merge the two by hand.
  Committed changes that were overwritten are still in git; uncommitted ones are
  lost.
- **`krypt adopt` from a checkout krypt does not deploy from no longer counts
  the edit as deployed** (since 0.1.0, then as `adopt-edits`). The next `link`
  or `update` from the recorded repo wrote its own source over the file, so the
  edit was left only in your checkout: look for it there. With a directory
  linked into that checkout, the deploy wrote over the edit itself. The edit is
  now copied, but the file stays counted as edited, and `link` and `update`
  report a conflict until the recorded repo has it: commit and push it from your
  checkout, then run `krypt update`. Edits that 0.8.0 or earlier adopted still
  count as deployed: see step 3 of `What to do`.
- **A deploy that fails halfway records what it wrote** (since 0.1.0). The
  manifest kept the old records, so a later `krypt adopt` could copy a file that
  run had deployed over a source you had edited since; uncommitted changes there
  cannot be restored. After such a failure on 0.8.0, or one in which the
  manifest could not be saved (a full disk, say) or krypt was killed, run
  `krypt link` before you `adopt`. A failed copy now removes its temporary file.
- **The manifest records the repo by its absolute path.** `krypt link` run
  inside the repo recorded an empty one, and with a relative `--config` a
  relative one. The first deploy over such a manifest records the path and, if
  anything would be pruned, deletes nothing; **the next one prunes**, so before
  it, copy or declare what you want to keep of files that another repo deployed.
- **`krypt update` works on a machine with no git identity.** It failed unless
  `user.name` and `user.email` were set.

## [0.8.0] - 2026-12-23

### Added

- **`krypt --completions <SHELL>`** prints a completion script (bash, zsh, fish,
  powershell or elvish), **`krypt --man`** prints the man page, and
  **`krypt --man-dir <DIR>`** writes `krypt.1` and a page per subcommand into an
  existing directory. None of them reads a config, a repo or the home directory.
- **The AUR package and the Homebrew formula install bash, zsh and fish
  completions and every man page.** The Scoop package installs neither; its
  notes say how to enable the PowerShell completions.

### Changed

- **A GitHub Release's notes are now the version's section of `CHANGELOG.md`**,
  in place of GitHub's generated notes (a compare link, after any merged pull
  requests).
- **A prerelease tag (one with a hyphen, such as `-rc1`) no longer publishes to
  the AUR, the Homebrew tap or the Scoop bucket.** It still makes a GitHub
  Release, marked as a prerelease, and publishes to crates.io.
- **The package description is now "Cross-platform, config-driven dotfiles
  manager"** in the AUR package (which adds " (binary release)"), the Homebrew
  formula, the Scoop manifest, `krypt-cli` on crates.io and `krypt --help`.
- **The AUR, Homebrew and Scoop packages name
  <https://www.kryptic.sh/projects/krypt/> as krypt's homepage**, in place of
  the GitHub repository, and every crate on crates.io now lists it as its
  homepage.
- **The AUR package's maintainer is now `mxaddict <mxaddict@kryptic.sh>`**, in
  place of `mxaddict <mxaddict at kryptic dot sh>`, and the AUR repository's
  `LICENSE` is now the 0BSD license that Arch puts AUR package sources under, in
  place of a copy of krypt's MIT license; krypt itself is still MIT.
- **Every crate on crates.io now ships the MIT `LICENSE` text**; the packages
  had none.

### Removed

- **Intel macOS (`x86_64-apple-darwin`) is no longer built or published.** From
  this release there is no Intel macOS archive on the GitHub Release, and the
  Homebrew formula installs on Apple Silicon only (`aarch64-apple-darwin`). On
  an Intel Mac, build from source with `cargo install krypt-cli` (Rust 1.95 or
  newer); CI no longer builds that target. Earlier releases keep their Intel
  archives.

### Fixed

- `krypt` now builds against `serde_json` 1.0.157, past RUSTSEC-2026-0649, -0650
  and -0659, none of which krypt was exposed to. The lockfile also moves off the
  yanked `serde` 1.0.229 family (`serde`, `serde_core`, `serde_derive`), `sha2`
  0.11.2 and `pin-project-lite` 0.2.18.

## [0.7.0] - 2026-11-27

### Breaking

- **`krypt update` no longer auto-stashes, and `--no-stash` is gone.** A dirty
  dotfiles checkout now stops `krypt update` (and `krypt update --dry-run`) with
  "working tree has uncommitted changes": commit or discard them first. Scripts
  that pass `--no-stash` must drop the flag. In `krypt-core`,
  `UpdateOpts::no_stash`, `UpdateReport::stashed` and the auto-stash
  `UpdateError` variants are removed. Stash came from a `gix` fork whose
  upstream PR was declined; it returns once `gix` ships stash support (#44).

### Fixed

- **`cargo install krypt-cli` installs the current release again.** With the
  fork gone, `krypt-core` uses `gix` from crates.io, so `krypt-core` and
  `krypt-cli` publish there again; crates.io had been stuck at 0.2.0, which
  still failed `krypt init` on a fresh machine with "Could not open data at
  …/krypt/repo".
- `krypt` now builds against `url` 2.5.9, which fixes RUSTSEC-2026-0592:
  `Url::origin()` overflowed the stack on deeply nested `blob:` URLs.

## [0.6.1] - 2026-11-05

### Fixed

- **`krypt deps` runs `paru` as the invoking user, not through `sudo`.** On Arch
  with `paru` installed, every install ran `sudo paru -S …`, and paru refuses to
  install AUR packages as root, so any group with an AUR package failed. `paru`
  now runs unprivileged and raises its own privileges with `sudo` for the pacman
  step; `pacman` alone still runs through `sudo`.

## [0.6.0] - 2026-11-01

### Fixed

- **`krypt unlink` and `krypt relink` keep edited `[[template]]` destinations.**
  0.5.0 taught `link` to keep a template filled in on the machine, but `unlink`
  still treated one krypt had seeded as drift: `relink` exited 1 over it, and
  `relink --force` deleted it in the unlink half so the link half reseeded the
  blank template, wiping the per-machine values. `unlink` now leaves such a file
  on disk and in the manifest, even with `--force`, and reports it as
  `templates kept: N`; it no longer counts toward the exit code. Delete the
  destination to seed it again. `UnlinkReport` gains `templates_kept`.

## [0.5.0] - 2026-10-30

### Changed

- **Edited `[[template]]` destinations are no longer conflicts or drift.** A
  template seeds a per-machine file (a git identity, a monitor layout) that is
  meant to be edited in place, yet `krypt link` / `krypt update` counted every
  such file as a skipped conflict and exited 1, and `krypt diff` /
  `krypt doctor` reported it as drifted. `link` now reports them as
  `templates kept: N (edited on this machine)` and exits 0; `diff` lists them as
  `edited` without counting them dirty, and `doctor` as `N templates edited`.
  `--force` no longer overwrites them either — delete the destination to seed it
  again. An unedited template still follows changes to its source. `LinkReport`
  gains `templates_kept`, and `DriftRecord::is_local_edit` tells the two kinds
  of drift apart.

### Fixed

- The HTTPS transport `krypt init` / `krypt update` use now builds against
  `tokio` 1.54.1, which fixes RUSTSEC-2026-0386: `AsyncFd::new` and related
  constructors violated I/O safety.

## [0.4.4] - 2026-10-26

### Fixed

- **`krypt link` and `krypt update` forget files the config no longer deploys.**
  Removing a `[[link]]` or `[[template]]`, or deleting a file a `src_glob`
  matched, left its entry in the manifest forever, so `krypt diff` kept listing
  it and its deployed copy stayed behind. Such entries are now pruned: a copy
  still as krypt wrote it is deleted, one you edited is left in place, and the
  report counts both (`pruned: N (removed …, kept … edited, … already gone)`).
  `--dry-run` only counts, and a `--platform` override prunes nothing.

## [0.4.3] - 2026-10-22

### Fixed

- The HTTPS transport `krypt init` / `krypt update` use now builds against
  `rustls-webpki` 0.103.16 and `webpki-root-certs` 1.0.10, which fix
  RUSTSEC-2026-0382 and RUSTSEC-2026-0383: certificate verification could accept
  intermediates from the distrusted emSign roots.
- **`krypt link` and `krypt update` no longer skip a destination that already
  matches its source.** A file holding exactly the bytes krypt would write, but
  not the hash it last recorded (or never recorded at all), counted as a
  conflict on every run, so later changes to its source never deployed and
  `krypt diff` kept reporting it as `drifted` without `--force`. Such files are
  now re-deployed and recorded in the manifest.
- The release binary now builds against `rustls` 0.23.46, which fixes
  RUSTSEC-2026-0346 (`Debug` output exposing TLS secrets), RUSTSEC-2026-0347
  (data sent to the outer server after an ECH rejection), RUSTSEC-2026-0348
  (Brotli certificate decompression allocating up to 1 GiB before
  authentication) and RUSTSEC-2026-0349 (a ServerHello downgrading later
  connections to classical key exchange) in the HTTPS transport `krypt init` /
  `krypt update` use.
- **The Homebrew formula loads on Homebrew 7.** Homebrew now loads every formula
  in a tap for each OS and architecture when it taps it, and this one only had
  its URLs under `on_macos`, so `brew tap kryptic-sh/tap` failed with "invalid
  syntax in tap" and no kryptic-sh tool could be installed. The URLs moved out
  of `on_macos` and `depends_on :macos` keeps the formula macOS-only.

## [0.4.2] - 2026-09-21

### Added

- `[[hook]] when = "post-setup"`: `krypt setup` runs these after writing its
  templates (and when no prompt applies to the platform), for one-off machine
  setup such as turning on Windows Developer Mode. `krypt setup --skip-hooks`
  skips them and `krypt setup --dry-run` prints them instead of running them, as
  the same flags do for `krypt update`'s `post-update` hooks.
- `krypt_core::hooks`: `run(cfg, phase, skip, dry_run)` runs one phase's hooks,
  with the phases as `POST_UPDATE` / `POST_SETUP` / `PHASES`, failures as
  `HookError`, and `HookSummary` (still reachable as
  `krypt_core::update::HookSummary`).

### Changed

- `krypt doctor` counts the hooks of every phase, not only `post-update`, and
  warns about a hook whose `when` no command runs (e.g. a typo such as
  `post-setp`), which was silently never run.

## [0.4.1] - 2026-09-21

### Fixed

- Nothing changed for users. 0.4.0 was tagged, but a test that failed
  intermittently on Linux stopped its release pipeline before anything was
  published, so 0.4.1 is the first release carrying the changes listed under
  0.4.0.

## [0.4.0] - 2026-09-21

### Added

- Scoop entries in `[[deps]]` can name the bucket they come from, e.g.
  `scoop = ["git", "extras/alacritty", "nerd-fonts/Hack-NF-Mono"]`. `krypt deps`
  and `krypt deps --check` add the buckets that are not added yet before looking
  the apps up or installing them, installing git through scoop first when git is
  not on `PATH` (scoop clones buckets with it). Buckets `scoop bucket known`
  lists are added by name; any other takes its URL from the new `scoop_buckets`
  table on the group, e.g.
  `scoop_buckets = { kryptic-sh = "https://github.com/kryptic-sh/scoop-bucket" }`.
  An entry whose bucket cannot be added is reported failed (missing under
  `--check`) instead of being passed to scoop.

### Changed

- Every command that reads `.krypt.toml` finds it the same way: `--config` when
  given, else `.krypt.toml` in the current directory, else the repo `krypt init`
  recorded in the tool config. `link`, `relink`, `deps`, `validate`, `paths` and
  `notify` used only the current directory, so they failed outside the repo;
  `setup` already worked this way; `menu` and `krypt <group> <name>` preferred
  the recorded repo over the current directory and now prefer the current
  directory.
- `krypt adopt` and `krypt adopt-edits` are one command. `krypt adopt` with no
  paths copies the edits of every changed deployed file back to the repo, as
  `adopt-edits` did; `krypt adopt <path>...` adopts the edits of each named file
  krypt deployed and imports each other one as a new repo file, printing its
  `[[link]]` block, as `adopt <path>` did for one file. `adopt-edits` remains an
  alias. `--src` still names a new file's source and takes exactly one path.
- `krypt adopt` with no paths leaves changed `[[template]]` destinations alone
  and says how many: they hold per-machine values (a git identity) that
  `adopt-edits` copied over the committed template. Naming one adopts it.

### Fixed

- `krypt adopt` and `krypt adopt-edits` always wrote into
  `${XDG_CONFIG}/krypt/repo`, ignoring the repo the tool config recorded, and
  created that directory when the repo lived elsewhere. They now use the repo
  every other command finds (see Changed) and refuse, naming `--repo-path`, when
  there is none.
- `krypt adopt --dry-run` printed "adopted edits for N entries"; it now says
  "would adopt" per file.
- `krypt deps` with scoop installed nothing: scoop exits 0 and
  `scoop list <app>` always prints a header, so every app counted as installed.
  Scoop exits 0 for failures too (an unknown app, a failed bucket add), so
  `krypt deps` also reported apps it never installed as installed, and `--check`
  reported unknown apps as found. Installed apps and added buckets are now read
  from `scoop export`, an app exists when `scoop cat` prints its manifest, and
  an install is confirmed against `scoop export` afterwards, reporting only the
  apps scoop did not install as failed. Each app gets its own `scoop install`:
  given several, scoop installs none of them when one is unknown. `scoop list`
  also matched by substring (`git` matched `lazygit`); names now match exactly,
  ignoring case.
- `krypt update --dry-run` pulled for real: it fetched, auto-stashed a dirty
  working tree, fast-forwarded the branch and checked the new tree out, and only
  `link` and the hooks were dry. It now fetches and stashes nothing, says
  whether the real run would auto-stash (and refuses under `--no-stash`, as the
  real run would), and plans `link` and the hooks against the current checkout.
- On Windows, `krypt deps` could not run a program an earlier install in the
  same run had put on `PATH`: installers add to the `PATH` in the registry,
  which a running process does not see, so `cargo:` entries failed with "program
  not found" after scoop installed rustup. After each install krypt now adds the
  registry `PATH`'s new directories to the `PATH` its later commands get.

### Breaking

- `krypt_pkg::manager::PackageError` has a new variant `NotInstalled`, and
  `krypt_pkg::deps::DepGroup` and `krypt_core::config::DepsGroup` a new field
  `scoop_buckets`.
- `krypt_pkg::manager::MockRunner::with` registered for a call it already has
  now queues a second response instead of replacing the first.
- `krypt_core::adopt::AdoptEditsOpts` has a new field `only`, and
  `AdoptEditsReport::adopted` is a `Vec<Adopted>` instead of a count, with new
  fields `templates_skipped` and `unmatched`.
- `krypt menu` and `krypt <group> <name>` read `.krypt.toml` in the current
  directory before the recorded repo's.
- `krypt_pkg::manager::Runner` has a new required method `refresh_path`, and
  `RealRunner` is no longer a unit struct: build it with
  `RealRunner::default()`.

## [0.3.0] - 2026-09-19

### Added

- `platform` on `[[link]]`, `[[template]]` and `[[command]]` accepts a list,
  e.g. `platform = ["linux", "macos"]`, so an entry shared by several OSes no
  longer has to be repeated once per OS. A single string still works; an empty
  list is rejected at parse time.
- `cargo:<crate>` entries in any `[[deps]]` manager list (e.g.
  `apt = ["curl", "cargo:hjkl"]`) are installed with `cargo install --locked` on
  that manager's systems, so a Rust tool missing from a distro's repositories
  can still be listed per manager.
- `krypt deps --check` asks each package's manager whether it can install the
  package (`pacman -Si` then the AUR RPC, a simulated `apt-get install`,
  `dnf repoquery --whatprovides`, `brew info --json=v2` (tapping a
  `user/repo/name` tap first; a disabled formula or cask counts as missing),
  `scoop info`, `winget show`, `cargo info`) and exits 1 when any is unknown,
  without installing anything.

### Changed

- `krypt deps` installs each group with the first detected manager that lists
  packages for it, instead of using only the first detected manager for every
  group. On Windows with scoop installed, groups listed only for winget were
  skipped as "no packages for this manager"; they now install through winget.
  `--manager` still restricts the run to one manager. The `manager:` line lists
  every manager that was used.
- `src_glob` link entries now deploy only **git-tracked** files when the
  dotfiles repo is a git checkout. Previously the glob matched the whole working
  tree, so a deployed config dir that a plugin manager populates in place (TPM
  under `.config/tmux/plugins/`, fisher under `.config/fish/`, lazy.nvim, build
  artifacts) had those hundreds of untracked files copied to the destination. A
  non-git repo still matches the working tree, so non-repo fixtures are
  unaffected.

### Breaking

- `krypt_core::config::{Link, Template, Command}::platform` and
  `krypt_core::dispatch::DispatchListEntry::platform` are now
  `Option<Platforms>` instead of `Option<String>`.
- `krypt_pkg::manager::PackageManager` has a new required method `exists`, and
  `krypt_pkg::deps::DepsReport::manager_used: String` is now
  `managers_used: Vec<String>`.

### Fixed

- `krypt deps` with dnf now recognises a package installed under another name
  that provides the listed one. It queried `rpm -q <name>`, so Fedora's `wget`
  (installed as `wget2-wget`) was reinstalled on every run.
- `krypt deps` with brew now recognises installed casks (e.g. `alacritty`,
  `firefox`) as installed. It queried `brew list --formula`, so every cask was
  reinstalled on each run and never reported as already installed.
- `krypt deps` runs pacman, apt and dnf directly when `sudo` is not on `PATH`,
  as in Arch, Debian and Ubuntu container images where you are already root. It
  always prefixed `sudo` and failed with "program not found".

- `krypt setup` now resolves `[[template]]` entries the way `krypt link` does. A
  template's `src` is read from the repo instead of the current directory, so a
  `generic_template` section no longer fails with "No such file or directory"
  when run outside the repo (including through the tool-config fallback).
  `[paths]` overrides now apply to `dst`, a `dst` that fails to resolve is an
  error rather than a literal `${VAR}` path, and a section whose templates are
  all gated to other platforms is skipped instead of asking questions whose
  answers would be written to a file `link` never deploys on this OS.
- `krypt <group> <name>` now runs the `[[command]]` entry declared for the
  current platform when the same group and name are repeated, falling back to
  the entry without a `platform`. Previously dispatch took the first entry by
  name, so a Windows variant declared after a Linux or platform-less one was
  unreachable. `krypt <group>` lists only the entry that would run.
- `krypt deps` with winget now passes `--id <pkg> --exact` to `winget list` and
  `winget install`. winget matches IDs by substring otherwise, so a package
  could be reported installed because a longer ID was (e.g. `OpenJS.NodeJS`
  matching `OpenJS.NodeJS.22`).
- `krypt deps` with winget no longer reports a failure when `winget install`
  exits with `APPINSTALLER_CLI_ERROR_UPDATE_NOT_APPLICABLE` (`0x8A15002B`),
  which winget returns for a package that is already installed and current.
- The release binary now builds against `h2` 0.4.19 and `rustls` 0.23.45, which
  fix RUSTSEC-2026-0258 (unbounded empty DATA frames) and RUSTSEC-2026-0285 (TLS
  1.3 handshake messages accepted across encryption levels) in the HTTPS
  transport `krypt init` / `krypt update` use.
- `krypt link --platform <os>` (and `relink`) now filters `platform`-gated
  `[[link]]` / `[[template]]` entries by the overridden platform. Previously it
  filtered by the host OS while resolving paths for the override, so previewing
  a Linux deploy from Windows failed on the first `${WIN_APPDATA}` destination.
- `krypt deps`, `krypt setup`, `krypt paths` and `krypt notify` now read the
  files listed in `include`, like `link`, `validate` and command dispatch
  already did. Previously they parsed only the top-level `.krypt.toml`, so
  `[[deps]]` groups kept in an included file were silently ignored and
  `krypt deps` installed nothing.
- `pipe` steps no longer hang when the program writes output while its input is
  still arriving (a streaming filter such as `cat` or `sed` fed more input than
  the OS pipe buffer holds). The runner wrote all of stdin before reading any
  output, so both sides blocked once the pipes filled.
- On Windows, `[[command]]` / `[[hook]]` steps, `krypt deps` and `krypt notify`
  can now run programs installed as `.cmd` / `.bat` shims, such as `scoop` and
  npm global tools. `command_exists:` already found them through `PATHEXT`, but
  spawning looked only for `<name>.exe` and failed with "program not found" — so
  `krypt deps` failed on any machine with scoop installed, since scoop is the
  preferred Windows manager. Programs are now resolved with the same lookup
  (`krypt_platform::process::command`).
- `krypt battery log` and `krypt battery clear` without `--log-file` now find
  the default `~/.local/log/bathist.log` through `USERPROFILE` on Windows, like
  every other `${HOME}` path. They read `$HOME` directly and failed with "HOME
  environment variable not set" in a normal Windows shell.
- `src_glob` links now match when the dotfiles checkout's own path contains `[`,
  `]`, `*` or `?`. The repo path was joined into the glob pattern unescaped, so
  a checkout at e.g. `~/src/dots[old]` read `[old]` as a character class and the
  entry silently deployed nothing.

### CI / Build

- The `build` job now runs on every push, pull request and dispatch instead of
  only on tags. The test matrix runs on latest stable, so this is the only job
  that compiles the `rust-toolchain.toml` toolchain and the musl, aarch64-linux
  and Intel macOS targets; a break there previously first appeared as skipped
  publish jobs on a release tag. `release` and the publish jobs stay tag-gated.
  Archive names replace `/` in branch refs such as `74/merge`.
- A `distro` matrix runs the test suite and `krypt deps` inside Arch, Debian,
  Ubuntu and Fedora containers on the pinned `rust-toolchain.toml` toolchain:
  manager detection, `--check` accepting a real package and rejecting a missing
  one, an install as root without sudo, and an idempotent re-run. `build` now
  waits for it.

## [0.2.2] - 2026-05-18

### Fixed

- `krypt init` now creates the destination's parent directory before handing off
  to `gix::prepare_clone`. Previously, running `krypt init <url>` on a fresh box
  (where the default repo path `$XDG_CONFIG_HOME/krypt/repo` has no pre-existing
  `krypt/` parent) failed with a cryptic `"Could not open data at <dest>"` error
  from gix.

### Changed

- `publish-crates` CI job now only publishes `krypt-platform` + `krypt-pkg` to
  crates.io; `krypt-core` + `krypt-cli` are skipped until upstream
  [GitoxideLabs/gitoxide#2603] (gix-stash plumbing) merges and we can repoint
  the gix dep back to crates.io. AUR / brew / scoop / GH Releases continue to
  ship the full binary built from the fork. Tracking: #56.

### Docs

- Standardized README to the kryptic-sh org convention.

## [0.2.1] - 2026-05-18

CI consolidation, env var interpolation, auto-stash via the upstream gix-stash
fork, and Scoop bucket distribution.

### Added

- `${VAR}` interpolation in `[[command]]` and `[[hook]]` step args. After
  include expansion, every `run`, `pipe`, `notify`, and `input` arg is scanned
  for `${VAR}` tokens and resolved eagerly (at config-load time, before any step
  runs). Resolution order: krypt-internal built-in var (e.g. `${HOME}`,
  `${XDG_CONFIG}`, `${LOCAL_BIN}`) first; process env var second; unknown → hard
  error citing file + location + var name. Escape: `\${VAR}` produces a literal
  `${VAR}`. Runtime `{name}` / `{0}`..`{9}` / `{stdin}` placeholders are
  unaffected. New public API: `krypt_core::config::resolve_step_vars` +
  `ConfigError::UnknownStepVar` (closes #55).
- Auto-stash in `krypt update`: when the dotfiles working tree has uncommitted
  changes at pull time, krypt stashes them via `gix-stash`, pulls, and pops the
  stash back on top. Opt-out with `--no-stash`. Conflicts surface as
  `AutoStashConflict { stash_oid }` so the user can apply manually (closes #44).
- Scoop bucket distribution: release tags now publish the krypt manifest to
  `kryptic-sh/scoop-bucket`, alongside the existing AUR / brew / crates.io
  channels.
  `scoop bucket add kryptic https://github.com/kryptic-sh/scoop-bucket && scoop install krypt`
  works on Windows.
- `.github/ISSUE_TEMPLATE/design_proposal.md` issue template (closes #49).

### Fixed

- `krypt validate` now runs the full `load_with_includes` pipeline instead of
  bare `parse_file`. Previously a config with a typo'd `${TYPO_VAR}` would pass
  `krypt validate` (exit 0) and only error at first dispatch.

### Changed

- **Breaking**: unknown `${VAR}` tokens in step args now produce a config-load
  error instead of a `warn + pass-literal` log. Any TOML in the wild relying on
  warn-and-pass-literal behaviour will now fail at `krypt` startup rather than
  silently passing garbage to the subprocess.
- Switched `gix` dep to the `mxaddict/gitoxide` fork (branch `feat/gix-stash`)
  to pick up the new `gix-stash` plumbing crate ahead of upstream
  [GitoxideLabs/gitoxide#2603]. Will switch back to crates.io once the upstream
  PR lands.
- `cargo-deny` config: `wildcards = "warn"` (was `"deny"`) and
  `unknown-git = "deny"` with an `allow-git` entry for the gitoxide fork —
  temporary relaxations while the gix dep is sourced from a git URL. Also added
  `CDLA-Permissive-2.0` (pulled in via `webpki-root-certs`) to the licenses
  allow list.

### CI / Build

- Consolidated `release.yml` into `ci.yml` as tag-gated jobs (`build`,
  `release`, `aur-bin`, `brew-tap`, `scoop-bucket`, `publish-crates`). `build`
  is gated on `needs: [fmt, clippy, test, deny, machete]` so a broken tag cannot
  publish (closes #53).
- Tightened tag-gated jobs to require `startsWith(github.ref, 'refs/tags/v')`
  unconditionally; previously a `workflow_dispatch` from `main` could attempt to
  create a GH Release named after the branch.
- Added a `machete` job using `bnjbvr/cargo-machete@main`; pruned 9 unused
  workspace deps (`tracing` in four crates, `gix-diff`, `gix-filter`,
  `gix-merge`, `gix-worktree`, `predicates`, `smallvec`) (closes #52).
- Adopted `cargo nextest run` (via `taiki-e/install-action@v2`),
  `actions-rust-lang/setup-rust-toolchain@v1`, and inline `cargo-deny`. The
  weekly `cron.yml` was deleted (closes #48).
- Workflow hygiene: concurrency group + `cancel-in-progress`, `tags: ['v*']`
  push trigger, `workflow_dispatch`, `FORCE_JAVASCRIPT_ACTIONS_TO_NODE24` env,
  `submodules: recursive` on every `actions/checkout@v6`, and
  `rustup update --no-self-update stable` after toolchain setup (closes #47).
- Dependabot bumps: `actions/upload-artifact` 4 → 7, `actions/download-artifact`
  4 → 8, `softprops/action-gh-release` 2 → 3.

### Docs

- README header reordered: tagline + description now precede the badge row
  (closes #50).
- Added `docs/migrating-from-bash.md` migration guide.
- Refreshed `krypt update --help` to mention the new auto-stash behaviour.

[GitoxideLabs/gitoxide#2603]: https://github.com/GitoxideLabs/gitoxide/pull/2603

## [0.2.0] - 2026-05-17

Phase 2 wrap-up: the menu engine. Adds a step runner with predicate gating, a
generic `krypt <group> <name>` dispatcher over `[[command]]` groups in
`.krypt.toml`, cross-platform desktop notifications, post-update lifecycle hooks
executed by `krypt update`, and the first absorbed utility command
(`krypt battery`).

### Added

- `krypt battery {report,log,clear}` subcommand — absorbs the `.batrep`,
  `.batlog`, and `.batclear` bash scripts as a one-shot built-in. `report`
  prints current percent, status, and (when discharging) estimated time to
  empty. `log [--log-file <path>]` appends one CSV row to
  `~/.local/log/bathist.log` (default) in the exact format of the bash `.batlog`
  script (`YYYY-MM-DD HH:MM:SS, <epoch>, NN%, <Status>`) — local timezone via
  `date(1)` for byte-for-byte continuity with existing logs.
  `clear [--log-file <path>]` deletes the log file (missing-already is not an
  error). New `krypt-core::battery` module: `BatteryReader` trait,
  `BatteryReading`, `BatteryStatus`, `LinuxSysfsReader` (scans
  `/sys/class/power_supply/` for the first `Battery`-typed entry; computes
  `time_to_empty` from `energy_now`/`power_now` µWh÷µW, falling back to
  `charge_now`/`current_now`), `UnsupportedReader` stub for macOS/Windows,
  `MockBatteryReader` for tests. `default_reader()` picks the right
  implementation per target. No new workspace deps (#28).

- Generic `krypt <group> <name>` dispatcher. Any `[[command]]` group defined in
  `.krypt.toml` (e.g. `battery`, `kanata`, `tmux`) is now reachable without
  hardcoding a clap variant. `krypt <group>` lists all commands in the group;
  `krypt <group> <name>` runs the named command; `--dry-run` prints the step
  plan without executing; args after `--` forward as `{0}`..`{9}`. Unknown group
  → exit 1, stderr shows `unknown group "<name>"` and lists all defined groups
  with command counts. Unknown command within a group → exit 2, stderr lists
  available names. Implemented via `#[command(external_subcommand)]` on the
  `Command` enum; clap captures unknown subcommands as
  `Command::External(Vec<String>)`, then `cmd_external` parses the remaining
  args manually. Builtin subcommands always take precedence over user-defined
  groups with the same name (#45).

- `krypt-core::dispatch` module — generic group dispatcher. Public API:
  `list_in_group(group, opts, show_all)`, `run_in_group(group, name, opts)`,
  `run_in_group_with(group, name, opts, process, notifier, prompter)`,
  `list_groups(opts)`. Error type `DispatchError` with variants `ConfigLoad`,
  `GroupNotFound { name, available }`,
  `CommandNotFound { group, name, available_in_group }`,
  `PlatformMismatch { group, name, required, current }`, `Runner` — large
  variants boxed to keep enum ≤ 128 bytes. Nine unit tests cover platform
  filtering, not-found, platform mismatch, step execution + arg forwarding,
  dry-run, `list_groups`, `GroupNotFound` for both `run_in_group` and
  `list_in_group`, and mixed-group scenarios (#45).

- `krypt update` now executes `[[hook]] when = "post-update"` entries after a
  successful pull + link step. Predicate evaluation (`r#if`) is performed via
  `DefaultPredicateEnv` with `[paths]` overrides applied to the resolver.
  `--skip-hooks` bypasses execution; `--dry-run` evaluates predicates and prints
  a hook plan without spawning processes. Failure respects `ignore_failure`:
  `true` logs a warning and continues, `false` returns
  `UpdateError::Hook { name, source }` and stops. New `HookSummary` struct
  tracks `total`, `ran`, `skipped_by_predicate`, `skipped_by_flag`,
  `failed_ignored`, and `dry_run`. `krypt-core::doctor` hooks check replaced
  with real predicate dry-evaluation: reports active vs. platform-skipped count,
  warns on predicate parse errors (#43).

- `krypt-core::predicate` module — predicate grammar + evaluator for `if =`
  conditions in `[[command]]` / `[[hook]]` steps. Five predicate types:
  `command_exists:<name>` (uses `which`), `env:VAR` / `env:VAR=value`,
  `platform:linux|macos|windows`, `file_exists:<path>` (resolves `${VAR}` via
  `Resolver` before stat). Negation (`!`) binds tighter than AND (`,`). Empty
  predicate is vacuously true. Parse errors yield typed `PredicateError`
  variants: `UnknownKind`, `Malformed`, `Resolve`. The
  `default_predicate_evaluator` adapter wraps any `PredicateEnv` into the
  `&dyn Fn(&str, &Context) -> bool` signature expected by
  `runner::execute_steps` — eval errors swallowed as `tracing::warn!` (fail
  closed: skip the step). `MockPredicateEnv` provided for host-independent
  tests. OR (`||`) is deferred to a follow-up issue (#24).

- `krypt-core::runner` module — step runner DSL: executes a `Vec<Step>` from a
  `[[command]]` or `[[hook]]` declaratively. Public surface: `execute_steps`,
  `execute_command`, `execute_hook`, `interpolate`, `Context`, `RunReport`,
  `RunnerError`, `ProcessExec` / `Notifier` / `Prompter` traits,
  `RealProcessExec`, `RealPrompter`, and `Mock*` test doubles. Hook integration
  into `krypt update` is tracked in issue #43 (#23).

- `krypt-core::notify` module — cross-platform notification backend layer. Four
  backends: `notify-send` (Linux/BSD), `terminal-notifier` or `osascript`
  (macOS), PowerShell `System.Windows.Forms.MessageBox` (Windows), `stderr`
  (always-available fallback). `detect(override_name)` auto-selects via
  `which::which` in platform-appropriate order; explicit override wins.
  `command_for` is a pure function returning `(program, args)` — testable
  without spawning. AppleScript strings are escaped (backslash + double-quote).
  PowerShell values are passed via `$env:KRYPT_NOTIFY_TITLE` /
  `$env:KRYPT_NOTIFY_BODY` to avoid shell-escaping. `NotifyError` variants:
  `Spawn`, `NonZeroExit`, `NoBackend` (all ≤ 128 bytes via boxing).
  `[meta] notify_backend` config field added to `Meta` for repo-level override
  (#26).

- `krypt notify <title> <body> [--backend <name>] [--config <path>]` subcommand
  — direct notification dispatch for scripting and manual testing. Precedence:
  `--backend` flag > `[meta] notify_backend` from config > auto-detect. Exits 0
  on success, 1 on failure (error printed to stderr). No output on success
  (#26).

- `krypt-core::menu` module — core logic for `krypt menu`. Public surface:
  `list_menus` (alphabetical, platform-filtered by default; `show_all = true`
  includes foreign-platform menus with a flag), `run_menu` (production entry
  point with auto-detected notifier/prompter), `run_menu_with` (injectable
  dependencies for tests and dry-run), `MenuOpts`, `MenuListEntry`,
  `MenuReport`, `MenuError` (`ConfigLoad`, `MenuNotFound`, `PlatformMismatch`,
  `Runner` — all large variants boxed to keep enum ≤ 128 bytes). Steps use
  `{0}`..`{9}` for positional args and `{name}` for captures; `${VAR}` is NOT
  expanded inside step args (config-level resolution only — documented in module
  doc comment). The resolver IS used inside predicate evaluation as before
  (#25).

- `krypt menu [<name>] [--dry-run] [--config <path>] [--all] [-- args...]`
  subcommand — first user-facing `[[command]]` group dispatcher. No `<name>`:
  lists available menus (platform-filtered; `--all` shows everything). With
  `<name>`: runs that menu's steps via the runner. `--dry-run` prints each
  step's resolved invocation without spawning processes. Positional args after
  `--` forward to steps as `{0}`..`{9}`. Error on name not found (exit 2); error
  on platform mismatch (exit 1). Generic `krypt <group> <name>` dispatch for
  arbitrary groups deferred to issue #45 (#25).

### Changed

- `krypt-core::menu` module renamed to `krypt-core::dispatch`. All public types
  and functions renamed: `MenuOpts` → `DispatchOpts`, `MenuListEntry` →
  `DispatchListEntry`, `MenuReport` → `DispatchReport`, `MenuError` →
  `DispatchError`, `MenuError::MenuNotFound` → `DispatchError::CommandNotFound`
  (now carries `group` field), `list_menus` → `list_in_group` (takes `group`
  parameter), `run_menu` → `run_in_group`, `run_menu_with` →
  `run_in_group_with`. The `krypt menu` CLI subcommand is unchanged; it now
  calls `dispatch::run_in_group("menu", …)` internally. Internal API only; no
  published crate consumers (#45).

- **Breaking**: `UpdateReport.hooks_skipped: usize` replaced by
  `UpdateReport.hooks: HookSummary`. `HookSummary` carries `total`, `ran`,
  `skipped_by_predicate`, `skipped_by_flag`, `failed_ignored`, and `dry_run`
  fields. The old field was always a stub (never incremented); any code reading
  `hooks_skipped` must be updated to read `hooks.total` or the appropriate
  counter (#43).

- `krypt-core::runner::RealNotifier` (stderr stub) replaced by
  `krypt-core::notify::AutoNotifier`. `AutoNotifier` is re-exported from
  `runner` for consumers that construct it there. Use
  `AutoNotifier::with_backend(NotifyBackend::Stderr)` in tests to prevent real
  desktop notifications from firing during `cargo test` (#26).

## [0.1.0] - 2026-05-16

Phase 1 complete. The CLI now covers the full daily-driver loop:
`init → link → update → diff → adopt → setup → deps → doctor`, with `unlink` and
`relink` for teardown. Replaces the previous bash-based dotfiles tooling.

### Added

- `krypt setup [--config <path>] [--prompts <a,b>] [--yes] [--dry-run]`
  subcommand — interactive wizard driven by `[prompts.*]` sections in
  `.krypt.toml`. Collects field values via `dialoguer` prompts and writes them
  to destination files using one of four built-in writers: `gitconfig` (merge
  into git-style INI), `hypr_vars` (patch `$key = value` lines), `env` (write
  `export K=V` lines), `generic_template` (substitute `{{key}}` placeholders).
  `--yes` fills every field from its computed default (errors on missing
  required defaults). `--dry-run` collects values but skips all writes.
  `--prompts a,b` runs only the named sections (#18).
- `krypt_core::setup` module public API: `SetupOpts`, `SetupReport`,
  `SetupError`, `Prompter` trait (`ask_string` / `ask_bool` / `ask_int`),
  `RealPrompter` (dialoguer), `YesPrompter` (non-interactive),
  `ScriptedPrompter` (tests), `GitConfig` trait, `RealGitConfig` (shells to
  `git config --get`), `FakeGitConfig` (tests), `setup`,
  `setup_with_destinations`, `setup_with_destinations_and_srcs`,
  `write_generic_template`. Default resolvers: `git:<key>`, `env:<VAR>`,
  `field:<key>`, `read_var:<name>` (reads `$name = value` from destination
  file). Atomic writes via tmp+rename on all three OSes (#18).
- 17 unit tests in `setup.rs` covering all writers, all `default_from`
  resolvers, `requires` gating, `--yes` success/error paths, `--prompts` filter,
  and `generic_template` end-to-end. Two new e2e tests in
  `crates/krypt-cli/tests/e2e.rs`: `test_setup_dry_run` and `test_setup_yes`
  (#18).

- `krypt deps [--manager <name>] [--group <name>] [--config <path>] [--dry-run]`
  subcommand — installs every `[[deps]]` group's packages using the detected (or
  specified) package manager. Groups are filtered by `required_platforms` before
  dispatch; `--dry-run` skips actual installation and reports what would be
  installed. Exits non-zero when any package fails (#19).
- `krypt-pkg` crate fully implemented: `PackageManager` trait, `Runner` trait
  (with `RealRunner` and `MockRunner`), six concrete impls (pacman/paru, apt,
  dnf, brew, scoop, winget), auto-detection via `detect_all` / `pick_default` /
  `pick_by_name`, and `install_deps` orchestration in `deps.rs`. krypt-pkg has
  no dependency on krypt-core — the CLI layer maps `DepsGroup` to `DepGroup`
  before calling in, keeping the crate free of gix / OpenSSL (#19).
- `krypt doctor` package manager check: now calls
  `krypt_pkg::detect::pick_default()` and reports the detected manager name (or
  a warning when none is found). `DoctorOpts` gained a
  `detected_manager: Option<String>` field populated by the CLI; the check is no
  longer "pending #19" (#19).
- Integration tests in `crates/krypt-pkg/tests/manager.rs`: one install + one
  is_installed test per manager (all using `MockRunner`), auto-detection smoke
  tests, and three `install_deps` orchestration tests (filter by manager,
  group_filter, empty package list). E2E test in
  `crates/krypt-cli/tests/e2e.rs`: `krypt deps --dry-run` against a synthetic
  config verifies exit 0 and human-readable output (#19).

- End-to-end integration test harness in `crates/krypt-cli/tests/e2e.rs` —
  executes the compiled `krypt` binary against isolated tempdir sandboxes (HOME,
  XDG_CONFIG_HOME, XDG_STATE_HOME, XDG_DATA_HOME, XDG_CACHE_HOME all redirected
  to a per-test `TempDir`). One golden-path test per public subcommand:
  `version`, `validate`, `paths`, `diff`, `link`, `unlink`, `relink`,
  `init --bare`, `update` (no-init error path), `adopt`, `adopt-edits`, `doctor`
  (text + JSON). Snapshot tests use `insta` with filters to redact temp paths,
  version strings, git hashes, and age values. New dev-dependencies:
  `assert_cmd`, `assert_fs`, `predicates`, `insta` (with the `filters` feature)
  (#22).

- `krypt doctor [--json] [--config <path>] [--manifest <path>] [--tool-config <path>] [--repo-path <path>]`
  subcommand — diagnostic health-check for an install. Prints one status line
  per check (✓ / ! / ✗ / -) or, with `--json`, emits the `DoctorReport` struct
  as pretty-printed JSON. Exits 0 when all checks pass, 1 when any need
  attention. Checks implemented: tool config loaded, repo path exists, repo is a
  git repo (gix), working tree clean, `.krypt.toml` parses + validates, all
  `[[link]]` src files exist, deployed destination drift status (via manifest),
  manifest age, platform detected. Deferred: package manager (#19), hooks (#43)
  (#20).
- `krypt_core::doctor` module: `DoctorOpts`, `DoctorReport`, `CheckStatus<T>`,
  `doctor` — all checks captured in the report; callers read the exit code from
  `report.is_all_green()`.

- `krypt adopt <dst> [--src <rel>] [--repo-path <path>] [--manifest <path>] [--force] [--dry-run]`
  subcommand — imports a file already on disk into the dotfiles repo. Copies
  `<dst>` into `<repo>/<src>` (auto-derives `src` by stripping `$HOME`; use
  `--src` when the file is outside `$HOME`), records a manifest entry with
  matching `hash_src`/`hash_dst`, and prints a ready-to-paste `[[link]]` block.
  The original file at `dst` is left untouched. `.krypt.toml` is **not**
  modified automatically — the printed `[[link]]` block must be pasted in
  manually to avoid round-trippy TOML mutation (#16).
- `krypt adopt-edits [--manifest <path>] [--repo-path <path>] [--dry-run]`
  subcommand — for every drifted manifest entry, copies the current `dst` bytes
  back into `<repo>/<src>` and refreshes `hash_src`/`hash_dst`. Prints a
  one-line summary. `DstMissing` entries are skipped with a stderr warning and
  their manifest entries are left unchanged (#16).
- `krypt_core::adopt` module: `AdoptOpts`, `AdoptReport`, `adopt`,
  `AdoptEditsOpts`, `AdoptEditsReport`, `adopt_edits`, `AdoptError` (variants:
  `DstMissing`, `OutsideHome`, `RepoCollision`, `Io`, `Manifest`, `Resolve`).

- `krypt update [--dry-run] [--skip-hooks] [--force]` subcommand — pulls the
  dotfiles repo via fast-forward using gix (no system `git` required), re-runs
  `link` to deploy any new files, and warns to stderr if the binary is older
  than `[meta] krypt_min` in the config (#17). Errors immediately on a dirty
  working tree with an actionable message. Post-update hooks are deferred — a
  warning is printed when any are configured (#43).
- `krypt_core::update` module: `UpdateOpts`, `UpdateReport`, `UpdateError`,
  `update` — pure orchestration for the pull → version-check → link pipeline.

- `krypt init [URL] [--from <url>] [--bare] [--force] [--repo-path <path>]`
  subcommand — clones a dotfiles repo into `${XDG_CONFIG}/krypt/repo` (or a
  custom path) and writes a tool config at `${XDG_CONFIG}/krypt/config.toml`
  with `[repo] path` and optional `url`. Cloning uses gix with rustls — no
  system `git` required, no OpenSSL. Only HTTPS URLs are supported (gix 0.83 has
  no SSH transport). `--bare` creates an empty `.krypt.toml` stub instead of
  cloning. `--force` wipes an existing repo path before proceeding (#14).
- `krypt_core::tool_config` module: `ToolConfig`, `RepoConfig`,
  `ToolConfigError` — TOML-backed tool config with atomic save +
  `deny_unknown_fields`.
- `krypt_core::init` module: `InitOpts`, `InitReport`, `InitError`, `init` —
  pure orchestration using gix for cloning (no system `git` dependency).
- Deployment manifest at `${XDG_STATE}/krypt/manifest.json`: versioned JSON
  schema, atomic write, SHA-256 hashes per entry, and drift detection comparing
  recorded hashes to current destination contents (#13).
- `krypt diff` CLI subcommand — reports each manifest entry as `clean`,
  `drifted`, or `missing`; exits non-zero when any entry is dirty.
- `krypt_core::manifest` module: `Manifest`, `ManifestEntry`, `hash_file`,
  `detect_drift`, `DriftStatus`, `DriftRecord`.
- `krypt link` / `krypt unlink` / `krypt relink` CLI subcommands — idempotent
  deploy of every entry in `.krypt.toml`, manifest-aware conflict narrowing
  (re-writes against your own deploys are silent; foreign conflicts are skipped
  unless `--force`), drift-safe unlink (`--force` to delete edited files), and a
  `relink` convenience that chains both (#15). All three accept `--dry-run` and
  `--platform <linux|macos|windows>` for cross-platform testing.
- `krypt_core::deploy` module: `DeployOpts`, `LinkReport`, `UnlinkReport`,
  `link`, `unlink`, `relink`, `DeployError`.

### Changed

- CI matrix expanded to Ubuntu, macOS, and Windows for `clippy` and `test` jobs
  (`fail-fast: false`). `fmt` remains Ubuntu-only. Gated the
  `use std::os::unix::fs::PermissionsExt` import in `copy_engine.rs` tests
  behind `#[cfg(unix)]` so the file compiles on Windows (#21).

- `krypt update` and `krypt init` now use
  [gix (gitoxide)](https://github.com/Byron/gitoxide) as the sole git backend —
  no system `git` binary, no `git2`/`libgit2`. Only HTTPS URLs are supported for
  `krypt init --from <url>`; SSH URLs require a manual `git clone` first.
  Auto-stash and `--no-stash` removed pending gix stash support (#44).
- `copy::Report.written` is now a `Vec<Written>` carrying per-file
  `(src, dst, kind, hash_src, hash_dst)`. Old `usize` counts are available via
  `Report::written_count()`.
- `copy::EntryKind` now serializes as lowercase JSON for manifest storage.

## [0.0.2] - 2026-05-15

### Added

- Path variable resolver with XDG defaults and platform-specific escape hatches
  (#11).
- Include directive expansion in `.krypt.toml` (#10).
- Copy engine: plan generation and atomic deploy (#12).
- Published workspace bin as `krypt-cli` on crates.io (the `krypt` crate name is
  held by an unrelated stale project — see
  [#37](https://github.com/kryptic-sh/krypt/issues/37)). The installed binary is
  still named `krypt`.
- Lib crates `krypt-core`, `krypt-pkg`, `krypt-platform` published at 0.0.2.
- AUR package `krypt-bin` and Homebrew formula available as install channels.

### Changed

- Repo and org renamed to `kryptic-sh/krypt` (was `files-*` in a brief
  pre-rename window; those artifacts were deleted before public publish).

## [0.0.1] - 2026-05-15

### Added

- Cargo workspace scaffold with four-crate split: `krypt-cli`, `krypt-core`,
  `krypt-pkg`, `krypt-platform`.
- CI pipeline: `cargo fmt`, `cargo clippy`, `cargo test`.
- Release pipeline: cross-compile matrix producing binaries for Linux, macOS,
  and Windows, uploaded to GitHub Releases.
- `.krypt.toml` schema parser (#9).

> **Note:** release artifacts from this version were named `files-*` during a
> brief pre-rename window and were deleted before public publish. The first
> publicly visible release is 0.0.2.
