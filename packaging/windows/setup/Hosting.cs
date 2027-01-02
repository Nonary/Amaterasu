using Microsoft.Win32;
using System;
using System.ComponentModel;
using System.Collections.Generic;
using System.Security.AccessControl;
using System.Diagnostics;
using System.IO;
using System.Reflection;
using System.Runtime.Serialization.Json;
using System.Security.Principal;
using System.Security.Cryptography;
using System.Threading;

namespace StreamSetup {
    internal static class Hosting {
        // Scope elevation to the confirmed operation. The UI stays in the
        // original session. Only the elevated instance touches the service.
        internal static string Command(Plan plan, string report) {
            string action = plan.Action == Operation.Uninstall ? "/uninstall" :
                plan.Action == Operation.Repair && plan.Channel == null ? "/repair" : "/install /bundled";
            string command = "/quiet " + action;
            if (plan.Action != Operation.Uninstall) {
                var options = Evergreen.WithOptions(new string[0],plan);
                int folder = Array.IndexOf(options,"/dir") + 1;
                options[folder] = "\"" + InstallFolder.Normalize(plan.Root) + "\"";
                command += " " + String.Join(" ",options);
                if (plan.Channel != null)
                    command += " /channel " + ReleaseChannel.Parse(plan.Channel);
            }
            return command + " /report \"" + report + "\"";
        }

        internal static Result Elevate(Plan plan, Action<Step> update) {
            string path = Path.Combine(Path.GetTempPath(),Guid.NewGuid().ToString("N") + ".json");
            try {
                update(new Step("Waiting for administrator approval…",-1,false));
                var start = new ProcessStartInfo(Assembly.GetExecutingAssembly().Location,Command(plan,path)) {
                    UseShellExecute = true, Verb = "runas", WorkingDirectory = Environment.SystemDirectory
                };
                using (var process = Process.Start(start)) {
                    update(new Step(plan.Action == Operation.Uninstall ? "Removing Amaterasu…" :
                        "Applying installation and startup settings…",-1,false));
                    process.WaitForExit();
                    using (var input = File.OpenRead(path)) {
                        if (input.Length > (4 << 20)) throw new IOException("Unexpected setup report size.");
                        var report = (SetupReport)new DataContractJsonSerializer(typeof(SetupReport)).ReadObject(input);
                        Status status;
                        ComponentState component;
                        if (report == null || report.PayloadSHA256 != Product.Hash || report.ExitCode != process.ExitCode ||
                            report.OperationName != plan.Action.ToString() || !Enum.TryParse(report.State,out status) ||
                            !Enum.TryParse(report.OptionalComponent,out component))
                            throw new IOException("The elevated installer returned an unexpected result.");
                        return new Result { Action=plan.Action, Status=status, Component=component, ExitCode=process.ExitCode,
                            Diagnostic=report.Diagnostic, Log=report.Log, Notice=report.Notice, RestartRequired=report.RestartRequired,
                            VirtualDisplay=report.VirtualDisplay, UsbIp=report.UsbIp };
                    }
                }
            } catch (Win32Exception ex) when (ex.NativeErrorCode == 1223) {
                return Result.Resolve(plan.Action,1602);
            } finally {
                try { File.Delete(path); }
                catch (IOException) {} catch (UnauthorizedAccessException) {}
            }
        }

        static void RunScript(string root, bool remove, bool discovery, bool fromSetup) {
            string script = Path.Combine(root,"HostService.ps1");
            var shell = Path.Combine(Environment.SystemDirectory,@"WindowsPowerShell\v1.0\powershell.exe");
            var start = new ProcessStartInfo(shell,"-NoProfile -NonInteractive -ExecutionPolicy RemoteSigned -File \"" +
                script + "\"" + (fromSetup ? " -FromSetup" : "") + (remove ? " -Remove" : discovery ? " -BootListener" : "")) {
                UseShellExecute = false, WorkingDirectory = Environment.SystemDirectory, CreateNoWindow = true,
                RedirectStandardError = true
            };
            using (var child = Process.Start(start)) {
                string error = child.StandardError.ReadToEnd();
                child.WaitForExit();
                if (child.ExitCode != 0) throw new IOException(Result.Join(remove ?
                    "Could not stop Always-on." : "Could not enable Always-on. Run Setup again and choose Repair.",error.Trim()));
            }
        }

        static void Register(string root, bool remove, bool discovery) => RunScript(root,remove,discovery,true);

