# The macOS and Windows binaries are unsigned

2026-11-13

Issue #60 says Gatekeeper and SmartScreen warn about the released binaries, and
proposes self-signing them as an interim. Defender also quarantined the v0.6.0
and v0.6.1 `krypt.exe` as malware, a false positive
([what was checked](../known-behaviour.md)); nothing has been done to stop that
recurring on a later release.

- **Self-sign**, as #60 proposes. By its own account both systems still warn.
- **Sign with certificates they trust.** #60 gives yearly prices; free
  programmes for open source were not looked into.
- **Leave them unsigned** and report a Defender verdict to Microsoft as a false
  positive when one recurs. Users allow the warnings themselves.

Recommendation: leave them unsigned, report a recurring verdict and close #60,
since a self-signed certificate would not remove either warning.
