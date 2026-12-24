using System;
using System.Collections.Generic;
using System.Linq;
using System.Management;
using System.Net;
using System.Net.NetworkInformation;
using System.Net.Sockets;

namespace StreamSetup {
    // The approved core takes individual allowed IPv4 peers. Derive addresses
    // from the local Windows profile only. No network probes or DNS requests.
    internal static class PrivateNetwork {
        static uint Number(IPAddress address) {
            uint result = 0;
            foreach (byte part in address.GetAddressBytes()) result = (result << 8) | part;
            return result;
        }
        static bool Local(uint value) =>
            (value >> 24) == 10 || (value >> 20) == 0xac1 || (value >> 16) == 0xc0a8;

        internal static IEnumerable<string> Allowed(IPAddress local, IPAddress mask, bool isPrivate) {
            if (!isPrivate || local == null || mask == null || local.AddressFamily != AddressFamily.InterNetwork ||
                mask.AddressFamily != AddressFamily.InterNetwork) yield break;
            uint address = Number(local), subnet = Number(mask);
            uint hosts = ~subnet;
            if (!Local(address) || subnet == 0 || (hosts & (hosts+1)) != 0 || hosts < 3) yield break;
            // The core accepts a single command line. On very broad networks
            // stay in the nearest /22. Never widen the actual adapter's mask.
            subnet |= 0xfffffc00u;
            uint first = address & subnet, last = first | ~subnet;
            for (uint ip = first + 1; ip < last; ++ip) {
                if (ip == address || !Local(ip)) continue;
                yield return new IPAddress(new byte[] { (byte)(ip>>24), (byte)(ip>>16),
                    (byte)(ip>>8), (byte)ip }).ToString();
            }
        }

        internal static string[] Current() {
            var allowed = new SortedSet<int>();
            var denied = new HashSet<int>();
            using (var search = new ManagementObjectSearcher(@"root\StandardCimv2",
                "SELECT InterfaceIndex, NetworkCategory FROM MSFT_NetConnectionProfile"))
            using (var profiles = search.Get()) {
                foreach (ManagementBaseObject profile in profiles) using (profile) {
                    int index = Convert.ToInt32(profile["InterfaceIndex"]);
                    if (Convert.ToInt32(profile["NetworkCategory"]) == 1) allowed.Add(index);
                    else denied.Add(index);
                }
            }
            allowed.ExceptWith(denied);
            var result = new HashSet<string>(StringComparer.Ordinal);
            foreach (var adapter in NetworkInterface.GetAllNetworkInterfaces()) {
                if (adapter.OperationalStatus != OperationalStatus.Up || !adapter.Supports(NetworkInterfaceComponent.IPv4) ||
                    adapter.NetworkInterfaceType == NetworkInterfaceType.Tunnel ||
                    adapter.NetworkInterfaceType == NetworkInterfaceType.Loopback) continue;
                var config = adapter.GetIPProperties();
                if (!allowed.Contains(config.GetIPv4Properties().Index)) continue;
                foreach (var item in config.UnicastAddresses) {
                    if (item.Address.AddressFamily != AddressFamily.InterNetwork ||
                        item.DuplicateAddressDetectionState != DuplicateAddressDetectionState.Preferred) continue;
                    var range = Allowed(item.Address,item.IPv4Mask,true).ToArray();
                    if (result.Count + range.Length <= 1900) result.UnionWith(range);
                }
            }
            return result.OrderBy(value=>value,StringComparer.Ordinal).ToArray();
        }
    }
}
