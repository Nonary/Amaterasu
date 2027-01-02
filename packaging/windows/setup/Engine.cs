using Microsoft.Win32;
using System;
using System.Collections.Generic;
using System.ComponentModel;
using System.Diagnostics;
using System.IO;
using System.Linq;
using System.Reflection;
using System.Runtime.InteropServices;
using System.Security.Cryptography;
using System.Security.Principal;
using System.Text;
using System.Threading;
using System.Threading.Tasks;

namespace StreamSetup {
    internal enum Operation { Install, Upgrade, Repair, Uninstall, Verify, Extract }
    internal enum Status { Success, RestartRequired, Attention, Failed, RolledBack, Cancelled }
    internal enum ComponentState { None, Ready, Retained, Unavailable }
    internal sealed class Step {
        internal readonly string Label;
        internal readonly int Percent;
        internal readonly bool CanCancel;
        internal Step(string label, int percent = -1, bool canCancel = true) {
            Label = label;
            Percent = percent;
            CanCancel = canCancel;
        }
    }

    internal sealed class Result {
        public string ProductName => Product.DisplayName;
        public string Version => Product.Version;
        public string PackageVersion => Product.PackageVersion;
        public string PayloadSHA256 => Product.Hash;
        public string OperationName => Action.ToString();
        public string State => Status.ToString();
        public string OptionalComponent => Component.ToString();
        public int ExitCode;
        public bool RestartRequired;
        public string VirtualDisplay = "NotRequested", UsbIp = "NotRequested";
        public string Diagnostic = "";
        public string Notice = "";
        public string Log = "";
        internal Status Status;
        internal Operation Action;
        internal ComponentState Component;
        internal bool Succeeded => Status == Status.Success || Status == Status.RestartRequired || Status == Status.Attention;

        internal static Result Resolve(Operation action, int code, string error = null, string warning = null,
            bool restored = false, ComponentState component = ComponentState.None, string note = null) {
            var result = new Result {
                Action = action, Component = component, ExitCode = code,
                RestartRequired = code == 3010 || code == 1641,
                Diagnostic = error ?? "", Notice = Join(note, warning)
            };
            // A retained optional component and a zero child exit code do not
            // cancel out a real repair diagnostic. Keep the original reason.
            bool reportedError = !string.IsNullOrWhiteSpace(error);
            if (reportedError && (code == 0 || result.RestartRequired)) result.ExitCode = 1603;
            if (result.ExitCode != 0 && result.ExitCode != 3010 && result.ExitCode != 1641) {
                result.Status = restored ? Status.RolledBack :
                    ((code == 1602 || code == 1223) && !reportedError ? Status.Cancelled : Status.Failed);
                if (!reportedError) result.Diagnostic = Explain(code);
            } else if (result.RestartRequired) {
                result.Status = Status.RestartRequired;
            } else if (component == ComponentState.Unavailable || !string.IsNullOrEmpty(warning)) {
                result.Status = Status.Attention;
            } else result.Status = Status.Success;
            return result;
        }
        internal static string Join(string first, string second) =>
            string.Join(Environment.NewLine, new[] { first, second }.Where(s => !string.IsNullOrWhiteSpace(s)));
        internal static string Explain(int code) {
            switch (code) {
                case 740: return "Run silent setup from an administrator terminal, or open Setup normally.";
                case 112: return "Free up space on the Windows drive and try again.";
                case 1618: return "Another installation is in progress. Wait for it to finish and try again.";
                case 1602: case 1223: return "Setup was cancelled. You can try again when ready.";
                case 1605: return "This version is not installed. Check Installed apps in Windows Settings.";
                case 1638: return "Use Setup for the installed version or a newer release.";
                case 1603: return "Windows Installer could not finish. Review the setup log, then try again.";
                default: return new Win32Exception(code).Message;
            }
        }
    }

