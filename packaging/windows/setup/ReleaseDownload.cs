using System;
using System.IO;
using System.Net;
using System.Threading;

namespace StreamSetup {
    internal static class ReleaseDownload {
        // Call sites supply only fixed GitHub endpoints, validated release
        // asset URLs or hexadecimal object names. Never forward credentials.
        internal static void Fetch(string url, Stream target, long limit, CancellationToken stop, Action<int> progress = null) {
            for (int hop = 0; hop < 3; hop++) {
                stop.ThrowIfCancellationRequested();
                var request = (HttpWebRequest)WebRequest.Create(url);
                request.AllowAutoRedirect = false;
                request.UserAgent = "Amaterasu-Setup";
                request.Timeout = request.ReadWriteTimeout = 30000;
                using (stop.Register(request.Abort))
                using (var response = (HttpWebResponse)request.GetResponse()) {
                    if (response.StatusCode != HttpStatusCode.OK) {
                        Uri next;
                        if ((int)response.StatusCode < 300 || (int)response.StatusCode >= 400 ||
                            !Uri.TryCreate(response.Headers["Location"], UriKind.Absolute, out next) ||
                            next.Scheme != "https" || next.Host != "release-assets.githubusercontent.com" ||
                            !next.IsDefaultPort || next.UserInfo.Length != 0) break;
                        url = next.AbsoluteUri;
                        continue;
                    }
                    using (var stream = response.GetResponseStream()) {
                        byte[] bytes = new byte[65536];
                        long total = limit;
                        int count, previous = 0;
                        while ((count = stream.Read(bytes, 0, bytes.Length)) > 0) {
                            stop.ThrowIfCancellationRequested();
                            if ((limit -= count) < 0) throw new InvalidDataException("Release download is too large.");
                            target.Write(bytes, 0, count);
                            if (progress != null) {
                                int percent = (int)(100 * (total - limit) / total);
                                if (percent != previous) progress(previous = percent);
                            }
                        }
                    }
                    return;
                }
            }
            throw new IOException("Unexpected release redirect.");
        }
    }
}
