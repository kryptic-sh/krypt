# 02 — Refactor: file sizes, seams, names and Rust idiom

Status: **planned** — owner request 2026-12-23. Nothing is done. No slice starts
before the owner says so. The rules are in [AGENTS.md](../../AGENTS.md).

## Survey

Production / inline-test lines, measured at `5f1a778`. A slice that changes a
listed file measures it again.

| File                             | Prod / tests | Verdict                                                                                       |
| -------------------------------- | ------------ | --------------------------------------------------------------------------------------------- |
| `krypt-cli/src/main.rs`          | 1,758 / 0    | split: `cli.rs`, `locate.rs`, `commands/`                                                     |
| `krypt-core/src/setup.rs`        | 838 / 508    | split: `setup/{prompter,defaults,writers,targets}.rs`; errors, options and entry points stay  |
| `krypt-core/src/runner.rs`       | 677 / 675    | split: `runner/{host,mock,interpolate}.rs`; errors, traits and the engine stay                |
| `krypt-core/src/copy.rs`         | 507 / 99     | split: `copy/{planner,executor}.rs`; the shared types stay                                    |
| `krypt-core/src/update.rs`       | 497 / 206    | split: the gix fetch and fast-forward move to `update/pull.rs`                                |
| `krypt-core/src/config/parse.rs` | 452 / 221    | leave for now: under 500; the `${VAR}` pass over step args is a second part                   |
| `krypt-pkg/src/manager.rs`       | 332 / 28     | leave for now: under 500; the runner and its mock are a second part                           |
| `krypt-core/src/doctor.rs`       | 527 / 376    | leave: the checks and their report                                                            |
| `krypt-core/src/manifest.rs`     | 358 / 145    | leave: the drift check reads the record this file defines                                     |
| `.github/workflows/ci.yml`       | 723          | leave: one pipeline; the release jobs need the check jobs, and `ci-scope.py` reads it by name |
| `krypt-cli/tests/e2e.rs`         | 0 / 1,739    | leave: under the test limit                                                                   |

Every other production file was read in full too. Each holds one responsibility
and is under the limits, as are `ci-scope.py` and `check-deps.sh`. The test
files were not read in full; their test names were listed.

No crate sits at the repository root, so no package can pick up `AGENTS.md`.

### The new modules of `krypt-cli`

| Module                 | Owns                                                                                                                   |
| ---------------------- | ---------------------------------------------------------------------------------------------------------------------- |
| `main.rs`              | logging setup, the dispatch to a command, `version`                                                                    |
| `cli.rs`               | the clap types: `Cli`, `Command`, every `*Args`, `PlatformArg`                                                         |
| `locate.rs`            | which config, repo and manifest a command works on (`resolve_config`, `resolve_repo`, `default_*_path`, `CONFIG_FILE`) |
| `commands/deploy.rs`   | `link`, `unlink`, `relink`, `diff` and their reports                                                                   |
| `commands/repo.rs`     | `init` and `update`; `update` borrows `print_link_report` from `deploy` and `print_hook_summary` from `hooks`          |
| `commands/adopt.rs`    | `adopt`                                                                                                                |
| `commands/setup.rs`    | `setup`                                                                                                                |
| `commands/hooks.rs`    | `run_post_setup_hooks`, `print_hook_summary`                                                                           |
| `commands/config.rs`   | `validate` and `paths`, what the config says                                                                           |
| `commands/doctor.rs`   | `doctor`                                                                                                               |
| `commands/deps.rs`     | `deps`                                                                                                                 |
| `commands/dispatch.rs` | `menu` and `krypt <group> <name>`                                                                                      |
| `commands/battery.rs`  | `battery`, its log rows and log path                                                                                   |
| `commands/notify.rs`   | `notify`                                                                                                               |

`CONFIG_FILE` moves twice: to `locate.rs` in slice 1, then to
`krypt_core::config` in slice 15. In `setup/`, `defaults.rs` owns `GitConfig`,
`RealGitConfig`, `FakeGitConfig`, `read_hypr_var` and `resolve_default`.

