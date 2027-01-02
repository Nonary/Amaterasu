using System;
using System.ComponentModel;
using System.Diagnostics;
using System.IO;
using System.Linq;
using System.Reflection;
using System.Runtime.InteropServices;
using System.Threading;
using System.Threading.Tasks;
using System.Windows;
using System.Windows.Automation;
using System.Windows.Automation.Peers;
using System.Windows.Controls;
using System.Windows.Controls.Primitives;
using System.Windows.Input;
using System.Windows.Interop;
using System.Windows.Markup;
using System.Windows.Media;
using System.Windows.Media.Animation;
using System.Windows.Media.Imaging;

namespace StreamSetup {
    internal sealed class SetupWindow : Window {
        enum Page { Channel, Discovery, Start, Remove, Working, ConfirmStop, Result, Block }
        readonly Grid root;
        readonly RadioButton stable, preview, portable, alwaysOn;
        readonly ToggleButton expand;
        readonly CheckBox automatic, discovery;
        bool loading, desktopChosen, initialAutomatic;
        readonly Action reserve;
        string[] arguments;
        string report;
        internal Process Successor { get; private set; }
        Plan plan;
        readonly bool host = Product.Host;
        readonly Button primary, secondary, remove;
        readonly CheckBox desktop, network, drivers;
        readonly TextBlock heading, description, notice;
        readonly ScrollViewer scroll;
        readonly ProgressBar bar;
        bool contrast = SystemParameters.HighContrast;
        Page page;
        bool completed => page == Page.Result && Outcome?.Status == Status.Success;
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

