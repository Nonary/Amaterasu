// Create one component per file. Relative paths, not workstation directories or
// enumeration order, determine identities. Never harvest a live installation.
using System;
using System.Collections.Generic;
using System.Globalization;
using System.IO;
using System.Linq;
using System.Runtime.InteropServices;
using System.Security.Cryptography;
using System.Text;
using System.Text.RegularExpressions;
using System.Web.Script.Serialization;
using System.Xml.Linq;

internal sealed class Package {
    public string Name, DisplayName, Folder, Version, PackageVersion, UpgradeCode, Launcher, NetworkProgram;
    bool Host => Name == "Amaterasu";
    readonly XNamespace wix = "http://wixtoolset.org/schemas/v4/wxs";
    readonly XNamespace fw = "http://wixtoolset.org/schemas/v4/wxs/firewall";
    readonly SortedDictionary<string, string> files = new SortedDictionary<string, string>(StringComparer.Ordinal);
    readonly Dictionary<string,XElement> dirs = new Dictionary<string,XElement>();
    XElement product, core, desktop, network;
    string code, hash;
    string Key => @"SOFTWARE\" + DisplayName + @"\Setup";
    static readonly UTF8Encoding Utf8 = new UTF8Encoding(false);

    static string Hex(byte[] data) => BitConverter.ToString(data).Replace("-", "");
    static byte[] Digest(string text) {
        using (var sha = SHA256.Create()) return sha.ComputeHash(Utf8.GetBytes(text));
    }
    static string Sha(string path) {
        using (var stream = File.OpenRead(path))
        using (var sha = SHA256.Create()) return Hex(sha.ComputeHash(stream));
    }
    string Id(string type, string path) => type + Hex(Digest(path.ToLowerInvariant())).Substring(0, 30);
    string GuidFor(string label) {
        var b = Digest(UpgradeCode + "|" + label.ToLowerInvariant()).Take(16).ToArray();
        b[7] = (byte)((b[7] & 15) | 128);
        b[8] = (byte)((b[8] & 63) | 128);
        return new Guid(b).ToString("B").ToUpperInvariant();
    }