## Long functions

Lines from `fn` to the closing brace.

| Function               | Lines | Cut at                                                                                | Slice |
| ---------------------- | ----- | ------------------------------------------------------------------------------------- | ----- |
| `gix_ff_pull`          | 170   | fetch, find the new commit, fast-forward check, move the branch, replace the worktree | 6     |
| `cmd_external`         | 168   | parse the args, list a group, run a command, unknown group                            | 7     |
| `cmd_deps`             | 109   | build the groups, print the check, print the install                                  | 7     |
| `cmd_adopt`            | 96    | check `--src`, print the edits, import new files                                      | 7     |
| `cmd_setup`            | 91    | choose the sections, print the report                                                 | 7     |
| `cmd_menu`             | 86    | the listing it shares with `cmd_external`                                             | 7     |
| `doctor`               | 85    | the repo path check becomes `check_repo_path`                                         | 7     |
| `hooks::run_with_exec` | 111   | the dry-run plan, the live run                                                        | 8     |
| `execute_steps`        | 107   | step shape check, the notify step                                                     | 8     |
| `builtin_var`          | 101   | the closures become methods; `XDG_RUNTIME` gets its own                               | 8     |
| `install_deps`         | 90    | install one batch and record the outcome                                              | 8     |

Left whole, all under about 85 lines: `run_in_group_with`, `adopt_edits`,
`eval_atom`, `write_gitconfig`, `interpolate_dollar_vars`, `dry_run_plan`,
`run_section`, `setup_with_destinations_and_srcs`, `expand_includes_inner`,
`deploy::link`, `plan_link`, `check_hooks`. The data-loss fixes may grow some of
them, so measure again at slice 8.

## Names

Every `.krypt.toml` struct denies unknown fields. An old key therefore fails the
load, naming the key, in every command that reports a config error.
`krypt notify` ignores a config error silently, and `krypt paths` only warns. An
old value of a string key is not always refused. An unknown subcommand goes to
the `[[command]]` dispatcher, which matters for a removed one.

A dotfiles repository is shared between machines. An old krypt refuses a new key
and a new one refuses an old key, so a plain rename has no working order
(decision 3). The table follows the recommendation there.

| Old                                        | New                                        | Kind               | Users see it | An old name left in place                                                                                                                                                                                |
| ------------------------------------------ | ------------------------------------------ | ------------------ | ------------ | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `[[deps]] required_platforms`              | `platform`                                 | config key         | yes          | accepted for one release, then the load fails; delete it where the value was `"all"`                                                                                                                     |
| `writer = "generic_template"`              | `"template"`                               | config value       | yes          | accepted for one release, then the load fails. **Trap today**: any unknown writer validates, and only `krypt setup` refuses it, after asking                                                             |
| `setup --prompts`                          | `--prompt`                                 | flag               | yes          | usage error                                                                                                                                                                                              |
| `notify --backend`                         | `--notify-backend`                         | flag               | yes          | usage error                                                                                                                                                                                              |
| `init --from <url>`                        | removed; `init <url>`                      | flag               | yes          | usage error                                                                                                                                                                                              |
| `krypt adopt-edits`                        | removed; `krypt adopt`                     | subcommand alias   | yes          | **trap**: nothing is adopted. It exits 1 with "unknown group", or lists a user's group of that name and exits 0. A script that ignores the exit code and then runs `update --force` overwrites the edits |
| `NEEDS`, `RUN`, `TAG`, `REPOSITORY`        | `KRYPT_CI_*`                               | env var (`ci.yml`) | no           | **trap**: a missed `$TAG` in the `released` step reads 404 and skips the channel dry runs                                                                                                                |
| `test_*` (41 in `e2e.rs`)                  | sentences                                  | test               | no           | —                                                                                                                                                                                                        |
| `test_sig_raw`                             | `signature`                                | test helper        | no           | —                                                                                                                                                                                                        |
| `setup::{Prompter, RealPrompter}`          | `FieldPrompter`, `DialoguerPrompter`       | trait, type        | library      | compile error                                                                                                                                                                                            |
| `runner::{Prompter, RealPrompter}`         | `ContinuePrompter`, `StdinPrompter`        | trait, type        | library      | compile error                                                                                                                                                                                            |
| `config::Command`                          | `CustomCommand`                            | type               | library      | compile error                                                                                                                                                                                            |
| `deps::DepGroup`                           | `DepsGroup`                                | type               | library      | compile error                                                                                                                                                                                            |
| `setup_with_destinations_and_srcs`         | `setup`                                    | function           | library      | compile error                                                                                                                                                                                            |
| `PackageManager::exists`                   | `can_install`                              | method             | library      | compile error                                                                                                                                                                                            |
| `copy::Report`                             | `CopyReport`                               | type               | library      | compile error                                                                                                                                                                                            |
| `BatteryStatus::sysfs_str`                 | `as_sysfs_str`                             | method             | library      | compile error                                                                                                                                                                                            |
| `DEFAULT_MAX_DEPTH`                        | `INCLUDE_MAX_DEPTH`                        | constant           | no           | —                                                                                                                                                                                                        |
| `gix_ff_pull`, `gix_clone`, `humanish_age` | `fast_forward`, `clone_repo`, `format_age` | function           | no           | —                                                                                                                                                                                                        |

