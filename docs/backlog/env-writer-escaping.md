# Settle how `setup`'s `env` writer escapes answers

2026-12-23

`write_env` quotes only an answer with whitespace and escapes nothing, so `"`,
`;`, a backtick or `$(` in an answer changes what the shell runs when the file
is sourced. 0.8.1 kept the quoting of 0.8.0, since `$HOME/bin` in an answer must
still expand. The change is planned for 0.9.0; which form it takes is open.

- **Escape everything but `$VAR` references.** Every config is covered without
  an edit. An answer that relies on `$(…)` or other shell syntax stops working.
- **Add a field setting that says an answer is literal text.** Nothing changes
  for existing configs, which stay unescaped until edited, and krypt 0.8.x
  refuses a config with the new key (the schema denies unknown fields).

Recommendation: escape everything but `$VAR` references, since it protects
existing configs and adds no key an older krypt would refuse.
