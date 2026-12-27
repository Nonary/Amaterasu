$ErrorActionPreference = 'Stop'
if ($PSEdition -ne 'Desktop' -or [Threading.Thread]::CurrentThread.ApartmentState -ne 'STA') {
    throw 'The managed seat controller requires Windows PowerShell 5.1 -STA.'
}
$service = Get-CimInstance Win32_Service -Filter "Name='TermService'"
$port = if ($env:VIBESHINE_MULTIUSER_REMOTE_IDD -eq '1') { 3397 } else { 3389 }
if ($service.State -ne 'Running' -or
    !(Get-NetTCPConnection -LocalPort $port -State Listen -OwningProcess $service.ProcessId -ErrorAction SilentlyContinue)) {
    throw 'No local Remote Desktop Services listener is available for the selected account. Sign-in was skipped.'
}
$sources = @((Join-Path $PSScriptRoot 'ChildDesktop.cs'), (Join-Path $PSScriptRoot 'ManagedSeatController.cs'))
foreach ($path in $sources) {
    if (!(Test-Path -LiteralPath $path -PathType Leaf)) { throw 'The managed seat controller package is incomplete.' }
}
Add-Type -Path $sources -ReferencedAssemblies System.Windows.Forms,System.Drawing,Microsoft.CSharp,System.Core,System.Security
# A signed seat release keeps the verified core in the installation directory.
$hostRoot = $PSScriptRoot
if ((Split-Path -Leaf $PSScriptRoot) -cmatch '^AmaterasuSeat-[0-9a-f]{64}$') {
    $hostRoot = Split-Path -Parent $PSScriptRoot
}
exit [Amaterasu.ManagedSeatController]::Run((Join-Path $hostRoot 'vibeshine-core.exe'), (Join-Path $PSScriptRoot 'amaterasu-seat.exe'))