    void Collect(string dir, string prefix) {
        if ((File.GetAttributes(dir) & FileAttributes.ReparsePoint) != 0)
            throw new IOException("Unexpected link: " + dir);
        foreach (var entry in new DirectoryInfo(dir).GetFileSystemInfos()) {
            string part = entry.Name;
            string rel = prefix + part;
            if ((entry.Attributes & FileAttributes.ReparsePoint) != 0 ||
                !Regex.IsMatch(part, @"^[a-zA-Z0-9_@.+() -]+$") || part.EndsWith(".") || part.EndsWith(" "))
                throw new IOException("Unexpected package entry: " + rel);
            if (entry is DirectoryInfo) {
                Collect(entry.FullName, rel + "/");
                continue;
            }
            string lower = rel.ToLowerInvariant();
            if (Regex.IsMatch(lower, @"(^|/)(portable\.dat|data|logs?|profiles?|config|users?|cache|state)(/|$)|\.(sqlite.*|db|log|pair|pem|key|pfx|pending|ini|conf|dmp|bak|tmp|lnk|zip|pdb)$"))
                throw new IOException("Unexpected runtime state: " + rel);
            bool expected = Host ?
                Regex.IsMatch(lower, @"^(drivers/(display/sunshinevirtualdisplaydriver\.(cat|dll|inf)|usbip/(usbip2_(ude|filter)\.(cat|sys|inf)|release-lock\.json|license\.txt))|signed/vibeshine-core/((root|roots|release)\.json|objects/[0-9a-f]{64})|docs/.+\.(md|txt)|licenses/.+\.txt|addons/amaterasuseat\.addon64|amaterasu-worker\.ps1|managedseatcontroller\.(cs|ps1)|set-multiseataccount\.ps1|ownerrecovery\.ps1|(amaterasu(-seat)?|streaming-host-(display|remote-hdr))\.exe|vibeshine-core\.exe|amaterasu\.cmd|start-multiuser\.ps1|start-profilegame\.ps1|childdesktop\.cs|install-displayservice\.ps1|getting started\.txt|readme\.txt)$") :
                Regex.IsMatch(lower, @"^(tsuki(-ui-backend)?\.exe|[^/]+\.dll|license[^/]*(/.*)?|core-plugins/[^/]+\.(json|dll)|ui/(tsuki\.exe|license[^/]*|inter-ofl\.txt|[^/]+\.dll|core-plugins/[^/]+\.(json|rcc)|(generic|iconengines|imageformats|networkinformation|platforms|qml|qmltooling|tls|translations)/(.+\.(dll|png|qml|qm|qmltypes|js)|.+/qmldir)))$");
            // Optional SDK helpers have fixed locations and the same x64 PE checks as the backend.
            if (lower == "installerupdates.exe" || lower == "libexec/streaming-peer-worker.exe" || (Host && (lower == "vibeshine-module-state.exe" || lower == "workerlibrary.exe" || lower == "amaterasuhost.exe" || lower == "hostservice.ps1")))
                expected = true;
            if (!expected) throw new IOException("Unexpected file in stage: " + rel);
            if (lower.EndsWith(".sys") || lower.EndsWith(".exe") || lower.EndsWith(".dll") || lower.EndsWith(".addon64")) {
                using (var reader = new BinaryReader(File.OpenRead(entry.FullName))) {
                    if (reader.ReadUInt16() != 0x5a4d) throw new IOException("Invalid PE: " + rel);
                    reader.BaseStream.Position = 60;
                    reader.BaseStream.Position = reader.ReadUInt32();
                    if (reader.ReadUInt32() != 0x4550 || reader.ReadUInt16() != 0x8664)
                        throw new IOException("Not x64: " + rel);
                }
            }
            files.Add(rel, entry.FullName);
        }
    }

    // The producer and installed shell authenticate the envelopes. Also ensure
    // that staging did not substitute the bootstrap or lose any signed bytes.
    sealed class Envelope { public string signed; }
    sealed class Selection { public string project, platform; public Envelope[] modules; }
    sealed class Artifact { public string sha256, kind, file; public long size; }
    int imageTail;
    void CheckSelection() {
        const string seed = "signed/vibeshine-core/";
        if (Sha(files["vibeshine-core.exe"]) != "D7D19582E9E44FD49D7702B9ACF3DD11F6C9A790694FCE84CB3DDE1A261235C7" ||
            Sha(files[seed+"root.json"]) != "0ED2B961F51FE35CEC97882042B0793B3522E3AD9C5AC9FD4D0DDFD32FCC4961")
            throw new IOException("Unexpected Amaterasu launcher or root.");
        var json = new JavaScriptSerializer();
        var envelope = json.Deserialize<Envelope>(File.ReadAllText(files[seed+"release.json"]));
        var release = json.Deserialize<Selection>(envelope.signed);
        if (release.platform != "x86_64-windows" || release.project != "amaterasu.host" || release.modules.Length == 0)
            throw new IOException("Wrong signed selection.");
        var objects = new HashSet<string>(StringComparer.Ordinal);
        foreach (var item in release.modules) {
            var module = json.Deserialize<Artifact>(item.signed);
            if (module.kind != "data")
                imageTail = Math.Max(imageTail, @"\generations\\vibeshine-core\\".Length + 128 + module.file.Length);
            string name = seed+"objects/"+module.sha256;
            if (!Regex.IsMatch(module.sha256, "^[0-9a-f]{64}$") || !files.ContainsKey(name) ||
                new FileInfo(files[name]).Length != module.size || Sha(files[name]) != module.sha256.ToUpperInvariant())
                throw new IOException("Missing or damaged signed object.");
            objects.Add(name);
        }
        if (!objects.SetEquals(files.Keys.Where(k => k.StartsWith(seed+"objects/", StringComparison.OrdinalIgnoreCase))))
            throw new IOException("Unexpected signed object.");
    }

