using Microsoft.Win32;
using System;
using System.Diagnostics;
using System.IO;
using System.ServiceProcess;
using Streaming.Host;

namespace StreamSetup {
    internal static class Service {
        const string Name = "AmaterasuHost";
        const string Setup = @"HKEY_LOCAL_MACHINE\SOFTWARE\Amaterasu\Setup";
        static readonly string Root = AppDomain.CurrentDomain.BaseDirectory;
        static readonly string State = Path.Combine(
            Environment.GetFolderPath(Environment.SpecialFolder.CommonApplicationData), Name);

        static ProcessStartInfo Prepare(bool desktop) {
            string[] peers = Array.Empty<string>();
            if (Registry.GetValue(Setup, "Network", "0") as string == "1") {
                try { peers = PrivateNetwork.Current(); }
                catch (Exception) { /* No verified private network. Stay on loopback. */ }
            }
            var info = new ProcessStartInfo {
                FileName = Path.Combine(Root, "vibeshine-core.exe"),
                WorkingDirectory = Root,
                Arguments = "serve \"" + Path.Combine(State, "core.sqlite") + "\" " +
                    (desktop ? "--supervised " : "--discovery-only ") + String.Join(" ", peers)
            };
            foreach (string key in new System.Collections.ArrayList(info.EnvironmentVariables.Keys))
                if (key.StartsWith("STREAMING_", StringComparison.OrdinalIgnoreCase) ||
                    key.StartsWith("VIBESHINE_", StringComparison.OrdinalIgnoreCase))
                    info.EnvironmentVariables.Remove(key);
            return info;
        }

        static int Main(string[] args) {
            using (var host = new HostService(Name, State,
                Registry.GetValue(Setup, "BootListener", 0) as int? == 1, Prepare)) {
                if (args.Length == 0) ServiceBase.Run(host);
                else if (args.Length == 1 && args[0] == "--desktop") host.RunDesktop();
                else return 2;
            }
            return 0;
        }
    }
}
