# A deploy that stops halfway can leave stale records or missing files

2026-12-23

- When a write fails and the manifest cannot be saved either, on a full disk
  say, or when krypt is killed mid-deploy, what was written is not recorded. The
  old records then vouch for files that have changed since, and `adopt` can copy
  one of them over an uncommitted source. After such a failure, run `krypt link`
  before `adopt`.
- `relink` removes what it is about to write again. A write that fails, through
  a link into a deleted directory say, stops before the rest is written back,
  and `link` then stops at the same place each time: the files from there on
  stay missing until the cause is fixed.