    void CheckStage() {
        string[] required = Host ?
            new[] { "AmaterasuHost.exe", "HostService.ps1", "OwnerRecovery.ps1", "WorkerLibrary.exe", "InstallerUpdates.exe", "vibeshine-module-state.exe", "Amaterasu.cmd", "vibeshine-core.exe", "streaming-host-display.exe", "streaming-host-remote-hdr.exe",
                "Getting started.txt", "drivers/Display/SunshineVirtualDisplayDriver.cat", "drivers/Display/SunshineVirtualDisplayDriver.inf",
                "drivers/Display/SunshineVirtualDisplayDriver.dll", "drivers/USBIP/usbip2_ude.cat",
                "drivers/USBIP/usbip2_ude.inf", "drivers/USBIP/usbip2_ude.sys", "drivers/USBIP/usbip2_filter.cat",
                "drivers/USBIP/usbip2_filter.inf", "drivers/USBIP/usbip2_filter.sys", "drivers/USBIP/release-lock.json",
                "drivers/USBIP/LICENSE.txt", "Start-Multiuser.ps1", "Start-ProfileGame.ps1", "Amaterasu-Worker.ps1", "ChildDesktop.cs", "Install-DisplayService.ps1", "addons/AmaterasuSeat.addon64",
                "signed/vibeshine-core/root.json", "signed/vibeshine-core/release.json",
                "docs/multiuser.md", "docs/NOTICES.txt", "licenses/FFmpeg-LICENSE.txt",
                "licenses/FFmpeg-README.txt", "licenses/Opus-COPYING.txt", "README.txt" } :
            new[] { "tsuki.exe", "tsuki-ui-backend.exe", "streaming-client-pyro.dll", "SDL2.dll",
                "UI/Qt6Core.dll", "UI/Qt6Quick.dll", "UI/SDL3.dll", "UI/platforms/qwindows.dll",
                "UI/platforms/qoffscreen.dll", "core-plugins/video-pacing.json", "core-plugins/core.vrr.dll",
                "UI/core-plugins/launcher-ui.json", "UI/core-plugins/core.launcher-ui.rcc", "UI/LICENSE",
                "UI/Inter-OFL.txt", "UI/msvcp140.dll", "UI/vcruntime140.dll", "vcruntime140.dll", "msvcp140.dll" };
        var runtime = Host ? new[] { Launcher } :
            new[] { Launcher, "avcodec-63.dll", "avutil-61.dll", "libopus-0.dll", "swresample-7.dll", "swscale-10.dll" };
        foreach (string rel in required.Concat(runtime)) {
            if (!files.ContainsKey(rel) || new FileInfo(files[rel]).Length == 0)
                throw new IOException("Missing dependency: " + rel);
        }
        if (Host) CheckSelection();
        if (!Host && Sha(files["tsuki.exe"]) != Sha(files["tsuki-ui-backend.exe"]))
            throw new IOException("The launcher companion must match the backend.");
        if (files.Count != files.Keys.Distinct(StringComparer.OrdinalIgnoreCase).Count())
            throw new IOException("Case-insensitive collision in stage.");
    }

