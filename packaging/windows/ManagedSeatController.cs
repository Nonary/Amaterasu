// Runs inside the interactive console from ManagedSeatController.ps1. The
// parent owns the anonymous stdin/stdout pipes and supplies one verified local
// account. No password is accepted on a command line or written to a log.
using System;
using System.Diagnostics;
using System.IO;
using System.IO.Pipes;
using System.Security.AccessControl;
using System.Security.Principal;
using System.Reflection;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;
using System.Windows.Forms;

namespace Amaterasu {
    public sealed class ManagedSeatController : AxHost {
        const uint Request = 0x31534D41;  // AMS1
        const uint Response = 0x32534D41; // AMS2
        const int MaxFrame = 512;
        const int WtsUserName = 5;
        const int WtsDomainName = 7;
        readonly System.Windows.Forms.Timer timer = new System.Windows.Forms.Timer();
        sealed class OffscreenForm : Form {
            // The local RDP control transports the other desktop. It must
            // never become the console's gamepad or keyboard focus target.
            protected override CreateParams CreateParams {
                get {
                    var cp = base.CreateParams;
                    cp.ExStyle |= 0x08000000; // WS_EX_NOACTIVATE
                    return cp;
                }
            }
            protected override bool ShowWithoutActivation { get { return true; } }
        }
        Form form;
        ParentPlayback playback;
        string user, domain;
        uint console, seat;
        bool answered, stopping;
        Stopwatch deadline;
        SecurityIdentifier owner;
        NamedPipeServerStream pipe;
        string worker, taskName;
        dynamic taskFolder;
        Stream input;
        bool connecting, hosted;
        uint workerId;
        Mutex reservation;

