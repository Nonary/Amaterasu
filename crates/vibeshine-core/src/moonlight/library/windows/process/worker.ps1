param([ValidatePattern('^[a-f0-9]{32}$')][string]$WorkerId='WORKER_ID')
$ErrorActionPreference = 'Stop'
$identity = [Security.Principal.WindowsIdentity]::GetCurrent()
if ([Security.Principal.WindowsPrincipal]::new($identity).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) { exit 1 }
$pipe = [IO.Pipes.NamedPipeClientStream]::new('.', "Amaterasu-App-$WorkerId",
    [IO.Pipes.PipeDirection]::In, [IO.Pipes.PipeOptions]::Asynchronous,
    [Security.Principal.TokenImpersonationLevel]::Anonymous)
try {
    $pipe.Connect(5000)
    $inputLine = [IO.StreamReader]::new($pipe, [Text.Encoding]::UTF8).ReadLineAsync()
    if (!$inputLine.Wait(12000) -or !$inputLine.Result) { exit 1 }
    $data = ConvertFrom-Json -InputObject $inputLine.Result
} finally {
    $pipe.Dispose()
}
$child = [Diagnostics.Process]::new()
$info = $child.StartInfo
$info.UseShellExecute = $false
$info.CreateNoWindow = $true
$info.FileName = $data.exe
$info.Arguments = $data.arguments
$info.WorkingDirectory = $data.directory
# A packaged worker runs under its own loaded local account. Embedded
# scheduler workers receive a full environment from the verified desktop.
if (!$PSBoundParameters.ContainsKey('WorkerId')) { $info.EnvironmentVariables.Clear() }
foreach ($entry in $data.environment) {
    $pair = $entry.Split([char[]]'=', 2)
    $info.EnvironmentVariables[$pair[0]] = $pair[1]
}
if (!$child.Start()) { exit 1 }
$ready = [Threading.EventWaitHandle]::new($true, 'ManualReset', "Local\Amaterasu-App-$WorkerId")
$child.WaitForExit()
exit $child.ExitCode
