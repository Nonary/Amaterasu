#Requires -Version 5.1
#Requires -RunAsAdministrator
[CmdletBinding()]
param(
    [Parameter(Mandatory=$true)][ipaddress]$Peer,
    [ValidateRange(1029,65514)][int]$Port = 48189,
    [ValidateSet('1','sdl','vhf','xinput')][string]$Mode,
    [string]$PlayerName, [switch]$Isolated, [switch]$ManagedRdp, [switch]$ManagedRemoteDisplay,
    [switch]$ManagedVhf, [string]$ConsoleGamepad,
    [switch]$Child, [switch]$RequireRemoteDisplay, [switch]$Background,
    [ValidateRange(640,7680)][int]$Width = 1920,
    [ValidateRange(480,4320)][int]$Height = 1080,
    [switch]$Check, [switch]$AutomaticSignInOnly,
    [Parameter(DontShow)][switch]$GuardSteamStartup,
    # The child worker verifies its actual desktop before opening any services.
    [Parameter(DontShow)][uint32]$ExpectedSession,
    [Parameter(DontShow)][int]$OwnerPid,
    [Parameter(DontShow)][long]$OwnerStart,
    [Parameter(DontShow)][guid]$Instance
)
$ErrorActionPreference = 'Stop'
if ($AutomaticSignInOnly -and !$Child) { throw 'Use -AutomaticSignInOnly with -Child.' }
if ($AutomaticSignInOnly -and $PSEdition -ne 'Desktop') {
    throw 'Use Windows PowerShell 5.1 (powershell.exe -STA) for -AutomaticSignInOnly.'
}
if ($Peer.AddressFamily -ne 'InterNetwork' -or $Peer.Equals([ipaddress]::Any)) {
    throw 'Supply one Moonlight peer IPv4 address.'
}
if (-not [Environment]::Is64BitProcess) { throw 'Use 64-bit Windows PowerShell.' }
$exe = Join-Path $PSScriptRoot 'vibeshine-core.exe'
foreach ($name in 'vibeshine-core.exe','streaming-host-remote-hdr.exe','web\index.html','ChildDesktop.cs') {
    if (-not (Test-Path -LiteralPath (Join-Path $PSScriptRoot $name) -PathType Leaf)) {
        throw "Missing package file $name"
    }
}
# Explorer runs the shared profile's Run entries before the child host exists.
# Keep the snapshot in a separate process. EOF also restores it if the launcher
# exits abnormally. Never execute the saved text or change StartupApproved.
function Protect-SteamStartup([Microsoft.Win32.RegistryKey]$RunKey) {
    $saved = $null
    $held = $false
    try {
        if ($RunKey) {
            $saved = $RunKey.GetValue('Steam', $null, 'DoNotExpandEnvironmentNames')
            if ($null -ne $saved) {
                if ($RunKey.GetValueKind('Steam') -ne 'String' -or
                    $saved -notmatch '^\s*"[a-z]:\\[^"]+\\steam\.exe"\s+-silent\s*$') {
                    throw 'Unexpected Steam startup command. Check Steam auto-start before opening a shared child.'
                }
                if ($RunKey.GetValue('Steam') -cne $saved) { throw 'Steam startup changed during sign-in.' }
                $RunKey.SetValue('Steam', '', 'String')
                $held = $true
                if ($RunKey.GetValue('Steam') -cne '') { throw 'Could not pause Steam auto-start.' }
            }
        }
        [Console]::Out.WriteLine('ready')
        [Console]::Out.Flush()
        [void][Console]::In.ReadLine()
    } finally {
        if ($held -and $RunKey.GetValue('Steam') -ceq '' -and $RunKey.GetValueKind('Steam') -eq 'String') {
            $RunKey.SetValue('Steam', $saved, 'String')
            if ($RunKey.GetValue('Steam') -cne $saved) { throw 'Steam startup restoration failed.' }
        }
    }
}

if ($GuardSteamStartup) {
    if (-not [Console]::IsInputRedirected -or -not [Console]::IsOutputRedirected) {
        throw 'Steam startup protection requires a launcher pipe.'
    }
    $key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Software\Microsoft\Windows\CurrentVersion\Run', $true)
    try { Protect-SteamStartup $key } finally { if ($key) { $key.Dispose() } }
    return
}

