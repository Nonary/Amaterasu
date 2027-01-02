// console_exclusive_display.cs (v7)
// Standalone reference helper for Amaterasu v1.0.8 on Windows (which predates
// Streaming-SDK commit 9c9dd251) to make the Sunshine Virtual Display the main
// and only active display during a stream, apply Windows per-monitor CCD DPI
// scaling (default 200%, working around dd_virtual_display_scale only applying
// to RemoteLayout / SUNSHINE_REMOTE_IDDCX), and cleanly restore the previous
// physical monitor layout when the stream ends, pauses, the virtual display
// disappears, or Ctrl+Alt+Shift+R is pressed.
//
// Build (built-in .NET Framework 4.x compiler, zero external dependencies):
//   csc.exe /nologo /warn:4 /optimize+ /target:winexe /r:System.Windows.Forms.dll ^
//           /out:ConsoleExclusiveDisplay.exe console_exclusive_display.cs
//
// Usage:
//   ConsoleExclusiveDisplay.exe --probe               Verify 7 CCD struct sizes & print paths/DPI
//   ConsoleExclusiveDisplay.exe --scale-now [percent] Apply per-monitor DPI to active virtual display
//   ConsoleExclusiveDisplay.exe --apply               Launch detached --watch (global_prep_cmd "do")
//   ConsoleExclusiveDisplay.exe --restore             Signal watcher & restore baseline ("undo")
//   ConsoleExclusiveDisplay.exe --watch               Wait for virtual display, isolate, scale, watch
using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;
using System.Windows.Forms;

namespace AmaterasuMultiSeat {
    internal static class Ccd {
        public const uint QDC_ONLY_ACTIVE_PATHS   = 0x00000002;
        public const uint QDC_VIRTUAL_MODE_AWARE  = 0x00000010;
        public const uint SDC_TOPOLOGY_INTERNAL   = 0x00000001;
        public const uint SDC_TOPOLOGY_EXTEND     = 0x00000004;
        public const uint SDC_APPLY               = 0x00000080;
        public const uint SDC_USE_SUPPLIED_DISPLAY_CONFIG = 0x00000020;
        public const uint SDC_ALLOW_CHANGES       = 0x00000400;
        public const uint SDC_VIRTUAL_MODE_AWARE  = 0x00008000;

        public const uint DISPLAYCONFIG_PATH_SUPPORT_VIRTUAL_MODE = 0x00000008;
        public const uint DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME  = 1;
        public const uint DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME  = 2;
        public const uint DISPLAYCONFIG_DEVICE_INFO_GET_ADAPTER_NAME = 4;
        public const uint DISPLAYCONFIG_DEVICE_INFO_GET_DPI_SCALE    = unchecked((uint)-3);
        public const uint DISPLAYCONFIG_DEVICE_INFO_SET_DPI_SCALE    = unchecked((uint)-4);
        public const uint DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INDIRECT_WIRED   = 16;
        public const uint DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INDIRECT_VIRTUAL = 17;

        public const int PATH_SIZE = 72;
        public const int MODE_SIZE = 64;
        public const int DEFAULT_TARGET_DPI_PERCENT = 200;

        // Standard Windows per-monitor DPI scale ladder (matches System Settings).
        public static readonly int[] DpiScaleTable = { 100, 125, 150, 175, 200, 225, 250, 300, 350, 400, 450, 500 };

        [StructLayout(LayoutKind.Sequential)]
        public struct LUID {
            public uint LowPart;
            public int HighPart;
        }

        [StructLayout(LayoutKind.Sequential)]
        public struct DISPLAYCONFIG_RATIONAL {
            public uint Numerator;
            public uint Denominator;
        }

        [StructLayout(LayoutKind.Sequential)]
        public struct DISPLAYCONFIG_PATH_SOURCE_INFO {
            public LUID adapterId;
            public uint id;
            public uint modeInfoIdx;
            public uint statusFlags;
        }

        [StructLayout(LayoutKind.Sequential)]
        public struct DISPLAYCONFIG_PATH_TARGET_INFO {
            public LUID adapterId;
            public uint id;
            public uint modeInfoIdx;
            public uint outputTechnology;
            public uint rotation;
            public uint scaling;
            public DISPLAYCONFIG_RATIONAL refreshRate;
            public uint scanLineOrdering;
            public int targetAvailable;
            public uint statusFlags;
        }

        [StructLayout(LayoutKind.Sequential)]
        public struct DISPLAYCONFIG_PATH_INFO {
            public DISPLAYCONFIG_PATH_SOURCE_INFO sourceInfo;
            public DISPLAYCONFIG_PATH_TARGET_INFO targetInfo;
            public uint flags;
        }

        // Lossless 64-byte raw mode entry (avoids any union marshaling loss).
        [StructLayout(LayoutKind.Explicit, Size = 64)]
        public struct DISPLAYCONFIG_MODE_INFO_RAW {
            [FieldOffset(0)]  public uint infoType;
            [FieldOffset(4)]  public uint id;
            [FieldOffset(8)]  public LUID adapterId;
            [FieldOffset(16)] public uint srcWidth;
            [FieldOffset(20)] public uint srcHeight;
            [FieldOffset(24)] public uint srcPixelFormat;
            [FieldOffset(28)] public int  srcPosX;
            [FieldOffset(32)] public int  srcPosY;
        }

