# No child, connection, Steam launch or access to the actual Run key.
$ErrorActionPreference = 'Stop'
$launcher = Join-Path (Split-Path $PSScriptRoot) 'Start-Multiuser.ps1'
$tree = [Management.Automation.Language.Parser]::ParseFile($launcher, [ref]$null, [ref]$null)
$guard = $tree.Find({param($node)
    $node -is [Management.Automation.Language.FunctionDefinitionAst] -and $node.Name -eq 'Protect-SteamStartup'
}, $true)
if (!$guard) { throw 'No Steam startup guard in the packaged launcher.' }
$fixture = 'Software\Amaterasu-Test-' + [guid]::NewGuid()
$root = [Microsoft.Win32.Registry]::CurrentUser
$key = $root.CreateSubKey($fixture)
$normal = '"C:\Dummy\Steam\steam.exe" -silent'
$program = $guard.Extent.Text + [Environment]::NewLine +
    ('$ErrorActionPreference = "Stop"; Protect-SteamStartup ([Microsoft.Win32.Registry]::CurrentUser.OpenSubKey("' + $fixture + '", $true))')
function Check-Guard([string]$Case) {
    $proc = [Diagnostics.Process]::new()
    $proc.StartInfo.FileName = Join-Path $PSHOME 'powershell.exe'
    $proc.StartInfo.Arguments = '-NoProfile -NonInteractive -EncodedCommand ' +
        [Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes($program))
    $proc.StartInfo.UseShellExecute = $false
    $proc.StartInfo.CreateNoWindow = $true
    $proc.StartInfo.RedirectStandardInput = $true
    $proc.StartInfo.RedirectStandardOutput = $true
    $proc.StartInfo.RedirectStandardError = $true
    if (!$proc.Start()) { throw 'Fixture could not start' }
    try {
        $line = $proc.StandardOutput.ReadLineAsync()
        if (!$line.Wait(8000)) { throw 'Timeout waiting for guard' }
        if ($Case -eq 'custom') {
            if ($line.Result -eq 'ready') { throw 'Unknown command was accepted' }
        } else {
            if ($line.Result -ne 'ready') { throw 'Startup guard not ready' }
            if ($Case -eq 'absent') {
                if ($null -ne $key.GetValue('Steam')) { throw 'Added missing value' }
            } elseif ($key.GetValue('Steam') -cne '') { throw 'Did not pause auto-start' }
            if ($Case -eq 'edited') { $key.SetValue('Steam', 'user-edit') }
            if ($Case -eq 'deleted') { $key.DeleteValue('Steam') }
        }
    } finally {
        $proc.StandardInput.Close()
        if (!$proc.WaitForExit(5000)) { throw 'Guardian did not stop at EOF' }
        if (($proc.ExitCode -ne 0) -ne ($Case -eq 'custom')) { throw 'Unexpected helper outcome' }
        $proc.Dispose()
    }
    if ($key.GetValue('Unrelated') -ne 'preserve') { throw 'Unrelated entry changed' }
    Write-Output "passed $Case"
}
try {
    $key.SetValue('Unrelated','preserve')
    Check-Guard 'absent'
    $key.SetValue('Steam',$normal)
    Check-Guard 'restore'
    if ($key.GetValue('Steam') -cne $normal -or $key.GetValueKind('Steam') -ne 'String') { throw 'Restoration failed' }
    Check-Guard 'edited'
    if ($key.GetValue('Steam') -cne 'user-edit') { throw 'User edit overwritten' }
    Check-Guard 'custom'
    if ($key.GetValue('Steam') -cne 'user-edit') { throw 'Custom entry changed' }
    $key.SetValue('Steam',$normal)
    Check-Guard 'deleted'
    if ($null -ne $key.GetValue('Steam')) { throw 'User deletion overwritten' }
} finally {
    $key.Dispose()
    $root.DeleteSubKey($fixture)
}
