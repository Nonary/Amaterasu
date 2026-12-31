// Offline checks for the real setup routing, release verifier and frozen seed.
// The handoff child is this inert test program. It performs no installation.
using System;
using System.IO;
using System.Text;
using System.Linq;
using System.Reflection;
using System.Runtime.Versioning;
using System.Security.Cryptography;
using Updates = Streaming.Distribution.InstallerUpdates;

namespace StreamSetup {
    static class EvergreenTests {
        static void Expect(bool ok, string message) {
            if (!ok) throw new Exception(message);
            Console.WriteLine("PASS " + message);
        }
        static void Reject(Action action, string message) {
            try { action(); }
            catch (Exception e) when (e is ArgumentException || e is IOException || e is InvalidDataException) {
                Expect(true, message);
                return;
            }
            throw new Exception(message);
        }
        static Plan Parse(params string[] args) {
            string ignored;
            return Program.Parse(args, () => null, out ignored);
        }
        static void CheckArguments() {
            foreach (var maintenance in new[] {"/repair", "/uninstall", "/verify"})
                Expect(!Evergreen.Eligible(Parse(maintenance)), maintenance + " stays local");
            Expect(!Evergreen.Eligible(Parse("/extract", "copy.msi")), "extract stays local");
            Expect(!Evergreen.Eligible(Parse("/install", "/bundled")), "no recursive handoff");
            Reject(() => Parse("/channel", "nightly"), "unknown channel");
            Reject(() => Parse("/channel", "stable", "/channel", "pre-release"), "duplicate channel");
            Reject(() => Parse("/repair", "/channel", "stable"), "no channel mutation on repair");
            string report;
            var args = new[] { "/install", "/qn", "/nodesktop", "/local", "/nodrivers", "/channel", "pre-release", "/report", "my report.json" };
            var plan = Program.Parse(args, () => null, out report);
            Expect(Evergreen.Eligible(plan) && plan.Channel == "Pre-Release" &&
                Evergreen.Arguments(args, plan.Channel, report) ==
                "/install /qn /nodesktop /local /nodrivers /bundled /channel Pre-Release /report \"" + report + "\"",
                "handoff preserves options and absolute report path");
            plan.Desktop = plan.Lan = plan.Drivers = true;
            var edited = Evergreen.WithOptions(args,plan);
            Expect(Evergreen.Arguments(edited,"Stable",report) ==
                "/install /qn /dir \"" + plan.Root + "\" /desktop /lan /drivers /portable /bundled /channel Stable /report \"" + report + "\"",
                "handoff after Back replaces the original channel and options");
            var service = Parse("/alwayson","/dir",@"D:\My Apps\Host","/discovery");
            Expect(service.AlwaysOn && service.Discovery && !service.Desktop &&
                service.Properties().Contains(" INSTALLFOLDER=\"D:\\My Apps\\Host\""),"service MSI uses selected path");
            var handoff = Evergreen.Arguments(Evergreen.WithOptions(edited,service),"Stable",null);
            Expect(handoff.Contains("/dir \"D:\\My Apps\\Host\"") && handoff.Contains("/alwayson /discovery") &&
                !handoff.Contains("/portable"),"mode and spaced folder survive channel switch");
            var elevated = Hosting.Command(service,report);
            Expect(elevated.Contains("/alwayson /discovery") && elevated.Contains("/dir \"D:\\My Apps\\Host\"") &&
                elevated.Contains("/bundled"),"elevation keeps confirmed options");
            var existing = new Installed {Code=Product.ProductCode, Package=Product.PackageCode,
                Version=new Version(Product.PackageVersion), Root=service.Root, ServiceOwner="owner", Discovery=true, Lan=true};
            Expect(Plan.For(existing).Root == service.Root && Plan.For(existing).AlwaysOn &&
                Plan.For(existing).Discovery && !existing.WithoutService().AlwaysOn,"service maintenance keeps the original folder and mode");
            Reject(() => Program.Parse(new[]{"/repair","/dir",@"D:\Elsewhere"},()=>existing,out report),"no implicit move on repair");
            Reject(() => Parse("/portable","/alwayson"),"conflicting startup modes");
            Reject(() => Parse("/alwayson","/autoupdates"),"no exit watcher for services");
            Reject(() => Parse("/alwayson","/local","/discovery"),"no discovery with LAN off");
            Reject(() => Parse("/uninstall","/dir",@"D:\Elsewhere"),"uninstall uses registered path");
            foreach (string bad in new[]{@"C:\",@"\\server\share",@"C:\..\Apps","relative",@"D:\host:bad",@"C:\NUL","C:\\a\" /lan"})
                Reject(() => Parse("/dir",bad),"invalid install folder " + bad);
            var acl = InstallFolder.ServicePermissions();
            Expect(acl.AreAccessRulesProtected && InstallFolder.Protected(acl,false),"service folder permissions are protected");
            acl.SetSecurityDescriptorSddlForm("O:BAD:P(A;;FA;;;SY)(A;;FA;;;BA)(A;;0x40;;;BU)");
            Expect(!InstallFolder.Protected(acl,true),"a replaceable parent is refused");
            acl.SetSecurityDescriptorSddlForm("O:BUD:P(A;;FA;;;SY)(A;;FA;;;BA)");
            Expect(!InstallFolder.Protected(acl,false),"an untrusted folder owner is refused");
            acl.SetSecurityDescriptorSddlForm("O:BAD:P(A;;FA;;;SY)(A;;FA;;;BA)(A;;FW;;;BU)");
            Expect(!InstallFolder.Protected(acl,false),"user-writable service content is refused");
            Expect(ReleaseChannel.Resolve("Stable", "Pre-Release", null, null) == "Pre-Release",
                "migrating Beta 4 preserves explicit installer opt-in");
            Expect(ReleaseChannel.Resolve("Stable", "Pre-Release", "Stable", null) == "Pre-Release",
                "Start menu change survives next launch");
            Expect(ReleaseChannel.Resolve("Stable", "Pre-Release", "Pre-Release", null) == "Stable",
                "console changes an enabled installer channel");
            Expect(ReleaseChannel.Resolve("Pre-Release", "Off", "Stable", null) == "Pre-Release",
                "Off does not reset the console channel");
            foreach (string value in new[] { "stable", "pre-release" })
                using (var schedule = new MemoryStream(Encoding.UTF8.GetBytes("{\"mode\":\"off\",\"channel\":\"" + value + "\"}")))
                    Expect(ReleaseChannel.Read(schedule).ToLowerInvariant() == value, "console schedule " + value);
        }
        static void CheckHosting() {
            var old = new Installed { Code=Product.ProductCode, Package=Product.PackageCode, Version=new Version(Product.PackageVersion),
                ServiceOwner="owner", Discovery=true, Lan=true };
            var plan = Plan.For(old);
            string calls = "";
            bool fail = false;
            Func<int,Result> run = code => {
                calls = "";
                return Hosting.Transition(plan,step => {},System.Threading.CancellationToken.None,() => {
                    calls += "msi ";
                    return Result.Resolve(plan.Action,code);
                },(p,installed) => calls += "protect ",(root,remove,discover) => {
                    if (!remove && fail) throw new IOException("Enrollment failed");
                    calls += remove ? "stop " : discover ? "discovery " : "start ";
                },() => old.WithoutService());
            };
            plan.Discovery = false;
            Expect(run(0).Succeeded && calls == "protect stop msi protect start ","service repair verifies before restart");
            Expect(!run(1603).Succeeded && calls == "protect stop msi protect discovery " && plan.Installed == old,
                "failed repair restores previous discovery and registration");
            plan.AlwaysOn = false;
            Expect(run(0).Succeeded && calls == "protect stop msi ","switching to Portable removes startup");
            plan.AlwaysOn = true;
            plan.Action = Operation.Uninstall;
            Expect(run(0).Succeeded && calls == "protect stop msi ","uninstall leaves no startup registration");
            plan = Plan.For(null);
            plan.AlwaysOn = true;
            Expect(!run(1603).Succeeded && calls == "protect msi ","no service after a failed installation");
            var reboot = run(3010);
            Expect(reboot.ExitCode == 3010 && reboot.Notice.Contains("Always-on") && calls == "protect msi ",
                "pending files keep the reboot result and are never started");
            fail = true;
            Expect(!run(0).Succeeded && calls == "protect msi protect ","service enrollment failure is visible");
            fail = false;
            Expect(run(0).Succeeded && calls == "protect msi protect start ","fresh service starts only after verification");
        }

