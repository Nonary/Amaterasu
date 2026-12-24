using System;
using System.ComponentModel;
using System.Diagnostics;
using System.IO;
using System.Reflection;
using System.Runtime.InteropServices;
using System.Threading;
using System.Threading.Tasks;
using System.Windows;
using System.Windows.Automation;
using System.Windows.Automation.Peers;
using System.Windows.Controls;
using System.Windows.Input;
using System.Windows.Interop;
using System.Windows.Markup;
using System.Windows.Media;
using System.Windows.Media.Imaging;

namespace StreamSetup {
    internal sealed class SetupWindow : Window {
        enum Page { Start, Options, Remove, Working, ConfirmStop, Result, Block }
        readonly Grid root;
        Plan plan;
        readonly bool host = Product.Host;
        readonly Button primary, secondary, remove;
        readonly CheckBox desktop, network, drivers;
        readonly TextBlock heading, description, notice;
        readonly ScrollViewer scroll;
        readonly ProgressBar bar;
        bool contrast = SystemParameters.HighContrast;
        Page page;
        Step current;
        CancellationTokenSource cancellation;
        bool busy => cancellation != null;
        internal Result Outcome { get; private set; }

        [DllImport("dwmapi.dll")]
        static extern int DwmSetWindowAttribute(IntPtr window, int attribute, ref int value, int size);

        T Ui<T>(string name) where T : FrameworkElement => (T)root.FindName(name);
        TextBlock Text(string name) => Ui<TextBlock>(name);
        Button Button(string name) => Ui<Button>(name);
        void ShowPart(string name, bool visible) => Ui<FrameworkElement>(name).Visibility =
            visible ? Visibility.Visible : Visibility.Collapsed;