        [StructLayout(LayoutKind.Sequential)]
        public struct DISPLAYCONFIG_DEVICE_INFO_HEADER {
            public uint type;
            public uint size;
            public LUID adapterId;
            public uint id;
        }

        [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
        public struct DISPLAYCONFIG_TARGET_DEVICE_NAME {
            public DISPLAYCONFIG_DEVICE_INFO_HEADER header;
            public uint flags;
            public uint outputTechnology;
            public ushort edidManufactureId;
            public ushort edidProductCodeId;
            public uint connectorInstance;
            [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 64)]
            public string monitorFriendlyDeviceName;
            [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 128)]
            public string monitorDevicePath;
        }

        [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
        public struct DISPLAYCONFIG_SOURCE_DEVICE_NAME {
            public DISPLAYCONFIG_DEVICE_INFO_HEADER header;
            [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 32)]
            public string viewGdiDeviceName;
        }

        [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
        public struct DISPLAYCONFIG_ADAPTER_NAME {
            public DISPLAYCONFIG_DEVICE_INFO_HEADER header;
            [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 128)]
            public string adapterDevicePath;
        }

        [StructLayout(LayoutKind.Sequential)]
        public struct DISPLAYCONFIG_SOURCE_DPI_SCALE_GET {
            public DISPLAYCONFIG_DEVICE_INFO_HEADER header;
            public int minScaleRel;
            public int curScaleRel;
            public int maxScaleRel;
        }

        [StructLayout(LayoutKind.Sequential)]
        public struct DISPLAYCONFIG_SOURCE_DPI_SCALE_SET {
            public DISPLAYCONFIG_DEVICE_INFO_HEADER header;
            public int scaleRel;
        }

        [DllImport("user32.dll")]
        public static extern int GetDisplayConfigBufferSizes(uint flags, out uint numPathArrayElements, out uint numModeInfoArrayElements);

        [DllImport("user32.dll")]
        public static extern int QueryDisplayConfig(uint flags, ref uint numPathArrayElements,
            [Out] DISPLAYCONFIG_PATH_INFO[] pathArray, ref uint numModeInfoArrayElements,
            [Out] DISPLAYCONFIG_MODE_INFO_RAW[] modeInfoArray, IntPtr currentTopologyId);

        [DllImport("user32.dll")]
        public static extern int SetDisplayConfig(uint numPathArrayElements,
            [In] DISPLAYCONFIG_PATH_INFO[] pathArray, uint numModeInfoArrayElements,
            [In] DISPLAYCONFIG_MODE_INFO_RAW[] modeInfoArray, uint flags);

        [DllImport("user32.dll")]
        public static extern int DisplayConfigGetDeviceInfo(ref DISPLAYCONFIG_TARGET_DEVICE_NAME requestPacket);

        [DllImport("user32.dll")]
        public static extern int DisplayConfigGetDeviceInfo(ref DISPLAYCONFIG_SOURCE_DEVICE_NAME requestPacket);

        [DllImport("user32.dll")]
        public static extern int DisplayConfigGetDeviceInfo(ref DISPLAYCONFIG_ADAPTER_NAME requestPacket);

        [DllImport("user32.dll")]
        public static extern int DisplayConfigGetDeviceInfo(ref DISPLAYCONFIG_SOURCE_DPI_SCALE_GET requestPacket);

        [DllImport("user32.dll")]
        public static extern int DisplayConfigSetDeviceInfo(ref DISPLAYCONFIG_SOURCE_DPI_SCALE_SET setPacket);

        static int Clamp(int value, int min, int max) {
            if (value < min) return min;
            if (value > max) return max;
            return value;
        }

        public static bool GetMonitorDpiPercent(DISPLAYCONFIG_PATH_INFO path, out int currentPercent, out int recommendedPercent, out int minRel, out int curRel, out int maxRel, out int err) {
            currentPercent = 0;
            recommendedPercent = 0;
            minRel = 0;
            curRel = 0;
            maxRel = 0;

            var get = new DISPLAYCONFIG_SOURCE_DPI_SCALE_GET();
            get.header.type = DISPLAYCONFIG_DEVICE_INFO_GET_DPI_SCALE;
            get.header.size = (uint)Marshal.SizeOf(typeof(DISPLAYCONFIG_SOURCE_DPI_SCALE_GET));
            get.header.adapterId = path.sourceInfo.adapterId;
            get.header.id = path.sourceInfo.id;

            err = DisplayConfigGetDeviceInfo(ref get);
            if (err != 0) return false;

            minRel = get.minScaleRel;
            curRel = get.curScaleRel;
            maxRel = get.maxScaleRel;

            int recommendedIdx = -minRel;
            int curIdx = recommendedIdx + curRel;
            recommendedPercent = DpiScaleTable[Clamp(recommendedIdx, 0, DpiScaleTable.Length - 1)];
            currentPercent = DpiScaleTable[Clamp(curIdx, 0, DpiScaleTable.Length - 1)];
            return true;
        }