    internal sealed class Installed {
        internal string Code, Package, Hash;
        internal string Root = Plan.DefaultRoot;
        internal Version Version;
        internal bool Desktop, Lan, Drivers, Discovery;
        internal string ServiceOwner;
        internal bool AlwaysOn => ServiceOwner != null;
        internal Installed WithoutService() {
            var copy = (Installed)MemberwiseClone();
            copy.ServiceOwner = null;
            copy.Discovery = false;
            return copy;
        }
        internal static Installed Find() {
            Installed found = null;
            for (uint i = 0; ; ++i) {
                var buffer = new StringBuilder(39);
                uint status = Msi.MsiEnumRelatedProducts(Product.UpgradeCode, 0, i, buffer);
                if (status == 259) break;
                Msi.Check(status);
                string code = buffer.ToString();
                string machineVersion;
                try { machineVersion = Msi.Info(code, "VersionString"); }
                catch (Win32Exception e) when (e.NativeErrorCode == 1605) { continue; }
                if (found != null) throw new InvalidOperationException(
                    "Windows reports more than one installation. Check Installed apps before continuing.");
                string location = Msi.Info(code, "InstallLocation");
                string key = @"HKEY_LOCAL_MACHINE\" + Product.Key;
                if (Product.Host) {
                    var folder = Registry.GetValue(key,"InstallFolder",null) as string;
                    if (!String.IsNullOrEmpty(folder)) {
                        if (!String.IsNullOrEmpty(location) && !InstallFolder.Same(InstallFolder.Normalize(folder),InstallFolder.Normalize(location)))
                            throw new IOException("Windows reports conflicting installation folders. Check Installed apps.");
                        location = folder;
                    }
                }
                found = new Installed {
                    Root = string.IsNullOrEmpty(location) ? Plan.DefaultRoot : InstallFolder.Normalize(location),
                    Code = code, Version = new Version(machineVersion), Package = Msi.Info(code,"PackageCode"),
                    Hash = Registry.GetValue(key,"SourceSHA256",null) as string,
                    Drivers = Product.Host && (Registry.GetValue(key,"Drivers","1") as string) == "1",
                    ServiceOwner = Product.Host && Registry.GetValue(key,"BootListener",null) != null ?
                        Registry.GetValue(key,"SetupServiceOwner",null) as string ?? "" : null,
                    Discovery = Product.Host && Registry.GetValue(key,"BootListener",null) as int? == 1,
                    Desktop = Msi.Selected(code, "DesktopShortcut"),
                    Lan = Msi.Selected(code, "LocalNetwork")
                };
                if (!Product.Host && !InstallFolder.Same(found.Root,Plan.DefaultRoot))
                    throw new InvalidOperationException("The registered folder is unexpected. Check Installed apps before continuing.");
            }
            return found;
        }
        internal static bool Same(Installed a, Installed b) {
            if (a == null || b == null) return a == b;
            return InstallFolder.Same(a.Root,b.Root) && a.Code == b.Code && a.Version == b.Version && a.Package == b.Package;
        }
        internal static bool Unchanged(Installed a, Installed b) {
            return Same(a,b) && (a == null || (a.Desktop == b.Desktop && a.Lan == b.Lan &&
                a.Hash == b.Hash && a.Drivers == b.Drivers && a.ServiceOwner == b.ServiceOwner && a.Discovery == b.Discovery));
        }
    }