        internal SetupWindow(Plan plan) {
            this.plan = plan;
            var assembly = Assembly.GetExecutingAssembly();
            using (Stream input = assembly.GetManifestResourceStream("Window.xaml"))
                root = (Grid)XamlReader.Load(input);
            Title = Product.DisplayName + " Setup";
            WindowStartupLocation = WindowStartupLocation.CenterScreen;
            var area = SystemParameters.WorkArea;
            Width = Math.Min(668,area.Width);
            Height = Math.Min(492,area.Height);
            MinWidth = Math.Min(398,area.Width);
            MinHeight = Math.Min(338,area.Height);
            UseLayoutRounding = true;
            ApplyPalette();
            Background = (Brush)root.Resources["Surface"];
            Content = root;
            var mark = new BitmapImage();
            using (var input = assembly.GetManifestResourceStream("Mark.png")) {
                mark.BeginInit();
                mark.CacheOption = BitmapCacheOption.OnLoad;
                mark.StreamSource = input;
                mark.EndInit();
                mark.Freeze();
            }
            Icon = mark;
            Ui<Image>("Mark").Source = mark;
            Text("Name").Text = Product.Name;
            Text("Tag").Text = (host ? "Streaming host" : "Streaming client") + "   ·   " + Product.Version;
            ShowPart("Stars",!host && !contrast);
            ShowPart("Landscape",!host && !contrast);
            ShowPart("Painting",host && !contrast);
            if (host) {
                using (var input = assembly.GetManifestResourceStream("Landscape.jpg")) {
                    var painting = BitmapFrame.Create(input, BitmapCreateOptions.PreservePixelFormat, BitmapCacheOption.OnLoad);
                    Ui<Image>("Painting").Source = painting;
                }
            }
            heading = Text("Heading");
            description = Text("Description");
            notice = Text("Notice");
            scroll = Ui<ScrollViewer>("Scroller");
            bar = Ui<ProgressBar>("Bar");
            bar.Tag = SystemParameters.ClientAreaAnimation && !contrast ? "Animate" : "Still";
            primary = Button("Primary");
            secondary = Button("Secondary");
            remove = Button("Remove");
            desktop = Ui<CheckBox>("Desktop");
            network = Ui<CheckBox>("Network");
            drivers = Ui<CheckBox>("Drivers");
            ShowPart("Drivers",host);
            ShowPart("Extras",host);
            network.Content = host ? "Allow streaming on my _private network" : "Find _PCs on my private network";
            Text("NetworkHint").Text = host ? "Pair new devices in the console on this PC." :
                "Discover nearby hosts on private networks. You can still add one manually.";
            Text("Extras").Text = "Includes virtual display, its service and USB/IP. Existing drivers stay in place.";
            AutomationProperties.SetHelpText(drivers,Text("Extras").Text);
            AutomationProperties.SetHelpText(network,Text("NetworkHint").Text);
            Button("Options").Click += (s,e) => Options();
            remove.Click += (s,e) => ConfirmRemoval();
            primary.Click += (s,e) => Primary();
            secondary.Click += (s,e) => Secondary();
            Button("OpenFolder").Click += (s,e) => Open(new ProcessStartInfo(Plan.Root) {UseShellExecute=true});
            Button("Guide").Click += (s,e) => Read(Path.Combine(Plan.Root,"Getting started.txt"));
            Button("Review").Click += (s,e) => {
                try {
                    var detected = Installed.Find();
                    if (!Installed.Unchanged(plan.Installed,detected)) plan = Plan.For(detected);
                    if (plan.Block == null) Options(); else StartPage();
                } catch (Exception error) { notice.Text = error.Message; ShowPart("Notice",true); }
            };
            Button("Log").Click += (s,e) => Read(Outcome.Log);
            Button("Copy").Click += (s,e) => {
                try {
                    Clipboard.SetText(Result.Join(Title + " " + Product.Version + " (" + Outcome.ExitCode + ")",
                        Result.Join(Outcome.Diagnostic,Outcome.Notice)));
                    Button("Copy").Content = "Copied";
                } catch (ExternalException) {
                    Button("Copy").Content = "Copy again";
                }
            };
            PreviewKeyDown += Keys;
            Closing += ClosingWindow;
            SourceInitialized += (s,e) => {
                int dark = contrast ? 0 : 1;
                DwmSetWindowAttribute(new WindowInteropHelper(this).Handle,20,ref dark,sizeof(int));
            };
            root.SizeChanged += (s,e) => Adapt(e.NewSize);
            Loaded += (s,e) => {
                SystemParameters.StaticPropertyChanged += SystemChanged;
                FocusPage();
            };
            Closed += (s,e) => SystemParameters.StaticPropertyChanged -= SystemChanged;
            StartPage();
        }

        void SystemChanged(object sender, PropertyChangedEventArgs e) {
            if (e.PropertyName != "HighContrast" && e.PropertyName != "ClientAreaAnimation") return;
            contrast = SystemParameters.HighContrast;
            ApplyPalette();
            Background = (Brush)root.Resources["Surface"];
            ShowPart("Stars",!host && !contrast);
            ShowPart("Landscape",!host && !contrast);
            ShowPart("Painting",host && !contrast);
            bar.Tag = SystemParameters.ClientAreaAnimation && !contrast ? "Animate" : "Still";
        }

        void ApplyPalette() {
            var resources = root.Resources;
            Action<string,string> add = (key,color) => {
                var brush = new SolidColorBrush((Color)ColorConverter.ConvertFromString(color));
                brush.Freeze();
                resources[key] = brush;
            };
            add("Surface","#101622"); add("Raised","#1B2535"); add("Line","#303E52");
            add("Text","#F4F7FB"); add("Muted","#B7C3D4"); add("Footer","#0D131E");
            add("Accent",host ? "#FFB883" : "#A5C6FF"); add("Ink","#101724");
            add("Danger","#FFA7AC"); add("Warning","#FFD081"); add("Focus","#FFFFFF");
            add("Far",host ? "#684042" : "#334975");
            add("Near",host ? "#3A2D39" : "#233456");
            var sky = new LinearGradientBrush {
                StartPoint = new Point(0,0), EndPoint = new Point(1,0.2)
            };
            sky.GradientStops.Add(new GradientStop(Color.FromRgb(18,26,41),0));
            sky.GradientStops.Add(new GradientStop((Color)ColorConverter.ConvertFromString(host ? "#382631" : "#1A2845"),0.9));
            resources["Sky"] = sky;
            resources["Halo"] = new RadialGradientBrush(
                (Color)ColorConverter.ConvertFromString(host ? "#96F99A56" : "#705080ED"), Colors.Transparent);
            if (contrast) {
                foreach (string key in new[] {"Surface","Raised","Footer","Sky"}) resources[key] = SystemColors.WindowBrush;
                foreach (string key in new[] {"Text","Muted","Line","Focus"}) resources[key] = SystemColors.WindowTextBrush;
                resources["Accent"] = resources["Warning"] = resources["Danger"] = SystemColors.HighlightBrush;
                resources["Ink"] = SystemColors.HighlightTextBrush;
            }
        }

