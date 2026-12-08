[CmdletBinding()]
param()
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$Repo = 'v2029944-ui/HTML-test'
$Base = '7dc23c6896ecbe3fdd5d9c525712ab3188ae9f5c'
$Branch = 'test/f32-windows-environment'

function Require([bool]$Condition, [string]$Reason) {
    if (!$Condition) { throw $Reason }
}
function Account-Description([ValidatePattern('^[0-9a-f]{32}$')][string]$RunId, [ValidateSet('A','B')][string]$Label) {
    "F32-$RunId/$Label"
}
function Preflight-Failure([string]$Checkpoint, [Management.Automation.ErrorRecord]$Record) {
    $exception = $Record.Exception
    $failure = [ordered]@{ checkpoint = $Checkpoint; type = $exception.GetType().Name
        hresult = $exception.HResult; line = $Record.InvocationInfo.ScriptLineNumber }
    $cause = $exception.InnerException
    if ($cause) {
        $failure.cause = $cause.GetType().Name
        $failure.causeHresult = $cause.HResult
        if ($cause -is [ComponentModel.Win32Exception]) { $failure.nativeCode = $cause.NativeErrorCode }
        $api = $cause.Data['F32Api']
        if ($api -in @('LogonUserW', 'CreateProcessWithTokenW', 'OpenWindowStationW', 'OpenInputDesktop',
            'GetUserObjectInformationW', 'GetUserObjectSecurity', 'SetUserObjectSecurity',
            'CreateDesktopW', 'SetThreadDesktop', 'SwitchDesktop', 'CloseDesktop', 'EnumDesktopWindows')) { $failure.nativeApi = $api }
        $check = $cause.Data['F32Check']
        if ($check -in @('logon-sid', 'logon-group', 'process-sid', 'process-integrity')) { $failure.tokenCheck = $check }
    }
    $failure
}
function LocalPath([string]$Path) {
    $full = [IO.Path]::GetFullPath($Path)
    Require ($full -match '^[A-Za-z]:\\') 'Expected a local absolute path'
    # Hidden filesystem entries (including ProgramData) still need inspection.
    $cursor = Get-Item -LiteralPath $full -Force -ErrorAction Stop
    while ($null -ne $cursor) {
        Require (!(($cursor.Attributes -band [IO.FileAttributes]::ReparsePoint))) 'Reparse point in a test path'
        if ($cursor -is [IO.FileInfo]) { $cursor = $cursor.Directory }
        else { $cursor = $cursor.Parent }
    }
    $full
}
function IsBelow([string]$Path, [string]$RootPath) {
    $Path.StartsWith($RootPath.TrimEnd('\') + '\', [StringComparison]::OrdinalIgnoreCase)
}
function Initialize-Native {
    $nativeSource = @'
using System;
using System.Collections;
using System.Collections.Generic;
using System.ComponentModel;
using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Security;
using System.Security.AccessControl;
using System.Security.Principal;
using System.Text;
using System.Threading;

public static class F32Native {
    [StructLayout(LayoutKind.Sequential, CharSet=CharSet.Unicode)]
    struct Startup {
        public int size;
        public string reserved, desktop, title;
        public int x, y, width, height, xChars, yChars, fill, flags;
        public short show, reservedSize;
        public IntPtr reservedBytes, input, output, error;
    }
    [StructLayout(LayoutKind.Sequential)]
    internal struct Child { public IntPtr process, thread; public int pid, tid; }
    [StructLayout(LayoutKind.Sequential)]
    struct SecurityAttributes { public int size; public IntPtr descriptor; public int inherit; }

    [DllImport("advapi32.dll", CharSet=CharSet.Unicode, ExactSpelling=true, SetLastError=true)]
    static extern bool LogonUserW(string name, string domain, IntPtr password, int logonType, int provider, out IntPtr token);
    [DllImport("advapi32.dll", CharSet=CharSet.Unicode, ExactSpelling=true, SetLastError=true)]
    static extern bool CreateProcessWithTokenW(IntPtr token, int logonFlags,
        string exe, StringBuilder command, int flags, IntPtr env, string cwd, ref Startup info, out Child child);
    [DllImport("kernel32.dll", SetLastError=true)]
    static extern IntPtr OpenProcess(uint access, bool inherit, int pid);
    [DllImport("kernel32.dll", SetLastError=true)]
    static extern bool CloseHandle(IntPtr handle);
    [DllImport("kernel32.dll", SetLastError=true)]
    static extern uint WaitForSingleObject(IntPtr handle, uint milliseconds);
    [DllImport("kernel32.dll", SetLastError=true)]
    static extern bool GetExitCodeProcess(IntPtr handle, out uint exitCode);
    [DllImport("kernel32.dll", SetLastError=true)]
    static extern bool TerminateProcess(IntPtr handle, uint exitCode);
    [DllImport("advapi32.dll", SetLastError=true)]
    static extern bool OpenProcessToken(IntPtr process, uint access, out IntPtr token);
    [DllImport("advapi32.dll", SetLastError=true)]
    static extern bool GetTokenInformation(IntPtr token, int kind, IntPtr data, int capacity, out int size);
    [DllImport("shell32.dll")]
    static extern int SHGetKnownFolderPath(ref Guid folder, uint flags, IntPtr token, out IntPtr path);
    [DllImport("user32.dll")] static extern IntPtr GetProcessWindowStation();
    [DllImport("kernel32.dll")] static extern uint GetCurrentThreadId();
    [DllImport("user32.dll")] static extern IntPtr GetThreadDesktop(uint thread);
    [DllImport("user32.dll", SetLastError=true)] static extern IntPtr OpenInputDesktop(int flags, bool inherit, int access);
    [DllImport("user32.dll", SetLastError=true)] static extern bool CloseDesktop(IntPtr desktop);
    [DllImport("user32.dll", CharSet=CharSet.Unicode, ExactSpelling=true, SetLastError=true)]
    static extern IntPtr CreateDesktopW(string name, IntPtr device, IntPtr devmode, int flags, int access, ref SecurityAttributes security);
    [DllImport("user32.dll", SetLastError=true)] static extern bool SetThreadDesktop(IntPtr desktop);
    [DllImport("user32.dll", SetLastError=true)] static extern bool SwitchDesktop(IntPtr desktop);
    [DllImport("user32.dll", CharSet=CharSet.Unicode, ExactSpelling=true, SetLastError=true)]
    static extern IntPtr OpenWindowStationW(string name, bool inherit, int access);
    [DllImport("user32.dll")] static extern bool CloseWindowStation(IntPtr station);
    [DllImport("user32.dll", SetLastError=true)]
    static extern bool GetUserObjectSecurity(IntPtr handle, ref int information, [Out] byte[] security, int length, out int needed);
    [DllImport("user32.dll", SetLastError=true)]
    static extern bool SetUserObjectSecurity(IntPtr handle, ref int information, byte[] security);
    [DllImport("user32.dll", CharSet=CharSet.Unicode, SetLastError=true)]
    static extern bool GetUserObjectInformation(IntPtr handle, int kind, StringBuilder text, int capacity, out int size);
    delegate bool DesktopWindowCallback(IntPtr window, IntPtr context);
    [DllImport("user32.dll", SetLastError=true)]
    static extern bool EnumDesktopWindows(IntPtr desktop, DesktopWindowCallback callback, IntPtr context);
    [DllImport("user32.dll")] static extern bool IsWindow(IntPtr window);
    [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr window);
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr window, out uint pid);

    static Exception LastError() { return new Win32Exception(Marshal.GetLastWin32Error()); }
    static Exception LaunchError(string api) {
        var error = LastError();
        error.Data["F32Api"] = api;
        return error;
    }
    static Exception TokenError(string check) {
        var error = new InvalidOperationException("Temporary account token verification failed");
        error.Data["F32Check"] = check;
        return error;
    }
    public sealed class DesktopAccess {
        const int ReadControl = 0x20000, WriteDac = 0x40000, DaclInformation = 4;
        const int ReadObjects = 1, CreateWindow = 2, CreateMenu = 4, Enumerate = 0x40, WriteObjects = 0x80;
        const int Switch = 0x100;
        const int WindowRights = ReadObjects | CreateWindow | CreateMenu | Enumerate | WriteObjects;
        const int ControllerRights = WindowRights | Switch | ReadControl | WriteDac;
        readonly SecurityIdentifier userA, userB, controller;
        readonly byte[] originalDesktop, originalStation;
        readonly Dictionary<string, IntPtr> tokens = new Dictionary<string, IntPtr>(StringComparer.Ordinal);
        IntPtr desktop, station, probeDesktop;
        public int VerifiedDesktops { get; private set; }
        public int ClosedDesktops { get; private set; }
        public bool InputRestored { get; private set; }
        public bool DesktopRestored { get; private set; }
        public bool StationRestored { get; private set; }

        public DesktopAccess(string sidA, string sidB) {
            userA = new SecurityIdentifier(sidA);
            userB = new SecurityIdentifier(sidB);
            using (var caller = WindowsIdentity.GetCurrent()) {
                controller = caller.User;
                if (!userA.IsAccountSid() || !userB.IsAccountSid() || userA.Equals(userB) ||
                    userA.Equals(caller.User) || userB.Equals(caller.User))
                    throw new InvalidOperationException("Expected two distinct temporary account SIDs");
            }
            ActiveDesktop();
            try {
                station = OpenWindowStationW("WinSta0", false, ReadControl | WriteDac);
                if (station == IntPtr.Zero) throw LaunchError("OpenWindowStationW");
                desktop = OpenInputDesktop(0, false, ReadControl | WriteDac | ReadObjects | WriteObjects | Switch);
                if (desktop == IntPtr.Zero) throw LaunchError("OpenInputDesktop");
                // ActiveDesktop verified the process station. The new station handle is opened by its exact name.
                if (!String.Equals(ObjectName(desktop), "Default", StringComparison.OrdinalIgnoreCase))
                    throw new InvalidOperationException("The input desktop changed");
                originalDesktop = ReadDacl(desktop);
                originalStation = ReadDacl(station);
            } catch {
                CloseHandles();
                throw;
            }
        }

        static byte[] ReadDacl(IntPtr handle) {
            int information = DaclInformation, size;
            if (GetUserObjectSecurity(handle, ref information, null, 0, out size) ||
                Marshal.GetLastWin32Error() != 122 || size <= 0)
                throw LaunchError("GetUserObjectSecurity");
            var bytes = new byte[size];
            if (!GetUserObjectSecurity(handle, ref information, bytes, size, out size))
                throw LaunchError("GetUserObjectSecurity");
            return bytes;
        }

        static void SetDacl(IntPtr handle, byte[] descriptor) {
            int information = DaclInformation;
            if (!SetUserObjectSecurity(handle, ref information, descriptor)) throw LaunchError("SetUserObjectSecurity");
        }

        internal IntPtr ClientToken(string name, string expectedSid, SecureString secret) {
            var sid = new SecurityIdentifier(expectedSid);
            if (!userA.Equals(sid) && !userB.Equals(sid)) throw TokenError("logon-sid");
            // Use the same logon session for the console and GUI of this account.
            IntPtr token;
            if (tokens.TryGetValue(expectedSid, out token)) return token;
            const int interactiveLogon = 2, defaultProvider = 0;
            var pointer = Marshal.SecureStringToGlobalAllocUnicode(secret);
            try {
                if (!LogonUserW(name, Environment.MachineName, pointer, interactiveLogon, defaultProvider, out token))
                    throw LaunchError("LogonUserW");
            } finally { Marshal.ZeroFreeGlobalAllocUnicode(pointer); }
            try {
                using (var identity = new WindowsIdentity(token)) {
                    if (!sid.Equals(identity.User)) throw TokenError("logon-sid");
                    if (!identity.Groups.Contains(new SecurityIdentifier(WellKnownSidType.BuiltinUsersSid, null)) ||
                        identity.Groups.Contains(new SecurityIdentifier(WellKnownSidType.BuiltinAdministratorsSid, null)))
                        throw TokenError("logon-group");
                }
                tokens.Add(expectedSid, token);
                return token;
            } catch {
                CloseHandle(token);
                throw;
            }
        }

        internal Child LaunchOnProbeDesktop(string expectedSid, Func<Child> launch) {
            if (!tokens.ContainsKey(expectedSid)) throw TokenError("logon-sid");
            if (probeDesktop != IntPtr.Zero) throw new InvalidOperationException("The previous test desktop is still open");
            ActiveDesktop();
            var sid = new SecurityIdentifier(expectedSid);
            var system = new SecurityIdentifier(WellKnownSidType.LocalSystemSid, null);
            var dacl = new RawAcl(2, 3);
            dacl.InsertAce(0, new CommonAce(AceFlags.None, AceQualifier.AccessAllowed, ControllerRights, controller, false, null));
            dacl.InsertAce(1, new CommonAce(AceFlags.None, AceQualifier.AccessAllowed, ControllerRights, system, false, null));
            dacl.InsertAce(2, new CommonAce(AceFlags.None, AceQualifier.AccessAllowed, WindowRights, sid, false, null));
            var descriptor = new RawSecurityDescriptor(ControlFlags.DiscretionaryAclPresent | ControlFlags.DiscretionaryAclProtected,
                controller, null, null, dacl);
            var expected = new byte[descriptor.BinaryLength];
            descriptor.GetBinaryForm(expected, 0);
            var name = "F32-" + Guid.NewGuid().ToString("N");
            // Launch from the private desktop so Windows can grant access to this desktop and its station.
            Exception failure = null;
            Child child = new Child();
            var create = new Thread(delegate() {
                try {
                    var pinned = GCHandle.Alloc(expected, GCHandleType.Pinned);
                    try {
                        var attributes = new SecurityAttributes {
                            size = Marshal.SizeOf(typeof(SecurityAttributes)), descriptor = pinned.AddrOfPinnedObject()
                        };
                        probeDesktop = CreateDesktopW(name, IntPtr.Zero, IntPtr.Zero, 0, ControllerRights, ref attributes);
                        if (probeDesktop == IntPtr.Zero) throw LaunchError("CreateDesktopW");
                    } finally { pinned.Free(); }
                    var actual = new RawSecurityDescriptor(ReadDacl(probeDesktop), 0);
                    if (actual.DiscretionaryAcl == null || actual.DiscretionaryAcl.Count != dacl.Count)
                        throw new InvalidOperationException("Unexpected private desktop ACL");
                    for (int i = 0; i < dacl.Count; i++) {
                        if (!actual.DiscretionaryAcl[i].Equals(dacl[i]))
                            throw new InvalidOperationException("Unexpected private desktop permission");
                    }
                    VerifiedDesktops++;
                    if (!SetThreadDesktop(probeDesktop)) throw LaunchError("SetThreadDesktop");
                    if (!String.Equals(ObjectName(GetThreadDesktop(GetCurrentThreadId())), name, StringComparison.OrdinalIgnoreCase))
                        throw new InvalidOperationException("The launcher thread is on the wrong desktop");
                    InputRestored = false;
                    if (!SwitchDesktop(probeDesktop)) throw LaunchError("SwitchDesktop");
                    RequireInputDesktop(name);
                    child = launch();
                } catch (Exception error) { failure = error; }
            });
            create.Start();
            create.Join();
            if (failure != null) throw failure;
            return child;
        }

        static void RequireInputDesktop(string name) {
            var input = OpenInputDesktop(0, false, ReadObjects);
            if (input == IntPtr.Zero) throw LaunchError("OpenInputDesktop");
            try {
                if (!String.Equals(ObjectName(input), name, StringComparison.OrdinalIgnoreCase))
                    throw new InvalidOperationException("Unexpected input desktop");
            } finally { CloseDesktop(input); }
        }

        internal void LeaveProbeDesktop() {
            if (probeDesktop == IntPtr.Zero) return;
            if (!SwitchDesktop(desktop)) throw LaunchError("SwitchDesktop");
            RequireInputDesktop("Default");
            InputRestored = true;
            if (!CloseDesktop(probeDesktop)) throw LaunchError("CloseDesktop");
            probeDesktop = IntPtr.Zero;
            ClosedDesktops++;
        }

        static bool SameDacl(byte[] left, byte[] right) {
            return StructuralComparisons.StructuralEqualityComparer.Equals(left, right);
        }

        static void RequireDacl(IntPtr handle, byte[] expected) {
            if (!SameDacl(ReadDacl(handle), expected))
                throw new InvalidOperationException("The user object DACL does not match the expected bytes");
        }

        static void RestoreDacl(IntPtr handle, byte[] original) {
            if (SameDacl(ReadDacl(handle), original)) return;
            SetDacl(handle, original);
            RequireDacl(handle, original);
        }

        public void Restore() {
            try {
                try { LeaveProbeDesktop(); }
                finally {
                    RestoreDacl(desktop, originalDesktop);
                    DesktopRestored = true;
                }
            } finally {
                try {
                    // The console launch uses Windows' implicit grant. Restore it if it changed WinSta0.
                    RestoreDacl(station, originalStation);
                    StationRestored = true;
                } finally { CloseHandles(); }
            }
        }

        void CloseHandles() {
            foreach (var token in tokens.Values) CloseHandle(token);
            tokens.Clear();
            if (desktop != IntPtr.Zero) { CloseDesktop(desktop); desktop = IntPtr.Zero; }
            if (station != IntPtr.Zero) { CloseWindowStation(station); station = IntPtr.Zero; }
        }

        internal IntPtr FindVisibleWindow(int pid) {
            IntPtr found = IntPtr.Zero;
            RequireInputDesktop(ObjectName(probeDesktop));
            if (!EnumDesktopWindows(probeDesktop, delegate(IntPtr window, IntPtr context) {
                uint owner;
                if (found == IntPtr.Zero && IsWindowVisible(window) &&
                    GetWindowThreadProcessId(window, out owner) != 0 && owner == (uint)pid)
                    found = window;
                return true;
            }, IntPtr.Zero)) throw LaunchError("EnumDesktopWindows");
            return found;
        }
    }

    static Child LaunchClient(string name, string expectedSid, SecureString secret, string exe, string command, string cwd, bool gui, DesktopAccess access) {
        const int logonWithProfile = 1, createNoWindow = 0x08000000;
        var token = access.ClientToken(name, expectedSid, secret);
        Func<Child> launch = delegate() {
            var info = new Startup();
            info.size = Marshal.SizeOf(typeof(Startup));
            Child child;
            if (!CreateProcessWithTokenW(token, logonWithProfile, exe, new StringBuilder(command),
                    gui ? 0 : createNoWindow, IntPtr.Zero, cwd, ref info, out child))
                throw LaunchError("CreateProcessWithTokenW");
            CloseHandle(child.thread);
            return child;
        };
        return gui ? access.LaunchOnProbeDesktop(expectedSid, launch) : launch();
    }
    public sealed class ProbeProcess {
        public int Pid;
        public string Owner;
        public long ExitCode;
        public bool WindowVisible, WindowClosed, SameSession;
        public string[] KnownFolders;
        public int FolderError;
    }
    public static ProbeProcess RunProbe(string name, string expectedSid, SecureString secret, string exe, string command, string cwd, bool gui, DesktopAccess access) {
        try { return RunClient(name, expectedSid, secret, exe, command, cwd, gui, access); }
        finally { if (gui) access.LeaveProbeDesktop(); }
    }

    static ProbeProcess RunClient(string name, string expectedSid, SecureString secret, string exe, string command, string cwd, bool gui, DesktopAccess access) {
        var child = LaunchClient(name, expectedSid, secret, exe, command, cwd, gui, access);
        bool verified = false;
        try {
            var owner = OwnerAndLevel(child.process);
            verified = owner.StartsWith(expectedSid + "|", StringComparison.Ordinal);
            if (!verified) throw TokenError("process-sid");
            if (!String.Equals(owner, expectedSid + "|S-1-16-8192", StringComparison.Ordinal))
                throw TokenError("process-integrity");
            var result = new ProbeProcess { Pid = child.pid, Owner = owner };
            if (gui) ObserveWindow(child, result, access);
            uint wait = WaitForSingleObject(child.process, 30000); // Preserve early exits even if the PID is gone.
            if (wait == 258) {
                result.ExitCode = -1;
                return result;
            }
            uint code;
            if (wait != 0 || !GetExitCodeProcess(child.process, out code)) throw LastError();
            result.ExitCode = code;
            return result;
        } finally {
            try {
                if (verified && WaitForSingleObject(child.process, 0) == 258) {
                    if (!TerminateProcess(child.process, 43) && WaitForSingleObject(child.process, 0) != 0)
                        throw LastError();
                    if (WaitForSingleObject(child.process, 5000) != 0)
                        throw new InvalidOperationException("Worker did not terminate");
                }
            } finally { CloseHandle(child.process); }
        }
    }
    static void ObserveWindow(Child child, ProbeProcess result, DesktopAccess access) {
        if (WaitForSingleObject(child.process, 0) != 258) return;
        Process process;
        try { process = Process.GetProcessById(child.pid); }
        catch (ArgumentException) { return; }
        using (process) {
            using (var controller = Process.GetCurrentProcess())
                result.SameSession = process.SessionId == controller.SessionId;
            var elapsed = Stopwatch.StartNew();
            while (WaitForSingleObject(child.process, 200) == 258 && elapsed.ElapsedMilliseconds < 10000) {
                var window = access.FindVisibleWindow(child.pid);
                uint pid;
                if (window != IntPtr.Zero && GetWindowThreadProcessId(window, out pid) != 0 && pid == (uint)child.pid) {
                    result.WindowVisible = true;
                    try { result.KnownFolders = KnownFolders(child.process); }
                    catch (Exception error) { result.FolderError = error.HResult; }
                    if (WaitForSingleObject(child.process, 6000) == 0)
                        result.WindowClosed = !IsWindow(window);
                    return;
                }
            }
        }
    }
    static string[] KnownFolders(IntPtr process) {
        IntPtr token;
        // SHGetKnownFolderPath needs query and impersonate, plus duplicate for some folders.
        if (!OpenProcessToken(process, 0xe, out token)) throw LastError();
        try {
            return new [] {
                Folder("5E6C858F-0E22-4760-9AFE-EA3317B67173", token), // Profile
                Folder("FDD39AD0-238F-46AF-ADB4-6C85480369C7", token), // Documents
                Folder("F1B32785-6FBA-4FCF-9D55-7B8E7F157091", token), // LocalAppData
                Folder("3EB685DB-65F9-4CF6-A03A-E3EF65729F3D", token)  // RoamingAppData
            };
        } finally { CloseHandle(token); }
    }
    static string Folder(string id, IntPtr token) {
        var folder = new Guid(id);
        IntPtr path;
        int result = SHGetKnownFolderPath(ref folder, 0x4000, token, out path); // KF_FLAG_DONT_VERIFY
        try { if (result < 0) Marshal.ThrowExceptionForHR(result); return Marshal.PtrToStringUni(path); }
        finally { Marshal.FreeCoTaskMem(path); }
    }
    static string ObjectName(IntPtr handle) {
        if (handle == IntPtr.Zero) throw LastError();
        var text = new StringBuilder(256);
        int size;
        if (!GetUserObjectInformation(handle, 2, text, text.Capacity * 2, out size))
            throw LaunchError("GetUserObjectInformationW");
        return text.ToString();
    }
    public static string ActiveDesktop() {
        var desktop = OpenInputDesktop(0, false, 1); // DESKTOP_READOBJECTS
        if (desktop == IntPtr.Zero) throw LaunchError("OpenInputDesktop");
        try {
            var current = ObjectName(GetThreadDesktop(GetCurrentThreadId()));
            var station = ObjectName(GetProcessWindowStation());
            if (!String.Equals(station, "WinSta0", StringComparison.OrdinalIgnoreCase) ||
                !String.Equals(current, ObjectName(desktop), StringComparison.OrdinalIgnoreCase) ||
                !String.Equals(current, "Default", StringComparison.OrdinalIgnoreCase) ||
                Process.GetCurrentProcess().SessionId == 0)
                throw new InvalidOperationException("No active standard input desktop");
            return station + "\\" + current;
        } finally { CloseDesktop(desktop); }
    }
    static string OwnerAndLevel(IntPtr process) {
        IntPtr token;
        if (!OpenProcessToken(process, 8, out token)) throw LastError();
        try {
            int size;
            GetTokenInformation(token, 25, IntPtr.Zero, 0, out size); // TokenIntegrityLevel
            if (size <= 0) throw LastError();
            var data = Marshal.AllocHGlobal(size);
            try {
                if (!GetTokenInformation(token, 25, data, size, out size)) throw LastError();
                var label = new SecurityIdentifier(Marshal.ReadIntPtr(data)).Value;
                using (var identity = new WindowsIdentity(token))
                    return identity.User.Value + "|" + label;
            } finally { Marshal.FreeHGlobal(data); }
        } finally { CloseHandle(token); }
    }
    public static bool StopIfOwned(int pid, string sid) {
        var handle = OpenProcess(0x1001, false, pid);
        if (handle == IntPtr.Zero) return false;
        try {
            if (!OwnerAndLevel(handle).StartsWith(sid + "|", StringComparison.Ordinal)) return false;
            return TerminateProcess(handle, 43);
        } finally { CloseHandle(handle); }
    }
}
'@
    Add-Type -TypeDefinition $nativeSource
}

function Private-Directory([string]$Path, [string[]]$Readers = @(), [string[]]$Writers = @()) {
    $acl = New-Object Security.AccessControl.DirectorySecurity
    $acl.SetAccessRuleProtection($true, $false)
    foreach ($rule in @(
        @{ Sids = @('S-1-5-18', [Security.Principal.WindowsIdentity]::GetCurrent().User.Value); Rights = 'FullControl' },
        @{ Sids = $Readers; Rights = 'ReadAndExecute' },
        @{ Sids = $Writers; Rights = 'Modify' }
    )) {
        foreach ($sid in $rule.Sids) {
            $identity = [Security.Principal.SecurityIdentifier]::new($sid)
            $entry = [Security.AccessControl.FileSystemAccessRule]::new($identity, $rule.Rights,
                'ContainerInherit,ObjectInherit', 'None', 'Allow')
            $acl.AddAccessRule($entry)
        }
    }
    # Windows PowerShell exposes the atomic Directory.CreateDirectory ACL overload.
    [IO.Directory]::CreateDirectory($Path, $acl) | Out-Null
}
function New-EphemeralPassword {
    $secret = New-Object Security.SecureString
    foreach ($letter in 'Aa7!'.ToCharArray()) { $secret.AppendChar($letter) }
    $bytes = New-Object byte[] 32
    $rng = [Security.Cryptography.RandomNumberGenerator]::Create()
    try {
        $rng.GetBytes($bytes)
        $alphabet = 'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789!@_#'
        foreach ($byte in $bytes) { $secret.AppendChar($alphabet[$byte % $alphabet.Length]) }
        $secret.MakeReadOnly()
        return $secret
    } finally { [Array]::Clear($bytes, 0, $bytes.Length); $rng.Dispose() }
}

$summary = [ordered]@{ status = 'BLOCKED'; stage = 'runner'; checkpoint = $null; probes = @() }
$complete = $false
$created = New-Object 'Collections.Generic.List[object]'
$cleanup = New-Object 'Collections.Generic.List[string]'
$root = $null
$shareAttempted = $false
$proofPath = $null
$desktopAccess = $null
try {
    Require ($env:OS -ceq 'Windows_NT' -and $PSVersionTable.PSEdition -ceq 'Desktop' -and [Environment]::Is64BitProcess -and
        $env:GITHUB_ACTIONS -ceq 'true' -and $env:RUNNER_ENVIRONMENT -ceq 'github-hosted' -and
        $env:RUNNER_OS -ceq 'Windows' -and $env:GITHUB_REPOSITORY -ceq $Repo -and
        $env:GITHUB_HEAD_REF -ceq $Branch -and $env:GITHUB_BASE_REF -ceq 'main' -and
        $env:GITHUB_EVENT_NAME -ceq 'pull_request' -and
        $env:GITHUB_RUN_ATTEMPT -ceq '1') 'Not the authorized Windows hosted test job'
    $event = Get-Content -LiteralPath $env:GITHUB_EVENT_PATH -Raw | ConvertFrom-Json
    $pr = $event.pull_request
    Require ($event.repository.full_name -ceq $Repo -and !$event.repository.private -and
        $event.action -ceq 'synchronize' -and $pr.number -eq 470 -and $pr.draft -and $pr.base.ref -ceq 'main' -and $pr.base.sha -ceq $Base -and
        $pr.head.ref -ceq $Branch -and $pr.head.repo.id -eq $event.repository.id -and
        $pr.base.repo.id -eq $event.repository.id -and $env:GITHUB_REF -ceq "refs/pull/$($pr.number)/merge" -and
        $pr.head.sha -cmatch '^[0-9a-f]{40}$') 'Unexpected Draft PR payload'
    $checkedOut = & git rev-parse HEAD
    Require ($LASTEXITCODE -eq 0 -and $checkedOut -ceq $pr.head.sha) 'Preflight checkout is not the event head'
    $proofPath = Join-Path (LocalPath $env:RUNNER_TEMP) "f32-proof-$($env:GITHUB_RUN_ID)-1.json"
    Require (!(Test-Path -LiteralPath $proofPath)) 'Proof path already exists'

    $summary.stage = 'scratch-root'
    $summary.checkpoint = 'programdata-item'
    $runKey = [guid]::NewGuid().ToString('N')
    $candidateRoot = Join-Path (LocalPath $env:ProgramData) "f32-preflight-$runKey"
    $summary.checkpoint = 'scratch-create'
    Require (!(Test-Path -LiteralPath $candidateRoot)) 'Scratch path exists'
    Private-Directory $candidateRoot
    $root = $candidateRoot
    $summary.stage = 'desktop'
    $summary.checkpoint = $null
    $current = [Security.Principal.WindowsIdentity]::GetCurrent()
    $principal = [Security.Principal.WindowsPrincipal]::new($current)
    Require ($current.User.Value -cne 'S-1-5-18' -and
        $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) 'Runner has no supported elevated controller'
    Initialize-Native
    $summary.desktop = [F32Native]::ActiveDesktop()
    $summary.windowsBuild = [Environment]::OSVersion.Version.Build
    $summary.launcher = 'CreateProcessWithTokenW'
    $summary.worker = 'cmd.exe and native window probe'
    $system = LocalPath ([Environment]::SystemDirectory)
    $cmd = LocalPath (Join-Path $system 'cmd.exe')
    $profileRegistry = Get-ItemProperty 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion\ProfileList'
    $profilesRoot = LocalPath ([Environment]::ExpandEnvironmentVariables($profileRegistry.ProfilesDirectory))

    $summary.stage = 'accounts'
    $usersGroup = [Security.Principal.SecurityIdentifier]::new('S-1-5-32-545')
    foreach ($label in @('A','B')) {
        $summary.checkpoint = 'temporary-account-create'
        $name = 'f32' + [guid]::NewGuid().ToString('N').Substring(0, 16)
        Require ($null -eq (Get-LocalUser -Name $name -ErrorAction SilentlyContinue)) 'Temporary account collision'
        $secret = New-EphemeralPassword
        $description = Account-Description $runKey $label
        try {
            $account = New-LocalUser -Name $name -Password $secret -Description $description
            Require ($account.Name -ceq $name -and $account.Description -ceq $description) 'Created account ownership mismatch'
        } catch {
            $secret.Dispose()
            try {
                $account = Get-LocalUser -Name $name -ErrorAction SilentlyContinue
                if ($account -and $account.Name -ceq $name -and $account.Description -ceq $description) {
                    $created.Add([pscustomobject]@{ label = $label; name = $name; sid = $account.SID.Value; password = $null; pid = $null })
                }
            } catch { $cleanup.Add("account-intent-$label") }
            throw
        }
        $client = [pscustomobject]@{ label = $label; name = $name; sid = $account.SID.Value; password = $secret; pid = $null }
        $created.Add($client)
        $summary.checkpoint = 'users-membership'
        $members = @(Get-LocalGroupMember -SID $usersGroup | ForEach-Object { $_.SID.Value })
        if ($account.SID.Value -notin $members) {
            $summary.checkpoint = 'users-add-local-principal'
            Add-LocalGroupMember -SID $usersGroup -Member $account
            Require ($account.SID.Value -in @(Get-LocalGroupMember -SID $usersGroup | ForEach-Object { $_.SID.Value })) 'Users membership was not established'
        }
        $summary.checkpoint = 'profile-initially-absent'
        Require (@(Get-CimInstance Win32_UserProfile -Filter "SID='$($client.sid)'").Count -eq 0) 'Temporary account already has a Windows profile'
    }
    $sids = @($created | ForEach-Object sid)
    Require ($sids[0] -cne $sids[1] -and $current.User.Value -notin $sids) 'Temporary SID collision'
    $rootAcl = Get-Acl -LiteralPath $root
    foreach ($sid in $sids) {
        $rootAcl.AddAccessRule([Security.AccessControl.FileSystemAccessRule]::new(
            [Security.Principal.SecurityIdentifier]::new($sid), 'ReadAndExecute', 'None', 'None', 'Allow'))
    }
    Set-Acl -LiteralPath $root -AclObject $rootAcl
    $inputDir = Join-Path $root 'input'
    Private-Directory $inputDir -Readers $sids
    $summary.checkpoint = 'window-probe-build'
    $worker = Join-Path $inputDir 'window-probe.exe'
    $source = LocalPath (Join-Path $PSScriptRoot 'window-probe_windows.go')
    $env:GOTOOLCHAIN = 'local'
    $env:GOTELEMETRY = 'off'
    $env:GOPROXY = 'off'
    & go build -trimpath '-ldflags=-H=windowsgui' -o $worker $source
    Require ($LASTEXITCODE -eq 0 -and (Test-Path -LiteralPath $worker -PathType Leaf)) 'Window probe compilation failed'
    $script = Join-Path $inputDir 'identity-and-share.cmd'
    $batch = @'
@echo off
setlocal DisableDelayedExpansion
set "output=%~1"
set "role=%~2"
set "sid=%~3"
set "control=%~4\control.txt"
set "value=%~5"
set "key=Software\F32DisposablePreflight"
>"%output%\stage.txt" echo identity
>"%output%\profile.txt" echo(%USERPROFILE%
>>"%output%\profile.txt" echo(%LOCALAPPDATA%
>>"%output%\profile.txt" echo(%APPDATA%
>"%output%\stage.txt" echo hive
"%SystemRoot%\System32\reg.exe" add "HKCU\%key%" /v Probe /t REG_SZ /d "%value%" /f >nul 2>&1 || exit /b 41
"%SystemRoot%\System32\reg.exe" query "HKU\%sid%\%key%" /v Probe /f "%value%" /d /e >nul 2>&1 || exit /b 42
>"%output%\stage.txt" echo smb
if "%role%"=="B" goto read
if not "%role%"=="A" exit /b 43
if exist "%control%" exit /b 44
>"%control%" echo(%value%
exit /b %errorlevel%
:read
type "%control%" >"%output%\control-copy.txt"
exit /b %errorlevel%
'@
    [IO.File]::WriteAllText($script, ($batch -replace '\r?\n', "`r`n") + "`r`n", [Text.Encoding]::ASCII)
    $summary.stage = 'smb-acl'
    $summary.checkpoint = $null
    $shareName = "f32-$runKey" + '$'
    $shareDirectory = Join-Path $root 'smb'
    Private-Directory $shareDirectory -Writers $sids
    Require ($null -eq (Get-SmbShare -Name $shareName -ErrorAction SilentlyContinue)) 'SMB share name collision'
    $memberNames = @($created | ForEach-Object { "$env:COMPUTERNAME\$($_.name)" })
    $shareAttempted = $true
    $null = New-SmbShare -Name $shareName -Path $shareDirectory -ChangeAccess $memberNames -EncryptData $true
    $registeredShare = Get-SmbShare -Name $shareName
    Require ($registeredShare.Path -ieq $shareDirectory -and $registeredShare.EncryptData) 'SMB share path or encryption mismatch'
    $access = @(Get-SmbShareAccess -Name $shareName)
    $aclSids = @($access | ForEach-Object {
        Require ($_.AccessControlType -eq 'Allow' -and $_.AccessRight -eq 'Change') 'Unexpected share permission'
        [Security.Principal.NTAccount]::new($_.AccountName).Translate([Security.Principal.SecurityIdentifier]).Value
    })
    $diskAcl = Get-Acl -LiteralPath $shareDirectory
    $diskRules = @($diskAcl.GetAccessRules($true, $true, [Security.Principal.SecurityIdentifier]))
    Require ($access.Count -eq 2 -and ($aclSids -contains $sids[0]) -and ($aclSids -contains $sids[1]) -and
        $diskAcl.AreAccessRulesProtected -and $diskRules.Count -eq 4 -and
        @($diskRules | Where-Object { $_.IdentityReference.Value -notin @($sids + @('S-1-5-18', $current.User.Value)) }).Count -eq 0) 'Share ACL or NTFS ACL includes an unexpected identity'
    $unc = "\\localhost\$shareName"
    Require (!(Test-Path -LiteralPath $unc -ErrorAction SilentlyContinue)) 'Controller unexpectedly has SMB access'
    $summary.smb = [ordered]@{ allowedSids = $aclSids; controllerDenied = $true; encryptionRequired = $true }


    $summary.stage = 'temporary-clients'
    $summary.checkpoint = 'desktop-acl-snapshot'
    $desktopAccess = [F32Native+DesktopAccess]::new($sids[0], $sids[1])
    $summary.desktopAcl = [ordered]@{ snapshot = $true; verifiedDesktops = 0; closedDesktops = 0
        inputRestored = $false; desktopRestored = $false; stationRestored = $false }
    $summary.checkpoint = $null
    $controlPath = Join-Path $shareDirectory 'control.txt'
    Require (!(Test-Path -LiteralPath $controlPath)) 'Expected a new SMB control file'
    $marker = "f32:${runKey}:$($sids[0])"
    $verifiedFolders = @{}
    foreach ($client in $created) {
        $result = [ordered]@{ client = $client.label; ready = $false }
        $output = Join-Path $root $client.sid
        Private-Directory $output -Writers @($client.sid)
        Require (@(@($cmd, $script, $output) | Where-Object { $_ -cnotmatch '^[A-Za-z]:\\[A-Za-z0-9 ._\\-]+$' }).Count -eq 0 -and
            $client.sid -cmatch '^S-1-5-21(-[0-9]+){4}$' -and $unc -cmatch '^\\\\localhost\\f32-[0-9a-f]{32}\$$') 'Unexpected probe argument'
        $command = '"{0}" /d /s /c ""{1}" "{2}" {3} {4} "{5}" {6}"' -f
            $cmd, $script, $output, $client.label, $client.sid, $unc, $marker
        $checkpoint = 'command-launch'
        try {
            Require ($command.Length -lt 1024) 'Worker command exceeds the Win32 limit'
            $run = [F32Native]::RunProbe($client.name, $client.sid, $client.password, $cmd, $command, $inputDir, $false, $desktopAccess)
            $result.command = [ordered]@{ pid = $run.Pid; owner = $run.Owner; exitCode = $run.ExitCode }
            $checkpoint = 'command-results'
            $progressFile = Join-Path $output 'stage.txt'
            if (Test-Path -LiteralPath $progressFile -PathType Leaf) {
                $phase = [IO.File]::ReadAllText((LocalPath $progressFile)).Trim()
                if ($phase -cin @('identity', 'hive', 'smb')) { $result.command.lastStage = $phase }
            }
            Require ($run.ExitCode -eq 0 -and $result.command['lastStage'] -ceq 'smb') 'Temporary client did not complete its SMB probe'
            if ($client.label -ceq 'B') {
                $copy = LocalPath (Join-Path $output 'control-copy.txt')
                $copyOwner = (Get-Acl -LiteralPath $copy).GetOwner([Security.Principal.SecurityIdentifier]).Value
                Require ($copyOwner -ceq $client.sid -and [IO.File]::ReadAllText($copy) -ceq ($marker + "`r`n")) 'SMB reader did not return A contents'
            }
            $result.smbRole = $client.label
        } catch { $result.commandFailure = Preflight-Failure $checkpoint $_ }
        $checkpoint = 'window-launch'
        try {
            $receipt = Join-Path $output 'window-stage.txt'
            $gui = [F32Native]::RunProbe($client.name, $client.sid, $client.password, $worker, ('"{0}" "{1}"' -f $worker, $receipt), $inputDir, $true, $desktopAccess)
            $result.window = [ordered]@{ pid = $gui.Pid; owner = $gui.Owner; exitCode = $gui.ExitCode; visible = $gui.WindowVisible
                closed = $gui.WindowClosed; sameSession = $gui.SameSession; folderError = $gui.FolderError }
            $checkpoint = 'window-outcome'
            if (Test-Path -LiteralPath $receipt -PathType Leaf) {
                $phase = [IO.File]::ReadAllText((LocalPath $receipt))
                if ($phase -cmatch '^(entered|user32-loaded|registered|created|closed|(load-user32|register-class|create-window)(:[0-9]{1,10})?)$') {
                    $result.window.lastStage = $phase
                }
            }
            Require ($gui.ExitCode -eq 0 -and $gui.SameSession -and $gui.WindowVisible -and $gui.WindowClosed -and
                $result.window['lastStage'] -ceq 'closed') 'Temporary client did not open and close its own window'
            $checkpoint = 'profile-folders'
            Require ($null -ne $gui.KnownFolders -and $gui.KnownFolders.Length -eq 4) 'Known Folder lookup failed for the temporary SID'
            $profile = LocalPath $gui.KnownFolders[0]
            $registered = Get-CimInstance Win32_UserProfile -Filter "SID='$($client.sid)'"
            Require ($registered -and !$registered.Special -and $registered.SID -ceq $client.sid -and
                (IsBelow $profile $profilesRoot) -and (LocalPath $registered.LocalPath) -ieq $profile) 'Known Folder profile does not match the registered SID'
            $folders = [ordered]@{ profile = $profile }
            $index = 1
            foreach ($field in @('documents', 'localAppData', 'roamingAppData')) {
                $path = [IO.Path]::GetFullPath($gui.KnownFolders[$index])
                Require (IsBelow $path $profile) 'Known Folder outside temporary Profile'
                $ancestor = $path
                while (!(Test-Path -LiteralPath $ancestor)) { $ancestor = [IO.Path]::GetDirectoryName($ancestor) }
                $null = LocalPath $ancestor
                $folders[$field] = $path
                $index++
            }
            $checkpoint = 'profile-environment'
            $environment = [IO.File]::ReadAllLines((LocalPath (Join-Path $output 'profile.txt')))
            Require ($environment.Length -eq 3 -and $environment[0] -ieq $folders.profile -and
                $environment[1] -ieq $folders.localAppData -and $environment[2] -ieq $folders.roamingAppData) 'The processes disagree on the SID profile folders'
            $verifiedFolders[$client.sid] = $folders
            $result.profileVerified = $true
            $result.ready = !$result.Contains('commandFailure')
        } catch { $result.windowFailure = Preflight-Failure $checkpoint $_ }
        $summary.probes += $result
    }
    Require ($summary.probes.Count -eq 2 -and $desktopAccess.VerifiedDesktops -eq 2 -and $desktopAccess.ClosedDesktops -eq 2 -and
        $summary.probes[0].ready -and $summary.probes[1].ready) 'Both temporary clients must succeed'
    $summary.stage = 'cross-client-evidence'
    foreach ($folder in @('profile','documents','localAppData','roamingAppData')) {
        Require ($verifiedFolders[$sids[0]].$folder -ine $verifiedFolders[$sids[1]].$folder) 'Known Folder overlaps between clients'
    }
    $control = LocalPath $controlPath
    $owner = (Get-Acl -LiteralPath $control).GetOwner([Security.Principal.SecurityIdentifier]).Value
    Require ($owner -ceq $sids[0] -and [IO.File]::ReadAllText($control) -ceq ($marker + "`r`n")) 'Control owner or contents differ'
    $summary.smb.writerOwnerVerified = $true
    $summary.smb.readerVerified = $true
    $summary.smb.controlSha256 = (Get-FileHash -LiteralPath $control -Algorithm SHA256).Hash.ToLowerInvariant()
    $complete = $true
} catch {
    $checkpoint = if ($summary.checkpoint) { $summary.checkpoint } else { $summary.stage }
    $summary.failure = Preflight-Failure $checkpoint $_
} finally {
    if ($desktopAccess) {
        try { $desktopAccess.Restore() }
        catch {
            $cleanup.Add('desktop-acl')
            $summary.desktopAcl.restoreFailure = Preflight-Failure 'desktop-acl-restore' $_
        }
        $summary.desktopAcl.verifiedDesktops = $desktopAccess.VerifiedDesktops
        $summary.desktopAcl.closedDesktops = $desktopAccess.ClosedDesktops
        $summary.desktopAcl.inputRestored = $desktopAccess.InputRestored
        $summary.desktopAcl.desktopRestored = $desktopAccess.DesktopRestored
        $summary.desktopAcl.stationRestored = $desktopAccess.StationRestored
    }
    foreach ($client in $created) {
        $sid = [Security.Principal.SecurityIdentifier]::new($client.sid)
        $expectedDescription = Account-Description $runKey $client.label
        try {
            if ($client.password) { $client.password.Dispose(); $client.password = $null }
            $account = Get-LocalUser -SID $sid
            Require ($account.Name -ceq $client.name -and $account.Description -ceq $expectedDescription) 'Profile account ownership mismatch'
            $max = [Diagnostics.Stopwatch]::StartNew()
            do {
                $owned = @(Get-CimInstance Win32_Process | Where-Object {
                    try { (Invoke-CimMethod -InputObject $_ -MethodName GetOwnerSid -ErrorAction Stop).Sid -ceq $client.sid }
                    catch { $false }
                })
                foreach ($item in $owned) { $null = [F32Native]::StopIfOwned([int]$item.ProcessId, $client.sid) }
                $profileRecord = Get-CimInstance Win32_UserProfile -Filter "SID='$($client.sid)'"
                if ($owned.Count -eq 0 -and (!$profileRecord -or !$profileRecord.Loaded)) { break }
                Start-Sleep -Milliseconds 400
            } while ($max.Elapsed.TotalSeconds -lt 20)
            Require ($owned.Count -eq 0 -and (!$profileRecord -or !$profileRecord.Loaded)) 'Temporary process or profile remained loaded'
            if ($profileRecord) {
                Require (!$profileRecord.Special -and $profileRecord.SID -ceq $client.sid -and
                    (IsBelow (LocalPath $profileRecord.LocalPath) $profilesRoot)) 'Profile is not safe to remove'
                Remove-CimInstance -InputObject $profileRecord
                Require ($null -eq (Get-CimInstance Win32_UserProfile -Filter "SID='$($client.sid)'")) 'Temporary profile persisted'
            }
        } catch { $cleanup.Add("profile-$($client.label)") }
        try {
            $account = Get-LocalUser -SID $sid
            Require ($account.Name -ceq $client.name -and $account.Description -ceq $expectedDescription) 'Account ownership mismatch'
            Remove-LocalUser -SID $sid
            Require ($null -eq (Get-LocalUser -SID $sid -ErrorAction SilentlyContinue)) 'Temporary account persisted'
        } catch { $cleanup.Add("account-$($client.label)") }
    }
    if ($shareAttempted) {
        try {
            $createdShare = @(Get-SmbShare | Where-Object { $_.Name -ceq $shareName })
            Require ($createdShare.Count -le 1) 'Share ownership is ambiguous'
            if ($createdShare.Count -eq 1) {
                Require ($createdShare[0].Path -ieq $shareDirectory) 'Share ownership mismatch'
                Remove-SmbShare -Name $shareName -Force
                Require (@(Get-SmbShare | Where-Object { $_.Name -ceq $shareName }).Count -eq 0) 'Temporary share persisted'
            }
            $shareAttempted = $false
        } catch { $cleanup.Add('share') }
    }
    if ($root -and !$shareAttempted) {
        try {
            Require ((LocalPath $root) -ieq (Join-Path (LocalPath $env:ProgramData) "f32-preflight-$runKey")) 'Scratch ownership mismatch'
            # Do not cross descendants replaced with junctions. Leave the entire
            # disposable VM for GitHub to discard on an unexpected path.
            $queue = New-Object 'Collections.Generic.Queue[string]'
            $queue.Enqueue($root)
            while ($queue.Count) {
                foreach ($item in Get-ChildItem -LiteralPath ($queue.Dequeue()) -Force) {
                    Require (!(($item.Attributes -band [IO.FileAttributes]::ReparsePoint))) 'Unexpected link in scratch'
                    if ($item.PSIsContainer) { $queue.Enqueue($item.FullName) }
                }
            }
            Remove-Item -LiteralPath $root -Recurse -Force
            Require (!(Test-Path -LiteralPath $root)) 'Temporary scratch persisted'
        } catch { $cleanup.Add('scratch') }
    }
    $summary.cleanup = @($cleanup.ToArray())
    if ($cleanup.Count) { $summary.stage = 'cleanup-incomplete' }
    if ($complete -and $cleanup.Count -eq 0) { $summary.status = 'OBSERVED_ENVIRONMENT' }
    if ($proofPath) {
        try {
            Require (!(Test-Path -LiteralPath $proofPath)) 'Proof path already exists'
            $summary | ConvertTo-Json -Depth 7 | Set-Content -LiteralPath $proofPath -Encoding UTF8
        } catch {
            if (!$summary.Contains('failure')) { $summary.failure = Preflight-Failure 'proof-write' $_ }
            $summary.status = 'BLOCKED'
            $summary.stage = 'proof-write'
        }
    }
    $summary | ConvertTo-Json -Depth 7 -Compress | Write-Output
}
if ($summary.status -ceq 'OBSERVED_ENVIRONMENT') { exit 0 }
exit 42
