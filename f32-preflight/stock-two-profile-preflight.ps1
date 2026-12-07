[CmdletBinding()]
param(
    [ValidateSet('Controller', 'DesktopProbe', 'Client', 'MatrixClient')][string]$Mode = 'Controller',
    [long]$SourceRun,
    [long]$SourceJob,
    [long]$ArtifactId,
    [string]$BuildCommit,
    [string]$ArchiveSha256,
    [string]$SetupSha256,
    [string]$ClientConfig
)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'

$Repo = 'v2029944-ui/HTML-test'
$Head = '4fd48a9a8cb7ab4a66efc2d7f572bddad7c5ebeb'
$Base = '7dc23c6896ecbe3fdd5d9c525712ab3188ae9f5c'
$Tree = '5d04efe4f0db1b826e2a89a63086da6926e40374'
$Workflow = 420138938
$ArtifactName = 'Tauri-Windows-experimental'
$Branch = 'test/f32-stock-matrix-account-marker'
$ExeName = 'analiz-rabot-tauri.exe'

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
    }
    $failure
}
function Hash([string]$Path) { (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash.ToLowerInvariant() }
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
function Wait-Observed([scriptblock]$Probe, [string]$Label, [int]$Seconds = 18) {
    $timer = [Diagnostics.Stopwatch]::StartNew()
    while ($timer.Elapsed.TotalSeconds -lt $Seconds) {
        $value = & $Probe
        if ($value) { return $value }
        Start-Sleep -Milliseconds 175
    }
    throw "Required observation unavailable: $Label"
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

    [DllImport("advapi32.dll", EntryPoint="CreateProcessWithLogonW", CharSet=CharSet.Unicode, SetLastError=true)]
    static extern bool Start(string name, string domain, IntPtr password, int logonFlags,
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
    [DllImport("user32.dll")] public static extern IntPtr GetWindow(IntPtr window, uint relation);
    [DllImport("user32.dll")] public static extern bool IsWindow(IntPtr window);
    [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr window);
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr window, out uint pid);

    static Exception LastError() { return new Win32Exception(Marshal.GetLastWin32Error()); }
    static Child LaunchClient(string name, SecureString secret, string exe, string command, string cwd) {
        var info = new Startup();
        info.size = Marshal.SizeOf(typeof(Startup));
        info.desktop = @"WinSta0\Default";
        var pointer = Marshal.SecureStringToGlobalAllocUnicode(secret);
        try {
            Child child;
            // LOGON_WITH_PROFILE, CREATE_NO_WINDOW. Null env uses the target profile,
            // the explicit desktop must already be accessible to the target user.
            if (!Start(name, Environment.MachineName, pointer, 1, exe, new StringBuilder(command),
                    0x08000000, IntPtr.Zero, cwd, ref info, out child)) throw LastError();
            CloseHandle(child.thread);
            return child;
        } finally { Marshal.ZeroFreeGlobalAllocUnicode(pointer); }
    }
    public static int StartClient(string name, SecureString secret, string exe, string command, string cwd) {
        var child = LaunchClient(name, secret, exe, command, cwd);
        CloseHandle(child.process);
        return child.pid;
    }
    public static long RunDesktopProbe(string name, SecureString secret, string exe, string command, string cwd) {
        var child = LaunchClient(name, secret, exe, command, cwd);
        try {
            uint wait = WaitForSingleObject(child.process, 30000); // Preserve early exits even if the PID is gone.
            if (wait == 258) return -1;
            uint code;
            if (wait != 0 || !GetExitCodeProcess(child.process, out code)) throw LastError();
            return code;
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

function Invoke-OnlyButton($Root, [string]$Name) {
    $query = [Windows.Automation.PropertyCondition]::new(
        [Windows.Automation.AutomationElement]::NameProperty, $Name)
    $button = Wait-Observed {
        $items = @($Root.FindAll([Windows.Automation.TreeScope]::Descendants, $query) |
            Where-Object { $_.Current.ControlType -eq [Windows.Automation.ControlType]::Button -and
                $_.Current.IsEnabled -and !$_.Current.IsOffscreen })
        Require ($items.Count -le 1) 'Ambiguous UIA button'
        if ($items.Count -eq 1) { $items[0] }
    } $Name
    $button.GetCurrentPattern([Windows.Automation.InvokePattern]::Pattern).Invoke()
}
function Resolve-ProfileFolder([string]$Id, [string]$Profile) {
    # KF_FLAG_DONT_VERIFY returns the effective path even if the new user's
    # shell has not created the directory. Validate the location before writing.
    $path = [IO.Path]::GetFullPath([F32Native]::Folder($Id, 0x4000))
    Require (IsBelow $path $Profile) 'Known Folder escaped its temporary profile'
    if (!(Test-Path -LiteralPath $path)) {
        $null = LocalPath (Split-Path $path -Parent)
        $null = [IO.Directory]::CreateDirectory($path)
    }
    LocalPath $path
}
function Invoke-Client([switch]$DesktopOnly) {
    $cfgPath = LocalPath $ClientConfig
    $config = Get-Content -LiteralPath $cfgPath -Raw | ConvertFrom-Json
    $identity = [Security.Principal.WindowsIdentity]::GetCurrent()
    Require ($identity.Name -match '\\f32[0-9a-f]{16}$' -and $identity.User.Value -eq $config.sid) 'Unexpected client identity'
    Require ((Split-Path $cfgPath -Leaf) -ceq "$($config.sid).json") 'Client configuration does not match its SID'
    $root = Split-Path (Split-Path $cfgPath -Parent) -Parent
    Require ((Split-Path $root -Leaf) -match '^f32-preflight-[0-9a-f]{32}$' -and
        (Split-Path $root -Parent) -ieq $env:ProgramData) 'Unexpected client scratch root'
    $fileName = if ($DesktopOnly) { 'desktop-proof.json' } else { 'client-proof.json' }
    $out = Join-Path (Join-Path $root $config.sid) $fileName
    $proof = [ordered]@{ sid = $config.sid; stage = 'identity'; ready = $false }
    $app = $null
    $installer = $null
    try {
        Initialize-Native
        $proof.session = [Diagnostics.Process]::GetCurrentProcess().SessionId
        $clientToken = ([F32Native]::Inspect($PID))[0]
        Require ($clientToken -eq "$($config.sid)|S-1-16-8192" -and
            'S-1-5-32-544' -notin @($identity.Groups | ForEach-Object Value)) 'Client is not a standard medium-integrity user'
        Require (@(Get-ChildItem Env: | Where-Object Name -Match '^(WEBVIEW2_|ANALIZ_)').Count -eq 0) 'Diagnostic environment override present'
        $proof.stage = 'active-desktop'
        $proof.desktop = [F32Native]::ActiveDesktop()
        Require ($proof.desktop -ceq $config.desktop -and $proof.session -eq $config.session) 'Client desktop or session differs from controller'

        $proof.stage = 'known-folders'
        $profile = LocalPath ([F32Native]::Folder('5E6C858F-0E22-4760-9AFE-EA3317B67173', 0))
        Require (IsBelow $profile $config.profilesRoot) 'Foreign profile root'
        $documents = Resolve-ProfileFolder 'FDD39AD0-238F-46AF-ADB4-6C85480369C7' $profile
        $local = Resolve-ProfileFolder 'F1B32785-6FBA-4FCF-9D55-7B8E7F157091' $profile
        $roaming = Resolve-ProfileFolder '3EB685DB-65F9-4CF6-A03A-E3EF65729F3D' $profile
        Require ((LocalPath $env:USERPROFILE) -ieq $profile -and
            (LocalPath $env:LOCALAPPDATA) -ieq $local -and (LocalPath $env:APPDATA) -ieq $roaming) 'Profile environment does not match Known Folders'
        $marker = 'Software\F32Preflight-' + (Split-Path $root -Leaf)
        $proof.hkcuRoot = "HKEY_USERS\$($config.sid)"
        $key = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey($marker)
        try { $key.SetValue('Owner', $config.sid) } finally { $key.Dispose() }
        $mapped = [Microsoft.Win32.Registry]::Users.OpenSubKey("$($config.sid)\$marker")
        Require ($null -ne $mapped) 'HKCU is not mapped to the expected SID'
        try { Require ($mapped.GetValue('Owner') -ceq $config.sid) 'HKCU marker mismatch' } finally { $mapped.Dispose() }
        $proof.knownFolders = [ordered]@{ profile = $profile; documents = $documents; localAppData = $local; roamingAppData = $roaming }
        foreach ($path in @((Join-Path $documents 'Анализ работ'), (Join-Path $local 'local.analiz.rabot.tauri'),
                (Join-Path $roaming 'local.analiz.rabot.tauri'))) {
            Require (!(Test-Path -LiteralPath $path)) 'App data already exists in client profile'
        }

        if ($DesktopOnly) {
            $proof.stage = 'own-window-create'
            Add-Type -AssemblyName System.Windows.Forms
            $form = [Windows.Forms.Form]::new()
            try {
                $form.Text = 'F32 desktop probe'
                $form.Show()
                [Windows.Forms.Application]::DoEvents()
                $window = $form.Handle
                $proof.stage = 'own-window-visible'
                Require ([F32Native]::IsOwnVisibleWindow($window) -and [F32Native]::ActiveDesktop() -ceq $config.desktop) 'Probe window is not visible on the verified active desktop or has a different owner'
                $proof.stage = 'own-window-close'
                $form.Close()
                [Windows.Forms.Application]::DoEvents()
                Require (![F32Native]::IsWindow($window)) 'Probe window is still open'
            } finally { $form.Dispose() }
            $proof.stage = 'desktop-proved'
            $proof.ready = $true
            return
        }
        foreach ($folder in @('profile','documents','localAppData','roamingAppData')) {
            Require ($proof.knownFolders[$folder] -ieq $config.verifiedFolders.$folder) 'Client Known Folder changed after desktop probe'
        }

        $proof.stage = 'isolated-smb'
        Require ($config.share -match '^\\\\localhost\\f32-[0-9a-f]{32}\$$') 'Unexpected test SMB path'
        $smbMarker = Join-Path $config.share "$($config.sid).probe"
        Require (!(Test-Path -LiteralPath $smbMarker)) 'SMB marker already exists'
        [IO.File]::WriteAllText($smbMarker, $config.sid)
        try { Require ([IO.File]::ReadAllText($smbMarker) -ceq $config.sid) 'SMB round trip mismatch' }
        finally { Remove-Item -LiteralPath $smbMarker -Force }
        $proof.smbRoundTrip = $true

        $proof.stage = 'install'
        $setup = LocalPath (Join-Path (Join-Path $root 'input') 'setup.exe')
        Require ((Hash $setup) -ceq $config.setupHash) 'Installer digest differs in client profile'
        $install = Join-Path $local ('F32Candidate-' + (Split-Path $root -Leaf))
        Require (!(Test-Path -LiteralPath $install)) 'Installation destination already exists'
        $installer = Start-Process -FilePath $setup -ArgumentList ('/S /D=' + $install) -PassThru
        Require ($installer.WaitForExit(90000) -and $installer.ExitCode -eq 0) 'Current-user installer failed'
        $install = LocalPath $install
        $exe = LocalPath (Join-Path $install $ExeName)
        Require (IsBelow $install $local) 'Installation escaped the local user profile'
        $uninstall = Join-Path $install 'uninstall.exe'
        $registered = @(Get-ChildItem 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall' -ErrorAction SilentlyContinue |
            Where-Object {
                $location = $_.GetValue('InstallLocation', '')
                $command = [string]$_.GetValue('UninstallString', '')
                $location -ieq $install -or $command.Trim('"') -ieq $uninstall -or
                    $command.StartsWith(('"' + $uninstall + '" '), [StringComparison]::OrdinalIgnoreCase)
            })
        Require ($registered.Count -eq 1) 'No unique HKCU installation registration for this path'
        $proof.installPath = $install
        $proof.registrySubKey = $registered[0].PSChildName
        $proof.installerHash = $config.setupHash
        $proof.stage = 'same-token-uia'

        Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes, WindowsBase
        $app = Start-Process -FilePath $exe -WorkingDirectory $install -PassThru
        $proof.pid = $app.Id
        $image = [F32Native]::Inspect($app.Id)
        Require ($image[0] -ceq $clientToken -and $app.SessionId -eq $proof.session -and
            (LocalPath $image[1]) -ieq $exe) 'Running app image, token or session mismatch'
        $proof.image = $image[1]
        $proof.exeHash = Hash $image[1]
        $proof.integrity = 'S-1-16-8192'
        $document = [Windows.Automation.PropertyCondition]::new(
            [Windows.Automation.AutomationElement]::ControlTypeProperty, [Windows.Automation.ControlType]::Document)
        $window = Wait-Observed {
            $app.Refresh()
            if ($app.HasExited) { throw 'Application exited before WebView2 readiness' }
            if ($app.MainWindowHandle -eq [IntPtr]::Zero) { return }
            $entry = [Windows.Automation.AutomationElement]::FromHandle($app.MainWindowHandle)
            if ($entry.Current.ProcessId -eq $app.Id -and
                $entry.FindFirst([Windows.Automation.TreeScope]::Descendants, $document)) { $entry }
        } 'owned WebView2 document'
        Invoke-OnlyButton $window 'Импорт Excel'
        Invoke-OnlyButton $window 'Управление базами'
        $owner = $app.MainWindowHandle
        Invoke-OnlyButton $window 'Подключить общую папку'
        $dialog = Wait-Observed {
            $query = [Windows.Automation.PropertyCondition]::new(
                [Windows.Automation.AutomationElement]::NameProperty, 'Общая папка команды')
            $items = @([Windows.Automation.AutomationElement]::RootElement.FindAll(
                [Windows.Automation.TreeScope]::Children, $query) | Where-Object {
                    $_.Current.ProcessId -eq $app.Id -and !$_.Current.IsOffscreen -and
                    [F32Native]::GetWindow([IntPtr]$_.Current.NativeWindowHandle, 4) -eq $owner
                })
            Require ($items.Count -le 1) 'Ambiguous owned native folder chooser'
            if ($items.Count -eq 1) { $items[0] }
        } 'owned native folder chooser'
        $hwnd = [IntPtr]$dialog.Current.NativeWindowHandle
        $query = [Windows.Automation.PropertyCondition]::new(
            [Windows.Automation.AutomationElement]::AutomationIdProperty, '2')
        $cancel = Wait-Observed {
            $items = @($dialog.FindAll([Windows.Automation.TreeScope]::Descendants, $query) |
                Where-Object { $_.Current.ControlType -eq [Windows.Automation.ControlType]::Button -and
                    $_.Current.IsEnabled -and !$_.Current.IsOffscreen })
            Require ($items.Count -le 1) 'Ambiguous native Cancel'
            if ($items.Count -eq 1) { $items[0] }
        } 'Cancel'
        $cancel.GetCurrentPattern([Windows.Automation.InvokePattern]::Pattern).Invoke()
        $null = Wait-Observed {
            try { [Windows.Automation.AutomationElement]::FromHandle($hwnd).Current.IsOffscreen }
            catch [Windows.Automation.ElementNotAvailableException] { $true }
            catch [ArgumentException] { $true }
        } 'closed native dialog'
        $proof.nativeDialogOpenedAndCancelled = $true
        $proof.ready = $true
    } catch {
        $proof.failure = Preflight-Failure $proof.stage $_
    } finally {
        try {
            if ($app -and !$app.HasExited) {
                if (!$app.CloseMainWindow() -or !$app.WaitForExit(8000)) {
                    $null = [F32Native]::StopIfOwned($app.Id, $config.sid)
                }
            }
            if ($installer -and !$installer.HasExited) {
                $null = [F32Native]::StopIfOwned($installer.Id, $config.sid)
            }
        } catch { $proof.ready = $false; $proof.failureType = 'ClientCleanup' }
        $proof | ConvertTo-Json -Depth 5 | Set-Content -LiteralPath $out -Encoding UTF8
    }
    if (!$proof.ready) { exit 42 }
    exit 0
}

if ($Mode -eq 'DesktopProbe') { Invoke-Client -DesktopOnly; exit 0 }
if ($Mode -eq 'Client') { Invoke-Client }
if ($Mode -eq 'MatrixClient') {
    . (Join-Path $PSScriptRoot 'stock-matrix-uia.ps1')
    Invoke-MatrixClient
}

function Api([string]$Path) {
    Invoke-RestMethod -Uri "https://api.github.com/repos/$Repo/$Path" -Headers @{
        Authorization = 'Bearer ' + $env:GH_TOKEN
        'X-GitHub-Api-Version' = '2022-11-28'
        Accept = 'application/vnd.github+json'
    } -TimeoutSec 25
}

function Assert-Artifact {
    $summary.checkpoint = 'artifact-pins'
    Require ($SourceRun -gt 0 -and $SourceJob -gt 0 -and $ArtifactId -gt 0 -and
        $BuildCommit -cmatch '^[0-9a-f]{40}$' -and $ArchiveSha256 -cmatch '^[0-9a-f]{64}$' -and
        $SetupSha256 -cmatch '^[0-9a-f]{64}$' -and !!$env:GH_TOKEN) 'Incomplete artifact pins'
    $summary.checkpoint = 'source-draft'
    $source = Invoke-RestMethod -Uri "https://api.github.com/repos/$Repo/pulls/465" -Headers @{
        'X-GitHub-Api-Version' = '2022-11-28'
        Accept = 'application/vnd.github+json'
    } -TimeoutSec 25
    Require ($source.number -eq 465 -and $source.head.repo.full_name -ceq $Repo -and
        $source.head.sha -ceq $Head -and $source.base.sha -ceq $Base -and
        $source.state -ceq 'open' -and $source.draft) 'Source Draft identity changed'
    $summary.checkpoint = 'source-run'
    $r = Api "actions/runs/$SourceRun"
    Require ($r.id -eq $SourceRun -and $r.repository.full_name -ceq $Repo -and $r.head_repository.full_name -ceq $Repo -and
        $r.head_sha -ceq $Head -and $r.workflow_id -eq $Workflow -and
        $r.path -ceq '.github/workflows/tauri-windows.yml' -and
        $r.event -ceq 'pull_request' -and $r.run_attempt -eq 1 -and $r.conclusion -ceq 'success') 'Source run identity or result mismatch'
    $summary.checkpoint = 'source-job'
    $job = Api "actions/jobs/$SourceJob"
    Require ($job.id -eq $SourceJob -and $job.run_id -eq $SourceRun -and $job.name -ceq 'verify-and-build' -and
        $job.run_attempt -eq 1 -and $job.head_sha -ceq $Head -and $job.conclusion -ceq 'success') 'Source build job identity or result mismatch'
    $summary.checkpoint = 'checkout-tree'
    $checkout = Api "git/commits/$BuildCommit"
    $parents = @($checkout.parents | ForEach-Object sha)
    Require ($checkout.sha -ceq $BuildCommit -and $checkout.tree.sha -ceq $Tree -and
        $parents.Count -eq 2 -and $parents[0] -ceq $Base -and $parents[1] -ceq $Head) 'Build checkout tree or parents mismatch'
    $summary.checkpoint = 'checkout-log'
    $log = & gh run view $SourceRun --repo $Repo --job $SourceJob --log 2>$null
    Require ($LASTEXITCODE -eq 0) 'Source checkout log unavailable'
    $pattern = '(?m)^verify-and-build\tCheckout\t[^\r\n]*[ ]log -1 --format=%H[ ]*\r?\n' +
        'verify-and-build\tCheckout\t[^\r\n]*\b' + $BuildCommit + '[ ]*\r?$'
    Require ((($log -join [Environment]::NewLine) -replace '\x1b\[[0-9;]*[A-Za-z]', '') -cmatch $pattern) 'Cannot prove exact checkout from source job log'
    $summary.checkpoint = 'artifact-metadata'
    $artifact = Api "actions/artifacts/$ArtifactId"
    Require ($artifact.id -eq $ArtifactId -and $artifact.name -ceq $ArtifactName -and !$artifact.expired -and
        $artifact.workflow_run.id -eq $SourceRun -and $artifact.workflow_run.head_sha -ceq $Head -and
        $artifact.size_in_bytes -eq 8436798 -and
        $artifact.digest -ceq "sha256:$ArchiveSha256") 'Artifact identity, expiration or archive digest mismatch'
}

function Save-Installer([string]$Destination) {
    $summary.checkpoint = 'artifact-redirect'
    $summary.artifactHttp = [ordered]@{ redirectStatus = $null; downloadStatus = $null }
    Add-Type -AssemblyName System.Net.Http, System.IO.Compression.FileSystem
    $handler = New-Object Net.Http.HttpClientHandler
    $handler.AllowAutoRedirect = $false
    $handler.UseCookies = $false
    $http = [Net.Http.HttpClient]::new($handler)
    $http.Timeout = [TimeSpan]::FromSeconds(100)
    $http.MaxResponseContentBufferSize = 8436798
    $http.DefaultRequestHeaders.UserAgent.ParseAdd('Analiz-F32-Stock-Preflight/1.0')
    $request = [Net.Http.HttpRequestMessage]::new([Net.Http.HttpMethod]::Get,
        "https://api.github.com/repos/$Repo/actions/artifacts/$ArtifactId/zip")
    $request.Headers.Authorization = [Net.Http.Headers.AuthenticationHeaderValue]::new('Bearer', $env:GH_TOKEN)
    $request.Headers.Accept.ParseAdd('application/vnd.github+json')
    $request.Headers.Add('X-GitHub-Api-Version', '2022-11-28')
    try {
        $redirect = $http.SendAsync($request).GetAwaiter().GetResult()
        try {
            $summary.artifactHttp.redirectStatus = [int]$redirect.StatusCode
            $url = $redirect.Headers.Location
            Require ([int]$redirect.StatusCode -eq 302 -and $null -ne $url -and $url.IsAbsoluteUri -and
                $url.Scheme -ceq 'https' -and $url.IsDefaultPort -and !$url.UserInfo -and
                $url.Host -imatch '\.(blob\.core\.windows\.net|actions\.githubusercontent\.com|actions\.github\.com)$') 'Artifact storage redirect failed validation'
            $summary.checkpoint = 'artifact-download'
            # The bearer token belongs to the API request only. The storage URL
            # is used with the client's unauthenticated default headers.
            $response = $http.GetAsync($url).GetAwaiter().GetResult()
            try {
                $summary.artifactHttp.downloadStatus = [int]$response.StatusCode
                Require ([int]$response.StatusCode -eq 200) 'Artifact storage download failed'
                $bytes = $response.Content.ReadAsByteArrayAsync().GetAwaiter().GetResult()
            } finally { $response.Dispose() }
        } finally { $redirect.Dispose() }
    } finally { $request.Dispose(); $http.Dispose() }
    $summary.checkpoint = 'archive-hash'
    $zipPath = Join-Path $Destination 'source.zip'
    [IO.File]::WriteAllBytes($zipPath, $bytes)
    Require ($bytes.Length -eq 8436798 -and (Hash $zipPath) -ceq $ArchiveSha256) 'Downloaded archive size or SHA-256 mismatch'
    $summary.checkpoint = 'archive-entry'
    $zip = [IO.Compression.ZipFile]::OpenRead($zipPath)
    try {
        Require ($zip.Entries.Count -eq 1 -and $zip.Entries[0].FullName -ceq 'setup.exe' -and
            $zip.Entries[0].Length -eq 8461360) 'Unexpected artifact archive entries or installer size'
        [IO.Compression.ZipFileExtensions]::ExtractToFile($zip.Entries[0], (Join-Path $Destination 'setup.exe'))
    } finally { $zip.Dispose() }
    $summary.checkpoint = 'installer-hash'
    Require ((Hash (Join-Path $Destination 'setup.exe')) -ceq $SetupSha256) 'Downloaded NSIS SHA-256 mismatch'
    Remove-Item -LiteralPath $zipPath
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

$summary = [ordered]@{
    status = 'BLOCKED'; stage = 'runner'; preflightComplete = $false
    checkpoint = $null
    matrix = 'BLOCKED_STOCK_MATRIX_AUTOMATION_UNVERIFIED'
    head = $Head; sourceRun = $SourceRun; sourceJob = $SourceJob; artifactId = $ArtifactId
    buildCommit = $BuildCommit; archiveSha256 = $ArchiveSha256; setupSha256 = $SetupSha256
}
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
        $event.action -ceq 'opened' -and $pr.draft -and $pr.base.ref -ceq 'main' -and $pr.base.sha -ceq $Base -and
        $pr.head.ref -ceq $Branch -and $pr.head.repo.id -eq $event.repository.id -and
        $pr.base.repo.id -eq $event.repository.id -and $env:GITHUB_REF -ceq "refs/pull/$($pr.number)/merge" -and
        $pr.head.sha -cmatch '^[0-9a-f]{40}$') 'Unexpected Draft PR payload'
    $checkedOut = & git rev-parse HEAD
    Require ($LASTEXITCODE -eq 0 -and $checkedOut -ceq $pr.head.sha) 'Preflight checkout is not the event head'
    $proofPath = Join-Path (LocalPath $env:RUNNER_TEMP) "f32-proof-$($env:GITHUB_RUN_ID)-1.json"
    Require (!(Test-Path -LiteralPath $proofPath)) 'Proof path already exists'

    $summary.stage = 'provenance'
    Assert-Artifact

    $summary.stage = 'scratch-root'
    $summary.checkpoint = 'programdata-item'
    $runKey = [guid]::NewGuid().ToString('N')
    $candidateRoot = Join-Path (LocalPath $env:ProgramData) "f32-preflight-$runKey"
    $summary.checkpoint = 'scratch-create'
    Require (!(Test-Path -LiteralPath $candidateRoot)) 'Scratch path exists'
    Private-Directory $candidateRoot
    $root = $candidateRoot
    $summary.checkpoint = 'hidden-and-junction-fixture'
    & (Join-Path $PSScriptRoot 'test-stock-local-path.ps1') -FixtureParent $root
    $summary.pathFixture = 'passed'
    $summary.checkpoint = 'scratch-download-directory'
    $download = Join-Path $root 'download'
    Private-Directory $download
    $summary.stage = 'installer-verification'
    Save-Installer $download
    $summary.checkpoint = 'remove-download-credential'
    Remove-Item Env:GH_TOKEN

    $summary.stage = 'desktop'
    $summary.checkpoint = $null
    $current = [Security.Principal.WindowsIdentity]::GetCurrent()
    $principal = [Security.Principal.WindowsPrincipal]::new($current)
    Require ($current.User.Value -cne 'S-1-5-18' -and
        $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) 'Runner has no supported elevated controller'
    Initialize-Native
    $summary.desktop = [F32Native]::ActiveDesktop()
    $session = [Diagnostics.Process]::GetCurrentProcess().SessionId
    $profileRegistry = Get-ItemProperty 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion\ProfileList'
    $profilesRoot = LocalPath ([Environment]::ExpandEnvironmentVariables($profileRegistry.ProfilesDirectory))

    $summary.stage = 'accounts'
    $usersGroup = [Security.Principal.SecurityIdentifier]::new('S-1-5-32-545')
    foreach ($label in @('A','B')) {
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
        if ($account.SID.Value -notin @(Get-LocalGroupMember -SID $usersGroup | ForEach-Object { $_.SID.Value })) {
            Add-LocalGroupMember -SID $usersGroup -Member $account.SID
        }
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
    foreach ($name in @('stock-matrix-uia.ps1','stock-matrix-observer.py','observe_recovery.py')) {
        [IO.File]::WriteAllBytes((Join-Path $inputDir $name),
            [IO.File]::ReadAllBytes((LocalPath (Join-Path $PSScriptRoot $name))))
    }

    $summary.stage = 'client-desktop-probe'
    $summary.desktopProbes = @()
    $powershell = Join-Path $PSHOME 'powershell.exe'
    $verifiedFolders = @{}
    foreach ($client in $created) {
        $result = [ordered]@{ client = $client.label; ready = $false }
        $output = Join-Path $root $client.sid
        Private-Directory $output -Writers @($client.sid)
        $configPath = Join-Path $inputDir "$($client.sid).json"
        $expected = [ordered]@{ sid = $client.sid; profilesRoot = $profilesRoot; desktop = $summary.desktop; session = $session }
        $expected | ConvertTo-Json -Compress | Set-Content -LiteralPath $configPath -Encoding UTF8
        $arguments = '"' + $powershell + '" -NoLogo -NoProfile -NonInteractive -STA -File "' +
            $worker + '" -Mode DesktopProbe -ClientConfig "' + $configPath + '"'
        $checkpoint = 'desktop-client-launch'
        try {
            $result.exitCode = [F32Native]::RunDesktopProbe($client.name, $client.password, $powershell, $arguments, $inputDir)
            $checkpoint = 'desktop-client-exit'
            Require ($result.exitCode -ne -1) 'Temporary desktop probe timed out'
            $receipt = LocalPath (Join-Path $output 'desktop-proof.json')
            $probe = Get-Content -LiteralPath $receipt -Raw | ConvertFrom-Json
            if ($probe.PSObject.Properties['failure']) { $result.workerFailure = $probe.failure }
            $checkpoint = 'desktop-client-witness'
            Require ($result.exitCode -eq 0 -and $probe.ready -and $probe.stage -ceq 'desktop-proved' -and
                $probe.sid -ceq $client.sid -and $probe.session -eq $session -and
                $probe.desktop -ceq $summary.desktop) 'Temporary client did not prove its desktop or own window'
            $checkpoint = 'desktop-client-profile'
            $profileWitness = Get-CimInstance Win32_UserProfile -Filter "SID='$($client.sid)'"
            Require ($profileWitness -and !$profileWitness.Special -and $profileWitness.SID -ceq $client.sid -and
                (LocalPath $profileWitness.LocalPath) -ieq $probe.knownFolders.profile) 'Probe profile does not match the registered SID'
            $verifiedFolders[$client.sid] = $probe.knownFolders
            $result.ready = $true
        } catch { $result.failure = Preflight-Failure $checkpoint $_ }
        $summary.desktopProbes += $result
    }
    Require ($summary.desktopProbes.Count -eq 2 -and $summary.desktopProbes[0].ready -and
        $summary.desktopProbes[1].ready) 'Both desktop probes must succeed before installation'
    foreach ($folder in @('profile','documents','localAppData','roamingAppData')) {
        Require ($verifiedFolders[$sids[0]].$folder -ine $verifiedFolders[$sids[1]].$folder) 'Probe Known Folder overlaps between clients'
    }
    [IO.File]::WriteAllBytes((Join-Path $inputDir 'setup.exe'), [IO.File]::ReadAllBytes((Join-Path $download 'setup.exe')))

    $summary.stage = 'smb-acl'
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

    $summary.stage = 'clients'
    foreach ($client in $created) {
        $clientConfigPath = Join-Path $inputDir "$($client.sid).json"
        [ordered]@{ sid = $client.sid; profilesRoot = $profilesRoot; share = $unc; setupHash = $SetupSha256
            desktop = $summary.desktop; session = $session; verifiedFolders = $verifiedFolders[$client.sid] } |
            ConvertTo-Json -Depth 4 -Compress | Set-Content -LiteralPath $clientConfigPath -Encoding UTF8
        $arguments = '"' + $powershell + '" -NoLogo -NoProfile -NonInteractive -STA -File "' +
            $worker + '" -Mode Client -ClientConfig "' + $clientConfigPath + '"'
        $client.pid = [F32Native]::StartClient($client.name, $client.password, $powershell, $arguments, $inputDir)
        # The guarded controller retains only SecureStrings in memory until
        # matrix phases have relaunched the same two profiles. Finally disposes.
    }
    $clientProofs = foreach ($client in $created) {
        $clientProof = Join-Path (Join-Path $root $client.sid) 'client-proof.json'
        try { $process = Get-Process -Id $client.pid -ErrorAction Stop }
        catch { $process = $null }
        $exited = $true
        if ($process) {
            try { $exited = $process.WaitForExit(150000) }
            finally { $process.Dispose() }
        }
        if ($exited -and (Test-Path -LiteralPath $clientProof -PathType Leaf)) {
            Get-Content -LiteralPath (LocalPath $clientProof) -Raw | ConvertFrom-Json
        } else {
            [pscustomobject]@{ sid = $client.sid; ready = $false; stage = 'client-proof-unavailable' }
        }
    }
    $summary.clients = $clientProofs
    Require (@($clientProofs).Count -eq 2 -and $clientProofs[0].ready -and $clientProofs[1].ready) 'A same-user client probe is incomplete'
    $a, $b = $clientProofs
    Require ($a.sid -ceq $sids[0] -and $b.sid -ceq $sids[1] -and $a.session -eq $session -and $b.session -eq $session -and
        $a.pid -ne $b.pid -and $a.desktop -ceq $summary.desktop -and $b.desktop -ceq $summary.desktop -and
        $a.hkcuRoot -cne $b.hkcuRoot -and $a.installPath -ine $b.installPath -and $a.image -ine $b.image -and
        $a.exeHash -cmatch '^[0-9a-f]{64}$' -and $a.exeHash -ceq $b.exeHash -and
        $a.installerHash -ceq $SetupSha256 -and $b.installerHash -ceq $SetupSha256 -and
        $a.smbRoundTrip -and $b.smbRoundTrip -and $a.nativeDialogOpenedAndCancelled -and $b.nativeDialogOpenedAndCancelled) 'Two-client identity or binary evidence mismatch'
    foreach ($folder in @('profile','documents','localAppData','roamingAppData')) {
        Require ($a.knownFolders.$folder -ine $b.knownFolders.$folder) 'Known Folder overlaps between clients'
    }
    $summary.preflightComplete = $true
    . (Join-Path $inputDir 'stock-matrix-uia.ps1')
    Invoke-MatrixController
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
                $profile = Get-CimInstance Win32_UserProfile -Filter "SID='$($client.sid)'"
                if ($owned.Count -eq 0 -and (!$profile -or !$profile.Loaded)) { break }
                Start-Sleep -Milliseconds 400
            } while ($max.Elapsed.TotalSeconds -lt 20)
            Require ($owned.Count -eq 0 -and (!$profile -or !$profile.Loaded)) 'Temporary process or profile remained loaded'
            if ($profile) {
                Require (!$profile.Special -and $profile.SID -ceq $client.sid -and
                    (IsBelow (LocalPath $profile.LocalPath) $profilesRoot)) 'Profile is not safe to remove'
                Remove-CimInstance -InputObject $profile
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
    if ($cleanup.Count) { $summary.preflightComplete = $false; $summary.stage = 'cleanup-incomplete' }
    if ($proofPath -and $summary.preflightComplete -and !$summary.Contains('failure') -and
        $summary.Contains('pathFixture') -and $summary.pathFixture -ceq 'passed' -and
        $summary.matrix -is [System.Collections.IDictionary] -and $summary.matrix.status -ceq 'OBSERVED_SHARED_SUBSET') {
        $summary.status = 'OBSERVED_SHARED_SUBSET'
    }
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
    $matrixNote = if ($summary.matrix -is [System.Collections.IDictionary]) {
        '; shared=' + $summary.matrix.status + '; checkpoint=' + $summary.matrix.checkpoint
    } else { '' }
    $failureNote = if ($summary.Contains('failure')) {
        '; checkpoint=' + $summary.failure.checkpoint + '; type=' + $summary.failure.type + '; hresult=' + $summary.failure.hresult
    } else { '' }
    Write-Output ($summary.status + ': ' + $summary.stage + ' (preflightComplete=' + $summary.preflightComplete + $matrixNote + $failureNote + ')')
}
if ($summary.status -ceq 'OBSERVED_SHARED_SUBSET') { exit 0 }
exit 42