        void Adapt(Size size) {
            bool slim = size.Width < 525;
            bool shortWindow = size.Height < 420;
            int x = slim ? 20 : 36;
            bool advanced = page == Page.Options;
            bool compact = size.Height < 385;
            int banner = compact ? 56 : shortWindow ? 68 : (advanced ? 84 : (size.Height < 440 || slim ? 103 : 132));
            Ui<Grid>("Hero").Height = banner;
            Ui<Image>("Painting").Width = Math.Min(size.Width * 0.67,banner*3.3);
            Ui<Image>("Painting").Margin = new Thickness(0,-banner*0.12,0,0);
            Ui<StackPanel>("Brand").Margin = new Thickness(x,0,0,0);
            Text("Name").FontSize = shortWindow ? 23 : (slim || advanced ? 28 : 35);
            Text("Tag").FontSize = slim ? 12 : 14;
            Ui<StackPanel>("Body").Margin = new Thickness(x,compact ? 6 : shortWindow ? 9 : (advanced ? 12 : 22),x,compact ? 6 : shortWindow || advanced ? 8 : 16);
            Ui<StackPanel>("Advanced").Margin = new Thickness(0,compact ? 5 : 10,0,0);
            drivers.Margin = new Thickness(0,compact ? 4 : 8,0,0);
            drivers.Content = compact ? "Set up virtual display and _USB/IP" : "Set up streaming d_rivers";
            drivers.ToolTip = Text("Extras").Text;
            network.ToolTip = Text("NetworkHint").Text;
            ShowPart("NetworkHint",!compact || !host);
            ShowPart("Extras",host && !compact);
            Button("Options").Padding = compact ? new Thickness(14,8,14,8) : new Thickness(17,12,17,12);
            Text("SmallNote").Margin = new Thickness(0,compact ? 4 : 8,0,0);
            Ui<Grid>("Actions").Margin = new Thickness(x,shortWindow ? 11 : 18,x,shortWindow ? 11 : 18);
            ShowPart("Footnote",!slim);
            ShowPart("SmallNote",slim && (page == Page.Start || page == Page.Remove));
            heading.FontSize = shortWindow ? 20 : 24;
            Ui<StackPanel>("Overview").Margin = new Thickness(0,compact ? 7 : shortWindow ? 10 : 18,0,0);
        }

        void Keys(object sender, KeyEventArgs e) {
            if (e.Key == Key.Escape) { Secondary(); e.Handled = true; }
            else if (e.Key == Key.PageDown || e.Key == Key.PageUp) {
                if (Ui<TextBox>("Details").IsKeyboardFocusWithin) return;
                if (e.Key == Key.PageDown) scroll.PageDown(); else scroll.PageUp();
                e.Handled = true;
            } else if ((e.Key == Key.O || e.SystemKey == Key.O) && Keyboard.Modifiers == ModifierKeys.Alt && page == Page.Start) {
                Options(); e.Handled = true;
            }
        }

        void ClosingWindow(object sender, CancelEventArgs e) {
            if (!busy) return;
            e.Cancel = true;
            if (page == Page.Working) AskStop();
        }

