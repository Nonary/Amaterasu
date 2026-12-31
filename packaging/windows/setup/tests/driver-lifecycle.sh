#!/usr/bin/env bash
# Exercise the real quiet entry point with the test-only MSI driver binary.
# Refuse any other media, in particular the actual release installer.
set -euo pipefail
test "$(uname)" = Linux
test "$#" = 2 || { echo 'Supply a driver-fixture directory and Windows dotnet.exe'; exit 2; }
dir=$(realpath "$1")
runtime=$(realpath "$2")
test -f "$runtime"
test "$(basename "$dir")" = driver-fixture
grep -q '69CB98B7-4475-4E23-B522-1B351569D132' "$dir/Product.g.cs"
run=$(mktemp -d "$PWD/driver-check-XXXXXX")
echo "$run"
export HOME="$run/home" WINEPREFIX="$run/wine" WINEDEBUG=-all WINEDLLOVERRIDES='mshtml,winemenubuilder.exe='
export XDG_DATA_HOME="$HOME/.local/share" XDG_CONFIG_HOME="$HOME/.config" XDG_CACHE_HOME="$HOME/.cache" DOTNET_EnableDiagnostics=0
unset DISPLAY WAYLAND_DISPLAY DBUS_SESSION_BUS_ADDRESS
mkdir -p "$HOME/.local/share" "$HOME/.config" "$HOME/.cache" "$WINEPREFIX"
wineboot -i >"$run/init.log" 2>&1
drive="$WINEPREFIX/drive_c"
setup="$run/AmaterasuSetup"
cp "$dir/AmaterasuSetup.exe" "$setup.exe"
echo '{"runtimeOptions":{"tfm":"net8.0","framework":{"name":"Microsoft.WindowsDesktop.App","version":"8.0.21"}}}' > "$setup.runtimeconfig.json"
grep -q '69CB98B7-4475-4E23-B522-1B351569D132' <(strings -el "$setup.exe") || {
    strings -el "$setup.exe" > "$run/strings.txt"
    grep -q '69CB98B7-4475-4E23-B522-1B351569D132' "$run/strings.txt"
}
run_case() {
    local name="$1" expected="$2" wanted="$3" rc=0
    shift 3
    touch "$drive/driver-test-$name"
    wine "$runtime" "$setup.exe" /quiet /report "C:\\$name.json" "$@" >"$run/$name.out" 2>&1 || rc=$?
    mv "$drive/driver-test-$name" "$run/$name.done"
    python3 - "$drive/$name.json" "$expected" "$wanted" "$rc" <<'PY'
import sys,json,pathlib
file=pathlib.Path(sys.argv[1])
r=json.loads(file.read_text())
print(file.stem,r['ExitCode'],r['State'],r['VirtualDisplay'],r['UsbIp'],r['Diagnostic'],r['Notice'])
assert r["ExitCode"]==int(sys.argv[2]) and r["State"]==sys.argv[3] and r["ExitCode"]%256==int(sys.argv[4]),r
if file.stem=='ready': assert r['VirtualDisplay']==r['UsbIp']=='Ready'
if file.stem=='retained': assert r['VirtualDisplay']=='Retained' and '1.6.3.0' in r['Notice']
if file.stem=='unavailable': assert r['UsbIp']=='Unavailable'
if file.stem=='restart': assert r['RestartRequired'] and r['VirtualDisplay']=='RestartRequired'
if file.stem=='diagnostic':
    assert r['VirtualDisplay']=='Failed' and r['OptionalComponent']=='Retained' and '1.6.3.0' in r['Notice']
    assert r['Diagnostic']=='Display repair failed: the existing device could not be started. Check the display service and try again.'
if file.stem in ('opt-out','remove'): assert r['VirtualDisplay']==r['UsbIp']=='NotRequested'
PY
}
run_case ready 0 Success /install /bundled /local
run_case retained 0 Success /repair
run_case unavailable 0 Attention /repair
run_case restart 3010 RestartRequired /repair
run_case diagnostic 1603 Failed /repair
run_case opt-out 0 Success /repair /nodrivers
run_case retry 0 Success /repair /drivers
run_case remove 0 Success /uninstall
echo 'All MSI fixture scenarios passed'
