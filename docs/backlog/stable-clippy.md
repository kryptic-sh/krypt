# CI lints on the pinned toolchain only

2026-12-14

The `linux`, `windows` and `macos` jobs follow `rust-toolchain.toml`
(`rust-checks` with no `toolchain` input), so every job that builds Rust runs
the pinned release. A lint that only a newer stable has is not seen until the
pin moves. Nothing was run to measure what a stable leg would flag.

- **Add a stable clippy leg.** The early warning returns, at the cost of a red
  job whenever a new lint lands.
- **Leave it.** New lints are fixed when the pin moves.

Recommendation: leave it, so that a new toolchain release cannot turn CI red by
itself.
