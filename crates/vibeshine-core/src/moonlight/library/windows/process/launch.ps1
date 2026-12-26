# A single, non-elevated interactive action. Its task definition contains
# neither the game command nor the desktop environment.
$ErrorActionPreference = 'Stop'
$scheduler = New-Object -ComObject Schedule.Service
$scheduler.Connect()
$folder = $scheduler.GetFolder('\')
$sid = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
$task = $scheduler.NewTask(0)
$task.Principal.UserId = $sid
$task.Principal.LogonType = 3
$task.Principal.RunLevel = 0
$task.Settings.ExecutionTimeLimit = 'PT0S'
$task.Settings.DisallowStartIfOnBatteries = $false
$task.Settings.StopIfGoingOnBatteries = $false
$task.Settings.Priority = 5
$action = $task.Actions.Create(0)
$action.Path = "$PSHOME\powershell.exe"
$action.WorkingDirectory = $PSHOME
$action.Arguments = '-NoProfile -NonInteractive -WindowStyle Hidden -EncodedCommand WORKER_CODE'
$name = 'Amaterasu-App-WORKER_ID'
$registered = $folder.RegisterTaskDefinition($name, $task, 2, $sid, $null, 3, $null)
try {
    $seat = [Diagnostics.Process]::GetCurrentProcess().SessionId
    $running = $registered.RunEx($null, 4, $seat, $null)
    $clock = [Diagnostics.Stopwatch]::StartNew()
    do {
        $running.Refresh()
        if ($running.State -notin 2,4 -or $clock.Elapsed.TotalSeconds -gt 5) { throw 'The desktop worker did not start.' }
        if ($running.State -eq 4 -and $running.EnginePID) { break }
        Start-Sleep -Milliseconds 15
    } while ($true)
    [Console]::Write([int]$running.EnginePID)
} finally {
    $folder.DeleteTask($name, 0)
}
