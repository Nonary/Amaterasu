// Offline checks for the real setup routing, release verifier and frozen seed.
// The handoff child is this inert test program. It performs no installation.
using System;
using System.IO;
using System.Collections.Generic;
using Microsoft.Win32;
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
            var upgrade = Plan.For(new Installed { Version=new Version(0,1,0), Root=existing.Root });
            Expect(upgrade.Action == Operation.Upgrade && upgrade.Properties().Contains(" REINSTALLMODE=amus ") &&
                !upgrade.Properties().Contains(" REINSTALL="),"replace versioned files with unversioned launchers on upgrade");
            Expect(!Plan.For(null).Properties().Contains(" REINSTALLMODE=") &&
                Plan.For(existing).Properties().Contains(" REINSTALLMODE=amusv"),"preserve fresh and repair file policies");
            Reject(() => Program.Parse(new[]{"/repair","/dir",@"D:\Elsewhere"},()=>existing,out report),"no implicit move on repair");
            Reject(() => Parse("/portable","/alwayson"),"conflicting startup modes");
            Reject(() => Parse("/alwayson","/autoupdates"),"no exit watcher for services");
            Reject(() => Parse("/alwayson","/local","/discovery"),"no discovery with LAN off");
            var scoped = new Installed { Code=Product.ProductCode, Package=Product.PackageCode,
                Version=new Version("1.0.6"), Root=service.Root, ServiceOwner="", Discovery=true, Lan=false };
            var preserve = Program.Parse(new[]{"/install","/bundled","/alwayson"},()=>scoped,out report);
            Expect(preserve.AlwaysOn && preserve.Discovery && !preserve.Lan, "retain prelogin without adding firewall rules");
            var relayed = Program.Parse(Evergreen.WithOptions(new string[0],preserve),()=>scoped,out report);
            Expect(relayed.Discovery && !relayed.Lan, "elevation retains existing listener and peer scope");
            foreach (var option in new[]{"/local","/nodiscovery","/portable"})
                Expect(!Program.Parse(new[]{option},()=>scoped,out report).Discovery,"disable retained listener with " + option);
            scoped.ServiceOwner = "owner";
            Expect(Program.RetainsListener(scoped), "scoped listener retained after adoption");
            scoped.Discovery = false;
            Reject(() => Program.Parse(new[]{"/alwayson","/local","/discovery"},()=>scoped,out report),
                "cannot add a listener to a service without LAN");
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

        static Hosting.LegacyProof LegacyProof() => new Hosting.LegacyProof {
            Image="\"C:\\Program Files\\Amaterasu\\AmaterasuHost.exe\"", ServiceAccount="LocalSystem",
            ServiceStart="2", ServiceDependency="NlaSvc",
            TaskExecute=@"C:\Program Files\Amaterasu\AmaterasuHost.exe", TaskArguments="--desktop",
            TaskWorkingDirectory=@"C:\Program Files\Amaterasu",
            TaskUser="S-1-5-21-123-456-789-1001", TaskTriggerUser=@"EXAMPLE\operator", TaskLogon="Interactive", TaskRunLevel="Highest",
            TaskActionCount=1,
            TaskEnabled=true, TaskAtLogon=true, TaskInteractive=true, TaskProtected=true
        };
        static string FixtureSid(string account) {
            if (account == @"EXAMPLE\operator" || account == "S-1-5-21-123-456-789-1001") return "S-1-5-21-123-456-789-1001";
            if (account == @"EXAMPLE\other" || account == "S-1-5-21-123-456-789-1002") return "S-1-5-21-123-456-789-1002";
            return null;
        }
        static bool ValidLegacy(Hosting.LegacyProof proof) => Hosting.VerifyLegacy(
            @"C:\Program Files\Amaterasu",proof,_ => true,_ => true,"LocalSystem",@"EXAMPLE\operator",FixtureSid);
        static void CheckLegacy() {
            var proof = LegacyProof();
            Expect(ValidLegacy(proof), "exact legacy HostService registration accepted");
            Action<string,Action<Hosting.LegacyProof>> mismatch = (label,change) => {
                var bad=LegacyProof(); change(bad); Expect(!ValidLegacy(bad),"legacy mismatch rejected: "+label);
            };
            mismatch("service path", p => p.Image="\"C:\\Elsewhere\\AmaterasuHost.exe\"");
            mismatch("service arguments", p => p.Image="\"C:\\Program Files\\Amaterasu\\AmaterasuHost.exe\" --other");
            mismatch("service account", p => p.ServiceAccount="Administrator");
            mismatch("service startup type", p => p.ServiceStart="3");
            mismatch("service dependency", p => p.ServiceDependency="Other");
            mismatch("missing service account", p => p.ServiceAccount=null);
            mismatch("missing task account", p => p.TaskUser=null);
            mismatch("missing trigger account", p => p.TaskTriggerUser=null);
            mismatch("unresolvable task account", p => p.TaskUser="unmapped account");
            mismatch("desktop executable", p => p.TaskExecute=@"C:\Elsewhere\AmaterasuHost.exe");
            mismatch("desktop arguments", p => p.TaskArguments="--service");
            mismatch("desktop working directory", p => p.TaskWorkingDirectory=@"C:\Elsewhere");
            mismatch("desktop user", p => p.TaskUser=@"EXAMPLE\other");
            mismatch("desktop SID", p => p.TaskUser="S-1-5-21-123-456-789-1002");
            mismatch("logon trigger user", p => p.TaskTriggerUser=@"EXAMPLE\other");
            mismatch("extra task action", p => p.TaskActionCount=2);
            mismatch("task logon type", p => p.TaskLogon="Password");
            mismatch("task run level", p => p.TaskRunLevel="Limited");
            mismatch("task disabled", p => p.TaskEnabled=false);
            mismatch("task trigger", p => p.TaskAtLogon=false);
            mismatch("task principal", p => p.TaskInteractive=false);
            mismatch("task security", p => p.TaskProtected=false);
            Expect(!Hosting.VerifyLegacy(@"C:\Program Files\Amaterasu",proof,_=>false,_=>true,"LocalSystem",@"EXAMPLE\operator",FixtureSid),"missing host executable rejected");
            Expect(!Hosting.VerifyLegacy(@"C:\Program Files\Amaterasu",proof,_=>true,_=>false,"LocalSystem",@"EXAMPLE\operator",FixtureSid),"inaccessible or unprotected install path rejected");
            string statePath=Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.CommonApplicationData),"AmaterasuHost");
            Expect(!Hosting.VerifyLegacy(@"C:\Program Files\Amaterasu",proof,_=>true,path=>path!=statePath,"LocalSystem",@"EXAMPLE\operator",FixtureSid),"unprotected service state rejected");
            Expect(!Hosting.VerifyLegacy(@"C:\Program Files\Amaterasu",null,_=>true,_=>true,"LocalSystem",@"EXAMPLE\operator",FixtureSid),"missing task/service proof rejected");
            CheckLegacyTransition();
        }
        static void CheckLegacyTransition() {
            var values = new Dictionary<string,Hosting.SavedValue>(StringComparer.OrdinalIgnoreCase);
            Action<string,RegistryValueKind,object> put = (name,kind,value) => values[name] =
                new Hosting.SavedValue { Present=true, Kind=kind, Value=value };
            put("BootListener",RegistryValueKind.DWord,1);
            put("HostPeers",RegistryValueKind.MultiString,new[] { "192.0.2.1", "192.0.2.2" });
            put("HostConsoleGamepad",RegistryValueKind.ExpandString,"%EXAMPLE%\\pad");
            put("HostManagedXInput",RegistryValueKind.DWord,1);
            var snapshot = Hosting.ServiceSnapshot.Capture(name => values.ContainsKey(name) ? values[name] : new Hosting.SavedValue());
            string calls = "";
            bool failRemove = false, failNew = false, failRollback = false, failRecovery = false;
            Action<Hosting.ServiceSnapshot,bool> restore = (saved,controls) => {
                calls += controls ? "all " : "config ";
                saved.Restore((name,value) => { if (value.Present) values[name]=value; else values.Remove(name); },controls);
            };
            Action<string,bool,bool,bool> run = (root,remove,discovery,fromSetup) => {
                calls += remove ? "old-remove " : fromSetup ? "new-install " : "old-install ";
                if (remove) {
                    foreach (string name in Hosting.ServiceValues) values.Remove(name);
                    if (failRemove) { failRemove=false; throw new IOException("partial stop"); }
                } else {
                    if (!fromSetup && failRollback) throw new IOException("rollback failed");
                    put("BootListener",RegistryValueKind.DWord,discovery ? 1 : 0);
                    if (fromSetup) put("SetupServiceOwner",RegistryValueKind.String,"new owner");
                    if (fromSetup && failNew) { failNew=false; throw new IOException("new install failed"); }
                }
            };
            var legacy = new Installed { Code=Product.ProductCode, Package=Product.PackageCode,
                Version=new Version("1.0.6"), Root=@"C:\Program Files\Amaterasu", ServiceOwner="", Discovery=true, Lan=true };
            var plan=Plan.For(legacy);
            Func<int,Result> transition = code => Hosting.Transition(plan,step=>{},System.Threading.CancellationToken.None,
                ()=> { calls+="msi "; return Result.Resolve(plan.Action,code); }, (p,installed)=>calls+="protect ",
                (root,remove,discovery)=>Hosting.LegacyRegister(root,remove,discovery,snapshot,run,restore),
                ()=>legacy.WithoutService(), (root,discovery)=>Hosting.LegacyRollback(root,discovery,snapshot,run,restore),
                (root,discovery)=> Hosting.RecoverCurrent(root,discovery,snapshot, verifiedRoot => {
                    calls += "verify-current ";
                    if (failRecovery) throw new IOException("current payload invalid");
                },run,restore,saved => {
                    calls += "discovery ";
                    saved.RestoreDiscovery((name,value) => { if (value.Present) values[name]=value; else values.Remove(name); });
                }));
            Expect(transition(0).Succeeded && calls=="protect old-remove config msi protect config new-install config ",
                "legacy success uses old removal and new setup enrollment");
            Expect((string)values["SetupServiceOwner"].Value=="new owner" && values["HostPeers"].Kind==RegistryValueKind.MultiString,
                "successful enrollment preserves configuration and sets owner");
            calls="";
            Expect(!transition(1603).Succeeded && calls=="protect old-remove config msi protect old-remove config old-install all ",
                "failed MSI uses historical rollback rather than setup enrollment");
            Expect(!values.ContainsKey("SetupServiceOwner") && (int)values["BootListener"].Value==1 &&
                values["HostConsoleGamepad"].Kind==RegistryValueKind.ExpandString &&
                (string)values["HostConsoleGamepad"].Value=="%EXAMPLE%\\pad" &&
                ((string[])values["HostPeers"].Value).SequenceEqual(new[] { "192.0.2.1", "192.0.2.2" }) &&
                !values.ContainsKey("PreloginClient"), "rollback restores typed, unexpanded and absent values");
            calls=""; failRemove=true;
            Reject(()=>transition(0),"partial legacy removal is reported");
            Expect(calls=="protect old-remove config protect old-remove config old-install all " &&
                !values.ContainsKey("SetupServiceOwner"),"partial removal uses legacy rollback without owner");
            calls=""; failNew=true;
            var recovered = transition(0);
            Expect(!recovered.Succeeded && recovered.Diagnostic.Contains("new install failed") &&
                recovered.Notice.Contains("previous Always-on settings were restored") &&
                calls=="protect old-remove config msi protect config new-install all verify-current config new-install config discovery " &&
                (string)values["SetupServiceOwner"].Value=="new owner" &&
                values["HostConsoleGamepad"].Kind==RegistryValueKind.ExpandString &&
                (int)values["BootListener"].Value==1,
                "failed enrollment recovers previous mode with verified current payload");
            calls=""; failNew=true; failRecovery=true;
            var unrecovered = transition(0);
            Expect(!unrecovered.Succeeded && unrecovered.Diagnostic.Contains("new install failed") &&
                unrecovered.Diagnostic.Contains("current payload invalid") &&
                calls=="protect old-remove config msi protect config new-install all verify-current " &&
                !values.ContainsKey("SetupServiceOwner") && (int)values["BootListener"].Value==1,
                "failed enrollment and failed recovery report both errors without setup ownership");
            failRecovery=false; calls="";
            Hosting.LegacyRollback(plan.Root,false,snapshot,run,restore);
            Expect(calls=="old-remove config old-install all " && (int)values["BootListener"].Value==1,
                "rollback passes original discovery flag and restores exact saved value");
            calls=""; failRollback=true;
            var failed=transition(1603);
            Expect(!failed.Succeeded && failed.Diagnostic.Contains("rollback failed") &&
                !values.ContainsKey("SetupServiceOwner"),"rollback failure is reported without claiming setup ownership");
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
                // Initialize the older machine store, replace only the installer
                // seed and exercise the actual verifier without starting a host.
                string upgrade = Path.Combine(root, "upgrade");
                string bundle = Path.Combine(upgrade, "signed", "vibeshine-core");
                Directory.CreateDirectory(Path.Combine(bundle, "objects"));
                File.Copy(Path.Combine(input, "vibeshine-core.exe"), Path.Combine(upgrade, "vibeshine-core.exe"));
                foreach (string directory in new[]{source,feed}) {
                    foreach (string file in Directory.GetFiles(directory))
                        File.Copy(file, Path.Combine(bundle, Path.GetFileName(file)), true);
                    foreach (string file in Directory.GetFiles(Path.Combine(directory,"objects")))
                        File.Copy(file, Path.Combine(bundle, "objects", Path.GetFileName(file)), true);
                    Expect(FirstStart.StageBundle(upgrade) == (directory == feed), "only a newer bundle is staged");
                }
                Expect(!FirstStart.StageBundle(upgrade), "pending bundle is not replaced");
                FirstStart.Run(upgrade, "generation rollback");
                Expect(!FirstStart.StageBundle(upgrade), "cancelled bundle respects the sequence floor");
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
            CheckLegacy();
            CheckReleases();
            CheckBinary(args[0]);
            CheckHandoff();
            if (args.Length == 4) CheckSeed(args[2], args[3]);
            return 0;
        }
    }
}
