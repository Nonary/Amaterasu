#Requires -RunAsAdministrator
#Requires -Version 5.1
[CmdletBinding(DefaultParameterSetName='Install')]
param(
    [Parameter(ParameterSetName='Install')][switch]$BootListener,
    [Parameter(ParameterSetName='Remove',Mandatory)][switch]$Remove
)
$ErrorActionPreference = 'Stop'
$name = 'AmaterasuHost'
$task = 'Amaterasu Desktop'
$root = Join-Path ([Environment]::GetFolderPath('ProgramFiles')) Amaterasu
$exe = Join-Path $root 'AmaterasuHost.exe'
$key = 'HKLM:\SOFTWARE\Amaterasu\Setup'
$state = Join-Path ([Environment]::GetFolderPath('CommonApplicationData')) $name
if ($PSScriptRoot -ne $root -or !(Test-Path -LiteralPath $exe -PathType Leaf) -or
    !(Test-Path -LiteralPath $key) -or ((Get-Item -LiteralPath $root).Attributes -band [IO.FileAttributes]::ReparsePoint)) {
    throw 'Run this command from the installed Amaterasu directory.'
}
$service = Get-CimInstance Win32_Service -Filter "Name='$name'"
$existing = Get-ScheduledTask -TaskPath '\' -TaskName $task -ErrorAction SilentlyContinue
if ($service -and $service.PathName -ne ('"' + $exe + '"')) { throw 'Another service owns that name.' }
if ($existing -and (@($existing.Actions).Count -ne 1 -or $existing.Actions[0].Execute -ne $exe -or
    $existing.Actions[0].Arguments -ne '--desktop')) { throw 'Another task owns that name.' }
if ($Remove) {
    if ($service) { Stop-Service -Name $name }
    if ($existing) { Unregister-ScheduledTask -TaskName $task -TaskPath '\' -Confirm:$false }
    if ($service) {
        & "$env:SystemRoot\System32\sc.exe" delete $name
        if ($LASTEXITCODE) { throw 'Service removal failed.' }
    }
    Remove-ItemProperty -LiteralPath $key -Name BootListener -ErrorAction SilentlyContinue
    return
}
if ($existing -or $service) { throw 'Remove the existing host service before changing modes.' }
if (Get-Process -Name vibeshine-core -ErrorAction SilentlyContinue) { throw 'Close the running host before enrolling.' }
$acl = [Security.AccessControl.DirectorySecurity]::new()
$acl.SetSecurityDescriptorSddlForm('O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)')
$folder = [IO.DirectoryInfo]::new($state)
if (!$folder.Exists) { $folder.Create($acl) }
$folder.Refresh()
$actual = $folder.GetAccessControl()
$sid = [Security.Principal.SecurityIdentifier]
if (($folder.Attributes -band [IO.FileAttributes]::ReparsePoint) -or !$actual.AreAccessRulesProtected -or
    $actual.GetOwner($sid).Value -notin @('S-1-5-18','S-1-5-32-544') -or
    $actual.GetSecurityDescriptorSddlForm('Access') -ne $acl.GetSecurityDescriptorSddlForm('Access')) {
    throw 'Refusing a service profile with unexpected ownership or permissions.'
}
$owner = [Security.Principal.WindowsIdentity]::GetCurrent().Name
$action = New-ScheduledTaskAction -Execute $exe -Argument '--desktop' -WorkingDirectory $root
$principal = New-ScheduledTaskPrincipal -UserId $owner -LogonType Interactive -RunLevel Highest
$trigger = New-ScheduledTaskTrigger -AtLogOn -User $owner
$settings = New-ScheduledTaskSettingsSet -ExecutionTimeLimit ([TimeSpan]::Zero) -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -RestartCount 3 -RestartInterval (New-TimeSpan -Minutes 1)
$created = $false
$registered = $false
try {
    New-ItemProperty -LiteralPath $key -Name BootListener -Value ([int]$BootListener.IsPresent) -PropertyType DWord -Force | Out-Null
    New-Service -Name $name -DisplayName 'Amaterasu Host' -BinaryPathName ('"' + $exe + '"') -StartupType Automatic -DependsOn 'NlaSvc' | Out-Null
    $created = $true
    Register-ScheduledTask -TaskName $task -TaskPath '\' -Action $action -Principal $principal -Trigger $trigger -Settings $settings | Out-Null
    $registered = $true
    Start-Service $name
    Start-ScheduledTask -TaskName $task -TaskPath '\'
} catch {
    if ($registered) { Unregister-ScheduledTask -TaskName $task -TaskPath '\' -Confirm:$false }
    if ($created) {
        Stop-Service $name -ErrorAction SilentlyContinue
        & "$env:SystemRoot\System32\sc.exe" delete $name
    }
    Remove-ItemProperty -LiteralPath $key -Name BootListener -ErrorAction SilentlyContinue
    throw
}
