#Requires -Version 5.1
# Render WPF and exercise the actual window up to Cancel. This command never
# accepts Install, launches a payload, or injects state into the shipping exe.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Output,
    [Parameter(Mandatory)][string]$Compiler,
    [string]$PreviousSeed,
    [string]$CurrentSeed,
    [switch]$Upgrade,
    [switch]$ScenariosOnly
)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$compilerPath = (Resolve-Path -LiteralPath $Compiler).ProviderPath
$out = (Resolve-Path -LiteralPath $Output).ProviderPath
$framework = "$env:windir\Microsoft.NET\Framework64\v4.0.30319"
$refs = @('System','System.Core','System.Xml','System.Xaml') | ForEach-Object { "/r:$framework\$_.dll" }
$refs += @('PresentationCore','WindowsBase','PresentationFramework') | ForEach-Object { "/r:$framework\WPF\$_.dll" }
$options = @('/nologo','/deterministic+','/debug-','/optimize+','/platform:x64','/utf8output','/codepage:65001','/langversion:7.3')
function Compile([string[]]$Arguments) {
    & $compilerPath @options @refs @Arguments
    if ($LASTEXITCODE) { throw "C# compiler failed with $LASTEXITCODE" }
}


$spec = Get-Content -Raw -LiteralPath "$out\Product.json" | ConvertFrom-Json
$setup = "$out\$($spec.Name)Setup.exe"
if (!(Test-Path -LiteralPath $setup)) { throw 'Build the full setup first.' }
$work = New-Item -ItemType Directory -Path (Join-Path $out ('test-' + [Guid]::NewGuid().ToString('N')))
Push-Location $work.FullName
try {
    $art = @()
    if ($spec.Name -eq 'Amaterasu') { $art += "/resource:$root\landscape.jpg,Landscape.jpg" }
    $sources = @("$out\Product.g.cs","$root\Program.cs","$root\Evergreen.cs","$root\ReleaseDownload.cs","$root\ReleaseChannel.cs",
        "/r:$framework\System.Windows.Forms.dll","/r:$framework\System.Drawing.dll","/r:$framework\System.Runtime.Serialization.dll",
        "$root\..\..\..\sdk\modules\updates\windows\InstallerUpdates.cs","$root\Engine.cs","$root\InstallFolder.cs","$root\Hosting.cs","$root\Recovery.cs",
        "$root\WindowsInstaller.cs","$root\Window.cs")
    if ($spec.Name -eq 'Amaterasu') {
        Compile ($sources + @('/target:exe','/out:EvergreenTests.exe','/main:StreamSetup.EvergreenTests',
            "$root\FirstStart.cs","$root\tests\EvergreenTests.cs"))
        $inputs = @($setup, "$out\payload\Amaterasu.exe")
        if ($PreviousSeed -or $CurrentSeed) {
            if (!$PreviousSeed -or !$CurrentSeed) { throw 'Supply both extracted signed release paths.' }
            $inputs += @($PreviousSeed, $CurrentSeed)
        }
        & .\EvergreenTests.exe @inputs
        if ($LASTEXITCODE) {throw 'Evergreen tests failed'}
    }
    Compile ($sources + $art + @('/target:exe','/out:Smoke.exe','/main:StreamSetup.Smoke',"/win32manifest:$root\setup.manifest",
        "/resource:$out\files.sha256,files.sha256","/resource:$root\mark.png,Mark.png",
        "/resource:$root\Window.xaml,Window.xaml","$root\tests\Smoke.cs"))
    & .\Smoke.exe
    if ($LASTEXITCODE) {throw 'WPF or regression test failed'}
    if ($ScenariosOnly) {
        "WPF scenario renders in $pwd\renders"
        return
    }
    Compile @('/target:exe','/out:NativeEntry.exe',"/win32manifest:$root\setup.manifest",
        "/r:$framework\WPF\UIAutomationTypes.dll","/r:$framework\WPF\UIAutomationProvider.dll","$root\tests\NativeEntry.cs")
    if ($Upgrade) { & .\NativeEntry.exe $setup --upgrade } else { & .\NativeEntry.exe $setup }
    if ($LASTEXITCODE) { throw 'Native entry test failed' }
    "WPF renders and scenario reports in $pwd\renders"
} finally { Pop-Location }
