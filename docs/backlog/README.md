# Backlog

Open work only, one line per item: its title, linked to its file in this
directory, and its issue number if it has one. The commit that closes an item
deletes its file and its line.

## Waiting on the owner

- [Settle how `setup`'s `env` writer escapes answers](env-writer-escaping.md)
- [Settle where the publish secrets live](publish-secrets-home.md)
- [Refactor plan: the go-ahead and its decisions](refactor-plan-decisions.md)
- [Whether `main` requires `CI result`](ci-result-required.md)
- [Third-party actions float on major tags](release-actions-float.md)
- [Nothing refreshes the distro image digests](distro-digest-refresh.md)
- [CI lints on the pinned toolchain only](stable-clippy.md)
- [The macOS and Windows binaries are unsigned](unsigned-binaries.md) (#60)
- [`[[command]]` steps cannot use the terminal](interactive-steps.md)
- [`notify` steps never reach the desktop](command-notify-backend.md)
- [The Windows notify backend blocks](windows-notifications.md)
- [Styled output and progress indicators](styled-output.md)

## Deploy

- [krypt cannot always tell which checkout owns a file](checkout-ownership.md)
- [A deploy that stops halfway can leave stale records or missing files](interrupted-deploy.md)
- [`link` does not name the conflicts it skips](link-conflicts-unnamed.md)
- [A link that becomes a template keeps its old record where it was edited](link-to-template-record.md)
- [Pruning leaves empty destination directories](prune-empty-directories.md)
- [No Windows test re-deploys a read-only file](windows-read-only-redeploy.md)

## Commands

- [`adopt --src` can suggest the wrong `dst`](adopt-src-suggestion.md)
- [`battery` does not work off Linux](battery-off-linux.md)
- [`doctor` misses problems and exits 0 on one](doctor-misses-problems.md)
- [`file://` clones need `git-upload-pack` on `PATH`](file-clone-upload-pack.md)
- [Some arguments are refused or silently ignored](ignored-arguments.md)
- [An ignored hook failure logs no reason](ignored-hook-errors.md)
- [`[paths]` overrides do not reach step args or predicates](paths-overrides.md)
- [`setup` drops or duplicates answers and misses current values](setup-answers.md)
- [A failed `update` checkout leaves the branch moved](update-moves-branch-first.md)

## Packages

- [`krypt deps` is barely tried on brew, scoop and winget](package-managers-untested.md)

## CI and release

- [Upgrade `gix` to 0.91](gix-upgrade.md)
- [Two release targets are built but never tested](release-targets-untested.md)
- [A dispatched tag has no verdict, and a stale test path](release-workflow-loose-ends.md)

## Docs

- [README, CONTRIBUTING, SECURITY and the migration guide lag the code](docs-lag-the-code.md)
