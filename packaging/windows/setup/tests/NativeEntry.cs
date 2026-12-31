// In a private test process, run the shipping entry point with no arguments.
// Show the real native window and exercise keyboard focus without pressing Install.
using System;
using System.IO;
using System.Reflection;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Input;
using System.Windows.Media;
using System.Windows.Media.Imaging;
using System.Windows.Threading;
using System.Windows.Automation.Peers;
using System.Windows.Automation.Provider;

[assembly: System.Runtime.Versioning.TargetFramework(".NETFramework,Version=v4.8")]

class NativeEntry {
    static Grid root;
    static Window window;
    static bool success;
    static string name;
    static bool upgrade;
    static T Get<T>(string key) where T : FrameworkElement => (T)root.FindName(key);
    static void Capture(string state) {
        window.UpdateLayout();
        var dpi = VisualTreeHelper.GetDpi(root);
        var bitmap = new RenderTargetBitmap((int)Math.Round(root.ActualWidth*dpi.DpiScaleX),
            (int)Math.Round(root.ActualHeight*dpi.DpiScaleY),dpi.PixelsPerInchX,dpi.PixelsPerInchY,PixelFormats.Pbgra32);
        bitmap.Render(root);
        var encoder = new PngBitmapEncoder();
        encoder.Frames.Add(BitmapFrame.Create(bitmap));
        using (var file = File.Create(Path.Combine("renders",name+"-entry-"+state+".png"))) encoder.Save(file);
    }
    static void Click(string element) {
        if (element != "Options" && element != "Secondary") throw new InvalidOperationException();
        Get<Button>(element).RaiseEvent(new RoutedEventArgs(Button.ClickEvent));
    }
    static void Test() {
        try {
            window = Application.Current.MainWindow;
            root = (Grid)window.Content;
            string text = Get<TextBlock>("Heading").Text;
            Console.WriteLine("Real first page: " + text + ", focus: " + (Keyboard.FocusedElement as FrameworkElement)?.Name);
            if (text != (upgrade ? "An update is ready" : "Ready to install")) throw new Exception("Unexpected installation state, no setup action was taken.");
            if (Keyboard.FocusedElement != Get<Button>("Primary")) throw new Exception("Primary action did not receive focus.");
            if (!Get<Button>("Primary").IsDefault) throw new Exception("Missing default button.");
            var options = new ButtonAutomationPeer(Get<Button>("Options"));
            if (options.GetName() != "Installation options") throw new Exception("Missing accessible options name.");
            Capture("start");
            Click("Options");
            if (Get<StackPanel>("Advanced").Visibility != Visibility.Visible) throw new Exception("Cannot navigate options.");
            Console.WriteLine("Options focus: " + (Keyboard.FocusedElement as FrameworkElement)?.Name);
            if (Keyboard.FocusedElement != Get<CheckBox>("Desktop")) throw new Exception("Desktop option did not receive focus.");
            if (!Get<CheckBox>("Desktop").MoveFocus(new TraversalRequest(FocusNavigationDirection.Next)) ||
                Keyboard.FocusedElement != Get<CheckBox>("Network")) throw new Exception("Unexpected tab order.");
            if (!Get<CheckBox>("Network").MoveFocus(new TraversalRequest(FocusNavigationDirection.Previous)) ||
                Keyboard.FocusedElement != Get<CheckBox>("Desktop")) throw new Exception("Reverse tab traversal failed.");
            if (root.FindName("Address") != null || (!upgrade && Get<CheckBox>("Network").IsChecked != true))
                throw new Exception("Network preferences must not require client input.");
            if (name == "Amaterasu") {
                if (!Get<CheckBox>("Drivers").IsVisible || (!upgrade && Get<CheckBox>("Drivers").IsChecked != true))
                    throw new Exception("Streaming drivers must be included by default.");
                if (!Get<CheckBox>("Network").MoveFocus(new TraversalRequest(FocusNavigationDirection.Next)) ||
                    Keyboard.FocusedElement != Get<CheckBox>("Drivers")) throw new Exception("Drivers not reachable by keyboard.");
            } else if (Get<CheckBox>("Drivers").IsVisible) throw new Exception("Unexpected Tsuki driver option.");
            if (upgrade) {
                object saved = Microsoft.Win32.Registry.GetValue(@"HKEY_LOCAL_MACHINE\SOFTWARE\Amaterasu\Setup", "Drivers", "1");
                if (Get<CheckBox>("Drivers").IsChecked != ((string)saved == "1"))
                    throw new Exception("Upgrade lost the installed driver preference.");
            }
            Capture("options");
            if (root.ActualHeight >= 448 && root.ActualWidth >= 652 && Get<ScrollViewer>("Scroller").ScrollableHeight > 0)
                throw new Exception("Options overflow the default window.");
            Click("Secondary");
            if (Get<TextBlock>("Heading").Text != text) throw new Exception("Cannot return to first page.");
            if (Keyboard.FocusedElement != Get<Button>("Primary")) throw new Exception("Back lost focus.");
            success = true;
        } catch (Exception ex) { Console.WriteLine(ex); }
        finally { if (window != null) window.Close(); else Application.Current?.Shutdown(); }
    }

    [STAThread]
    static int Main(string[] args) {
        try {
            upgrade = args.Length == 2 && args[1] == "--upgrade";
            var assembly = Assembly.LoadFile(Path.GetFullPath(args[0]));
            name = assembly.GetName().Name.Replace("Setup","");
            Directory.CreateDirectory("renders");
            Dispatcher.CurrentDispatcher.BeginInvoke(DispatcherPriority.ApplicationIdle,new Action(Test));
            int status = (int)assembly.EntryPoint.Invoke(null,new object[]{ new string[0] });
            Console.WriteLine("Native cancel exit: " + status);
            return success && status == 1602 ? 0 : 1;
        } catch (Exception ex) { Console.WriteLine(ex); return 1; }
    }
}
