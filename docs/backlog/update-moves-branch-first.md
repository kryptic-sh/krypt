# A failed `update` checkout leaves the branch moved

2026-12-23

`gix_ff_pull` in `update.rs` moves the branch ref before it replaces the working
tree, so a checkout that fails leaves the branch on the new commit with an old
or partial tree, which the next run calls dirty. Found by reading the code.

The [refactor plan](../plan/refactor.md) keeps that order when it cuts the
function, and reports the checkout's discarded outcome with its other discarded
results.
