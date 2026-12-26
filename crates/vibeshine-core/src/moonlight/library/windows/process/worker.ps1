$ErrorActionPreference = 'Stop'
$identity = [Security.Principal.WindowsIdentity]::GetCurrent()
if ([Security.Principal.WindowsPrincipal]::new($identity).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) { exit 1 }
$pipe = [IO.Pipes.NamedPipeClientStream]::new('.', 'Amaterasu-App-WORKER_ID',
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
$info.EnvironmentVariables.Clear()
foreach ($entry in $data.environment) {
    $pair = $entry.Split([char[]]'=', 2)
    $info.EnvironmentVariables[$pair[0]] = $pair[1]
}
if (!$child.Start()) { exit 1 }
$ready = [Threading.EventWaitHandle]::new($true, 'ManualReset', 'Local\Amaterasu-App-WORKER_ID')
$child.WaitForExit()
exit $child.ExitCode