        internal SetupWindow(Plan plan, Action reserve = null) {
            this.reserve = reserve;
            this.plan = plan;
            desktopChosen = plan.DesktopExplicit;
            var assembly = Assembly.GetExecutingAssembly();
            using (Stream input = assembly.GetManifestResourceStream("Window.xaml"))
                root = (Grid)XamlReader.Load(input);
            Title = Product.DisplayName + " Setup";
            WindowStartupLocation = WindowStartupLocation.CenterScreen;
            var area = SystemParameters.WorkArea;
            Width = Math.Min(960,area.Width);
            Height = Math.Min(630,area.Height);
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
            Ui<Image>("Painting").RenderTransform = new TranslateTransform();
            Ui<Image>("Mark").Source = Ui<Image>("Moon").Source = mark;
            Text("Name").Text = Product.Name;
            Text("Tag").Text = host ? "S T R E A M I N G   H O S T" : "S T R E A M I N G   C L I E N T";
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
            stable = Ui<RadioButton>("Stable");
            preview = Ui<RadioButton>("Preview");
            stable.Checked += ChannelChanged;
            preview.Checked += ChannelChanged;
            Button("Bundled").Click += (s,e) => Bundled();
            desktop = Ui<CheckBox>("Desktop");
            network = Ui<CheckBox>("Network");
            drivers = Ui<CheckBox>("Drivers");
            portable = Ui<RadioButton>("Portable");
            alwaysOn = Ui<RadioButton>("AlwaysOn");
            expand = Ui<ToggleButton>("ShowAdvanced");
            automatic = Ui<CheckBox>("Automatic");
            discovery = Ui<CheckBox>("Discovery");
            ShowPart("Modes",host);
            ShowPart("Location",host);
            ShowPart("OptionLine",host);
            ShowPart("AdvancedHeader",host);
            Button("Browse").Click += (s,e) => Browse();
            AutomationProperties.SetHelpText(desktop,"The Start menu shortcut is always included.");
            expand.Checked += OptionsChanged;
            expand.Unchecked += OptionsChanged;
            desktop.Click += (s,e) => desktopChosen = true;
            network.Checked += OptionsChanged;
            network.Unchecked += OptionsChanged;
            portable.Checked += OptionsChanged;
            alwaysOn.Checked += OptionsChanged;
            ShowPart("Drivers",host);
            ShowPart("Extras",host);
            Ui<AccessText>("NetworkTitle").Text = host ? "Private _network firewall rules" : "Private _network discovery";
            AutomationProperties.SetName(network,host ? "Private network firewall rules" : "Private network discovery");
            Text("NetworkHint").Text = host ? "Allow streaming on your private subnet." : "Find nearby PCs on private networks.";
            Text("ShortcutHint").Text = "The Start menu shortcut is always included.";
            Text("Extras").Text = "Set up virtual display and USB/IP support.";
            AutomationProperties.SetHelpText(drivers,Text("Extras").Text);
            AutomationProperties.SetHelpText(network,Text("NetworkHint").Text);
            drivers.ToolTip = Text("Extras").Text;
            network.ToolTip = Text("NetworkHint").Text;
            remove.Click += (s,e) => { RememberOptions(); ConfirmRemoval(); };
            primary.Click += (s,e) => Primary();
            secondary.Click += (s,e) => Secondary();
            Button("OpenFolder").Click += (s,e) => Open(new ProcessStartInfo(plan.Root) {UseShellExecute=true});
            Button("Guide").Click += (s,e) => Read(Path.Combine(plan.Root,"Getting started.txt"));
            Button("Review").Click += (s,e) => {
                try {
                    var detected = Installed.Find();
                    if (!Installed.Unchanged(plan.Installed,detected)) plan = Plan.For(detected);
                    StartPage();
                    if (plan.Block == null) drivers.Focus();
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
                int dark = 0;
                DwmSetWindowAttribute(new WindowInteropHelper(this).Handle,20,ref dark,sizeof(int));
            };
            Ui<Canvas>("Petals").SizeChanged += (s,e) => Petals();
            root.SizeChanged += (s,e) => Adapt(e.NewSize);
            Loaded += (s,e) => {
                SystemParameters.StaticPropertyChanged += SystemChanged;
                Petals();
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
            Adapt(root.RenderSize);
            Petals();
        }

        void ApplyPalette() {
            var resources = root.Resources;
            Action<string,string> add = (key,color) => {
                var brush = new SolidColorBrush((Color)ColorConverter.ConvertFromString(color));
                brush.Freeze();
                resources[key] = brush;
            };
            add("Surface","#FFFCF7"); add("Paper",host ? "#F4EAD9" : "#E4EBF4");
            add("OffThumb","#FFFFFF"); add("Raised","#FFFDF9"); add("Line","#DED7CD"); add("Outline","#918A81");
            add("Text","#241F1D"); add("Muted","#685F58"); add("Ink","#FFFFFF");
            add("Accent",host ? "#B03924" : "#385884"); add("Tint",host ? "#FCEDE4" : "#EAF1FD");
            add("Danger","#9E2426"); add("Warning","#94600A"); add("Focus","#5A4336");
            add("Far","#334975"); add("Near","#233456");
            resources["Halo"] = new RadialGradientBrush(Color.FromArgb(112,80,128,237),Colors.Transparent);
            if (!contrast) return;
            foreach (string key in new[] {"Surface","Raised","Paper","Tint"}) resources[key] = SystemColors.WindowBrush;
            foreach (string key in new[] {"Text","Muted","Line","Focus","Outline"}) resources[key] = SystemColors.WindowTextBrush;
            resources["OffThumb"] = SystemColors.WindowBrush;
            resources["Accent"] = resources["Warning"] = resources["Danger"] = SystemColors.HighlightBrush;
            resources["Ink"] = SystemColors.HighlightTextBrush;
        }

        static Thickness PaddingFor(double x, double y) => new Thickness(x,y,x,y);

        void Adapt(Size size) {
            if (size.Width <= 0 || size.Height <= 0) return;
            bool wide = size.Width >= 780 && size.Height >= 470;
            bool compact = size.Height < 402;
            bool shortWindow = size.Height < 505;
            bool slim = size.Width < 540;
            var hero = Ui<Grid>("Hero");
            int x = wide ? (size.Width >= 900 ? 46 : 32) : slim ? 20 : 32;
            double art = wide ? Math.Min(size.Width * 0.405, size.Height * 0.85) : size.Width;
            Grid.SetColumnSpan(hero,wide ? 1 : 2);
            Grid.SetRowSpan(hero,wide ? 2 : 1);
            hero.Width = wide ? art : Double.NaN;
            hero.Height = wide ? Double.NaN : compact ? 44 : shortWindow ? 60 : 80;
            var painting = Ui<Image>("Painting");
            painting.Height = wide ? Math.Min(size.Height * .73,art * 1.35) : hero.Height * 1.45;
            // Reveal the gate at the end without stretching the original print.
            painting.Width = wide ? Math.Max(art,painting.Height * 4 / 3) : Math.Min(size.Width * .48, hero.Height * 4);
            Canvas.SetRight(painting,wide ? Double.NaN : 0);
            double position = page == Page.Result ? .99 : page == Page.Channel || page == Page.Discovery ? .27 : .62;
            var pan = (TranslateTransform)painting.RenderTransform;
            double offset = wide ? (art - painting.Width) * position : 0;
            double previous = pan.X;
            pan.X = offset;
            if (previous != offset && wide && IsLoaded && !contrast && SystemParameters.ClientAreaAnimation)
                pan.BeginAnimation(TranslateTransform.XProperty,new DoubleAnimation(previous,offset,TimeSpan.FromMilliseconds(620)) {
                    EasingFunction = new CubicEase { EasingMode = EasingMode.EaseOut }, FillBehavior = FillBehavior.Stop });
            else pan.BeginAnimation(TranslateTransform.XProperty,null);
            Canvas.SetBottom(painting,wide ? 0 : Double.NaN);
            var mask = (LinearGradientBrush)root.Resources[wide ? "FadeTop" : "FadeLeft"];
            painting.OpacityMask = mask;
            var brand = Ui<StackPanel>("Brand");
            brand.Orientation = wide ? Orientation.Vertical : Orientation.Horizontal;
            brand.HorizontalAlignment = wide ? HorizontalAlignment.Center : HorizontalAlignment.Left;
            brand.VerticalAlignment = wide ? VerticalAlignment.Top : VerticalAlignment.Center;
            brand.Margin = wide ? new Thickness(0,Math.Max(20, size.Height*.066),0,0) : new Thickness(x,0,0,0);
            bool smallBrand = size.Height < 555;
            var logo = Ui<Image>("Mark");
            logo.Width = logo.Height = wide ? (smallBrand ? 48 : 62) : compact ? 28 : 38;
            logo.Margin = wide ? new Thickness(0,0,0,8) : new Thickness(0,0,10,0);
            Text("Name").FontSize = wide ? (smallBrand ? 36 : 43) : compact ? 21 : 26;
            ShowPart("Tag",wide);
            ShowPart("Mark",!contrast);
            ShowPart("Petals",wide && host && !contrast);
            ShowPart("Stages",!shortWindow);
            // Position the setup form from the step row, independent of its content height.
            bool form = page == Page.Start || page == Page.Channel;
            bool expanded = page == Page.Start && expand.IsChecked == true;
            double paneHeight = size.Height - (wide ? 0 : hero.Height);
            bool dense = paneHeight < 580;
            bool shortForm = paneHeight < 490;
            bool tight = expanded || shortForm;
            bool smallRows = compact || (expanded && shortForm);
            Ui<Grid>("Stages").Margin = new Thickness(x,dense ? 18 : 32,x,0);
            var body = Ui<StackPanel>("Body");
            body.VerticalAlignment = form ? VerticalAlignment.Top : VerticalAlignment.Center;
            body.Margin = new Thickness(x,shortForm ? 6 : dense ? 12 : 24,x,smallRows ? 4 : 10);
            heading.FontSize = compact ? 22 : dense || slim ? 28 : 35;
            description.Margin = new Thickness(0,compact ? 3 : 6,0,0);
            description.FontSize = compact ? 13 : 15;
            description.LineHeight = compact ? 17 : 22;
            ShowPart("Description",!form || (!compact && !(dense && expanded)));

            double gap = shortForm ? 6 : dense ? 10 : 16;
            Ui<StackPanel>("SetupOptions").Margin = new Thickness(0,gap,0,0);
            Ui<StackPanel>("Channels").Margin = new Thickness(0,gap,0,0);
            bool singleLine = expanded || compact;
            foreach (var mode in new[]{portable,alwaysOn}) {
                mode.Padding = PaddingFor(slim ? 12 : 16,tight ? 8 : dense ? 10 : 14);
                mode.MinHeight = smallRows ? 36 : 40;
                mode.Tag = singleLine ? "SingleLine" : "";
            }
            foreach (var id in new[]{"Portable","Service"}) {
                Ui<AccessText>(id+"Title").FontSize = slim || tight ? 16 : 18;
                ShowPart(id+"Art",!tight);
                ShowPart(id+"Hint",!singleLine);
            }
            Ui<DockPanel>("Location").Margin = new Thickness(0,smallRows ? 2 : tight ? 4 : 10,0,0);
            Ui<Border>("OptionLine").Margin = new Thickness(0,smallRows ? 2 : 6,0,2);
            foreach (var check in new[]{drivers,desktop,network,automatic,discovery})
                check.Padding = PaddingFor(0,smallRows ? 0 : tight ? 1 : dense ? 6 : 10);
            foreach (var icon in new[]{"DriverIcon","DiscoveryIcon","DesktopIcon","NetworkIcon","UpdateIcon"})
            {
                var glyph = Ui<Border>(icon);
                glyph.Width = glyph.Height = smallRows ? 28 : 36;
                glyph.Margin = smallRows ? new Thickness(4,0,16,0) : new Thickness(0,0,12,0);
            }
            foreach (var hint in new[]{"Extras","DiscoveryHint","ShortcutHint","NetworkHint","UpdateHint"})
                ShowPart(hint,!smallRows);

            ShowPart("Sun",!compact);
            ShowPart("Moonrise",!compact);
            foreach (var option in new[]{stable,preview})
                option.Padding = PaddingFor(slim ? 12 : 16,compact ? 8 : dense ? 12 : 16);
            Ui<AccessText>("PreviewTitle").FontSize = Ui<AccessText>("StableTitle").FontSize = slim ? 16 : 19;
            Button("Bundled").Margin = new Thickness(-5,compact ? 2 : 12,0,0);
            Ui<Border>("ActionLine").Margin = new Thickness(x,0,x,0);
            double formWidth = size.Width - (wide ? art : 0) - 2*x;
            primary.MinWidth = formWidth >= 450 ? 156 : 122;
            double footerPadding = compact || (expanded && shortForm) ? 7 : dense ? 12 : 20;
            Ui<Grid>("Actions").Margin = PaddingFor(0,footerPadding);
            bool note = !slim && !String.IsNullOrEmpty(Text("Footnote").Text);
            ShowPart("Footnote",note);
            ShowPart("SmallNote",slim && (page == Page.Start || page == Page.Remove || page == Page.Result));
            Text("SmallNote").Margin = new Thickness(0,4,0,0);
            ShowPart("InlineCheck",shortWindow && completed);
            ShowPart("ResultIcon",page == Page.Result && !completed && !compact);
        }

        // A few petals drift across the print. They are independent of real
        // installer progress and stop entirely with reduced motion.
        void Petals() {
            var canvas = Ui<Canvas>("Petals");
            canvas.Children.Clear();
            if (!host || contrast || !SystemParameters.ClientAreaAnimation || !IsLoaded) return;
            var random = new Random(18);
            for (int i = 0; i < 7; i++) {
                var turn = new RotateTransform();
                var move = new TranslateTransform();
                var transform = new TransformGroup();
                transform.Children.Add(turn);
                transform.Children.Add(move);
                var petal = new System.Windows.Shapes.Path {
                    Data = Geometry.Parse("M0 0 C-7 -2 -7 -9 -3 -13 L-1 -11 0 -14 C5 -10 6 -3 0 0Z"),
                    Fill = new SolidColorBrush(Color.FromArgb(174,224,(byte)random.Next(89,151),107)),
                    RenderTransform = transform
                };
                canvas.Children.Add(petal);
                double start = (i*43 % 97)/100.0;
                double duration = random.Next(11,19);
                var delay = TimeSpan.FromSeconds(-i*2.4);
                Action<Animatable,DependencyProperty,double,double> drift = (obj,key,from,to) =>
                    obj.BeginAnimation(key,new DoubleAnimation(from,to,TimeSpan.FromSeconds(duration)) {
                        BeginTime = delay, RepeatBehavior = RepeatBehavior.Forever });
                drift(move,TranslateTransform.YProperty,-20,canvas.ActualHeight+20);
                drift(move,TranslateTransform.XProperty,canvas.ActualWidth*start-90,canvas.ActualWidth*start+65);
                drift(turn,RotateTransform.AngleProperty,random.Next(180),random.Next(540,840));
            }
        }

        void Stage(int index) {
            for (int i = 1; i <= 3; i++) {
                var badge = Ui<Border>("Badge"+i);
                badge.SetResourceReference(Border.BackgroundProperty,i == index ? "Accent" : i < index ? "Tint" : "Surface");
                badge.SetResourceReference(Border.BorderBrushProperty,i <= index ? "Accent" : "Line");
                Text("Number"+i).SetResourceReference(ForegroundProperty,i == index ? "Ink" : i < index ? "Accent" : "Muted");
                bool done = i < index || (i == 3 && completed);
                ShowPart("Number"+i,!done);
                ShowPart("Done"+i,done);
                Text("Label"+i).SetResourceReference(ForegroundProperty,i == index ? "Accent" : "Muted");
            }
        }

        internal void ChooseChannel(string[] args, string reportPath, string selected) {
            arguments = args;
            report = reportPath;
            stable.IsChecked = selected == ReleaseChannel.Stable;
            preview.IsChecked = !stable.IsChecked.Value;
            Channels();
        }

        void ChannelChanged(object sender, RoutedEventArgs e) {
            if (page != Page.Channel) return;
            ShowPart("ReleaseError",false);
            primary.Content = "_Continue";
        }

        void Channels(string error = null) {
            Reset(Page.Channel, "Choose a release", "Pick a channel for Amaterasu and its core modules. You can change it later in the web console.",
                error == null ? "_Continue" : "_Try again", "_Cancel", "Windows x64");
            string bundled = plan.Action == Operation.Repair ? "_Manage installation" : "Use _bundled version  " + Product.Version;
            Ui<AccessText>("BundledLabel").Text = bundled;
            AutomationProperties.SetName(Button("Bundled"),bundled.Replace("_",""));
            ShowPart("Channels",true);
            Text("ReleaseError").Text = error;
            ShowPart("ReleaseError",error != null);
            if (error != null) Notify(Text("ReleaseError"));
            FocusPage();
        }

        string Selected => stable.IsChecked == true ? ReleaseChannel.Stable : ReleaseChannel.Preview;

        internal void Bundled() {
            if (page != Page.Channel) return;
            if (plan.Action != Operation.Repair && Selected == ReleaseChannel.Stable && Product.Version.Contains("-")) {
                Channels("The included build is a beta. Select Pre-Release to use it, or check online for Stable.");
                return;
            }
            plan.Channel = plan.Action == Operation.Repair ? null : Selected;
            StartPage();
        }

        internal void DownloadStep(Step step) {
            if (page != Page.Discovery) {
                Reset(Page.Discovery,"Getting Amaterasu","Setup checks the release and verifies the download before installing.",null,"_Cancel",Selected);
                ShowPart("Progress",true);
                FocusPage();
            }
            DisplayStep(step);
        }

        async void CheckRelease() {
            if (busy) return;
            var channel = Selected;
            cancellation = new CancellationTokenSource();
            var token = cancellation.Token;
            DownloadStep(new Step("Checking releases…"));
            string error = null;
            try {
                string command = Evergreen.Arguments(arguments,channel,report);
                Successor = await Task.Run(() => Evergreen.Discover(channel, command,
                    step => Dispatcher.Invoke(() => DownloadStep(step)), token));
            } catch (Exception ex) {
                if (!token.IsCancellationRequested)
                    error = ex is System.Net.WebException ? "Couldn’t reach the release server. Check your connection or use the bundled version." : ex.Message;
            } finally {
                cancellation.Dispose();
                cancellation = null;
            }
            if (Successor != null) { Close(); return; }
            if (token.IsCancellationRequested || error != null) { Channels(error); return; }
            plan.Channel = channel;
            StartPage();
        }

        void CancelCheck() {
            cancellation?.Cancel();
            secondary.IsEnabled = false;
            Text("Step").Text = "Cancelling…";
        }

        void Keys(object sender, KeyEventArgs e) {
            if (e.Key == Key.Escape) { Secondary(); e.Handled = true; }
            else if (e.Key == Key.PageDown || e.Key == Key.PageUp) {
                if (Ui<TextBox>("Details").IsKeyboardFocusWithin) return;
                if (e.Key == Key.PageDown) scroll.PageDown(); else scroll.PageUp();
                e.Handled = true;
            } else if ((e.Key == Key.O || e.SystemKey == Key.O) && Keyboard.Modifiers == ModifierKeys.Alt && page == Page.Start) {
                if (host) expand.IsChecked = true;
                network.Focus(); e.Handled = true;
            }
        }

        void ClosingWindow(object sender, CancelEventArgs e) {
            if (!busy) return;
            e.Cancel = true;
            if (page == Page.Working) AskStop();
            else if (page == Page.Discovery) CancelCheck();
        }

        void Reset(Page next, string title, string message, string ok, string alt, string footnote) {
            page = next;
            Stage(next == Page.Channel || next == Page.Discovery ? 1 : next == Page.Result ? 3 : 2);
            primary.Tag = next == Page.Channel || next == Page.Start ? "Forward" : null;
            heading.Text = title;
            description.Text = message;
            foreach (string name in new[] {"Channels","SetupOptions","Progress","Notice","Details","Links","ResultIcon","InlineCheck"})
                ShowPart(name,false);
            ShowPart("Primary",ok != null);
            ShowPart("Secondary",alt != null);
            primary.ToolTip = null;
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
            if (root.ActualWidth > 0) Adapt(root.RenderSize);
            scroll.ScrollToTop();
            Notify(heading);
        }

        static void Notify(FrameworkElement control) {
            if (AutomationPeer.ListenerExists(AutomationEvents.LiveRegionChanged))
                UIElementAutomationPeer.CreatePeerForElement(control)?.RaiseAutomationEvent(AutomationEvents.LiveRegionChanged);
        }

        void FocusPage() {
            if (!IsLoaded) return;
            if (page == Page.Channel) (stable.IsChecked == true ? stable : preview).Focus();
            else if (page == Page.Remove || page == Page.ConfirmStop || page == Page.Working || page == Page.Discovery) secondary.Focus();
            else primary.Focus();
        }

        void Browse() {
            if (plan.Installed != null) return;
            using (var picker = new System.Windows.Forms.FolderBrowserDialog {
                Description = "Select an empty installation folder, or a parent folder for Amaterasu.",
                SelectedPath = Directory.Exists(plan.Root) ? plan.Root : Path.GetDirectoryName(plan.Root),
                ShowNewFolderButton = true
            }) {
                if (picker.ShowDialog() != System.Windows.Forms.DialogResult.OK) return;
                try {
                    string path = picker.SelectedPath;
                    if (Directory.GetParent(path) == null || Directory.EnumerateFileSystemEntries(path).Any())
                        path = Path.Combine(path,Product.Folder);
                    path = InstallFolder.Normalize(path);
                    if (Directory.Exists(path) && Directory.EnumerateFileSystemEntries(path).Any())
                        throw new IOException("Choose an empty installation folder.");
                    plan.Root = path;
                    ShowPart("Notice",false);
                    UpdateOptions();
                } catch (Exception error) {
                    notice.Text = error.Message;
                    ShowPart("Notice",true);
                    Notify(notice);
                }
            }
        }

        void OptionsChanged(object sender, RoutedEventArgs args) {
            if (loading || page != Page.Start) return;
            if ((sender == portable || sender == alwaysOn) && plan.Installed == null && !desktopChosen)
                desktop.IsChecked = portable.IsChecked == true;
            UpdateOptions();
        }

        void UpdateOptions() {
            bool service = alwaysOn.IsChecked == true;
            ShowPart("Advanced",!host || expand.IsChecked == true);
            ShowPart("Automatic",host && !service);
            ShowPart("Discovery",host && service);
            bool retained = network.IsChecked != true && Program.RetainsListener(plan?.Installed);
            discovery.IsEnabled = network.IsChecked == true || retained;
            if (!discovery.IsEnabled) discovery.IsChecked = false;
            Text("DiscoveryHint").Text = retained ?
                "Keep the existing pre-login listener without adding firewall rules." : discovery.IsEnabled ? "Advertise this PC without allowing remote sign-in." : "Requires private network firewall rules.";
            Text("Folder").Text = plan.Root;
            Text("Folder").ToolTip = plan.Root;
            ShowPart("Browse",plan.Installed == null);
            string note = service ? "Separate pairing profile. Only admins can change app files." : "";
            if (!service && !InstallFolder.Same(plan.Root,Plan.DefaultRoot))
                note = "Portable inherits folder permissions. Choose a location you trust.";
            if (plan.Installed?.AlwaysOn == true)
                note = service ? "Setup will pause the service and disconnect active streams." : "Setup will stop the service. Your service profile will be kept.";
            Text("ModeNote").Text = note;
            ShowPart("ModeNote",host && note != "");
            primary.ToolTip = "Administrator approval required. Install to " + plan.Root;
            AutomationProperties.SetHelpText(primary,(string)primary.ToolTip);
            if (root.ActualWidth > 0) Adapt(root.RenderSize);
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
                string title = repair ? "Manage your installation" : (upgrade ? "An update is ready" : host ? "How should it run?" : "Ready to install");
                string message = repair ? "Repair your installation or change the options below." :
                    upgrade ? "Update from " + plan.Installed.Version + " to " + Product.Version + ". Your settings and pairings stay in place." :
                    Product.Name + " " + Product.Version + (plan.Channel == null ? "" : "  ·  " + plan.Channel);
                string action = repair ? "_Repair" : upgrade ? "_Update" : "_Install";
                Reset(Page.Start,title,message,action,arguments == null ? "_Cancel" : "_Back",
                    Math.Ceiling(Product.Bytes / 1048576.0) + " MB   ·   Admin required");
                loading = true;
                ShowPart("SetupOptions",true);
                ShowPart("Remove",repair);
                expand.IsChecked = false;
                portable.IsChecked = !plan.AlwaysOn;
                alwaysOn.IsChecked = plan.AlwaysOn;
                desktop.IsChecked = plan.Desktop;
                network.IsChecked = plan.Lan;
                drivers.IsChecked = plan.Drivers;
                discovery.IsChecked = plan.Discovery;
                var saved = host ? ReleaseChannel.Automatic : null;
                initialAutomatic = plan.AutomaticChange(saved) ?? saved ?? false;
                automatic.IsChecked = initialAutomatic;
                loading = false;
                UpdateOptions();
            }
            FocusPage();
        }

        void RememberOptions() {
            plan.AlwaysOn = host && alwaysOn.IsChecked == true;
            plan.Discovery = plan.AlwaysOn && discovery.IsEnabled && discovery.IsChecked == true;
            if (!host || plan.AlwaysOn) plan.AutomaticUpdates = null;
            else if (automatic.IsChecked != initialAutomatic) plan.AutomaticUpdates = automatic.IsChecked;
            plan.Desktop = desktop.IsChecked == true;
            plan.Lan = network.IsChecked == true;
            plan.Drivers = host && drivers.IsChecked == true;
        }

        internal void ConfirmRemoval() {
            Reset(Page.Remove,"Uninstall " + Product.Name + "?",
                "Setup will remove the app, its shortcuts and its firewall rules. Your settings and paired devices will stay on this PC.",
                "_Uninstall","_Back","Admin required");
            if (host) {
                ShowPart("Notice",true);
                notice.Text = (plan.Installed?.AlwaysOn == true ? "Setup will stop Always-on and disconnect active streams. " : "") +
                    "Shared display and USB/IP drivers and the display service will stay in place.";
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
            DisplayStep(step);
        }

        void DisplayStep(Step step) {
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
            try { reserve?.Invoke(); }
            catch (Exception error) { Complete(Result.Resolve(plan.Action,1603,error.Message)); return; }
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
            bool service = host && plan.AlwaysOn && !removed;
            bool launch = result.Succeeded && !removed && !result.RestartRequired && !service;
            string title, body;
            switch (result.Status) {
                case Status.Success:
                    title = Product.Name + (removed ? " was removed" : " is ready");
                    body = removed ? "Your settings and paired devices are still on this PC." :
                        service ? "Always-on starts automatically when you sign in. Open the web console to pair your devices with this host profile." :
                        host ? "Start Amaterasu and open the console link in its window. From there, pair your first device to begin streaming." :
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
            string ok = launch ? (host ? "_Start Amaterasu" : "_Open Tsuki") :
                (result.Succeeded ? "_Finish" : "_Try again");
            Reset(Page.Result,title,body,ok,launch || !result.Succeeded ? "_Close" : null,
                result.Succeeded ? (result.RestartRequired ? "Restart pending" : Product.Version) : "Code " + result.ExitCode);
            string symbol;
            switch (result.Status) {
                case Status.Success: symbol = null; break;
                case Status.RestartRequired: symbol = "M15 6A6.5 6.5 0 1 0 16 12M15 2V7H10"; break;
                case Status.RolledBack: symbol = "M8 4L3 9L8 14M3 9H12Q17 9 17 14V16"; break;
                case Status.Cancelled: symbol = "M5 10H15"; break;
                default: symbol = "M10 4V11 M10 15V16"; break;
            }
            Ui<System.Windows.Shapes.Path>("StatusMark").Data = symbol == null ? null : Geometry.Parse(symbol);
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
            ShowPart("Links",launch || (service && result.Succeeded && !result.RestartRequired) || review || !string.IsNullOrEmpty(result.Log) || details);
            ShowPart("OpenFolder",launch || (service && result.Succeeded && !result.RestartRequired));
            ShowPart("Guide",host && (launch || (service && result.Succeeded && !result.RestartRequired)));
            ShowPart("Log",!string.IsNullOrEmpty(result.Log));
            ShowPart("Copy",details);
            Button("Copy").Content = "Copy _details";
            Button("Log").Margin = new Thickness(launch || review ? 12 : 0,0,0,0);
            Button("Copy").Margin = new Thickness(launch || review || !string.IsNullOrEmpty(result.Log) ? 12 : 0,0,0,0);
            FocusPage();
        }

        internal void Primary() {
            switch (page) {
                case Page.Channel: CheckRelease(); break;
                case Page.Start: RememberOptions(); Run(); break;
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
                    } else if (Outcome.Action == Operation.Uninstall || Outcome.RestartRequired || plan.AlwaysOn) Close();
                    else if (Open(new ProcessStartInfo(plan.Target) {
                        WorkingDirectory = Path.GetDirectoryName(plan.Target), UseShellExecute = true
                    })) Close();
                    break;
            }
        }

        internal void Secondary() {
            switch (page) {
                case Page.Working: AskStop(); break;
                case Page.ConfirmStop: UpdateAfterContinue(); break;
                case Page.Discovery: CancelCheck(); break;
                case Page.Start:
                    if (arguments == null) Close();
                    else {
                        RememberOptions();
                        arguments = Evergreen.WithOptions(arguments,plan);
                        Channels();
                    }
                    break;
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
