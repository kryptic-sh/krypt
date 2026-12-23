# `[[command]]` steps cannot use the terminal

2026-09-15

`RealProcessExec` in `runner.rs` gives every step `stdin` from `/dev/null`
(unless it is a `pipe` step) and captures `stdout` and `stderr`. The output of a
`run` step without `capture` is discarded, and a program that prompts reads EOF.
The mxaddict dotfiles declare such a command: `system clearkeys` wraps a script
that asks for confirmation on `stdin`. Hooks run through the same
`RealProcessExec`.

- **Inherit the terminal for `run` steps without `capture`.** Changes what users
  see for every command, and for hooks.
- **A per-step opt-in**, such as `interactive = true`. A schema change that
  older krypt refuses, needed on `[[hook]]` too if hooks are to prompt.

Recommendation: the opt-in, since no existing command changes behaviour.
