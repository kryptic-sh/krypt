# `battery` does not work off Linux

2026-09-15

- `battery::default_reader` returns `UnsupportedReader` off Linux, so
  `krypt battery report` and `log` only work there. Needs an IOKit reader
  (macOS) and `GetSystemPowerStatus` (Windows). CI runners have no battery, so
  neither is observable there.
- `format_timestamp_local` runs `date "+%Y-%m-%d %H:%M:%S"`, as the old bash
  script did, and writes `epoch:<secs>` when that fails. Windows has no `date`
  executable unless Git's `usr\bin` is on `PATH` (the GitHub runner has it, so
  CI never sees the fallback). Formatting local time natively needs a time-zone
  crate: `jiff` is in `Cargo.lock` through `gix`, but depending on it directly
  is a new dependency and needs a yes.
