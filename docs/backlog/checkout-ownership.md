# krypt cannot always tell which checkout owns a file

2026-12-23

Cases 0.8.1 does not cover:

- A manifest holding an empty repo path, as 0.8.0 recorded a run from inside the
  repo, names no old checkout. One whose config is not called `.krypt.toml` is
  then not recognised through a linked directory.
- With such a path krypt cannot tell that the old repo is gone either, so the
  first run from a new repo writes over unedited files that both declare.
  Refusing would conflict for everyone who ran `link` inside their repo.
- A file reached through a link is recognised as a checkout's only when it lies
  at the recorded `src` there, so a checkout laid out differently is not.

A deleted checkout can also leave files that `update` will not write, ending in
a conflict until `krypt link --force`. Both are named as exceptions in the
sequence test (`deploy/sequences.rs`):

- With the recorded repo deleted, nothing on record is written over, not even
  what another repo deployed during a held run, whose records name that repo.
  Refusing only the records not sourced under the current repo would fix it.
- A clone that ran a held `link` with content the recorded repo did not have,
  and was then deleted: what it wrote is kept, as maybe the only copy. That
  change would not help here.
