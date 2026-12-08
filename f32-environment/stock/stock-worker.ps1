[CmdletBinding()]
param([Parameter(Mandatory)][string]$ClientConfig)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

function Require([bool]$Condition, [string]$Reason) {
    if (!$Condition) {
        $failure = [InvalidOperationException]::new($Reason)
        $failure.Data['F32Requirement'] = $Reason
        throw $failure
    }
}
function LocalPath([string]$Path) {
    $full = [IO.Path]::GetFullPath($Path)
    Require ($full -match '^[A-Za-z]:\\') 'Expected a local absolute path'
    $cursor = Get-Item -LiteralPath $full -Force
    while ($null -ne $cursor) {
        Require (!(($cursor.Attributes -band [IO.FileAttributes]::ReparsePoint))) 'Reparse point in a stock test path'
        if ($cursor -is [IO.FileInfo]) { $cursor = $cursor.Directory }
        else { $cursor = $cursor.Parent }
    }
    $full
}
function IsBelow([string]$Path, [string]$Root) {
    $Path.StartsWith($Root.TrimEnd('\') + '\', [StringComparison]::OrdinalIgnoreCase)
}
function Hash([string]$Path) { (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash.ToLowerInvariant() }
function Wait-Observed([scriptblock]$Probe, [string]$Label, [int]$Seconds = 18) {
    $timer = [Diagnostics.Stopwatch]::StartNew()
    while ($timer.Elapsed.TotalSeconds -lt $Seconds) {
        $value = & $Probe
        if ($value) { return $value }
        Start-Sleep -Milliseconds 175
    }
    Require $false "Required observation unavailable: $Label"
}
function Initialize-Native {
    if (!('F32Native' -as [type])) { Add-Type -Path (LocalPath (Join-Path $PSScriptRoot 'native.cs')) }
}

function Owned-Processes([string]$Name, [string]$Sid, [string]$Image = '') {
    foreach ($process in @(Get-Process -Name $Name -ErrorAction SilentlyContinue)) {
        try {
            $actual = [F32Native]::Inspect($process.Id)
            if ($actual[0].StartsWith($Sid + '|', [StringComparison]::Ordinal) -and
                (!$Image -or $actual[1] -ieq $Image)) { $process; continue }
        } catch {
            $cause = $_.Exception.InnerException
            if ($cause -isnot [ComponentModel.Win32Exception] -or $cause.NativeErrorCode -notin @(5, 87)) {
                $process.Dispose()
                throw
            }
        }
        $process.Dispose()
    }
}

function Read-BrowserDiagnostics([string]$Path) {
    if (!(Test-Path -LiteralPath $Path -PathType Leaf)) { return }
    $rules = [ordered]@{
        processSingleton='ProcessSingleton|process singleton|singleton lock';
        accessDenied='access is denied|access denied|0x80070005';
        win32k='win32k|failed to create desktop|failed to open window station';
        sandbox='sandbox|AppContainer';
        profileLock='profile.*lock|user data.*in use|user data.*already';
        globalObjects='Global\\|CreateFileMapping|CreateMutex|named object';
        fileMissing='not found|could not find';
        runtimeCrash='fatal|crash';
        invalidWindow='invalid window handle|SetParent failed'
    }
    $lines = @(Get-Content -LiteralPath (LocalPath $Path) -Tail 160)
    $markers = @($rules.Keys | Where-Object { $lines -match $rules[$_] })
    $singleton = @(foreach ($line in ($lines -match $rules.processSingleton)) {
        $source = [regex]::Match($line, '(?i)\b([a-z0-9_]{1,60}\.(?:cc|cpp)(?:\(\d{1,5}\)|:\d{1,5}))\]').Groups[1].Value
        $errorCode = [regex]::Match($line, '(?i)(?:error(?: code)?[: =]+(\d{1,5})\b|\b(0x[0-9a-f]{8})\b)').Groups
        $signature = [regex]::Match($line, '(?i)Failed to create a ProcessSingleton|CreateMutex failed|Lock file can not be created|Lock file exists but is writable').Value
        [ordered]@{ source=$source; signature=$signature; code=($errorCode[1].Value + $errorCode[2].Value) }
    })
    $lockCodes = @(foreach ($line in ($lines -match 'Lock file can not be created')) {
        $found = [regex]::Match($line, '(?i)error code[: =]+(\d{1,5})\b')
        if ($found.Success) { $found.Groups[1].Value }
    })
    [ordered]@{ markers=$markers; singleton=@($singleton | Select-Object -First 8); lockCodes=$lockCodes }
}

function Test-StockWindow($App, $Document) {
    $App.Refresh()
    if ($App.MainWindowHandle -eq [IntPtr]::Zero) { return }
    $entry = [Windows.Automation.AutomationElement]::FromHandle($App.MainWindowHandle)
    if ($entry.Current.ProcessId -eq $App.Id -and !$entry.Current.IsOffscreen -and
        $entry.FindFirst([Windows.Automation.TreeScope]::Descendants, $Document)) { $entry }
}

function Trace-WebViewStartup([string]$Exe, [string]$Install, [string]$Log, [string]$Sid, $Document, [string]$UserData = '') {
    $trace = [ordered]@{ phase = 'browser-log'; emitted = $false; useFreshUserData = [bool]$UserData; document = $false }
    $process = $null
    try {
        $env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS = '--enable-logging --v=1 --log-file="' + $Log + '"'
        if ($UserData) { $env:WEBVIEW2_USER_DATA_FOLDER = $UserData }
        try { $process = Start-Process -FilePath $Exe -WorkingDirectory $Install -PassThru }
        finally {
            Remove-Item Env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS
            if ($UserData) { Remove-Item Env:WEBVIEW2_USER_DATA_FOLDER }
        }
        $timer = [Diagnostics.Stopwatch]::StartNew()
        while (!$process.HasExited -and $timer.Elapsed.TotalSeconds -lt 17) {
            if (Test-StockWindow $process $Document) { $trace.document = $true; break }
            Start-Sleep -Milliseconds 175
        }
        $trace.exited = $process.HasExited
        if ($trace.exited) { $process.WaitForExit(); $trace.exitCode = $process.ExitCode }
        $trace.emitted = Test-Path -LiteralPath $Log -PathType Leaf
        $trace.browserLog = Read-BrowserDiagnostics $Log
        $owned = @(Owned-Processes 'msedgewebview2' $Sid)
        try { $trace.browserProcessCount = $owned.Count }
        finally { foreach ($browser in $owned) { $browser.Dispose() } }
        if ($trace.document) { $trace.closed = $process.CloseMainWindow() -and $process.WaitForExit(5000) }
    } finally {
        if ($process) {
            try {
                if (!$process.HasExited) { $null = [F32Native]::StopIfOwned($process.Id, $Sid) }
                $null = $process.WaitForExit(5000)
            } finally { $process.Dispose() }
        }
    }
    $trace
}

. (LocalPath (Join-Path $PSScriptRoot 'stock-matrix-uia.ps1'))
$root = Split-Path -Parent $PSScriptRoot
$configPath = LocalPath $ClientConfig
$cfg = [IO.File]::ReadAllText($configPath) | ConvertFrom-Json
$identity = [Security.Principal.WindowsIdentity]::GetCurrent()
Require ((Split-Path -Leaf $root) -cmatch '^f32-preflight-[0-9a-f]{32}$' -and (Split-Path -Parent $root) -ieq $env:ProgramData -and
    (Split-Path -Parent $configPath) -ieq $PSScriptRoot -and (Split-Path -Leaf $configPath) -ceq "$($cfg.sid)-$($cfg.phase).json" -and
    $identity.User.Value -ceq $cfg.sid -and $identity.Name -match '\\f32[0-9a-f]{16}$' -and
    $env:LOCALAPPDATA -ieq $cfg.local -and @(Get-ChildItem Env: | Where-Object Name -Match '^(WEBVIEW2_|ANALIZ_)').Count -eq 0) 'Unexpected stock controller or user'
Initialize-Native
Require (([F32Native]::Inspect($PID))[0] -ceq "$($cfg.sid)|S-1-16-8192" -and
    [F32Native]::ActiveDesktop() -ceq 'WinSta0\Default') 'Stock worker session or token differs'
if ($cfg.phase -cne 'Install') { Invoke-MatrixClient; exit 42 }

$receipt = Join-Path (Join-Path $root $cfg.sid) 'Install.json'
$proof = [ordered]@{ status = 'BLOCKED'; phase = 'Install'; sid = $cfg.sid; checkpoint = 'pin'; appClosed = $false }
$installer = $null
$app = $null
$stdout = Join-Path (Split-Path -Parent $receipt) 'Install-app.stdout'
$stderr = Join-Path (Split-Path -Parent $receipt) 'Install-app.stderr'
try {
    $setup = LocalPath (Join-Path $PSScriptRoot 'setup.exe')
    $proof.installerHash = Hash $setup
    Require ($proof.installerHash -ceq 'c108d285ff81d815440f310aea03f30fe0594c3f812d43f3514669be0e9523da') 'Installer SHA-256 differs'
    $local = LocalPath $cfg.local
    $profile = LocalPath $env:USERPROFILE
    $documents = [IO.Path]::GetFullPath($cfg.documents)
    Require ((IsBelow $documents $profile) -and (LocalPath (Split-Path -Parent $documents)) -ieq $profile) 'Documents escaped the temporary profile'
    $proof.documentsInitiallyPresent = Test-Path -LiteralPath $documents -PathType Container
    if (!$proof.documentsInitiallyPresent) { $null = [IO.Directory]::CreateDirectory($documents) }
    $null = LocalPath $documents
    $install = Join-Path $local ('F32Candidate-' + (Split-Path $root -Leaf))
    Require (!(Test-Path -LiteralPath $install)) 'Installation destination already exists'
    $proof.checkpoint = 'install'
    $installer = Start-Process -FilePath $setup -ArgumentList ('/S /D=' + $install) -PassThru
    Require ($installer.WaitForExit(90000) -and $installer.ExitCode -eq 0) 'Current-user installer failed'
    $exe = LocalPath (Join-Path $install 'analiz-rabot-tauri.exe')
    Require (IsBelow $exe $local) 'Installation escaped the temporary profile'
    $registered = @(Get-ChildItem 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall' | Where-Object {
        $_.GetValue('InstallLocation', '') -ieq $install -or ([string]$_.GetValue('UninstallString', '')).Trim('"') -ieq (Join-Path $install 'uninstall.exe')
    })
    Require ($registered.Count -eq 1 -and $registered[0].GetValue('DisplayVersion', '') -ceq '1.13.16') 'Installed package identity or version differs'
    $proof.version = $registered[0].GetValue('DisplayVersion', '')
    $proof.image = $exe
    $proof.exeHash = Hash $exe
    $proof.checkpoint = 'stock-window'
    Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes, WindowsBase
    $proof.sessionDirectoryOpen = [F32Native]::SessionDirectoryOpenStatus()
    $proof.sessionMutexCreate = [F32Native]::SessionMutexCreationStatus()
    $proof.chromiumMutexBefore = [F32Native]::ChromiumStartupMutexStatus()
    $previous = @(Owned-Processes 'analiz-rabot-tauri' $cfg.sid $exe)
    $proof.launchAlreadyRunning = $previous.Count -eq 1
    Require ($previous.Count -le 1) 'The installer started more than one owned application'
    if ($proof.launchAlreadyRunning) { $app = $previous[0] }
    else { $app = Start-Process -FilePath $exe -WorkingDirectory $install -RedirectStandardOutput $stdout -RedirectStandardError $stderr -PassThru }
    $actual = [F32Native]::Inspect($app.Id)
    Require ($actual[0] -ceq "$($cfg.sid)|S-1-16-8192" -and (LocalPath $actual[1]) -ieq $exe -and
        $app.SessionId -eq [Diagnostics.Process]::GetCurrentProcess().SessionId) 'Running image or identity differs'
    $document = [Windows.Automation.PropertyCondition]::new(
        [Windows.Automation.AutomationElement]::ControlTypeProperty, [Windows.Automation.ControlType]::Document)
    $null = Wait-Observed {
        $app.Refresh()
        if ($app.HasExited) {
            $app.WaitForExit()
            $proof.appExitCode = $app.ExitCode
            throw 'Application exited before WebView2 readiness'
        }
        Test-StockWindow $app $document
    } 'owned stock WebView2 window'
    $proof.appClosed = $app.CloseMainWindow() -and $app.WaitForExit(10000)
    Require $proof.appClosed 'The stock application did not close gracefully'
    $proof.status = 'OBSERVED'
} catch {
    $proof.failureType = $_.Exception.GetType().Name
    $proof.failureLine = $_.InvocationInfo.ScriptLineNumber
    $proof.startupMarkers = @()
    $proof.startupCodes = @()
    $proof.webviewErrors = @()
    $proof.webviewRuntime = @()
    foreach ($directory in @(${env:ProgramFiles(x86)}, $env:ProgramFiles, $env:LOCALAPPDATA)) {
        if ($directory) {
            $runtime = Join-Path $directory 'Microsoft\EdgeWebView\Application'
            $proof.webviewRuntime += @(Get-ChildItem -LiteralPath $runtime -Directory -ErrorAction SilentlyContinue |
                Where-Object { $_.Name -match '^\d+\.\d+\.\d+\.\d+$' } | ForEach-Object Name)
        }
    }
    $signatures = [ordered]@{ tauri='tauri application|setup hook'; document='document dir|failed to get.*path|Документы';
        database='sqlite|database|баз[аы] данн'; webview='webview2|msedgewebview'; denied='access is denied|отказано в доступе|0x80070005';
        missing='not found|не удается найти|0x80070002|0x80070003'; com='0x80040154|class not registered';
        lock='locked|lock file|sharing violation'; panic='panicked|panic' }
    foreach ($log in @($stdout, $stderr)) {
        if (Test-Path -LiteralPath $log -PathType Leaf) {
            $output = @(Get-Content -LiteralPath (LocalPath $log) -Tail 40)
            foreach ($signature in $signatures.Keys) {
                if ($output -match $signatures[$signature] -and $signature -notin $proof.startupMarkers) { $proof.startupMarkers += $signature }
            }
            foreach ($line in $output) {
                foreach ($match in [regex]::Matches($line, '(?i)\b0x[0-9a-f]{8}\b')) {
                    if ($match.Value -notin $proof.startupCodes -and $proof.startupCodes.Count -lt 12) { $proof.startupCodes += $match.Value }
                }
                if ($line -match '(?i)(?<context>WebView2Error|Failed to create (?:the )?WebView2(?: environment| controller)?|WebView2 runtime)' -and
                    $proof.webviewErrors.Count -lt 4) {
                    $context = $Matches.context
                    $message = [regex]::Match($line, '(?i)message:\s*"(?<value>[^"\r\n]{1,140})"').Groups['value'].Value
                    # Preserve ordinary Windows error text, without paths or user input.
                    if ($message -cnotmatch '^[\p{L}\p{N} .,!()\-]+$') { $message = '' }
                    $proof.webviewErrors += [ordered]@{ context=$context; message=$message }
                }
            }
        }
    }
    if ($proof.checkpoint -ceq 'stock-window' -and '0x800700AA' -in $proof.startupCodes -and $app -and $app.HasExited) {
        try {
            $proof.chromiumMutexAfter = [F32Native]::ChromiumStartupMutexStatus()
            $logs = Split-Path -Parent $receipt
            $proof.browserTrace = Trace-WebViewStartup $exe $install (Join-Path $logs 'webview-start.log') $cfg.sid $document
            # Compare a fresh, writable WebView2 data folder only in the diagnostic launch.
            $fresh = Join-Path $local ('F32WebViewTrace-' + (Split-Path $root -Leaf))
            Require (!(Test-Path -LiteralPath $fresh)) 'Diagnostic data directory already exists'
            $null = [IO.Directory]::CreateDirectory($fresh)
            $proof.freshUserDataTrace = Trace-WebViewStartup $exe $install (Join-Path $logs 'webview-fresh.log') $cfg.sid $document (LocalPath $fresh)
        }
        catch { $proof.browserTrace = [ordered]@{ failed = $_.Exception.GetType().Name; line = $_.InvocationInfo.ScriptLineNumber } }
    }
} finally {
    foreach ($process in @($app, $installer)) {
        if ($process) {
            try { if (!$process.HasExited) { $null = [F32Native]::StopIfOwned($process.Id, $cfg.sid) } }
            finally { $process.Dispose() }
        }
    }
    $proof | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath $receipt -Encoding UTF8
}
if ($proof.status -ceq 'OBSERVED') { exit 0 }
exit 42
