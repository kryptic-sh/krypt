# Contributing

Thanks for taking a look. The project is in early development — read the phase
milestones in [Issues](https://github.com/kryptic-sh/krypt/issues) to see where
help fits.

## Commit style

This repo follows
**[Conventional Commits](https://www.conventionalcommits.org/)**.

```
type(scope): short summary

Longer body explaining the WHY, not the WHAT.

Closes #123
```

Types: `feat`, `fix`, `docs`, `style`, `refactor`, `test`, `chore`, `perf`,
`ci`, `build`. Scope is optional.

Examples:

- `feat(core): implement path variable resolver`
- `fix(cli): exit non-zero when subcommand fails`
- `docs: clarify XDG escape-hatch usage`
- `ci: add windows runner to test matrix`

Breaking changes: append `!` after type (`feat(core)!: ...`) and explain in the
body.

## Development

```sh
# Build everything
cargo build

# Run the CLI
cargo run -- version

# Format + lint + test before pushing
cargo fmtv --check
cargo clippy --all-targets -- -D warnings
cargo test --all
```

MSRV is **Rust 1.95** — `rust-version` in the workspace `Cargo.toml`, matching
the toolchain pinned in `rust-toolchain.toml`. Bump it in lockstep with the rest
of the org. The workspace is `edition = "2024"`, `resolver = "3"`.

## Repo layout

```
crates/
├── krypt-cli/        # bin: `krypt`
├── krypt-core/       # lib: engine
├── krypt-pkg/        # lib: package manager abstraction
└── krypt-platform/   # lib: cfg-gated OS abstractions
```

When in doubt, put new code in `krypt-core` and re-export through the CLI. The
CLI crate stays thin.

## Issues + PRs

- Pick an open issue, comment that you're starting.
- Branch off `main`, name like `feat/setup-wizard` or `fix/link-conflict`.
- Squash on merge unless commits are individually meaningful.
- Reference issues with `Closes #NN` in the body of the merge commit.

A pull request runs only the CI jobs whose inputs it changes: a change only to
`docs/` or Markdown runs none of the check jobs (`README.md` and `LICENSE` run
`build`, which packages them), a change to any crate runs the jobs that format,
lint, test and build the code (with `cargo-deny` in the Linux one for a crate's
`Cargo.toml`), and a change to the workflow, the lockfile or the toolchain runs
everything. `.github/scripts/ci-scope.py` has the rules, each run's summary says
why every job ran or skipped, and `CI result` is the one check that sums them
up. Pushes to `main`, release tags and manual runs always run every check.

## Release secrets

The release workflow publishes to four external destinations. Secrets are
provisioned **at the kryptic.sh org level** and inherited by this repo:

| Secret                 | Used by          | Visibility                            |
| ---------------------- | ---------------- | ------------------------------------- |
| `CARGO_REGISTRY_TOKEN` | `publish-crates` | org-wide                              |
| `AUR_SSH_KEY`          | `aur-bin`        | selected repos (krypt is allowlisted) |
| `BREW_SSH_KEY`         | `brew-tap`       | selected repos (krypt is allowlisted) |
| `SCOOP_SSH_KEY`        | `scoop-bucket`   | selected repos (krypt is allowlisted) |

Org admins manage these at `kryptic-sh/.github` org settings. Individual repo
contributors don't need to do anything.

Pushing a `v*` tag runs, on top of the usual check jobs (`linux`, `windows`,
`macos` and `distro`):

1. `build` — one archive per release target, plus sha256 sidecars
2. `github-release` — create the GitHub Release
3. `publish-crates` — publish to crates.io, idempotent (skips already-published
   versions) with 429 retries
4. `aur-bin` — render PKGBUILD + push to `aur.archlinux.org/krypt-bin.git`
5. `brew-tap` — render the formula + push to `kryptic-sh/homebrew-tap@main`
6. `scoop-bucket` — render the manifest + push to `kryptic-sh/scoop-bucket`

`cargo publish` rejects git dependencies, and `deny.toml` denies them
(`unknown-git = "deny"`) so one cannot slip in unnoticed and stop the crates
publishing.

If any step fails, re-run only the failed jobs with
`gh run rerun <run-id> --failed`. A full run of the tag stops at
`github-release` once the GitHub Release exists.

## License

By contributing, you agree your changes are MIT-licensed.
