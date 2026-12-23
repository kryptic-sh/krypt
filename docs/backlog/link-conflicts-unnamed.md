# `link` does not name the conflicts it skips

2026-10-22

`krypt link` and `krypt update` print a count ("conflicts skipped: N") and warn
by name only for a file `adopt` imported and never deployed, or a repo's own
file reached through a link. Finding the rest means working out every entry's
destination by hand, and `krypt diff` walks only the manifest, so it does not
help for a destination krypt never recorded. Listing each skipped `dst`, at
least under `--dry-run`, would make the count usable.
