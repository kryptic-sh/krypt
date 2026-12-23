# `[paths]` overrides do not reach step args or predicates

2026-12-23

`include::load_noting_unmatched`, which `load_with_includes` wraps, calls
`resolve_step_vars` with a plain `Resolver::new()`, so a `${NAME}` defined only
under `[paths]` fails the load as an unknown variable, and an overridden
built-in keeps its default in step args. `dispatch::run_in_group_with` and
`dry_run_plan` build `DefaultPredicateEnv` without the overrides too; `hooks`
applies them. [The migration guide](../migrating-from-bash.md) says step args
see the overrides. Found by reading the code.
