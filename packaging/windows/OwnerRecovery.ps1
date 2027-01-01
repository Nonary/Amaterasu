#Requires -RunAsAdministrator
# Local Windows operator only. There is no host IPC listener or executable argument.
[CmdletBinding()]
param([switch]$Withdraw)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
if (-not [Environment]::Is64BitProcess -or -not [Environment]::UserInteractive -or
    [Console]::IsInputRedirected -or [Console]::IsOutputRedirected -or
    $null -ne (Get-Variable PSSenderInfo -ErrorAction SilentlyContinue)) {
    throw 'Use a private elevated 64-bit Windows console on this PC.'
}
$path = 'SOFTWARE\StreamingHostOwnerRecoveryV1'
$policy = 'O:BAD:P(A;;KA;;;BA)(A;;KA;;;SY)(A;;KR;;;BU)'
$sections = [Security.AccessControl.AccessControlSections]'Owner,Access'
$security = [Security.AccessControl.RegistrySecurity]::new()
$security.SetSecurityDescriptorSddlForm($policy, $sections)
$machine = [Microsoft.Win32.RegistryKey]::OpenBaseKey('LocalMachine','Registry64')
$key = $null
try {
    if (-not $Withdraw) {
        $request = Read-Host 'Recovery request ID on this PC'
        $account = Read-Host 'Exact new Amaterasu account name'
        if ($request -cnotmatch '\A[0-9a-f]{64}\z' -or [string]::IsNullOrWhiteSpace($account) -or $account -match '[\p{Cc}]') {
            throw 'Invalid request or account.'
        }
        if ((Read-Host "Type RECOVER to replace this host's owner with $account and revoke all sessions, tokens and passkeys") -cne 'RECOVER') { throw 'Cancelled.' }
    }
    $key = $machine.OpenSubKey($path, $true)
    if ($null -eq $key) {
        if ($Withdraw) { return }
        $key = $machine.CreateSubKey($path, [Microsoft.Win32.RegistryKeyPermissionCheck]::ReadWriteSubTree, $security)
    }
    if ($key.GetAccessControl($sections).GetSecurityDescriptorSddlForm($sections) -cne $security.GetSecurityDescriptorSddlForm($sections)) {
        throw 'Recovery store permissions are invalid. No grant changed.'
    }
    if ($Withdraw) {
        $key.DeleteValue('Approval', $false)
        $key.Flush()
        Write-Host 'Pending machine approval withdrawn.'
        return
    }
    $sha = [Security.Cryptography.SHA256]::Create()
    $rng = [Security.Cryptography.RandomNumberGenerator]::Create()
    try {
        $bytes = [byte[]]::new(16)
        $rng.GetBytes($bytes)
        function Format-RecoveryHex([byte[]] $Data) { [BitConverter]::ToString($Data).Replace('-', '').ToLowerInvariant() }
        $code = Format-RecoveryHex $bytes
        $verifier = Format-RecoveryHex ($sha.ComputeHash([Text.Encoding]::ASCII.GetBytes($code)))
        $owner = Format-RecoveryHex ($sha.ComputeHash([Text.Encoding]::UTF8.GetBytes($account)))
        $record = [Text.Encoding]::ASCII.GetBytes("recover-owner-v1`n$request`n$owner`n$verifier`n")
        if ($record.Length -ne 212) { throw 'Invalid recovery record.' }
        $key.SetValue('Approval', $record, [Microsoft.Win32.RegistryValueKind]::Binary)
        $key.Flush()
        [Console]::WriteLine("Private one-time recovery code for this request only")
        [Console]::WriteLine($code)
    } finally { $sha.Dispose(); $rng.Dispose() }
} finally {
    if ($null -ne $key) { $key.Dispose() }
    $machine.Dispose()
}
