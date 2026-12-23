# `adopt --src` can suggest the wrong `dst`

2026-12-23

`build_link_suggestion` in `adopt.rs` prints `${HOME}/<src>` whenever the
destination ends with `src`, wherever it is:
`krypt adopt /etc/pacman.conf --src etc/pacman.conf` suggests
`${HOME}/etc/pacman.conf`. It needs the home directory to tell the two apart.
Found by reading the code.
