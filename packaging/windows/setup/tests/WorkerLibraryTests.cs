using System;
using System.IO;
namespace StreamSetup {
    internal class WorkerLibraryTests {
        // Supply an isolated broker directory and a signed test.counter fixture.
        [STAThread]
        public static void Main(string[] args) {
            string state = Path.Combine(Path.GetTempPath(),"plugin test " + Guid.NewGuid().ToString("N"));
            try {
                using (var library = new WorkerLibrary(args[0], state)) {
                    string id = "test.counter", key = args[1], sig = args[2], worker = args[3];
                    if (library.Install(id,key,sig,worker, data => false) || File.Exists(Path.Combine(state,"state.sqlite")))
                        throw new Exception("Cancelling should not create a permission record");
                    var bad = Path.Combine(state,"modified.worker");
                    File.Copy(worker,bad); File.AppendAllText(bad,"modified");
                    foreach (var file in new[] {bad,worker}) {
                        try {
                            library.Install(file == bad ? id : "test.wrong",key,sig,file, data => {throw new Exception("Unexpected preview");});
                            throw new Exception("Accepted the wrong worker");
                        } catch (IOException ex) { if (!ex.Message.Contains("broker declined")) throw; }
                    }
                    if (!library.Install(id,key,sig,worker, data => data.Contains("publisher:") && data.Contains("settings")) ||
                        !File.Exists(Path.Combine(state,"state.sqlite")) || !File.Exists(Path.Combine(state,"Workers","plugin-test.counter.installed","package.worker")))
                        throw new Exception("Did not stage and register the signed worker");
                    try { library.Install(id,key,sig,worker, data => true); throw new Exception("Overwrote the installed plugin"); }
                    catch (IOException ex) { if (!ex.Message.Contains("installed")) throw; }
                    Console.WriteLine("PASS cancel, no state on cancel, altered package, ID mismatch, signed permission review, duplicate");
                }
            } finally { if (Directory.Exists(state)) Directory.Delete(state,true); }
        }
    }
}
