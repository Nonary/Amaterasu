#Requires -RunAsAdministrator
[CmdletBinding()]
param([switch]$Remove)

$ErrorActionPreference = 'Stop'
$name = 'AmaterasuDisplay'
$root = Join-Path ([Environment]::GetFolderPath('ProgramFiles')) $name
$exe = Join-Path $root 'amaterasu-display.exe'
$source = Join-Path $PSScriptRoot 'streaming-host-display.exe'
$service = Get-CimInstance Win32_Service -Filter "Name='$name'"
if ($service -and $service.PathName -ne ('"' + $exe + '"')) {
    throw "A different service already uses the name $name."
}
if ($Remove) {
    if ($service) {
        Stop-Service -Name $name
        sc.exe delete $name
        if ($LASTEXITCODE) { throw 'Could not unregister the display service.' }
    }
    if (Test-Path -LiteralPath $root) {
        if ((Get-Item -LiteralPath $root).Attributes -band [IO.FileAttributes]::ReparsePoint) {
            throw 'Unexpected display service directory.'
        }
        if (Test-Path -LiteralPath $exe) { Remove-Item -LiteralPath $exe }
        [IO.Directory]::Delete($root)
    }
    return
}
$digest = (Get-FileHash -LiteralPath $source -Algorithm SHA256).Hash
if ($service) {
    if ((Get-FileHash -LiteralPath $exe -Algorithm SHA256).Hash -ne $digest) {
        throw 'Stop streaming, remove the previous display service with -Remove, then install this version.'
    }
    Start-Service $name
    return
}
# The service never loads code from the unpacked user directory.
$folder = New-Item -Path $root -ItemType Directory
try {
    [IO.File]::Copy($source, $exe, $false)
    if ((Get-FileHash -LiteralPath $exe -Algorithm SHA256).Hash -ne $digest) {
        throw 'Display service copy failed verification.'
    }
    New-Service -Name $name -DisplayName 'Amaterasu Virtual Display' -StartupType Automatic -BinaryPathName ('"' + $exe + '"') | Out-Null
    try {
        sc.exe privs $name SeChangeNotifyPrivilege
        if ($LASTEXITCODE) { throw 'Could not restrict service privileges.' }
        Start-Service $name
    } catch {
        sc.exe delete $name
        throw
    }
} catch {
    if (Test-Path -LiteralPath $exe) { Remove-Item -LiteralPath $exe }
    [IO.Directory]::Delete($folder.FullName)
    throw
}
Get-Service $name