`RealPrompter` and `Prompter` name two different things today, and
`config::Command` is imported as `KryptCommand` to keep it apart.

Many other tests are labels, not sentences (`full_round_trip`,
`parse_version_basic`, `applescript_escaper`, `command_for_notify_send`,
`pacman_is_installed_exit0`). Slice 9 renames them.

## Rust idiom

**Lints.** No `[workspace.lints.clippy]` and no member opts in. Adopt the shared
set. `grep -rn 'push_str(&format!' crates/*/src` finds 10 (`dispatch.rs`,
`setup.rs`) that become `write!`. The other lints are not counted: clippy was
not run for this plan.

**Allows.** `grep -rn 'allow(clippy::result_large_err)' crates` finds 6
module-wide, with no reason. Drop each where it does not fire. Where it fires on
Windows only, keep `#[allow]` with a reason on the item. `type_complexity` on
`MockProcessExec::calls` becomes a `RecordedCall` type. `too_many_arguments` on
`run_process_step` becomes a struct of the injected dependencies.

**Dead code and hacks.** Delete:

- `deploy::_ensure_report_in_scope` and its `allow(dead_code)`;
- the `args.as_mut_slice()` line in `notify::notify`;
- the `SystemTime` import keeper in `copy_atomic`;
- never-built variants: `setup::ResolveError` with `SetupError::Resolve`,
  `RunnerError::Interpolation`, `NotifyError::NoBackend`,
  `PackageError::NotAvailable`;
- `setup::setup` (its writers do nothing) and `setup_with_destinations`;
- `LinkReport::platform_skipped` (always 0);
- `Manifest::repo_commit` (never set; old manifests still load).

**Strings that are enums.** `PromptField::r#type`, `PromptSection::writer`,
`Step::on_fail`, `Hook::when`, `Platforms` and `required_platforms` become
enums. The platform names are matched by hand in `validate_platform`,
`platform_matches` and `eval_atom`: `Platform` gets `FromStr`. `krypt-pkg` picks
a manager's list by name (`packages_for` ends in `_ => &[]`, `prepare` compares
with `Scoop.name()`): a `ManagerKind` enum and a `PackageManager` method. The
three step `Option`s become a `StepKind`, built by `TryFrom`, with the same
keys.

**Bools and sentinels.**

- `InitOpts { url, bare }` becomes `enum InitSource`, which removes an `unwrap`.
- `unlink` takes `DeployOpts` with `config_path: PathBuf::new()`: give it
  `UnlinkOpts`.
