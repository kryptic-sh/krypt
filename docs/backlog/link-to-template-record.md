# A link that becomes a template keeps its old record where it was edited

2026-12-24

When a repo moves a file from `[[link]]` to `[[template]]`, a machine that
edited the file keeps it, as it should, but its manifest record stays a link:
`narrow_conflicts` in `deploy.rs` leaves a kept template out of the plan, so
nothing records it again. `krypt diff` then calls the file drifted and exits 1
(`is_local_edit` in `manifest.rs`), and `krypt adopt` without a path would copy
the machine's own values into the repo (`adopt_edits` in `adopt.rs`). Read at
0.8.1, not run as a deploy.

Fix: set the kind of a kept template's record to template in `deploy`. Until
then the way round is to put the repo's file back, run `krypt update`, and
restore the machine's own.
