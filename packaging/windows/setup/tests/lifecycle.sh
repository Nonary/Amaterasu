#!/usr/bin/env bash
# Exercise the shipping quiet CLI + embedded MSI using an isolated Wine prefix.
# The real host and client executables are never started. All copies, reports
# and the Wine profile live in the new disposable test folder printed below.
# Usage from Linux: bash tests/lifecycle.sh <fixture folder> <Windows dotnet.exe>
set -euo pipefail
test "$(uname)" = Linux
test "$#" = 2 || { echo 'Supply a build with next/ and failure/, and Windows dotnet.exe'; exit 2; }
source_dir=$(realpath "$1")
runtime=$(realpath "$2")
test -f "$runtime"
if test -f "$source_dir/AmaterasuSetup.exe"; then product=Amaterasu; else product=Tsuki; fi
case "$product" in
    Amaterasu) appdir='Amaterasu'; exe='Amaterasu.exe'; profile='Amaterasu';;
    Tsuki) appdir='Tsuki'; exe='UI/Tsuki.exe'; profile='tsuki';;
    *) exit 2;;
esac
run=$(mktemp -d "$PWD/check-$product-XXXXXX")
echo "$run"
package="$run/packages"
next="$package/next"
for sub in . next failure; do
    mkdir -p "$package/$sub"
    cp "$source_dir/$sub/${product}Setup.exe" "$source_dir/$sub/files.sha256" "$package/$sub/"
done
export HOME="$run/home" WINEPREFIX="$run/wine" WINEDEBUG=-all WINEDLLOVERRIDES='mshtml,winemenubuilder.exe='
export XDG_DATA_HOME="$HOME/.local/share" XDG_CONFIG_HOME="$HOME/.config" XDG_CACHE_HOME="$HOME/.cache"
export DOTNET_EnableDiagnostics=0
unset DISPLAY WAYLAND_DISPLAY DBUS_SESSION_BUS_ADDRESS

mkdir -p "$HOME/.local/share" "$HOME/.config" "$HOME/.cache" "$WINEPREFIX"
wineboot -i >"$run/init.log" 2>&1
drive="$WINEPREFIX/drive_c"
app="$drive/Program Files/$appdir"
settings="$drive/users/$USER/AppData/Local/$profile"
mkdir -p "$settings"
printf 'keep paired devices and user preferences\n' > "$settings/sentinel"
if [ "$product" = Tsuki ]; then owned='test-device.pair'; else owned='state.sqlite'; fi
printf 'fixture data only' > "$settings/$owned"
cp "$settings/$owned" "$run/settings.before"

cli() {
    local name="$1" src="$2" wanted="$3" rc=0
    shift 3
    local setup="$src/$product"Setup
    test -s "$setup.exe"
    echo '{"runtimeOptions":{"tfm":"net8.0","framework":{"name":"Microsoft.WindowsDesktop.App","version":"8.0.21"}}}' > "$setup.runtimeconfig.json"
    # Kernel/device setup belongs in a disposable Windows VM. Never call
    # the physical driver action during a Wine transaction.
    if [[ "$product" == Amaterasu && ( "$1" = /install || "$1" = /repair ) ]];then
        if [[ "$1" = /install ]]; then set -- "$@" /bundled; fi
        set -- "$@" /nodrivers
    fi
    wine "$runtime" "$setup.exe" /quiet /report "C:\\$name.json" "$@" >"$run/$name.out" 2>&1 || rc=$?
    if ! test -s "$drive/$name.json"; then tail -6 "$run/$name.out";exit 1;fi
    python3 - "$drive/$name.json" "$wanted" "$rc" <<'PY'
import sys,json,pathlib
file=pathlib.Path(sys.argv[1])
r=json.loads(file.read_text())
print(file.stem,'=>', r['ExitCode'],r['OperationName'],r['State'],r['Diagnostic'])
assert r['State']==sys.argv[2] and r['ExitCode']%256==int(sys.argv[3]),r
PY
    cmp "$settings/$owned" "$run/settings.before"
    grep -qx 'keep paired devices and user preferences' "$settings/sentinel"
}
verify() {
    local manifest="$1/files.sha256"
    (cd "$app" && sha256sum --quiet -c "$manifest")
    echo "All $(wc -l < "$manifest") installed file digests verified"
    test -f "$app/$exe"
    python3 - "$drive/users" "$appdir" "$exe" "${app#"$drive"/}" <<'LINK'
import pathlib,sys
users, appdir, exe, folder = sys.argv[1:]
links = list(pathlib.Path(users).rglob(appdir + '.lnk'))
assert links, 'Missing Start menu shortcut'
target = str(pathlib.PureWindowsPath('C:/', folder, exe))
for link in links:
    data = link.read_bytes()
    assert ((target + chr(0)).encode('ascii') in data or
            (target + chr(0)).encode('utf-16-le') in data), link
print('Verified',len(links),'shortcut(s) to',target)
LINK
}
cli verify "$package" Success /verify
cli absent "$package" Failed /uninstall
grep -q '"ExitCode":1605' "$drive/absent.json"
mkdir -p "$app"
echo 'existing portable copy' > "$app/private-sentinel.txt"
cli protected "$package" Failed /install /local
grep -qx 'existing portable copy' "$app/private-sentinel.txt"
mv "$app/private-sentinel.txt" "$run/preserved.txt"
# Exercise the delivered release itself as the first installation.
cli install "$package" Success /install /desktop /local
verify "$package"
mv "$app/$exe" "$run/original-launcher"
cli repair "$package" Success /repair
verify "$package"
cmp "$app/$exe" "$run/original-launcher"
test -n "$(find "$drive/users" -path "*/Desktop/$appdir.lnk" -print -quit)"
setupbase="$drive/users/$USER/AppData/Local/$appdir Setup/Sources"
basefile=$(find "$setupbase" -name "$product.msi" -print -quit)
test -s "$basefile"
mv "$basefile" "$run/source.msi"
cli no-source "$next" Failed /install
grep -qi 'missing' "$drive/no-source.json"
verify "$package"
echo 'damaged recovery source fixture' > "$basefile"
cli damaged-source "$next" Failed /install
grep -qi 'damaged' "$drive/damaged-source.json"
verify "$package"
cli restore-source "$package" Success /repair
cmp "$basefile" "$run/source.msi"
verify "$package"
cli failed-upgrade "$package/failure" RolledBack /install
verify "$package"
grep -q 'FailFixture\|Intentional failure' "$drive/failed-upgrade.json"
cmp "$app/$exe" "$run/original-launcher"
if [ "$product" = Tsuki ];then test ! -e "$app/LICENSE-Next.txt";fi
test -n "$(find "$drive/users" -path "*/Desktop/$appdir.lnk" -print -quit)"
if [ "$product" = Tsuki ]; then
    (cd "$app" && timeout 30s wine ./tsuki-ui-backend.exe fixture) > "$run/restored-backend.out" 2>&1 || {
        cat "$run/restored-backend.out"
        exit 1
    }
    cat "$run/restored-backend.out"
    grep -q 'offline fixture: memory sink accepted' "$run/restored-backend.out"
    cmp "$settings/$owned" "$run/settings.before"
    echo 'Recovered Tsuki companion offline fixture passed'