        void Reset(Page next, string title, string message, string ok, string alt, string footnote) {
            page = next;
            if (root.ActualWidth > 0) Adapt(root.RenderSize);
            heading.Text = title;
            description.Text = message;
            foreach (string name in new[] {"Overview","Advanced","Progress","Notice","Details","Links","ResultIcon"})
                ShowPart(name,false);
            ShowPart("Primary",ok != null);
            ShowPart("Secondary",alt != null);
            primary.Content = ok;
            secondary.Content = alt;
            primary.IsEnabled = true;
            secondary.IsEnabled = true;
            primary.IsDefault = next != Page.Remove && next != Page.ConfirmStop;
            secondary.IsDefault = next == Page.Remove || next == Page.ConfirmStop;
            primary.SetResourceReference(BackgroundProperty,
                next == Page.Remove || next == Page.ConfirmStop ? "Danger" : "Accent");
            Text("Footnote").Text = footnote;
            Text("SmallNote").Text = footnote;
            AutomationProperties.SetHelpText(primary,footnote);
            scroll.ScrollToTop();
            Notify(heading);
        }

        static void Notify(FrameworkElement control) {
            if (AutomationPeer.ListenerExists(AutomationEvents.LiveRegionChanged))
                UIElementAutomationPeer.CreatePeerForElement(control)?.RaiseAutomationEvent(AutomationEvents.LiveRegionChanged);
        }

        void FocusPage() {
            if (!IsLoaded) return;
            if (page == Page.Options) desktop.Focus();
            else if (page == Page.Remove || page == Page.ConfirmStop || page == Page.Working) secondary.Focus();
            else primary.Focus();
        }

        internal void StartPage() {
            if (plan.Block != null) {
                Reset(Page.Block,"Setup can’t continue",plan.Block,"_Close",null,"No changes made");
                Outcome = Result.Resolve(plan.Action,plan.BlockCode,plan.Block);
            } else if (plan.Action == Operation.Uninstall) {
                ConfirmRemoval();
            } else {
                bool repair = plan.Action == Operation.Repair;
                bool upgrade = plan.Action == Operation.Upgrade;
                string title = repair ? "Manage your installation" : (upgrade ? "An update is ready" : "Ready to install");
                string message = repair ? "Repair missing or damaged files, or change your installation options." :
                    upgrade ? "Update from " + plan.Installed.Version + " to " + Product.PackageVersion + ". Your settings and paired devices stay in place." :
                    host ? (plan.Drivers ? "Stream this PC to your devices. Virtual display and USB/IP drivers are included." :
                        "Stream this PC to your devices using your existing drivers.") :
                    "Pair with a gaming PC and stream your library to this device.";
                string action = repair ? "_Repair" : (upgrade ? "_Update" : "_Install");
                Reset(Page.Start,title,message,action,"_Cancel",Math.Ceiling(Product.Bytes / 1048576.0) + " MB   ·   All users   ·   Admin required");
                ShowPart("Overview",true);
                ShowPart("Remove",repair);
                Text("Summary").Text = (plan.Lan ? (host ? "Private network" : "Private network discovery") :
                    (host ? "This PC only" : "Manual connections")) +
                    (plan.Desktop ? "   ·   Desktop shortcut" : "   ·   Start menu");
                AutomationProperties.SetHelpText(Button("Options"),Text("Summary").Text);
                Button("Options").ToolTip = "Installation options (Alt+O)";
            }
            FocusPage();
        }

        internal void Options() {
            Reset(Page.Options,"Installation options",Plan.Root,"_Done","_Back","All users   ·   Windows x64");
            ShowPart("Advanced",true);
            desktop.IsChecked = plan.Desktop;
            network.IsChecked = plan.Lan;
            drivers.IsChecked = plan.Drivers;
            FocusPage();
        }

        internal void ConfirmRemoval() {
            Reset(Page.Remove,"Uninstall " + Product.Name + "?",
                "Setup will remove the app, its shortcuts and its firewall rules. Your settings and paired devices will stay on this PC.",
                "_Uninstall","_Back","Admin required");
            if (host) {
                ShowPart("Notice",true);
                notice.Text = "Shared display and USB/IP drivers and the display service will stay in place.";
            }
            FocusPage();
        }