        public static int SetMonitorDpiPercent(DISPLAYCONFIG_PATH_INFO path, int targetPercent, out string detail) {
            int curPct, recPct, minRel, curRel, maxRel, getErr;
            if (!GetMonitorDpiPercent(path, out curPct, out recPct, out minRel, out curRel, out maxRel, out getErr)) {
                detail = "GET_DPI_SCALE failed win32=" + getErr;
                return getErr != 0 ? getErr : 1;
            }

            int recommendedIdx = -minRel;
            int targetIdx = 0;
            int bestDiff = int.MaxValue;
            for (int i = 0; i < DpiScaleTable.Length; i++) {
                int diff = Math.Abs(DpiScaleTable[i] - targetPercent);
                if (diff < bestDiff) {
                    bestDiff = diff;
                    targetIdx = i;
                }
            }

            int desiredRel = Clamp(targetIdx - recommendedIdx, minRel, maxRel);
            int appliedPct = DpiScaleTable[Clamp(recommendedIdx + desiredRel, 0, DpiScaleTable.Length - 1)];

            if (curRel == desiredRel) {
                detail = string.Format("DPI already {0}% (rec={1}%, rel={2}, range=[{3}..{4}])", curPct, recPct, curRel, minRel, maxRel);
                return 0;
            }

            var set = new DISPLAYCONFIG_SOURCE_DPI_SCALE_SET();
            set.header.type = DISPLAYCONFIG_DEVICE_INFO_SET_DPI_SCALE;
            set.header.size = (uint)Marshal.SizeOf(typeof(DISPLAYCONFIG_SOURCE_DPI_SCALE_SET));
            set.header.adapterId = path.sourceInfo.adapterId;
            set.header.id = path.sourceInfo.id;
            set.scaleRel = desiredRel;

            int setRc = DisplayConfigSetDeviceInfo(ref set);
            detail = string.Format("SET_DPI_SCALE rc={0} ({1}% -> {2}%, rec={3}%, rel {4}->{5}, range=[{6}..{7}])",
                setRc, curPct, appliedPct, recPct, curRel, desiredRel, minRel, maxRel);
            return setRc;
        }

        public static int GetSourceModeIndex(DISPLAYCONFIG_PATH_INFO path) {
            uint raw = path.sourceInfo.modeInfoIdx;
            if ((path.flags & DISPLAYCONFIG_PATH_SUPPORT_VIRTUAL_MODE) != 0) {
                raw = (raw >> 16) & 0xFFFFu;
            }
            if (raw == 0xFFFFu) return -1;
            return unchecked((int)raw);
        }

        public static bool QueryActive(out DISPLAYCONFIG_PATH_INFO[] paths, out DISPLAYCONFIG_MODE_INFO_RAW[] modes, out int err) {
            paths = null;
            modes = null;
            uint flags = QDC_ONLY_ACTIVE_PATHS | QDC_VIRTUAL_MODE_AWARE;
            for (int attempt = 0; attempt < 5; attempt++) {
                uint np, nm;
                err = GetDisplayConfigBufferSizes(flags, out np, out nm);
                if (err != 0) return false;
                paths = new DISPLAYCONFIG_PATH_INFO[np];
                modes = new DISPLAYCONFIG_MODE_INFO_RAW[nm];
                err = QueryDisplayConfig(flags, ref np, paths, ref nm, modes, IntPtr.Zero);
                if (err == 0) {
                    Array.Resize(ref paths, (int)np);
                    Array.Resize(ref modes, (int)nm);
                    return true;
                }
                if (err != 122) return false; // ERROR_INSUFFICIENT_BUFFER
            }
            err = 122;
            return false;
        }

        public static string GetTargetInfo(DISPLAYCONFIG_PATH_INFO path, out string friendly, out string devicePath, out string adapterPath, out uint tech) {
            friendly = "";
            devicePath = "";
            adapterPath = "";
            tech = path.targetInfo.outputTechnology;

            var t = new DISPLAYCONFIG_TARGET_DEVICE_NAME();
            t.header.type = DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME;
            t.header.size = (uint)Marshal.SizeOf(typeof(DISPLAYCONFIG_TARGET_DEVICE_NAME));
            t.header.adapterId = path.targetInfo.adapterId;
            t.header.id = path.targetInfo.id;
            if (DisplayConfigGetDeviceInfo(ref t) == 0) {
                friendly = t.monitorFriendlyDeviceName ?? "";
                devicePath = t.monitorDevicePath ?? "";
                tech = t.outputTechnology;
            }

            var a = new DISPLAYCONFIG_ADAPTER_NAME();
            a.header.type = DISPLAYCONFIG_DEVICE_INFO_GET_ADAPTER_NAME;
            a.header.size = (uint)Marshal.SizeOf(typeof(DISPLAYCONFIG_ADAPTER_NAME));
            a.header.adapterId = path.targetInfo.adapterId;
            a.header.id = 0;
            if (DisplayConfigGetDeviceInfo(ref a) == 0) {
                adapterPath = a.adapterDevicePath ?? "";
            }

            var s = new DISPLAYCONFIG_SOURCE_DEVICE_NAME();
            s.header.type = DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME;
            s.header.size = (uint)Marshal.SizeOf(typeof(DISPLAYCONFIG_SOURCE_DEVICE_NAME));
            s.header.adapterId = path.sourceInfo.adapterId;
            s.header.id = path.sourceInfo.id;
            if (DisplayConfigGetDeviceInfo(ref s) == 0) {
                return s.viewGdiDeviceName ?? "";
            }
            return "";
        }

