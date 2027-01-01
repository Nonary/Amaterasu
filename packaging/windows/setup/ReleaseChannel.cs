// The WebUI owns the SDK schedule. Setup queues a choice for the desktop
// launcher, which applies it through the host's supported channel command.
using Microsoft.Win32;
using System;
using System.IO;
using System.Runtime.Serialization;
using System.Runtime.Serialization.Json;

namespace StreamSetup {
    internal static class ReleaseChannel {
        internal const string Stable = "Stable", Preview = "Pre-Release";
        const string Key = @"HKEY_CURRENT_USER\Software\Nonary\Amaterasu\Installer";
        internal static bool Valid(string value) => value == Stable || value == Preview;
        internal static string Parse(string value) {
            if (String.Equals(value, Stable, StringComparison.OrdinalIgnoreCase)) return Stable;
            if (String.Equals(value, Preview, StringComparison.OrdinalIgnoreCase)) return Preview;
            throw new ArgumentException("Choose Stable or Pre-Release.");
        }

        [DataContract]
        sealed class Schedule { [DataMember] public string channel { get; set; } }
        internal static string Read(Stream stream) {
            var schedule = (Schedule)new DataContractJsonSerializer(typeof(Schedule)).ReadObject(stream);
            if (schedule == null) throw new InvalidDataException("Missing module schedule.");
            if (schedule.channel == "nightly" || schedule.channel == "canary") return Preview;
            return Parse(schedule.channel ?? Stable);
        }
        static string Saved() {
            string path = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),
                "Amaterasu", "module-channels.installed", "channels", "schedule.json");
            if (!File.Exists(path)) return null;
            using (var file = new FileStream(path, FileMode.Open, FileAccess.Read, FileShare.Read | FileShare.Delete)) {
                if (file.Length > 4 << 20) throw new InvalidDataException("Invalid module schedule.");
                return Read(file);
            }
        }
        static string Get(string field) => Registry.GetValue(Key, field, null) as string;
        internal static string Current(string fallback) {
            string pending = Get("PendingChannel");
            if (Valid(pending)) return pending;
            string automatic = Get("Channel");
            return Resolve(Saved(), automatic, Get("LastChannel"), fallback);
        }
        // A change in Start menu preferences since the last successful sync
        // should survive the next launch. Otherwise follow the console.
        internal static string Resolve(string saved, string automatic, string last, string fallback) {
            if (Valid(automatic) && automatic != last && (last == null || saved == null || saved == last)) return automatic;
            return saved ?? (Valid(automatic) ? automatic : fallback);
        }
        // Choosing a release channel never turns on automatic MSI installation.
        static void Sync(string channel) {
            string automatic = Get("Channel");
            if (Valid(automatic) && automatic != channel) {
                Registry.SetValue(Key, "LastCheck", 0L, RegistryValueKind.QWord);
                Registry.SetValue(Key, "Channel", channel);
            }
            if (Get("LastChannel") != channel) Registry.SetValue(Key, "LastChannel", channel);
        }
        // A missing preference is distinct from an explicit Off, even after uninstall.
        internal static bool? Automatic {
            get {
                string channel = Get("Channel");
                return channel == null ? (bool?)null : Valid(channel);
            }
        }
        internal static void SetAutomatic(bool enabled, string channel) {
            string choice = enabled ? Parse(channel ?? Current(Stable)) : "Off";
            Registry.SetValue(Key, "LastCheck", 0L, RegistryValueKind.QWord);
            Registry.SetValue(Key, "Channel", choice);
        }
        internal static void Queue(string channel) {
            Registry.SetValue(Key, "PendingChannel", Parse(channel));
            Sync(channel);
        }
        internal static bool Apply(Action<string> set) {
            string pending = Get("PendingChannel");
            if (Valid(pending)) {
                set(pending.ToLowerInvariant());
                if (Get("PendingChannel") == pending) Registry.SetValue(Key, "PendingChannel", "");
                Sync(pending);
                return true;
            }
            string saved = Saved();
            string channel = Resolve(saved, Get("Channel"), Get("LastChannel"), null);
            if (channel != null) {
                if (channel != saved) set(channel.ToLowerInvariant());
                Sync(channel);
            }
            return false;
        }
        internal static void Refresh() {
            var channel = Saved();
            if (channel != null && channel != Get("LastChannel")) Sync(channel);
        }
    }
}