        // Snapshot only service configuration; missing values are first-class so
        // rollback never invents an owner or changes registry value types.
        internal static readonly string[] ServiceValues = { "SetupServiceOwner", "BootListener", "PreloginClient",
            "PreloginOwnerSid", "HostPeers", "HostManagedXInput", "HostConsoleGamepad" };
        internal sealed class SavedValue {
            internal bool Present;
            internal RegistryValueKind Kind;
            internal object Value;
        }
        internal sealed class ServiceSnapshot {
            internal readonly Dictionary<string,SavedValue> Values = new Dictionary<string,SavedValue>(StringComparer.OrdinalIgnoreCase);
            internal static ServiceSnapshot Capture(Func<string,SavedValue> read) {
                var snapshot = new ServiceSnapshot();
                foreach (string name in ServiceValues) snapshot.Values.Add(name,read(name));
                return snapshot;
            }
            internal void RestoreDiscovery(Action<string,SavedValue> write) {
                write("BootListener",Values["BootListener"]);
            }
            internal void Restore(Action<string,SavedValue> write, bool controls) {
                foreach (string name in ServiceValues) {
                    if (!controls && (name == "SetupServiceOwner" || name == "BootListener")) continue;
                    write(name,Values[name]);
                }
            }
        }
        static ServiceSnapshot SnapshotService() {
            using (var key = Registry.LocalMachine.OpenSubKey(Product.Key,false)) {
                if (key == null) throw new IOException("The service configuration is missing.");
                var names = new HashSet<string>(key.GetValueNames(),StringComparer.OrdinalIgnoreCase);
                return ServiceSnapshot.Capture(name => names.Contains(name) ? new SavedValue {
                    Present=true, Kind=key.GetValueKind(name),
                    Value=key.GetValue(name,null,RegistryValueOptions.DoNotExpandEnvironmentNames)
                } : new SavedValue());
            }
        }
        static void RestoreService(ServiceSnapshot snapshot, bool controls) {
            using (var key = Registry.LocalMachine.OpenSubKey(Product.Key,true)) {
                if (key == null) throw new IOException("The service configuration is missing.");
                snapshot.Restore((name,value) => {
                    if (value.Present) key.SetValue(name,value.Value,value.Kind);
                    else key.DeleteValue(name,false);
                },controls);
            }
        }

        static void RestoreDiscovery(ServiceSnapshot snapshot) {
            using (var key = Registry.LocalMachine.OpenSubKey(Product.Key,true)) {
                if (key == null) throw new IOException("The service configuration is missing.");
                snapshot.RestoreDiscovery((name,value) => {
                    if (value.Present) key.SetValue(name,value.Value,value.Kind);
                    else key.DeleteValue(name,false);
                });
            }
        }

        // Separate callbacks make rollback unambiguously different from enrollment.
        internal static void LegacyRegister(string root, bool remove, bool discovery, ServiceSnapshot snapshot,
            Action<string,bool,bool,bool> run, Action<ServiceSnapshot,bool> restore) {
            if (remove) {
                try { run(root,true,false,false); }
                finally { restore(snapshot,false); }
            } else {
                restore(snapshot,false);
                try {
                    run(root,false,discovery,true);
                    restore(snapshot,false);
                } catch (Exception error) {
                    try { restore(snapshot,true); }
                    catch (Exception restoreError) {
                        throw new IOException(Result.Join(error.Message,"Configuration restoration also failed: " + restoreError.Message),restoreError);
                    }
                    throw;
                }
            }
        }
        internal static void LegacyRollback(string root, bool discovery, ServiceSnapshot snapshot,
            Action<string,bool,bool,bool> run, Action<ServiceSnapshot,bool> restore) {
            try {
                // Remove is idempotent in the supported historical scripts, and
                // handles a partially removed service/task before re-enrollment.
                run(root,true,false,false);
                restore(snapshot,false);
                run(root,false,discovery,false);
            } finally { restore(snapshot,true); }
        }

        internal static void RecoverCurrent(string root, bool discovery, ServiceSnapshot snapshot,
            Action<string> verify, Action<string,bool,bool,bool> run,
            Action<ServiceSnapshot,bool> restore, Action<ServiceSnapshot> restoreDiscovery) {
            verify(root);
            try {
                LegacyRegister(root,false,discovery,snapshot,run,restore);
                restoreDiscovery(snapshot);
            } catch (Exception error) {
                try { restore(snapshot,true); }
                catch (Exception restoreError) {
                    throw new IOException(Result.Join(error.Message,"Configuration restoration also failed: " + restoreError.Message),restoreError);
                }
                throw;
            }
        }

