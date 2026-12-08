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
    [StructLayout(LayoutKind.Sequential)]
    struct UnicodeString { public ushort length, capacity; public IntPtr value; }
    [StructLayout(LayoutKind.Sequential)]
    struct ObjectAttributes {
        public int size;
        public IntPtr rootDirectory, name;
        public uint attributes;
        public IntPtr securityDescriptor, securityQualityOfService;
    }
    [StructLayout(LayoutKind.Sequential)]
    struct Point { public int x, y; }
    [StructLayout(LayoutKind.Sequential)]
    struct MouseInput { public int dx, dy; public uint data, flags, time; public UIntPtr extra; }
    [StructLayout(LayoutKind.Sequential)]
    struct MouseEvent { public uint type; public MouseInput mouse; }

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
    [DllImport("kernel32.dll", CharSet=CharSet.Unicode, ExactSpelling=true, SetLastError=true)]
    static extern IntPtr OpenMutexW(uint access, bool inherit, string name);
    [DllImport("kernel32.dll", CharSet=CharSet.Unicode, ExactSpelling=true, SetLastError=true)]
    static extern IntPtr CreateMutexW(IntPtr attributes, bool initialOwner, string name);
    [DllImport("ntdll.dll", ExactSpelling=true)]
    static extern int NtOpenDirectoryObject(out IntPtr handle, uint access, ref ObjectAttributes attributes);
    [DllImport("ntdll.dll", ExactSpelling=true)] static extern uint RtlNtStatusToDosError(int status);
    [DllImport("advapi32.dll", SetLastError=true)]
    static extern bool GetKernelObjectSecurity(IntPtr handle, int information, [Out] byte[] security, int length, out int needed);
    [DllImport("advapi32.dll", SetLastError=true)]
    static extern bool SetKernelObjectSecurity(IntPtr handle, int information, byte[] security);
    [DllImport("kernel32.dll", SetLastError=true)]
    static extern uint WaitForSingleObject(IntPtr handle, uint milliseconds);
    [DllImport("kernel32.dll", SetLastError=true)]
    static extern bool GetExitCodeProcess(IntPtr handle, out uint exitCode);
    [DllImport("kernel32.dll", SetLastError=true)]
    static extern bool TerminateProcess(IntPtr handle, uint exitCode);
    [DllImport("kernel32.dll", CharSet=CharSet.Unicode, SetLastError=true)]
    static extern bool QueryFullProcessImageName(IntPtr process, int flags, StringBuilder path, ref int size);
    [DllImport("advapi32.dll", SetLastError=true)]
    static extern bool OpenProcessToken(IntPtr process, uint access, out IntPtr token);
    [DllImport("advapi32.dll", SetLastError=true)]
    static extern bool GetTokenInformation(IntPtr token, int kind, IntPtr data, int capacity, out int size);
    [DllImport("user32.dll")] static extern IntPtr GetProcessWindowStation();
    [DllImport("kernel32.dll")] static extern uint GetCurrentThreadId();
    [DllImport("user32.dll")] static extern IntPtr GetThreadDesktop(uint thread);
    [DllImport("user32.dll", SetLastError=true)] static extern IntPtr OpenInputDesktop(int flags, bool inherit, int access);
    [DllImport("user32.dll", SetLastError=true)] static extern bool CloseDesktop(IntPtr desktop);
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
    [DllImport("user32.dll")] static extern bool EnumChildWindows(IntPtr parent, DesktopWindowCallback callback, IntPtr context);
    [DllImport("user32.dll")] static extern bool IsWindow(IntPtr window);
    [DllImport("user32.dll")] public static extern IntPtr GetAncestor(IntPtr window, uint flags);
    [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr window);
    [DllImport("user32.dll")] static extern bool IsWindowEnabled(IntPtr window);
    [DllImport("user32.dll")] static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] static extern bool SetForegroundWindow(IntPtr window);
    [DllImport("user32.dll")] static extern IntPtr WindowFromPoint(Point point);
    [DllImport("user32.dll", SetLastError=true)] static extern bool GetCursorPos(out Point point);
    [DllImport("user32.dll", SetLastError=true)] static extern bool SetCursorPos(int x, int y);
    [DllImport("user32.dll", SetLastError=true)] static extern uint SendInput(uint count, [In] MouseEvent[] events, int size);
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr window, out uint pid);
    [DllImport("user32.dll")] static extern int GetDlgCtrlID(IntPtr window);
    [DllImport("user32.dll", CharSet=CharSet.Unicode, ExactSpelling=true)]
    static extern int GetClassNameW(IntPtr window, StringBuilder name, int capacity);
    [DllImport("user32.dll", CharSet=CharSet.Unicode, EntryPoint="SendMessageTimeoutW", ExactSpelling=true, SetLastError=true)]
    static extern IntPtr SendText(IntPtr window, uint message, UIntPtr size, string text, uint flags, uint timeout, out UIntPtr result);
    [DllImport("user32.dll", CharSet=CharSet.Unicode, EntryPoint="SendMessageTimeoutW", ExactSpelling=true, SetLastError=true)]
    static extern IntPtr ReadText(IntPtr window, uint message, UIntPtr size, StringBuilder text, uint flags, uint timeout, out UIntPtr result);
    [DllImport("user32.dll", EntryPoint="SendMessageTimeoutW", ExactSpelling=true, SetLastError=true)]
    static extern IntPtr SendControl(IntPtr window, uint message, UIntPtr parameter, IntPtr data, uint flags, uint timeout, out UIntPtr result);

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

    static Exception ObservationFailure(string reason) {
        var error = new InvalidOperationException(reason);
        error.Data["F32Requirement"] = reason;
        return error;
    }

    static string WindowClass(IntPtr window) {
        var buffer = new StringBuilder(128);
        GetClassNameW(window, buffer, buffer.Capacity);
        return buffer.ToString();
    }

    static string ControlText(IntPtr window, int capacity) {
        const uint getText = 0x000d, abortIfHung = 2;
        var buffer = new StringBuilder(capacity);
        UIntPtr result;
        if (ReadText(window, getText, (UIntPtr)capacity, buffer, abortIfHung, 5000, out result) == IntPtr.Zero)
            throw LaunchError("WM_GETTEXT");
        return buffer.ToString();
    }

    public static void ChooseNativeFile(IntPtr accessibleWindow, IntPtr main, int appPid, string title, string path, bool folder) {
        const uint root = 2, rootOwner = 3, parent = 1, setText = 0x000c, buttonClick = 0x00f5, abortIfHung = 2;
        const int fileNameCombo = 1148, fileNameEdit = 1152, accept = 1;
        var dialog = GetAncestor(accessibleWindow, root);
        uint pid;
        GetWindowThreadProcessId(dialog, out pid);
        if (dialog == IntPtr.Zero || dialog == main || pid != (uint)appPid || GetAncestor(dialog, rootOwner) != GetAncestor(main, rootOwner) ||
            WindowClass(dialog) != "#32770" || !IsWindowVisible(dialog) || ControlText(dialog, 160) != title)
            throw ObservationFailure("The native picker did not resolve to the owned dialog");
        var fields = new List<IntPtr>();
        var buttons = new List<IntPtr>();
        var controls = new List<string>();
        EnumChildWindows(dialog, delegate(IntPtr window, IntPtr ignored) {
            uint owner;
            GetWindowThreadProcessId(window, out owner);
            if (owner != pid || !IsWindowVisible(window) || !IsWindowEnabled(window)) return true;
            string kind = WindowClass(window);
            int id = GetDlgCtrlID(window);
            if (kind == "Button" && id == accept) buttons.Add(window);
            if (kind != "Edit") return true;
            if (controls.Count < 8) controls.Add(kind + ":" + id + "/" + GetDlgCtrlID(GetAncestor(window, parent)));
            for (var ancestor = window; ancestor != IntPtr.Zero && ancestor != dialog; ancestor = GetAncestor(ancestor, parent)) {
                int control = GetDlgCtrlID(ancestor);
                if (control == fileNameEdit || control == fileNameCombo) { fields.Add(window); break; }
            }
            return true;
        }, IntPtr.Zero);
        if (fields.Count != 1 || buttons.Count != 1) {
            var failure = ObservationFailure("Expected one native filename editor and one native accept button");
            failure.Data["F32PickerControls"] = String.Join(", ", controls.ToArray());
            throw failure;
        }
        string label = ControlText(buttons[0], 80).Replace("&", "");
        string[] labels = folder ? new[] { "Выбор папки", "Выбрать папку", "Select Folder" } : new[] { "Открыть", "Open" };
        if (Array.IndexOf(labels, label) < 0) throw ObservationFailure("Unexpected native picker accept action");
        UIntPtr result;
        if (SendText(fields[0], setText, UIntPtr.Zero, path, abortIfHung, 5000, out result) == IntPtr.Zero)
            throw LaunchError("WM_SETTEXT");
        if (result == UIntPtr.Zero || ControlText(fields[0], path.Length + 2) != path)
            throw ObservationFailure("The native filename editor did not retain the exact test path");
        if (SendControl(buttons[0], buttonClick, UIntPtr.Zero, IntPtr.Zero, abortIfHung, 5000, out result) == IntPtr.Zero)
            throw LaunchError("BM_CLICK");
    }

    public static void ClickOwnedAppWindow(IntPtr main, int processId, int x, int y) {
        const uint root = 2, leftDown = 2, leftUp = 4;
        var target = new Point { x = x, y = y };
        uint pid;
        GetWindowThreadProcessId(main, out pid);
        if (main == IntPtr.Zero || pid != (uint)processId || !IsWindowVisible(main))
            throw ObservationFailure("The stock app window no longer belongs to the tested process");
        if (GetAncestor(GetForegroundWindow(), root) != main) SetForegroundWindow(main);
        if (GetAncestor(GetForegroundWindow(), root) != main || GetAncestor(WindowFromPoint(target), root) != main)
            throw ObservationFailure("The button is outside the foreground window of the stock app");
        Point original;
        if (!GetCursorPos(out original)) throw LaunchError("GetCursorPos");
        if (!SetCursorPos(target.x, target.y)) throw LaunchError("SetCursorPos");
        try {
            if (GetAncestor(GetForegroundWindow(), root) != main || GetAncestor(WindowFromPoint(target), root) != main)
                throw ObservationFailure("The stock app no longer owns the button point");
            var input = new[] { new MouseEvent { mouse = new MouseInput { flags = leftDown } },
                new MouseEvent { mouse = new MouseInput { flags = leftUp } } };
            int size = Marshal.SizeOf(typeof(MouseEvent));
            uint count = SendInput((uint)input.Length, input, size);
            if (count != input.Length) {
                var failure = LaunchError("SendInput");
                if (count == 1) SendInput(1, new[] { input[1] }, size);
                throw failure;
            }
        } finally {
            if (!SetCursorPos(original.x, original.y)) throw LaunchError("SetCursorPos");
        }
    }
    const string ChromiumStartupMutex = @"Local\ChromeProcessSingletonStartup!";

    public static int ChromiumStartupMutexStatus() {
        // Match the access requested by Chromium 131's CreateMutex call, without creating an object.
        var mutex = OpenMutexW(0x001f0001, false, ChromiumStartupMutex);
        if (mutex == IntPtr.Zero) return Marshal.GetLastWin32Error();
        if (!CloseHandle(mutex)) throw LastError();
        return 0;
    }

    public static int SessionMutexCreationStatus() {
        var mutex = CreateMutexW(IntPtr.Zero, false, @"Local\F32Probe-" + Guid.NewGuid().ToString("N"));
        if (mutex == IntPtr.Zero) return Marshal.GetLastWin32Error();
        if (!CloseHandle(mutex)) throw LastError();
        return 0;
    }

    const uint DirectoryQuery = 1, DirectoryTraverse = 2, DirectoryCreateObject = 4, DirectoryCreateSubdirectory = 8;
    const uint SessionNamedObjectAccess = DirectoryQuery | DirectoryTraverse | DirectoryCreateObject | DirectoryCreateSubdirectory;

    static int OpenSessionDirectory(uint access, out IntPtr handle) {
        int session;
        using (var process = Process.GetCurrentProcess()) { session = process.SessionId; }
        if (session <= 0) throw new InvalidOperationException("Expected the active Windows session");
        string path = @"\Sessions\" + session + @"\BaseNamedObjects";
        var name = new UnicodeString { length = (ushort)(path.Length * 2), capacity = (ushort)(path.Length * 2 + 2) };
        name.value = Marshal.StringToHGlobalUni(path);
        IntPtr namePointer = IntPtr.Zero;
        try {
            namePointer = Marshal.AllocHGlobal(Marshal.SizeOf(typeof(UnicodeString)));
            Marshal.StructureToPtr(name, namePointer, false);
            var attributes = new ObjectAttributes {
                size = Marshal.SizeOf(typeof(ObjectAttributes)), name = namePointer, attributes = 0x40
            };
            int status = NtOpenDirectoryObject(out handle, access, ref attributes);
            return status < 0 ? (int)RtlNtStatusToDosError(status) : 0;
        } finally {
            if (namePointer != IntPtr.Zero) Marshal.FreeHGlobal(namePointer);
            Marshal.FreeHGlobal(name.value);
        }
    }

    public static int SessionDirectoryOpenStatus() {
        IntPtr handle;
        int status = OpenSessionDirectory(SessionNamedObjectAccess, out handle);
        if (status == 0 && !CloseHandle(handle)) throw LastError();
        return status;
    }

    public sealed class DesktopAccess {
        const int ReadControl = 0x20000, WriteDac = 0x40000, DaclInformation = 4;
        const int StationEnumDesktops = 1, StationReadAttributes = 2, StationClipboard = 4, StationCreateDesktop = 8;
        const int StationWriteAttributes = 0x10, StationGlobalAtoms = 0x20, StationEnumerate = 0x100, StationReadScreen = 0x200;
        const int FullStationAccess = 0x000f037f, FullDesktopAccess = 0x000f01ff;
        const int ReadObjects = 1, CreateWindow = 2, CreateMenu = 4, Hook = 8;
        const int JournalRecord = 0x10, JournalPlayback = 0x20, Enumerate = 0x40, WriteObjects = 0x80, Switch = 0x100;
        readonly SecurityIdentifier userA, userB;
        readonly byte[] originalDesktop, originalStation;
        readonly Dictionary<string, IntPtr> tokens = new Dictionary<string, IntPtr>(StringComparer.Ordinal);
        IntPtr desktop, station, sessionObjects;
        byte[] stationBeforeGrant, desktopBeforeGrant, sessionObjectsBeforeGrant;
        public int VerifiedDesktopGrants { get; private set; }
        public int RemovedDesktopGrants { get; private set; }
        public bool DesktopRestored { get; private set; }
        public bool StationRestored { get; private set; }

        public DesktopAccess(string sidA, string sidB) {
            userA = new SecurityIdentifier(sidA);
            userB = new SecurityIdentifier(sidB);
            using (var caller = WindowsIdentity.GetCurrent()) {
                if (!userA.IsAccountSid() || !userB.IsAccountSid() || userA.Equals(userB) ||
                    userA.Equals(caller.User) || userB.Equals(caller.User))
                    throw new InvalidOperationException("Expected two distinct temporary account SIDs");
            }
            ActiveDesktop();
            try {
                station = OpenWindowStationW("WinSta0", false, ReadControl | WriteDac);
                if (station == IntPtr.Zero) throw LaunchError("OpenWindowStationW");
                desktop = OpenInputDesktop(0, false, ReadControl | WriteDac | ReadObjects | WriteObjects);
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

        public sealed class WindowObjectAccess {
            public uint Before;
            public uint After;
            public uint Added;
            public uint Required;
        }

        static uint EffectiveAccess(byte[] security, IntPtr impersonationToken, GenericMapping mapping) {
            const uint maximumAllowed = 0x02000000;
            var privileges = new byte[1024];
            int length = privileges.Length;
            uint granted;
            bool allowed;
            if (!AccessCheck(security, impersonationToken, maximumAllowed, ref mapping,
                    privileges, ref length, out granted, out allowed)) throw LaunchError("AccessCheck");
            return allowed ? granted : 0;
        }

        public void OpenSessionObjects() {
            if (tokens.Count != 2 || sessionObjects != IntPtr.Zero)
                throw new InvalidOperationException("Expected the two verified clients in the active session");
            ActiveDesktop();
            IntPtr handle;
            int status = OpenSessionDirectory(ReadControl | WriteDac, out handle);
            if (status != 0) {
                var error = new Win32Exception(status);
                error.Data["F32Api"] = "NtOpenDirectoryObject";
                throw error;
            }
            sessionObjects = handle;
        }

        static byte[] ReadKernelSecurity(IntPtr handle, int information) {
            int size;
            GetKernelObjectSecurity(handle, information, null, 0, out size);
            if (size <= 0) throw LaunchError("GetKernelObjectSecurity");
            var buffer = new byte[size];
            if (!GetKernelObjectSecurity(handle, information, buffer, buffer.Length, out size))
                throw LaunchError("GetKernelObjectSecurity");
            return buffer;
        }

        public WindowObjectAccess PrepareSessionObjects(string expectedSid) {
            if (sessionObjects == IntPtr.Zero || sessionObjectsBeforeGrant != null)
                throw new InvalidOperationException("Expected a session directory with no active test grant");
            const int ownerGroupDacl = 7;
            var mapping = new GenericMapping { read = ReadControl | DirectoryQuery | DirectoryTraverse,
                write = ReadControl | DirectoryCreateObject | DirectoryCreateSubdirectory,
                execute = ReadControl | DirectoryTraverse, all = 0x000f000f };
            var token = new IntPtr(ClientTokenHandle(expectedSid));
            IntPtr copy;
            if (!DuplicateToken(token, 2, out copy)) throw LaunchError("DuplicateToken");
            try {
                var proof = new WindowObjectAccess { Before = EffectiveAccess(ReadKernelSecurity(sessionObjects, ownerGroupDacl), copy, mapping),
                    Required = SessionNamedObjectAccess };
                proof.After = proof.Before;
                proof.Added = proof.Required & ~proof.Before;
                sessionObjectsBeforeGrant = ReadKernelSecurity(sessionObjects, DaclInformation);
                if (proof.Added == 0) return proof;
                // Allow Win32 to open its named-object directory. Do not grant any standard or inherited rights.
                var expected = AddDaclEntry(sessionObjectsBeforeGrant, LogonSessionSid(token), (int)proof.Added);
                SetSessionObjectsDacl(expected);
                proof.After = EffectiveAccess(ReadKernelSecurity(sessionObjects, ownerGroupDacl), copy, mapping);
                return proof;
            } finally { CloseHandle(copy); }
        }

        void SetSessionObjectsDacl(byte[] expected) {
            if (!SetKernelObjectSecurity(sessionObjects, DaclInformation, expected))
                throw LaunchError("SetKernelObjectSecurity");
            if (!SameDacl(ReadKernelSecurity(sessionObjects, DaclInformation), expected))
                throw new InvalidOperationException("The session-object DACL does not match the expected bytes");
        }

        public void RestoreSessionObjects() {
            if (sessionObjectsBeforeGrant == null) return;
            if (!SameDacl(ReadKernelSecurity(sessionObjects, DaclInformation), sessionObjectsBeforeGrant))
                SetSessionObjectsDacl(sessionObjectsBeforeGrant);
            sessionObjectsBeforeGrant = null;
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

        WindowObjectAccess GrantProbeAccess(IntPtr handle, string expectedSid, GenericMapping mapping, ref byte[] before) {
            if (before != null) throw new InvalidOperationException("The previous test access is still active");
            var token = new IntPtr(ClientTokenHandle(expectedSid));
            IntPtr copy;
            if (!DuplicateToken(token, 2, out copy)) throw LaunchError("DuplicateToken");
            try {
                const int ownerGroupDacl = 7;
                var proof = new WindowObjectAccess { Before = EffectiveAccess(ReadSecurity(handle, ownerGroupDacl), copy, mapping), Required = mapping.all };
                proof.After = proof.Before;
                proof.Added = proof.Required & ~proof.Before;
                before = ReadDacl(handle);
                if (proof.Added == 0) return proof;
                using (var identity = new WindowsIdentity(token)) {
                    if (identity.User.Value != expectedSid) throw TokenError("logon-sid");
                }
                var logonSid = LogonSessionSid(token);
                // CreateProcessAsUser requires full access to both objects. Scope the ACE to the
                // verified ephemeral logon SID and prevent inheritance to any other object.
                var expected = AddDaclEntry(before, logonSid, (int)proof.Added);
                SetDacl(handle, expected);
                RequireDacl(handle, expected);
                proof.After = EffectiveAccess(ReadSecurity(handle, ownerGroupDacl), copy, mapping);
                return proof;
            } finally { CloseHandle(copy); }
        }

        public WindowObjectAccess PrepareStation(string expectedSid) {
            var mapping = new GenericMapping {
                read = ReadControl | StationEnumDesktops | StationReadAttributes | StationEnumerate | StationReadScreen,
                write = ReadControl | StationClipboard | StationCreateDesktop | StationWriteAttributes,
                execute = ReadControl | StationGlobalAtoms | 0x40,
                all = FullStationAccess
            };
            return GrantProbeAccess(station, expectedSid, mapping, ref stationBeforeGrant);
        }

        public void RestoreProbeStation() {
            if (stationBeforeGrant == null) return;
            RestoreDacl(station, stationBeforeGrant);
            stationBeforeGrant = null;
        }

        public WindowObjectAccess PrepareDesktop(string expectedSid) {
            ActiveDesktop();
            var mapping = new GenericMapping {
                read = ReadControl | ReadObjects | Enumerate,
                write = ReadControl | CreateWindow | CreateMenu | Hook | JournalRecord | JournalPlayback | WriteObjects,
                execute = ReadControl | Switch,
                all = FullDesktopAccess
            };
            var proof = GrantProbeAccess(desktop, expectedSid, mapping, ref desktopBeforeGrant);
            if ((proof.After & proof.Required) == proof.Required) VerifiedDesktopGrants++;
            return proof;
        }

        static byte[] AddDaclEntry(byte[] before, SecurityIdentifier logonSid, int rights) {
            var descriptor = new RawSecurityDescriptor(before, 0);
            var dacl = descriptor.DiscretionaryAcl;
            if (dacl == null) throw new InvalidOperationException("Missing object DACL");
            int index = 0;
            while (index < dacl.Count && (dacl[index].AceFlags & AceFlags.Inherited) == 0) index++;
            dacl.InsertAce(index, new CommonAce(AceFlags.None, AceQualifier.AccessAllowed, rights, logonSid, false, null));
            var expected = new byte[descriptor.BinaryLength];
            descriptor.GetBinaryForm(expected, 0);
            return expected;
        }

        public void LeaveProbeDesktop() {
            if (desktopBeforeGrant == null) return;
            RestoreDacl(desktop, desktopBeforeGrant);
            desktopBeforeGrant = null;
            RemovedDesktopGrants++;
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
                try { RestoreSessionObjects(); }
                finally {
                    try { LeaveProbeDesktop(); }
                    finally {
                        RestoreDacl(desktop, originalDesktop);
                        DesktopRestored = true;
                    }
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
            if (sessionObjects != IntPtr.Zero) { CloseHandle(sessionObjects); sessionObjects = IntPtr.Zero; }
            if (desktop != IntPtr.Zero) { CloseDesktop(desktop); desktop = IntPtr.Zero; }
            if (station != IntPtr.Zero) { CloseWindowStation(station); station = IntPtr.Zero; }
        }

        internal IntPtr FindVisibleWindow(int pid) {
            IntPtr found = IntPtr.Zero;
            ActiveDesktop();
            DesktopWindowCallback visit = delegate(IntPtr window, IntPtr context) {
                uint owner;
                if (found == IntPtr.Zero && IsWindowVisible(window) &&
                    GetWindowThreadProcessId(window, out owner) != 0 && owner == (uint)pid)
                    found = window;
                return true;
            };
            SetLastError(0);
            // An empty desktop may report false without a Win32 error while the process is starting.
            if (!EnumDesktopWindows(desktop, visit, IntPtr.Zero) && Marshal.GetLastWin32Error() != 0)
                throw LaunchError("EnumDesktopWindows");
            return found;
        }

        public bool HasVisibleWindow(int pid) { return FindVisibleWindow(pid) != IntPtr.Zero; }
    }

    public sealed class ProbeProcess {
        public int Pid;
        public string Owner;
        public long ExitCode;
        public bool WindowVisible, WindowClosed, SameSession;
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
        public long WaitStock() { return WaitExit(child.process, 220000); }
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
                    if (WaitForSingleObject(child.process, 6000) == 0)
                        result.WindowClosed = !IsWindow(window);
                    return;
                }
            }
        }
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

    public static string[] Inspect(int pid) {
        var process = OpenProcess(0x1000, false, pid);
        if (process == IntPtr.Zero) throw LaunchError("OpenProcess");
        try {
            var path = new StringBuilder(32768);
            int size = path.Capacity;
            if (!QueryFullProcessImageName(process, 0, path, ref size)) throw LastError();
            return new[] { OwnerAndLevel(process), path.ToString() };
        } finally { CloseHandle(process); }
    }
}
