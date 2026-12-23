# Pruning leaves empty destination directories

2026-11-02

When a `[[link]]` entry is dropped, `link` and `update` prune its deployed files
but not the directories krypt created for them: retiring the mxaddict dotfiles'
`.config/swaync/**/*` link left an empty `~/.config/swaync/`. Removing a
directory only when it is empty and krypt created it needs the manifest to
record created directories, which it does not.
