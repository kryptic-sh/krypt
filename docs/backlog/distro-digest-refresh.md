# Nothing refreshes the distro image digests

2026-12-21

The `distro` matrix in `ci.yml` used to run on rolling tags (`archlinux:latest`,
`debian:stable` and the like), so a distro release that broke `krypt deps`
turned it red. The images are now pinned by index digest, as the owner's rule
pins every image, and that early warning is gone until someone refreshes them by
hand with the command in the job's comment: Dependabot's docker ecosystem does
not read workflow matrices.

- **Refresh them as part of each release**, with the dependency update.
- **A scheduled job or tool** that proposes new digests.
- **Leave it** to whoever notices.

Recommendation: refresh them at each release, since a release already updates
the dependencies and this needs no new job.
