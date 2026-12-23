# A dispatched tag has no verdict, and a stale test path

2026-12-14

- `tag-release-status` in `ci.yml` only runs for `event_name == 'push'`, while
  the release jobs run for any `v*` ref, so a `workflow_dispatch` on a tag
  publishes with no verdict. lyr and tmxr gate theirs the same way.
- `.github/scripts/ci-scope.py`'s `test_docs_only_runs_nothing` names
  `pkg/homebrew/krypt.rb.in`, which no longer exists, and `docs/backlog.md`,
  which is now a directory. Harmless: each only has to be a `pkg/` or `docs/`
  path.
