# Run from the application root with the MSYS2 UCRT64 tools on PATH.
# Link the C++ helper runtime statically; no build tools are installed on users' PCs.
[CmdletBinding()]
param([Parameter(Mandatory)][string]$TargetDir)
$ErrorActionPreference = 'Stop'
$triple = (& rustc -vV | Select-String '^host: ').Line
if ($triple -ne 'host: x86_64-pc-windows-gnu') { throw 'Expected the x64 Windows GNU Rust host' }
$target = [IO.Path]::GetFullPath($ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($TargetDir))
$libs = Join-Path $target 'static-runtime'
[void][IO.Directory]::CreateDirectory($libs)
foreach ($archive in 'libstdc++.a', 'libwinpthread.a') {
    $path = & gcc "-print-file-name=$archive"
    if ($LASTEXITCODE -or ![IO.Path]::IsPathRooted($path)) {throw "Missing $archive"}
    Copy-Item -LiteralPath $path -Destination $libs -Force
}
& cargo rustc --locked --release --target-dir $target -p vibeshine-host --bin vibeshine-core -- `
    -L "native=$libs" -C link-arg=-static-libgcc
if ($LASTEXITCODE) {throw 'Host build failed'}
$imports = & objdump -p "$target\release\vibeshine-core.exe"
if ($LASTEXITCODE -or !($imports -match 'DLL Name:') -or ($imports -match 'DLL Name: (libstdc|libgcc|libwinpthread)')) {
    throw 'Host import check failed. Do not ship a dependency on compiler libraries.'
}
