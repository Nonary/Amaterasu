using Microsoft.Win32;
using System;
using System.Diagnostics;
using System.IO;
using System.Windows;
using System.Reflection;

[assembly: System.Runtime.Versioning.TargetFramework(".NETFramework,Version=v4.8")]
[assembly: AssemblyTitle("Amaterasu")]
[assembly: AssemblyProduct("Amaterasu")]

namespace StreamSetup {
    internal static class HostLauncher {
        const string Key = @"HKEY_LOCAL_MACHINE\SOFTWARE\Amaterasu\Setup";
        static string[] Clients() {
            if (Registry.GetValue(Key,"Network","0") as string != "1") return Array.Empty<string>();
            try {
                string[] clients = PrivateNetwork.Current();
                if (clients.Length > 0) return clients;
            } catch (Exception error) {
                Console.Error.WriteLine("Could not read the private network profile. " + error.Message);
            }
            Console.Error.WriteLine("Only this PC can connect. To stream to other devices, connect to a trusted private network and reopen Amaterasu.");
            return Array.Empty<string>();
        }
        internal static ProcessStartInfo Prepare(string root, string state, string[] peers) {
            // Same state and web assets as Amaterasu.cmd. Use CreateProcess
            // directly, avoiding shell parsing and cmd's 8191-char limit.
            var start = new ProcessStartInfo {
                FileName = Path.Combine(root,"vibeshine-core.exe"), WorkingDirectory = root, UseShellExecute = false,
                Arguments = "serve \"" + Path.Combine(state,"state.sqlite") + "\" " + string.Join(" ",peers)
            };
            start.EnvironmentVariables.Remove("STREAMING_WEB_DIR");
            return start;
        }
        [STAThread]
        static int Main(string[] args) {
            try {
                string root = AppDomain.CurrentDomain.BaseDirectory;
                if (args.Length == 1 && args[0] == "/provision") {
                    FirstStart.Prepare(root);
                    return 0;
                }
                if (args.Length != 0) return 87;
                if (Registry.GetValue(Key, "BootListener", null) != null) {
                    MessageBox.Show("The Amaterasu Host service manages this installation. Use the web console in the enrolled desktop session.", "Amaterasu");
                    return 0;
                }
                string core = Path.Combine(root,"vibeshine-core.exe");
                if (!File.Exists(core)) throw new FileNotFoundException("Run Amaterasu Setup and choose Repair.");
                string state = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),"Amaterasu");
                Directory.CreateDirectory(state);
                FirstStart.Prepare(root);
                using (var child = Process.Start(Prepare(root,state,Clients()))) {
                    // The helper has no access to web-supplied paths or options.
                    string updater = Path.Combine(root, "InstallerUpdates.exe");
                    if (File.Exists(updater)) {
                        try {
                            using (var watch = Process.Start(new ProcessStartInfo(updater,
                                "/watch " + Process.GetCurrentProcess().Id) { UseShellExecute = false, WorkingDirectory = root })) {}
                        } catch (System.ComponentModel.Win32Exception error) {
                            Console.Error.WriteLine("Update check unavailable: " + error.Message);
                        }
                    }
                    child.WaitForExit();
                    if (child.ExitCode == 0 && Environment.GetEnvironmentVariable("STREAMING_MODULES") == null) {
                        try { ReleaseChannel.Refresh(); }
                        catch (Exception error) { Console.Error.WriteLine("Could not refresh the installer channel. " + error.Message); }
                    }
                    if (child.ExitCode != 0)
                        MessageBox.Show("Amaterasu stopped. Check the console and start it in the desktop session you want to stream.",
                            "Amaterasu",MessageBoxButton.OK,MessageBoxImage.Warning);
                    return child.ExitCode;
                }
            } catch (Exception error) {
                if (args.Length == 1 && args[0] == "/provision") Console.Error.WriteLine(error.Message);
                else MessageBox.Show(error.Message, "Amaterasu", MessageBoxButton.OK, MessageBoxImage.Error);
                return 1;
            }
        }
    }
}
