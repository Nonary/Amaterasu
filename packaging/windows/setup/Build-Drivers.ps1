#Requires -Version 5.1
# Author a native MSI commit action. No install, trust-store changes or downloads.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Payload,
    [Parameter(Mandatory)][string]$VcVars,
    [switch]$TestOnly
)
Set-StrictMode -Version Latest
$ErrorActionPreference='Stop'
$Payload=(Resolve-Path $Payload).ProviderPath
$VcVars=(Resolve-Path $VcVars).ProviderPath
$tools=Join-Path ([Environment]::GetFolderPath('ProgramFilesX86')) 'Windows Kits\10\bin\10.0.26100.0\x64'
$verify=Join-Path $tools 'signtool.exe'
if (!(Test-Path $verify)) { throw 'Install the Windows 10.0.26100.0 SDK with signing tools to verify the driver catalogs.' }
$driverRoot=Join-Path $Payload 'drivers'
$files=@(Get-Content "$PSScriptRoot\drivers.sha256")
if (@(Get-ChildItem -LiteralPath $driverRoot -File -Force -Recurse).Count -ne $files.Count) { throw 'Unexpected driver package contents.' }
$rows=@()
foreach($file in $files) {
    $relative=$file.Substring(66)
    $hash=$file.Substring(0,64)
    if ($relative -notmatch '^(Display|USBIP)/[a-z0-9._-]+$' -or $hash -notmatch '^[A-F0-9]{64}$') { throw 'Malformed driver lock.' }
    $path=Join-Path $driverRoot $relative
    if ((Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash -ne $hash) {throw "Driver input mismatch: $relative"}
    if ($relative.EndsWith('.cat')) {
        $signature=Get-AuthenticodeSignature -LiteralPath $path
        $publisher=if($relative.StartsWith('Display/')) {'CN=SignPath Foundation,'} else {'CN=Microsoft Windows Hardware Compatibility Publisher,'}
        if($signature.Status -ne 'Valid' -or !$signature.SignerCertificate.Subject.StartsWith($publisher)) {
            throw "Invalid driver catalog signature: $relative"
        }
        "$relative verified publisher $($signature.SignerCertificate.Subject)"
    }
    if ($relative -match '\.(dll|sys|inf)$') {
        $policy=if ($relative.StartsWith('Display/')) {'/pa'} else {'/kp'}
        & $verify verify $policy /c ([IO.Path]::ChangeExtension($path,'cat')) $path
        if ($LASTEXITCODE) {throw "Catalog member verification failed for $relative"}
    }
    $rows += '    { L"drivers\\' + $relative.Replace('/','\\') + '", "' + $hash.ToLowerInvariant() + '" },'
}
$serviceHash=(Get-FileHash "$Payload\streaming-host-display.exe" -Algorithm SHA256).Hash.ToLowerInvariant()
@('static constexpr const char* ServiceDigest = "'+$serviceHash+'";',
  'static constexpr FileDigest DriverDigests[] = {') | Set-Content -Encoding Ascii DriverFiles.h
$rows + '};' | Add-Content -Encoding Ascii DriverFiles.h
# Use an isolated command environment so vcvars does not pollute later builds.
$flags='/nologo /std:c++17 /MT /EHsc /W4 /WX /guard:cf /utf-8 /O1 /GS /DUNICODE /D_UNICODE /D_WIN32_WINNT=0x0A00 /I.'
$source=if ($TestOnly) {"$PSScriptRoot\tests\DriverPolicyTests.cpp"} else {"$PSScriptRoot\DriverActions.cpp"}
$target=if ($TestOnly) {'/Fe:DriverPolicyTests.exe'} else {'/LD /Fe:DriverActions.dll'}
$line='call "'+$VcVars+'" -vcvars_ver=14.44 10.0.26100.0 >nul && cl '+$flags+' '+$target+' "'+$source+'" /link /Brepro /INCREMENTAL:NO /DYNAMICBASE /NXCOMPAT /guard:cf /OPT:REF /OPT:ICF msi.lib advapi32.lib cfgmgr32.lib newdev.lib setupapi.lib shell32.lib ole32.lib uuid.lib bcrypt.lib'
& "$env:SystemRoot\System32\cmd.exe" /d /s /c $line
if ($LASTEXITCODE) { throw 'Driver action compilation failed.' }
if ($TestOnly) {
    & .\DriverPolicyTests.exe "$Payload"
    if ($LASTEXITCODE) {throw 'Driver policy fixture failed.'}
}
