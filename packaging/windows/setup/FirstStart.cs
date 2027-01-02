using System;
using System.Diagnostics;
using System.IO;
using System.Net;
using System.Runtime.Serialization;
using System.Runtime.Serialization.Json;
using System.Text;
using System.Text.RegularExpressions;
using System.Threading;

namespace StreamSetup {
    // A frozen shell cannot inspect an offer until it has a valid selection.
    // Initialize an empty machine store beside a copy of the installed verifier.
    // Never edit the MSI seed, or replace an existing selection or its history.
    internal static class FirstStart {
        const string Feed = "https://github.com/Nonary/Amaterasu-Modules/releases/download/host-v1-windows-x64/";
        const string Pin = "0ed2b961f51fe35cec97882042b0793b3522e3ad9c5ac9fd4d0ddfd32fcc4961";
        const string Core = "vibeshine-core";
        const int MetadataLimit = 4 << 20;

        [DataContract] sealed class Envelope { [DataMember] public string signed { get; set; } }
        [DataContract] sealed class Release {
            [DataMember] public string platform { get; set; }
            [DataMember] public string project { get; set; }
            [DataMember] public ulong sequence { get; set; }
            [DataMember] public Envelope[] modules { get; set; }
        }
        [DataContract] sealed class ObjectInfo {
            [DataMember] public string sha256 { get; set; }
            [DataMember] public long size { get; set; }
        }
        static T Decode<T>(byte[] data) {
            using (var input = new MemoryStream(data))
                return (T)new DataContractJsonSerializer(typeof(T)).ReadObject(input);
        }
        static T Body<T>(Envelope envelope) => Decode<T>(Encoding.UTF8.GetBytes(envelope.signed));
        static Release Read(string path) => Body<Release>(Decode<Envelope>(File.ReadAllBytes(path)));

        [DataContract] sealed class Selection {
            [DataMember(IsRequired=true)] public ulong sequence_floor { get; set; }
            [DataMember(IsRequired=true)] public object pending { get; set; }
        }

        internal static void Run(string root, string args) {
            Execute(root, args, Stream.Null);
        }
        static void Execute(string root, string args, Stream output) {
            var start = new ProcessStartInfo(Path.Combine(root, Core + ".exe"), args) {
                UseShellExecute = false, WorkingDirectory = root, CreateNoWindow = true,
                RedirectStandardOutput = true
            };
            using (var process = Process.Start(start)) {
                process.StandardOutput.BaseStream.CopyTo(output);
                process.WaitForExit();
                if (process.ExitCode != 0) throw new IOException("The installed host rejected " + args + ".");
            }
        }
        static void Fetch(string name, string path, long limit) {
            using (var file = new FileStream(path, FileMode.CreateNew, FileAccess.Write, FileShare.None))
                ReleaseDownload.Fetch(Feed + name, file, limit, CancellationToken.None);
        }

