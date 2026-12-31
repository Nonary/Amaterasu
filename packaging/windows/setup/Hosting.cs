using System;
using System.ComponentModel;
using System.Diagnostics;
using System.IO;
using System.Reflection;
using System.Runtime.Serialization.Json;
using System.Security.Principal;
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

        static void Register(string root, bool remove, bool discovery) {
            string script = Path.Combine(root,"HostService.ps1");
            var shell = Path.Combine(Environment.SystemDirectory,@"WindowsPowerShell\v1.0\powershell.exe");
            var start = new ProcessStartInfo(shell,"-NoProfile -NonInteractive -ExecutionPolicy RemoteSigned -File \"" +
                script + "\" -FromSetup" + (remove ? " -Remove" : discovery ? " -BootListener" : "")) {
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

        internal static Result Apply(Plan plan, Action<Step> update, CancellationToken stop, Func<Result> transaction) {
            var original = plan.Installed;
            bool prior = original?.AlwaysOn == true;
            bool enable = plan.AlwaysOn && plan.Action != Operation.Uninstall;
            if (!prior && !enable) return transaction();
            if (prior && original.ServiceOwner == "")
                throw new IOException("This service was configured manually. Remove it with HostService.ps1 -Remove before changing the installation.");
            using (var identity = WindowsIdentity.GetCurrent()) {
                if (identity.IsSystem || (prior && identity.User.Value != original.ServiceOwner))
                    throw new IOException("Run Setup as the administrator who will host this desktop.");
            }
            return Transition(plan,update,stop,transaction,InstallFolder.PrepareService,Register,Installed.Find);
        }

        // Exercise recovery without registering a service on the build host.
        internal static Result Transition(Plan plan, Action<Step> update, CancellationToken stop,
            Func<Result> transaction, Action<Plan,bool> protect, Action<string,bool,bool> register, Func<Installed> detect) {
            var original = plan.Installed;
            bool prior = original?.AlwaysOn == true;
            bool enable = plan.AlwaysOn && plan.Action != Operation.Uninstall;
            stop.ThrowIfCancellationRequested();
            update(new Step("Checking Always-on folder permissions",-1,false));
            protect(plan,original != null);
            if (prior) {
                update(new Step("Stopping Always-on",-1,false));
                register(plan.Root,true,false);
                // MSI recovery must compare against the paused registration.
                plan.Installed = original.WithoutService();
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
                    try {
                        if (result.RestartRequired) throw new IOException("Restart Windows before restoring Always-on.");
                        if (restore && !Installed.Unchanged(plan.Installed,detect()))
                            throw new IOException("Repair the previous installation before enabling Always-on.");
                        update(new Step(restore ? "Restoring Always-on" : "Starting Always-on",-1,false));
                        protect(plan,true);
                        register(plan.Root,false,restore ? original.Discovery : plan.Discovery);
                    } catch (Exception error) {
                        result.Diagnostic = Result.Join(result.Diagnostic,error.Message);
                        result.Notice = Result.Join(result.Notice,"Always-on could not be started. Your profiles have been kept.");
                        result.Status = Status.Failed;
                        result.ExitCode = 1603;
                    }
                }
                return result;
            } finally { plan.Installed = original; }
        }
    }
}
