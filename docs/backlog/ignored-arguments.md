# Some arguments are refused or silently ignored

2026-12-23

Found by reading `cmd_external`, `cmd_paths` and `install_deps`:

- `krypt <group>` and `krypt menu` hide other platforms' commands without saying
  so: `list_in_group` drops them before the count, so the "run with --all" hint
  in `cmd_external` and `cmd_menu` never prints.
- `krypt <group>` has no `--all`, which `krypt menu` has, and rejects `--help`,
  which the `Command::description` docs promise.
- A trailing `--config` with no value is ignored there.
- `krypt paths --config` with a missing file is ignored.
- `krypt deps --group` with an unknown name installs nothing and exits 0.

A `required_platforms` value that matches no platform is silent too; the
[refactor plan](../plan/refactor.md) proposes making it a load error.