        public static bool IsSunshineVirtual(string friendly, string devicePath, string adapterPath, uint tech) {
            // Exclude RDP / Remote displays first
            if (!string.IsNullOrEmpty(adapterPath) && adapterPath.IndexOf("RDP", StringComparison.OrdinalIgnoreCase) >= 0)
                return false;
            if (!string.IsNullOrEmpty(devicePath) && devicePath.IndexOf("RDP", StringComparison.OrdinalIgnoreCase) >= 0)
                return false;
            if (!string.IsNullOrEmpty(friendly) && friendly.IndexOf("Remote", StringComparison.OrdinalIgnoreCase) >= 0)
                return false;

            // Exact adapter PnP path for Sunshine Virtual Display Driver (matches tech 16, 17, or 10/DP HDR sink)
            if (!string.IsNullOrEmpty(adapterPath) &&
                (adapterPath.IndexOf("ROOT#DISPLAY#0000", StringComparison.OrdinalIgnoreCase) >= 0 ||
                 adapterPath.IndexOf("SUNSHINE", StringComparison.OrdinalIgnoreCase) >= 0))
                return true;

            // Exact EDID/monitor path prefixes used by Sunshine Virtual Display Driver
            if (!string.IsNullOrEmpty(devicePath) &&
                (devicePath.IndexOf("DISPLAY#SDD", StringComparison.OrdinalIgnoreCase) >= 0 ||
                 devicePath.IndexOf("DISPLAY#SUN", StringComparison.OrdinalIgnoreCase) >= 0 ||
                 devicePath.IndexOf("SUNSHINE", StringComparison.OrdinalIgnoreCase) >= 0))
                return true;

            // Friendly name fallback
            if (!string.IsNullOrEmpty(friendly) && friendly.IndexOf("Sunshine", StringComparison.OrdinalIgnoreCase) >= 0)
                return true;

            // Indirect display output fallback (after RDP/Remote exclusion above)
            if (tech == DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INDIRECT_WIRED ||
                tech == DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INDIRECT_VIRTUAL)
                return true;

            return false;
        }

