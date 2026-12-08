[CmdletBinding()]
param([ValidateSet('Controller','Probe')][string]$Mode = 'Controller', [string]$ClientConfig)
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
    if ($exception.InnerException -is [ComponentModel.Win32Exception]) {
        $failure.nativeCode = $exception.InnerException.NativeErrorCode
        $api = $exception.InnerException.Data['F32Api']
        if ($api -in @('LogonUserW', 'CreateProcessWithTokenW')) { $failure.nativeApi = $api }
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
    Add-Type -TypeDefinition @'
using System;
using System.ComponentModel;
using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Security;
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
    struct Child { public IntPtr process, thread; public int pid, tid; }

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
    [DllImport("kernel32.dll", CharSet=CharSet.Unicode, SetLastError=true)]
    static extern bool QueryFullProcessImageName(IntPtr process, int flags, StringBuilder path, ref int size);
    [DllImport("advapi32.dll", SetLastError=true)]
    static extern bool OpenProcessToken(IntPtr process, uint access, out IntPtr token);
    [DllImport("advapi32.dll", SetLastError=true)]
    static extern bool GetTokenInformation(IntPtr token, int kind, IntPtr data, int capacity, out int size);
    [DllImport("shell32.dll")]
    static extern int SHGetKnownFolderPath(ref Guid folder, uint flags, IntPtr token, out IntPtr path);
    [DllImport("user32.dll")] static extern IntPtr GetProcessWindowStation();
    [DllImport("kernel32.dll")] static extern uint GetCurrentThreadId();
    [DllImport("user32.dll")] static extern IntPtr GetThreadDesktop(uint thread);
    [DllImport("user32.dll")] static extern IntPtr OpenInputDesktop(int flags, bool inherit, int access);
    [DllImport("user32.dll")] static extern bool CloseDesktop(IntPtr desktop);
    [DllImport("user32.dll", CharSet=CharSet.Unicode, SetLastError=true)]
    static extern bool GetUserObjectInformation(IntPtr handle, int kind, StringBuilder text, int capacity, out int size);
    [DllImport("user32.dll")] public static extern bool IsWindow(IntPtr window);
    [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr window);
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr window, out uint pid);

    static Exception LastError() { return new Win32Exception(Marshal.GetLastWin32Error()); }
    static Exception LaunchError(string api) {
        var error = LastError();
        error.Data["F32Api"] = api;
        return error;
    }
    static Child LaunchClient(string name, string expectedSid, SecureString secret, string exe, string command, string cwd) {
        const int interactiveLogon = 2, defaultProvider = 0;
        const int logonWithProfile = 1, createNoWindow = 0x08000000;
        var info = new Startup();
        info.size = Marshal.SizeOf(typeof(Startup));
        IntPtr token;
        var pointer = Marshal.SecureStringToGlobalAllocUnicode(secret);
        try {
            if (!LogonUserW(name, Environment.MachineName, pointer, interactiveLogon, defaultProvider, out token))
                throw LaunchError("LogonUserW");
        } finally { Marshal.ZeroFreeGlobalAllocUnicode(pointer); }
        try {
            using (var identity = new WindowsIdentity(token)) {
                if (!String.Equals(identity.User.Value, expectedSid, StringComparison.Ordinal))
                    throw new InvalidOperationException("Unexpected temporary logon token owner");
            }
            Child child;
            // Null desktop lets Windows grant this verified temporary account access to the runner desktop.
            if (!CreateProcessWithTokenW(token, logonWithProfile, exe, new StringBuilder(command),
                    createNoWindow, IntPtr.Zero, cwd, ref info, out child))
                throw LaunchError("CreateProcessWithTokenW");
            CloseHandle(child.thread);
            return child;
        } finally { CloseHandle(token); }
    }
    public sealed class ProbeProcess {
        public int Pid;
        public string Owner;
        public long ExitCode;
    }
    public static ProbeProcess RunProbe(string name, string expectedSid, SecureString secret, string exe, string command, string cwd) {
        var child = LaunchClient(name, expectedSid, secret, exe, command, cwd);
        try {
            var owner = OwnerAndLevel(child.process);
            if (!owner.StartsWith(expectedSid + "|", StringComparison.Ordinal))
                throw new InvalidOperationException("Unexpected worker process owner");
            var result = new ProbeProcess { Pid = child.pid, Owner = owner };
            uint wait = WaitForSingleObject(child.process, 30000); // Preserve early exits even if the PID is gone.
            if (wait == 258) {
                result.ExitCode = -1;
                if (!TerminateProcess(child.process, 43) && WaitForSingleObject(child.process, 0) != 0)
                    throw LastError();
                return result;
            }
            uint code;
            if (wait != 0 || !GetExitCodeProcess(child.process, out code)) throw LastError();
            result.ExitCode = code;
            return result;
        } finally { CloseHandle(child.process); }
    }
    public static bool IsOwnVisibleWindow(IntPtr window) {
        uint pid;
        return IsWindowVisible(window) && GetWindowThreadProcessId(window, out pid) != 0
            && pid == (uint)Process.GetCurrentProcess().Id;
    }
    public static string Folder(string id, uint flags) {
        var folder = new Guid(id);
        IntPtr path;
        int result = SHGetKnownFolderPath(ref folder, flags, IntPtr.Zero, out path);
        try { if (result < 0) Marshal.ThrowExceptionForHR(result); return Marshal.PtrToStringUni(path); }
        finally { Marshal.FreeCoTaskMem(path); }
    }
    static string ObjectName(IntPtr handle) {
        if (handle == IntPtr.Zero) throw LastError();
        var text = new StringBuilder(256);
        int size;
        if (!GetUserObjectInformation(handle, 2, text, text.Capacity * 2, out size)) throw LastError();
        return text.ToString();
    }
    public static string ActiveDesktop() {
        var desktop = OpenInputDesktop(0, false, 1); // DESKTOP_READOBJECTS
        if (desktop == IntPtr.Zero) throw LastError();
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
    public static string[] Inspect(int pid) {
        var handle = OpenProcess(0x1000, false, pid);
        if (handle == IntPtr.Zero) throw LastError();
        try {
            var path = new StringBuilder(32768);
            int size = path.Capacity;
            if (!QueryFullProcessImageName(handle, 0, path, ref size)) throw LastError();
            return new [] { OwnerAndLevel(handle), path.ToString() };
        } finally { CloseHandle(handle); }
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
}

function Resolve-ProfileFolder([string]$Id, [string]$ProfilePath) {
    # KF_FLAG_DONT_VERIFY returns the effective path even if the new user's
    # shell has not created the directory. Validate the location before writing.
    $path = [IO.Path]::GetFullPath([F32Native]::Folder($Id, 0x4000))
    Require (IsBelow $path $ProfilePath) 'Known Folder escaped its temporary profile'
    if (!(Test-Path -LiteralPath $path)) {
        $null = LocalPath (Split-Path $path -Parent)
        $null = [IO.Directory]::CreateDirectory($path)
    }
    LocalPath $path
}
function Set-ProbeStage([Collections.IDictionary]$Proof, [string]$ProgressFile, [string]$Stage) {
    $Proof.stage = $Stage
    [IO.File]::WriteAllText($ProgressFile, $Stage, [Text.Encoding]::ASCII)
}
function Invoke-Probe {
    $cfgPath = LocalPath $ClientConfig
    $config = Get-Content -LiteralPath $cfgPath -Raw | ConvertFrom-Json
    $identity = [Security.Principal.WindowsIdentity]::GetCurrent()
    Require ($identity.Name -match '\\f32[0-9a-f]{16}$' -and $identity.User.Value -eq $config.sid) 'Unexpected client identity'
    Require ((Split-Path $cfgPath -Leaf) -ceq "$($config.sid).json") 'Client configuration does not match its SID'
    $root = Split-Path (Split-Path $cfgPath -Parent) -Parent
    Require ((Split-Path $root -Leaf) -match '^f32-preflight-[0-9a-f]{32}$' -and
        (Split-Path $root -Parent) -ieq $env:ProgramData) 'Unexpected client scratch root'
    $out = Join-Path (Join-Path $root $config.sid) 'probe.json'
    $progressFile = Join-Path (Split-Path $out -Parent) 'stage.txt'
    $proof = [ordered]@{ sid = $config.sid; stage = 'identity'; ready = $false }
    try {
        Set-ProbeStage $proof $progressFile 'initializing-native'
        Initialize-Native
        Set-ProbeStage $proof $progressFile 'identity'
        $proof.session = [Diagnostics.Process]::GetCurrentProcess().SessionId
        $clientToken = ([F32Native]::Inspect($PID))[0]
        Require ($clientToken -eq "$($config.sid)|S-1-16-8192" -and
            'S-1-5-32-544' -notin @($identity.Groups | ForEach-Object Value)) 'Client is not a standard medium-integrity user'
        Require (@(Get-ChildItem Env: | Where-Object Name -Match '^(WEBVIEW2_|ANALIZ_)').Count -eq 0) 'Diagnostic environment override present'
        $member = [Security.Principal.WindowsPrincipal]::new($identity)
        Require ($member.IsInRole([Security.Principal.SecurityIdentifier]::new('S-1-5-32-545'))) 'Temporary token is not in Users'
        $proof.mediumIntegrity = $true
        Set-ProbeStage $proof $progressFile 'active-desktop'
        $proof.desktop = [F32Native]::ActiveDesktop()
        Require ($proof.desktop -ceq $config.desktop -and $proof.session -eq $config.session) 'Client desktop or session differs from controller'

        Set-ProbeStage $proof $progressFile 'known-folders'
        $profilePath = LocalPath ([F32Native]::Folder('5E6C858F-0E22-4760-9AFE-EA3317B67173', 0))
        Require (IsBelow $profilePath $config.profilesRoot) 'Foreign profile root'
        $documents = Resolve-ProfileFolder 'FDD39AD0-238F-46AF-ADB4-6C85480369C7' $profilePath
        $local = Resolve-ProfileFolder 'F1B32785-6FBA-4FCF-9D55-7B8E7F157091' $profilePath
        $roaming = Resolve-ProfileFolder '3EB685DB-65F9-4CF6-A03A-E3EF65729F3D' $profilePath
        Require ((LocalPath $env:USERPROFILE) -ieq $profilePath -and
            (LocalPath $env:LOCALAPPDATA) -ieq $local -and (LocalPath $env:APPDATA) -ieq $roaming) 'Profile environment does not match Known Folders'
        $marker = 'Software\F32Preflight-' + (Split-Path $root -Leaf)
        $proof.hkcuRoot = "HKEY_USERS\$($config.sid)"
        $key = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey($marker)
        try { $key.SetValue('Owner', $config.sid) } finally { $key.Dispose() }
        $mapped = [Microsoft.Win32.Registry]::Users.OpenSubKey("$($config.sid)\$marker")
        Require ($null -ne $mapped) 'HKCU is not mapped to the expected SID'
        try { Require ($mapped.GetValue('Owner') -ceq $config.sid) 'HKCU marker mismatch' } finally { $mapped.Dispose() }
        $proof.knownFolders = [ordered]@{ profile = $profilePath; documents = $documents; localAppData = $local; roamingAppData = $roaming }
        Set-ProbeStage $proof $progressFile 'own-window-create'
        Add-Type -AssemblyName System.Windows.Forms
        $form = [Windows.Forms.Form]::new()
        try {
            $form.Text = 'F32 desktop probe'
            $form.StartPosition = [Windows.Forms.FormStartPosition]::CenterScreen
            $form.Show()
            [Windows.Forms.Application]::DoEvents()
            $window = $form.Handle
            Set-ProbeStage $proof $progressFile 'own-window-visible'
            Require ([F32Native]::IsOwnVisibleWindow($window) -and [F32Native]::ActiveDesktop() -ceq $config.desktop) 'Probe window is not visible on the verified active desktop or has a different owner'
            Set-ProbeStage $proof $progressFile 'own-window-close'
            $form.Close()
            [Windows.Forms.Application]::DoEvents()
            Require (![F32Native]::IsWindow($window)) 'Probe window is still open'
        } finally { $form.Dispose() }
        $proof.ownWindowClosed = $true
        Require ($config.share -cmatch '^\\\\localhost\\f32-[0-9a-f]{32}\$$') 'Unexpected temporary UNC'
        Require ($config.runKey -cmatch '^[0-9a-f]{32}$' -and $config.share -ceq ('\\localhost\f32-' + $config.runKey + '$')) 'Temporary share identity mismatch'
        $file = Join-Path $config.share 'control.txt'
        $expected = 'f32:' + $config.runKey + ':' + $config.writerSid
        if ($config.role -ceq 'A') {
            Set-ProbeStage $proof $progressFile 'smb-write'
            Require ($identity.User.Value -ceq $config.writerSid) 'Writer SID mismatch'
            $data = [Text.Encoding]::ASCII.GetBytes($expected)
            $stream = [IO.File]::Open($file, [IO.FileMode]::CreateNew, [IO.FileAccess]::Write, [IO.FileShare]::None)
            try { $stream.Write($data, 0, $data.Length); $stream.Flush($true) } finally { $stream.Dispose() }
        } else {
            Set-ProbeStage $proof $progressFile 'smb-read'
            Require ($config.role -ceq 'B' -and $identity.User.Value -cne $config.writerSid) 'Reader SID mismatch'
            Require ([IO.File]::ReadAllText($file) -ceq $expected) 'SMB control content differs'
        }
        $proof.smbRole = $config.role
        Set-ProbeStage $proof $progressFile 'probe-complete'
        $proof.ready = $true
    } catch {
        $proof.failure = Preflight-Failure $proof.stage $_
    } finally {
        $proof | ConvertTo-Json -Depth 5 | Set-Content -LiteralPath $out -Encoding UTF8
    }
    if (!$proof.ready) { exit 42 }
    exit 0
}

if ($Mode -eq 'Probe') { Invoke-Probe }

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
    $session = [Diagnostics.Process]::GetCurrentProcess().SessionId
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
        # The probe uses an interactive logon. The token still verifies effective Users membership.
        if ($account.SID.Value -notin $members -and 'S-1-5-11' -notin $members -and 'S-1-5-4' -notin $members) {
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
    $worker = Join-Path $inputDir 'worker.ps1'
    [IO.File]::WriteAllBytes($worker, [IO.File]::ReadAllBytes($PSCommandPath))
    $bootstrap = Join-Path $inputDir 'bootstrap.cmd'
    $bootstrapScript = @'
@echo off
> "%~2" echo cmd-entered
if errorlevel 1 exit /b 44
"%~3" -NoLogo -NoProfile -NonInteractive -STA -Command "[IO.File]::WriteAllText('%~4','pwsh-entered'); & '%~dp0worker.ps1' -Mode Probe -ClientConfig '%~1'"
exit /b %errorlevel%
'@
    [IO.File]::WriteAllText($bootstrap, ($bootstrapScript -replace '\r?\n', "`r`n") + "`r`n", [Text.Encoding]::ASCII)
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
    $programFiles = LocalPath ([Environment]::GetFolderPath([Environment+SpecialFolder]::ProgramFiles))
    $powershell = LocalPath ((Get-Command pwsh.exe -CommandType Application -ErrorAction Stop | Select-Object -First 1).Source)
    Require (IsBelow $powershell (Join-Path $programFiles 'PowerShell\7')) 'PowerShell 7 is outside the installed runner tool directory'
    $summary.workerShellVersion = [Diagnostics.FileVersionInfo]::GetVersionInfo($powershell).ProductVersion
    $cmd = LocalPath (Join-Path ([Environment]::SystemDirectory) 'cmd.exe')
    $verifiedFolders = @{}
    foreach ($client in $created) {
        $result = [ordered]@{ client = $client.label; ready = $false }
        $checkpoint = 'worker-files'
        try {
            $output = Join-Path $root $client.sid
            Private-Directory $output -Writers @($client.sid)
            $configPath = Join-Path $inputDir "$($client.sid).json"
            $bootstrapReceipt = Join-Path $output 'bootstrap.txt'
            $shellReceipt = Join-Path $output 'shell.txt'
            [ordered]@{ sid = $client.sid; role = $client.label; profilesRoot = $profilesRoot
                desktop = $summary.desktop; session = $session; runKey = $runKey; share = $unc; writerSid = $sids[0] } |
                ConvertTo-Json -Compress | Set-Content -LiteralPath $configPath -Encoding UTF8
            foreach ($path in @($cmd, $bootstrap, $configPath, $bootstrapReceipt, $powershell, $shellReceipt)) {
                Require ($path -match '^[A-Za-z0-9 ._:\\-]+$') 'Unexpected character in bootstrap path'
            }
            $arguments = '"' + $cmd + '" /d /s /c ""' + $bootstrap + '" "' + $configPath +
                '" "' + $bootstrapReceipt + '" "' + $powershell + '" "' + $shellReceipt + '""'
            $checkpoint = 'worker-launch'
            Require ($arguments.Length -lt 1024) 'Worker command exceeds the Win32 limit'
            $run = [F32Native]::RunProbe($client.name, $client.sid, $client.password, $cmd, $arguments, $inputDir)
            $result.pid = $run.Pid
            $result.owner = $run.Owner
            $result.exitCode = $run.ExitCode
            $checkpoint = 'worker-exit'
            $result.bootstrapStarted = (Test-Path -LiteralPath $bootstrapReceipt -PathType Leaf) -and
                ([IO.File]::ReadAllText((LocalPath $bootstrapReceipt)).Trim() -ceq 'cmd-entered')
            $result.shellStarted = (Test-Path -LiteralPath $shellReceipt -PathType Leaf) -and
                ([IO.File]::ReadAllText((LocalPath $shellReceipt)) -ceq 'pwsh-entered')
            $progressFile = Join-Path $output 'stage.txt'
            if (Test-Path -LiteralPath $progressFile -PathType Leaf) {
                $phase = [IO.File]::ReadAllText((LocalPath $progressFile))
                if ($phase -cmatch '^(initializing-native|identity|active-desktop|known-folders|own-window-(create|visible|close)|smb-(write|read)|probe-complete)$') {
                    $result.lastStage = $phase
                }
            }
            Require ($result.exitCode -ne -1) 'Temporary client timed out'
            $checkpoint = 'worker-receipt'
            $receipt = LocalPath (Join-Path $output 'probe.json')
            $probe = Get-Content -LiteralPath $receipt -Raw | ConvertFrom-Json
            $result.stage = $probe.stage
            foreach ($field in @('mediumIntegrity','ownWindowClosed','smbRole','failure')) {
                if ($probe.PSObject.Properties[$field]) { $result[$field] = $probe.$field }
            }
            $checkpoint = 'worker-identity'
            Require ($probe.sid -ceq $client.sid) 'Unexpected proof SID'
            $result.sid = $probe.sid
            if ($probe.PSObject.Properties['knownFolders']) {
                $checkpoint = 'worker-profile'
                $registered = Get-CimInstance Win32_UserProfile -Filter "SID='$($client.sid)'"
                Require ($registered -and !$registered.Special -and $registered.SID -ceq $client.sid -and
                    (LocalPath $registered.LocalPath) -ieq $probe.knownFolders.profile) 'Probe profile does not match the registered SID'
                $verifiedFolders[$client.sid] = $probe.knownFolders
                $result.profileVerified = $true
            }
            $checkpoint = 'worker-outcome'
            Require ($result.exitCode -eq 0 -and $result.bootstrapStarted -and $result.shellStarted -and
                $probe.ready -and $probe.stage -ceq 'probe-complete' -and
                $probe.session -eq $session -and $probe.desktop -ceq $summary.desktop -and
                $probe.mediumIntegrity -and $probe.ownWindowClosed -and $probe.smbRole -ceq $client.label) 'Temporary client did not complete its probe'
            $result.ready = $true
        } catch { $result.controllerFailure = Preflight-Failure $checkpoint $_ }
        $summary.probes += $result
    }
    Require ($summary.probes.Count -eq 2 -and $summary.probes[0].ready -and $summary.probes[1].ready) 'Both temporary clients must succeed'
    $summary.stage = 'cross-client-evidence'
    foreach ($folder in @('profile','documents','localAppData','roamingAppData')) {
        Require ($verifiedFolders[$sids[0]].$folder -ine $verifiedFolders[$sids[1]].$folder) 'Known Folder overlaps between clients'
    }
    $control = LocalPath (Join-Path $shareDirectory 'control.txt')
    $owner = (Get-Acl -LiteralPath $control).GetOwner([Security.Principal.SecurityIdentifier]).Value
    Require ($owner -ceq $sids[0] -and [IO.File]::ReadAllText($control) -ceq ('f32:' + $runKey + ':' + $sids[0])) 'Control owner or contents differ'
    $summary.smb.writerOwnerVerified = $true
    $summary.smb.readerVerified = $true
    $summary.smb.controlSha256 = (Get-FileHash -LiteralPath $control -Algorithm SHA256).Hash.ToLowerInvariant()
    $complete = $true
} catch {
    $checkpoint = if ($summary.checkpoint) { $summary.checkpoint } else { $summary.stage }
    $summary.failure = Preflight-Failure $checkpoint $_
} finally {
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