    internal sealed class Plan {
        internal static string DefaultRoot => Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles), Product.Folder);
        internal string Root = DefaultRoot;
        internal string Target => Path.Combine(Root, Product.Launcher);
        internal const string Safety = "REBOOT=ReallySuppress MSIRESTARTMANAGERCONTROL=Disable MSIDISABLERMRESTART=1";
        internal Installed Installed;
        internal Operation Action;
        internal bool Desktop, Lan, Quiet, Drivers, Recovering;
        internal string Destination, Channel;
        internal bool Bundled, AlwaysOn, Discovery, ModeExplicit, DesktopExplicit;
        internal bool? AutomaticUpdates;

        // Only initialize the installing account on a fresh install. A null change
        // leaves the helper's preference and last-check timestamp alone.
        internal bool? AutomaticChange(bool? saved) =>
            AutomaticUpdates ?? (Installed == null && !saved.HasValue ? (bool?)true : null);

        internal void SaveUpdatePreferences() {
            if (Channel != null) ReleaseChannel.Queue(Channel);
            if (AlwaysOn) return;
            var change = AutomaticChange(ReleaseChannel.Automatic);
            if (change.HasValue) ReleaseChannel.SetAutomatic(change.Value,Evergreen.InitialChannel(this));
        }

        internal string Block;
        internal int BlockCode = 1638;
        internal string SourceHash = Product.Hash;
        internal static Plan For(Installed current) {
            var plan = new Plan { Installed = current, Action = Operation.Install,
                Root = current?.Root ?? DefaultRoot, Desktop = current?.Desktop ?? Product.Host, Lan = current?.Lan ?? true,
                Drivers = Product.Host && (current?.Drivers ?? true),
                AlwaysOn = current?.AlwaysOn == true, Discovery = current?.Discovery == true };
            if (current == null) return plan;
            int order = current.Version.CompareTo(new Version(Product.PackageVersion));
            if (order > 0) plan.Block = "A newer version (" + current.Version + ") is installed. Use that version of Setup.";
            else if (order == 0) {
                if (!String.Equals(current.Code, Product.ProductCode, StringComparison.OrdinalIgnoreCase) ||
                    !String.Equals(current.Package, Product.PackageCode, StringComparison.OrdinalIgnoreCase))
                    plan.Block = "Another build of " + current.Version + " is installed. Use its original setup file or a newer version.";
                else plan.Action = Operation.Repair;
            } else plan.Action = Operation.Upgrade;
            return plan;
        }
        internal string Properties() {
            var add = new List<string>{"Core"};
            var remove = new List<string>();
            if (Desktop) add.Add("DesktopShortcut"); else remove.Add("DesktopShortcut");
            if (Lan) add.Add("LocalNetwork"); else remove.Add("LocalNetwork");
            string args = Safety + " SETUPSHA256=" + SourceHash + " ADDLOCAL=" + string.Join(",", add);
            if (Action == Operation.Repair) {
                var restore = new List<string>{"Core"};
                if (Installed.Desktop && Desktop) restore.Add("DesktopShortcut");
                if (Installed.Lan && Lan) restore.Add("LocalNetwork");
                args += " REINSTALL=" + string.Join(",",restore) + " REINSTALLMODE=amusv";
            }
            // MSI costs files before removing the old product. An older versioned
            // executable can otherwise suppress its unversioned replacement.
            // Force the selected payload only, without reinstalling removed features.
            if (Action == Operation.Upgrade) args += " REINSTALLMODE=amus";
            if (remove.Count > 0) args += " REMOVE=" + string.Join(",",remove);
            if (Product.Host && Recovering) args += " SETUPRECOVERY=1";
            if (Product.Host) args += " INSTALLFOLDER=\"" + InstallFolder.Normalize(Root) + "\" SETUPDRIVERS=" + (Drivers ? "1" : "0");
            return args;
        }
    }

    internal static class Engine {
        internal static string Hash(Stream input) {
            using (var hash = SHA256.Create()) return BitConverter.ToString(hash.ComputeHash(input)).Replace("-","");
        }

        internal static string FileHash(string path) {
            using (var file = File.OpenRead(path)) return Hash(file);
        }

        static bool Admin() {
            using (var me = WindowsIdentity.GetCurrent())
                return new WindowsPrincipal(me).IsInRole(WindowsBuiltInRole.Administrator);
        }

        static string PrivateFolder() {
            string folder = Path.Combine(Media.Base,Guid.NewGuid().ToString("N"));
            Media.CheckDirectory(folder);
            return folder;
        }

        static void Extract(string path, Action<Step> update, CancellationToken stop) {
            using (var source = Assembly.GetExecutingAssembly().GetManifestResourceStream("Payload.msi"))
            using (var output = new FileStream(path, FileMode.CreateNew, FileAccess.Write, FileShare.None)) {
                var buffer = new byte[1024*1024];
                int length;
                while ((length = source.Read(buffer,0,buffer.Length)) > 0) {
                    stop.ThrowIfCancellationRequested();
                    output.Write(buffer,0,length);
                    update(new Step("Unpacking the installer", (int)(source.Position * 100 / source.Length)));
                }
            }
        }

        internal static void VerifyFiles(string root, Action<Step> update, CancellationToken stop) {
            using (var stream = Assembly.GetExecutingAssembly().GetManifestResourceStream("files.sha256"))
            using (var reader = new StreamReader(stream)) {
                string line;
                long bytes = 0;
                int last = -1;
                while ((line = reader.ReadLine()) != null) {
                    stop.ThrowIfCancellationRequested();
                    string relative = line.Substring(66);
                    string path = Path.Combine(root,relative);
                    if (!File.Exists(path) || !String.Equals(FileHash(path),line.Substring(0,64),StringComparison.OrdinalIgnoreCase))
                        throw new IOException("Could not verify " + relative + ". Run Setup again and choose Repair.");
                    bytes += new FileInfo(path).Length;
                    int percent = (int)(100 * bytes / Product.Bytes);
                    if (percent != last) update(new Step("Checking application files", percent, false));
                    last = percent;
                }
            }
        }

        static string ActiveApplication(string root) {
            if (!Directory.Exists(root)) return null;
            foreach (var process in Process.GetProcesses()) {
                using (process) {
                    try {
                        string name = process.ProcessName.ToLowerInvariant();
                        if (!(Product.Host ? name == "vibeshine-core" || name == "amaterasu" || name == "streaming-host-remote-hdr" :
                            name == "tsuki" || name == "tsuki-ui-backend")) continue;
                        if (process.MainModule.FileName.StartsWith(root + "\\",StringComparison.OrdinalIgnoreCase))
                            return "Close " + Product.DisplayName + " and finish any active streams before continuing.";
                    } catch (InvalidOperationException) { }
                    catch (Win32Exception) {
                        return "Windows could not check whether " + Product.DisplayName + " is in use. Finish active streams and close the app first.";
                    }
                }
            }
            return null;
        }

        static object ReadCom(object instance, string member, params object[] args) {
            var kind = args.Length == 0 ? BindingFlags.GetProperty : BindingFlags.InvokeMethod;
            return instance.GetType().InvokeMember(member,kind,null,instance,args);
        }

        // WiX creates/removes the rules within MSI. Never edit policy here.
        // Local policy can disallow exceptions despite a committed install.
        static bool NetworkRulesMatch(Plan plan) {
            var objects = new Stack<object>();
            try {
                object policy = Activator.CreateInstance(Type.GetTypeFromProgID("HNetCfg.FwPolicy2",true));
                objects.Push(policy);
                var rules = ReadCom(policy,"Rules");
                objects.Push(rules);
                foreach (var protocol in new[]{"TCP","UDP"}) {
                    string name = Product.DisplayName + " LAN (" + protocol + ")";
                    var rule = ReadCom(rules,"Item",name);
                    objects.Push(rule);
                    var path = Environment.ExpandEnvironmentVariables((string)ReadCom(rule,"ApplicationName"));
                    if (!string.Equals(path,Path.Combine(plan.Root,Product.NetworkProgram),StringComparison.OrdinalIgnoreCase) ||
                        !(bool)ReadCom(rule,"Enabled") || (int)ReadCom(rule,"Action") != 1 ||
                        (int)ReadCom(rule,"Profiles") != 2 || (int)ReadCom(rule,"Direction") != 1 ||
                        (int)ReadCom(rule,"Protocol") != (protocol == "TCP" ? 6 : 17) ||
                        !string.Equals((string)ReadCom(rule,"RemoteAddresses"),"LocalSubnet",StringComparison.OrdinalIgnoreCase))
                        return false;
                }
                return true;
            } catch (Exception) {
                return false;
            } finally {
                foreach (var item in objects)
                    if (item != null && Marshal.IsComObject(item)) Marshal.ReleaseComObject(item);
            }
        }

        static void Component(Result result, Plan plan, string networkWarning) {
            if (Product.Host && (plan.Action == Operation.Uninstall || !plan.Drivers)) {
                try {
                    var registered = Registry.GetValue(@"HKEY_LOCAL_MACHINE\SYSTEM\CurrentControlSet\Services\AmaterasuDisplay","ImagePath",null);
                    if (registered != null) {
                        result.Component = ComponentState.Retained;
                        result.Notice = Result.Join(result.Notice,"The existing display service was left unchanged.");
                    }
                } catch (UnauthorizedAccessException) { }
                  catch (System.Security.SecurityException) { }
            }
            if (!result.Succeeded) return;
            bool active = plan.Action != Operation.Uninstall && plan.Lan;
            if (active && networkWarning == null) {
                var rules = Task.Run(() => NetworkRulesMatch(plan));
                bool verified = false;
                try { verified = Msi.Selected(Product.ProductCode,"LocalNetwork") && rules.Wait(3000) && rules.Result; }
                catch (AggregateException) { /* Verification unavailable. Do not override the transaction result. */ }
                if (verified) {
                    if (result.Component == ComponentState.None) result.Component = ComponentState.Ready;
                    return;
                }
            }
            if (active || networkWarning != null) {
                result.Component = ComponentState.Unavailable;
                result.Notice = Result.Join(result.Notice, active ?
                    "Setup couldn’t verify local network access. Check Windows Firewall, then run Repair." :
                    "Check Windows Firewall for any remaining " + Product.DisplayName + " LAN rules.");
                if (networkWarning != null) result.Diagnostic = Result.Join(result.Diagnostic,networkWarning);
                if (result.Status == Status.Success) result.Status = Status.Attention;
            }
        }

        static Result Transaction(Plan plan, string msi, string log, Action<Step> update, CancellationToken stop) {
            if (!Installed.Unchanged(plan.Installed,Installed.Find()))
                return Result.Resolve(plan.Action,1618,"The installation changed during preparation. Review the current options.");
            using (var previous = new PreviousRelease(plan)) {
                return RunTransaction(plan,msi,log,update,stop,previous);
            }
        }

        static Result RunTransaction(Plan plan, string msi, string log, Action<Step> update,
                                     CancellationToken stop, PreviousRelease previous) {
            stop.ThrowIfCancellationRequested();
            var session = new InstallerSession(update, stop);
            int code = session.Run(plan, msi, log);
            bool restored = false;
            string diagnostic = session.Drivers.Error ?? session.Diagnostic;
            try {
                var current = Installed.Find();
                if (code == 0 || code == 3010 || code == 1641) {
                    if (plan.Action == Operation.Uninstall) {
                        if (current != null) throw new IOException("Windows still lists " + Product.DisplayName + " as installed.");
                    } else {
                        if (current == null || !InstallFolder.Same(current.Root,plan.Root) || current.Code != Product.ProductCode || current.Hash != Product.Hash ||
                            !String.Equals(current.Package,Product.PackageCode,StringComparison.OrdinalIgnoreCase))
                            throw new IOException("Windows did not register the expected build. Check Installed apps.");
                        if (current.Desktop != plan.Desktop || (!plan.Lan && current.Lan) ||
                            (Product.Host && current.Drivers != plan.Drivers))
                            throw new IOException("Windows did not apply the requested options. Run Setup again and choose Repair.");
                        if (code == 0) VerifyFiles(plan.Root,update,CancellationToken.None);
                    }
                } else {
                    restored = previous.Restore(plan,current,session.RolledBack,log,update);
                }
            } catch (Exception ex) {
                diagnostic = Result.Join(diagnostic ?? (code == 0 ? "" : Result.Explain(code)), ex.Message);
            }
            var result = Result.Resolve(plan.Action, code, diagnostic, session.Warning, restored);
            result.Log = log;
            Component(result,plan,session.NetworkWarning);
            session.Drivers.Apply(result, Product.Host && plan.Drivers && plan.Action != Operation.Uninstall);
            return result;
        }

        internal static Result Execute(Plan plan, Action<Step> update, CancellationToken stop) {
            if (plan.Action == Operation.Verify || plan.Action == Operation.Extract)
                return ExecuteCore(plan,update,stop);
            if (!plan.Quiet && Product.Host && (plan.AlwaysOn || plan.Installed?.AlwaysOn == true) && !Admin())
                return Hosting.Elevate(plan,update);
            // Serialize preparation, registration and retirement of our repair
            // media. Windows Installer serializes the actual machine transaction.
            using (var gate = new Mutex(false,@"Local\Setup-" + Product.UpgradeCode)) {
                try { if (!gate.WaitOne(0)) return Result.Resolve(plan.Action,1618); }
                catch (AbandonedMutexException) { /* Recheck registration under the acquired lock. */ }
                try { return ExecuteCore(plan,update,stop); }
                finally { gate.ReleaseMutex(); }
            }
        }

        static Result ExecuteCore(Plan plan, Action<Step> update, CancellationToken stop) {
            string temp = null, package = null, log = null;
            bool cached = false;
            try {
                update(new Step("Checking setup requirements"));
                stop.ThrowIfCancellationRequested();
                if (plan.Action == Operation.Verify) {
                    using (var input = Assembly.GetExecutingAssembly().GetManifestResourceStream("Payload.msi")) {
                        if (Hash(input) != Product.Hash) throw new InvalidDataException("Setup is damaged. Obtain a fresh copy.");
                    }
                    return Result.Resolve(plan.Action,0);
                }
                if (plan.Action == Operation.Extract) {
                    Extract(plan.Destination,update,stop);
                    if (FileHash(plan.Destination) != Product.Hash) throw new InvalidDataException("The extracted package did not match.");
                    return Result.Resolve(plan.Action,0);
                }
                if (plan.Block != null) return Result.Resolve(plan.Action,plan.BlockCode,plan.Block);
                if (plan.Quiet && !Admin()) return Result.Resolve(plan.Action,740);
                if (!Installed.Unchanged(plan.Installed,Installed.Find()))
                    return Result.Resolve(plan.Action,1618,"The installation changed. Close and reopen Setup.");
                if (Product.Host) InstallFolder.Validate(plan);
                if (Directory.Exists(plan.Root)) {
                    if ((File.GetAttributes(plan.Root) & FileAttributes.ReparsePoint) != 0)
                        throw new IOException("The application folder is a link. Check " + plan.Root + " before retrying.");
                    if (plan.Installed == null && Directory.EnumerateFileSystemEntries(plan.Root).Any())
                        throw new IOException("Setup will not overwrite an existing folder. Move " + plan.Root + " to a safe location first.");
                }
                if (plan.Installed?.AlwaysOn != true || (plan.Quiet && !plan.ModeExplicit)) {
                    var active = ActiveApplication(plan.Root);
                    if (active != null) return Result.Resolve(plan.Action,32,active);
                }
                temp = PrivateFolder();
                log = Path.Combine(temp,"Setup.log");
                if (plan.Action == Operation.Uninstall) {
                    var removal = Hosting.Apply(plan,update,stop,() => Transaction(plan,null,log,update,stop));
                    if (removal.Succeeded) Media.Retire(plan.Installed.Hash);
                    return removal;
                }
                if (new DriveInfo(Path.GetPathRoot(plan.Root)).AvailableFreeSpace < Product.Bytes * 2)
                    return Result.Resolve(plan.Action,112);
                package = Path.Combine(temp,Product.Name + ".msi");
                Extract(package,update,stop);
                update(new Step("Verifying the installation package"));
                Result result;
                if (FileHash(package) != Product.Hash) throw new InvalidDataException("Setup is damaged. Obtain a fresh copy.");
                using (var locked = Media.Publish(package)) {
                    cached = true;
                    result = Hosting.Apply(plan,update,stop,() => {
                        var installed = Transaction(plan,locked.Name,log,update,stop);
                        if (installed.Succeeded) cached = false;
                        if (installed.Succeeded && Product.Host) {
                            try {
                                plan.SaveUpdatePreferences();
                            } catch (Exception error) {
                                if (!installed.RestartRequired) installed.Status = Status.Attention;
                                installed.Notice = Result.Join(installed.Notice,"Review update preferences in the web console. " + error.Message);
                            }
                        }
                        return installed;
                    });
                }
                if (result.Succeeded && plan.Action == Operation.Upgrade && plan.Installed.Hash != Product.Hash)
                    Media.Retire(plan.Installed.Hash);
                return result;
            } catch (OperationCanceledException) { return Result.Resolve(plan.Action,1602); }
            catch (Exception ex) {
                var result = Result.Resolve(plan.Action,(ex as Win32Exception)?.NativeErrorCode ?? 1603,ex.Message);
                if (File.Exists(log)) result.Log = log;
                return result;
            } finally {
                // Never discard repair media for a committed build, including
                // one whose post-install verification requested another repair.
                if (cached && plan.Action != Operation.Repair) {
                    try {
                        var current = Installed.Find();
                        if (current == null || (current.Code != Product.ProductCode && current.Hash != Product.Hash))
                            Media.Retire(Product.Hash);
                    } catch (Exception) { /* Unknown registration, preserve the source. */ }
                }
                // Only our own payload is transient. Keep the MSI log for support.
                try {
                    if (package != null) File.Delete(package);
                    if (temp != null && !File.Exists(log)) Directory.Delete(temp);
                } catch (IOException) { } catch (UnauthorizedAccessException) { }
            }
        }
    }
}
