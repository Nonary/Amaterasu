using System;
using System.IO;
using System.Security.AccessControl;
using System.Security.Principal;
using System.Text.RegularExpressions;
using System.Runtime.InteropServices;
using System.Text;

namespace StreamSetup {
    internal static class InstallFolder {
        internal static bool Same(string a, string b) => String.Equals(a,b,StringComparison.OrdinalIgnoreCase);

        // The value is also a quoted MSI property. Reject relative names,
        // devices, streams and paths which would be normalized differently.
        internal static string Normalize(string value) {
            string path = (value ?? "").TrimEnd('\\');
            if (!Regex.IsMatch(path, @"\A[A-Za-z]:\\[^\\]") || path.Contains("..") ||
                path.IndexOfAny(new[]{'/', '"', '*', '?', '<', '>', '|', '[', ']'}) >= 0 ||
                path.IndexOf(':',2) >= 0 || Regex.IsMatch(path,@"[\x00-\x1f]"))
                throw new ArgumentException(@"Choose a local folder such as D:\Apps\Amaterasu.");
            foreach (string part in path.Substring(3).Split('\\')) {
                if (part.Length == 0 || part.EndsWith(".") || part.EndsWith(" ") ||
                    Regex.IsMatch(part, @"^(CON|PRN|NUL|AUX|COM[0-9]|LPT[0-9])(\.|$)",RegexOptions.IgnoreCase))
                    throw new ArgumentException("Choose a valid Windows folder name.");
            }
            if (!Same(Path.GetFullPath(path),path)) throw new ArgumentException("Choose a fully qualified local folder.");
            return path;
        }

        static bool Trusted(SecurityIdentifier id) =>
            id.IsWellKnown(WellKnownSidType.LocalSystemSid) || id.IsWellKnown(WellKnownSidType.BuiltinAdministratorsSid) ||
            id.Value == "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464"; // TrustedInstaller

        internal static bool Protected(FileSystemSecurity acl, bool ancestor) {
            if (!Trusted((SecurityIdentifier)acl.GetOwner(typeof(SecurityIdentifier)))) return false;
            // A parent may allow creation of siblings, but must not allow a
            // non-admin to replace this component or redirect its children.
            var change = FileSystemRights.ChangePermissions | FileSystemRights.TakeOwnership |
                FileSystemRights.Delete | FileSystemRights.DeleteSubdirectoriesAndFiles | FileSystemRights.WriteAttributes;
            if (!ancestor) change |= FileSystemRights.Write;
            var raw = new RawSecurityDescriptor(acl.GetSecurityDescriptorBinaryForm(),0);
            if (raw.DiscretionaryAcl == null) return false;
            foreach (FileSystemAccessRule rule in acl.GetAccessRules(true,true,typeof(SecurityIdentifier))) {
                if (rule.AccessControlType != AccessControlType.Allow ||
                    (rule.PropagationFlags & PropagationFlags.InheritOnly) != 0) continue;
                if ((rule.FileSystemRights & change) != 0 && !Trusted((SecurityIdentifier)rule.IdentityReference))
                    return false;
            }
            return true;
        }

        internal static DirectorySecurity ServicePermissions() {
            var acl = new DirectorySecurity();
            acl.SetSecurityDescriptorSddlForm("O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1200a9;;;BU)");
            acl.SetAccessRuleProtection(true,false);
            return acl;
        }

        static void CheckComponent(FileSystemInfo item, bool ancestor) {
            item.Refresh();
            if ((item.Attributes & FileAttributes.ReparsePoint) != 0)
                throw new IOException("Choose a folder without links or junctions. Check " + item.FullName);
            FileSystemSecurity acl = item is DirectoryInfo dir ? (FileSystemSecurity)dir.GetAccessControl() :
                ((FileInfo)item).GetAccessControl();
            if (!Protected(acl,ancestor)) throw new IOException(
                "Always-on needs a folder that only administrators can change. Check " + item.FullName +
                " or use a new folder under Program Files.");
        }

        static void CheckContents(DirectoryInfo root) {
            foreach (var item in root.EnumerateFileSystemInfos()) {
                CheckComponent(item,false);
                if (item is DirectoryInfo dir) CheckContents(dir);
            }
        }

        [DllImport("kernel32.dll",CharSet=CharSet.Unicode,SetLastError=true)]
        static extern uint QueryDosDevice(string name, StringBuilder path, int capacity);

        internal static void Validate(Plan plan) {
            string root = Normalize(plan.Root);
            if (plan.Installed != null && !Same(plan.Installed.Root,root))
                throw new IOException("The installation folder changed. Reopen Setup.");
            var drive = new DriveInfo(Path.GetPathRoot(root));
            if (drive.DriveType != DriveType.Fixed) throw new IOException("Choose a local fixed drive.");
            var device = new StringBuilder(1024);
            if (QueryDosDevice(root.Substring(0,2),device,device.Capacity) == 0)
                throw new IOException("Windows could not resolve the installation drive.");
            // Match the frozen host's native image length budget, including
            // the two 64-character generation directory names.
            if (plan.Action != Operation.Uninstall && device.Length + root.Length - 2 + Product.ImageTail > 255)
                throw new IOException("Choose a shorter installation path so Windows can load the streaming modules.");
            if ((plan.AlwaysOn || plan.Installed?.AlwaysOn == true) && !device.ToString().StartsWith(@"\Device\HarddiskVolume",StringComparison.OrdinalIgnoreCase))
                throw new IOException("Choose a local Windows volume for Always-on.");
            for (var current = new DirectoryInfo(root); current != null; current = current.Parent) {
                if (current.Exists && (current.Attributes & FileAttributes.ReparsePoint) != 0)
                    throw new IOException("Choose a folder without links or junctions. Check " + current.FullName);
            }
        }

        // Never rewrite the parent or recursively take ownership of user
        // data. A previous writable Portable tree cannot be promoted in place.
        internal static void PrepareService(Plan plan, bool installed) {
            var root = new DirectoryInfo(plan.Root);
            var parent = root.Parent;
            if (parent == null || !parent.Exists)
                throw new IOException("Choose an existing parent folder for Always-on.");
            for (var item = parent; item != null; item = item.Parent) CheckComponent(item,true);
            if (!root.Exists) {
                if (installed) throw new IOException("The installed service folder is missing.");
                root.Create(ServicePermissions());
            } else {
                if (installed) {
                    CheckComponent(root,false);
                    CheckContents(root);
                } else if (root.GetFileSystemInfos().Length != 0) {
                    throw new IOException("Choose an empty folder for Amaterasu.");
                }
                if ((root.Attributes & FileAttributes.ReparsePoint) != 0)
                    throw new IOException("The service folder cannot be a link.");
                root.SetAccessControl(ServicePermissions());
            }
            CheckComponent(root,false);
            if (!root.GetAccessControl().AreAccessRulesProtected)
                throw new IOException("Windows did not apply the Always-on folder permissions.");
            if (!installed && root.GetFileSystemInfos().Length != 0)
                throw new IOException("The installation folder changed during preparation.");
            CheckContents(root);
        }
    }
}