        static void CheckReleases() {
            Func<string,Updates.Release> release = tag => new Updates.Release {
                tag_name = tag, immutable = true, prerelease = tag.Contains("-"),
                assets = new[] { new Updates.Asset { name = "AmaterasuSetup.exe", state = "uploaded",
                    digest = "sha256:" + new string('a',64), size = 50, browser_download_url =
                    "https://github.com/Nonary/Amaterasu/releases/download/" + tag + "/AmaterasuSetup.exe" } }
            };
            var beta = release("v80.0.1-beta.1");
            var stable = release("v80.0.0");
            var mutable = release("v81.0.0");
            mutable.immutable = false;
            Func<int,Updates.Release[]> pages = page => page == 1 ?
                Enumerable.Repeat(beta,100).ToArray() : new[] { mutable, stable };
            Expect(Evergreen.Latest("Stable", pages).File == stable.assets[0], "Stable beyond a page of betas");
            Expect(Evergreen.Latest("Pre-Release", pages).File == beta.assets[0], "newest eligible beta");
            Expect(Evergreen.Latest("Stable", _ => new[] { release("v0.0.1"), mutable }) == null,
                "no downgrade or mutable release");
        }
        static void CheckHandoff() {
            var self = typeof(EvergreenTests).Assembly.Location;
            var args = new[] { "/install", "/qn", "/nodrivers", "/report", "my report.json" };
            string report;
            Program.Parse(args, () => null, out report);
            var command = Evergreen.Arguments(args, "Pre-Release", report);
            using (var stream = File.OpenRead(self))
            using (var sha = SHA256.Create()) {
                var file = new Updates.Asset { size = stream.Length,
                    digest = "sha256:" + BitConverter.ToString(sha.ComputeHash(stream)).Replace("-", "").ToLowerInvariant() };
                var offer = new Updates.Offer { File = file, Version = new Version(Product.PackageVersion) };
                stream.Position = 0;
                using (var child = Evergreen.Handoff(offer, command, System.Threading.CancellationToken.None, stream.CopyTo)) {
                    string path = child.StartInfo.FileName;
                    try {
                        if (!child.WaitForExit(15000)) throw new Exception("Setup child timed out");
                        Expect(child.ExitCode == 17, "verified child received flags and returned its own exit code");
                    } finally {
                        File.Delete(path);
                        Directory.Delete(Path.GetDirectoryName(path));
                    }
                }
                Reject(() => Evergreen.Handoff(offer, command, System.Threading.CancellationToken.None,
                    output => output.WriteByte(0)), "truncated download rejected before launch");
            }
        }
        static void CheckBinary(string setup) {
            using (var stream = File.OpenRead(setup))
            using (var sha = SHA256.Create()) {
                var file = new Updates.Asset { size = stream.Length,
                    digest = "sha256:" + BitConverter.ToString(sha.ComputeHash(stream)).Replace("-", "").ToLowerInvariant() };
                var offer = new Updates.Offer { File = file, Version = new Version(Product.PackageVersion) };
                Evergreen.Verify(stream, offer);
                Expect(true, "matching setup digest and product version");
                offer.Version = new Version("99.0.1");
                Reject(() => Evergreen.Verify(stream, offer), "wrong setup version");
                file.size++;
                Reject(() => Evergreen.Verify(stream, offer), "wrong setup length");
            }
        }