    XElement E(string tag, params object[] content) => new XElement(wix + tag, content);
    static XAttribute A(string name, object value) => new XAttribute(name, value);
    XElement Feature(string id, int level) {
        var feature = E("Feature", A("Id", id), A("Level", level), A("Title", id));
        product.Add(feature);
        return feature;
    }
    XElement Component(XElement parent, XElement feature, string name) {
        string id = Id("C", name);
        var comp = E("Component", A("Id", id), A("Guid", GuidFor("component:" + (Host ? Folder + "/" : "") + name)), A("Bitness","always64"));
        parent.Add(comp);
        feature.Add(E("ComponentRef", A("Id", id)));
        return comp;
    }
    XElement DirectoryFor(string relative) {
        XElement result;
        if (dirs.TryGetValue(relative, out result)) return result;
        int split = relative.LastIndexOf('/');
        var parent = DirectoryFor(split < 0 ? "" : relative.Substring(0, split));
        result = E("Directory", A("Id", Id("D", relative)), A("Name", relative.Substring(split + 1)));
        parent.Add(result);
        return dirs[relative] = result;
    }
    XElement Anchor(string name, string value) => E("RegistryValue", A("Root","HKLM"), A("Key",Key),
        A("Name",name), A("Value",value), A("Type","string"), A("KeyPath","yes"));
    void Shortcut(string directory, XElement feature, string id) {
        var parent = E("StandardDirectory", A("Id",directory));
        product.Add(parent);
        var comp = Component(parent, feature, id);
        comp.Add(Anchor(id, "1"));
        if (id == "StartMenuLink") {
            if (Host) comp.Add(E("Shortcut", A("Id","PluginLink"), A("Name",DisplayName + " plugins"),
                A("Target","[#" + Id("F", "WorkerLibrary.exe") + "]"), A("WorkingDirectory","INSTALLFOLDER"),
                A("Icon","Product.ico")));
            comp.Add(E("Shortcut", A("Id","UpdateLink"), A("Name",DisplayName + " updates"),
                A("Target","[#" + Id("F", "InstallerUpdates.exe") + "]"), A("WorkingDirectory","INSTALLFOLDER"),
                A("Icon","Product.ico")));
        }
        comp.Add(E("Shortcut", A("Id",id), A("Name",DisplayName), A("Target","[#" + Id("F", Launcher) + "]"),
            A("WorkingDirectory", Host ? "INSTALLFOLDER" : Id("D","UI")), A("Icon","Product.ico")));
    }
    void Author() {
        code = GuidFor("version:" + PackageVersion + ":" + hash);
        product = E("Package", A("Name", DisplayName), A("Manufacturer", Name + " Project"),
            A("Language",1033), A("ProductCode",code), A("UpgradeCode","{" + UpgradeCode + "}"),
            A("Version",PackageVersion), A("Scope","perMachine"), A("InstallerVersion",500));
        product.Add(E("MajorUpgrade", A("Schedule","afterInstallInitialize"),
            A("DowngradeErrorMessage","A newer version of " + DisplayName + " is installed. Use that version of Setup.")));
        // A different build with this MSI triplet must not coexist, even
        // when the MSI is extracted and run outside the bootstrapper.
        product.Add(E("Upgrade", A("Id","{" + UpgradeCode + "}"),
            E("UpgradeVersion", A("Minimum", PackageVersion), A("Maximum", PackageVersion),
                A("IncludeMinimum","yes"), A("IncludeMaximum","yes"), A("OnlyDetect","yes"), A("Property","SAMEVERSION"))));
        product.Add(E("Launch", A("Condition","Installed OR NOT SAMEVERSION"),
            A("Message","Another build of this version is installed. Use its original setup file or a newer version.")));
        product.Add(E("MediaTemplate", A("EmbedCab","yes"), A("CompressionLevel","medium")));
        // A later wrapper can validate every recovered file against the
        // registered build, including files removed by a newer version.
        product.Add(E("Binary", A("Id","SetupManifest"), A("SourceFile","files.sha256")));
        product.Add(E("Icon", A("Id","Product.ico"), A("SourceFile","brand.ico")));
        foreach (var field in new[] { "ARPPRODUCTICON=Product.ico", "ARPNOMODIFY=1", "ARPNOREPAIR=1",
                "MSIRESTARTMANAGERCONTROL=Disable", "MSIDISABLERMRESTART=1", "REBOOT=ReallySuppress" }) {
            var kv = field.Split('=');
            product.Add(E("Property", A("Id",kv[0]), A("Value",kv[1])));
        }
        product.Add(E("Property", A("Id","NATIVEBUILD"), E("RegistrySearch",
            A("Id","BuildSearch"), A("Root","HKLM"), A("Bitness","always64"),
            A("Key",@"SOFTWARE\Microsoft\Windows NT\CurrentVersion"), A("Name","CurrentBuildNumber"), A("Type","raw"))));
        product.Add(E("Launch", A("Condition","Installed OR (VersionNT64 AND NATIVEBUILD >= 19041)"),
            A("Message","This package requires 64-bit Windows 10 (build 19041) or later.")));
        product.Add(E("SetProperty", A("Id","ARPINSTALLLOCATION"), A("Value","[INSTALLFOLDER]"), A("After","CostFinalize")));
        core = Feature("Core", 1);
        desktop = Feature("DesktopShortcut", 2);
        network = Feature("LocalNetwork", 1);
        product.Add(E("Property", A("Id","INSTALLFOLDER"), A("Secure","yes")));
        var root = dirs[""] = E("Directory", A("Id","INSTALLFOLDER"), A("Name",Folder));
        product.Add(E("StandardDirectory", A("Id","ProgramFiles64Folder"), root));
        foreach (var pair in files) {
            var dir = DirectoryFor(Path.GetDirectoryName(pair.Key).Replace('\\','/'));
            var component = Component(dir,core,pair.Key);
            component.Add(E("File", A("Id", Id("F", pair.Key)), A("Name", Path.GetFileName(pair.Key)),
                A("Source", pair.Value), A("KeyPath","yes")));
            // Some Windows Installer implementations retain newer-version
            // CRT DLLs on removal. Only remove the owned app-local copies.
            if (!Host && Regex.IsMatch(Path.GetFileName(pair.Key), @"^(msvcp140.*|vcruntime140.*|concrt140)\.dll$"))
                component.Add(E("RemoveFile",A("Id",Id("R",pair.Key)),A("Name",Path.GetFileName(pair.Key)),A("On","uninstall")));
        }
        product.Add(E("Property", A("Id","SETUPSHA256"), A("Secure","yes")));
        Component(root, core, "setupSource").Add(Anchor("SourceSHA256","[SETUPSHA256]"));
        Shortcut("ProgramMenuFolder", core, "StartMenuLink");
        Shortcut("DesktopFolder", desktop, "DesktopLink");
        var rules = Component(root, network, "network");
        rules.Add(Anchor("Network","1"));
        if (Host) {
            // Prevent a direct MSI uninstall from leaving a privileged
            // service or scheduled task pointing at a removed directory.
            product.Add(E("Property", A("Id","HOSTENROLLED"), E("RegistrySearch",
                A("Id","HostRegistration"), A("Root","HKLM"), A("Bitness","always64"),
                A("Key",Key), A("Name","BootListener"), A("Type","raw"))));
            product.Add(E("Launch", A("Condition","NOT HOSTENROLLED"),
                A("Message","Use Amaterasu Setup to stop Always-on before changing this installation.")));
            Component(root,core,"setupFolder").Add(Anchor("InstallFolder","[INSTALLFOLDER]"));
            // Driver packages are part of Core. Install with the machine MSI
            // transaction's elevation, never on removal or failed upgrades.
            product.Add(E("Property", A("Id","SETUPDRIVERS"), A("Secure","yes"), A("Value","1")));
            product.Add(E("Property", A("Id","SETUPRECOVERY"), A("Secure","yes")));
            Component(root,core,"setupDrivers").Add(Anchor("Drivers","[SETUPDRIVERS]"));
            product.Add(E("SetProperty", A("Id","ConfigureStreamingDrivers"), A("Value","[INSTALLFOLDER]"),
                A("Before","ConfigureStreamingDrivers"), A("Sequence","execute")));
            product.Add(E("Binary",A("Id","DriverActions"),A("SourceFile","DriverActions.dll")));
            product.Add(E("CustomAction", A("Id","ConfigureStreamingDrivers"), A("BinaryRef","DriverActions"),
                A("DllEntry","ConfigureStreamingDrivers"), A("Execute","commit"), A("Impersonate","no"),
                A("Return","check")));
            product.Add(E("InstallExecuteSequence",E("Custom", A("Action","ConfigureStreamingDrivers"),
                A("Before","InstallFinalize"),A("Condition","SETUPDRIVERS = \"1\" AND NOT SETUPRECOVERY AND (&Core = 3) AND NOT (REMOVE ~= \"ALL\")"))));
        }
        foreach (string protocol in new[] { "tcp", "udp" }) {
            rules.Add(new XElement(fw + "FirewallException", A("Id","Lan" + protocol),
                A("Name",DisplayName + " LAN (" + protocol.ToUpperInvariant() + ")"),
                A("Scope","localSubnet"), A("Profile","private"), A("Protocol", protocol), A("IgnoreFailure","yes"),
                A("Program","[#" + Id("F",NetworkProgram) + "]")));
        }
        var doc = new XDocument(E("Wix",new XAttribute(XNamespace.Xmlns + "fire",fw),product));
        doc.Save("Product.wxs");
    }
    [DllImport("msi.dll",CharSet=CharSet.Unicode)]
    static extern uint MsiGetSummaryInformation(uint db, string path, uint count, out uint handle);
    [DllImport("msi.dll",CharSet=CharSet.Unicode)]
    static extern uint MsiSummaryInfoSetProperty(uint handle, uint id, uint type, int number, IntPtr time, string value);
    [DllImport("msi.dll",CharSet=CharSet.Unicode)]
    static extern uint MsiSummaryInfoSetProperty(uint handle, uint id, uint type, int number, ref long time, string value);
    [DllImport("msi.dll")] static extern uint MsiSummaryInfoPersist(uint handle);
    [DllImport("msi.dll")] static extern uint MsiCloseHandle(uint handle);
    static void Check(uint status) {
        if (status != 0) throw new System.ComponentModel.Win32Exception((int)status);
    }