- `DispatchReport`'s zeroed counters with `dry_run_plan` become an enum.
- `status.code().unwrap_or(-1)` (`runner.rs`, `notify.rs`, `manager.rs`) becomes
  `Option<i32>`.
- 0.8.1 marks an adopted file with `deployed_at: 0` in its manifest entry. Slice
  19 replaces that with a proper field, which still reads a stored 0 as adopted.

**Panics on input.**

- `Resolver::new` and `for_platform` call `std::env::vars`, which panics on a
  variable that is not UTF-8 (in the backlog).
- `compute_time_to_empty` multiplies a sysfs value unchecked: `checked_mul`.
- `doctor`'s `resolved_repo.unwrap()` becomes a `let … else`.
- `RealRunner`'s two `lock().unwrap()` say why they cannot fail.

**Errors.**

- `io::Error::other(e.to_string())` (3 in `setup.rs`, 1 in `notify.rs`) keeps
  the source instead.
- `update.rs` has 8 `map_err(|_| …)`. `UpdateError::DetachedHead` is also what a
  failed object, tree, index or worktree read reports. Give them variants with a
  source.
- `DeployError::Include(String)` keeps the `IncludeError`.
- The CLI's `map_err(Report::msg)` (5) and `eyre!("…: {e}")` become `?` with
  `wrap_err`, so the source chain survives.
- `BatteryError`'s hand-written `Display`, `Error` and `From` use `thiserror`.
- `copy::do_copy` drops a hash error with `.ok()`, and the written file then
  goes unrecorded. Propagate it.
- `gix_ff_pull` discards a failed delete of a file removed upstream, and the
  checkout's `Outcome` with its collisions. Report both.

**Traits and generics.** `NotifyBackend::from_name` becomes `FromStr`,
`render_text` becomes `Display`, and `CheckStatus<T>` loses `T`, which is only
ever `String`.

**Clones and repeats.**

- `execute_steps` clones `step.run`, `pipe` and `notify` only to read them.
- `SetupOpts::prompt_sections` takes a clone of the config's map: borrow it.
- The `[paths]` resolver is rebuilt by hand in `cmd_paths`, `check_hooks` and
  twice in `run_with_exec`: call `build_resolver`.
- The temp-file-then-rename write exists 5 times
  (`grep -rn 'krypt-tmp-{}' crates/*/src`): one `atomic` module in `krypt-core`.
- `now_unix` is copied in `manifest.rs`, `deploy.rs`, `adopt.rs`, and inline in
  `doctor.rs`.
- `".krypt.toml"` is spelled in `init.rs`, `doctor.rs`, `update.rs` and the CLI:
  `config::CONFIG_FILE`.
- `dispatch.rs` collects the group names 3 times; use `list_groups`' body.

## Slices, in build order

Moves first, then cuts, renames and idiom. Three exceptions: slice 11 deletes
the old `setup` before it takes the name, slice 13 must be released before slice
14 renames a config key, and slice 14 builds the enums before it renames a
value.

The data-loss fixes land first, from `fix/data-loss`, and are released as 0.8.1.
The [backlog](../backlog.md) entries name the bugs. No slice of this plan starts
before that release, although AGENTS.md puts a planned refactor before new work
in its area: these bugs lose files.

### Moves

One source file per slice. Each is proven by the line comparison of AGENTS.md,
the same test names before and after, and `cargo doc` with warnings denied. None
changes a public path: re-export from the old one. A file that gains children
becomes `x/mod.rs`, the style already used.

1. `main.rs` → `cli.rs`, then `locate.rs`, then `commands/`, one commit each.
   `main.rs` keeps `use cli::Cli` for `docgen`. Proven also by identical
   `--man-dir` pages and `--completions` scripts (every `///` on a clap type is
   help text). Exit codes, the `insta` snapshot and the config lookup order
   stay.
2. `setup.rs` → `setup/`. Inline tests follow their subjects.
3. `runner.rs` → `runner/`. `runner::AutoNotifier` stays re-exported.
4. `copy.rs` → `copy/`. The modules are `planner` and `executor`, so the
   function `plan` keeps its name.
