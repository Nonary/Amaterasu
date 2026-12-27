// The only connection allowed here is the current user's Windows child
// desktop. Windows supplies the sign-in. No local policy or accounts change.
using System;
using System.ComponentModel;
using System.Reflection;
using System.Runtime.InteropServices;
using System.Windows.Forms;

namespace Amaterasu {
    [ComImport, Guid("302D8188-0052-4807-806A-362B628F9AC5")]
    [InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
    interface ExtendedSettings {
        void Put([MarshalAs(UnmanagedType.BStr)] string name,
                 [In, MarshalAs(UnmanagedType.Struct)] ref object value);
        [return: MarshalAs(UnmanagedType.Struct)]
        object Get([MarshalAs(UnmanagedType.BStr)] string name);
    }

    // The RDP ActiveX control renders the child's Remote Audio into this
    // launcher's default WASAPI session. Silence only that process-local
    // playback before connecting. Never touch endpoint or system volume.
    [ComImport, Guid("BCDE0395-E52F-467C-8E3D-C4579291692E")]
    class RenderDevices {}
    [ComImport, Guid("A95664D2-9614-4F35-A746-DE8DB63617E6"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
    interface IRenderDevices {
        void EnumAudioEndpoints(int flow, uint state, out IntPtr devices);
        void GetDefaultAudioEndpoint(int flow, int role, out IRenderDevice device);
    }
    [ComImport, Guid("D666063F-1587-4E43-81F1-B948E807363F"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
    interface IRenderDevice {
        void Activate(ref Guid iid, uint context, IntPtr parameters, [MarshalAs(UnmanagedType.IUnknown)] out object manager);
        void OpenPropertyStore(uint mode, out IntPtr store);
        void GetId([MarshalAs(UnmanagedType.LPWStr)] out string id);
    }
    [ComImport, Guid("BFA971F1-4D5E-40BB-935E-967039BFBEE4"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
    interface ISessionManager {
        void GetAudioSessionControl(ref Guid id, uint flags, out IntPtr control);
        void GetSimpleAudioVolume(ref Guid id, uint flags, out ISessionVolume volume);
    }
    [ComImport, Guid("87CE5498-68D6-44E5-9215-6DA47EF883D8"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
    interface ISessionVolume {
        void SetMasterVolume(float level, IntPtr context);
        void GetMasterVolume(out float level);
        void SetMute([MarshalAs(UnmanagedType.Bool)] bool mute, IntPtr context);
        void GetMute([MarshalAs(UnmanagedType.Bool)] out bool mute);
    }

    sealed class ParentPlayback : IDisposable {
        readonly IRenderDevices devices = (IRenderDevices)new RenderDevices();
        readonly ISessionVolume volume;
        readonly string endpoint;
        bool restore;

        public ParentPlayback() {
            IRenderDevice device;
            devices.GetDefaultAudioEndpoint(0, 0, out device);
            device.GetId(out endpoint);
            object manager;
            Guid iid = typeof(ISessionManager).GUID;
            device.Activate(ref iid, 23, IntPtr.Zero, out manager);
            // GUID_NULL with flags=0 selects only the caller's default
            // session. Do not request a cross-process session.
            Guid session = Guid.Empty;
            ((ISessionManager)manager).GetSimpleAudioVolume(ref session, 0, out volume);
            bool muted;
            volume.GetMute(out muted);
            if (!muted) {
                volume.SetMute(true, IntPtr.Zero);
                restore = true;
            }
        }

        public void Check() {
            bool muted;
            volume.GetMute(out muted);
            if (!muted) {
                restore = false;
                throw new InvalidOperationException("The child desktop playback was unmuted on the console.");
            }
            IRenderDevice current;
            devices.GetDefaultAudioEndpoint(0, 0, out current);
            string id;
            current.GetId(out id);
            if (id != endpoint) throw new InvalidOperationException("The console playback device changed.");
        }

        public void Dispose() {
            if (!restore) return;
            restore = false;
            bool muted;
            volume.GetMute(out muted);
            if (muted) volume.SetMute(false, IntPtr.Zero);
        }
    }

#if !POWERSHELL_CORE
    // IMsRdpClientNonScriptable5 is not available via IDispatch. Import the
    // installed system type library in memory, without registering or writing it.
    // Windows PowerShell 5.1 provides the .NET Framework type library importer.
    sealed class ChildSignIn : ITypeLibImporterNotifySink {
        [DllImport("oleaut32.dll", CharSet=CharSet.Unicode, PreserveSig=false)]
        static extern void LoadTypeLibEx(string file, int registration,
            out System.Runtime.InteropServices.ComTypes.ITypeLib library);

        public void ReportEvent(ImporterEventKind kind, int code, string message) {}
        public Assembly ResolveRef(object library) { return null; }

        public static void RequireAutomatic(object client, Action<int> disconnected) {
            System.Runtime.InteropServices.ComTypes.ITypeLib library;
            const int NoRegistration = 2;
            LoadTypeLibEx(System.IO.Path.Combine(Environment.SystemDirectory, "mstscax.dll"),
                NoRegistration, out library);
            try {
                var types = new TypeLibConverter().ConvertTypeLibToAssembly(library,
                    "AmaterasuMstsc.dll", TypeLibImporterFlags.None, new ChildSignIn(),
                    null, null, null, null);
                var type = types.GetType("AmaterasuMstsc.IMsRdpClientNonScriptable5", true);
                var prompt = type.GetProperty("AllowPromptingForCredentials");
                if (prompt == null || prompt.PropertyType != typeof(bool))
                    throw new NotSupportedException("This RDP client cannot disable credential prompts.");
                prompt.SetValue(client, false, null);
                if ((bool)prompt.GetValue(client, null))
                    throw new InvalidOperationException("Windows did not disable credential prompts.");

                var events = types.GetType("AmaterasuMstsc.IMsTscAxEvents", true);
                var method = events.GetMethod("OnDisconnected");
                int dispatch = method.GetCustomAttribute<DispIdAttribute>().Value;
                ComEventsHelper.Combine(client, events.GUID, dispatch, disconnected);
            } finally { Marshal.ReleaseComObject(library); }
        }
    }

#endif
    public sealed class ChildDesktop : AxHost {
        public int DisconnectReason { get; private set; }
        ParentPlayback playback;
        [DllImport("wtsapi32.dll", SetLastError=true)]
        static extern bool WTSIsChildSessionsEnabled(out bool enabled);
        [DllImport("wtsapi32.dll", SetLastError=true)]
        static extern bool WTSGetChildSessionId(out uint id);
        [DllImport("kernel32.dll")]
        public static extern uint WTSGetActiveConsoleSessionId();

        public static uint ChildId() {
            uint id;
            if (!WTSGetChildSessionId(out id)) {
                int error = Marshal.GetLastWin32Error();
                // Windows 11 also returns ERROR_NOT_FOUND with the no-child
                // sentinel before the first connection. Fail closed otherwise.
                if (error == 1168 && id == UInt32.MaxValue) return id;
                throw new Win32Exception(error);
            }
            return id;
        }

        public static void Preflight() {
            bool enabled;
            if (!WTSIsChildSessionsEnabled(out enabled)) throw new Win32Exception();
            if (!enabled) throw new InvalidOperationException(
                "Child sessions are disabled. Enable them through your administrator and sign in again.");
            if (ChildId() != UInt32.MaxValue) throw new InvalidOperationException(
                "A child desktop already exists. Use that desktop directly or sign out of it first.");
        }

        public ChildDesktop() : base("8B918B82-7985-4C24-89DF-C33AD2BBFBCD") {}

        static object Invoke(object target, string key, BindingFlags flags, params object[] args) {
            return target.GetType().InvokeMember(key, flags, null, target, args);
        }

        public void OpenDesktop(int width, int height) {
            OpenDesktop(width, height, false);
        }

        public void OpenDesktop(int width, int height, bool automaticOnly) {
            Preflight();
            object client = GetOcx();
            Invoke(client, "Server", BindingFlags.SetProperty, "localhost");
            var settings = (ExtendedSettings)client;
            object yes = true;
            settings.Put("ConnectToChildSession", ref yes);
            Invoke(client, "DesktopWidth", BindingFlags.SetProperty, width);
            Invoke(client, "DesktopHeight", BindingFlags.SetProperty, height);
            Invoke(client, "ColorDepth", BindingFlags.SetProperty, 32);
            object advanced = Invoke(client, "AdvancedSettings8", BindingFlags.GetProperty);
            Invoke(advanced, "EnableCredSspSupport", BindingFlags.SetProperty, true);
            foreach (var name in new string[] { "RedirectDrives", "RedirectPrinters",
                    "RedirectPorts", "RedirectSmartCards", "RedirectClipboard",
                    "RedirectDevices", "RedirectPOSDevices", "AudioCaptureRedirectionMode",
                    "EnableAutoReconnect" }) {
                Invoke(advanced, name, BindingFlags.SetProperty, false);
            }
            if (!Convert.ToBoolean(settings.Get("ConnectToChildSession")))
                throw new InvalidOperationException("Windows did not confirm local child mode.");
            if (automaticOnly) {
#if POWERSHELL_CORE
                throw new NotSupportedException("Automatic-only mode requires Windows PowerShell 5.1.");
#else
                ChildSignIn.RequireAutomatic(client, reason => DisconnectReason = reason);
#endif
            }
            playback = new ParentPlayback();
            playback.Check();
            Invoke(client, "Connect", BindingFlags.InvokeMethod);
        }

        public int ConnectionState() {
            if (playback != null) playback.Check();
            return Convert.ToInt32(Invoke(GetOcx(), "Connected", BindingFlags.GetProperty));
        }

        public void CloseDesktop() {
            if (Convert.ToInt32(Invoke(GetOcx(), "Connected", BindingFlags.GetProperty)) != 0)
                Invoke(GetOcx(), "Disconnect", BindingFlags.InvokeMethod);
        }

        protected override void Dispose(bool disposing) {
            try {
                base.Dispose(disposing);
            } finally {
                if (disposing && playback != null) {
                    playback.Dispose();
                    playback = null;
                }
            }
        }
    }
}
