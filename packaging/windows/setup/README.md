# Amaterasu Setup

AmaterasuSetup.exe is the standalone Windows x64 installer for the v3 streaming host. The 1.0.6 candidate includes the host, its web console, an elevated desktop-session launcher, the signed virtual display and USB/IP packages, and a guide to pairing. The prequalified application archive remains byte-for-byte intact. Setup and the new launcher have their own release metadata.

| Setting | Value |
| --- | --- |
| Installation | %ProgramFiles%\Amaterasu |
| Start menu | Amaterasu → Amaterasu.exe |
| Upgrade family | {B418087A-4533-4B28-9FB5-F03B36A99A54} |
| Machine options | HKLM\SOFTWARE\Amaterasu\Setup |
| User profile | %LOCALAPPDATA%\Amaterasu\state.sqlite |
| Display service | AmaterasuDisplay in %ProgramFiles%\AmaterasuDisplay |

## Windows beta qualification

Stage the signed [Windows x64 package](../../../docs/frozen-shell.md#deliver-an-update-or-a-fresh-installation) with its matching `--helpers` and `--module-state` arguments. The linked development executable from Build-GnuHost.ps1 does not pass the production pin check. Use `tests/Smoke.ps1 -Upgrade` for an existing older MSI and the ordinary smoke test for a clean machine. Both tests stop before installation.

## The installed experience

Select Install. The default enables private-network streaming and sets up both streaming drivers. A desktop shortcut is optional. Open Installation options to change these defaults. Version 1.0.0 is the first release. Setup protects an existing unregistered folder that contains files. Personal settings and pairing state remain outside Program Files.

Start Amaterasu in the desktop session you want to stream. Approve the separate host administrator prompt. Follow the local console link to pair Tsuki. The finish screen links to Getting started.txt. The included Amaterasu.cmd and README.txt remain the original portable entry point and its instructions.

The approved host expects explicit IPv4 grants. The launcher reads Windows’ local private network profiles at startup and supplies eligible addresses directly to the core. It never probes the network. Windows Firewall exceptions apply only to the installed core on private, local subnets. The management console remains local. Loopback, public and domain profiles, non-RFC1918 ranges and invalid masks do not generate grants. Reopen Amaterasu after switching networks. The local segment is limited to the nearest /22 on large networks and 1,900 total addresses across adapters to fit Windows' command-line limit. With no eligible private profile the host stays local.

## Drivers

The eleven files listed in drivers.sha256 belong to the Core MSI feature. Driver configuration uses a native x64 commit action inside the elevated Windows Installer transaction. It runs only for an installation or repair with drivers selected. Rollback recovery and removal skip configuration. The action verifies and holds all pinned inputs before using SetupAPI. It never invokes a downloaded installer, imports a certificate, weakens Windows signing policy, replaces a shared root, stops a service or schedules a reboot.

- Virtual display uses Sunshine Virtual Display 1.6.3.0 and its SignPath-signed catalog. A new AmaterasuDisplay service uses the verified service executable, the existing protected location, automatic startup and only SeChangeNotifyPrivilege. Existing services must match the expected path and binary. A real service error overrides a retained-driver notice.
- USB/IP uses the Microsoft-signed usbip-win2 0.9.8.1 x64 filter and UDE packages. The BSD license is included. Setup stages both packages and targets only a newly created virtual controller. Physical hubs are never forcibly rebound.
- Shared devices that are disabled or cannot be verified are left in place with a warning. A pending restart is reported explicitly. A failed new binding attempts to remove only its new root. Windows can retain staged packages and successfully provisioned system components after an error.
- Uninstall removes the app and its packaged driver files. It intentionally preserves shared devices, Driver Store entries and the external display service. The original service removal instructions apply if that service must later be retired with all streams stopped.

## Build and test

Use the [frozen x64 package](../../../docs/frozen-shell.md) as the MSI stage. The setup build verifies the launcher, root, signed selection, objects and media imports with Python 3.12+, cryptography 41+ and LLVM's `llvm-readobj` on PATH. The authoring tool checks the copied object list and hashes again. Keep the default short Program Files path. The MSI excludes loose web assets, runtime media DLLs, generated selections and operator state.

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