        public static string DescribePaths(DISPLAYCONFIG_PATH_INFO[] paths, DISPLAYCONFIG_MODE_INFO_RAW[] modes) {
            var sb = new StringBuilder();
            sb.AppendFormat("ACTIVE_PATHS={0} MODES={1}", paths.Length, modes.Length);
            for (int i = 0; i < paths.Length; i++) {
                var p = paths[i];
                string friendly, dp, ap;
                uint tech;
                string gdi = GetTargetInfo(p, out friendly, out dp, out ap, out tech);
                int smi = GetSourceModeIndex(p);
                string res = "?";
                if (smi >= 0 && smi < modes.Length) {
                    res = string.Format("{0}x{1}@({2},{3})", modes[smi].srcWidth, modes[smi].srcHeight, modes[smi].srcPosX, modes[smi].srcPosY);
                }
                int curPct, recPct, minRel, curRel, maxRel, dpiErr;
                string dpiText = GetMonitorDpiPercent(p, out curPct, out recPct, out minRel, out curRel, out maxRel, out dpiErr)
                    ? string.Format("{0}%(rec={1}%)", curPct, recPct)
                    : ("err=" + dpiErr);
                bool isSun = IsSunshineVirtual(friendly, dp, ap, tech);
                sb.AppendFormat("{0}  [{1}] GDI={2} FRIENDLY=\"{3}\" TECH={4} SUNSHINE={5} MODE={6} DPI={7} ADAPTER={8} PATH={9}",
                    Environment.NewLine, i, gdi, friendly, tech, isSun, res, dpiText, ap, dp);
            }
            return sb.ToString();
        }
    }

    internal static class BackupStore {
        public static string BaseDir {
            get {
                string lad = Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData);
                if (string.IsNullOrEmpty(lad)) return @"C:\ProgramData\AmaterasuMultiSeat\logs";
                return Path.Combine(lad, "Amaterasu");
            }
        }

        public static string BackupPath { get { return Path.Combine(BaseDir, "console-display-backup.bin"); } }
        public static string LogPath    { get { return Path.Combine(BaseDir, "console-exclusive-display.log"); } }
        public static string ProbePath  { get { return Path.Combine(BaseDir, "console-exclusive-probe.txt"); } }

        public static void Log(string msg) {
            try {
                Directory.CreateDirectory(BaseDir);
                string line = string.Format("{0:yyyy-MM-dd HH:mm:ss.fff} {1}{2}", DateTime.Now, msg, Environment.NewLine);
                File.AppendAllText(LogPath, line, Encoding.UTF8);
            } catch { }
        }

        public static void Save(Ccd.DISPLAYCONFIG_PATH_INFO[] paths, Ccd.DISPLAYCONFIG_MODE_INFO_RAW[] modes) {
            Directory.CreateDirectory(BaseDir);
            using (var ms = new MemoryStream())
            using (var bw = new BinaryWriter(ms)) {
                bw.Write(0x41534443u); // "CDSA" magic
                bw.Write(1u);          // version
                bw.Write(paths.Length);
                bw.Write(modes.Length);
                WriteStructArray(bw, paths);
                WriteStructArray(bw, modes);
                string tmp = BackupPath + ".tmp";
                File.WriteAllBytes(tmp, ms.ToArray());
                if (File.Exists(BackupPath)) File.Replace(tmp, BackupPath, null);
                else File.Move(tmp, BackupPath);
            }
        }

        public static bool Load(out Ccd.DISPLAYCONFIG_PATH_INFO[] paths, out Ccd.DISPLAYCONFIG_MODE_INFO_RAW[] modes) {
            paths = null;
            modes = null;
            if (!File.Exists(BackupPath)) return false;
            try {
                byte[] raw = File.ReadAllBytes(BackupPath);
                using (var ms = new MemoryStream(raw))
                using (var br = new BinaryReader(ms)) {
                    if (br.ReadUInt32() != 0x41534443u) return false;
                    if (br.ReadUInt32() != 1u) return false;
                    int np = br.ReadInt32();
                    int nm = br.ReadInt32();
                    if (np <= 0 || np > 64 || nm < 0 || nm > 256) return false;
                    paths = ReadStructArray<Ccd.DISPLAYCONFIG_PATH_INFO>(br, np);
                    modes = ReadStructArray<Ccd.DISPLAYCONFIG_MODE_INFO_RAW>(br, nm);
                    return true;
                }
            } catch (Exception ex) {
                Log("Backup load error: " + ex.Message);
                return false;
            }
        }

        public static void Delete() {
            try { if (File.Exists(BackupPath)) File.Delete(BackupPath); } catch { }
        }

        static void WriteStructArray<T>(BinaryWriter bw, T[] arr) where T : struct {
            int sz = Marshal.SizeOf(typeof(T));
            byte[] buf = new byte[sz];
            GCHandle h = GCHandle.Alloc(buf, GCHandleType.Pinned);
            try {
                for (int i = 0; i < arr.Length; i++) {
                    Marshal.StructureToPtr(arr[i], h.AddrOfPinnedObject(), false);
                    bw.Write(buf, 0, sz);
                }
            } finally { h.Free(); }
        }

        static T[] ReadStructArray<T>(BinaryReader br, int count) where T : struct {
            int sz = Marshal.SizeOf(typeof(T));
            T[] arr = new T[count];
            for (int i = 0; i < count; i++) {
                byte[] buf = br.ReadBytes(sz);
                if (buf.Length != sz) throw new EndOfStreamException();
                GCHandle h = GCHandle.Alloc(buf, GCHandleType.Pinned);
                try {
                    arr[i] = (T)Marshal.PtrToStructure(h.AddrOfPinnedObject(), typeof(T));
                } finally { h.Free(); }
            }
            return arr;
        }
    }

    internal sealed class HotkeyWindow : Form {
        [DllImport("user32.dll", SetLastError = true)]
        static extern bool RegisterHotKey(IntPtr hWnd, int id, uint fsModifiers, uint vk);
        [DllImport("user32.dll")]
        static extern bool UnregisterHotKey(IntPtr hWnd, int id);

        const int HOTKEY_ID = 0x4544;
        const uint MOD_ALT = 0x1, MOD_CONTROL = 0x2, MOD_SHIFT = 0x4;
        const uint VK_R = 0x52;
        const int WM_HOTKEY = 0x0312;

        readonly Action onHotkey;

        public HotkeyWindow(Action onHotkey) {
            this.onHotkey = onHotkey;
            ShowInTaskbar = false;
            FormBorderStyle = FormBorderStyle.FixedToolWindow;
            StartPosition = FormStartPosition.Manual;
            Left = -32000;
            Top = -32000;
            Width = 1;
            Height = 1;
        }

        protected override bool ShowWithoutActivation { get { return true; } }

        protected override void OnHandleCreated(EventArgs e) {
            base.OnHandleCreated(e);
            if (!RegisterHotKey(Handle, HOTKEY_ID, MOD_CONTROL | MOD_ALT | MOD_SHIFT, VK_R)) {
                BackupStore.Log("WARN: RegisterHotKey(Ctrl+Alt+Shift+R) returned err=" + Marshal.GetLastWin32Error());
            }
        }

        protected override void OnHandleDestroyed(EventArgs e) {
            try { UnregisterHotKey(Handle, HOTKEY_ID); } catch { }
            base.OnHandleDestroyed(e);
        }

        protected override void WndProc(ref Message m) {
            if (m.Msg == WM_HOTKEY && m.WParam.ToInt32() == HOTKEY_ID) {
                BackupStore.Log("Recovery hotkey Ctrl+Alt+Shift+R pressed");
                if (onHotkey != null) onHotkey();
                return;
            }
            base.WndProc(ref m);
        }
    }

    internal static class Program {
        const string WatchMutexName = @"Local\AmaterasuConsoleExclusiveWatch";
        const string RestoreEventName = @"Local\AmaterasuConsoleExclusiveRestore";

        static int RestoreDisplays(string reason) {
            BackupStore.Log("Restoring physical display topology (" + reason + ")");
            Ccd.DISPLAYCONFIG_PATH_INFO[] savedPaths;
            Ccd.DISPLAYCONFIG_MODE_INFO_RAW[] savedModes;
            int rc = -1;

            if (BackupStore.Load(out savedPaths, out savedModes)) {
                rc = Ccd.SetDisplayConfig(
                    (uint)savedPaths.Length, savedPaths,
                    (uint)savedModes.Length, savedModes,
                    Ccd.SDC_APPLY | Ccd.SDC_USE_SUPPLIED_DISPLAY_CONFIG | Ccd.SDC_VIRTUAL_MODE_AWARE | Ccd.SDC_ALLOW_CHANGES);
                BackupStore.Log("SetDisplayConfig(restore backup) rc=" + rc + " paths=" + savedPaths.Length);
            } else {
                if (HasActivePhysicalDisplay()) {
                    BackupStore.Log("Physical display already active and backup already consumed; skipping fallback");
                    return 0;
                }
                BackupStore.Log("No valid backup file found; trying topology fallback");
            }

            if (rc != 0 || !HasActivePhysicalDisplay()) {
                int rExt = Ccd.SetDisplayConfig(0, null, 0, null, Ccd.SDC_APPLY | Ccd.SDC_TOPOLOGY_EXTEND);
                BackupStore.Log("Fallback SDC_TOPOLOGY_EXTEND rc=" + rExt);
                Thread.Sleep(400);
                if (!HasActivePhysicalDisplay()) {
                    int rInt = Ccd.SetDisplayConfig(0, null, 0, null, Ccd.SDC_APPLY | Ccd.SDC_TOPOLOGY_INTERNAL);
                    BackupStore.Log("Fallback SDC_TOPOLOGY_INTERNAL rc=" + rInt);
                }
            }

            bool physOk = HasActivePhysicalDisplay();
            BackupStore.Log("Restore verification: physicalDisplayActive=" + physOk);
            if (physOk) BackupStore.Delete();
            return physOk ? 0 : 1;
        }

        static bool HasActivePhysicalDisplay() {
            Ccd.DISPLAYCONFIG_PATH_INFO[] paths;
            Ccd.DISPLAYCONFIG_MODE_INFO_RAW[] modes;
            int err;
            if (!Ccd.QueryActive(out paths, out modes, out err)) return false;
            foreach (var p in paths) {
                string f, dp, ap;
                uint tech;
                Ccd.GetTargetInfo(p, out f, out dp, out ap, out tech);
                if (!Ccd.IsSunshineVirtual(f, dp, ap, tech)) return true;
            }
            return false;
        }

        static void ApplyVirtualDpi(Ccd.DISPLAYCONFIG_PATH_INFO path, int targetPercent, string context) {
            string detail;
            int rc = Ccd.SetMonitorDpiPercent(path, targetPercent, out detail);
            BackupStore.Log(string.Format("DPI ({0}, target={1}%): {2} (rc={3})", context, targetPercent, detail, rc));
        }

        static int RunScaleNow(int targetPercent) {
            Ccd.DISPLAYCONFIG_PATH_INFO[] paths;
            Ccd.DISPLAYCONFIG_MODE_INFO_RAW[] modes;
            int err;
            if (!Ccd.QueryActive(out paths, out modes, out err)) {
                string msg = "ERROR: QueryActive failed win32=" + err;
                BackupStore.Log("scale-now: " + msg);
                WriteProbeOutput(msg);
                return 3;
            }
            int idx = FindSunshinePathIndex(paths);
            if (idx < 0) {
                string msg = "ERROR: No active Sunshine Virtual Display found." + Environment.NewLine + Ccd.DescribePaths(paths, modes);
                BackupStore.Log("scale-now: " + msg);
                WriteProbeOutput(msg);
                return 4;
            }
            string detail;
            int rc = Ccd.SetMonitorDpiPercent(paths[idx], targetPercent, out detail);
            string outMsg = string.Format("SCALE_NOW target={0}% idx={1} rc={2} {3}", targetPercent, idx, rc, detail);
            BackupStore.Log(outMsg);
            WriteProbeOutput(outMsg + Environment.NewLine + Ccd.DescribePaths(paths, modes));
            return rc == 0 ? 0 : 5;
        }

        static int RunProbe() {
            var sb = new StringBuilder();
            int pathSz = Marshal.SizeOf(typeof(Ccd.DISPLAYCONFIG_PATH_INFO));
            int modeSz = Marshal.SizeOf(typeof(Ccd.DISPLAYCONFIG_MODE_INFO_RAW));
            int targetSz = Marshal.SizeOf(typeof(Ccd.DISPLAYCONFIG_TARGET_DEVICE_NAME));
            int srcSz = Marshal.SizeOf(typeof(Ccd.DISPLAYCONFIG_SOURCE_DEVICE_NAME));
            int adpSz = Marshal.SizeOf(typeof(Ccd.DISPLAYCONFIG_ADAPTER_NAME));
            int dpiGetSz = Marshal.SizeOf(typeof(Ccd.DISPLAYCONFIG_SOURCE_DPI_SCALE_GET));
            int dpiSetSz = Marshal.SizeOf(typeof(Ccd.DISPLAYCONFIG_SOURCE_DPI_SCALE_SET));
            sb.AppendFormat("STRUCT_SIZES: PATH={0} (expect 72) MODE={1} (expect 64) TARGET_NAME={2} (expect 420) SOURCE_NAME={3} (expect 84) ADAPTER_NAME={4} (expect 276) DPI_GET={5} (expect 32) DPI_SET={6} (expect 24){7}",
                pathSz, modeSz, targetSz, srcSz, adpSz, dpiGetSz, dpiSetSz, Environment.NewLine);

            if (pathSz != 72 || modeSz != 64 || targetSz != 420 || srcSz != 84 || adpSz != 276 || dpiGetSz != 32 || dpiSetSz != 24) {
                WriteProbeOutput(sb.ToString() + "ERROR: Struct size mismatch!");
                return 2;
            }

            Ccd.DISPLAYCONFIG_PATH_INFO[] paths;
            Ccd.DISPLAYCONFIG_MODE_INFO_RAW[] modes;
            int err;
            if (!Ccd.QueryActive(out paths, out modes, out err)) {
                WriteProbeOutput(sb.ToString() + "ERROR: QueryActive failed win32=" + err);
                return 3;
            }

            sb.AppendLine(Ccd.DescribePaths(paths, modes));
            WriteProbeOutput(sb.ToString());
            return 0;
        }

        static void WriteProbeOutput(string text) {
            try {
                Directory.CreateDirectory(BackupStore.BaseDir);
                File.WriteAllText(BackupStore.ProbePath, text, Encoding.UTF8);
            } catch { }
            try { Console.WriteLine(text); } catch { }
        }

        static int RunWatch() {
            bool created;
            using (var mutex = new Mutex(true, WatchMutexName, out created)) {
                if (!created) {
                    BackupStore.Log("Watcher already running; skipping duplicate --watch");
                    return 0;
                }
                bool evCreated;
                using (var restoreEv = new EventWaitHandle(false, EventResetMode.ManualReset, RestoreEventName, out evCreated)) {
                    restoreEv.Reset();
                    BackupStore.Log("Watcher v7 started; waiting up to 12s for Sunshine Virtual Display...");

                    Ccd.DISPLAYCONFIG_PATH_INFO[] paths = null;
                    Ccd.DISPLAYCONFIG_MODE_INFO_RAW[] modes = null;
                    int sunshineIdx = -1;
                    bool loggedFirst = false;
                    var sw = Stopwatch.StartNew();

                    while (sw.ElapsedMilliseconds < 12000) {
                        if (restoreEv.WaitOne(0)) {
                            BackupStore.Log("Restore event signaled before exclusive apply; exiting");
                            if (File.Exists(BackupStore.BackupPath)) RestoreDisplays("pre-apply restore event");
                            return 0;
                        }
                        int err;
                        if (Ccd.QueryActive(out paths, out modes, out err)) {
                            if (!loggedFirst) {
                                loggedFirst = true;
                                BackupStore.Log("Initial query: " + Ccd.DescribePaths(paths, modes));
                            }
                            sunshineIdx = FindSunshinePathIndex(paths);
                            if (sunshineIdx >= 0) {
                                BackupStore.Log("Sunshine Virtual Display detected at index " + sunshineIdx + ": " + Ccd.DescribePaths(paths, modes));
                                break;
                            }
                        } else if (!loggedFirst) {
                            loggedFirst = true;
                            BackupStore.Log("Initial QueryActive failed win32=" + err);
                        }
                        Thread.Sleep(250);
                    }

                    if (sunshineIdx < 0) {
                        if (paths != null && modes != null) {
                            BackupStore.Log("Timeout query: " + Ccd.DescribePaths(paths, modes));
                        }
                        BackupStore.Log("No Sunshine Virtual Display appeared within 12s; exiting");
                        return 0;
                    }

                    // If already the sole active display at (0,0), Amaterasu handled topology natively;
                    // still enforce the requested per-monitor DPI scale.
                    if (paths.Length == 1) {
                        int smiOnly = Ccd.GetSourceModeIndex(paths[0]);
                        if (smiOnly >= 0 && smiOnly < modes.Length && modes[smiOnly].srcPosX == 0 && modes[smiOnly].srcPosY == 0) {
                            ApplyVirtualDpi(paths[0], Ccd.DEFAULT_TARGET_DPI_PERCENT, "already-exclusive");
                            BackupStore.Log("Sunshine Virtual Display is already exclusive at (0,0); exiting cleanly");
                            return 0;
                        }
                    }

                    // Wait 500ms so Amaterasu finishes pinning capture on the newly created output
                    Thread.Sleep(500);
                    if (restoreEv.WaitOne(0)) {
                        BackupStore.Log("Restore event signaled during settle wait; exiting");
                        return 0;
                    }

                    int err2;
                    if (!Ccd.QueryActive(out paths, out modes, out err2)) {
                        BackupStore.Log("QueryActive failed after settle wait: " + err2);
                        return 1;
                    }
                    sunshineIdx = FindSunshinePathIndex(paths);
                    if (sunshineIdx < 0) {
                        BackupStore.Log("Sunshine Virtual Display disappeared during settle wait: " + Ccd.DescribePaths(paths, modes));
                        return 0;
                    }

                    if (!File.Exists(BackupStore.BackupPath)) {
                        BackupStore.Save(paths, modes);
                        BackupStore.Log("Saved pre-exclusive baseline (" + paths.Length + " paths, " + modes.Length + " modes)");
                    } else {
                        BackupStore.Log("Keeping existing pre-exclusive backup baseline");
                    }

                    // Match topology.rs::exclusive: keep original source/target/desktopImage mode indices
                    // intact (CCD ignores unreferenced modes) and move the selected source to (0,0).
                    var exPath = paths[sunshineIdx];
                    var exModes = (Ccd.DISPLAYCONFIG_MODE_INFO_RAW[])modes.Clone();
                    int smi = Ccd.GetSourceModeIndex(exPath);
                    if (smi >= 0 && smi < exModes.Length) {
                        exModes[smi].srcPosX = 0;
                        exModes[smi].srcPosY = 0;
                    } else {
                        BackupStore.Log("WARN: invalid source mode index smi=" + smi + " (modes=" + exModes.Length + ")");
                    }
                    var exPaths = new Ccd.DISPLAYCONFIG_PATH_INFO[] { exPath };

                    int setRc = Ccd.SetDisplayConfig(
                        1u, exPaths,
                        (uint)exModes.Length, exModes,
                        Ccd.SDC_APPLY | Ccd.SDC_USE_SUPPLIED_DISPLAY_CONFIG | Ccd.SDC_VIRTUAL_MODE_AWARE | Ccd.SDC_ALLOW_CHANGES);
                    BackupStore.Log("Applied exclusive Sunshine Virtual Display: SetDisplayConfig rc=" + setRc);
                    if (setRc != 0) {
                        RestoreDisplays("SetDisplayConfig failed rc=" + setRc);
                        return 1;
                    }

                    // Re-query active path after SetDisplayConfig and apply per-monitor DPI scaling.
                    Thread.Sleep(250);
                    Ccd.DISPLAYCONFIG_PATH_INFO[] postPaths;
                    Ccd.DISPLAYCONFIG_MODE_INFO_RAW[] postModes;
                    int postErr;
                    if (Ccd.QueryActive(out postPaths, out postModes, out postErr)) {
                        int postIdx = FindSunshinePathIndex(postPaths);
                        if (postIdx >= 0) {
                            ApplyVirtualDpi(postPaths[postIdx], Ccd.DEFAULT_TARGET_DPI_PERCENT, "post-exclusive");
                        }
                    } else {
                        ApplyVirtualDpi(exPath, Ccd.DEFAULT_TARGET_DPI_PERCENT, "post-exclusive-fallback");
                    }

                    // Enter low-CPU watchdog with Ctrl+Alt+Shift+R hotkey
                    int restoreDone = 0;
                    HotkeyWindow win = null;
                    Action doExit = () => {
                        if (Interlocked.Exchange(ref restoreDone, 1) == 0) {
                            RestoreDisplays("hotkey/watchdog trigger");
                        }
                        if (win != null && !win.IsDisposed && win.IsHandleCreated) {
                            try { win.BeginInvoke((MethodInvoker)(() => win.Close())); } catch { }
                        }
                    };

                    win = new HotkeyWindow(doExit);
                    var pollTimer = new System.Windows.Forms.Timer { Interval = 1000 };
                    pollTimer.Tick += (s, e) => {
                        if (restoreDone != 0) { pollTimer.Stop(); return; }
                        if (restoreEv.WaitOne(0)) {
                            pollTimer.Stop();
                            if (Interlocked.Exchange(ref restoreDone, 1) == 0) RestoreDisplays("restore event");
                            win.Close();
                            return;
                        }
                        Ccd.DISPLAYCONFIG_PATH_INFO[] curPaths;
                        Ccd.DISPLAYCONFIG_MODE_INFO_RAW[] curModes;
                        int qErr;
                        if (Ccd.QueryActive(out curPaths, out curModes, out qErr)) {
                            if (FindSunshinePathIndex(curPaths) < 0) {
                                pollTimer.Stop();
                                if (Interlocked.Exchange(ref restoreDone, 1) == 0) RestoreDisplays("Sunshine Virtual Display removed");
                                win.Close();
                            }
                        }
                    };
                    pollTimer.Start();
                    Application.Run(win);
                    pollTimer.Dispose();
                    win.Dispose();
                    return 0;
                }
            }
        }

        static int FindSunshinePathIndex(Ccd.DISPLAYCONFIG_PATH_INFO[] paths) {
            for (int i = 0; i < paths.Length; i++) {
                string f, dp, ap;
                uint tech;
                Ccd.GetTargetInfo(paths[i], out f, out dp, out ap, out tech);
                if (Ccd.IsSunshineVirtual(f, dp, ap, tech)) return i;
            }
            return -1;
        }

        [STAThread]
        static int Main(string[] args) {
            string mode = args.Length > 0 ? args[0].ToLowerInvariant() : "--probe";
            try {
                if (mode == "--probe") return RunProbe();
                if (mode == "--scale-now") {
                    int pct = Ccd.DEFAULT_TARGET_DPI_PERCENT;
                    if (args.Length > 1) {
                        int parsed;
                        if (int.TryParse(args[1], out parsed) && parsed >= 100 && parsed <= 500) pct = parsed;
                    }
                    return RunScaleNow(pct);
                }
                if (mode == "--apply") {
                    string exe = Process.GetCurrentProcess().MainModule.FileName;
                    Process.Start(new ProcessStartInfo {
                        FileName = exe,
                        Arguments = "--watch",
                        UseShellExecute = false,
                        CreateNoWindow = true,
                        WindowStyle = ProcessWindowStyle.Hidden
                    });
                    return 0;
                }
                if (mode == "--watch") return RunWatch();
                if (mode == "--restore") {
                    try {
                        using (var ev = EventWaitHandle.OpenExisting(RestoreEventName)) {
                            ev.Set();
                        }
                    } catch { }
                    // Wait up to 2s for the running watcher to release its mutex and finish a single clean restore.
                    var waitSw = Stopwatch.StartNew();
                    while (waitSw.ElapsedMilliseconds < 2000) {
                        bool watcherAlive = false;
                        try {
                            Mutex m;
                            if (Mutex.TryOpenExisting(WatchMutexName, out m)) {
                                m.Dispose();
                                watcherAlive = true;
                            }
                        } catch { }
                        if (!watcherAlive) break;
                        Thread.Sleep(100);
                    }
                    if (File.Exists(BackupStore.BackupPath)) {
                        return RestoreDisplays("explicit --restore");
                    }
                    return 0;
                }
                return 1;
            } catch (Exception ex) {
                BackupStore.Log("FATAL (" + mode + "): " + ex);
                return 99;
            }
        }
    }
}
