# Settle where the publish secrets live

2026-12-14

Two recorded decisions disagree, so this is neither decided nor done.
`publish-crates`, `aur-bin`, `brew-tap` and `scoop-bucket` read
`CARGO_REGISTRY_TOKEN`, `AUR_SSH_KEY`, `BREW_SSH_KEY` and `SCOOP_SSH_KEY` from
the organisation: the `release` environment has a `v*` tag policy and no
secrets, and the repository has none (`gh api`, 2026-12-24). The comments in
`ci.yml` say they move to the environment.

- **Move them into the `release` environment** (decided 2026-12-13; the actions
  repository's backlog, "Publish secrets move into each repo's `release`
  environment"): organisation and repository secrets reach every job, and only
  an environment secret is limited to the jobs that name it. The owner sets each
  with `gh secret set <NAME> --env release -R kryptic-sh/krypt`. Deleting or
  narrowing the organisation's copies is a separate step that needs the owner's
  go-ahead.
- **Keep them on the organisation** (decided 2026-12-18): keys are rotated in
  one place for all kryptic-sh repositories, and the tag policy still gates the
  jobs that name the environment.

Either way, the "Release secrets" section of `CONTRIBUTING.md` and the `ci.yml`
comments must say what is true.

No recommendation: the owner is asked once for all repositories.
