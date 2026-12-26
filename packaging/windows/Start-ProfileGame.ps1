#Requires -Version 5.1
# A fixed, local game package, run by its own standard Windows user. The
# desktop launcher can request one start. It cannot supply a path or arguments.
[CmdletBinding(DefaultParameterSetName='Play')]
param(
    [Parameter(Mandatory)][ValidatePattern('^[a-zA-Z0-9_-]{1,48}$')][string]$Game,
    [Parameter(Mandatory)][string]$PlayerName,
    [Parameter(Mandatory,ParameterSetName='Serve')][string]$Program,
    [Parameter(Mandatory,ParameterSetName='Serve')][string]$DesktopUser,
    [Parameter(ParameterSetName='Serve')][switch]$NewDisplay,
    [Parameter(ParameterSetName='Serve')][switch]$Once
)
$ErrorActionPreference='Stop'
$me = [Security.Principal.WindowsIdentity]::GetCurrent()
$principal = [Security.Principal.WindowsPrincipal]::new($me)
if ($principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    throw 'Run the game and its launcher as standard users.'
}
function LocalPlayer([string]$Name) {
    if ($Name -notmatch '^[^\\/@*?\[\]]+$') { throw 'Expected a local player name.' }
    $user = Get-LocalUser -Name $Name
    if (!$user.Enabled -or $user.Name -ine $Name) { throw 'Player unavailable.' }
    return $user.SID
}
$player = LocalPlayer $PlayerName
$session = [Diagnostics.Process]::GetCurrentProcess().SessionId
if (!$session) { throw 'An interactive desktop is required.' }
$name = "Amaterasu-Profile-$session-$player-$Game"
if ($PSCmdlet.ParameterSetName -eq 'Play') {
    # Anonymous impersonation level. The server needs no caller token.
    $client = [IO.Pipes.NamedPipeClientStream]::new('.', $name, 'InOut', 'None', 'Anonymous')
    try {
        $client.Connect(5000)
        $byte = [byte[]]::new(1)
        $ready = $client.ReadAsync($byte,0,1)
        if (!$ready.Wait(15000) -or $ready.Result -ne 1 -or $byte[0] -ne 1) {
            throw 'The profile did not confirm game startup.'
        }
        # The application's kill-on-close job owns this pipe. Its closure
        # requests a normal game exit even if the launcher itself is stopped.
        [void]$client.ReadByte()
    } finally { $client.Dispose() }
    return
}
if ($player.Value -ne $me.User.Value) { throw 'Start the listener in the selected player profile.' }
$desktop = LocalPlayer $DesktopUser
if ($desktop.Value -eq $player.Value) { throw 'Select two different profiles.' }
$exe = Get-Item -LiteralPath $Program
if ($exe.Extension -ine '.exe' -or $exe.FullName -notmatch '^[a-zA-Z]:\\') {
    throw 'Select a local executable from the approved game package.'
}
# The game window belongs to this profile, outside the console launcher's
# job. Only move the exact root game's window onto a new extended display.
if ($NewDisplay) {
    Add-Type -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
public static class ProfileScreen {
    [StructLayout(LayoutKind.Sequential)] public struct Rect { public int X, Y, Right, Bottom; }
    [StructLayout(LayoutKind.Sequential,CharSet=CharSet.Unicode)] public struct Monitor {
        public int Size;
        public Rect Bounds,Work;
        public int Primary;
        [MarshalAs(UnmanagedType.ByValTStr,SizeConst=32)] public string Name;
    }
    private delegate bool Visit(IntPtr monitor,IntPtr dc,IntPtr rect,IntPtr data);
    [DllImport("user32.dll")] static extern bool EnumDisplayMonitors(IntPtr dc,IntPtr rect,Visit callback,IntPtr data);
    [DllImport("user32.dll",CharSet=CharSet.Unicode)] static extern bool GetMonitorInfo(IntPtr monitor,ref Monitor info);
    [DllImport("user32.dll")] static extern IntPtr SetThreadDpiAwarenessContext(IntPtr mode);
    [DllImport("user32.dll")] static extern bool GetWindowRect(IntPtr window,out Rect rect);
    [DllImport("user32.dll")] static extern int GetWindowLong(IntPtr window,int index);
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr window,out int pid);
    [DllImport("user32.dll")] static extern IntPtr MonitorFromWindow(IntPtr window,int fallback);
    [DllImport("user32.dll")] static extern bool SetWindowPos(IntPtr window,IntPtr after,int x,int y,int width,int height,int flags);
    // Observe location changes out of process, only from the launched game.
    // The callback never moves a window. A move can itself generate events.
    private delegate void WindowEvent(IntPtr hook,uint kind,IntPtr hwnd,int obj,int child,uint thread,uint time);
    [DllImport("user32.dll")] static extern IntPtr SetWinEventHook(uint first,uint last,IntPtr module,WindowEvent callback,int process,uint thread,uint flags);
    [DllImport("user32.dll")] static extern bool UnhookWinEvent(IntPtr hook);
    [DllImport("user32.dll")] static extern bool IsIconic(IntPtr window);
    [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr window);
    [DllImport("user32.dll")] static extern uint MsgWaitForMultipleObjectsEx(uint count,IntPtr handles,uint ms,uint wake,uint flags);
    [DllImport("user32.dll",CharSet=CharSet.Unicode)] static extern bool PeekMessage(out Message msg,IntPtr window,uint first,uint last,uint remove);
    [StructLayout(LayoutKind.Sequential)] struct Message {
        public IntPtr Window;
        public uint Id;
        public UIntPtr WParam;
        public IntPtr LParam;
        public uint Time;
        public int X,Y;
        public uint Private;
    }
    public static void Follow(System.Diagnostics.Process game,string target,System.Threading.Tasks.Task closed) {
        const uint LocationChange=0x800B, AllInput=0x04ff, WaitFailed=0xffffffff;
        IntPtr window=game.MainWindowHandle;
        bool dirty=true;
        WindowEvent notify=delegate(IntPtr hook,uint kind,IntPtr hwnd,int obj,int child,uint thread,uint time) {
            if(hwnd==window && obj==0 && child==0) dirty=true;
        };
        IntPtr subscription=SetWinEventHook(LocationChange,LocationChange,IntPtr.Zero,notify,game.Id,0,0);
        try {
            var refresh=System.Diagnostics.Stopwatch.StartNew();
            while(!closed.IsCompleted && !game.HasExited) {
                // Also recover from a recreated main window or a missed event.
                if(refresh.ElapsedMilliseconds>=250) {
                    game.Refresh();
                    window=game.MainWindowHandle;
                    refresh.Restart();
                    dirty=true;
                }
                if(dirty) {
                    dirty=false;
                    if(window!=IntPtr.Zero && IsWindowVisible(window) && !IsIconic(window))
                        Place(game.Id,window,target);
                }
                if(subscription==IntPtr.Zero) {
                    game.WaitForExit(100);
                    dirty=true;
                } else {
                    // Deliver queued WinEvents without draining the caller's messages.
                    if(MsgWaitForMultipleObjectsEx(0,IntPtr.Zero,100,AllInput,0)==WaitFailed)
                        game.WaitForExit(100);
                    Message msg;
                    PeekMessage(out msg,IntPtr.Zero,0,0,0);
                }
            }
        } finally {
            if(subscription!=IntPtr.Zero) UnhookWinEvent(subscription);
            GC.KeepAlive(notify);
        }
    }
    static Monitor Info(IntPtr handle) {
        Monitor info = new Monitor();
        info.Size=Marshal.SizeOf(typeof(Monitor));
        if(!GetMonitorInfo(handle,ref info)) throw new InvalidOperationException("Monitor unavailable.");
        return info;
    }
    public static Monitor[] List() {
        var result = new List<Monitor>();
        bool ok = EnumDisplayMonitors(IntPtr.Zero,IntPtr.Zero,delegate(IntPtr m,IntPtr dc,IntPtr rect,IntPtr data) {
            result.Add(Info(m));
            return true;
        },IntPtr.Zero);
        if(!ok || result.Count==0) throw new InvalidOperationException("No display inventory.");
        return result.ToArray();
    }
    public static bool Place(int process,IntPtr window,string target) {
        int pid;
        if(window==IntPtr.Zero || GetWindowThreadProcessId(window,out pid)==0 || pid!=process) return false;
        IntPtr old=SetThreadDpiAwarenessContext(new IntPtr(-4));
        if(old==IntPtr.Zero) return false;
        try {
            foreach(var screen in List()) {
                if(screen.Name!=target || screen.Primary!=0) continue;
                Rect r;
                if(!GetWindowRect(window,out r)) return false;
                bool borderless=(GetWindowLong(window,-16)&0xc00000)==0;
                var b=borderless?screen.Bounds:screen.Work;
                int w=b.Right-b.X, h=b.Bottom-b.Y;
                // Keep valid placements intact. This makes our own move
                // notifications idempotent and allows resizing inside the seat.
                if(borderless ? (r.X==b.X && r.Y==b.Y && r.Right==b.Right && r.Bottom==b.Bottom)
                              : (r.X>=b.X && r.Y>=b.Y && r.Right<=b.Right && r.Bottom<=b.Bottom))
                    return true;
                int width=borderless?w:Math.Min(w,r.Right-r.X);
                int height=borderless?h:Math.Min(h,r.Bottom-r.Y);
                if(width<=0 || height<=0 || GetWindowThreadProcessId(window,out pid)==0 || pid!=process) return false;
                // SWP_ASYNCWINDOWPOS | SWP_NOACTIVATE | SWP_NOZORDER
                if(!SetWindowPos(window,IntPtr.Zero,b.X+(w-width)/2,b.Y+(h-height)/2,width,height,0x4014)) return false;
                var m=MonitorFromWindow(window,0);
                return m!=IntPtr.Zero && Info(m).Name==target;
            }
            return false;
        } finally { SetThreadDpiAwarenessContext(old); }
    }
}
'@
    $baseline = @([ProfileScreen]::List() | ForEach-Object Name)
}
# The game runs outside the desktop launcher's job. Give its optional
# pacing add-on the local client PID reported by Windows, never a client
# supplied process selector. Failure must leave the game playable.
try {
    Add-Type -Namespace Amaterasu -Name ProfileClient -MemberDefinition @'
[System.Runtime.InteropServices.DllImport("kernel32.dll")]
public static extern bool GetNamedPipeClientProcessId(Microsoft.Win32.SafeHandles.SafePipeHandle pipe, out uint pid);
'@
} catch { Write-Warning 'Profile launch identification unavailable. GPU pacing may be unavailable.' }
$acl = [IO.Pipes.PipeSecurity]::new()
$acl.SetAccessRuleProtection($true,$false)
$network = [Security.Principal.SecurityIdentifier]::new('S-1-5-2')
$acl.AddAccessRule([IO.Pipes.PipeAccessRule]::new($network,'FullControl','Deny'))
$acl.AddAccessRule([IO.Pipes.PipeAccessRule]::new($player,'FullControl','Allow'))
$acl.AddAccessRule([IO.Pipes.PipeAccessRule]::new($desktop,'ReadWrite','Allow'))
do {
    $pipe = [IO.Pipes.NamedPipeServerStream]::new($name,'InOut',1,'Byte','Asynchronous',256,256,$acl)
    $gameProcess = $null
    try {
        $pipe.WaitForConnection()
        if ($NewDisplay) {
            $screens = [ProfileScreen]::List()
            $added = @($screens | Where-Object { !$_.Primary -and $_.Name -notin $baseline })
            if ($added.Count -ne 1 -or $screens.Count -ne $baseline.Count + 1) {
                Write-Warning 'One new extended display is required. No game was started.'
                $pipe.WriteByte(0)
                continue
            }
        }
        $start = [Diagnostics.ProcessStartInfo]::new()
        $start.FileName = $exe.FullName
        $start.WorkingDirectory = $exe.DirectoryName
        $start.UseShellExecute = $false
        $start.EnvironmentVariables.Remove('AMATERASU_PROFILE_LAUNCHER')
        [uint32]$clientId = 0
        if (('Amaterasu.ProfileClient' -as [type]) -and
            [Amaterasu.ProfileClient]::GetNamedPipeClientProcessId($pipe.SafePipeHandle,[ref]$clientId) -and $clientId) {
            $start.EnvironmentVariables['AMATERASU_PROFILE_LAUNCHER'] = [string]$clientId
        } else { Write-Warning 'No verified profile launcher. This game will run without a GPU limit.' }
        $gameProcess = [Diagnostics.Process]::Start($start)
        if ($NewDisplay) {
            $timer = [Diagnostics.Stopwatch]::StartNew()
            $placed = $false
            while (!$gameProcess.HasExited -and $timer.Elapsed.TotalSeconds -lt 8) {
                $gameProcess.Refresh()
                if ([ProfileScreen]::Place($gameProcess.Id,$gameProcess.MainWindowHandle,$added[0].Name)) {
                    $placed = $true
                    break
                }
                Start-Sleep -Milliseconds 40
            }
            if (!$placed) {
                Write-Warning 'The game window could not be placed. Closing just the launched game.'
                $pipe.WriteByte(0)
                continue
            }
        }
        $pipe.WriteByte(1)
        $closed = $pipe.ReadAsync([byte[]]::new(1),0,1)
        if ($NewDisplay) {
            [ProfileScreen]::Follow($gameProcess,$added[0].Name,$closed)
        } else {
            while (!$gameProcess.WaitForExit(250) -and !$closed.IsCompleted) {}
        }
    } finally {
        $pipe.Dispose()
        if ($gameProcess) {
            if (!$gameProcess.HasExited) {
                [void]$gameProcess.CloseMainWindow()
                if (!$gameProcess.WaitForExit(5000)) {
                    Write-Warning 'The game did not close. Close it in the player profile before the next launch.'
                    $gameProcess.WaitForExit()
                }
            }
            $gameProcess.Dispose()
        }
    }
} while (!$Once)
