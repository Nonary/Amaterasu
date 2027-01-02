using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Text;
using System.Threading;
using System.Runtime.Serialization.Json;
using System.Windows;

// The linked SDK installer helper supplies TargetFramework and release validation.

namespace StreamSetup {
    public sealed class SetupReport {
        public string ProductName, Version, PackageVersion, PayloadSHA256, OperationName, State, OptionalComponent;
        public int ExitCode;
        public bool RestartRequired;
        public string Diagnostic, Notice, Log, VirtualDisplay, UsbIp;
    }

    internal static class Program {
        internal static string Help => Product.Name + "Setup.exe [/install | /repair | /uninstall] [/quiet | /qn]\n" +
            "    [/desktop | /nodesktop] [/lan | /local]" + (Product.Host ? " [/drivers | /nodrivers] [/portable | /alwayson] [/dir path] [/discovery | /nodiscovery] [/autoupdates | /noautoupdates]" : "") +
            (Product.Host ? " [/channel Stable|Pre-Release] [/bundled]" : "") +
            " [/report new.json]\n\n/verify checks the embedded MSI. /extract new.msi writes it without installing.\n" +
            "Run silent changes as administrator. No automatic reboot. Use /report to keep the full result.";

        static string Value(string[] args, ref int index) {
            if (++index >= args.Length || string.IsNullOrWhiteSpace(args[index]) || args[index].StartsWith("/"))
                throw new ArgumentException("Missing argument for " + args[index - 1]);
            return args[index];
        }

        // A manually scoped service can already listen before sign-in without
        // the MSI LocalNetwork feature. Preserve only that existing combination.
        internal static bool RetainsListener(Installed prior) =>
            prior != null && prior.AlwaysOn && prior.Discovery && !prior.Lan;

        internal static Plan Parse(string[] args, Func<Installed> detect, out string report) {
            report = null;
            bool quiet = false;
            bool? desktop = null, lan = null, drivers = null;
            string destination = null, channel = null, folder = null;
            bool? alwaysOn = null, discovery = null, automaticUpdates = null;
            bool bundled = false;
            Operation? requested = null;
            var used = new HashSet<string>();
            foreach (var arg in args) if (Silent(arg)) quiet = true;
            for (int i = 0; i < args.Length; i++) {
                string arg = args[i].ToLowerInvariant();
                string group;
                switch (arg) {
                    case "/quiet": case "/qn": case "/silent": case "/norestart": continue;
                    case "/install": case "/i": requested = Operation.Install; group = "action"; break;
                    case "/repair": case "/f": requested = Operation.Repair; group = "action"; break;
                    case "/uninstall": case "/x": requested = Operation.Uninstall; group = "action"; break;
                    case "/verify": requested = Operation.Verify; group = "action"; break;
                    case "/extract":
                        requested = Operation.Extract;
                        destination = Path.GetFullPath(Value(args, ref i));
                        if (!destination.EndsWith(".msi",StringComparison.OrdinalIgnoreCase))
                            throw new ArgumentException("Choose a new .msi file for extraction.");
                        group = "action"; break;
                    case "/desktop": case "/nodesktop": desktop = arg == "/desktop"; group = "shortcut"; break;
                    case "/local": lan = false; group = "network"; break;
                    case "/lan": lan = true; group = "network"; break;
                    case "/drivers" when Product.Host: case "/nodrivers" when Product.Host:
                        drivers = arg == "/drivers"; group = "drivers"; break;
                    case "/dir" when Product.Host:
                        folder = InstallFolder.Normalize(Value(args,ref i)); group = "folder"; break;
                    case "/portable" when Product.Host: case "/alwayson" when Product.Host:
                        alwaysOn = arg == "/alwayson"; group = "startup"; break;
                    case "/discovery" when Product.Host: case "/nodiscovery" when Product.Host:
                        discovery = arg == "/discovery"; group = "discovery"; break;
                    case "/autoupdates" when Product.Host: case "/noautoupdates" when Product.Host:
                        automaticUpdates = arg == "/autoupdates"; group = "updates"; break;
                    case "/bundled" when Product.Host: bundled = true; group = "source"; break;
                    case "/channel" when Product.Host:
                        channel = ReleaseChannel.Parse(Value(args, ref i)); group = "channel"; break;
                    case "/report":
                        report = Path.GetFullPath(Value(args,ref i));
                        if (!report.EndsWith(".json",StringComparison.OrdinalIgnoreCase))
                            throw new ArgumentException("Choose a new .json report file.");
                        group = "report"; break;
                    default: throw new ArgumentException("Unknown option " + args[i] + ".\n\n" + Help);
                }
                if (!used.Add(group)) throw new ArgumentException("Choose only one " + group + " option.");
            }
            if ((bundled || channel != null) && requested.HasValue && requested != Operation.Install)
                throw new ArgumentException("Channel and source apply only to installation.");
            if (requested == Operation.Verify || requested == Operation.Extract || requested == Operation.Uninstall) {
                if (folder != null || desktop.HasValue || lan.HasValue || drivers.HasValue || alwaysOn.HasValue || discovery.HasValue || automaticUpdates.HasValue) throw new ArgumentException("Installation options do not apply to this action.");
            }
            if (requested == Operation.Verify || requested == Operation.Extract)
                return new Plan { Action = requested.Value, Quiet = true, Destination = destination };
            if (bundled && channel == ReleaseChannel.Stable && Product.Version.Contains("-"))
                throw new ArgumentException("A bundled beta requires Pre-Release.");
            var plan = Plan.For(detect());
            plan.Quiet = quiet;
            plan.DesktopExplicit = desktop.HasValue;
            plan.ModeExplicit = alwaysOn.HasValue || requested == Operation.Uninstall;
            plan.Channel = channel;
            plan.Bundled = bundled || requested == Operation.Repair;
            if (requested == Operation.Uninstall && plan.Action == Operation.Repair) plan.Action = Operation.Uninstall;
            if ((requested == Operation.Repair || requested == Operation.Uninstall) && requested != plan.Action) {
                plan.Action = requested.Value;
                if (plan.Installed == null) plan.BlockCode = 1605;
                if (plan.Block == null) plan.Block = "This build is not installed. Use Setup for the installed version.";
            }
            plan.Desktop = desktop ?? plan.Desktop;
            plan.Lan = lan ?? plan.Lan;
            plan.Drivers = drivers ?? plan.Drivers;
            if (folder != null && plan.Installed != null && !InstallFolder.Same(folder,plan.Root))
                throw new ArgumentException("Uninstall Amaterasu before moving it to a different folder.");
            if (folder != null) plan.Root = folder;
            plan.AlwaysOn = alwaysOn ?? plan.AlwaysOn;
            if (plan.AlwaysOn && !desktop.HasValue && plan.Installed == null) plan.Desktop = false;
            bool allowed = plan.Lan || RetainsListener(plan.Installed);
            if (discovery == true && (!plan.AlwaysOn || !allowed))
                throw new ArgumentException("Discovery before sign-in requires Always-on and private network access.");
            if (automaticUpdates == true && plan.AlwaysOn)
                throw new ArgumentException("Installer updates after exit require Portable mode.");
            plan.Discovery = plan.AlwaysOn && allowed && (discovery ?? (lan != false && plan.Discovery));
            plan.AutomaticUpdates = automaticUpdates;
            return plan;
        }