        // Refuse legacy recovery if MSI did not restore the executables used
        // by the old script. A matching script alone is not sufficient.
        static string LegacyExecutableHash(string root, string name, bool required) {
            string path = Path.Combine(root,name);
            var file = new FileInfo(path);
            if (!file.Exists) {
                if (required) throw new IOException("The legacy executable is missing: " + name);
                return null;
            }
            if ((file.Attributes & FileAttributes.ReparsePoint) != 0 ||
                !InstallFolder.Protected(file.GetAccessControl(),false))
                throw new IOException("The legacy executable is unprotected: " + name);
            using (var sha = SHA256.Create()) using (var stream = File.OpenRead(path))
                return BitConverter.ToString(sha.ComputeHash(stream)).Replace("-","");
        }

        // Only execute a known historical script as the elevated administrator.
        // Both checkout line endings are accepted; an unknown modified script is not.
        static string LegacyScriptHash(string root) {
            string path = Path.Combine(root,"HostService.ps1");
            var file = new FileInfo(path);
            if (!file.Exists || (file.Attributes & FileAttributes.ReparsePoint) != 0 ||
                !InstallFolder.Protected(file.GetAccessControl(),false))
                throw new IOException("The legacy service script is missing or unprotected.");
            using (var sha = SHA256.Create()) using (var stream = File.OpenRead(path)) {
                string hash = BitConverter.ToString(sha.ComputeHash(stream)).Replace("-","");
                switch (hash) {
                    // Reviewed prelogin variant installed separately alongside 1.0.6.
                    case "FD27EB1F9692A0F6D7C10EA58CF16FFCDEBF67C78DE31F983EE068E6BFE8402A":
                    case "E4560FA1A6FF2DC01E4A9A8BE7AB8010F9EA9FAC1D3112A5A69892FD9CF08FED":
                    case "742F6D8AC5F4913729B13A7D9A8E407996AD5C443932AE25C6304BFA866E50ED":
                    case "648B4825D27AEA3B04274797593DAB65E76CF2948E2A90C6D69037DE4EEA3CBC":
                    case "8130A21C69F34988BA8D236C60A8B7196D0B2DC4E06E2380A7255E8CA3D3B392":
                    case "3044E070408F2CC908DC8AE932D07888D632609559F00DF7610F705187E69C18":
                    case "1D3F7374CBE301B4A342025E7DD5BDAF7878F7E31C71225B17A918B7CB9D1145": return hash;
                    default: throw new IOException("The legacy service script is not a supported historical version.");
                }
            }
        }