        // Network metadata is untrusted. Only bounded digest basenames can
        // influence downloads. The pinned shell authenticates the full graph
        // and hashes all objects before the new store becomes visible.
        internal static void Initialize(string root, Action<string,string,long> fetch, Action<string,string> verify) {
            string source = Path.Combine(root, "signed", Core);
            string store = Path.Combine(root, "generations", Pin, Core);
            if (File.Exists(Path.Combine(store, "selection.json"))) return;
            string temp = Directory.CreateDirectory(Path.Combine(root, ".init-" + Path.GetRandomFileName())).FullName;
            try {
                string seed = Directory.CreateDirectory(Path.Combine(temp, "signed", Core)).FullName;
                string metadata = Path.Combine(seed, "release.json");
                fetch("release.json", metadata, MetadataLimit);
                var release = Read(metadata);
                if (release.project != "amaterasu.host" || release.platform != "x86_64-windows" ||
                    release.sequence < Read(Path.Combine(source, "release.json")).sequence ||
                    release.modules == null || release.modules.Length == 0 || release.modules.Length > 256)
                    throw new InvalidDataException("Unexpected or outdated host release.");
                string objects = Directory.CreateDirectory(Path.Combine(seed, "objects")).FullName;
                long remaining = 1L << 30;
                foreach (var envelope in release.modules) {
                    var item = Body<ObjectInfo>(envelope);
                    if (!Regex.IsMatch(item.sha256 ?? "", @"\A[a-f0-9]{64}\z") ||
                        item.size <= 0 || item.size > 512L << 20 || (remaining -= item.size) < 0)
                        throw new InvalidDataException("Invalid host release object.");
                    string target = Path.Combine(objects, item.sha256);
                    if (File.Exists(target)) continue;
                    string local = Path.Combine(source, "objects", item.sha256);
                    if (File.Exists(local)) File.Copy(local, target);
                    else fetch(item.sha256, target, item.size);
                    if (new FileInfo(target).Length != item.size) throw new IOException("Incomplete host download.");
                }
                File.Copy(Path.Combine(root, Core + ".exe"), Path.Combine(temp, Core + ".exe"));
                foreach (string name in new[] { "root.json", "roots.json" }) {
                    string path = Path.Combine(source, name);
                    if (File.Exists(path)) File.Copy(path, Path.Combine(seed, name));
                }
                verify(temp, "generation status");
                string verified = Path.Combine(temp, "generations", Pin, Core);
                if (!File.Exists(Path.Combine(verified, "selection.json"))) throw new IOException("Missing verified selection.");
                Directory.CreateDirectory(Path.GetDirectoryName(store));
                if (!Directory.Exists(store)) {
                    Directory.Move(verified, store);
                } else {
                    // An earlier direct launch of an expired package can leave
                    // only the lock. Never replace an existing record or image.
                    using (File.Open(Path.Combine(store, "selection.lock"), FileMode.OpenOrCreate,
                        FileAccess.ReadWrite, FileShare.None)) {
                        if (File.Exists(Path.Combine(store, "selection.json"))) return;
                        foreach (var image in Directory.GetDirectories(verified))
                            Directory.Move(image, Path.Combine(store, Path.GetFileName(image)));
                        foreach (var lease in Directory.GetFiles(verified, ".in-use-*"))
                            File.Move(lease, Path.Combine(store, Path.GetFileName(lease)));
                        File.Move(Path.Combine(verified, "selection.json"), Path.Combine(store, "selection.json"));
                    }
                }
            } finally {
                Directory.Delete(temp, true);
            }
        }
        // The machine journal survives MSI upgrades. Offer only the bundled
        // selection and let the installed verifier enforce trust and rollback.
        internal static bool StageBundle(string root) {
            string seed = Path.Combine(root, "signed", Core);
            using (var output = new MemoryStream()) {
                Execute(root, "generation status", output);
                var state = Decode<Selection>(output.ToArray());
                if (state.pending != null || Read(Path.Combine(seed, "release.json")).sequence <= state.sequence_floor)
                    return false;
            }
            Run(root, "generation stage \"" + seed + "\"");
            return true;
        }
        internal static void Prepare(string root) {
            string store = Path.Combine(root, "generations", Pin, Core);
            bool existing = File.Exists(Path.Combine(store, "selection.json"));
            if (!existing) {
                Console.WriteLine("Preparing signed Amaterasu modules…");
                try { Initialize(root, Fetch, Run); }
                catch (Exception error) when (error is WebException || error is IOException ||
                    error is InvalidDataException || error is SerializationException) {
                    Console.Error.WriteLine("Online setup unavailable. Checking the bundled release. " + error.Message);
                    // A failed offline attempt must not leave a selection.lock
                    // in the live store that blocks a subsequent online retry.
                    try {
                        Initialize(root, (name, path, limit) => {
                            if (name != "release.json") throw new IOException("Missing bundled object.");
                            File.Copy(Path.Combine(root, "signed", Core, name), path);
                        }, Run);
                    } catch (Exception offline) when (offline is IOException || offline is InvalidDataException ||
                        offline is SerializationException) {
                        throw new IOException("No current signed host release could be initialized. Check your connection and system clock, then retry Amaterasu or run a newer setup.");
                    }
                }
            }
            if (existing) {
                try { StageBundle(root); }
                catch (Exception error) when (error is IOException || error is UnauthorizedAccessException ||
                    error is SerializationException || error is System.ComponentModel.Win32Exception) {
                    // A reader cannot change the machine store. Expired media must
                    // also leave the last verified selection available offline.
                    Console.Error.WriteLine("Bundled host update unavailable. " + error.Message);
                }
            }
            if (Environment.GetEnvironmentVariable("STREAMING_MODULES") != null) return;
            try {
                ReleaseChannel.Apply(channel => Run(root, "modules updater channel " + channel));
            } catch (Exception error) {
                Console.Error.WriteLine("Check Core module updates in the web console. " + error.Message);
            }
        }
    }
}
