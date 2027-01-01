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

        static ProcessStartInfo Prepare(bool desktop, string client = null, bool handoff = false) {
            string[] peers = Array.Empty<string>();
            var configured = Registry.GetValue(Setup, "HostPeers", null);
            if (configured != null) {
                var addresses = configured as string[] ?? Array.Empty<string>();
                if (Array.TrueForAll(addresses, IsPeer)) peers = addresses;
            } else if (Registry.GetValue(Setup, "Network", "0") as string == "1") {
                try { peers = PrivateNetwork.Current(); }
                catch (Exception) { /* No verified private network. Stay on loopback. */ }
            }
            var info = new ProcessStartInfo {
                FileName = Path.Combine(Root, "vibeshine-core.exe"),
                WorkingDirectory = Root,
                Arguments = "serve \"" + Path.Combine(State, "core.sqlite") + "\" " +
                    (client != null ? "--supervised --greeter-client " + client +
                        (handoff ? " --console-handoff " : " ") :
                     desktop ? "--supervised " : "--discovery-only ") + String.Join(" ", peers)
            };
            foreach (string key in new System.Collections.ArrayList(info.EnvironmentVariables.Keys))
                if (key.StartsWith("STREAMING_", StringComparison.OrdinalIgnoreCase) ||
                    key.StartsWith("VIBESHINE_", StringComparison.OrdinalIgnoreCase))
                    info.EnvironmentVariables.Remove(key);
            info.EnvironmentVariables["STREAMING_WEB_DIR"] = Path.Combine(Root, "web");
            // Only the signed-in desktop runs the optional managed seat stack.
            if (desktop && Registry.GetValue(Setup, "HostManagedXInput", 0) as int? == 1) {
                var env = info.EnvironmentVariables;
                env["VIBESHINE_MULTIUSER"] = "xinput";
                env["VIBESHINE_MULTIUSER_RDP"] = "1";
                env["VIBESHINE_MULTIUSER_REMOTE_IDD"] = "1";
                env["VIBESHINE_MANAGED_VHF"] = "1";
                env["VIBESHINE_DESKTOP_TEXT_GRANTS"] = "[]";
                var gamepad = Registry.GetValue(Setup, "HostConsoleGamepad", null) as string;
                if (!String.IsNullOrEmpty(gamepad)) env["VIBESHINE_CONSOLE_GAMEPAD"] = gamepad;
            }
            return info;
        }

        static bool IsPeer(string value) {
            System.Net.IPAddress ip;
            return System.Net.IPAddress.TryParse(value, out ip) &&
                ip.AddressFamily == System.Net.Sockets.AddressFamily.InterNetwork &&
                !ip.Equals(System.Net.IPAddress.Any) && ip.ToString() == value;
        }

        static int Main(string[] args) {
            var client = Registry.GetValue(Setup, "PreloginClient", null) as string;
#if LEGACY_HOST_SERVICE
            // Older SDKs can supervise the host but cannot keep an active
            // stream across login. Never request a handoff they cannot own.
            string owner = null;
#else
            var owner = Registry.GetValue(Setup, "PreloginOwnerSid", null) as string;
#endif
            bool boot = Registry.GetValue(Setup, "BootListener", 0) as int? == 1;
            Func<ProcessStartInfo> login = null;
            if (boot && client != null && (client == "paired" || (client.Length == 64 &&
                System.Text.RegularExpressions.Regex.IsMatch(client, "^[a-fA-F0-9]{64}$"))))
                login = () => Prepare(false, client, owner != null);
#if LEGACY_HOST_SERVICE
            using (var host = new HostService(Name, State, boot, desktop => Prepare(desktop), login)) {
#else
            using (var host = new HostService(Name, State, boot, desktop => Prepare(desktop), login, login == null ? null : owner)) {
#endif
                if (args.Length == 0) ServiceBase.Run(host);
                else if (args.Length == 1 && args[0] == "--desktop") host.RunDesktop();
                else if (args.Length == 1 && args[0] == "--login") host.RunLogin();
                else return 2;
            }
            return 0;
        }
    }
}
