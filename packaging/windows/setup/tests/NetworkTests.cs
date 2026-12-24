// No contact with clients. Only the last check reads the local Windows profile.
using System;
using System.Linq;
using System.IO;
using System.Diagnostics;
using System.Net;
namespace StreamSetup {
    static class NetworkTests {
        static bool IsIPv4(string text) {
            IPAddress ip;
            return IPAddress.TryParse(text, out ip) && ip.AddressFamily == System.Net.Sockets.AddressFamily.InterNetwork &&
                ip.ToString() == text && !IPAddress.IsLoopback(ip) && ip.GetAddressBytes()[0] < 224;
        }
        static string[] Range(string address, string mask, bool isPrivate=true) =>
            PrivateNetwork.Allowed(IPAddress.Parse(address),IPAddress.Parse(mask),isPrivate).ToArray();
        static void Require(bool ok,string what) {
            if (!ok) throw new Exception(what);
            Console.WriteLine("PASS " + what);
        }
        static void RoundTrip(string[] peers) {
            string root = AppDomain.CurrentDomain.BaseDirectory;
            string profile = Path.Combine(root,"User space & accents é");
            var start = HostLauncher.Prepare(root,profile,peers);
            Require(start.FileName==Path.Combine(root,"vibeshine-core.exe") && start.WorkingDirectory==root &&
                !start.UseShellExecute && start.EnvironmentVariables["VIBESHINE_WEB_DIR"]==Path.Combine(root,"web"),"Direct launch and existing web folder");
            // Substitute this inert test program before starting any process.
            // No core is present in the temporary component test directory.
            start.FileName=typeof(NetworkTests).Assembly.Location;
            start.EnvironmentVariables["FIXTURE_COUNT"]=peers.Length.ToString();
            start.EnvironmentVariables["FIXTURE_STATE"]=Path.Combine(profile,"state.sqlite");
            using (var child=Process.Start(start)) {
                child.WaitForExit();
                Require(child.ExitCode==0,"Windows process argument round trip, "+peers.Length+" allowed clients");
            }
        }
        static int Main(string[] args) {
            if (args.Length>0) {
                return args.Length>=2 && args[0]=="serve" &&
                    args[1]==Environment.GetEnvironmentVariable("FIXTURE_STATE") &&
                    args.Length-2==int.Parse(Environment.GetEnvironmentVariable("FIXTURE_COUNT")) &&
                    args.Skip(2).All(IsIPv4) ? 0 : 1;
            }
            var lan=Range("192.168.1.17","255.255.255.0");
            Require(lan.Length==253 && !lan.Contains("192.168.1.17") && !lan.Contains("192.168.1.0") &&
                !lan.Contains("192.168.1.255") && lan.Contains("192.168.1.42"),"Private LAN without local, network or broadcast addresses");
            Require(Range("192.168.1.17","255.255.255.0",false).Length==0,"Public and unknown profiles excluded");
            Require(Range("192.0.2.1","255.255.255.0").Length==0 && Range("172.32.0.1","255.255.255.0").Length==0,
                "No non-private ranges");
            Require(Range("172.16.0.65","255.255.255.252").Single()=="172.16.0.66","Narrow network boundary");
            Require(Range("10.0.2.1","255.0.0.0").Length==1021,"Broad networks bounded to a local /22");
            Require(Range("10.0.0.1","0.0.0.0").Length==0 && Range("10.0.0.2","255.0.255.0").Length==0,
                "Invalid masks fail closed");
            RoundTrip(new string[0]);
            RoundTrip(lan);
            RoundTrip(Range("192.168.128.1","255.255.252.0").Concat(Range("192.168.252.1","255.255.252.0")).Take(1900).ToArray());
            var launch=PrivateNetwork.Current();
            Require(launch.All(IsIPv4) && string.Join(" ",launch).Length <= 30400 &&
                launch.Distinct().Count()==launch.Length,"Local Windows profile read, no duplicates or command overflow");
            return 0;
        }
    }
}