        string MappedPassword() {
            string file = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),
                "Amaterasu", "Multiseat", owner.Value + ".bin");
            var bytes = System.Security.Cryptography.ProtectedData.Unprotect(File.ReadAllBytes(file),
                Encoding.UTF8.GetBytes("Amaterasu.Multiseat." + owner.Value),
                System.Security.Cryptography.DataProtectionScope.CurrentUser);
            try {
                if (bytes.Length < 2 || bytes.Length > 512) throw new InvalidDataException();
                return new UnicodeEncoding(false, false, true).GetString(bytes);
            } finally { Array.Clear(bytes, 0, bytes.Length); }
        }


        [DllImport("kernel32.dll", SetLastError=true)]
        static extern bool GetNamedPipeClientProcessId(Microsoft.Win32.SafeHandles.SafePipeHandle pipe, out uint pid);

        // Explorer reads this setting during sign-in, before StartWorker.
        // Load only the verified player's profile, even on the first launch.
        // Never use the controller's HKCU or change machine-wide Xbox mode.
        void PrepareDesktop(string password) {
            try {
                using (var secret = new System.Security.SecureString()) {
                    foreach (char c in password) secret.AppendChar(c);
                    secret.MakeReadOnly();
                    var start = new ProcessStartInfo {
                        FileName = Path.Combine(Environment.SystemDirectory, "reg.exe"),
                        WorkingDirectory = Environment.SystemDirectory,
                        Arguments = @"add HKCU\Software\Microsoft\Windows\CurrentVersion\GamingConfiguration /v StartupToGamingHome /t REG_DWORD /d 0 /f",
                        Domain = domain, UserName = user, Password = secret,
                        LoadUserProfile = true, UseShellExecute = false, CreateNoWindow = true,
                        // stdout belongs exclusively to the controller protocol.
                        RedirectStandardOutput = true, RedirectStandardError = true,
                        RedirectStandardInput = true
                    };
                    using (var setup = Process.Start(start)) {
                        setup.StandardInput.Close();
                        if (setup.WaitForExit(5000) && setup.ExitCode == 0) return;
                    }
                }
            } catch (System.ComponentModel.Win32Exception) { }
              catch (InvalidOperationException) { }
              catch (IOException) { }
            Console.Error.WriteLine("Windows could not set desktop startup for the managed player. The session may open in Xbox mode.");
        }

        // The scheduler selects the interactive token for this SID and WTS
        // session. Never run the worker elevated or give it console credentials.
        void StartWorker() {
            string name = "AmaterasuSeat-" + Guid.NewGuid().ToString("N");
            var acl = new PipeSecurity();
            acl.SetAccessRuleProtection(true, false);
            acl.AddAccessRule(new PipeAccessRule(owner, PipeAccessRights.ReadWrite, AccessControlType.Allow));
            acl.AddAccessRule(new PipeAccessRule(WindowsIdentity.GetCurrent().User,
                PipeAccessRights.FullControl, AccessControlType.Allow));
            pipe = new NamedPipeServerStream(name, PipeDirection.InOut, 1, PipeTransmissionMode.Byte,
                PipeOptions.Asynchronous, 4096, 4096, acl);
            dynamic service = Activator.CreateInstance(Type.GetTypeFromProgID("Schedule.Service"));
            service.Connect();
            taskFolder = service.GetFolder(@"\");
            dynamic task = service.NewTask(0);
            // The console user has no session of its own to schedule into. A
            // SYSTEM helper creates that logon on this desktop, then exits.
            string principal = hosted ? "S-1-5-18" : owner.Value;
            int logon = hosted ? 5 : 3;
            task.Principal.UserId = principal;
            task.Principal.LogonType = logon;
            task.Principal.RunLevel = 0;
            task.Settings.ExecutionTimeLimit = "PT0S";
            task.Settings.StopIfGoingOnBatteries = false;
            task.Settings.DisallowStartIfOnBatteries = false;
            dynamic action = task.Actions.Create(0);
            // Task Scheduler's Hidden flag only hides the task listing. Launch
            // the console binary without a console, preserving the worker PID
            // and executable checks on the pipe below.
            action.Path = Path.Combine(Path.GetDirectoryName(worker), "amaterasu-seat.exe");
            action.WorkingDirectory = Path.GetDirectoryName(worker);
            bool nativePad = Environment.GetEnvironmentVariable("VIBESHINE_MANAGED_VHF") == "1";
            action.Arguments = hosted
                ? "managed-logon task " + seat + " " + name + " " + Process.GetCurrentProcess().Id + (nativePad ? " vhf" : " private")
                : (nativePad ? "managed-worker-vhf " : "managed-worker ") + name + " " + seat + " \"" + user +
                "\" " + Process.GetCurrentProcess().Id;
            dynamic registered = taskFolder.RegisterTaskDefinition(name, task, 2, principal, null, logon, null);
            taskName = name;
            if (hosted) registered.Run(null); else registered.RunEx(null, 4, (int)seat, null);
            var channel = pipe;
            ThreadPool.QueueUserWorkItem(_ => {
                try {
                    channel.WaitForConnection();
                    uint pid;
                    if (!GetNamedPipeClientProcessId(channel.SafePipeHandle, out pid)) throw new IOException();
                    using (var process = Process.GetProcessById(checked((int)pid))) {
                        if (process.SessionId != seat || !String.Equals(process.MainModule.FileName,
                            worker, StringComparison.OrdinalIgnoreCase)) throw new IOException();
                    }
                    workerId = pid;
                    BeginInvoke((MethodInvoker)delegate {
                        if (stopping || MatchingSeat() != seat) { Stop(); return; }
                        try {
                            Reply(true, seat, 0);
                            RemoveTask();
                            ThreadPool.QueueUserWorkItem(o => Pump(channel, Console.OpenStandardOutput()));
                            ThreadPool.QueueUserWorkItem(o => Pump(input, channel));
                        } catch { Stop(); }
                    });
                } catch { RequestStop(); }
            });
        }
        // Zero while the one-shot helper is pending, running or successful.
        int HelperFailure() {
            try {
                dynamic state = taskFolder.GetTask(taskName);
                int result = state.LastTaskResult;
                // 267009 is still running and 267011 has not run yet.
                return state.State == 4 || result == 267009 || result == 267011 ? 0 : result;
            } catch (COMException) { return 0; }
        }
        void Pump(Stream source, Stream dest) {
            try { source.CopyTo(dest, 4096); } catch (IOException) { }
            catch (ObjectDisposedException) { }
            finally { RequestStop(); }
        }
        void RequestStop() {
            try { if (!IsDisposed && IsHandleCreated) BeginInvoke((MethodInvoker)Stop); }
            catch (InvalidOperationException) { }
        }
        void RemoveTask() {
            if (taskName == null) return;
            try { taskFolder.DeleteTask(taskName, 0); taskName = null; }
            catch { Console.Error.WriteLine("Managed seat worker registration cleanup failed"); }
        }

        [StructLayout(LayoutKind.Sequential)]
        struct SessionInfo { public uint Id; public IntPtr Station; public int State; }
        [DllImport("kernel32.dll")]
        static extern uint WTSGetActiveConsoleSessionId();
        [DllImport("wtsapi32.dll")]
        static extern bool WTSEnumerateSessionsW(IntPtr server, uint reserved, uint version,
                                                 out IntPtr rows, out uint count);
        [DllImport("wtsapi32.dll")]
        static extern bool WTSQuerySessionInformationW(IntPtr server, uint id, int kind,
                                                       out IntPtr value, out uint bytes);
        [DllImport("wtsapi32.dll")]
        static extern void WTSFreeMemory(IntPtr value);
        [DllImport("wtsapi32.dll", SetLastError=true)]
        static extern bool WTSLogoffSession(IntPtr server, uint id, bool wait);

        public ManagedSeatController() : base("A0C63C30-F08D-4AB4-907C-34905D770C7D") {
            timer.Interval = 250;
            timer.Tick += CheckSession;
        }

        static object Member(object obj, string name, BindingFlags flags, params object[] args) {
            return obj.GetType().InvokeMember(name, flags, null, obj, args);
        }
        static byte[] Exact(Stream stream, int count) {
            var bytes = new byte[count];
            for (int n = 0; n < count;) {
                int read = stream.Read(bytes, n, count - n);
                if (read <= 0) throw new EndOfStreamException();
                n += read;
            }
            return bytes;
        }
        static string Field(BinaryReader reader) {
            int count = reader.ReadUInt16();
            if (count < 1 || count > 128) throw new InvalidDataException();
            var bytes = reader.ReadBytes(count);
            if (bytes.Length != count) throw new EndOfStreamException();
            try { return new UTF8Encoding(false, true).GetString(bytes); }
            finally { Array.Clear(bytes, 0, bytes.Length); }
        }
        static string WtsString(uint id, int kind) {
            IntPtr value;
            uint bytes;
            if (!WTSQuerySessionInformationW(IntPtr.Zero, id, kind, out value, out bytes))
                return null;
            try { return Marshal.PtrToStringUni(value); }
            finally { WTSFreeMemory(value); }
        }
        uint MatchingSeat() {
            IntPtr rows;
            uint count;
            if (!WTSEnumerateSessionsW(IntPtr.Zero, 0, 1, out rows, out count)) return 0;
            try {
                int size = Marshal.SizeOf(typeof(SessionInfo));
                uint found = 0;
                for (uint i = 0; i < count; ++i) {
                    var row = (SessionInfo)Marshal.PtrToStructure(
                        IntPtr.Add(rows, checked((int)i * size)), typeof(SessionInfo));
                    if (row.Id == 0 || row.Id == console || row.State != 0) continue;
                    if (!String.Equals(WtsString(row.Id, WtsUserName), user,
                                       StringComparison.OrdinalIgnoreCase) ||
                        !String.Equals(WtsString(row.Id, WtsDomainName), domain,
                                       StringComparison.OrdinalIgnoreCase)) continue;
                    if (found != 0) return 0; // never claim an ambiguous desktop
                    found = row.Id;
                }
                return found;
            } finally { WTSFreeMemory(rows); }
        }
        bool ExistingSeat() {
            IntPtr rows;
            uint count;
            // An unknown inventory is not authority to claim a later seat.
            if (!WTSEnumerateSessionsW(IntPtr.Zero, 0, 1, out rows, out count)) return true;
            try {
                int size = Marshal.SizeOf(typeof(SessionInfo));
                for (uint i = 0; i < count; ++i) {
                    var row = (SessionInfo)Marshal.PtrToStructure(
                        IntPtr.Add(rows, checked((int)i * size)), typeof(SessionInfo));
                    if (row.Id == 0) continue;
                    if (String.Equals(WtsString(row.Id, WtsUserName), user,
                                      StringComparison.OrdinalIgnoreCase) &&
                        String.Equals(WtsString(row.Id, WtsDomainName), domain,
                                      StringComparison.OrdinalIgnoreCase)) return true;
                }
                return false;
            } finally { WTSFreeMemory(rows); }
        }
        void Reply(bool ready, uint id, byte reason) {
            if (answered) return;
            answered = true;
            var output = Console.OpenStandardOutput();
            var bytes = new byte[15];
            Array.Copy(BitConverter.GetBytes(Response), 0, bytes, 0, 4);
            bytes[4] = 2; // protocol version
            bytes[5] = ready ? (byte)1 : (byte)0;
            Array.Copy(BitConverter.GetBytes(id), 0, bytes, 6, 4);
            bytes[10] = reason;
            Array.Copy(BitConverter.GetBytes(workerId), 0, bytes, 11, 4);
            output.Write(bytes, 0, bytes.Length);
            output.Flush();
        }
        bool OwnsSeat() {
            if (seat == 0 || seat == console || seat == WTSGetActiveConsoleSessionId() ||
                !String.Equals(WtsString(seat, WtsUserName), user, StringComparison.OrdinalIgnoreCase) ||
                !String.Equals(WtsString(seat, WtsDomainName), domain, StringComparison.OrdinalIgnoreCase))
                return false;
            try {
                return owner.Equals(new NTAccount(domain, user).Translate(typeof(SecurityIdentifier)));
            } catch (IdentityNotMappedException) { return false; }
              catch (System.ComponentModel.Win32Exception) { return false; }
        }
        void Stop() {
            if (stopping) return;
            stopping = true;
            timer.Stop();
            if (pipe != null) pipe.Dispose();
            RemoveTask();
            if (OwnsSeat() && !WTSLogoffSession(IntPtr.Zero, seat, false))
                Console.Error.WriteLine("The managed desktop did not accept the logoff request.");
            try {
                var client = GetOcx();
                if (client != null) Member(client, "Disconnect", BindingFlags.InvokeMethod);
            } catch { }
            if (form != null && !form.IsDisposed) form.Close();
        }
        void CheckSession(object sender, EventArgs e) {
            try { playback.Check(); }
            catch { Stop(); return; }
            uint active;
            try { active = MatchingSeat(); }
            catch (System.ComponentModel.Win32Exception) { Stop(); return; }
            if (console != WTSGetActiveConsoleSessionId()) { Stop(); return; }
            if (!answered && !connecting && active != 0 &&
                Convert.ToInt32(Member(GetOcx(), "Connected", BindingFlags.GetProperty)) == 1) {
                seat = active;
                connecting = true;
                try { StartWorker(); }
                catch { Reply(false, 0, 4); Stop(); }
                return;
            }
            if (seat != 0 && active != seat) { Stop(); return; }
            if (hosted && !answered && taskName != null) {
                int step = HelperFailure();
                if (step != 0) {
                    Console.Error.WriteLine("The console user's desktop logon stopped at step {0}. No alternate account was used.", step);
                    Reply(false, 0, 5);
                    Stop();
                    return;
                }
            }
            if (!answered && deadline.Elapsed > TimeSpan.FromSeconds(45)) {
                Reply(false, 0, 1);
                Stop();
            }
        }
        void Connect(byte[] frame) {
            string password = null;
            try {
                using (var memory = new MemoryStream(frame, false))
                using (var reader = new BinaryReader(memory, Encoding.UTF8, true)) {
                    if (reader.ReadUInt32() != Request)
                        throw new InvalidDataException();
                    if (reader.ReadByte() != 3) throw new InvalidDataException();
                    byte mode = reader.ReadByte();
                    if (mode > 2) throw new InvalidDataException();
                    hosted = mode == 0;
                    user = Field(reader);
                    domain = Field(reader);
                    if (mode != 1) password = Field(reader);
                    ushort width = reader.ReadUInt16(), height = reader.ReadUInt16();
                    var sid = reader.ReadBytes(72);
                    if (sid.Length != 72) throw new InvalidDataException();
                    owner = new SecurityIdentifier(sid, 4);
                    if (owner.BinaryLength != BitConverter.ToInt32(sid, 0) ||
                        !String.Equals(domain, Environment.MachineName, StringComparison.OrdinalIgnoreCase) ||
                        (mode != 1 && !(user.StartsWith("svc-amaterasu-") || user.StartsWith("svc-ama-"))) ||
                        owner.Equals(WindowsIdentity.GetCurrent().User) ||
                        !owner.Equals(new NTAccount(domain, user).Translate(typeof(SecurityIdentifier))) ||
                        !File.Exists(worker) || !File.Exists(Path.Combine(Path.GetDirectoryName(worker), "amaterasu-seat.exe"))) throw new InvalidDataException();
                    if (memory.Position != memory.Length || width < 640 || height < 480 ||
                        user.Length > 20 || user.Contains("\"") || domain.Length > 64 ||
                        user.IndexOf('\0') >= 0 || domain.IndexOf('\0') >= 0 ||
                        (mode != 1 && (password.Length < 32 || password.IndexOf('\0') >= 0)))
                        throw new InvalidDataException();
                    bool created;
                    reservation = new Mutex(false, @"Local\Amaterasu-Desktop-" + owner.Value, out created);
                    if (!created || ExistingSeat()) throw new InvalidOperationException();
                    if (mode == 1) {
                        password = MappedPassword();
                        if (String.IsNullOrEmpty(password) || password.IndexOf('\0') >= 0) throw new InvalidDataException();
                    } else PrepareDesktop(password);
                    object client = GetOcx();
                    Member(client, "Server", BindingFlags.SetProperty, "localhost");
                    Member(client, "UserName", BindingFlags.SetProperty, user);
                    Member(client, "Domain", BindingFlags.SetProperty, domain);
                    Member(client, "DesktopWidth", BindingFlags.SetProperty, (int)width);
                    Member(client, "DesktopHeight", BindingFlags.SetProperty, (int)height);
                    Member(client, "ColorDepth", BindingFlags.SetProperty, 32);
                    object advanced = Member(client, "AdvancedSettings7", BindingFlags.GetProperty);
                    if (Environment.GetEnvironmentVariable("VIBESHINE_MULTIUSER_REMOTE_IDD") == "1")
                        Member(advanced, "RDPPort", BindingFlags.SetProperty, 3397);
                    Member(advanced, "EnableCredSspSupport", BindingFlags.SetProperty, true);
                    Member(advanced, "ClearTextPassword", BindingFlags.SetProperty, password);
                    // The only destination is this machine's loopback listener.
                    // Home's generated RDP certificate is not trusted by the
                    // offscreen ActiveX control. NLA still verifies the account.
                    Member(advanced, "AuthenticationLevel", BindingFlags.SetProperty, 0);
                    Member(advanced, "NegotiateSecurityLayer", BindingFlags.SetProperty, true);
                    Member(advanced, "AudioRedirectionMode", BindingFlags.SetProperty, 0);
                    foreach (string key in new string[] {"RedirectDrives", "RedirectPrinters",
                        "RedirectPorts", "RedirectSmartCards", "RedirectClipboard",
                        "RedirectDevices", "RedirectPOSDevices", "AudioCaptureRedirectionMode",
                        "EnableAutoReconnect", "GrabFocusOnConnect"}) {
                        try { Member(advanced, key, BindingFlags.SetProperty, false); }
                        catch (MissingMethodException) { }
                        catch (COMException) { }
                    }
                    ChildSignIn.RequireAutomatic(client, reason => {
                        if (!answered) {
                            Console.Error.WriteLine("Windows desktop sign-in failed (RDP {0}). No alternate account was used.", reason);
                            Reply(false, 0, 2);
                        }
                        Stop();
                    });
                    playback = new ParentPlayback();
                    playback.Check();
                    Member(client, "Connect", BindingFlags.InvokeMethod);
                }
            } finally { password = null; Array.Clear(frame, 0, frame.Length); }
        }
        public static int Run(string executable) {
            if (Thread.CurrentThread.GetApartmentState() != ApartmentState.STA ||
                !Console.IsInputRedirected || !Console.IsOutputRedirected) return 2;
            uint console = WTSGetActiveConsoleSessionId();
            if (console == 0 || console == UInt32.MaxValue ||
                Process.GetCurrentProcess().SessionId != console) return 3;
            var input = Console.OpenStandardInput();
            var header = Exact(input, 2);
            int size = BitConverter.ToUInt16(header, 0);
            if (size < 16 || size > MaxFrame) return 4;
            var frame = Exact(input, size);
            var form = new OffscreenForm { ShowInTaskbar = false, FormBorderStyle = FormBorderStyle.FixedToolWindow,
                StartPosition = FormStartPosition.Manual, Left = -32000, Top = -32000,
                Width = 64, Height = 64 };
            var controller = new ManagedSeatController { Dock = DockStyle.Fill,
                console = console, form = form, worker = executable, input = input, deadline = Stopwatch.StartNew() };
            form.Controls.Add(controller);
            form.Shown += (sender, e) => {
                try {
                    controller.CreateControl();
                    controller.Connect(frame);
                    controller.timer.Start();
                } catch {
                    Array.Clear(frame, 0, frame.Length);
                    controller.Reply(false, 0, 3);
                    controller.Stop();
                }
            };
            form.FormClosed += (sender, e) => controller.Stop();
            try { Application.Run(form); }
            finally {
                controller.Stop();
                form.Dispose();
                if (controller.playback != null) controller.playback.Dispose();
                var wait = Stopwatch.StartNew();
                while (wait.ElapsedMilliseconds < 5000 && controller.OwnsSeat()) Thread.Sleep(100);
                if (controller.reservation != null) controller.reservation.Dispose();
                if (controller.OwnsSeat()) Console.Error.WriteLine("Managed desktop logoff is still pending.");
            }
            return 0;
        }
    }
}
