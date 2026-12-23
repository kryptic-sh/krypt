# Third-party actions float on major tags

2026-11-13

`ci.yml` pins the kryptic-sh/actions steps to an exact commit, but
`actions/checkout`, `actions/upload-artifact`, `actions/download-artifact` and
`Swatinem/rust-cache` follow major tags, `build` makes the published archives
with a floating `actions/checkout` and `actions/upload-artifact`, and
`actions/download-artifact` runs in the job that holds `contents: write`.
`.github/dependabot.yml` says why they float: a floating tag tracks every minor
and patch release, and a Dependabot pin can be older than what the tag resolves
to. Raised while ruling out a compromised release; nothing was found wrong.

- **Pin them to commit SHAs**, with Dependabot bumping them. A moved tag changes
  nothing; updates arrive as pull requests.
- **Keep them floating.**

Recommendation: pin them in `build` and in the jobs that hold `contents: write`
or read a publish secret, since a moved tag in any of those reaches what users
install.
