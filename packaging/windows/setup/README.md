# Amaterasu Setup

AmaterasuSetup.exe is the standalone Windows x64 installer for the v3 streaming host. It includes the host, its web console, an elevated desktop-session launcher, the signed virtual display and USB/IP packages, and a guide to pairing. The prequalified application archive remains byte-for-byte intact. Setup and the new launcher have their own release metadata.

| Setting | Value |
| --- | --- |
| Default installation | %ProgramFiles%\Amaterasu |
| Start menu | Amaterasu → Amaterasu.exe |
| Upgrade family | {B418087A-4533-4B28-9FB5-F03B36A99A54} |
| Machine options | HKLM\SOFTWARE\Amaterasu\Setup |
| User profile | %LOCALAPPDATA%\Amaterasu\state.sqlite |
| Display service | AmaterasuDisplay in %ProgramFiles%\AmaterasuDisplay |

## Evergreen setup

Run **AmaterasuSetup.exe** on Windows 10 x64 build 19041 or later. Setup and the desktop launcher use the [preinstalled .NET Framework 4.8 or 4.8.1](https://learn.microsoft.com/en-us/dotnet/framework/get-started/system-requirements). No separate .NET Desktop Runtime is required.

Choose **Stable** for final releases or **Pre-Release** to also accept betas. Setup remembers the channel for the installing account after a successful installation or upgrade. A new beta download initially offers Pre-Release. Change it later in **Plugins → Core module updates → Installer and module release channel**. **Start → Amaterasu updates** manages automatic installer updates after a clean exit. Changing the channel preserves an existing Off preference.

**Continue** checks the official release list before starting the MSI. A newer eligible installer takes over once, receives the original options and writes the requested report. Each release must be immutable, include exactly one AmaterasuSetup.exe with a GitHub SHA-256 digest, and increase the three-part MSI version. Keep the tag, prerelease flag and Product.json consistent. The wrapper verifies size, digest, product and version before launching. Previously distributed Beta 1–4 setup files lack this discovery step.

**Use bundled version** installs the embedded MSI. A fresh desktop start or service enrollment checks for the latest signed Windows host. The frozen shell verifies the release and objects in a temporary directory under the selected installation folder before activating a fresh selection. Offline setup requires a valid bundled release for first use. If the metadata has expired, reconnect and start Amaterasu again. Existing accepted selections continue to work offline. Keep the host feed renewed and ship a newer installer when the trust chain or platform helpers change.

## Windows beta qualification

Stage the signed [Windows x64 package](../../../docs/frozen-shell.md#deliver-an-update-or-a-fresh-installation) with its matching `--helpers` and `--module-state` arguments. The linked development executable from Build-GnuHost.ps1 does not pass the production pin check. Use `tests/Smoke.ps1 -Upgrade` for an existing older MSI and the ordinary smoke test for a clean machine. Both tests stop before installation.

## The installed experience

Choose how to run Amaterasu. Both modes use Windows Installer and default to `%ProgramFiles%\Amaterasu`. **Change** selects an empty folder on a local fixed drive, or adds an Amaterasu subfolder to a populated parent. Repair and upgrade reuse the registered path. To move an installation, uninstall first and choose an empty destination.

- **Portable** creates a desktop shortcut by default. Start Amaterasu manually and approve the administrator prompt. The app inherits folder permissions, so use a location you trust. The separate ZIP distribution still works without installing.
- **Always-on** registers the host service and a desktop task for the approving administrator. It starts now and at sign-in, using a separate pairing profile under `%ProgramData%\AmaterasuHost`. The service folder grants write access to Administrators and SYSTEM and read and execute access to Users. Setup rejects replaceable parent directories, junctions and writable existing app trees. Use a fresh folder under a protected parent if switching from a writable Portable installation. Setup never changes the parent's permissions.

**Streaming drivers** enables virtual display and USB/IP by default. Open **Advanced** to change the private-network firewall rules or desktop shortcut. New Portable installations enable installer updates after a clean exit by default. Turn them off in Advanced. Always-on can advertise the PC before sign-in when private-network streaming is enabled. Discovery alone does not allow remote sign-in. Discovery is off by default.

Open the web console to pair Tsuki. The finish screen links to Getting started.txt. Use **Manage installation** in Setup to change modes or uninstall. End active streams first. Switching modes preserves both profiles. For an older manual service enrollment, Setup adopts it only when its service command/account/dependency, protected installation and task action/arguments/working directory/principal/trigger/permissions match the supported registration exactly. Unknown, inaccessible or altered registrations are left untouched; remove those with the [service instructions](../../../docs/host-service.md#installed-windows-host) before running Setup. Setup preserves existing host pairing and network options across service transitions. It defers if a host worker is live or its state cannot be inspected; finish streams and stop the host before retrying.

The approved host expects explicit IPv4 grants. The launcher reads Windows’ local private network profiles at startup and supplies eligible addresses directly to the core. It never probes the network. Windows Firewall exceptions apply only to the installed core on private, local subnets. The management console remains local. Loopback, public and domain profiles, non-RFC1918 ranges and invalid masks do not generate grants. Reopen Amaterasu after switching networks. The local segment is limited to the nearest /22 on large networks and 1,900 total addresses across adapters to fit Windows' command-line limit. With no eligible private profile the host stays local.

## Drivers

The eleven files listed in drivers.sha256 belong to the Core MSI feature. Driver configuration uses a native x64 commit action inside the elevated Windows Installer transaction. It runs only for an installation or repair with drivers selected. Rollback recovery and removal skip configuration. The action verifies and holds all pinned inputs before using SetupAPI. It never invokes a downloaded installer, imports a certificate, weakens Windows signing policy, replaces a shared root, stops a service or schedules a reboot.

- Virtual display uses Sunshine Virtual Display 1.6.3.0 and its SignPath-signed catalog. A new AmaterasuDisplay service uses the verified service executable, the existing protected location, automatic startup and only SeChangeNotifyPrivilege. Existing services must match the expected path and binary. A real service error overrides a retained-driver notice.
- USB/IP uses the Microsoft-signed usbip-win2 0.9.8.1 x64 filter and UDE packages. The BSD license is included. Setup stages both packages and targets only a newly created virtual controller. Physical hubs are never forcibly rebound.
- Shared devices that are disabled or cannot be verified are left in place with a warning. A pending restart is reported explicitly. A failed new binding attempts to remove only its new root. Windows can retain staged packages and successfully provisioned system components after an error.
- Uninstall removes the app and its packaged driver files. It intentionally preserves shared devices, Driver Store entries and the external display service. The original service removal instructions apply if that service must later be retired with all streams stopped.

## Build and test

Use the [frozen x64 package](../../../docs/frozen-shell.md) as the MSI stage. The setup build verifies the launcher, root, signed selection, objects and media imports with Python 3.12+, cryptography 41+ and LLVM's `llvm-readobj` on PATH. The authoring tool checks the copied object list and hashes again. Keep the installation path short enough for the frozen host’s native image paths. The MSI excludes loose web assets, runtime media DLLs, generated selections and operator state.

Use an independently verified Amaterasu-Windows-x64 tree and the corresponding signed driver directory. Never harvest a running host. The Windows build needs MSVC 14.44, the Windows 10.0.26100.0 SDK with SignTool, and the tools in [SETUP.md](SETUP.md). Build-Drivers.ps1 checks the pinned file list, catalog publishers and every INF, DLL and SYS catalog membership before compiling the native action. In Windows PowerShell, from this directory run

    $csc = 'C:\BuildTools\MSBuild\Current\Bin\Roslyn\csc.exe'
    $out = 'C:\work\host-setup'
    .\build.ps1 -Stage 'C:\work\Amaterasu-Windows-x64' -Drivers 'C:\work\drivers' -Output $out -Compiler $csc -Tools 'C:\work\tools'
    .\tests\Inspect.ps1 -Output $out
    .\tests\Smoke.ps1 -Output $out -Compiler $csc
    .\tests\Components.ps1 -Output $out -Compiler $csc

Optional -VcVars points to the Visual Studio vcvars64.bat if the tools have separate roots. Components.ps1 compiles a read-only file and simulated-device harness, plus local network-profile tests. It never runs the real device action or starts the core. To reproduce the separate MSI protocol tests on disposable media, create a test-only package with a different upgrade family.

    .\tests\MakeFixtures.ps1 -Output $out -Compiler $csc -DriverFixtureOnly

Copy only the driver-fixture folder to the isolated Wine test host. Run the following in a new test workspace.

    bash tests/driver-lifecycle.sh /path/to/driver-fixture /path/to/dotnet.exe

The inert test action reports controlled states through real MSI records, including a retained display plus a repair error with child exit zero. No production switches select a fixture. Do not distribute test packages.

## Deployment

Use /verify for a non-installing integrity check. From an elevated deployment terminal, /quiet /install uses the recommended defaults. /local limits access to this PC and /lan enables the normal private profile. /drivers and /nodrivers control driver configuration, including on /repair. Both driver packages stay in Core in either case. The JSON report distinguishes VirtualDisplay and UsbIp outcomes and retains original diagnostics. See [SETUP.md](SETUP.md) for all status codes and recovery behavior.