5. `update.rs` → `update/pull.rs` (`gix_ff_pull`, `ensure_clean`). The errors
   stay in `mod.rs`.

### Cuts

One commit per function. Each is proven by putting the pieces back and comparing
them with the old function, and by the tests of the area.

6. `gix_ff_pull`. Needs a test of a real fast-forward; add it first if the 0.8.1
   fixes did not bring one. The order of the ref move and the checkout stays.
7. `cmd_external`, `cmd_menu`, `cmd_deps`, `cmd_adopt`, `cmd_setup`, `doctor`.
   The output stays as it is, "menus" and "commands" wording included.
8. `run_with_exec`, `execute_steps`, `builtin_var`, `install_deps`. The mock
   runner's recorded calls stay.

### Renames

One commit per name. A user-visible or public one adds a `Breaking` entry and
updates `README.md` and `docs/migrating-from-bash.md`.

9. Test names: `e2e.rs` with the `test_…` sentence in AGENTS.md "This project",
   then the label-like ones, then `test_sig_raw`. The same count before and
   after.
10. `ci.yml` variables, with every `$NAME` and `os.environ` read. Proven by
    `grep`, and by the push run: the `released` step must still find the
    release.
11. Private names and `INCLUDE_MAX_DEPTH`. Delete `setup` and
    `setup_with_destinations`, then the library renames of the table.
12. `--prompt`, `--notify-backend`, drop `--from` and the `adopt-edits` alias.
    An e2e test per old flag shows the usage error.
13. `krypt_min`. Only when the strict parse fails, read the key leniently and
    say "needs krypt >= X" if this binary is older. Otherwise warn as `update`
    does now. Read `"0.9"` as 0.9.0; today it falls back to a string comparison.
    No load that succeeds today may fail: that would also block `krypt deps`,
    which may be how krypt gets upgraded. Tests cover a newer key beside a
    higher `krypt_min`, a file that parses, and 0.10.0 against `"0.9"`.
14. Config. First the enums, `writer` first: unknown `writer`, `when` and
    `required_platforms` values become load errors (decision 1). Then the deps
    `platform` key and the `template` writer, both spellings accepted. At least
    one release after slice 13. A later release drops the old spellings. Tests
    show each spelling accepted, then refused.

### Idiom

Behaviour that changes gets a test seen to fail first.

15. Dead code, hacks and the shared helpers: `atomic`, `now_unix`,
    `CONFIG_FILE`, `build_resolver`. Keep that `adopt` does not copy the mtime
    and `link` does. A public removal is `Breaking`.
16. Adopt the lints, and settle the `allow`s. Proven by CI clippy on all three
    OSes.
17. Error types: sources kept, variants split, `thiserror`. Behaviour stays;
    messages change, so check the ones tests match.
18. Discarded results: the hash in `do_copy`, the delete and the checkout
    outcome in `pull`, the config `.ok()` in `update`. Behaviour changes.
19. Option and report shapes (`InitSource`, `UnlinkOpts`, `DispatchReport`, the
    exit status, the adopted mark) and clones. The mark's field changes the
    public `ManifestEntry`: `Breaking`.
20. `ManagerKind`, `StepKind`, the standard traits and `CheckStatus`.
21. Panics on input (the list above). A test with a non-UTF-8 variable (Unix)
    for the resolver.

## What breaks silently here

- **Doc links.** Neither CI nor the pre-push list builds docs. Run
  `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps` after a move.
- **Help text.** The clap doc comments are `--help` and the man pages.
- **Removed subcommands** reach the `[[command]]` dispatcher, not a clap error.
- **An older krypt** ignores new manifest fields and drops them when it saves.
- **`ci.yml` shell steps** run without `set -u`, so a missed variable is empty.
- **The `insta` snapshot** `e2e__version.snap` is keyed by the test file and the
  snapshot name. Renaming a test is safe; moving it orphans the file.
