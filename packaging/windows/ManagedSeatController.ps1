$ErrorActionPreference = 'Stop'
if ($PSEdition -ne 'Desktop' -or [Threading.Thread]::CurrentThread.ApartmentState -ne 'STA') {
    throw 'The managed seat controller requires Windows PowerShell 5.1 -STA.'
}
$sources = @((Join-Path $PSScriptRoot 'ChildDesktop.cs'), (Join-Path $PSScriptRoot 'ManagedSeatController.cs'))
foreach ($path in $sources) {
    if (!(Test-Path -LiteralPath $path -PathType Leaf)) { throw 'The managed seat controller package is incomplete.' }
}
Add-Type -Path $sources -ReferencedAssemblies System.Windows.Forms,System.Drawing,Microsoft.CSharp,System.Core
exit [Amaterasu.ManagedSeatController]::Run((Join-Path $PSScriptRoot 'vibeshine-core.exe'))
