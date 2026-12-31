// Local desktop adapter only. The installed broker authenticates the complete
// worker, records the deployment and enforces permissions on every launch.
using System;
using System.Diagnostics;
using System.IO;
using System.Linq;
using System.Text.RegularExpressions;
using System.Windows.Forms;
using System.Threading.Tasks;

namespace StreamSetup {
    internal sealed class WorkerLibrary : Form {
        readonly string state, broker, library;
        readonly TextBox id = new TextBox { Left = 20, Top = 75, Width = 300, MaxLength = 128 };
        readonly ComboBox installed = new ComboBox { Left = 20, Top = 163, Width = 300, DropDownStyle = ComboBoxStyle.DropDownList };
        readonly TextBox detail = new TextBox { Left = 20, Top = 225, Width = 640, Height = 310,
            ReadOnly = true, Multiline = true, ScrollBars = ScrollBars.Vertical, MaxLength = 0 };
        static readonly string[] Files = {"publisher.pem", "signature.sig", "package.worker"};
        static string FolderName(string name) {
            if (!Regex.IsMatch(name, @"\A[a-z][a-z0-9._-]{0,127}\z")) throw new ArgumentException("Enter the exact module ID supplied by the publisher.");
            return "plugin-" + name + ".installed";
        }
        string Folder(string name) { return Path.Combine(library, FolderName(name)); }
        internal WorkerLibrary(string root, string profile) {
            state = Path.Combine(profile, "state.sqlite");
            library = Path.Combine(profile, "Workers");
            broker = Path.Combine(root, "vibeshine-module-state.exe");
            Directory.CreateDirectory(library);
            Text = "Amaterasu standalone plugins";
            Width = 700; Height = 603; FormBorderStyle = FormBorderStyle.FixedDialog; MaximizeBox = false;
            StartPosition = FormStartPosition.CenterScreen; AutoScaleMode = AutoScaleMode.Font;
            LabelAt(15, "Use a signed standalone worker and its signature. Obtain the publisher's public key independently.\r\nNever trust a key just because it came with the download.");
            LabelAt(55, "Module ID (for example, example.counter)");
            Controls.Add(id);
            AddButton(335, 72, 155, "Choose files…", Choose);
            LabelAt(121, "Installed for this Windows account · select a plugin to verify it and see requested access.\r\nManage grants in the Amaterasu console under Plugins → Permissions.");
            Controls.Add(installed);
            installed.SelectedIndexChanged += delegate { ShowAccess(); };
            AddButton(335, 160, 105, "Run once", Run);
            AddButton(450, 160, 105, "Remove", Remove);
            LabelAt(202, "Verified package details");
            Controls.Add(detail);
            Reload(null);
        }
        void LabelAt(int y, string text) {
            Controls.Add(new Label { Left = 20, Top = y, Width = 642, Height = text.Contains("\n") ? 40 : 19, Text = text });
        }
        void AddButton(int x, int y, int width, string text, Action click) {
            var button = new Button { Left = x, Top = y, Width = width, Height = 28, Text = text };
            button.Click += delegate {
                try { click(); } catch (Exception ex) { MessageBox.Show(this, ex.Message, Text, MessageBoxButtons.OK, MessageBoxIcon.Warning); }
            };
            Controls.Add(button);
        }
        string Selected { get { return installed.SelectedItem as string ?? throw new InvalidOperationException("Select an installed plugin first."); } }
        void Reload(string select) {
            installed.Items.Clear(); detail.Clear();
            foreach (var path in Directory.EnumerateDirectories(library, "plugin-*.installed")) {
                var match = Regex.Match(Path.GetFileName(path), @"\Aplugin-([a-z][a-z0-9._-]{0,127})\.installed\z");
                if (match.Success) installed.Items.Add(match.Groups[1].Value);
            }
            if (select != null) installed.SelectedItem = select;
        }
        static string Quote(string value) { return "\"" + value + "\""; }
        ProcessStartInfo Command(string action, string name, string folder) {
            FolderName(name);
            if ((File.GetAttributes(folder) & FileAttributes.ReparsePoint) != 0) throw new IOException("Invalid plugin folder.");
            var args = action + " " + (action == "inspect-worker" ? "" : Quote(state) + " ") + name + " " +
                string.Join(" ", Files.Select(file => Quote(Path.Combine(folder, file))));
            // The broker, never the selected file, is the child executable.
            return new ProcessStartInfo(broker, args) { WorkingDirectory = Path.GetDirectoryName(broker),
                UseShellExecute = false, CreateNoWindow = true, RedirectStandardError = true, RedirectStandardOutput = true };
        }
        string InvokeBroker(string action, string name, string folder) {
            using (var child = Process.Start(Command(action, name, folder))) {
                var output = child.StandardOutput.ReadToEndAsync(); var error = child.StandardError.ReadToEndAsync();
                if (!child.WaitForExit(30000)) { child.Kill(); throw new IOException("Plugin verification timed out."); }
                if (child.ExitCode != 0) throw new IOException("The plugin broker declined the request. " + error.Result);
                return output.Result.Replace("\r\n", "\n").Replace("\n", "\r\n");
            }
        }
        void ShowAccess() {
            if (installed.SelectedIndex < 0) return;
            try { detail.Text = InvokeBroker("inspect-worker", Selected, Folder(Selected)); }
            catch (Exception ex) { detail.Text = ex.Message; }
        }
        internal bool Install(string name, string key, string signature, string worker, Func<string,bool> confirm) {
            string target = Folder(name);
            if (Directory.Exists(target)) throw new IOException("This ID is installed. Remove it before replacing it. Grants and state are retained.");
            string temp = Path.Combine(library, Guid.NewGuid().ToString("N"));
            Directory.CreateDirectory(temp);
            try {
                string[] sources = {key, signature, worker};
                for (int i = 0; i < Files.Length; ++i) {
                    var source = new FileInfo(sources[i]);
                    if (source.Length > (i == 2 ? 128 << 20 : 16384) || (source.Attributes & FileAttributes.ReparsePoint) != 0)
                        throw new IOException("Select regular local plugin files within the package size limit.");
                    File.Copy(source.FullName, Path.Combine(temp, Files[i]));
                }
                var verified = InvokeBroker("inspect-worker", name, temp);
                if (!confirm(verified)) return false;
                if (verified != InvokeBroker("inspect-worker", name, temp)) throw new IOException("Package changed during review.");
                InvokeBroker("review-worker", name, temp);
                Directory.Move(temp, target);
                return true;
            } finally { if (Directory.Exists(temp)) Directory.Delete(temp, true); }
        }
        void Choose() {
            var name = id.Text.Trim(); FolderName(name);
            using (var dialog = new OpenFileDialog { Title = "Choose the standalone worker", Filter = "Workers|*.worker|All files|*.*", RestoreDirectory = true }) {
                if (dialog.ShowDialog(this) != DialogResult.OK) return;
                string worker = dialog.FileName;
                dialog.Title = "Choose the matching signature"; dialog.Filter = "Signatures|*.sig|All files|*.*"; dialog.FileName = Path.ChangeExtension(worker, ".sig");
                if (dialog.ShowDialog(this) != DialogResult.OK) return;
                string sig = dialog.FileName;
                dialog.Title = "Choose the independently trusted publisher public key"; dialog.Filter = "Public keys|*.pem|All files|*.*"; dialog.FileName = "";
                if (dialog.ShowDialog(this) != DialogResult.OK) return;
                if (!Install(name, dialog.FileName, sig, worker, Confirm)) return;
                Reload(name);
                MessageBox.Show(this, "Installed without running. Review extra access in Plugins → Permissions before using Run once.", Text);
            }
        }
        bool Confirm(string verified) {
            using (var review = new Form { Text = "Verify publisher and requested access", Width = 660, Height = 560, StartPosition = FormStartPosition.CenterParent }) {
                review.Controls.Add(new TextBox { Multiline = true, ReadOnly = true, ScrollBars = ScrollBars.Vertical, Text = verified, Dock = DockStyle.Fill });
                review.Controls.Add(new Label { Text = "Compare the publisher fingerprint with a trusted source. Install registers this request but does not run the worker or grant extra permissions.", Dock = DockStyle.Top, Height = 42 });
                var buttons = new FlowLayoutPanel { Dock = DockStyle.Bottom, Height = 45 };
                var cancel = new Button { Text = "Cancel", DialogResult = DialogResult.Cancel };
                buttons.Controls.Add(cancel); buttons.Controls.Add(new Button { Text = "Install", DialogResult = DialogResult.OK });
                review.Controls.Add(buttons); review.CancelButton = cancel; review.AcceptButton = cancel;
                return review.ShowDialog(this) == DialogResult.OK;
            }
        }
        void Run() {
            string name = Selected;
            if (InvokeBroker("inspect-worker", name, Folder(name)) != detail.Text) { ShowAccess(); return; }
            if (MessageBox.Show(this, "Run " + name + " once using the broker's current permissions?", Text, MessageBoxButtons.OKCancel) != DialogResult.OK) return;
            ShowResult(Process.Start(Command("run", name, Folder(name))), name);
        }
        async void ShowResult(Process child, string name) {
            try {
                using (child) {
                    var error = child.StandardError.ReadToEndAsync();
                    var drain = child.StandardOutput.BaseStream.CopyToAsync(Stream.Null);
                    await Task.Run(() => child.WaitForExit());
                    await drain;
                    var message = await error;
                    if (!IsDisposed) MessageBox.Show(this, child.ExitCode == 0 ? name + " finished." :
                        name + " could not run. Review Plugins → Permissions.\r\n" + message, Text);
                }
            } catch (Exception ex) { if (!IsDisposed) MessageBox.Show(this, ex.Message, Text); }
        }
        void Remove() {
            string folder = Folder(Selected);
            if (MessageBox.Show(this, "Remove the saved files? State and grants are retained. Revoke access separately in Plugins → Permissions.", Text, MessageBoxButtons.OKCancel) != DialogResult.OK) return;
            if ((File.GetAttributes(folder) & FileAttributes.ReparsePoint) != 0) throw new IOException("Invalid plugin folder.");
            foreach (string file in Files) File.Delete(Path.Combine(folder, file));
            Directory.Delete(folder); Reload(null);
        }
        [STAThread]
        static void Main() {
            Application.EnableVisualStyles();
            try { Application.Run(new WorkerLibrary(AppDomain.CurrentDomain.BaseDirectory,
                Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "Amaterasu"))); }
            catch (Exception error) { MessageBox.Show(error.Message, "Amaterasu plugins"); }
        }
    }
}
