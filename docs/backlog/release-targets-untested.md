# Two release targets are built but never tested

2026-09-15

The `x86_64-unknown-linux-musl` and `aarch64-unknown-linux-gnu` release binaries
are compiled by the `build` job, and no job runs tests, or the binary, on them.
It would take a test leg for musl, and an arm64 runner or emulation for the
other.