fi
cli upgrade "$next" Success /install
verify "$next"
test -n "$(find "$drive/users" -path "*/Desktop/$appdir.lnk" -print -quit)"
test ! -e "$basefile"
if [ "$product" = Tsuki ];then test -s "$app/LICENSE-Next.txt";fi
cli downgrade "$package" Failed /install
grep -q '"ExitCode":1638' "$drive/downgrade.json"
verify "$next"
cli same-version "$package/failure" Failed /install
grep -q '"ExitCode":1638' "$drive/same-version.json"
verify "$next"
mv "$app/$exe" "$run/updated-launcher"
cli repair-update "$next" Success /repair /nodesktop
verify "$next"
test -z "$(find "$drive/users" -path "*/Desktop/$appdir.lnk" -print -quit)"
cli remove-update "$next" Success /uninstall
test ! -d "$app" || test -z "$(find "$app" -type f -print -quit)"
test -z "$(find "$drive/users" -name "$appdir.lnk" -print -quit)"
test -z "$(find "$setupbase" -name '*.msi' -print -quit)"
echo "Uninstall clean and settings retained"

# Wine lacks the Windows Firewall implementation. Preserve that specific
# warning without misreporting a functioning application as a failed install.
options=(/lan)
cli network "$package" Attention /install "${options[@]}"
grep -q '"OptionalComponent":"Unavailable"' "$drive/network.json"
grep -i -q 'firewall' "$drive/network.json"
verify "$package"
cli local-only "$package" Success /repair /local /desktop
verify "$package"
test -n "$(find "$drive/users" -path "*/Desktop/$appdir.lnk" -print -quit)"
cli remove "$package" Success /uninstall
test -z "$(find "$setupbase" -name '*.msi' -print -quit)"
test -z "$(find "$drive/users" -name "$appdir.lnk" -print -quit)"
test ! -d "$app" || test -z "$(find "$app" -type f -print -quit)"
echo "Network warning, local repair and second removal passed"

if [ "$product" = Amaterasu ]; then
    app="$drive/Custom Apps/My Host"
    cli custom "$package" Success /install /portable /dir 'C:\Custom Apps\My Host' /local
    verify "$package"
    test -n "$(find "$drive/users" -path "*/Desktop/$appdir.lnk" -print -quit)"
    cli custom-repair "$package" Success /repair /nodesktop
    verify "$package"
    cli custom-upgrade "$next" Success /install
    verify "$next"
    test ! -f "$drive/Program Files/$appdir/$exe"
    cli custom-remove "$next" Success /uninstall
    test ! -f "$app/$exe"
fi
