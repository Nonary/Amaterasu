#Requires -Version 5.1
# Exercise the actual worker command with a console-subsystem probe. No RDP
# connection, scheduled task, profile write or player credential is needed.
param([string]$Package = (Split-Path $PSScriptRoot))
$ErrorActionPreference = 'Stop'
$helpers = $Package
if (!$PSBoundParameters.ContainsKey('Package')) {
    $helpers = Join-Path $Package '..\..\sdk\host-runtime\crates\multiuser\windows'
}
$sources = @((Join-Path $helpers 'ChildDesktop.cs'), (Join-Path $helpers 'ManagedSeatController.cs'))
Add-Type -Path $sources -ReferencedAssemblies System.Windows.Forms,System.Drawing,Microsoft.CSharp,System.Core,System.Security

$folder = New-Item -ItemType Directory -Path (Join-Path $env:TEMP ("Player's worker " + [guid]::NewGuid()))
try {
    $exe = Join-Path $folder.FullName 'vibeshine-core.exe'
    $result = Join-Path $folder.FullName 'probe.txt'
    Add-Type -OutputAssembly $exe -OutputType ConsoleApplication -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
class Probe {
    [DllImport("kernel32.dll")] static extern IntPtr GetConsoleWindow();
    static void Main(string[] args) {
        System.IO.File.WriteAllText(System.IO.Path.Combine(AppDomain.CurrentDomain.BaseDirectory, "probe.txt"),
            GetConsoleWindow() + " " + String.Join(" ", args));
    }
}
'@
    $arguments = 'managed-worker-vhf AmaterasuSeat-test 86 svc-ama-test 1234'
    $start = New-Object Diagnostics.ProcessStartInfo
    $start.FileName = Join-Path $folder.FullName 'amaterasu-seat.exe'
    Copy-Item -LiteralPath (Join-Path $Package 'amaterasu-seat.exe') -Destination $start.FileName
    $start.Arguments = $arguments
    $start.UseShellExecute = $false
    $child = [Diagnostics.Process]::Start($start)
    if (!$child.WaitForExit(15000) -or $child.ExitCode -ne 0 -or
        (Get-Content -LiteralPath $result -Raw) -ne "0 $arguments") {
        throw 'Worker must start without a console and receive all arguments.'
    }
    # A separately selected seat helper must start that same verified worker.
    $release = New-Item -ItemType Directory -Path (Join-Path $folder.FullName ('AmaterasuSeat-' + ('a' * 64)))
    $start.FileName = Join-Path $release.FullName 'amaterasu-seat.exe'
    Copy-Item -LiteralPath (Join-Path $Package 'amaterasu-seat.exe') -Destination $start.FileName
    $start.Arguments = $arguments.Replace('1234','5678')
    $child = [Diagnostics.Process]::Start($start)
    if (!$child.WaitForExit(15000) -or $child.ExitCode -ne 0 -or
        (Get-Content -LiteralPath $result -Raw) -ne "0 $($start.Arguments)") {
        throw 'A staged seat helper must launch the original worker with all arguments.'
    }
    'Passed bundled and staged managed worker console and argument checks.'
} finally {
    Remove-Item -LiteralPath $folder.FullName -Recurse -Force
}
