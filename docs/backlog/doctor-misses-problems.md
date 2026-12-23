# `doctor` misses problems and exits 0 on one

2026-12-23

- `doctor::check_link_sources` reads only `src`, so a `src_glob` directory that
  is gone still reports "all N exist".
- `DoctorReport::is_all_green` leaves out `hooks` and `package_manager`, while
  `render_text` counts their warnings: a hook that never runs prints a check
  that needs attention and exits 0.

Found by reading the code.
