#Requires -Version 5.1
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Stage,
    [Parameter(Mandatory)][string]$Output,
    [Parameter(Mandatory)][string]$Tools,
    [Parameter(Mandatory)][string]$Compiler,
    [string]$Crt,
    [string]$Drivers,
    [string]$VcVars,
    [string]$PackageVersion,
    [switch]$MsiOnly
)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$stagePath = (Resolve-Path -LiteralPath $Stage).ProviderPath
$toolsPath = (Resolve-Path -LiteralPath $Tools).ProviderPath
$compilerPath = (Resolve-Path -LiteralPath $Compiler).ProviderPath
$root = $PSScriptRoot
$spec = Get-Content -Raw -LiteralPath "$root\Product.json" | ConvertFrom-Json
if ($PackageVersion) { $spec.PackageVersion = $PackageVersion }
if ($spec.PackageVersion -notmatch '^(0|[1-9][0-9]{0,2})\.(0|[1-9][0-9]{0,2})\.(0|[1-9][0-9]{0,4})$') {
    throw 'Use an MSI version of major.minor.build.'
}
$triplet = [Version]$spec.PackageVersion
if ($triplet.Major -gt 255 -or $triplet.Minor -gt 255 -or $triplet.Build -gt 65535) { throw 'Version exceeds MSI limits.' }
$framework = "$env:windir\Microsoft.NET\Framework64\v4.0.30319"
$refs = @('System','System.Core','System.Xml','System.Xaml') | ForEach-Object { "/r:$framework\$_.dll" }
$refs += @('PresentationCore','WindowsBase','PresentationFramework') | ForEach-Object { "/r:$framework\WPF\$_.dll" }
$options = @('/nologo','/deterministic+','/debug-','/optimize+','/platform:x64','/utf8output','/codepage:65001','/langversion:7.3')
function Compile([string[]]$Arguments) {
    & $compilerPath @options @refs @Arguments
    if ($LASTEXITCODE) { throw "C# compiler failed with $LASTEXITCODE" }
}
function Expand-Tool([string]$Name,[string]$Digest,[string]$Folder) {
    $package = Join-Path $toolsPath "$Name.5.0.2.nupkg"
    if ((Get-FileHash -LiteralPath $package -Algorithm SHA256).Hash -ne $Digest) {
        throw "Unexpected hash for $package"
    }
    [IO.Compression.ZipFile]::ExtractToDirectory($package,(Join-Path $out $Folder))
}
function Copy-Stage([string]$Source,[string]$Dest) {
    $item = Get-Item -LiteralPath $Source -Force
    if ($item.Attributes -band [IO.FileAttributes]::ReparsePoint) { throw "Link in stage: $Source" }
    if ($item.PSIsContainer) {
        [void][IO.Directory]::CreateDirectory($Dest)
        foreach ($entry in $item.GetFileSystemInfos()) {
            Copy-Stage $entry.FullName (Join-Path $Dest $entry.Name)
        }
    } else {
        [IO.File]::Copy($Source,$Dest,$false)
    }
}
if (!$Crt -and $spec.Name -eq 'Tsuki') { throw 'Specify -Crt with the x64 VC143 app-local CRT directory.' }
if ($spec.Name -eq 'Amaterasu') {
    if (!$Drivers) {throw 'Specify -Drivers with the signed, pinned x64 driver package.'}
    $Drivers = (Resolve-Path -LiteralPath $Drivers).ProviderPath
    if (!$VcVars) {
        $VcVars = Join-Path (Get-Item $compilerPath).Directory.Parent.Parent.Parent.Parent.FullName 'VC\Auxiliary\Build\vcvars64.bat'
    }
    $VcVars = (Resolve-Path -LiteralPath $VcVars).ProviderPath
}
if ($Crt) { $Crt = (Resolve-Path -LiteralPath $Crt).ProviderPath }
if (Test-Path -LiteralPath $Output) { throw "Use a new output directory: $Output" }
$out = [IO.Path]::GetFullPath($ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Output))
if ($out.StartsWith($stagePath.TrimEnd('\') + '\',[StringComparison]::OrdinalIgnoreCase)) { throw 'Keep output outside the stage.' }
[void](New-Item -ItemType Directory -Path $out)
$oldRollForward = $env:DOTNET_ROLL_FORWARD
Push-Location $out
try {
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    Expand-Tool wixtoolset.sdk e0f1f6003babb38772e5791b0f41705dd324c74dced9da5f6e67d20a411867d8 wix
    Expand-Tool wixtoolset.firewall.wixext c9a1c99afab82225127b34036b719dea6c98c451e21b341ae1c62a674d0ba5ef firewall
    $env:DOTNET_ROLL_FORWARD = 'Major'
    Copy-Item -LiteralPath "$root\brand.ico" -Destination .
    $spec | ConvertTo-Json | Set-Content -Encoding UTF8 Product.json
    Copy-Stage $stagePath "$out\payload"
    & "$root\..\..\..\sdk\modules\updates\windows\build.ps1" -Product $spec.Name -Version $spec.PackageVersion `
        -Compiler $compilerPath -Destination "$out\payload\InstallerUpdates.exe"
    if ($spec.Name -eq 'Amaterasu') {
        & python -I -B "$root\..\..\frozen.py" windows "$out\payload" verify
        if ($LASTEXITCODE) { throw 'Signed Amaterasu host verification failed' }
        # Run the verified entry in a disposable copy. The frozen launcher
        # materializes generations beside itself even for --version.
        $probe = "$out\version-probe"
        try {
            Copy-Stage "$out\payload\signed" "$probe\signed"
            Copy-Item -LiteralPath "$out\payload\vibeshine-core.exe" -Destination $probe
            $actual = & "$probe\vibeshine-core.exe" --version
            if ($LASTEXITCODE -or "$actual" -cne "Amaterasu $($spec.Version)") {
                throw "Expected Amaterasu $($spec.Version) from the signed host, got '$actual'."
            }
        } finally {
            if (Test-Path -LiteralPath $probe) { Remove-Item -LiteralPath $probe -Recurse -Force }
        }
        "[assembly:System.Reflection.AssemblyVersion(""$($spec.PackageVersion).0"")]" | Set-Content -Encoding ASCII Version.cs
        [IO.File]::Copy("$root\GettingStarted.txt","$out\payload\Getting started.txt",$false)
        Copy-Stage $Drivers "$out\payload\drivers"
        & "$root\Build-Drivers.ps1" -VcVars $VcVars -Payload "$out\payload"
        if (!(Test-Path -LiteralPath 'payload\vibeshine-module-state.exe' -PathType Leaf)) {throw 'Missing plugin broker'}
        Compile @('/target:winexe', '/out:payload\WorkerLibrary.exe', '/win32icon:brand.ico', 'Version.cs',
            "/r:$framework\System.Windows.Forms.dll", "/r:$framework\System.Drawing.dll", "$root\WorkerLibrary.cs")
        $serviceSource = Join-Path $root '..\..\..\sdk\host-runtime\service\windows\HostService.cs'
        $serviceArgs = @('/target:winexe', '/out:payload\AmaterasuHost.exe', 'Version.cs', $serviceSource,
            "$root\Service.cs", "$root\PrivateNetwork.cs", "/r:$framework\System.ServiceProcess.dll",
            "/r:$framework\System.Management.dll")
        # The pinned SDK predates the optional owner SID parameter.
        if (!(Select-String -LiteralPath $serviceSource -Pattern '\bstring\s+enrolledOwner\b' -Quiet)) {
            $serviceArgs += '/define:LEGACY_HOST_SERVICE'
        }
        Compile $serviceArgs
        & "$root\build\StageOwnerRecovery.ps1" -Payload "$out\payload"
        [IO.File]::Copy("$root\HostService.ps1","$out\payload\HostService.ps1",$false)
        Compile @('/target:exe', '/out:payload\Amaterasu.exe', '/win32icon:brand.ico',
            "/win32manifest:$root\launcher.manifest", 'Version.cs', "$root\HostLauncher.cs",
            "$root\FirstStart.cs","$root\ReleaseChannel.cs","$root\ReleaseDownload.cs","/r:$framework\System.Runtime.Serialization.dll",
            "/r:$framework\System.Management.dll","$root\PrivateNetwork.cs")
    } else {
        $app=[Diagnostics.FileVersionInfo]::GetVersionInfo("$out\payload\UI\Tsuki.exe")
        if ($app.ProductName -ne 'Tsuki' -or $app.ProductVersion -ne ($spec.Version.Split('-')[0]+'.0')) {
            throw 'Build the Tsuki launcher with the matching Cargo version and qmake VERSION before packaging.'
        }
        "Tsuki Windows launcher resource $($app.ProductVersion)"
        # Use Microsoft's redistributable app-local runtime. No secondary
        # installer, network access, global runtime update or reboot required.
        if (Test-Path -LiteralPath 'payload\UI\vc_redist.x64.exe') {
            [IO.File]::Delete("$out\payload\UI\vc_redist.x64.exe")
        }
        foreach ($dll in 'msvcp140','msvcp140_1','msvcp140_2','vcruntime140','vcruntime140_1','concrt140','msvcp140_atomic_wait','msvcp140_codecvt_ids') {
            foreach ($dir in 'payload','payload\UI') {
                [IO.File]::Copy("$Crt\$dll.dll","$out\$dir\$dll.dll",$true)
            }
        }
    }
    Get-ChildItem payload -File -Recurse | ForEach-Object { $_.LastWriteTime = [datetime]'2020-01-01T00:00:00' }
    Compile @('/target:exe','/out:Package.exe',"/r:$framework\System.Xml.Linq.dll","/r:$framework\System.Web.Extensions.dll",
        '/nowarn:0649',"$root\build\Package.cs")
    & .\Package.exe author
    if ($LASTEXITCODE) { throw 'Package authoring failed' }
    & dotnet .\wix\tools\net6.0\wix.dll build Product.wxs -arch x64 -ct 1 -pdbtype none -ext .\firewall\wixext5\WixToolset.Firewall.wixext.dll -out Payload.msi
    if ($LASTEXITCODE) { throw 'WiX build failed' }
    & .\Package.exe seal
    if ($LASTEXITCODE) { throw 'Package sealing failed' }
    if (!$MsiOnly) {
        $name = "$($spec.Name)Setup.exe"
        . "$root\build\wrapper.ps1"
        Get-FileHash $name
    }
    Get-FileHash Payload.msi
} finally {
    $env:DOTNET_ROLL_FORWARD = $oldRollForward
    Pop-Location
}
