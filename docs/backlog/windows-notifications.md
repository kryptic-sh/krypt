# The Windows notify backend blocks

2026-09-15

`notify::command_for(NotifyBackend::PowerShell, ..)` runs
`[System.Windows.Forms.MessageBox]::Show`, a modal dialog that does not return
until it is dismissed, so `krypt notify`, and a hook or step that runs it, waits
on the user. It spawns `powershell`, the 5.1 that ships with Windows, although
the mxaddict dotfiles standardise on PowerShell 7 (`pwsh`). The `notify` module
docs already reject the BurntToast module, which most users would have to
install. No choice here can be seen on a headless CI runner: check it by hand on
a desktop.

- **A toast** through WinRT's `ToastNotificationManager` from Windows PowerShell
  5.1. Does not block.
- **Keep the dialog**, running `pwsh` first with `powershell` as the fallback.

Recommendation: the toast, since it does not block and installs nothing.
