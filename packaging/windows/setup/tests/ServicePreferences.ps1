#Requires -Version 5.1
# Run only the preference restoration function, against an isolated user key.
$ErrorActionPreference = 'Stop'
$source = Join-Path (Split-Path -Parent $PSScriptRoot) 'HostService.ps1'
$ast = [Management.Automation.Language.Parser]::ParseFile($source, [ref]$null, [ref]$null)
$restore = $ast.Find({param($node)
    $node -is [Management.Automation.Language.FunctionDefinitionAst] -and $node.Name -eq 'Restore-SetupProperties'
}, $false)
if (!$restore) { throw 'Missing service preference restoration' }
. ([scriptblock]::Create($restore.Extent.Text))
$key = 'HKCU:\Software\Amaterasu-Test-' + [guid]::NewGuid().ToString('N')
$preserved = @{
    HostPeers = [string[]]@('192.0.2.1','192.0.2.2')
    HostManagedXInput = 1
    HostConsoleGamepad = 'fixture'
    PreloginClient = 'paired'
    PreloginOwnerSid = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
}
$Peer = $ManagedXInput = $ConsoleGamepad = $Prelogin = $PreloginClient = $null
New-Item -Path $key | Out-Null
try {
    Restore-SetupProperties
    foreach ($name in $preserved.Keys) {
        $value = (Get-Item -LiteralPath $key).GetValue($name)
        if (($value -join ',') -cne ($preserved[$name] -join ',')) { throw "Missing saved $name" }
    }
    Set-ItemProperty -LiteralPath $key -Name HostPeers -Value ([string[]]@('192.0.2.3'))
    Restore-SetupProperties
    if (((Get-Item -LiteralPath $key).GetValue('HostPeers') -join ',') -ne '192.0.2.3') {
        throw 'Replaced an explicit peer'
    }
    'PASS service preferences on an empty registry key and explicit peer precedence'
} finally {
    Remove-Item -LiteralPath $key
}
