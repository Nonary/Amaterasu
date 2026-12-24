using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Text;
using System.Threading;
using System.Runtime.Serialization.Json;
using System.Windows;

// csc.exe does not supply the project-level framework attribute. Explicitly
// enable modern WPF accessibility, focus and per-monitor scaling defaults.
[assembly: System.Runtime.Versioning.TargetFramework(".NETFramework,Version=v4.8")]

namespace StreamSetup {
    public sealed class SetupReport {
        public string ProductName, Version, PackageVersion, PayloadSHA256, OperationName, State, OptionalComponent;
        public int ExitCode;
        public bool RestartRequired;
        public string Diagnostic, Notice, Log, VirtualDisplay, UsbIp;
    }

    internal static class Program {
        internal static string Help => Product.Name + "Setup.exe [/install | /repair | /uninstall] [/quiet | /qn]\n" +
            "    [/desktop | /nodesktop] [/lan | /local]" + (Product.Host ? " [/drivers | /nodrivers]" : "") +
            " [/report new.json]\n\n/verify checks the embedded MSI. /extract new.msi writes it without installing.\n" +
            "Run silent changes as administrator. No automatic reboot. Use /report to keep the full result.";

        static string Value(string[] args, ref int index) {
            if (++index >= args.Length || string.IsNullOrWhiteSpace(args[index]) || args[index].StartsWith("/"))
                throw new ArgumentException("Missing argument for " + args[index - 1]);
            return args[index];
        }

        internal static Plan Parse(string[] args, Func<Installed> detect, out string report) {
            report = null;
            bool quiet = false;
            bool? desktop = null, lan = null, drivers = null;
            string destination = null;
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
                    case "/report":
                        report = Path.GetFullPath(Value(args,ref i));
                        if (!report.EndsWith(".json",StringComparison.OrdinalIgnoreCase))
                            throw new ArgumentException("Choose a new .json report file.");
                        group = "report"; break;
                    default: throw new ArgumentException("Unknown option " + args[i] + ".\n\n" + Help);
                }
                if (!used.Add(group)) throw new ArgumentException("Choose only one " + group + " option.");
            }
            if (requested == Operation.Verify || requested == Operation.Extract || requested == Operation.Uninstall) {
                if (desktop.HasValue || lan.HasValue || drivers.HasValue) throw new ArgumentException("Installation options do not apply to this action.");
            }
            if (requested == Operation.Verify || requested == Operation.Extract)
                return new Plan { Action = requested.Value, Quiet = true, Destination = destination };
            var plan = Plan.For(detect());
            plan.Quiet = quiet;
            if (requested == Operation.Uninstall && plan.Action == Operation.Repair) plan.Action = Operation.Uninstall;
            if ((requested == Operation.Repair || requested == Operation.Uninstall) && requested != plan.Action) {
                plan.Action = requested.Value;
                if (plan.Installed == null) plan.BlockCode = 1605;
                if (plan.Block == null) plan.Block = "This build is not installed. Use Setup for the installed version.";
            }
            plan.Desktop = desktop ?? plan.Desktop;
            plan.Lan = lan ?? plan.Lan;
            plan.Drivers = drivers ?? plan.Drivers;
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
                if (report != null) output = new FileStream(report, FileMode.CreateNew, FileAccess.Write, FileShare.None);
                Result result;
                if (plan.Quiet) {
                    result = Engine.Execute(plan, s => { }, CancellationToken.None);
                } else {
                    var app = new Application { ShutdownMode = ShutdownMode.OnMainWindowClose };
                    var window = new SetupWindow(plan);
                    app.Run(window);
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