        internal static bool Silent(string input) {
            switch (input.ToLowerInvariant()) {
                case "/qn": case "/quiet": case "/silent": case "/verify": case "/extract": return true;
            }
            return false;
        }
        internal static string Json(Result result) {
            var report = new SetupReport {
                ProductName = result.ProductName, Version = result.Version, PackageVersion = result.PackageVersion,
                PayloadSHA256 = result.PayloadSHA256, OperationName = result.OperationName, State = result.State,
                OptionalComponent = result.OptionalComponent, ExitCode = result.ExitCode,
                VirtualDisplay = result.VirtualDisplay, UsbIp = result.UsbIp,
                RestartRequired = result.RestartRequired, Diagnostic = result.Diagnostic, Notice = result.Notice, Log = result.Log
            };
            using (var buffer = new MemoryStream()) {
                new DataContractJsonSerializer(typeof(SetupReport)).WriteObject(buffer,report);
                return Encoding.UTF8.GetString(buffer.ToArray());
            }
        }

        internal static int WriteResult(Result result, Stream output) {
            string json = Json(result);
            Console.WriteLine(json);
            if (output != null) {
                byte[] data = Encoding.UTF8.GetBytes(json + Environment.NewLine);
                output.Write(data,0,data.Length);
            }
            return result.ExitCode;
        }

        [STAThread]
        static int Main(string[] args) {
            bool silent = args.Any(Silent);
            FileStream output = null;
            try {
                if (args.Any(a => a == "/?" || a == "--help" || a == "/help")) {
                    if (!silent) MessageBox.Show(Help,Product.Name + " Setup");
                    else Console.WriteLine(Help);
                    return 0;
                }
                string report;
                var plan = Parse(args, Installed.Find, out report);
                if (plan.Quiet && Evergreen.Eligible(plan)) {
                    int? exit;
                    try { exit = Evergreen.Start(plan, args, report); }
                    catch (Exception error) {
                        if (report != null) output = new FileStream(report, FileMode.CreateNew, FileAccess.Write, FileShare.None);
                        var failed = Result.Resolve(plan.Action, 1603, error.Message);
                        if (!silent) MessageBox.Show(error.Message, Product.Name + " Setup");
                        return WriteResult(failed, output);
                    }
                    if (exit.HasValue) return exit.Value;
                }
                // A newer setup must be able to create its own report. Reserve
                // the path here only once we know this process will install.
                Action reserve = () => {
                    if (report != null && output == null)
                        output = new FileStream(report, FileMode.CreateNew, FileAccess.Write, FileShare.None);
                };
                Result result;
                if (plan.Quiet) {
                    reserve();
                    result = Engine.Execute(plan, s => { }, CancellationToken.None);
                } else {
                    var app = new Application { ShutdownMode = ShutdownMode.OnMainWindowClose };
                    var window = new SetupWindow(plan, reserve);
                    if (Evergreen.Eligible(plan)) window.ChooseChannel(args, report, Evergreen.InitialChannel(plan));
                    app.Run(window);
                    if (window.Successor != null) return Evergreen.Finish(window.Successor);
                    reserve();
                    result = window.Outcome ?? Result.Resolve(plan.Action,1602);
                }
                return WriteResult(result,output);
            } catch (Exception ex) {
                if (!silent) MessageBox.Show(ex.Message, Product.Name + " Setup",MessageBoxButton.OK,MessageBoxImage.Error);
                Console.Error.WriteLine(ex.Message);
                return ex is ArgumentException ? 87 : 1603;
            } finally { output?.Dispose(); }
        }
    }
}
