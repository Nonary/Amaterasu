#Requires -Version 5.1
# Safe staging checks. Never load the recovery helper or touch the registry.
param([Parameter(Mandatory)][string]$Work)
$ErrorActionPreference = 'Stop'
$stage = "$PSScriptRoot\..\build\StageOwnerRecovery.ps1"
$payload = (New-Item -ItemType Directory -Path (Join-Path $Work ([Guid]::NewGuid().ToString('N')))).FullName
$file = Join-Path $payload 'OwnerRecovery.ps1'
try {
    & $stage -Payload $payload
    & $stage -Payload $payload
    $bytes = [IO.File]::ReadAllBytes($file)
    $bytes[0] = $bytes[0] -bxor 1
    [IO.File]::WriteAllBytes($file,$bytes)
    try {
        & $stage -Payload $payload
        throw 'Accepted changed helper.'
    } catch {
        if ($_.Exception.Message -ne 'Unexpected owner recovery helper in the host stage.') { throw }
    }
    'Legacy stage, matching helper and same-size mismatch passed.'
} finally {
    [IO.File]::Delete($file)
    [IO.Directory]::Delete($payload)
}
