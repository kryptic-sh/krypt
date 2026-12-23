# `setup` drops or duplicates answers and misses current values

2026-12-23

- A `[prompts.*]` section that no `[[template]]` names is asked, counted as run
  and never written (`setup_with_destinations_and_srcs`).
- `cmd_setup` passes no destinations under `--dry-run`, so `resolve_default`
  cannot read the current value. With `--yes`, a required field whose only
  default is `read_var` fails in the dry run and works in the real one.
- `read_hypr_var` and `write_hypr_vars` match only `$key = ` at the start of a
  line. With `$key=value` or an indented line, `setup` finds no current value
  and appends a second assignment at the end.
- `write_hypr_vars` rewrites CRLF line endings as LF, although its doc says the
  other lines are preserved verbatim.

Found by reading the code.