function Stop-SteamGuard($Process) {
    if (!$Process) { return }
    try {
        $Process.StandardInput.Close()
        if (!$Process.WaitForExit(5000) -or $Process.ExitCode -ne 0) {
            Write-Warning 'Steam auto-start restoration was not confirmed. Check Steam startup settings.'
        }
    } catch {
        Write-Warning 'Could not confirm Steam auto-start restoration. Check Steam startup settings.'
    } finally { $Process.Dispose() }
}

function Start-SteamGuard {
    $guard = [Diagnostics.Process]::new()
    $guard.StartInfo.FileName = Join-Path $PSHOME 'powershell.exe'
    $guard.StartInfo.Arguments = "-NoProfile -NonInteractive -File ""$PSCommandPath"" -Peer $Peer -GuardSteamStartup"
    $guard.StartInfo.CreateNoWindow = $true
    $guard.StartInfo.UseShellExecute = $false
    $guard.StartInfo.RedirectStandardInput = $true
    $guard.StartInfo.RedirectStandardOutput = $true
    if (!$guard.Start()) { throw 'Could not start Steam protection.' }
    try {
        $ready = $guard.StandardOutput.ReadLineAsync()
        if (!$ready.Wait(10000) -or $ready.Result -ne 'ready' -or $guard.HasExited) {
            throw 'Steam startup protection unavailable. Check the Steam startup command. No child was requested.'
        }
        return $guard
    } catch { Stop-SteamGuard $guard; throw }
}

if (-not ('Amaterasu.ChildDesktop' -as [type])) {
    $options = @{}
    if ($PSEdition -eq 'Core') { $options.CompilerOptions = '/define:POWERSHELL_CORE' }
    Add-Type -Path (Join-Path $PSScriptRoot 'ChildDesktop.cs') -ReferencedAssemblies System.Windows.Forms,System.Drawing @options
}
$self = [Diagnostics.Process]::GetCurrentProcess()
$console = [Amaterasu.ChildDesktop]::WTSGetActiveConsoleSessionId()
if ($self.SessionId -le 0 -or $console -in 0,([uint32]::MaxValue)) { throw 'An interactive desktop is required.' }

