#Requires -Version 5.1
#Requires -RunAsAdministrator
# Run on the console in Windows PowerShell. No real user, password or logon.
param([string]$Package = (Split-Path $PSScriptRoot))
$ErrorActionPreference = 'Stop'
$script = Join-Path $Package 'Set-MultiseatAccount.ps1'
$previous = $env:LOCALAPPDATA
$folder = New-Item -Type Directory -Path (Join-Path $env:TEMP ([guid]::NewGuid().ToString()))
function Get-LocalUser($Name) {
    [pscustomobject]@{
        Name = 'Test User'
        Enabled = $true
        SID = [Security.Principal.SecurityIdentifier]::new('S-1-5-21-123-456-789-1515')
    }
}
function Read-Host($Prompt, [switch]$AsSecureString) {
    if (!$AsSecureString) { throw 'The enrollment prompt must hide input.' }
    ConvertTo-SecureString $sample -AsPlainText -Force
}
try {
    $env:LOCALAPPDATA = $folder.FullName
    $sid = (Get-LocalUser).SID.Value
    $file = Join-Path $folder.FullName "Amaterasu\Multiseat\$sid.bin"
    foreach ($sample in 'Synthetic test only!', 'Replacement test only!') {
        & $script -UserName 'Test User'
        $bytes = [Security.Cryptography.ProtectedData]::Unprotect(
            [IO.File]::ReadAllBytes($file), [Text.Encoding]::UTF8.GetBytes("Amaterasu.Multiseat.$sid"), 'CurrentUser')
        if ([Text.Encoding]::Unicode.GetString($bytes) -cne $sample -or !(Get-Acl $file).AreAccessRulesProtected) {
            throw 'The protected account record failed verification.'
        }
    }
    & $script -UserName 'Test User' -Remove
    if (Test-Path -LiteralPath $file) { throw 'The record was not removed.' }
} finally {
    $env:LOCALAPPDATA = $previous
    Remove-Item -LiteralPath $folder.FullName -Recurse -Force
}
