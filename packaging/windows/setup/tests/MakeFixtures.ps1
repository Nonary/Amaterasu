# Create a future release and an intentionally failing upgrade in a separate
# test folder. Only run the outputs inside a disposable Windows test environment.
param(
    [Parameter(Mandatory)][string]$Output,
    [Parameter(Mandatory)][string]$Compiler,
    [switch]$DriverFixtureOnly,
    [string]$VcVars
)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$compilerPath = (Resolve-Path $Compiler).ProviderPath
$framework = "$env:windir\Microsoft.NET\Framework64\v4.0.30319"
$refs = @('System','System.Core','System.Xml','System.Xaml') | ForEach-Object { "/r:$framework\$_.dll" }
$refs += @('PresentationCore','WindowsBase','PresentationFramework') | ForEach-Object { "/r:$framework\WPF\$_.dll" }
function Compile([string[]]$Arguments) {
    & $compilerPath /nologo /deterministic+ /debug- /optimize+ /platform:x64 /codepage:65001 /langversion:7.3 @refs @Arguments
    if ($LASTEXITCODE) { throw 'Test wrapper compilation failed' }
}
$orig = (Resolve-Path -LiteralPath $Output).ProviderPath
$previous = $env:DOTNET_ROLL_FORWARD
try {
    $env:DOTNET_ROLL_FORWARD='Major'
    $modes = if ($DriverFixtureOnly) { @('driver-fixture') } else { @('next','failure') }
    foreach($name in $modes) {
        $dir = New-Item -ItemType Directory -Path "$orig\$name"
        Push-Location $dir.FullName
        try {
            Copy-Item "$orig\payload", "$orig\brand.ico", "$orig\Package.exe" -Destination . -Recurse
            $spec = Get-Content -Raw "$orig\Product.json" | ConvertFrom-Json
            if ($name -eq 'driver-fixture') {
                if ($spec.Name -ne 'Amaterasu') {throw 'Expected the host build.'}
                $spec.UpgradeCode='69CB98B7-4475-4E23-B522-1B351569D132'
                if (!$VcVars) { $VcVars=Join-Path (Get-Item $compilerPath).Directory.Parent.Parent.Parent.Parent.FullName 'VC\Auxiliary\Build\vcvars64.bat' }
                $line='call "'+$VcVars+'" >nul && cl /nologo /std:c++17 /O1 /MT /EHsc /LD /DUNICODE /D_UNICODE /D_WIN32_WINNT=0x0A00 /I"'+$orig+'" /Fe:DriverActions.dll "'+$PSScriptRoot+'\DriverFixture.cpp" /link /Brepro /OPT:REF msi.lib bcrypt.lib'
                & "$env:SystemRoot\System32\cmd.exe" /d /s /c $line
                if ($LASTEXITCODE) { throw 'Inert fixture compilation failed' }
            } elseif ($spec.Name -eq 'Amaterasu') {Copy-Item "$orig\DriverActions.dll" .}
            if ($name -ne 'driver-fixture') {
                $release = [version]$spec.PackageVersion
                $spec.PackageVersion = "$($release.Major).$($release.Minor).$($release.Build + 1)"
                $spec.Version = "$($spec.PackageVersion)-fixture"
                $note = if ($spec.Name -eq 'Amaterasu') {'payload\Getting started.txt'} else {'payload\LICENSE-Next.txt'}
                'Disposable test marker' | Add-Content -Encoding ASCII $note
            }
            $spec | ConvertTo-Json | Set-Content -Encoding UTF8 Product.json
            & .\Package.exe author
            if ($LASTEXITCODE){throw 'Fixture authoring failed'}
            if ($name -eq 'failure') {
                [xml]$xml=Get-Content -Raw Product.wxs
                $package=$xml.Wix.Package
                $test=$xml.CreateElement("CustomAction",$xml.Wix.NamespaceURI)
                $test.SetAttribute("Id","FailFixture")
                $test.SetAttribute("Error","Intentional failure after removing the previous version")
                [void]$package.AppendChild($test)
                $sequence=$package.SelectSingleNode('*[local-name()="InstallExecuteSequence"]')
                if (!$sequence) { $sequence=$xml.CreateElement("InstallExecuteSequence",$xml.Wix.NamespaceURI) }
                $action=$xml.CreateElement("Custom",$xml.Wix.NamespaceURI)
                $action.SetAttribute("Action","FailFixture")
                $action.SetAttribute("Sequence","6091")
                [void]$sequence.AppendChild($action)
                if (!$sequence.ParentNode) { [void]$package.AppendChild($sequence) }
                $xml.Save("$pwd\Product.wxs")
            }
            & dotnet "$orig\wix\tools\net6.0\wix.dll" build Product.wxs -arch x64 -ct 1 -pdbtype none -ext "$orig\firewall\wixext5\WixToolset.Firewall.wixext.dll" -out Payload.msi
            if ($LASTEXITCODE){throw "Fixture failed $name"}
            & .\Package.exe seal
            if ($LASTEXITCODE){throw 'Fixture sealing failed'}
            . "$root\build\wrapper.ps1"
            "Disposable fixture ready in $dir"
        } finally {Pop-Location}
    }
} finally { $env:DOTNET_ROLL_FORWARD=$previous }
