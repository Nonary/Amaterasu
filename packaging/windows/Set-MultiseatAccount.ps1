#Requires -Version 5.1
#Requires -RunAsAdministrator
# Run interactively as the console host owner. Only the account name goes in device settings.
[CmdletBinding()]
param(
    [Parameter(Mandatory)]
    [ValidateLength(1,20)]
    [ValidatePattern('^[\p{L}\p{N} ._-]+$')]
    [string]$UserName,
    [switch]$Remove
)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Security
if (-not ('Amaterasu.ConsoleSession' -as [type])) {
    Add-Type -Namespace Amaterasu -Name ConsoleSession -MemberDefinition @'
[System.Runtime.InteropServices.DllImport("kernel32.dll")]
public static extern uint WTSGetActiveConsoleSessionId();
'@
}
if ((Get-Process -Id $PID).SessionId -ne [Amaterasu.ConsoleSession]::WTSGetActiveConsoleSessionId()) {
    throw 'Run this on the physical console as the account running the host.'
}
$owner = [Security.Principal.WindowsIdentity]::GetCurrent().User
$account = Get-LocalUser -Name $UserName
if ($account.Name -ne $UserName -or $UserName.Trim() -ne $UserName -or
    $UserName -match '^(svc-ama-|svc-amaterasu-)|\.$' -or $owner.Equals($account.SID)) {
    throw 'Choose another local user. Leave the device field blank for the console account.'
}
$sid = $account.SID.Value
$directory = Join-Path $env:LOCALAPPDATA 'Amaterasu\Multiseat'
$file = Join-Path $directory "$sid.bin"
if ($Remove) {
    Remove-Item -LiteralPath $file
    return
}
if (!$account.Enabled) { throw 'The selected account is disabled.' }
[void][IO.Directory]::CreateDirectory($directory)
$security = [Security.AccessControl.FileSecurity]::new()
$security.SetAccessRuleProtection($true, $false)
foreach ($principal in @($owner, [Security.Principal.SecurityIdentifier]::new('S-1-5-18'))) {
    $security.AddAccessRule([Security.AccessControl.FileSystemAccessRule]::new($principal, 'FullControl', 'Allow'))
}
$password = Read-Host "Windows password for $UserName" -AsSecureString
$ptr = [IntPtr]::Zero
try {
    if ($password.Length -lt 1 -or $password.Length -gt 256) { throw 'Invalid password length.' }
    $bytes = [byte[]]::new(2 * $password.Length)
    $ptr = [Runtime.InteropServices.Marshal]::SecureStringToGlobalAllocUnicode($password)
    [Runtime.InteropServices.Marshal]::Copy($ptr, $bytes, 0, $bytes.Length)
    $encrypted = [Security.Cryptography.ProtectedData]::Protect(
        $bytes, [Text.Encoding]::UTF8.GetBytes("Amaterasu.Multiseat.$sid"), 'CurrentUser')
} finally {
    if ($bytes) { [Array]::Clear($bytes, 0, $bytes.Length) }
    if ($ptr -ne [IntPtr]::Zero) { [Runtime.InteropServices.Marshal]::ZeroFreeGlobalAllocUnicode($ptr) }
    $password.Dispose()
}
$tmp = Join-Path $directory ([IO.Path]::GetRandomFileName())
$stream = [IO.FileStream]::new($tmp, 'CreateNew', [Security.AccessControl.FileSystemRights]::Write,
    'None', 4096, 'None', $security)
try {
    try { $stream.Write($encrypted, 0, $encrypted.Length) } finally { $stream.Dispose() }
    if ([IO.File]::Exists($file)) { [IO.File]::Replace($tmp, $file, [NullString]::Value) }
    else { [IO.File]::Move($tmp, $file) }
} finally {
    if ([IO.File]::Exists($tmp)) { [IO.File]::Delete($tmp) }
}
Write-Output "Saved for this host user. Set the device's isolated Windows account to $UserName."
