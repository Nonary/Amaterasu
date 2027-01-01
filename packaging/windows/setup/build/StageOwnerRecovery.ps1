#Requires -Version 5.1
# Package only the reviewed helper. Never execute a script from the input archive.
param([Parameter(Mandatory)][string]$Payload)
$ErrorActionPreference = 'Stop'
$source = Get-Item -LiteralPath "$PSScriptRoot\..\..\OwnerRecovery.ps1" -Force
if (!$source.Length -or ($source.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
    throw 'Invalid owner recovery source.'
}
$target = Join-Path $Payload 'OwnerRecovery.ps1'
if (!(Test-Path -LiteralPath $target)) {
    # Older portable stages predate the helper. Only change the setup copy.
    [IO.File]::Copy($source.FullName,$target,$false)
}
$item = Get-Item -LiteralPath $target -Force
if ($item.PSIsContainer -or ($item.Attributes -band [IO.FileAttributes]::ReparsePoint) -or
    $item.Length -ne $source.Length -or
    (Get-FileHash -LiteralPath $item.FullName -Algorithm SHA256).Hash -ne
    (Get-FileHash -LiteralPath $source.FullName -Algorithm SHA256).Hash) {
    throw 'Unexpected owner recovery helper in the host stage.'
}