        internal void Update(Step step) {
            current = step;
            if (page == Page.ConfirmStop && step.CanCancel) return;
            if (page != Page.Working) {
                string title = plan.Action == Operation.Uninstall ? "Removing " : plan.Action == Operation.Upgrade ?
                    "Updating " : plan.Action == Operation.Repair ? "Repairing " : "Installing ";
                Reset(Page.Working,title + Product.Name,
                    "Keep this window open while Setup finishes.",null,"_Cancel","Windows Installer");
                ShowPart("Progress",true);
                FocusPage();
            }
            bool cancelling = cancellation?.IsCancellationRequested == true;
            string label = cancelling && step.CanCancel ? "Cancelling safely…" : step.Label;
            if (Text("Step").Text != label) { Text("Step").Text = label; Notify(Text("Step")); }
            bar.IsIndeterminate = step.Percent < 0;
            bar.Value = Math.Max(0,step.Percent);
            Text("Percent").Text = step.Percent < 0 ? "" : step.Percent + "%";
            secondary.IsEnabled = !cancelling && step.CanCancel;
        }

        void AskStop() {
            if (!secondary.IsEnabled) return;
            Reset(Page.ConfirmStop,"Cancel setup?",
                "Windows Installer will undo changes if the transaction can still be cancelled.",
                "_Stop setup","_Continue","Setup is still running");
            FocusPage();
        }

        async void Run() {
            if (busy) return;
            Outcome = null;
            cancellation = new CancellationTokenSource();
            Update(new Step("Checking setup requirements"));
            var updates = new Progress<Step>(s => { if (busy) Update(s); });
            try {
                Result result = await Task.Run(() => Engine.Execute(plan, ((IProgress<Step>)updates).Report,cancellation.Token));
                Complete(result);
            } catch (Exception error) {
                Complete(Result.Resolve(plan.Action,1603,error.Message));
            } finally {
                cancellation.Dispose();
                cancellation = null;
            }
        }

        internal void Complete(Result result) {
            Outcome = result;
            bool removed = result.Action == Operation.Uninstall;
            bool launch = result.Succeeded && !removed && !result.RestartRequired;
            string title, body;
            switch (result.Status) {
                case Status.Success:
                    title = Product.Name + (removed ? " was removed" : " is ready");
                    body = removed ? "Your settings and paired devices are still on this PC." :
                        host ? "Start Amaterasu, then open the console link in its window to pair a device." :
                        "Open Tsuki to select a PC and pair it with this device.";
                    break;
                case Status.RestartRequired:
                    title = "Restart required";
                    body = "Save your work and restart Windows to finish. Setup won’t restart this PC for you.";
                    break;
                case Status.Attention:
                    title = removed ? "Removed with a warning" : result.Action == Operation.Repair ?
                        "Repaired with a warning" : result.Action == Operation.Upgrade ? "Updated with a warning" : "Installed with a warning";
                    body = "Review the details below before continuing.";
                    break;
                case Status.RolledBack:
                    title = "Changes rolled back";
                    body = "The previous installation is back in place. Check the issue below before trying again.";
                    break;
                case Status.Cancelled:
                    title = "Setup cancelled";
                    body = "You can run Setup again when you’re ready.";
                    break;
                default:
                    title = result.Action == Operation.Repair ? "Repair needs attention" : "Setup couldn’t finish";
                    body = "Resolve the issue below, then try again.";
                    break;
            }
            string ok = launch ? (host ? "_Start" : "_Open Tsuki") :
                (result.Succeeded ? "_Finish" : "_Try again");
            Reset(Page.Result,title,body,ok,launch || !result.Succeeded ? "_Close" : null,
                result.Succeeded ? (result.RestartRequired ? "Restart pending" : Product.Version) : "Code " + result.ExitCode);
            ShowPart("ResultIcon",true);
            string symbol;
            switch (result.Status) {
                case Status.Success: symbol = "M4 10L8 14L16 6"; break;
                case Status.RestartRequired: symbol = "M15 6A6.5 6.5 0 1 0 16 12M15 2V7H10"; break;
                case Status.RolledBack: symbol = "M8 4L3 9L8 14M3 9H12Q17 9 17 14V16"; break;
                case Status.Cancelled: symbol = "M5 10H15"; break;
                default: symbol = "M10 4V11 M10 15V16"; break;
            }
            Ui<System.Windows.Shapes.Path>("StatusMark").Data = Geometry.Parse(symbol);
            Ui<Border>("ResultIcon").SetResourceReference(Border.BackgroundProperty,
                result.Status == Status.Attention ? "Warning" : result.Status == Status.Failed ? "Danger" : "Accent");
            notice.Text = result.Notice;
            if (result.RestartRequired && !result.Succeeded)
                notice.Text = Result.Join(notice.Text,"Restart Windows before trying again.");
            ShowPart("Notice",notice.Text.Length > 0);
            Ui<TextBox>("Details").Text = result.Diagnostic;
            ShowPart("Details",result.Status != Status.Cancelled && result.Diagnostic.Length > 0);
            bool details = result.Status != Status.Cancelled && result.Diagnostic.Length > 0;
            bool review = host && !result.Succeeded && !removed && !result.RestartRequired &&
                (result.VirtualDisplay == "Failed" || result.UsbIp == "Failed");
            ShowPart("Review",review);
            ShowPart("Links",launch || review || !string.IsNullOrEmpty(result.Log) || details);
            ShowPart("OpenFolder",launch);
            ShowPart("Guide",host && launch);
            ShowPart("Log",!string.IsNullOrEmpty(result.Log));
            ShowPart("Copy",details);
            Button("Copy").Content = "Copy _details";
            Button("Log").Margin = new Thickness(launch || review ? 12 : 0,0,0,0);
            Button("Copy").Margin = new Thickness(launch || review || !string.IsNullOrEmpty(result.Log) ? 12 : 0,0,0,0);
            FocusPage();
        }

