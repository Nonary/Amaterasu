using System;
using System.Diagnostics;
using System.IO;
using System.Windows.Forms;
using System.Reflection;

[assembly: AssemblyTitle("Amaterasu")]
[assembly: AssemblyProduct("Amaterasu")]

namespace StreamSetup {
    internal static class HostLauncher {
        // Preserve the installer elevation manifest and the child exit code.
        // The signed desktop startup module owns profile, state and peer policy.
        internal static ProcessStartInfo Prepare(string root) {
            return new ProcessStartInfo {
                FileName = Path.Combine(root,"vibeshine-core.exe"),
                WorkingDirectory = root,
                UseShellExecute = false,
                Arguments = "serve"
            };
        }
        [STAThread]
        static int Main() {
            try {
                string root = AppDomain.CurrentDomain.BaseDirectory;
                string core = Path.Combine(root,"vibeshine-core.exe");
                if (!File.Exists(core)) throw new FileNotFoundException("Run Amaterasu Setup and choose Repair.");
                using (var child = Process.Start(Prepare(root))) {
                    child.WaitForExit();
                    if (child.ExitCode != 0)
                        MessageBox.Show("The application stopped. Check the console for details.",
                            "Amaterasu",MessageBoxButtons.OK,MessageBoxIcon.Warning);
                    return child.ExitCode;
                }
            } catch (Exception error) {
                MessageBox.Show(error.Message, "Amaterasu", MessageBoxButtons.OK, MessageBoxIcon.Error);
                return 1;
            }
        }
    }
}
