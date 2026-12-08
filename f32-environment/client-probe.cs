namespace F32StockEnvironment
{
    using System;
    using System.Collections.Generic;
    using System.Diagnostics;
    using System.IO;
    using System.Security.Principal;
    using System.Text;
    using System.Text.RegularExpressions;
    using System.Web.Script.Serialization;
    using System.Windows.Forms;
    using Microsoft.Win32;

    public static class ClientProbe
    {
        [STAThread]
        public static int Main(string[] args)
        {
            if (args.Length != 1) return 42;

            var proof = new Dictionary<string, object> { { "ready", false } };
            string output = null;
            try
            {
                var configPath = PlainPath(args[0]);
                var root = Path.GetDirectoryName(Path.GetDirectoryName(configPath));
                var programData = Environment.GetFolderPath(Environment.SpecialFolder.CommonApplicationData);
                var runKey = Path.GetFileName(root);
                Require(Regex.IsMatch(runKey, @"^f32-preflight-[0-9a-f]{32}$") &&
                    EqualPath(root, Path.Combine(programData, runKey)), "Unexpected scratch directory");

                using (var identity = WindowsIdentity.GetCurrent())
                {
                    var sid = identity.User.Value;
                    Require(String.Equals(Path.GetFileName(configPath), sid + ".json", StringComparison.Ordinal),
                        "Config filename differs from worker SID");
                    output = PlainPath(Path.Combine(root, sid));
                    proof["sid"] = sid;
                    Stage(output, proof, "native-entered");

                    var config = new JavaScriptSerializer().Deserialize<Dictionary<string, object>>(File.ReadAllText(configPath));
                    CheckIdentity(config, identity, proof, output);
                    CheckProfile(config, identity.User, runKey, proof, output);
                    CheckWindow(config, proof, output);
                    CheckShare(config, sid, runKey, proof, output);
                }
                Stage(output, proof, "probe-complete");
                proof["ready"] = true;
            }
            catch (Exception error)
            {
                proof["failure"] = new { type = error.GetType().Name, hresult = error.HResult };
            }
            if (output != null)
            {
                using (var receipt = new FileStream(Path.Combine(output, "probe.json"), FileMode.CreateNew, FileAccess.Write))
                using (var writer = new StreamWriter(receipt, Encoding.UTF8))
                    writer.Write(new JavaScriptSerializer().Serialize(proof));
            }
            return (bool)proof["ready"] ? 0 : 42;
        }

        static void CheckIdentity(Dictionary<string, object> config, WindowsIdentity identity,
            Dictionary<string, object> proof, string output)
        {
            Stage(output, proof, "identity");
            var sid = identity.User.Value;
            Require(sid == Text(config, "sid") && Regex.IsMatch(identity.Name, @"\\f32[0-9a-f]{16}$"), "Unexpected worker user");
            using (var process = Process.GetCurrentProcess())
            {
                Require(F32Native.Inspect(process.Id)[0] == sid + "|S-1-16-8192", "Expected a medium-integrity worker");
                proof["session"] = process.SessionId;
                Require(process.SessionId == Convert.ToInt32(config["session"]), "Unexpected desktop session");
            }
            foreach (var group in identity.Groups)
                Require(group.Value != "S-1-5-32-544", "Unexpected administrator group");
            Require(new WindowsPrincipal(identity).IsInRole(new SecurityIdentifier("S-1-5-32-545")), "Expected Users membership");
            foreach (string name in Environment.GetEnvironmentVariables().Keys)
                Require(!name.StartsWith("ANALIZ_", StringComparison.OrdinalIgnoreCase) &&
                    !name.StartsWith("WEBVIEW2_", StringComparison.OrdinalIgnoreCase), "Diagnostic environment override");
            proof["mediumIntegrity"] = true;

            Stage(output, proof, "active-desktop");
            var desktop = F32Native.ActiveDesktop();
            Require(desktop == Text(config, "desktop"), "Unexpected input desktop");
            proof["desktop"] = desktop;
        }

        static void CheckProfile(Dictionary<string, object> config, SecurityIdentifier sid, string runKey,
            Dictionary<string, object> proof, string output)
        {
            Stage(output, proof, "known-folders");
            var profile = PlainPath(F32Native.Folder("5E6C858F-0E22-4760-9AFE-EA3317B67173", 0));
            Require(IsBelow(profile, Text(config, "profilesRoot")), "Foreign profile root");
            var documents = ProfileFolder("FDD39AD0-238F-46AF-ADB4-6C85480369C7", profile);
            var local = ProfileFolder("F1B32785-6FBA-4FCF-9D55-7B8E7F157091", profile);
            var roaming = ProfileFolder("3EB685DB-65F9-4CF6-A03A-E3EF65729F3D", profile);
            Require(EqualPath(PlainPath(Environment.GetEnvironmentVariable("USERPROFILE")), profile) &&
                EqualPath(PlainPath(Environment.GetEnvironmentVariable("LOCALAPPDATA")), local) &&
                EqualPath(PlainPath(Environment.GetEnvironmentVariable("APPDATA")), roaming), "Profile and Known Folders differ");
            var marker = @"Software\F32Preflight-" + runKey;
            using (var key = Registry.CurrentUser.CreateSubKey(marker)) key.SetValue("Owner", sid.Value);
            using (var mapped = Registry.Users.OpenSubKey(sid.Value + "\\" + marker))
                Require(mapped != null && Equals(mapped.GetValue("Owner"), sid.Value), "HKCU marker differs from worker SID");
            proof["hkcuRoot"] = @"HKEY_USERS\" + sid.Value;
            proof["knownFolders"] = new { profile, documents, localAppData = local, roamingAppData = roaming };
        }

        static void CheckWindow(Dictionary<string, object> config, Dictionary<string, object> proof, string output)
        {
            Stage(output, proof, "own-window-create");
            using (var form = new Form { Text = "F32 desktop probe", StartPosition = FormStartPosition.CenterScreen })
            {
                form.Show();
                Application.DoEvents();
                var window = form.Handle;
                Stage(output, proof, "own-window-visible");
                Require(F32Native.IsOwnVisibleWindow(window) && F32Native.ActiveDesktop() == Text(config, "desktop"),
                    "Worker window is not visible on the input desktop");
                Stage(output, proof, "own-window-close");
                form.Close();
                Application.DoEvents();
                Require(!F32Native.IsWindow(window), "Worker window remained open");
            }
            proof["ownWindowClosed"] = true;
        }

        static void CheckShare(Dictionary<string, object> config, string sid, string rootKey,
            Dictionary<string, object> proof, string output)
        {
            var runKey = Text(config, "runKey");
            var share = Text(config, "share");
            Require(rootKey == "f32-preflight-" + runKey && share == @"\\localhost\f32-" + runKey + "$", "Unexpected temporary share");
            var role = Text(config, "role");
            var writer = Text(config, "writerSid");
            var control = Path.Combine(share, "control.txt");
            var expected = "f32:" + runKey + ":" + writer;
            if (role == "A")
            {
                Stage(output, proof, "smb-write");
                Require(sid == writer, "Unexpected writer SID");
                var bytes = Encoding.ASCII.GetBytes(expected);
                using (var file = new FileStream(control, FileMode.CreateNew, FileAccess.Write, FileShare.None))
                {
                    file.Write(bytes, 0, bytes.Length);
                    file.Flush(true);
                }
            }
            else
            {
                Stage(output, proof, "smb-read");
                Require(role == "B" && sid != writer && File.ReadAllText(control) == expected, "Unexpected reader or SMB content");
            }
            proof["smbRole"] = role;
        }

        static string ProfileFolder(string id, string profile)
        {
            var path = Path.GetFullPath(F32Native.Folder(id, 0x4000)); // KF_FLAG_DONT_VERIFY
            Require(IsBelow(path, profile), "Known Folder escaped the worker profile");
            if (!Directory.Exists(path))
            {
                PlainPath(Path.GetDirectoryName(path));
                Directory.CreateDirectory(path);
            }
            return PlainPath(path);
        }

        static string PlainPath(string value)
        {
            var path = Path.GetFullPath(value);
            Require(Regex.IsMatch(path, @"^[A-Za-z]:\\"), "Expected a local absolute path");
            for (var entry = path; entry != null; entry = Path.GetDirectoryName(entry))
                Require((File.GetAttributes(entry) & FileAttributes.ReparsePoint) == 0, "Reparse point in test path");
            return path;
        }

        static bool EqualPath(string a, string b) { return String.Equals(a, b, StringComparison.OrdinalIgnoreCase); }
        static bool IsBelow(string path, string parent) { return path.StartsWith(parent.TrimEnd('\\') + "\\", StringComparison.OrdinalIgnoreCase); }
        static string Text(Dictionary<string, object> config, string field) { return (string)config[field]; }

        static void Require(bool result, string reason)
        {
            if (!result) throw new InvalidOperationException(reason);
        }

        static void Stage(string output, Dictionary<string, object> proof, string name)
        {
            proof["stage"] = name;
            File.WriteAllText(Path.Combine(output, "stage.txt"), name, Encoding.ASCII);
        }
    }
}
