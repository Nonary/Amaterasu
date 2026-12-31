using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Text.RegularExpressions;
using System.Threading;

namespace StreamSetup {
    // Keep a repair source per build. A missing or modified source must never
    // become an elevated fallback. Its digest comes from machine MSI registration.
    internal static class Media {
        internal static string Base => Path.Combine(
            Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), Product.DisplayName + " Setup");

        internal static string DirectoryFor(string hash) {
            if (hash == null || !Regex.IsMatch(hash, @"\A[A-F0-9]{64}\z"))
                throw new InvalidDataException("Missing or invalid recovery package identity.");
            return Path.Combine(Base,"Sources",hash);
        }
        internal static string PathFor(string hash) => Path.Combine(DirectoryFor(hash),Product.Name + ".msi");

        internal static void CheckDirectory(string dir) {
            var parts = new Stack<DirectoryInfo>();
            var info = new DirectoryInfo(dir);
            for (; info != null; info = info.Parent) {
                parts.Push(info);
                if (info.FullName.Equals(Base,StringComparison.OrdinalIgnoreCase)) break;
            }
            if (info == null) throw new IOException("Unexpected setup source.");
            while (parts.Count > 0) {
                info = parts.Pop();
                if (!info.Exists) info.Create();
                info.Refresh();
                if ((info.Attributes & FileAttributes.ReparsePoint) != 0)
                    throw new IOException("The setup source cannot be a link. Check " + info.FullName + ".");
            }
        }

        internal static FileStream Locked(string sha) {
            var path = PathFor(sha);
            CheckDirectory(DirectoryFor(sha));
            if (!File.Exists(path) || (File.GetAttributes(path) & FileAttributes.ReparsePoint) != 0)
                throw new IOException("The previous installer is missing. Run Repair with the installed version first.");
            var file = new FileStream(path,FileMode.Open,FileAccess.Read,FileShare.Read);
            try {
                if (!string.Equals(Engine.Hash(file),sha,StringComparison.Ordinal))
                    throw new InvalidDataException("The previous installer is damaged. Use the original setup file to repair it first.");
                return file;
            } catch { file.Dispose(); throw; }
        }

        internal static FileStream Publish(string temporary) {
            var path = PathFor(Product.Hash);
            CheckDirectory(DirectoryFor(Product.Hash));
            if (File.Exists(path)) {
                try { return Locked(Product.Hash); }
                catch (InvalidDataException) {
                    if (Engine.FileHash(temporary) != Product.Hash) throw;
                    File.Replace(temporary,path,null);
                }
            } else File.Move(temporary,path);
            return Locked(Product.Hash);
        }

        internal static void Retire(string sha) {
            // Cleanup is best effort and only applies to our exact archived MSI.
            try {
                if (String.IsNullOrEmpty(sha) || !File.Exists(PathFor(sha))) return;
                using (Locked(sha)) { }
                File.Delete(PathFor(sha));
                Directory.Delete(DirectoryFor(sha));
            } catch (Exception ex) when (ex is IOException || ex is UnauthorizedAccessException || ex is InvalidDataException) { }
        }
    }

    internal sealed class PreviousRelease : IDisposable {
        readonly Installed previous;
        readonly Dictionary<string,string> originals;
        readonly FileStream recovery;
        internal PreviousRelease(Plan plan) {
            if (plan.Action != Operation.Upgrade) return;
            previous = plan.Installed;
            if (string.IsNullOrEmpty(previous.Hash))
                throw new IOException("Run Repair with the previous setup file before updating. Windows has no recovery source.");
            recovery = Media.Locked(previous.Hash);
            try { originals = Msi.RecoveryManifest(recovery.Name,previous); }
            catch {
                recovery.Dispose();
                throw;
            }
        }

        bool Matches(Installed registration) {
            return Installed.Unchanged(previous,registration) && originals.Count > 0 &&
                originals.All(pair => File.Exists(pair.Key) && Engine.FileHash(pair.Key) == pair.Value);
        }

        // Windows Installer is always the first owner of rollback. Only use a
        // second MSI transaction if the prior registration or owned files
        // were actually lost. Never uninstall a working or unrelated version.
        internal bool Restore(Plan plan, Installed current, bool rollingBack, string log, Action<Step> update) {
            if (previous == null) return false;
            if (Matches(current)) return rollingBack;
            if (current != null && !Installed.Same(previous,current))
                throw new IOException("Windows registered another build. Check Installed apps before running Repair.");
            if (recovery == null)
                throw new IOException("Use the previous setup file to restore " + previous.Version + ".");
            update(new Step("Restoring version " + previous.Version,-1,false));
            var restore = new Plan {
                Root = previous.Root, Installed = current, Quiet = plan.Quiet, Action = current == null ? Operation.Install : Operation.Repair,
                Lan = previous.Lan, Desktop = previous.Desktop, SourceHash = previous.Hash,
                Drivers = previous.Drivers, Recovering = true
            };
            var repair = new InstallerSession(s => { },CancellationToken.None);
            int code = repair.Run(restore,recovery.Name,log + ".restore.log");
            if (code != 0 || !string.IsNullOrEmpty(repair.Diagnostic) || !Matches(Installed.Find()))
                throw new IOException("Could not verify recovery of " + previous.Version + ". Use its original installer. " +
                    (repair.Diagnostic ?? ("Windows Installer code " + code + ".")));
            return true;
        }
        public void Dispose() { recovery?.Dispose(); }
    }
}
