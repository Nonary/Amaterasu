#Requires -Version 5.1
# Invasive: only run after reverting a disposable Windows VM snapshot.
param(
    [Parameter(Mandatory)][string]$StockSetup,
    [Parameter(Mandatory)][string]$CandidateSetup,
    [Parameter(Mandatory)][string]$CandidateSHA256,
    [Parameter(Mandatory)][string]$CandidateVersion,
    [Parameter(Mandatory)][string]$CandidatePackageVersion,
    [Parameter(Mandatory)][string]$EvidenceDirectory,
    [switch]$DisposableVM
)
$ErrorActionPreference = 'Stop'
if (!$DisposableVM) { throw 'Pass -DisposableVM only on a disposable Windows VM.' }
if (-not ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) { throw 'Run elevated.' }
$stockHash = 'F4597918D7BF64A2F3DAA88737D9CB8E94DAF529F58830D8430B8F12648D4C95'
$family = '{B418087A-4533-4B28-9FB5-F03B36A99A54}'
if ($CandidateSHA256 -notmatch '^[a-fA-F0-9]{64}$') { throw 'Supply the independently recorded candidate SHA256.' }
if ($CandidatePackageVersion -notmatch '^\d+\.\d+\.\d+$' -or [version]$CandidatePackageVersion -le [version]'1.0.6') { throw 'Candidate MSI version must be a triplet newer than 1.0.6.' }
foreach ($path in @($StockSetup,$CandidateSetup)) { if (!(Test-Path -LiteralPath $path -PathType Leaf)) { throw "Missing installer: $path" } }
$StockSetup = (Resolve-Path -LiteralPath $StockSetup).ProviderPath
$CandidateSetup = (Resolve-Path -LiteralPath $CandidateSetup).ProviderPath
if ((Get-FileHash -LiteralPath $StockSetup).Hash -ne $stockHash) { throw 'Stock fixture is not the documented 1.0.6 beta.4 release installer.' }
if ((Get-FileHash -LiteralPath $CandidateSetup).Hash -ne $CandidateSHA256) { throw 'Candidate installer digest mismatch.' }
if (Test-Path -LiteralPath $EvidenceDirectory) { throw 'EvidenceDirectory must not already exist.' }
$installer = New-Object -ComObject WindowsInstaller.Installer
function Related { return @($installer.RelatedProducts($family) | ForEach-Object { [string]$_ }) }
function Property($db, [string]$name) {
    $view = $db.OpenView("SELECT ``Value`` FROM ``Property`` WHERE ``Property`` = '$name'")
    $view.Execute(); $record = $view.Fetch()
    if ($null -eq $record) { throw "Missing MSI property $name" }
    $value = $record.StringData(1); $view.Close(); return $value
}
function Invoke-Setup([string]$exe, [string]$args, [string]$label) {
    $report = Join-Path $EvidenceDirectory "$label.json"
    $p = Start-Process -FilePath $exe -ArgumentList "$args /report `"$report`"" -Wait -PassThru
    if (!(Test-Path -LiteralPath $report -PathType Leaf)) { throw "$label did not write a report (exit $($p.ExitCode))." }
    $r = Get-Content -Raw -LiteralPath $report | ConvertFrom-Json
    if ($p.ExitCode -ne 0 -or $r.ExitCode -ne 0 -or $r.State -ne 'Success') { throw "$label failed: exit $($p.ExitCode); see $report" }
    return $r
}
$root = Join-Path $env:ProgramFiles 'Amaterasu'
$profile = Join-Path $env:LOCALAPPDATA 'Amaterasu'
$key = 'HKLM:\SOFTWARE\Amaterasu\Setup'
$service = 'HKLM:\SYSTEM\CurrentControlSet\Services\AmaterasuHost'
function HasDesktopTask { return $null -ne (Get-ScheduledTask -TaskName 'Amaterasu Desktop' -TaskPath '\' -ErrorAction SilentlyContinue) }
if ((Related).Count -ne 0 -or (Test-Path $root) -or (Test-Path $profile) -or (Test-Path $key) -or (Test-Path $service) -or (HasDesktopTask) -or (Test-Path "$env:ProgramData\AmaterasuHost")) { throw 'VM is not clean: related product, app, profile, setup registry, service or service state already exists.' }
New-Item -ItemType Directory -Path $EvidenceDirectory | Out-Null
$EvidenceDirectory = (Resolve-Path -LiteralPath $EvidenceDirectory).ProviderPath
# Validate both embedded MSI identities and wrapper receipts before installation.
$packages = @(
    @{ Name='stock'; Exe=$StockSetup; Version='1.0.6'; Package='1.0.6' },
    @{ Name='candidate'; Exe=$CandidateSetup; Version=$CandidateVersion; Package=$CandidatePackageVersion }
)
foreach ($item in $packages) {
    $msi = Join-Path $EvidenceDirectory "$($item.Name).msi"
    $r = Invoke-Setup $item.Exe "/extract `"$msi`"" "$($item.Name)-extract"
    if (!(Test-Path -LiteralPath $msi -PathType Leaf) -or $r.Version -ne $item.Version -or $r.PackageVersion -ne $item.Package -or $r.PayloadSHA256 -ne (Get-FileHash -LiteralPath $msi).Hash) { throw "Wrong $($item.Name) wrapper, version or payload." }
    $db = $installer.OpenDatabase($msi,0)
    if ((Property $db 'ProductName') -ne 'Amaterasu' -or (Property $db 'ProductVersion') -ne $item.Package -or (Property $db 'UpgradeCode') -ne $family) { throw "Wrong $($item.Name) MSI identity." }
    $item.Code = Property $db 'ProductCode'
    $db = $null
}
if ($packages[0].Code -eq $packages[1].Code) { throw 'Candidate product code must differ from stock.' }
$r = Invoke-Setup $StockSetup '/install /quiet /nodrivers /local' 'stock-install'
$related = @(Related)
if ($r.Version -ne '1.0.6' -or $related.Count -ne 1 -or $related[0] -ne $packages[0].Code -or $installer.ProductInfo($related[0],'VersionString') -ne '1.0.6') { throw 'Stock registration mismatch.' }
$setup = Get-ItemProperty -LiteralPath $key
if ($null -ne $setup.BootListener -or $null -ne $setup.SetupServiceOwner -or (Test-Path $service) -or (HasDesktopTask)) { throw 'Stock unexpectedly installed Always-on.' }
$hash = $setup.SourceSHA256
$source = Join-Path $env:LOCALAPPDATA "Amaterasu Setup\Sources\$hash\Amaterasu.msi"
if ($hash -ne (Get-FileHash -LiteralPath (Join-Path $EvidenceDirectory 'stock.msi')).Hash -or !(Test-Path -LiteralPath $source -PathType Leaf) -or (Get-FileHash -LiteralPath $source).Hash -ne $hash) { throw 'Stock recovery source missing or mismatched.' }
New-Item -ItemType Directory -Path $profile -Force | Out-Null
$state = Join-Path $profile 'state.sqlite'
if (Test-Path -LiteralPath $state) { throw 'Unexpected stock profile; refusing to overwrite.' }
[IO.File]::WriteAllText($state,'synthetic stock profile sentinel: not a real pairing')
$before = (Get-FileHash -LiteralPath $state).Hash
$r = Invoke-Setup $CandidateSetup '/install /quiet /nodrivers /local /bundled' 'candidate-upgrade'
$related = @(Related)
if ($r.Version -ne $CandidateVersion -or $r.OperationName -ne 'Upgrade' -or $related.Count -ne 1 -or $related[0] -ne $packages[1].Code -or $installer.ProductInfo($related[0],'VersionString') -ne $CandidatePackageVersion) { throw 'Candidate registration or upgrade operation mismatch.' }
$setup = Get-ItemProperty -LiteralPath $key
if ($setup.SourceSHA256 -ne (Get-FileHash -LiteralPath (Join-Path $EvidenceDirectory 'candidate.msi')).Hash -or $null -ne $setup.BootListener -or $null -ne $setup.SetupServiceOwner -or (Test-Path $service) -or (HasDesktopTask) -or (Test-Path "$env:ProgramData\AmaterasuHost")) { throw 'Candidate source or Portable mode mismatch.' }
foreach ($name in @('Amaterasu.exe','vibeshine-core.exe')) {
    $path = Join-Path $root $name
    if (!(Test-Path -LiteralPath $path -PathType Leaf) -or (Get-Item -LiteralPath $path).Length -eq 0) { throw "Missing installed file: $path" }
}
if (!(Test-Path -LiteralPath $state -PathType Leaf) -or (Get-FileHash -LiteralPath $state).Hash -ne $before) { throw 'User state changed during upgrade.' }
"PASS: 1.0.6 -> $CandidateVersion ($CandidatePackageVersion); evidence: $EvidenceDirectory"