        internal void Primary() {
            switch (page) {
                case Page.Start: Run(); break;
                case Page.Options:
                    if (!primary.IsEnabled) return;
                    plan.Desktop = desktop.IsChecked == true;
                    plan.Lan = network.IsChecked == true;
                    plan.Drivers = host && drivers.IsChecked == true;
                    StartPage(); break;
                case Page.Remove: plan.Action = Operation.Uninstall; Run(); break;
                case Page.ConfirmStop: cancellation?.Cancel(); UpdateAfterContinue(); break;
                case Page.Block: Close(); break;
                case Page.Result:
                    if (!Outcome.Succeeded) {
                        try {
                            var detected = Installed.Find();
                            if (!Installed.Unchanged(plan.Installed,detected)) {
                                plan = Plan.For(detected);
                                StartPage();
                                return;
                            }
                            if (plan.Action == Operation.Uninstall) ConfirmRemoval();
                            else Run();
                        } catch (Exception ex) { notice.Text = ex.Message; ShowPart("Notice",true); }
                    } else if (Outcome.Action == Operation.Uninstall || Outcome.RestartRequired) Close();
                    else if (Open(new ProcessStartInfo(Plan.Target) {
                        WorkingDirectory = Path.GetDirectoryName(Plan.Target), UseShellExecute = true
                    })) Close();
                    break;
            }
        }

        internal void Secondary() {
            switch (page) {
                case Page.Working: AskStop(); break;
                case Page.ConfirmStop: UpdateAfterContinue(); break;
                case Page.Options: StartPage(); break;
                case Page.Remove: plan.Action = Operation.Repair; StartPage(); break;
                default: Close(); break;
            }
        }

        void UpdateAfterContinue() {
            page = Page.Start;
            Update(current);
        }

        void Read(string path) {
            Open(new ProcessStartInfo(Path.Combine(Environment.SystemDirectory,"notepad.exe"),"\"" + path + "\"") {
                UseShellExecute = false
            });
        }
        bool Open(ProcessStartInfo start) {
            try { using (Process.Start(start)) { } return true; }
            catch (Exception ex) {
                notice.Text = ex.Message;
                ShowPart("Notice",true);
                Notify(notice);
                return false;
            }
        }
    }
}
