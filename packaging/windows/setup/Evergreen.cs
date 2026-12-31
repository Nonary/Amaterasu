using System;
using System.Diagnostics;
using System.IO;
using System.Runtime.Serialization.Json;
using System.Security.Principal;
using System.Threading;
using Updates = Streaming.Distribution.InstallerUpdates;

namespace Streaming.Distribution {
    internal static class Distribution {
        internal const string Product = StreamSetup.Product.Name, Version = StreamSetup.Product.PackageVersion;
    }
}

namespace StreamSetup {
    internal static class Evergreen {
        internal static bool Eligible(Plan plan) => Product.Host && !plan.Bundled &&
            (plan.Action == Operation.Install || plan.Action == Operation.Upgrade || plan.Action == Operation.Repair);
        internal static string Arguments(string[] args, string channel, string report) {
            // Only parsed switches reach this point. Both paths must survive a change of working directory.
            var pass = new System.Collections.Generic.List<string>();
            for (int i = 0; i < args.Length; i++) {
                switch (args[i].ToLowerInvariant()) {
                    case "/channel": case "/report": i++; break;
                    case "/dir": pass.Add("/dir \"" + InstallFolder.Normalize(args[++i]) + "\""); break;
                    default: pass.Add(args[i]); break;
                }
            }
            pass.Add("/bundled /channel " + ReleaseChannel.Parse(channel));
            if (report != null) pass.Add("/report \"" + report + "\"");
            return String.Join(" ", pass);
        }

        // Back may be followed by a handoff to a newer installer. Forward
        // the visible choices in place of any original command-line defaults.
        internal static string[] WithOptions(string[] args, Plan plan) {
            var pass = new System.Collections.Generic.List<string>();
            for (int i = 0; i < args.Length; i++) {
                var option = args[i];
                switch (option.ToLowerInvariant()) {
                    case "/dir": i++; break;
                    case "/desktop": case "/nodesktop": case "/lan": case "/local":
                    case "/drivers": case "/nodrivers": case "/portable": case "/alwayson":
                    case "/discovery": case "/nodiscovery": case "/autoupdates": case "/noautoupdates": break;
                    default: pass.Add(option); break;
                }
            }
            pass.Add("/dir");
            pass.Add(plan.Root);
            pass.Add(plan.Desktop ? "/desktop" : "/nodesktop");
            pass.Add(plan.Lan ? "/lan" : "/local");
            pass.Add(plan.Drivers ? "/drivers" : "/nodrivers");
            pass.Add(plan.AlwaysOn ? "/alwayson" : "/portable");
            if (plan.AlwaysOn) pass.Add(plan.Discovery ? "/discovery" : "/nodiscovery");
            if (plan.AutomaticUpdates.HasValue) pass.Add(plan.AutomaticUpdates.Value ? "/autoupdates" : "/noautoupdates");
            return pass.ToArray();
        }

        internal static void Verify(FileStream file, Updates.Offer offer) {
            if (!Updates.Matches(file, offer.File))
                throw new InvalidDataException("The installer did not match its published size and SHA-256.");
            var info = FileVersionInfo.GetVersionInfo(file.Name);
            if (info.ProductName != Product.Name || info.FileVersion != offer.Version + ".0")
                throw new InvalidDataException("Wrong installer product or version.");
        }

        internal static string Cache() {
            bool admin = new WindowsPrincipal(WindowsIdentity.GetCurrent()).IsInRole(WindowsBuiltInRole.Administrator);
            var parent = Environment.GetFolderPath(admin ? Environment.SpecialFolder.ProgramFiles :
                Environment.SpecialFolder.LocalApplicationData);
            var cache = Directory.CreateDirectory(Path.Combine(parent, "Amaterasu Setup Cache"));
            if ((cache.Attributes & FileAttributes.ReparsePoint) != 0) throw new IOException("Invalid setup cache.");
            return cache.FullName;
        }

        // A long series of betas can push the current Stable release off
        // the first page. Use the SDK selector on each page, never an asset
        // URL or a release name supplied by the user.
        internal static Updates.Offer Latest(string channel, Func<int, Updates.Release[]> page) {
            for (int i = 1; i <= 10; i++) {
                var releases = page(i);
                var offer = Updates.Select(releases, channel);
                if (offer != null || releases.Length < 100) return offer;
            }
            throw new IOException("The release history is too long to confirm this channel.");
        }
        internal static Updates.Offer Find(string channel, CancellationToken stop) {
            // Reuse the exact immutable release, channel, version and URL
            // checks used by the installed SDK installer helper.
            return Latest(channel, page => {
                using (var buffer = new MemoryStream()) {
                    ReleaseDownload.Fetch("https://api.github.com/repos/Nonary/Amaterasu/releases?per_page=100&page=" +
                        page, buffer, 8 << 20, stop);
                    buffer.Position = 0;
                    return (Updates.Release[])new DataContractJsonSerializer(typeof(Updates.Release[])).ReadObject(buffer);
                }
            });
        }
        internal static Process Discover(string channel, string arguments, Action<Step> progress, CancellationToken stop) {
            progress(new Step("Checking for the latest installer…"));
            var offer = Find(channel, stop);
            stop.ThrowIfCancellationRequested();
            if (offer == null) {
                if (channel == ReleaseChannel.Stable && Product.Version.Contains("-"))
                    throw new IOException("No newer Stable installer is available. Choose Pre-Release to install this beta.");
                return null;
            }
            string label = "Downloading Amaterasu " + offer.Version;
            progress(new Step(label, 0));
            return Handoff(offer, arguments, stop, file => {
                ReleaseDownload.Fetch(offer.File.browser_download_url, file, offer.File.size, stop,
                    percent => progress(new Step(label, percent)));
                progress(new Step("Verifying the installer…"));
            });
        }
        internal static Process Handoff(Updates.Offer offer, string arguments, CancellationToken stop, Action<Stream> download) {
            string directory = Directory.CreateDirectory(Path.Combine(Cache(), Guid.NewGuid().ToString("N"))).FullName;
            string path = Path.Combine(directory, "AmaterasuSetup.exe");
            try {
                using (var file = new FileStream(path, FileMode.CreateNew, FileAccess.Write, FileShare.None))
                    download(file);
                using (var locked = File.Open(path, FileMode.Open, FileAccess.Read, FileShare.Read)) {
                    Verify(locked, offer);
                    stop.ThrowIfCancellationRequested();
                    return Process.Start(new ProcessStartInfo(path, arguments) {
                        UseShellExecute = false, WorkingDirectory = directory
                    });
                }
            } catch {
                Cleanup(path);
                throw;
            }
        }
        static void Cleanup(string path) {
            try { File.Delete(path); Directory.Delete(Path.GetDirectoryName(path)); }
            catch (IOException) { }
            catch (UnauthorizedAccessException) { }
        }
        internal static string InitialChannel(Plan plan) =>
            plan.Channel ?? ReleaseChannel.Current(Product.Version.Contains("-") ?
                ReleaseChannel.Preview : ReleaseChannel.Stable);

        internal static int? Start(Plan plan, string[] args, string report) {
            var channel = InitialChannel(plan);
            var child = Discover(channel, Arguments(args, channel, report), _ => {}, CancellationToken.None);
            plan.Channel = channel;
            return child == null ? (int?)null : Finish(child);
        }
        internal static int Finish(Process child) {
            using (child) {
                child.WaitForExit();
                Cleanup(child.StartInfo.FileName);
                return child.ExitCode;
            }
        }
    }
}
