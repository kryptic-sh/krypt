# Whether `main` requires `CI result`

2026-11-28

Nothing makes a change wait for CI before it reaches `main`: the `main` ruleset
only refuses deletion and force-push, and there is no branch protection
(`gh api`, 2026-12-24). If a check is to be required it is `CI result`: it fails
when a chosen job did not succeed or an unchosen one ran, whereas GitHub counts
a required check skipped by its `if:` as passing, and matrix job names such as
`distro (arch)` are fragile to require.

- **Require `CI result`.** A pull request, a Dependabot one included, cannot
  merge red. `ci.yml` runs on pushes to `main` and tags, pull requests and
  manual runs, so a commit pushed straight to `main` needs a manual run on a
  branch first (`workflow_dispatch` runs on any).
- **Leave it unrequired.** Work keeps landing on `main` directly.

Recommendation: leave it unrequired while work lands by direct push, since
requiring it adds a branch push and a manual run before every landing.
