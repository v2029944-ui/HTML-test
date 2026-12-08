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
    [StructLayout(LayoutKind.Sequential, CharSet=CharSet.Unicode)]
    struct ProfileInfo {
        public int size, flags;
        public string user, path, defaultPath, server, policy;
        public IntPtr registry;
    }
    [StructLayout(LayoutKind.Sequential)]
    struct Luid { public uint low; public int high; }
    [StructLayout(LayoutKind.Sequential)]
    struct TokenPrivilege { public int count; public Luid id; public int attributes; }
    [StructLayout(LayoutKind.Sequential)]
    struct GenericMapping { public uint read, write, execute, all; }

    [DllImport("advapi32.dll", CharSet=CharSet.Unicode, ExactSpelling=true, SetLastError=true)]
    static extern bool LogonUserW(string name, string domain, IntPtr password, int logonType, int provider, out IntPtr token);
    [DllImport("advapi32.dll", CharSet=CharSet.Unicode, ExactSpelling=true, SetLastError=true)]
    static extern bool CreateProcessWithTokenW(IntPtr token, int logonFlags,
        string exe, StringBuilder command, int flags, IntPtr env, string cwd, ref Startup info, out Child child);
    [DllImport("advapi32.dll", CharSet=CharSet.Unicode, ExactSpelling=true, SetLastError=true)]
    static extern bool CreateProcessAsUserW(IntPtr token, string exe, StringBuilder command,
        IntPtr processAttributes, IntPtr threadAttributes, bool inherit, int flags, IntPtr env,
        string cwd, ref Startup info, out Child child);
    [DllImport("advapi32.dll", CharSet=CharSet.Unicode, ExactSpelling=true, SetLastError=true)]
    static extern bool LookupPrivilegeValueW(string system, string name, out Luid id);
    [DllImport("advapi32.dll", SetLastError=true)]
    static extern bool AdjustTokenPrivileges(IntPtr token, bool disableAll, ref TokenPrivilege state,
        int size, out TokenPrivilege previous, out int returned);
    [DllImport("advapi32.dll", SetLastError=true)]
    static extern bool DuplicateToken(IntPtr token, int impersonationLevel, out IntPtr duplicate);
    [DllImport("advapi32.dll", SetLastError=true)]
    static extern bool AccessCheck(byte[] descriptor, IntPtr token, uint desired, ref GenericMapping mapping,
        [Out] byte[] privileges, ref int length, out uint granted, out bool accessAllowed);
    [DllImport("userenv.dll", CharSet=CharSet.Unicode, ExactSpelling=true, SetLastError=true)]
    static extern bool LoadUserProfileW(IntPtr token, ref ProfileInfo profile);
    [DllImport("userenv.dll", SetLastError=true)]
    static extern bool UnloadUserProfile(IntPtr token, IntPtr profile);
    [DllImport("userenv.dll", SetLastError=true)]
    static extern bool CreateEnvironmentBlock(out IntPtr env, IntPtr token, bool inherit);
    [DllImport("userenv.dll")] static extern bool DestroyEnvironmentBlock(IntPtr env);
    [DllImport("kernel32.dll")] static extern IntPtr GetCurrentProcess();
    [DllImport("kernel32.dll", SetLastError=true)]
    static extern bool DuplicateHandle(IntPtr source, IntPtr handle, IntPtr target, out IntPtr duplicate,
        uint access, bool inherit, uint options);
    [DllImport("kernel32.dll", SetLastError=true)]
    static extern bool ProcessIdToSessionId(int pid, out int session);
    [DllImport("kernel32.dll", SetLastError=true)] static extern uint ResumeThread(IntPtr thread);
    [DllImport("kernel32.dll", ExactSpelling=true)] static extern void SetLastError(uint error);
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
        const int StationEnumDesktops = 1, StationReadAttributes = 2, StationClipboard = 4, StationCreateDesktop = 8;
        const int StationWriteAttributes = 0x10, StationGlobalAtoms = 0x20, StationEnumerate = 0x100, StationReadScreen = 0x200;
        const int StationGuiRights = ReadControl | StationEnumDesktops | StationReadAttributes | StationClipboard |
            StationCreateDesktop | StationWriteAttributes | StationGlobalAtoms | StationEnumerate | StationReadScreen;
        const int ReadObjects = 1, CreateWindow = 2, CreateMenu = 4, Enumerate = 0x40, WriteObjects = 0x80;
        const int Switch = 0x100;
        const int WindowRights = ReadObjects | CreateWindow | CreateMenu | Enumerate | WriteObjects;
        const int ControllerRights = WindowRights | Switch | ReadControl | WriteDac;
        const int PrivateDesktopFullAccess = 0x000f01ff;
        readonly SecurityIdentifier userA, userB, controller;
        readonly byte[] originalDesktop, originalStation;
        readonly Dictionary<string, IntPtr> tokens = new Dictionary<string, IntPtr>(StringComparer.Ordinal);
        IntPtr desktop, station, probeDesktop;
        byte[] stationBeforeGrant;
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

        static byte[] ReadDacl(IntPtr handle) { return ReadSecurity(handle, DaclInformation); }

        static byte[] ReadSecurity(IntPtr handle, int information) {
            int size;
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

        public long ClientTokenHandle(string sid) {
            IntPtr token;
            if (!tokens.TryGetValue(sid, out token)) throw TokenError("logon-sid");
            return token.ToInt64();
        }

        public sealed class StationAccess {
            public uint Before;
            public uint After;
            public uint Added;
            public uint Required { get { return StationGuiRights; } }
        }

        uint StationRights(IntPtr impersonationToken) {
            const int ownerGroupDacl = 7;
            const uint maximumAllowed = 0x02000000;
            var mapping = new GenericMapping {
                read = ReadControl | StationEnumDesktops | StationReadAttributes | StationEnumerate | StationReadScreen,
                write = ReadControl | StationClipboard | StationCreateDesktop | StationWriteAttributes,
                execute = ReadControl | StationGlobalAtoms | 0x40,
                all = 0x000f037f
            };
            var privileges = new byte[1024];
            int length = privileges.Length;
            uint granted;
            bool allowed;
            if (!AccessCheck(ReadSecurity(station, ownerGroupDacl), impersonationToken, maximumAllowed, ref mapping,
                    privileges, ref length, out granted, out allowed)) throw LaunchError("AccessCheck");
            return allowed ? granted : 0;
        }

        static SecurityIdentifier LogonSessionSid(IntPtr token) {
            const int tokenLogonSid = 28, enabledLogon = unchecked((int)0xc0000004);
            int size;
            GetTokenInformation(token, tokenLogonSid, IntPtr.Zero, 0, out size);
            if (size <= 0) throw LaunchError("GetTokenInformation");
            var data = Marshal.AllocHGlobal(size);
            try {
                if (!GetTokenInformation(token, tokenLogonSid, data, size, out size)) throw LaunchError("GetTokenInformation");
                // TOKEN_GROUPS with its single SID_AND_ATTRIBUTES entry aligned to a pointer boundary.
                if (Marshal.ReadInt32(data) != 1 || (Marshal.ReadInt32(data, IntPtr.Size * 2) & enabledLogon) != enabledLogon)
                    throw TokenError("logon-sid");
                return new SecurityIdentifier(Marshal.ReadIntPtr(data, IntPtr.Size));
            } finally { Marshal.FreeHGlobal(data); }
        }

        public StationAccess PrepareStation(string expectedSid) {
            if (stationBeforeGrant != null) throw new InvalidOperationException("The previous station grant is still active");
            var token = new IntPtr(ClientTokenHandle(expectedSid));
            IntPtr copy;
            if (!DuplicateToken(token, 2, out copy)) throw LaunchError("DuplicateToken");
            try {
                var proof = new StationAccess { Before = StationRights(copy) };
                proof.After = proof.Before;
                proof.Added = StationGuiRights & ~proof.Before;
                if (proof.Added == 0) return proof;
                using (var identity = new WindowsIdentity(token)) {
                    if (identity.User.Value != expectedSid) throw TokenError("logon-sid");
                }
                var logonSid = LogonSessionSid(token);
                stationBeforeGrant = ReadDacl(station);
                var descriptor = new RawSecurityDescriptor(stationBeforeGrant, 0);
                var dacl = descriptor.DiscretionaryAcl;
                if (dacl == null) throw new InvalidOperationException("Missing window station DACL");
                int index = 0;
                while (index < dacl.Count && (dacl[index].AceFlags & AceFlags.Inherited) == 0) index++;
                // Add only missing operating rights for this logon, with no inheritance to desktops.
                // This ACE cannot grant ownership changes, DACL writes, deletion or system shutdown.
                dacl.InsertAce(index, new CommonAce(AceFlags.None, AceQualifier.AccessAllowed, (int)proof.Added, logonSid, false, null));
                var expected = new byte[descriptor.BinaryLength];
                descriptor.GetBinaryForm(expected, 0);
                SetDacl(station, expected);
                RequireDacl(station, expected);
                proof.After = StationRights(copy);
                return proof;
            } finally { CloseHandle(copy); }
        }

        public void RestoreProbeStation() {
            if (stationBeforeGrant == null) return;
            RestoreDacl(station, stationBeforeGrant);
            stationBeforeGrant = null;
        }

        public string EnterProbeDesktop(string expectedSid) {
            if (!tokens.ContainsKey(expectedSid)) throw TokenError("logon-sid");
            if (probeDesktop != IntPtr.Zero) throw new InvalidOperationException("The previous test desktop is still open");
            ActiveDesktop();
            var sid = new SecurityIdentifier(expectedSid);
            var system = new SecurityIdentifier(WellKnownSidType.LocalSystemSid, null);
            var dacl = new RawAcl(2, 3);
            dacl.InsertAce(0, new CommonAce(AceFlags.None, AceQualifier.AccessAllowed, ControllerRights, controller, false, null));
            dacl.InsertAce(1, new CommonAce(AceFlags.None, AceQualifier.AccessAllowed, ControllerRights, system, false, null));
            // This desktop is used solely by this temporary account's window.
            dacl.InsertAce(2, new CommonAce(AceFlags.None, AceQualifier.AccessAllowed, PrivateDesktopFullAccess, sid, false, null));
            var descriptor = new RawSecurityDescriptor(ControlFlags.DiscretionaryAclPresent | ControlFlags.DiscretionaryAclProtected,
                controller, null, null, dacl);
            var expected = new byte[descriptor.BinaryLength];
            descriptor.GetBinaryForm(expected, 0);
            var name = "F32-" + Guid.NewGuid().ToString("N");
            // CreateDesktop binds its caller. Keep the controller thread assigned to Default.
            Exception failure = null;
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
                    InputRestored = false;
                    if (!SwitchDesktop(probeDesktop)) throw LaunchError("SwitchDesktop");
                    RequireInputDesktop(name);
                } catch (Exception error) { failure = error; }
            });
            create.Start();
            create.Join();
            if (failure != null) throw failure;
            return @"WinSta0\" + name;
        }

        static void RequireInputDesktop(string name) {
            var input = OpenInputDesktop(0, false, ReadObjects);
            if (input == IntPtr.Zero) throw LaunchError("OpenInputDesktop");
            try {
                if (!String.Equals(ObjectName(input), name, StringComparison.OrdinalIgnoreCase))
                    throw new InvalidOperationException("Unexpected input desktop");
            } finally { CloseDesktop(input); }
        }

        public void LeaveProbeDesktop() {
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
                    stationBeforeGrant = null;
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
            DesktopWindowCallback visit = delegate(IntPtr window, IntPtr context) {
                uint owner;
                if (found == IntPtr.Zero && IsWindowVisible(window) &&
                    GetWindowThreadProcessId(window, out owner) != 0 && owner == (uint)pid)
                    found = window;
                return true;
            };
            SetLastError(0);
            // An empty desktop may report false without a Win32 error while the process is starting.
            if (!EnumDesktopWindows(probeDesktop, visit, IntPtr.Zero) && Marshal.GetLastWin32Error() != 0)
                throw LaunchError("EnumDesktopWindows");
            return found;
        }
    }

    public sealed class ProbeProcess {
        public int Pid;
        public string Owner;
        public long ExitCode;
        public bool WindowVisible, WindowClosed, SameSession;
        public string[] KnownFolders;
        public int FolderError;
    }
    public static ProbeProcess RunConsole(string name, string expectedSid, SecureString secret, string exe, string command, string cwd, DesktopAccess access) {
        const int logonWithProfile = 1, createNoWindow = 0x08000000;
        var token = access.ClientToken(name, expectedSid, secret);
        var info = new Startup { size = Marshal.SizeOf(typeof(Startup)) };
        Child child;
        if (!CreateProcessWithTokenW(token, logonWithProfile, exe, new StringBuilder(command),
                createNoWindow, IntPtr.Zero, cwd, ref info, out child)) throw LaunchError("CreateProcessWithTokenW");
        CloseHandle(child.thread);
        bool verified = false;
        try {
            var owner = OwnerAndLevel(child.process);
            verified = owner.StartsWith(expectedSid + "|", StringComparison.Ordinal);
            if (!verified) throw TokenError("process-sid");
            if (!String.Equals(owner, expectedSid + "|S-1-16-8192", StringComparison.Ordinal))
                throw TokenError("process-integrity");
            var result = new ProbeProcess { Pid = child.pid, Owner = owner };
            result.ExitCode = WaitExit(child.process, 30000);
            return result;
        } finally {
            try {
                if (verified) StopRunning(child.process);
            } finally { CloseHandle(child.process); }
        }
    }

    static long WaitExit(IntPtr process, uint milliseconds) {
        uint wait = WaitForSingleObject(process, milliseconds);
        if (wait == 258) return -1;
        uint code;
        if (wait != 0 || !GetExitCodeProcess(process, out code)) throw LastError();
        return code;
    }

    static void StopRunning(IntPtr process) {
        if (WaitForSingleObject(process, 0) != 258) return;
        if (!TerminateProcess(process, 43) && WaitForSingleObject(process, 0) != 0) throw LastError();
        if (WaitForSingleObject(process, 5000) != 0) throw new InvalidOperationException("Worker did not terminate");
    }

    sealed class EnabledPrivilege : IDisposable {
        IntPtr token;
        TokenPrivilege previous;
        public EnabledPrivilege(string name) {
            if (!OpenProcessToken(GetCurrentProcess(), 0x28, out token)) throw LaunchError("OpenProcessToken");
            try {
                Luid id;
                if (!LookupPrivilegeValueW(null, name, out id)) throw LaunchError("LookupPrivilegeValueW");
                var enable = new TokenPrivilege { count = 1, id = id, attributes = 2 };
                int returned;
                if (!AdjustTokenPrivileges(token, false, ref enable, Marshal.SizeOf(typeof(TokenPrivilege)), out previous, out returned) ||
                    Marshal.GetLastWin32Error() != 0) throw LaunchError("AdjustTokenPrivileges");
            } catch {
                CloseHandle(token);
                throw;
            }
        }
        public void Dispose() {
            try {
                if (previous.count != 0) {
                    TokenPrivilege discarded;
                    int returned;
                    if (!AdjustTokenPrivileges(token, false, ref previous, Marshal.SizeOf(typeof(TokenPrivilege)), out discarded, out returned) ||
                        Marshal.GetLastWin32Error() != 0) throw LaunchError("AdjustTokenPrivileges");
                }
            } finally { CloseHandle(token); }
        }
    }

    public sealed class ProfiledChild : IDisposable {
        readonly Child child;
        readonly IntPtr token, profile;
        readonly string owner;
        bool resumed, disposed;

        internal ProfiledChild(Child child, IntPtr token, IntPtr profile, string owner) {
            this.child = child;
            this.token = token;
            this.profile = profile;
            this.owner = owner;
        }

        public int Pid { get { return child.pid; } }
        public void Resume() {
            if (resumed || child.thread == IntPtr.Zero) throw new InvalidOperationException("No suspended child to resume");
            if (ResumeThread(child.thread) != 1) throw LaunchError("ResumeThread");
            resumed = true;
        }
        public long Wait() { return WaitExit(child.process, 44000); }
        public ProbeProcess Observe(DesktopAccess access) {
            var result = new ProbeProcess { Pid = child.pid, Owner = owner };
            ObserveWindow(child, result, access);
            result.ExitCode = WaitExit(child.process, 30000);
            return result;
        }
        public void Dispose() {
            if (disposed) return;
            disposed = true;
            try { StopRunning(child.process); }
            finally {
                CloseHandle(child.process);
                if (child.thread != IntPtr.Zero) CloseHandle(child.thread);
                if (token != IntPtr.Zero) {
                    try { UnloadProfile(token, profile); }
                    finally { CloseHandle(token); }
                }
            }
        }
    }

    static void UnloadProfile(IntPtr token, IntPtr profile) {
        using (new EnabledPrivilege("SeBackupPrivilege"))
        using (new EnabledPrivilege("SeRestorePrivilege")) {
            if (!UnloadUserProfile(token, profile)) throw LaunchError("UnloadUserProfile");
        }
    }

    static string VerifyChild(Child child, string expectedSid, int expectedSession) {
        var owner = OwnerAndLevel(child.process);
        if (!owner.StartsWith(expectedSid + "|", StringComparison.Ordinal)) throw TokenError("process-sid");
        if (owner != expectedSid + "|S-1-16-8192") throw TokenError("process-integrity");
        int session;
        if (!ProcessIdToSessionId(child.pid, out session)) throw LaunchError("ProcessIdToSessionId");
        if (session != expectedSession || session == 0) throw TokenError("process-session");
        return owner;
    }

    public static ProfiledChild AttachWindow(int pid, string expectedSid, int session) {
        var process = OpenProcess(0x101001, false, pid); // SYNCHRONIZE, query limited information, terminate.
        if (process == IntPtr.Zero) throw LaunchError("OpenProcess");
        var child = new Child { process = process, pid = pid };
        try { return new ProfiledChild(child, IntPtr.Zero, IntPtr.Zero, VerifyChild(child, expectedSid, session)); }
        catch { CloseHandle(process); throw; }
    }

    public static ProfiledChild StartAsUser(int callerPid, long callerToken, string sid, string name, int session,
        string desktop, string exe, string command, string cwd) {
        const uint sameAccess = 2;
        var caller = OpenProcess(0x1040, false, callerPid); // Query limited information and duplicate handles.
        if (caller == IntPtr.Zero) throw LaunchError("OpenProcess");
        IntPtr token;
        try {
            int callerSession;
            if (!ProcessIdToSessionId(callerPid, out callerSession)) throw LaunchError("ProcessIdToSessionId");
            if (session <= 0 || callerSession != session) throw TokenError("process-session");
            if (!DuplicateHandle(caller, new IntPtr(callerToken), GetCurrentProcess(), out token, 0, false, sameAccess))
                throw LaunchError("DuplicateHandle");
        } finally { CloseHandle(caller); }
        var profile = new ProfileInfo { size = Marshal.SizeOf(typeof(ProfileInfo)), flags = 1, user = name };
        var loaded = false;
        Child child = new Child();
        try {
            using (var identity = new WindowsIdentity(token)) {
                if (identity.User.Value != sid) throw TokenError("logon-sid");
                if (!identity.Groups.Contains(new SecurityIdentifier(WellKnownSidType.BuiltinUsersSid, null)) ||
                    identity.Groups.Contains(new SecurityIdentifier(WellKnownSidType.BuiltinAdministratorsSid, null)))
                    throw TokenError("logon-group");
            }
            using (new EnabledPrivilege("SeBackupPrivilege"))
            using (new EnabledPrivilege("SeRestorePrivilege")) {
                if (!LoadUserProfileW(token, ref profile)) throw LaunchError("LoadUserProfileW");
                loaded = true;
            }
            IntPtr environment;
            if (!CreateEnvironmentBlock(out environment, token, false)) throw LaunchError("CreateEnvironmentBlock");
            try {
                const int suspendedUnicode = 0x404;
                var info = new Startup { size = Marshal.SizeOf(typeof(Startup)), desktop = desktop };
                if (!CreateProcessAsUserW(token, exe, new StringBuilder(command), IntPtr.Zero, IntPtr.Zero,
                        false, suspendedUnicode, environment, cwd, ref info, out child)) throw LaunchError("CreateProcessAsUserW");
                return new ProfiledChild(child, token, profile.registry, VerifyChild(child, sid, session));
            } finally { DestroyEnvironmentBlock(environment); }
        } catch {
            try {
                if (child.process != IntPtr.Zero) {
                    // This is the exact suspended process just created by this call.
                    try { StopRunning(child.process); }
                    finally { CloseHandle(child.thread); CloseHandle(child.process); }
                }
            } finally {
                try { if (loaded) UnloadProfile(token, profile.registry); }
                finally { CloseHandle(token); }
            }
            throw;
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