- **Platform code.** `cfg(windows)`, `cfg(target_os)` and `cfg!` branches in
  `battery.rs`, `adopt.rs`, `process.rs` and `manager.rs` are only checked by
  CI.
- **Names in docs.** AGENTS.md names `config/schema.rs` and `e2e.rs`'s `cmd()`.
  The backlog names `init.rs`, `update.rs`, `copy.rs`, `dispatch::run_in_group`
  and `runner::RealProcessExec`. `README.md` lists the crates' modules.
- **Log targets** follow modules. A `RUST_LOG` filter on a parent still matches.
- **CI scope** selects by the `crates/` prefix, so new files are covered.

## Checks

Per slice: the commands under "This project" in AGENTS.md, plus the proof named
in the slice and the `cargo doc` line above for moves.

Only CI proves: Windows and macOS code and lints, the pacman, apt and dnf
containers, the cross and musl release builds, and the release rehearsal. No CI
job runs `krypt deps` against brew, scoop or winget, so slices 8 and 20 keep the
mock runner's call list unchanged for them.

## Order against other work

- **Plan 01** waits only on its first release. Slice 10 edits `ci.yml`, as
  closing plan 01 does; whichever lands second rebases.
- **The `gix` upgrade** (pull request 84, and "Upgrade `gix` past 0.84" in the
  backlog) rewrites error handling in `update.rs`, `init.rs` and `copy.rs`, and
  does not build as it stands. Recommended: the 0.8.1 fixes and slices 4 and 5
  first, then the upgrade, then slice 6.
- **`test/defender-rebuild`** adds one workflow file. No overlap.
- **Backlog work** in moved files goes after the moves: styled output (the CLI),
  interactive steps (`runner`), the notify backend in dispatch.
- **Other backlog bugs** can be fixed at any time, or after the move of their
  file.

## Left alone

- Manifest and tool config field names: the files are on every user's machine,
  and the names are fine.
- `${XDG_CONFIG}` and the other path variables: every user's `dst` uses them.
- `--completions`, `--man`, `--man-dir`: the packaging actions call them.
- `[meta] krypt_min`: every version must be able to read it (slice 13), so it is
  never renamed.
- The `config/parse.rs` and `krypt-pkg/src/manager.rs` splits: both files are
  small. The File size rule would split them at any size, so split each when it
  is next worked on, or now if the owner wants it.
- `[[deps]] group`, `read_var`, `ignore_failure`, `hypr_vars`: they fit their
  neighbours, or do something their near-twin does not.
- `RUST_LOG`, `RUST_BACKTRACE`, `DEBIAN_FRONTEND`: fixed outside.
- Battery logging and config lookup stay in `krypt-cli`. Only the CLI uses them.
- The `Mock*` types stay public. `krypt-pkg`'s integration tests need them, and
  hiding the rest behind a feature buys little before 1.0.
- `expand_includes` and `list_groups`: unused by the CLI, but sound entry
  points.

## Decisions for the owner

1. **Values accepted today and then ignored** (a mistyped `required_platforms`
   or `when`, an unknown `writer`). Options: a load error, or a `doctor`
   warning. Recommended: a load error. For `notify_backend`, keep the warning
   and auto-detect, since it only changes how a message is shown.
2. **`init --bare`** creates a stub `.krypt.toml`, not a bare git repository.
   Options: keep, or rename to `--empty` (old flag: usage error). Recommended:
   rename, with `InitSource::Empty`.
3. **The order of a config rename.** An old krypt refuses new keys and a new one
   old keys. Options: accept both spellings for one release, an exception to the
   no-alias rule; or a stated flag day, where every machine upgrades and then
   the repository changes, with nothing run in between. Recommended: both
   spellings for one release.
4. **Paths as `String`.** `Resolver` returns `String`, against the `Path` rule.
   Options: change it and its public API, or keep it for config text.
   Recommended: keep, and only stop the panic. A non-UTF-8 home stays
   unsupported.
