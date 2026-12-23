# `file://` clones need `git-upload-pack` on `PATH`

2026-09-21

gix's local transport spawns `git-upload-pack`, so `krypt init <file://...>`
fails with "program not found" where only `git` is on `PATH`, and so do the
tests that clone one: `init::tests::clone_from_local_file_url` and the
`a_fast_forward_*` tests in `update.rs`. Scoop's git is such a case: it shims
`git` but not `git-upload-pack`, which sits in its `cmd` folder, while Git for
Windows' own installer puts that folder on `PATH`. Seen on a Windows machine
after moving from winget's git to Scoop's. HTTPS clones are unaffected.

Either find `git-upload-pack` next to the `git` on `PATH`, following a Scoop
shim, or document it.