        // Validate the exact manual HostService.ps1 registration before taking ownership.
        // Missing metadata is not proof: all service, task and protected-path facts must match.
        internal sealed class LegacyProof {
            internal string Image, ServiceAccount, ServiceStart, ServiceDependency, TaskExecute, TaskArguments, TaskWorkingDirectory, TaskUser, TaskTriggerUser, TaskLogon, TaskRunLevel;
            internal bool TaskEnabled, TaskAtLogon, TaskInteractive, TaskProtected;
            internal int TaskActionCount;
        }
        internal static bool VerifyLegacy(string root, LegacyProof proof, Func<string,bool> exists,
                                          Func<string,bool> protectedFolder, string expectedServiceAccount,
                                          string expectedTaskUser, Func<string,string> accountSid) {
            if (proof == null || exists == null || protectedFolder == null || accountSid == null ||
                String.IsNullOrWhiteSpace(expectedTaskUser) || String.IsNullOrWhiteSpace(expectedServiceAccount)) return false;
            string executable = Path.Combine(root,"AmaterasuHost.exe");
            string image = proof.Image;
            if (String.IsNullOrWhiteSpace(image)) return false;
            // Legacy script uses a quoted executable with no service arguments.
            if (image.Length < 2 || image[0] != '\"' || image[image.Length-1] != '\"') return false;
            image = image.Substring(1,image.Length-2);
            string serviceState = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.CommonApplicationData),"AmaterasuHost");
            string expectedSid = accountSid(expectedTaskUser);
            string taskSid = accountSid(proof.TaskUser);
            string triggerSid = accountSid(proof.TaskTriggerUser);
            if (String.IsNullOrEmpty(expectedSid) || String.IsNullOrEmpty(taskSid) || String.IsNullOrEmpty(triggerSid)) return false;
            if (!String.Equals(image,executable,StringComparison.OrdinalIgnoreCase) || !exists(executable) ||
                !protectedFolder(root) || !protectedFolder(serviceState)) return false;
            if (!String.Equals(proof.ServiceAccount,expectedServiceAccount,StringComparison.OrdinalIgnoreCase) ||
                proof.ServiceStart != "2" || proof.ServiceDependency != "NlaSvc") return false;
            if (!String.Equals(proof.TaskExecute,executable,StringComparison.OrdinalIgnoreCase) || proof.TaskArguments != "--desktop" ||
                !String.Equals(proof.TaskWorkingDirectory,root,StringComparison.OrdinalIgnoreCase) ||
                !String.Equals(taskSid,expectedSid,StringComparison.OrdinalIgnoreCase) ||
                !String.Equals(triggerSid,expectedSid,StringComparison.OrdinalIgnoreCase) ||
                proof.TaskActionCount != 1 || proof.TaskLogon != "Interactive" ||
                proof.TaskRunLevel != "Highest" || !proof.TaskEnabled || !proof.TaskAtLogon || !proof.TaskInteractive || !proof.TaskProtected) return false;
            return true;
        }
        static object TaskCom(object value, string member) =>
            value.GetType().InvokeMember(member,BindingFlags.GetProperty,null,value,null);
        static object TaskComCall(object value, string member, params object[] args) =>
            value.GetType().InvokeMember(member,BindingFlags.InvokeMethod,null,value,args);
        static object TaskComIndex(object value, string member, object index) =>
            value.GetType().InvokeMember(member,BindingFlags.GetProperty,null,value,new[]{index});
        static LegacyProof ReadLegacyTask(string root) {
            var service = Type.GetTypeFromProgID("Schedule.Service",true);
            object scheduler = Activator.CreateInstance(service);
            TaskComCall(scheduler,"Connect");
            object folder = TaskComCall(scheduler,"GetFolder","\\");
            object task = TaskComCall(folder,"GetTask","Amaterasu Desktop");
            object definition = TaskCom(task,"Definition");
            object actions = TaskCom(definition,"Actions");
            object action = TaskComIndex(actions,"Item",1);
            object principal = TaskCom(definition,"Principal");
            int logon = Convert.ToInt32(TaskCom(principal,"LogonType"));
            var proof = new LegacyProof {
                TaskExecute = Convert.ToString(TaskCom(action,"Path")),
                TaskArguments = Convert.ToString(TaskCom(action,"Arguments")),
                TaskWorkingDirectory = Convert.ToString(TaskCom(action,"WorkingDirectory")),
                TaskUser = Convert.ToString(TaskCom(principal,"UserId")),
                TaskLogon = logon == 3 ? "Interactive" : "Other",
                TaskRunLevel = Convert.ToInt32(TaskCom(principal,"RunLevel")) == 1 ? "Highest" : "Other",
                TaskEnabled = Convert.ToBoolean(TaskCom(task,"Enabled")), TaskInteractive = logon == 3,
                TaskActionCount = Convert.ToInt32(TaskCom(actions,"Count"))
            };
            object triggers = TaskCom(definition,"Triggers");
            object trigger = TaskComIndex(triggers,"Item",1);
            proof.TaskAtLogon = Convert.ToInt32(TaskCom(trigger,"Type")) == 9 &&
                Convert.ToBoolean(TaskCom(trigger,"Enabled")) && Convert.ToInt32(TaskCom(triggers,"Count")) == 1;
            proof.TaskTriggerUser = Convert.ToString(TaskCom(trigger,"UserId"));
            string taskFile = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.Windows),@"System32\Tasks\Amaterasu Desktop");
            var info = new FileInfo(taskFile);
            proof.TaskProtected = info.Exists && (info.Attributes & FileAttributes.ReparsePoint) == 0 &&
                InstallFolder.Protected(info.GetAccessControl(),false);
            return proof;
        }
        static string AccountSid(string account) {
            if (String.IsNullOrWhiteSpace(account)) return null;
            try {
                SecurityIdentifier sid;
                if (account.StartsWith("S-1-",StringComparison.OrdinalIgnoreCase)) sid = new SecurityIdentifier(account);
                else sid = (SecurityIdentifier)new NTAccount(account).Translate(typeof(SecurityIdentifier));
                return sid.Value;
            } catch (Exception) { return null; }
        }
        internal static bool VerifyLegacy(string root) {
            try {
                using (var key = Registry.LocalMachine.OpenSubKey(@"SYSTEM\CurrentControlSet\Services\AmaterasuHost")) {
                    if (key == null) return false;
                    var image = key.GetValue("ImagePath") as string;
                    var account = key.GetValue("ObjectName") as string;
                    if (String.IsNullOrWhiteSpace(account)) return false;
                    // Manual script uses New-Service defaults: LocalSystem, automatic start, NlaSvc.
                    var dependencies = key.GetValue("DependOnService") as string[];
                    var proof = ReadLegacyTask(root);
                    proof.Image = image; proof.ServiceAccount = account;
                    proof.ServiceStart = key.GetValue("Start")?.ToString();
                    proof.ServiceDependency = dependencies != null && dependencies.Length == 1 ? dependencies[0] : null;
                    using (var identity = WindowsIdentity.GetCurrent())
                        return VerifyLegacy(root,proof,path => {
                            var info = new FileInfo(path);
                            return info.Exists && (info.Attributes & FileAttributes.ReparsePoint) == 0 &&
                                InstallFolder.Protected(info.GetAccessControl(),false);
                        },path => {
                            var info = new DirectoryInfo(path);
                            return info.Exists && (info.Attributes & FileAttributes.ReparsePoint) == 0 &&
                                InstallFolder.Protected(info.GetAccessControl(),false);
                        },"LocalSystem",identity.User.Value,AccountSid);
                }
            } catch (Exception) { return false; }
        }
        static bool HostWorkerBusy(string root) {
            foreach (string name in new[]{"vibeshine-core","streaming-host-remote-hdr"}) {
                Process[] processes;
                try { processes = Process.GetProcessesByName(name); }
                catch (Exception) { return true; }
                foreach (var process in processes) using (process) {
                    try {
                        string path = process.MainModule.FileName;
                        if (String.IsNullOrEmpty(path)) return true;
                        if (path.StartsWith(root.TrimEnd('\\') + "\\",StringComparison.OrdinalIgnoreCase)) return true;
                    } catch (Exception) { return true; }
                }
            }
            return false;
        }
        internal static Result Apply(Plan plan, Action<Step> update, CancellationToken stop, Func<Result> transaction) {
            var original = plan.Installed;
            bool prior = original?.AlwaysOn == true;
            bool enable = plan.AlwaysOn && plan.Action != Operation.Uninstall;
            if (!prior && !enable) return transaction();
            bool legacy = prior && original.ServiceOwner == "";
            if (legacy && !VerifyLegacy(plan.Root))
                throw new IOException("This service was configured manually. Remove it with HostService.ps1 -Remove before changing the installation.");
            using (var identity = WindowsIdentity.GetCurrent()) {
                if (identity.IsSystem || (prior && original.ServiceOwner != "" && identity.User.Value != original.ServiceOwner))
                    throw new IOException("Run Setup as the administrator who will host this desktop.");
            }
            // The service adapter can terminate its child after a bounded wait.
            // Without a reliable idle-stream API, defer for every live or unreadable worker.
            if (prior && HostWorkerBusy(plan.Root))
                return Result.Resolve(plan.Action,32,"The host worker is active or its state cannot be verified. Finish streams, stop the host, then retry setup.");
            if (!legacy) return Transition(plan,update,stop,transaction,InstallFolder.PrepareService,Register,Installed.Find);
            var snapshot = SnapshotService();
            string legacyHash = LegacyScriptHash(plan.Root);
            string legacyHost = LegacyExecutableHash(plan.Root,"AmaterasuHost.exe",true);
            string legacyLauncher = LegacyExecutableHash(plan.Root,"Amaterasu.exe",false);
            Action<string,bool,bool,bool> run = (root,remove,discovery,fromSetup) => {
                if (!fromSetup && (LegacyScriptHash(root) != legacyHash ||
                    LegacyExecutableHash(root,"AmaterasuHost.exe",true) != legacyHost ||
                    LegacyExecutableHash(root,"Amaterasu.exe",false) != legacyLauncher))
                    throw new IOException("The legacy service files changed; automatic recovery was refused.");
                RunScript(root,remove,discovery,fromSetup);
            };
            return Transition(plan,update,stop,transaction,InstallFolder.PrepareService,
                (root,remove,discovery) => LegacyRegister(root,remove,discovery,snapshot,run,RestoreService),
                Installed.Find, (root,discovery) => LegacyRollback(root,discovery,snapshot,run,RestoreService),
                (root,discovery) => RecoverCurrent(root,discovery,snapshot, verifiedRoot => {
                    // Do not run the replaced legacy script after MSI success.
                    var current = Installed.Find();
                    if (current == null || !InstallFolder.Same(current.Root,verifiedRoot) ||
                        current.Code != Product.ProductCode || current.Hash != Product.Hash ||
                        !String.Equals(current.Package,Product.PackageCode,StringComparison.OrdinalIgnoreCase))
                        throw new IOException("The installed payload is not the expected build; recovery was refused.");
                    Engine.VerifyFiles(verifiedRoot,update,CancellationToken.None);
                },RunScript,RestoreService,RestoreDiscovery));
        }
        // Exercise recovery without registering a service on the build host.
        internal static Result Transition(Plan plan, Action<Step> update, CancellationToken stop,
            Func<Result> transaction, Action<Plan,bool> protect, Action<string,bool,bool> register, Func<Installed> detect,
            Action<string,bool> rollback = null, Action<string,bool> recoverEnrollment = null) {
            var original = plan.Installed;
            bool prior = original?.AlwaysOn == true;
            bool enable = plan.AlwaysOn && plan.Action != Operation.Uninstall;
            stop.ThrowIfCancellationRequested();
            update(new Step("Checking Always-on folder permissions",-1,false));
            protect(plan,original != null);
            if (prior) {
                update(new Step("Stopping Always-on",-1,false));
                try {
                    register(plan.Root,true,false);
                    // MSI recovery must compare against the paused registration.
                    plan.Installed = original.WithoutService();
                } catch (Exception stopError) {
                    // The script may have stopped the service before a later task/registry
                    // operation failed. Recreate the prior startup mode before returning.
                    try {
                        protect(plan,true);
                        if (rollback != null) rollback(plan.Root,original.Discovery);
                        else register(plan.Root,false,original.Discovery);
                    } catch (Exception restoreError) {
                        throw new IOException(Result.Join("Could not stop Always-on.",stopError.Message) +
                            Environment.NewLine + "Restoration also failed: " + restoreError.Message,restoreError);
                    }
                    throw new IOException("Could not stop Always-on. The previous registration was restored. " + stopError.Message,stopError);
                }
            }
            Result result;
            try {
                try { result = transaction(); }
                catch (OperationCanceledException) { result = Result.Resolve(plan.Action,1602); }
                catch (Exception error) { result = Result.Resolve(plan.Action,1603,error.Message); }
                bool restore = !result.Succeeded && prior;
                if (enable && result.Succeeded && result.RestartRequired) {
                    // The pending file replacements have not passed VerifyFiles.
                    // Preserve MSI's reboot code and never start unverified bits.
                    result.Notice = Result.Join(result.Notice,
                        "Always-on is pending. After restarting Windows, run Setup again and select Always-on to finish.");
                    return result;
                }
                if (restore || (result.Succeeded && enable)) {
                    bool enrollmentAttempted = false;
                    try {
                        if (result.RestartRequired) throw new IOException("Restart Windows before restoring Always-on.");
                        if (restore && !Installed.Unchanged(plan.Installed,detect()))
                            throw new IOException("Repair the previous installation before enabling Always-on.");
                        update(new Step(restore ? "Restoring Always-on" : "Starting Always-on",-1,false));
                        protect(plan,true);
                        if (restore && rollback != null) rollback(plan.Root,original.Discovery);
                        else {
                            enrollmentAttempted = !restore;
                            register(plan.Root,false,restore ? original.Discovery : plan.Discovery);
                        }
                    } catch (Exception error) {
                        result.Diagnostic = Result.Join(result.Diagnostic,error.Message);
                        bool recovered = false;
                        if (enrollmentAttempted && prior && recoverEnrollment != null) {
                            try {
                                update(new Step("Restoring previous Always-on settings",-1,false));
                                recoverEnrollment(plan.Root,original.Discovery);
                                recovered = true;
                            } catch (Exception recoveryError) {
                                result.Diagnostic = Result.Join(result.Diagnostic,"Always-on recovery also failed: " + recoveryError.Message);
                            }
                        }
                        result.Notice = Result.Join(result.Notice,recovered ?
                            "The previous Always-on settings were restored using the current installation." :
                            "Always-on could not be started. Your profiles have been kept.");
                        result.Status = Status.Failed;
                        result.ExitCode = 1603;
                    }
                }
                return result;
            } finally { plan.Installed = original; }
        }
    }
}
