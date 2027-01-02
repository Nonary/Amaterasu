#Requires -Version 5.1
# Safe staging tests. Never load the installer custom action or start the host.
param([Parameter(Mandatory)][string]$Output,[Parameter(Mandatory)][string]$Compiler,[string]$VcVars)
$ErrorActionPreference='Stop'
$root=Split-Path -Parent $PSScriptRoot
$compilerPath=(Resolve-Path $Compiler).ProviderPath
if (!$VcVars) { $VcVars=Join-Path (Get-Item $compilerPath).Directory.Parent.Parent.Parent.Parent.FullName 'VC\Auxiliary\Build\vcvars64.bat' }
$out=(Resolve-Path $Output).ProviderPath
$work=New-Item -ItemType Directory "$out\components-$([Guid]::NewGuid().ToString('N'))"
Push-Location $work.FullName
try {
    & "$PSScriptRoot\RecoveryStage.ps1" -Work $work.FullName
    & "$PSScriptRoot\ServicePreferences.ps1"
    & "$root\Build-Drivers.ps1" -Payload "$out\payload" -VcVars $VcVars -TestOnly
    $framework="$env:windir\Microsoft.NET\Framework64\v4.0.30319"
    & $compilerPath /nologo /langversion:7.3 /platform:x64 /target:exe /codepage:65001 /main:StreamSetup.NetworkTests /out:NetworkTests.exe "/r:$framework\WPF\PresentationFramework.dll" "/r:$framework\WPF\WindowsBase.dll" "/r:$framework\WPF\PresentationCore.dll" "$root\HostLauncher.cs" "$root\FirstStart.cs" "$root\ReleaseChannel.cs" "$root\ReleaseDownload.cs" "/r:$framework\System.Runtime.Serialization.dll" "/r:$framework\System.Management.dll" "$root\PrivateNetwork.cs" "$PSScriptRoot\NetworkTests.cs"
    if($LASTEXITCODE){throw 'Could not compile local network tests'}
    & .\NetworkTests.exe
    if($LASTEXITCODE){throw 'Local network tests failed'}
} finally {Pop-Location}