# Explicit modes and child desktops retain their own controller policies.
if (!$Mode) { $Mode = if ($Child -or $ExpectedSession -or $self.SessionId -ne $console) { '1' } else { 'xinput' } }
if ($ManagedVhf -and !$ManagedRdp) { throw 'Use -ManagedVhf with -ManagedRdp.' }
if ($ConsoleGamepad -and (!$ManagedVhf -or $ConsoleGamepad -notmatch '^HID\\VID_[A-F0-9]{4}&PID_[A-F0-9]{4}[^\\]*&IG_00\\[A-F0-9&]+$')) {
    throw 'Use -ManagedVhf and the exact console gamepad HID collection instance ID.'
}
if ($ManagedRemoteDisplay -and !$ManagedRdp) { throw 'Use -ManagedRemoteDisplay with -ManagedRdp.' }
if ($ManagedRdp -and ($Mode -ne 'xinput' -or $PlayerName -or $Isolated -or $Child -or $ExpectedSession)) {
    throw 'Managed RDP requires the paired console endpoint and a host configured for simultaneous remote desktops.'
}
if ($ManagedRdp) {
    foreach ($file in 'ManagedSeatController.ps1','ManagedSeatController.cs','amaterasu-seat.exe') {
        if (!(Test-Path -LiteralPath (Join-Path $PSScriptRoot $file) -PathType Leaf)) {
            throw "Missing package file $file"
        }
    }
    $service = Get-CimInstance Win32_Service -Filter "Name='TermService'"
    if ($service.State -ne 'Running') {
        throw 'Managed desktops require Remote Desktop Services to be running.'
    }
    if (!$ManagedRemoteDisplay -and !(Get-NetTCPConnection -LocalPort 3389 -State Listen -OwningProcess $service.ProcessId -ErrorAction SilentlyContinue)) {
        throw 'Managed RDP needs a running local Remote Desktop listener on the default port.'
    }
    if ($ManagedRemoteDisplay) {
        $station = Get-ItemProperty 'HKLM:\SYSTEM\CurrentControlSet\Control\Terminal Server\WinStations\Sunshine-Idd'
        $listeners = @(Get-NetTCPConnection -State Listen -LocalPort 3397)
        if ($station.LoadableProtocol_Object -ne '{D71DBC73-0CC8-426C-A0DF-6426B3FEAA55}' -or
            $station.PortNumber -ne 3397 -or $station.UserAuthentication -ne 1 -or
            $station.SecurityLayer -ne 2 -or !$listeners.Count -or
            ($listeners | Where-Object OwningProcess -ne $service.ProcessId) -or
            (Get-Service AmaterasuDisplay).Status -ne 'Running') {
            throw 'The local Sunshine RDS listener or Amaterasu display service is unavailable.'
        }
        foreach ($transport in 'TCP','UDP') {
            $guard = Get-NetFirewallRule -Name "Amaterasu-LocalDisplay-$transport" -PolicyStore ActiveStore
            $ports = $guard | Get-NetFirewallPortFilter
            if ($guard.Enabled -ne 'True' -or $guard.Action -ne 'Block' -or
                $guard.Direction -ne 'Inbound' -or $ports.Protocol -ne $transport -or
                3397 -notin $ports.LocalPort) {
                throw 'Dedicated listener network protection is unavailable.'
            }
        }
        Write-Host 'Sunshine remote display selected. HDR requires a verified 10-bit stream.'
    }
    Write-Warning 'Isolated games open in the console user profile by default, including files and saves. Review each pairing in Devices > Multiseat.'
    Write-Host 'Managed RDP enabled. This host must allow a separate desktop without disconnecting the console.'
}
if ($Mode -eq 'xinput') {
    if ($Child -or $ExpectedSession -or $self.SessionId -ne $console) { throw 'Use a local player profile for private XInput.' }
    if ($PlayerName) {
        if ($Isolated) { throw 'Choose a managed isolated endpoint or an explicit local account.' }
        $account = Get-LocalUser -Name $PlayerName
        if (!$account.Enabled -or $account.Name -ine $PlayerName) { throw 'Select one enabled local Windows user.' }
        $secondary = $account.SID.Value -ne [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
    } else {
        $secondary = $Isolated.IsPresent
        if (!(Test-Path -LiteralPath (Join-Path $PSScriptRoot 'Amaterasu-Worker.ps1') -PathType Leaf)) { throw 'The managed profile worker is missing.' }
    }
} elseif ($PlayerName -or $Isolated) { throw 'A player profile requires -Mode xinput.' }

function Wait-SeatTick {
    [Windows.Forms.Application]::DoEvents()
    Start-Sleep -Milliseconds 100
}
function Start-ChildDesktop {
    if ($self.SessionId -ne $console -or [Threading.Thread]::CurrentThread.ApartmentState -ne 'STA') {
        throw 'Run the child launcher from the console with powershell.exe -STA.'
    }
    [Amaterasu.ChildDesktop]::Preflight()
    if ((Get-Service TermService).Status -ne 'Running') { throw 'Remote Desktop Services is unavailable.' }
    $scheduler = New-Object -ComObject Schedule.Service
    $scheduler.Connect()
    $folder = $scheduler.GetFolder('\')
    if ($Check) {
        Write-Host 'Windows child-session prerequisites passed. The display can only be checked inside the child.'
        return
    }
    $token = [guid]::NewGuid()
    $name = "Amaterasu-Child-$token"
    $ready = [Threading.EventWaitHandle]::new($false, 'ManualReset', "Global\$name-ready")
    $stop = [Threading.EventWaitHandle]::new($false, 'ManualReset', "Global\$name-stop")
    $form = [Windows.Forms.Form]::new()
    $form.Text = 'Amaterasu child desktop - close to stop streaming and disconnect'
    $form.Width = 960
    $form.Height = 640
    $client = [Amaterasu.ChildDesktop]::new()
    $registered = $null
    $running = $null
    $guard = $null
    try {
        $client.Dock = 'Fill'
        $form.Controls.Add($client)
        $form.Show()
        if ($AutomaticSignInOnly) {
            Write-Host 'Trying Windows automatic child sign-in with credential prompts disabled.'
        } else {
            Write-Host 'Windows may ask for sign-in when creating this child. Keep this launcher open to reuse it across streams.'
        }
        $guard = Start-SteamGuard
        $client.OpenDesktop($Width, $Height, [bool]$AutomaticSignInOnly)
        $timer = [Diagnostics.Stopwatch]::StartNew()
        do {
            Wait-SeatTick
            if ($form.IsDisposed -or $timer.Elapsed.TotalSeconds -gt 300) { throw 'Child sign-in cancelled or timed out.' }
            $connection = $client.ConnectionState()
            if ($AutomaticSignInOnly -and ($connection -eq 0 -or $timer.Elapsed.TotalSeconds -gt 45)) {
                if ($client.DisconnectReason -eq 2055) {
                    throw 'Windows declined automatic child sign-in (RDP 2055). Windows Hello can require an interactive sign-in. Retry without -AutomaticSignInOnly on the console or use Password at the next Windows sign-in.'
                }
                throw "Automatic child connection failed or timed out (RDP reason $($client.DisconnectReason)). No credentials were requested."
            }
            $seat = [Amaterasu.ChildDesktop]::ChildId()
        } until ($connection -eq 1 -and $seat -ne [uint32]::MaxValue)
        if ($seat -eq 0 -or $seat -eq $console) { throw 'Windows did not assign a child desktop.' }

        # A child ID can arrive before there is an interactive logon. RunEx
        # can block the STA at that point and starve the RDP message pump.
        $timer.Restart()
        do {
            Wait-SeatTick
            if ($form.IsDisposed -or $client.ConnectionState() -ne 1 -or
                [Amaterasu.ChildDesktop]::ChildId() -ne $seat) { throw 'Child desktop disconnected during sign-in.' }
            if ($timer.Elapsed.TotalSeconds -gt 30) { throw 'The child Windows shell did not start.' }
            $shell = Get-Process explorer -ErrorAction SilentlyContinue | Where-Object SessionId -eq $seat
        } until ($shell)

        # Windows can delay Run commands past the first Explorer window.
        $signedIn = [Diagnostics.Stopwatch]::StartNew()
        if ($guard.HasExited) { throw 'Steam startup protection ended during sign-in.' }

        # One interactive launch in the new child under this same account.
        # The task has no triggers, no stored password and no restart policy.
        $sid = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
        $task = $scheduler.NewTask(0)
        $task.Principal.UserId = $sid
        $task.Principal.LogonType = 3
        $task.Principal.RunLevel = 1
        $task.Settings.ExecutionTimeLimit = 'PT0S'
        $task.Settings.DisallowStartIfOnBatteries = $false
        $task.Settings.StopIfGoingOnBatteries = $false
        $task.Settings.Priority = if ($Background) { 7 } else { 5 }
        $action = $task.Actions.Create(0)
        $action.Path = Join-Path $env:SystemRoot 'System32\WindowsPowerShell\v1.0\powershell.exe'
        $action.WorkingDirectory = $PSScriptRoot
        $action.Arguments = "-NoProfile -STA -File ""$PSCommandPath"" -Peer $Peer -Port $Port -Mode $Mode" +
            " -ExpectedSession $seat -OwnerPid $PID -OwnerStart $($self.StartTime.ToFileTimeUtc()) -Instance $token"
        if ($RequireRemoteDisplay) { $action.Arguments += ' -RequireRemoteDisplay' }
        if ($Background) { $action.Arguments += ' -Background' }
        $registered = $folder.RegisterTaskDefinition($name, $task, 2, $sid, $null, 3, $null)
        $running = $registered.RunEx($null, 4, $seat, $null)
        $timer.Restart()
        $started = $false
        while (-not $form.IsDisposed -and $client.ConnectionState() -eq 1) {
            if ([Amaterasu.ChildDesktop]::ChildId() -ne $seat) { throw 'Child session changed.' }
            if ($guard -and $signedIn.Elapsed.TotalSeconds -ge 60) {
                Stop-SteamGuard $guard
                $guard = $null
            }
            $running.Refresh()
            if ($running.State -notin 2,4) { throw 'The child host stopped. Check the child desktop and driver status.' }
            if (-not $started) {
                if ($ready.WaitOne(0)) {
                    $started = $true
                    $form.Text = "Amaterasu child $seat on port $Port - keep open between streams"
                    Write-Host "Child session $seat is serving Moonlight on HTTP port $Port."
                } elseif ($timer.Elapsed.TotalSeconds -gt 60) { throw 'The child host did not confirm its listeners.' }
            }
            Wait-SeatTick
        }
    } finally {
        [void]$stop.Set()
        if ($running) {
            for ($i=0; $i -lt 80; $i++) {
                try { $running.Refresh() } catch { break }
                if ($running.State -notin 2,4) { break }
                Start-Sleep -Milliseconds 100
            }
        }
        if ($registered) {
            try { $folder.DeleteTask($name, 0) } catch { Write-Warning "Could not retire $name" }
        }
        if (-not $client.IsDisposed) {
            try { $client.CloseDesktop() } catch { Write-Warning 'Windows did not confirm child disconnect.' }
        }
        Stop-SteamGuard $guard
        $form.Dispose()
        $stop.Dispose()
        $ready.Dispose()
    }
}
if ($Child) { Start-ChildDesktop; return }

if ($ExpectedSession) {
    if ($self.SessionId -ne $ExpectedSession -or $ExpectedSession -eq $console) { throw 'Wrong Windows desktop.' }
    $owner = [Diagnostics.Process]::GetProcessById($OwnerPid)
    if ($owner.StartTime.ToFileTimeUtc() -ne $OwnerStart -or $owner.SessionId -ne $console) { throw 'Launcher identity changed.' }
    $ready = [Threading.EventWaitHandle]::OpenExisting("Global\Amaterasu-Child-$Instance-ready")
    $stop = [Threading.EventWaitHandle]::OpenExisting("Global\Amaterasu-Child-$Instance-stop")
}
$timer = [Diagnostics.Stopwatch]::StartNew()
do {
    $shell = Get-Process explorer -ErrorAction SilentlyContinue | Where-Object SessionId -eq $self.SessionId
    if ($shell) { break }
    if ($timer.Elapsed.TotalSeconds -gt 20) { throw 'The local Windows shell is unavailable.' }
    Start-Sleep -Milliseconds 300
} while ($true)

$checkArgs = @('multiuser-check')
if ($ManagedVhf) { $checkArgs += 'managed-vhf' }
elseif ($Mode -in 'vhf','xinput') { $checkArgs += $Mode }
$report = & $exe @checkArgs | ConvertFrom-Json
if ($LASTEXITCODE -ne 0) { throw 'The multiuser plugin check failed. Use a Windows build with multiuser enabled.' }
if ($ManagedVhf) {
    if ($report.controller -like '*unavailable*' -or $report.controller -like '*timed out*') { Write-Warning $report.controller }
    else { Write-Host $report.controller }
} elseif ($ManagedRdp) {
    Write-Host 'Each desktop has its own controller for games packaged with SessionXInput.'
} else { Write-Host $report.controller }
Write-Host $report.audio
Write-Host $report.pacing
if ($Mode -eq 'xinput' -and !$PlayerName) {
    if ($ManagedRdp) { Write-Host 'Console launches open as the signed-in Windows user.' }
    else { Write-Host 'Non-isolated application launches use a managed local profile for each paired client.' }
}
$display = $report.drivers | Where-Object id -eq 'windows.sunshine-virtual-display'
if (-not $display) { throw 'Driver inventory unavailable.' }
Write-Host $display.detail
if ($RequireRemoteDisplay -and ($self.SessionId -eq $console -or $display.state -ne 'ready')) {
    throw 'This seat requires a verified Sunshine Remote Display Driver and matching display service.'
}
if ($Check) { return }
$state = Join-Path $env:LOCALAPPDATA "Amaterasu\multiuser-$Port"
New-Item -ItemType Directory -Force -Path $state | Out-Null
$lock = [IO.File]::Open((Join-Path $state 'seat.lock'), 'OpenOrCreate', 'ReadWrite', 'None')
$worker = [Diagnostics.Process]::new()
$spawned = $false
try {
    $worker.StartInfo.FileName = $exe
    $worker.StartInfo.WorkingDirectory = $PSScriptRoot
    $worker.StartInfo.UseShellExecute = $false
    $worker.StartInfo.RedirectStandardInput = $true
    $worker.StartInfo.EnvironmentVariables['VIBESHINE_MULTIUSER'] = $Mode
    $worker.StartInfo.EnvironmentVariables.Remove('VIBESHINE_MULTIUSER_RDP')
    $worker.StartInfo.EnvironmentVariables.Remove('VIBESHINE_MULTIUSER_REMOTE_IDD')
    $worker.StartInfo.EnvironmentVariables.Remove('VIBESHINE_MANAGED_VHF')
    $worker.StartInfo.EnvironmentVariables.Remove('VIBESHINE_CONSOLE_GAMEPAD')
    if ($ManagedVhf) { $worker.StartInfo.EnvironmentVariables['VIBESHINE_MANAGED_VHF'] = '1' }
    if ($ConsoleGamepad) { $worker.StartInfo.EnvironmentVariables['VIBESHINE_CONSOLE_GAMEPAD'] = $ConsoleGamepad }
    if ($ManagedRemoteDisplay) { $worker.StartInfo.EnvironmentVariables['VIBESHINE_MULTIUSER_REMOTE_IDD'] = '1' }
    if ($ManagedRdp) { $worker.StartInfo.EnvironmentVariables['VIBESHINE_MULTIUSER_RDP'] = '1' }
    if ($Mode -eq 'xinput') {
        $worker.StartInfo.EnvironmentVariables.Remove('VIBESHINE_MULTIUSER_PLAYER')
        if ($PlayerName) { $worker.StartInfo.EnvironmentVariables['VIBESHINE_MULTIUSER_PLAYER'] = $account.Name }
        $worker.StartInfo.EnvironmentVariables.Remove('VIBESHINE_MULTIUSER_PROFILE')
        if ($secondary) { $worker.StartInfo.EnvironmentVariables['VIBESHINE_MULTIUSER_PROFILE'] = '1' }
    }
    $worker.StartInfo.EnvironmentVariables['STREAMING_WEB_DIR'] = Join-Path $PSScriptRoot 'web'
    $worker.StartInfo.EnvironmentVariables['VIBESHINE_DESKTOP_TEXT_GRANTS'] = '[]'
    $worker.StartInfo.EnvironmentVariables['VIBESHINE_MULTIUSER_SUPERVISED'] = '1'
    $worker.StartInfo.Arguments = "serve ""$(Join-Path $state 'state.sqlite')"" --init-port $Port $Peer"
    $spawned = $worker.Start()
    if (-not $spawned) { throw 'Host process did not start.' }
    if ($Background) { $worker.PriorityClass = 'BelowNormal' }
    $timer.Restart()
    $started = $false
    while (-not $worker.WaitForExit(300)) {
        if ($ExpectedSession -and ($owner.HasExited -or $stop.WaitOne(0))) { return }
        if (-not $started) {
            $listening = @(Get-NetTCPConnection -State Listen -OwningProcess $worker.Id -ErrorAction SilentlyContinue |
                Select-Object -ExpandProperty LocalPort)
            if ($Port -in $listening -and ($Port-5) -in $listening -and ($Port+1) -in $listening -and ($Port+21) -in $listening) {
                if ($ExpectedSession) { [void]$ready.Set() }
                $started = $true
            } elseif ($timer.Elapsed.TotalSeconds -gt 20) { throw 'The selected base port, HTTPS, web or RTSP listener is unavailable. Check the configured ports.' }
        }
    }
    if ($worker.ExitCode -ne 0) { throw "Host exited with code $($worker.ExitCode)." }
} finally {
    try {
        if ($spawned -and -not $worker.HasExited) {
            $worker.StandardInput.Close()
            if (-not $worker.WaitForExit(6000)) { Write-Warning 'Host cleanup is still pending.' }
        }
    } finally {
        $worker.Dispose()
        $lock.Dispose()
    }
}
