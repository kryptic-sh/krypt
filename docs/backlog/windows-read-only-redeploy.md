# No Windows test re-deploys a read-only file

2026-09-15

`copy_atomic` in `copy.rs` copies the source to a temporary file and renames it
over the destination, and `fs::copy` carries the read-only attribute across. On
access denied, the pinned toolchain's `fs::rename` retries with a rename that
its own comment says ignores the read-only attribute, but the retry's flags lack
`FILE_RENAME_FLAG_IGNORE_READONLY_ATTRIBUTE`. Whether a second `link` succeeds
is unknown: nobody has tried it on Windows.

The check is a Windows test that deploys a read-only file twice.
`unix_mode_is_preserved` in `tests/copy_engine.rs` is Unix-only, and nothing
checks file attributes.
