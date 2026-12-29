# Run as the Windows user who owns the sessions.
[CmdletBinding()]
param([string] $Executable = "$HOME\.local\bin\interlinked.exe")
$ErrorActionPreference = 'Stop'
$taskName = 'Interlinked'
$formerName = 'Interlinked-T3'
$user = [System.Security.Principal.WindowsIdentity]::GetCurrent().Name
$binary = (Get-Item -LiteralPath $Executable).FullName
$action = New-ScheduledTaskAction -Execute $binary -Argument '--serve' -WorkingDirectory $HOME
$principal = New-ScheduledTaskPrincipal -UserId $user -LogonType S4U -RunLevel Limited
$triggers = @(
    New-ScheduledTaskTrigger -AtStartup
    New-ScheduledTaskTrigger -AtLogOn -User $user
)
$settings = New-ScheduledTaskSettingsSet -ExecutionTimeLimit ([TimeSpan]::Zero) -MultipleInstances IgnoreNew -RestartCount 10 -RestartInterval (New-TimeSpan -Minutes 1) -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries
$existing = Get-ScheduledTask -TaskName $taskName -ErrorAction SilentlyContinue
if ($existing -and ($existing.Actions.Execute -ne $binary -or $existing.Actions.Arguments -ne '--serve')) {
    throw 'The task name is in use by another command.'
}
$former = Get-ScheduledTask -TaskName $formerName -ErrorAction SilentlyContinue
if ($former -and $former.Actions.Arguments -eq '--serve') {
    Stop-ScheduledTask -TaskName $formerName
    Unregister-ScheduledTask -TaskName $formerName -Confirm:$false
}
Register-ScheduledTask -TaskName $taskName -Action $action -Trigger $triggers -Principal $principal -Settings $settings -Force | Out-Null
Start-ScheduledTask -TaskName $taskName
Get-ScheduledTask -TaskName $taskName | Select-Object TaskName,State
