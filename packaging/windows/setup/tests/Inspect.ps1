#Requires -Version 5.1
# Extract only. Does not start msiexec, register a product, execute a custom
# action, launch the host or open any user profile.
param([Parameter(Mandatory)][string]$Output)
$ErrorActionPreference = 'Stop'
$Output = (Resolve-Path -LiteralPath $Output).ProviderPath
$spec = Get-Content -Raw -LiteralPath "$Output\Product.json"|ConvertFrom-Json
$exe = Join-Path $Output "$($spec.Name)Setup.exe"
$test = Join-Path $Output ("inspect-" + [Guid]::NewGuid().ToString("N"))
[void](New-Item -ItemType Directory $test)
$roll = $env:DOTNET_ROLL_FORWARD
Push-Location $test
try {
    foreach ($check in @(
        @{Args='/verify /report verify.json';Code=0},
        @{Args='/extract files.msi /report extract.json';Code=0},
        @{Args='/extract files.msi';Code=1603},
        @{Args='/quiet /desktop /nodesktop';Code=87}
    )) {
        $p=Start-Process -FilePath $exe -ArgumentList $check.Args -WorkingDirectory $test -Wait -PassThru
        if ($p.ExitCode -ne $check.Code) {throw "Unexpected exit for $($check.Args): $($p.ExitCode)"}
        "$($check.Args) returned $($p.ExitCode)"
    }
    $receipt=Get-Content -Raw verify.json|ConvertFrom-Json
    $version = [Diagnostics.FileVersionInfo]::GetVersionInfo($exe)
    if ($version.ProductName -ne $spec.DisplayName -or $version.FileVersion -ne "$($spec.PackageVersion).0" -or
        $version.ProductVersion -ne $spec.Version) { throw "Setup version resource does not match Product.json" }
    "Version resource: $($version.ProductName), $($version.FileVersion), $($version.ProductVersion)"
    if ($receipt.PayloadSHA256 -ne (Get-FileHash files.msi).Hash -or
        $receipt.PayloadSHA256 -ne (Get-FileHash "$Output\Payload.msi").Hash -or
        $receipt.Version -ne $spec.Version) { throw 'Embedded package mismatch' }
    $env:DOTNET_ROLL_FORWARD='Major'
    & dotnet "$Output\wix\tools\net6.0\wix.dll" msi decompile files.msi -x unpack -out extracted.wxs
    if ($LASTEXITCODE) { throw 'WiX extraction failed' }
    $map=@(Get-Content -Encoding UTF8 "$Output\files.sha256")
    $files=Get-ChildItem -LiteralPath "$test\unpack\File" -File
    if ($map.Count -ne $files.Count) { throw 'Cabinet count mismatch' }
    $sha=[Security.Cryptography.SHA256]::Create()
    try {
        foreach ($line in $map) {
            $name=$line.Substring(66)
            $id='F'+([BitConverter]::ToString($sha.ComputeHash([Text.Encoding]::UTF8.GetBytes($name.ToLowerInvariant())))).Replace('-','').Substring(0,30)
            if ((Get-FileHash -LiteralPath "$test\unpack\File\$id").Hash -ne $line.Substring(0,64)) {throw "Bad embedded file: $name"}
        }
    } finally {$sha.Dispose()}
    [xml]$wxs = Get-Content -Raw -LiteralPath "$test\extracted.wxs"
    $package = $wxs.Wix.Package
    if ($package.Name -ne $spec.DisplayName -or $package.Version -ne $spec.PackageVersion -or
        $package.UpgradeCode.Trim('{}') -ne $spec.UpgradeCode) {throw 'Wrong product identity'}
    $registry = $wxs.SelectNodes('//*[local-name()="RegistryValue"]')
    foreach ($entry in $registry) {
        if ($entry.Key -ne "SOFTWARE\$($spec.DisplayName)\Setup") {throw "Unexpected registry write: $($entry.Key)"}
    }
    if ($wxs.SelectNodes('//*[local-name()="ServiceInstall" or local-name()="ServiceControl"]').Count) {
        throw 'Unexpected service actions'
    }
    if ($wxs.SelectNodes('//*[local-name()="Shortcut"]').Count -ne 4) {throw 'Shortcut table mismatch'}
    if (!$wxs.SelectSingleNode('//*[local-name()="Shortcut" and @Id="PluginLink"]') -or
        !(Test-Path -LiteralPath "$Output\payload\WorkerLibrary.exe" -PathType Leaf)) {throw 'Missing Windows plugin picker'}
    if (!$wxs.SelectSingleNode('//*[local-name()="Shortcut" and @Id="UpdateLink"]') -or
        !(Test-Path -LiteralPath "$Output\payload\InstallerUpdates.exe" -PathType Leaf)) {throw 'Missing Windows update helper'}
    $rules = $wxs.SelectNodes('//*[local-name()="CustomTable" and @Id="Wix5FirewallException"]/*[local-name()="Row"]')
    if ($rules.Count -ne 2) { throw 'Firewall table mismatch' }
    $sha=[Security.Cryptography.SHA256]::Create()
    try {
        $hash=[BitConverter]::ToString($sha.ComputeHash([Text.Encoding]::UTF8.GetBytes($spec.NetworkProgram.ToLowerInvariant()))).Replace('-','').Substring(0,30)
    } finally { $sha.Dispose() }
    $protocols = @{}
    foreach ($rule in $rules) {
        $cols=@{}
        foreach($data in $rule.Data) { $cols[$data.Column] = $data.Value }
        if ($cols.Program -ne "[#F$hash]" -or $cols.Profile -ne '2' -or $cols.Direction -ne '1' -or
            $cols.RemoteAddresses -ne 'LocalSubnet' -or $cols.Protocol -notin '6','17' -or
            $protocols.ContainsKey($cols.Protocol) -or $cols.Port -or $cols.LocalPorts -or $cols.RemotePorts -or
            !$cols.Name.StartsWith("$($spec.DisplayName) LAN (") -or !([int]$cols.Attributes -band 1)) {
            throw 'Firewall scope, port coverage or ownership mismatch'
        }
        $protocols[$cols.Protocol] = $true
    }
    # WiX 5.0.2 decompiles sequence 1501 as afterInstallFinalize. Inspect
    # the real execution table through a read-only Windows Installer handle.
    $installer = New-Object -ComObject WindowsInstaller.Installer
    $db = $installer.OpenDatabase("$test\files.msi",0)
    # Require a single monotonic version policy, even for an extracted MSI.
    $table = $db.OpenView('SELECT UpgradeCode, VersionMin, VersionMax, Attributes, ActionProperty FROM Upgrade')
    $table.Execute()
    $v = $spec.PackageVersion
    $expected = @{WIX_UPGRADE_DETECTED="|$v|1";WIX_DOWNGRADE_DETECTED="$v||2";SAMEVERSION="$v|$v|770"}
    while ($r=$table.Fetch()) {
        $property=$r.StringData(5)
        $range="$($r.StringData(2))|$($r.StringData(3))|$($r.IntegerData(4))"
        if ($r.StringData(1).Trim('{}') -ne $spec.UpgradeCode -or $range -ne $expected[$property]) {
            throw "Unexpected version policy for $property and $range"
        }
        $expected.Remove($property)
    }
    $table.Close()
    if ($expected.Count) {throw 'Incomplete version policy'}
    "Checked three standard version ranges with no exceptions for $v."
    $view = $db.OpenView('SELECT Action, Sequence FROM InstallExecuteSequence')
    $view.Execute()
    $actions=@{}
    while ($row=$view.Fetch()) { $actions[$row.StringData(1)] = $row.IntegerData(2) }
    $view.Close()
    foreach ($action in 'FindRelatedProducts','LaunchConditions','InstallInitialize','RemoveExistingProducts','ProcessComponents','InstallFinalize') {
        if (!$actions.ContainsKey($action)) {throw "Missing action $action"}
        "$action $($actions[$action])"
    }
    if ($actions.FindRelatedProducts -ge $actions.LaunchConditions -or
        $actions.RemoveExistingProducts -le $actions.InstallInitialize -or
        $actions.RemoveExistingProducts -ge $actions.ProcessComponents -or
        $actions.RemoveExistingProducts -ge $actions.InstallFinalize) {throw 'Unsafe removal order'}
    if (!(Test-Path 'unpack\Binary\SetupManifest') -or
        (Get-FileHash 'unpack\Binary\SetupManifest').Hash -ne (Get-FileHash "$Output\files.sha256").Hash) {
        throw 'Recovery manifest does not match the installed files'
    }
    if ($spec.Name -eq 'Amaterasu') {
        if ($spec.Folder -ne 'Amaterasu' -or $spec.DisplayName -ne $spec.Folder) { throw 'Host path mismatch' }
        $definition = $db.OpenView("SELECT Type, Source, Target FROM CustomAction WHERE Action='ConfigureStreamingDrivers'")
        $definition.Execute()
        $record = $definition.Fetch()
        if (!$record -or $record.IntegerData(1) -ne 0xe01 -or $record.StringData(2) -ne 'DriverActions' -or
            $record.StringData(3) -ne 'ConfigureStreamingDrivers') { throw 'Expected a checked, elevated MSI commit action' }
        $definition.Close()
        if ($actions.ConfigureStreamingDrivers -le $actions.InstallFiles -or $actions.ConfigureStreamingDrivers -ge $actions.InstallFinalize) {
            throw 'Unexpected driver action order'
        }
        if ((Get-FileHash 'unpack\Binary\DriverActions').Hash -ne (Get-FileHash "$Output\DriverActions.dll").Hash) {throw 'Incorrect driver action payload'}
        $query = $db.OpenView("SELECT Value FROM Property WHERE Property='SETUPDRIVERS'")
        $query.Execute()
        if ($query.Fetch().StringData(1) -ne '1') {throw 'Drivers not selected by default'}
        $query.Close()
        $query = $db.OpenView("SELECT Condition FROM InstallExecuteSequence WHERE Action='ConfigureStreamingDrivers'")
        $query.Execute()
        $condition = $query.Fetch().StringData(1)
        if ($condition -ne 'SETUPDRIVERS = "1" AND NOT SETUPRECOVERY AND (&Core = 3) AND NOT (REMOVE ~= "ALL")') {
            throw "Incorrect commit condition $condition"
        }
        $query.Close()
        $driverFiles=@($map|Where-Object { $_.Substring(66).StartsWith('drivers/') })
        if ($driverFiles.Count -ne 11) {throw 'Missing core driver input'}
        foreach ($line in $driverFiles) {
            $name=$line.Substring(66)
            $id='C'+([BitConverter]::ToString([Security.Cryptography.SHA256]::Create().ComputeHash([Text.Encoding]::UTF8.GetBytes($name.ToLowerInvariant())))).Replace('-','').Substring(0,30)
            $query=$db.OpenView("SELECT Feature_ FROM FeatureComponents WHERE Component_='$id'")
            $query.Execute()
            $record=$query.Fetch()
            if (!$record -or $record.StringData(1) -ne 'Core'){throw "Outside Core: $name"}
            $query.Close()
        }
        "Checked 11 driver assets in Core, commit action $($actions.ConfigureStreamingDrivers), default selection and recovery/removal exclusions."
    } elseif ($actions.ContainsKey('ConfigureStreamingDrivers') -or (Test-Path 'unpack\Binary\DriverActions')) {
        throw 'Unexpected driver action in client'
    } else {
        $launcher = [Diagnostics.FileVersionInfo]::GetVersionInfo("$Output\payload\UI\Tsuki.exe")
        if ($launcher.ProductName -ne 'Tsuki' -or $launcher.FileVersion -ne "$($spec.Version).0") { throw 'Tsuki app version mismatch' }
        "Tsuki app version $($launcher.FileVersion)"
    }
    "Checked $($map.Count) cabinet hashes, shortcut and firewall tables, registry ownership and no explicit ServiceControl rows."
    "Identity: $($package.Name) $($package.Version), $($package.ProductCode), $($package.UpgradeCode)"
    "Setup SHA256: $((Get-FileHash $exe).Hash)"
    "MSI SHA256: $($receipt.PayloadSHA256)"
} finally { $env:DOTNET_ROLL_FORWARD=$roll; Pop-Location }
