# `notify` steps never reach the desktop

2026-09-15

The schema docs say a `notify` step sends a desktop notification, but
`dispatch::run_in_group` builds its notifier with
`AutoNotifier::with_backend(NotifyBackend::Stderr)`, so `notify` steps and
`on_fail = "notify"` in a `[[command]]` print to `stderr`.
`[meta] notify_backend` reaches `krypt notify` alone: a `[[hook]]` has only
`run` (`runner::execute_hook`), so the notifier `hooks::run` builds from the
setting is never called. The commit that added the dispatcher (`f9a207a`) gives
no reason.

- **Use the setting for `notify` steps.** They do what the schema says, but on
  Windows `auto` picks a [dialog that blocks](windows-notifications.md).
- **Keep `stderr` and say so in the schema docs.** A command that wants a
  desktop notification runs `krypt notify`.

Recommendation: use the setting once the Windows backend no longer blocks, since
the step's documented job is a desktop notification.
