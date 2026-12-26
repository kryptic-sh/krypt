# Upgrade `gix` to 0.91

2026-11-27

`krypt-core` pins `gix` 0.84, the release the old stash fork was based on. 0.91
replaces the per-module error types (`gix::open::Error`, `gix::clone::Error`,
`gix::remote::fetch::Error`, …) with a single `gix::Error`, so `UpdateError` and
`InitError` need reworking and their variants mostly collapse. Dependabot's pull
request 84 does not build: its CI run of 2026-12-22 has compile errors in
`update.rs`, `init.rs` and `copy.rs`.

The upgrade also clears the [`heapless` advisories](../known-behaviour.md): the
pull request's lockfile has `faster-hex` 2.x and no `heapless`.

The [refactor plan](../plan/refactor.md) says where it fits among the refactor
slices. Issue #44 (auto-stash in `update`) waits for gix to gain a stash API;
check for one while upgrading.