        // Use only clean, disposable extractions of two production packages.
        // The newer signed offer must use the same root chain as the seed.
        static void CheckSeed(string input, string next) {
            var root = Path.Combine(Path.GetTempPath(), "ama-" + Path.GetRandomFileName());
            string seed = Path.Combine(root, "signed", "vibeshine-core");
            string source = Path.Combine(input, "signed", "vibeshine-core");
            string feed = Path.Combine(next, "signed", "vibeshine-core");
            Directory.CreateDirectory(Path.Combine(seed, "objects"));
            try {
                File.Copy(Path.Combine(input, "vibeshine-core.exe"), Path.Combine(root, "vibeshine-core.exe"));
                foreach (string file in Directory.GetFiles(source))
                    File.Copy(file, Path.Combine(seed, Path.GetFileName(file)));
                foreach (string file in Directory.GetFiles(Path.Combine(source, "objects")))
                    File.Copy(file, Path.Combine(seed, "objects", Path.GetFileName(file)));
                int downloads = 0;
                Action<string,string,long> fetch = (name, path, max) => {
                    if (name != "release.json") downloads++;
                    File.Copy(Path.Combine(name == "release.json" ? feed : Path.Combine(feed, "objects"), name), path);
                };
                Reject(() => FirstStart.Initialize(root, (name, path, limit) => {
                    fetch(name, path, limit);
                    if (name != "release.json") {
                        using (var file = File.OpenWrite(path)) file.WriteByte(0xff);
                    }
                }, FirstStart.Run), "frozen verifier rejects damaged download");
                Expect(!Directory.Exists(Path.Combine(root, "generations")), "no selection left after failure");
                downloads = 0;
                // Reproduce the residual lock left by a failed first launch.
                var empty = Directory.CreateDirectory(Path.Combine(root, "generations",
                    "0ed2b961f51fe35cec97882042b0793b3522e3ad9c5ac9fd4d0ddfd32fcc4961", "vibeshine-core"));
                File.WriteAllBytes(Path.Combine(empty.FullName, "selection.lock"), new byte[0]);
                FirstStart.Initialize(root, fetch, FirstStart.Run);
                Expect(downloads > 0 && downloads < Directory.GetFiles(Path.Combine(feed, "objects")).Length,
                    "fresh selection reuses matching local objects");
                FirstStart.Run(root, "generation status");
                FirstStart.Initialize(root, (a,b,c) => { throw new Exception("unexpected refresh"); }, FirstStart.Run);
                Expect(true, "installed selection opens independently and is never overwritten");
            } finally { Directory.Delete(root, true); }
        }
        static void CheckFramework(string path) {
            var assembly = Assembly.LoadFile(Path.GetFullPath(path));
            var target = assembly.GetCustomAttribute<TargetFrameworkAttribute>();
            var inbox = new[] { "mscorlib", "System", "System.Core", "System.Xml", "System.Xaml",
                "WindowsBase", "PresentationFramework", "PresentationCore", "System.Windows.Forms",
                "System.Management", "System.Drawing", "System.Runtime.Serialization" };
            Expect(target != null && target.FrameworkName == ".NETFramework,Version=v4.8" &&
                assembly.GetReferencedAssemblies().All(r => r.Version.Major == 4 && inbox.Contains(r.Name)),
                Path.GetFileName(path) + " uses only Windows .NET Framework 4.8 assemblies");
        }
        static int Main(string[] args) {
            if (args.Length > 0 && args[0] == "/install") {
                return args.Length == 8 && args[1] == "/qn" && args[2] == "/nodrivers" &&
                    args[3] == "/bundled" && args[4] == "/channel" && args[5] == "Pre-Release" &&
                    args[6] == "/report" && Path.IsPathRooted(args[7]) && Path.GetFileName(args[7]) == "my report.json"
                    ? 17 : 1;
            }
            CheckFramework(args[0]);
            CheckFramework(args[1]);
            CheckArguments();
            CheckHosting();
            CheckReleases();
            CheckBinary(args[0]);
            CheckHandoff();
            if (args.Length == 4) CheckSeed(args[2], args[3]);
            return 0;
        }
    }
}
