# Styled output and progress indicators

2026-11-28

Command output is plain `println!` text, and the slow steps show nothing while
they run. Wanted: styled output (colour, symbols, aligned status lines) across
the commands, and progress indicators on the clone in `krypt init`, the fetch
and checkout in `krypt update`, the installs in `krypt deps` and any other long
step.

The gix calls in `init.rs` and `update.rs` pass `gix::progress::Discard`, and
installs go through `krypt-pkg`'s `Runner`. `console`, `anstyle`, `anstream` and
`owo-colors` are in `Cargo.lock` already, but `krypt-cli` depends on none of
them directly.

Colour and spinners must be off when stdout is not a terminal and under
`NO_COLOR`. `krypt-cli`'s tests match the current text, one through an `insta`
snapshot. A package manager that prompts (`sudo`, `paru`) keeps the terminal to
itself, so a spinner cannot draw over it.

A new dependency is the owner's call:

- **Add `indicatif`** for the progress bars.
- **Draw them on a crate already in `Cargo.lock`**, such as `console`.

Recommendation: `indicatif`, which is built on `console` and handles redrawing
and non-terminals itself.
