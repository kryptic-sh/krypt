# Known behaviour

Behaviour that surprises, with its cause. Open work is in the
[backlog](backlog/README.md).

## `cargo audit` warns about `heapless`

`cargo audit` reports `heapless` 0.8.0 as unsound (RUSTSEC-2026-0574 to -0582,
patched only in heapless 0.9.4). It reaches `krypt-core` through `gix` →
`gix-hash` → `faster-hex` 0.10.1, which declares heapless under
`[target.'cfg(not(feature = "alloc"))'.dependencies]`. Cargo does not evaluate
features in a target cfg, so heapless always lands in `Cargo.lock`, but
`gix-hash` builds `faster-hex` with `std`, which enables `alloc`, so the only
use of heapless there (in `encode.rs`, under `#[cfg(not(feature = "alloc"))]`)
is compiled out. They are warnings, so cargo-audit and cargo-deny pass. The
[`gix` upgrade](backlog/gix-upgrade.md) removes them.

## Defender quarantined the v0.6 Windows binaries

Defender quarantined the v0.6.0 and v0.6.1 Windows `krypt.exe` as
`Trojan:Win32/Bearfoos.B!ml`, a false positive. Checked on 2026-11-13: the
release zip is what CI built for the tag (the hash matches `SHA256SUMS`, the
release job log and scoop-bucket), and two rebuilds of the same source on the
`test/defender-rebuild` branch, one restoring the release job's `rust-cache`
entry and one with no cache, both scan clean and differ from the release only in
the link timestamp and PDB GUID; `.text` and every other section match byte for
byte. The verdict is tied to the release file's hash, not its code. A machine
that hits it needs the detection allowed in Windows Security. Stopping a
recurrence is an [open question](backlog/unsigned-binaries.md).

## `paru` reinstalls the old `krypt-bin` right after a release

The `aur-bin` job pushes the new PKGBUILD to the AUR git repository, but the AUR
RPC (and cgit) kept reporting the previous version for a while after v0.5.0, and
`paru -S krypt-bin` trusted it and reinstalled 0.4.4.
`paru -S --redownload --rebuild krypt-bin` refetches the PKGBUILD. To check what
was pushed, read `git ls-remote https://aur.archlinux.org/krypt-bin.git`, not
the RPC.