    // WiX generates fresh package codes and creation times by default. Bind
    // the code to the exact input manifest and package authoring instead.
    void Normalize(string msi) {
        uint summary;
        Check(MsiGetSummaryInformation(0, Path.GetFullPath(msi), 3, out summary));
        try {
            long epoch = new DateTime(2020,1,1,0,0,0,DateTimeKind.Utc).ToFileTimeUtc();
            Check(MsiSummaryInfoSetProperty(summary,9,30,0,IntPtr.Zero,GuidFor("package:"+hash)));
            Check(MsiSummaryInfoSetProperty(summary,12,64,0,ref epoch,null));
            Check(MsiSummaryInfoSetProperty(summary,13,64,0,ref epoch,null));
            Check(MsiSummaryInfoPersist(summary));
        } finally { MsiCloseHandle(summary); }
        // Structured Storage stamps the root directory entry separately
        // on commit. Only normalize its modification FILETIME, before signing.
        using (var stream = File.Open(msi,FileMode.Open,FileAccess.ReadWrite,FileShare.None))
        using (var reader = new BinaryReader(stream)) {
            if (reader.ReadUInt64() != 0xe11ab1a1e011cfd0UL) throw new InvalidDataException("Not a compound file");
            stream.Position = 30;
            ushort shift = reader.ReadUInt16();
            if (shift != 9 && shift != 12) throw new InvalidDataException("Unexpected compound sector size");
            stream.Position = 48;
            long rootOffset = (reader.ReadUInt32() + 1L) << shift;
            stream.Position = rootOffset;
            if (Encoding.Unicode.GetString(reader.ReadBytes(20)) != "Root Entry")
                throw new InvalidDataException("Missing MSI root entry");
            stream.Position = rootOffset + 66;
            if (reader.ReadByte() != 5) throw new InvalidDataException("Unexpected root storage type");
            stream.Position = rootOffset + 108;
            stream.Write(new byte[8],0,8);
        }
    }
    static string Q(string s) => "\"" + s.Replace("\\","\\\\").Replace("\"","\\\"") + "\"";
    void Generate() {
        var result = new StringBuilder();
        result.AppendLine("using System.Reflection;");
        result.AppendLine("[assembly: AssemblyTitle(" + Q(DisplayName + " Setup") + ")]");
        result.AppendLine("[assembly: AssemblyProduct(" + Q(DisplayName) + ")]");
        result.AppendLine("[assembly: AssemblyVersion(" + Q(PackageVersion + ".0") + ")]");
        result.AppendLine("[assembly: AssemblyFileVersion(" + Q(PackageVersion + ".0") + ")]");
        result.AppendLine("[assembly: AssemblyInformationalVersion(" + Q(Version) + ")]");
        result.AppendLine("namespace StreamSetup { internal static class Product {");
        foreach (var kv in new Dictionary<string,string> {
            {"Name",Name},{"DisplayName",DisplayName},{"Folder", Folder},{"Version",Version},
            {"PackageVersion",PackageVersion},{"Launcher",Launcher.Replace('/','\\')},{"ProductCode",code},
            {"UpgradeCode","{" + UpgradeCode + "}"},{"PackageCode",GuidFor("package:"+hash)},
            {"Hash",Sha("Payload.msi")},{"Key",Key},{"NetworkProgram",NetworkProgram.Replace('/','\\')}}) {
            result.AppendLine("internal const string " + kv.Key + " = " + Q(kv.Value) + ";");
        }
        result.AppendLine("internal static readonly bool Host = " + (Host ? "true" : "false") + ";");
        result.AppendLine("internal const int ImageTail = " + imageTail + ";");
        result.AppendLine("internal const long Bytes = " + files.Values.Sum(p=>new FileInfo(p).Length) + "L;");
        result.AppendLine("} }");
        File.WriteAllText("Product.g.cs", result.ToString(), Utf8);
    }
    static int Main(string[] args) {
        try {
            var spec = File.ReadAllText("Product.json");
            var p = new JavaScriptSerializer().Deserialize<Package>(spec);
            var version = new Version(p.PackageVersion);
            if (version.Build < 0 || version.Revision != -1 || version.Build > 65535 || version.Minor > 255 || version.Major > 255)
                throw new InvalidDataException("Use an MSI version of major.minor.build.");
            p.Collect(Path.GetFullPath("payload"), "");
            p.CheckStage();
            string manifest = string.Concat(p.files.Select(f => Sha(f.Value) + "  " + f.Key + "\n"));
            p.hash = Hex(Digest(manifest + (p.Host ? Sha("DriverActions.dll") : "")));
            if (args[0] == "author") {
                p.Author();
                File.WriteAllText("files.sha256",manifest,Utf8);
            } else {
                if (File.ReadAllText("files.sha256") != manifest)
                    throw new IOException("Payload changed while WiX was binding.");
                p.code = p.GuidFor("version:" + p.PackageVersion + ":" + p.hash);
                p.hash = Hex(Digest(spec.Replace("\r\n","\n") + "\n" + Sha("brand.ico") + "\n" + manifest +
                    (p.Host ? Sha("DriverActions.dll") : "") +
                    File.ReadAllText("Product.wxs").Replace(Path.GetFullPath("payload"),"PAYLOAD")));
                p.Normalize("Payload.msi");
                p.Generate();
            }
            Console.WriteLine("{0} {1}, {2} files, ProductCode {3}", p.DisplayName, p.Version, p.files.Count, p.code);
            return 0;
        } catch (Exception error) { Console.Error.WriteLine(error); return 1; }
    }
}
