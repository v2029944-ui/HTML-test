[CmdletBinding()]
param([ValidateSet('Full','Shared','Return')][string]$StockScope = 'Full')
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
        if ($api -in @('LogonUserW', 'CreateProcessWithTokenW', 'CreateProcessAsUserW', 'OpenWindowStationW', 'OpenInputDesktop',
            'GetUserObjectInformationW', 'GetUserObjectSecurity', 'SetUserObjectSecurity',
            'EnumDesktopWindows', 'LoadUserProfileW', 'UnloadUserProfile',
            'CreateEnvironmentBlock', 'ProcessIdToSessionId', 'OpenProcessToken', 'LookupPrivilegeValueW', 'AdjustTokenPrivileges',
            'DuplicateHandle', 'DuplicateToken', 'AccessCheck', 'GetTokenInformation', 'ResumeThread', 'OpenProcess')) { $failure.nativeApi = $api }
        $check = $cause.Data['F32Check']
        if ($check -in @('logon-sid', 'logon-group', 'process-sid', 'process-integrity', 'process-session')) { $failure.tokenCheck = $check }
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
    Add-Type -Path (LocalPath (Join-Path $PSScriptRoot 'native.cs'))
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

function Invoke-SystemWindow($Client, [long]$TokenHandle, [int]$Session, [string]$Desktop, $Result, [string]$Phase = 'Probe') {
    $broker = Join-Path $root "broker-$($Client.label)-$Phase"
    Private-Directory $broker
    foreach ($file in @('system-launch.ps1', 'native.cs')) {
        [IO.File]::WriteAllBytes((Join-Path $broker $file), [IO.File]::ReadAllBytes((LocalPath (Join-Path $PSScriptRoot $file))))
    }
    [ordered]@{ caller = $PID; token = $TokenHandle; sid = $Client.sid; name = $Client.name; session = $Session; desktop = $Desktop; phase = $Phase } |
        ConvertTo-Json -Compress | Set-Content -LiteralPath (Join-Path $broker 'request.json') -Encoding UTF8
    $headless = LocalPath (Join-Path $system 'WindowsPowerShell\v1.0\powershell.exe')
    $arguments = '-NoLogo -NoProfile -NonInteractive -ExecutionPolicy RemoteSigned -File "{0}"' -f (Join-Path $broker 'system-launch.ps1')
    $action = New-ScheduledTaskAction -Execute $headless -Argument $arguments -WorkingDirectory $broker
    $seconds = if ($Phase -ceq 'Probe') { 90 } else { [F32Native]::StockPhaseTimeoutSeconds + 50 }
    $settings = New-ScheduledTaskSettingsSet -ExecutionTimeLimit (New-TimeSpan -Seconds $seconds)
    $taskName = "F32-$runKey-$($Client.label)-$Phase"
    $taskPath = '\'
    Require ($null -eq (Get-ScheduledTask -TaskName $taskName -TaskPath $taskPath -ErrorAction SilentlyContinue)) 'Temporary task name collision'
    $Result.launch.mode = 'temporary-system-task'
    $Result.launch.taskRemoved = $false
    $donePath = Join-Path $broker 'done.json'
    $readyPath = Join-Path $broker 'ready.json'
    $child = $null
    try {
        $null = Register-ScheduledTask -TaskName $taskName -TaskPath $taskPath -Action $action -Settings $settings -User 'NT AUTHORITY\SYSTEM' -RunLevel Highest
        Start-ScheduledTask -TaskName $taskName -TaskPath $taskPath
        $limit = [Diagnostics.Stopwatch]::StartNew()
        while (!(Test-Path -LiteralPath $readyPath -PathType Leaf) -and !(Test-Path -LiteralPath $donePath -PathType Leaf)) {
            Require ($limit.Elapsed.TotalSeconds -lt 25) 'System task did not return launch evidence'
            Start-Sleep -Milliseconds 150
        }
        Require (Test-Path -LiteralPath $readyPath -PathType Leaf) 'System task stopped before creating the window probe'
        $ready = [IO.File]::ReadAllText((LocalPath $readyPath)) | ConvertFrom-Json
        Require ($ready.system -eq $true -and [int]$ready.pid -gt 0) 'Unexpected system task proof'
        $child = [F32Native]::AttachWindow($ready.pid, $Client.sid, $Session)
        [IO.File]::WriteAllText((Join-Path $broker 'attached'), '')
        $gui = if ($Phase -ceq 'Probe') { $child.Observe($desktopAccess) } else { $child.WaitStock() }
        $limit.Restart()
        while (!(Test-Path -LiteralPath $donePath -PathType Leaf)) {
            Require ($limit.Elapsed.TotalSeconds -lt 10) 'System task did not clean up the user profile'
            Start-Sleep -Milliseconds 150
        }
        $done = [IO.File]::ReadAllText((LocalPath $donePath)) | ConvertFrom-Json
        $expectedExit = if ($Phase -ceq 'Probe') { $gui.ExitCode } else { $gui }
        Require ($done.system -eq $true -and $done.cleaned -eq $true -and $done.status -ceq 'EXITED' -and
            $done.exitCode -eq $expectedExit) 'System task did not verify exit and cleanup'
        $gui
    } finally {
        try { if ($child) { $child.Dispose() } }
        finally {
            try {
                if (Test-Path -LiteralPath $donePath -PathType Leaf) {
                    $Result.launch.system = [IO.File]::ReadAllText((LocalPath $donePath)) | ConvertFrom-Json
                }
            } finally {
                $registered = Get-ScheduledTask -TaskName $taskName -TaskPath $taskPath -ErrorAction SilentlyContinue
                if ($registered) {
                    Require (@($registered.Actions).Count -eq 1 -and $registered.Actions[0].Execute -ieq $headless -and
                        $registered.Actions[0].Arguments -ceq $arguments) 'Temporary task ownership mismatch'
                    try {
                        if ($registered.State -in @('Running', 'Queued')) { Stop-ScheduledTask -TaskName $taskName -TaskPath $taskPath }
                    } finally { Unregister-ScheduledTask -TaskName $taskName -TaskPath $taskPath -Confirm:$false }
                }
                Require ($null -eq (Get-ScheduledTask -TaskName $taskName -TaskPath $taskPath -ErrorAction SilentlyContinue)) 'Temporary system task persisted'
                $Result.launch.taskRemoved = $true
            }
        }
    }
}

function Invoke-Window($Client, $Result, [string]$Receipt) {
    $Result.launch = [ordered]@{ mode = 'direct' }
    $child = $null
    try {
        $Result.station = $desktopAccess.PrepareStation($Client.sid)
        Require (($Result.station.After -band $Result.station.Required) -eq $Result.station.Required) 'The verified logon lacks full window-station access'
        $Result.desktop = $desktopAccess.PrepareDesktop($Client.sid)
        Require (($Result.desktop.After -band $Result.desktop.Required) -eq $Result.desktop.Required) 'The verified logon lacks full desktop access'
        $desktop = 'WinSta0\Default'
        $tokenHandle = $desktopAccess.ClientTokenHandle($Client.sid)
        $command = '"{0}" "{1}" --profile-folders' -f $worker, $Receipt
        try {
            $child = [F32Native]::StartAsUser($PID, $tokenHandle, $Client.sid, $Client.name, $session, $desktop, $worker, $command, $inputDir)
        } catch {
            $failure = Preflight-Failure 'direct-create-process' $_
            if ($failure['nativeCode'] -notin @(5, 1300, 1314) -or
                $failure['nativeApi'] -notin @('LoadUserProfileW', 'AdjustTokenPrivileges', 'CreateProcessAsUserW')) { throw }
            $Result.launch.direct = $failure
        }
        if ($child) {
            $child.Resume()
            $child.Observe($desktopAccess)
        } else {
            Invoke-SystemWindow $Client $tokenHandle $session $desktop $Result
        }
    } finally {
        try { if ($child) { $child.Dispose() } }
        finally {
            try { $desktopAccess.LeaveProbeDesktop() }
            finally { $desktopAccess.RestoreProbeStation() }
        }
    }
}

function Read-WindowStage([string]$Receipt) {
    if (!(Test-Path -LiteralPath $Receipt -PathType Leaf)) { return }
    $phase = [IO.File]::ReadAllText((LocalPath $Receipt))
    if ($phase -cmatch '^(entered|user32-loaded|registered|created|closed|write-folders|(load-user32|load-folder-api|folder-(profile|documents|local|roaming)|register-class|create-window)(:[0-9]{1,10})?)$') { $phase }
}

function Hash([string]$Path) { (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash.ToLowerInvariant() }

function Prepare-StockArtifact([string]$Destination) {
    $Head = '9204cf2278ca2648ddaa6d1b40a18ccc981ecffe'
    $Tree = 'ad09b8be8b2e5fff78275111cc333204ecf2eb63'
    $Workflow = 420138938
    $ArtifactName = 'Tauri-Windows-experimental'
    $SourceRun = 47969886179
    $SourceJob = 147152995185
    $ArtifactId = 16129869290
    $BuildCommit = '8444e52052886069b5e3ded13c9e50656aa56b4a'
    $ArchiveSha256 = '16330bbc17d051fe960d127709410b87d7d6d5827e5fa4884e29c11e17cb7736'
    $SetupSha256 = 'c108d285ff81d815440f310aea03f30fe0594c3f812d43f3514669be0e9523da'
    . (LocalPath (Join-Path $PSScriptRoot 'stock\stock-artifact.ps1'))
    try {
        Assert-Artifact
        Save-Installer $Destination
        $summary.stockInstaller = [ordered]@{ artifact=$ArtifactId; candidate=$Head; checkout=$BuildCommit
            tree=$Tree; archiveSha256=$ArchiveSha256; setupSha256=$SetupSha256 }
    } finally { Remove-Item Env:GH_TOKEN -ErrorAction SilentlyContinue }
}

function Measure-RunnerWindow {
    $receipt = Join-Path $root 'runner-window-stage.txt'
    $process = Start-Process -FilePath $worker -ArgumentList ('"{0}"' -f $receipt) -WorkingDirectory $inputDir -PassThru
    $visible = $false
    try {
        $wait = [Diagnostics.Stopwatch]::StartNew()
        while (!$process.HasExited -and $wait.Elapsed.TotalSeconds -lt 10) {
            if ($desktopAccess.HasVisibleWindow($process.Id)) { $visible = $true; break }
            Start-Sleep -Milliseconds 100
        }
        $exitCode = if ($process.WaitForExit(6000)) { $process.ExitCode } else { -1 }
        [ordered]@{ visible = $visible; exitCode = $exitCode; lastStage = Read-WindowStage $receipt }
    } finally {
        try {
            if (!$process.HasExited) { $process.Kill(); $null = $process.WaitForExit(5000) }
        } finally { $process.Dispose() }
    }
}

$summary = [ordered]@{ status = 'BLOCKED'; stage = 'runner'; checkpoint = $null; probes = @() }
$expectedStockResult = @{ Full='OBSERVED_STOCK_CORE'; Shared='OBSERVED_SHARED'; Return='OBSERVED_SHARED_RETURN' }[$StockScope]
$summary.stockScope = $StockScope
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
    $summary.launcher = 'CreateProcessAsUserW'
    $summary.worker = 'cmd.exe and native window probe'
    $session = [Diagnostics.Process]::GetCurrentProcess().SessionId
    $system = LocalPath ([Environment]::SystemDirectory)
    $cmd = LocalPath (Join-Path $system 'cmd.exe')
    $profileRegistry = Get-ItemProperty 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion\ProfileList'
    $profilesRoot = LocalPath ([Environment]::ExpandEnvironmentVariables($profileRegistry.ProfilesDirectory))

    $summary.stage = 'stock-artifact'
    $download = Join-Path $root 'download'
    Private-Directory $download
    Prepare-StockArtifact $download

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
    $summary.desktopAcl = [ordered]@{ snapshot = $true; verifiedDesktopGrants = 0; removedDesktopGrants = 0
        desktopRestored = $false; stationRestored = $false }
    $summary.checkpoint = 'runner-window-control'
    $summary.runnerWindow = Measure-RunnerWindow
    Require ($summary.runnerWindow.visible -and $summary.runnerWindow.exitCode -eq 0 -and
        $summary.runnerWindow.lastStage -ceq 'closed') 'The window probe did not work under the runner account'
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
            $run = [F32Native]::RunConsole($client.name, $client.sid, $client.password, $cmd, $command, $inputDir, $desktopAccess)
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
        $receipt = Join-Path $output 'window-stage.txt'
        try {
            Require ($result.smbRole -ceq $client.label) 'Verified console logon required before the window probe'
            $gui = Invoke-Window $client $result $receipt
            $result.window = [ordered]@{ pid = $gui.Pid; owner = $gui.Owner; exitCode = $gui.ExitCode; visible = $gui.WindowVisible
                closed = $gui.WindowClosed; sameSession = $gui.SameSession }
            $checkpoint = 'window-outcome'
            $result.window.lastStage = Read-WindowStage $receipt
            Require ($gui.ExitCode -eq 0 -and $gui.SameSession -and $gui.WindowVisible -and $gui.WindowClosed -and
                $result.window['lastStage'] -ceq 'closed') 'Temporary client did not open and close its own window'
            $checkpoint = 'profile-folders'
            $folderReceipt = LocalPath ($receipt + '.folders.json')
            Require ((Get-Acl -LiteralPath $folderReceipt).GetOwner([Security.Principal.SecurityIdentifier]).Value -ceq $client.sid) 'Known Folder receipt owner differs'
            $knownFolders = [IO.File]::ReadAllText($folderReceipt) | ConvertFrom-Json
            $profile = LocalPath $knownFolders.profile
            $registered = Get-CimInstance Win32_UserProfile -Filter "SID='$($client.sid)'"
            Require ($registered -and !$registered.Special -and $registered.SID -ceq $client.sid -and
                (IsBelow $profile $profilesRoot) -and (LocalPath $registered.LocalPath) -ieq $profile) 'Known Folder profile does not match the registered SID'
            $folders = [ordered]@{ profile = $profile }
            $folderNames = [ordered]@{ documents = 'documents'; localAppData = 'local'; roamingAppData = 'roaming' }
            foreach ($field in $folderNames.Keys) {
                $name = $folderNames[$field]
                $path = [IO.Path]::GetFullPath($knownFolders.$name)
                Require (IsBelow $path $profile) 'Known Folder outside temporary Profile'
                $ancestor = $path
                while (!(Test-Path -LiteralPath $ancestor)) { $ancestor = [IO.Path]::GetDirectoryName($ancestor) }
                $null = LocalPath $ancestor
                $folders[$field] = $path
            }
            $checkpoint = 'profile-environment'
            $environment = [IO.File]::ReadAllLines((LocalPath (Join-Path $output 'profile.txt')))
            Require ($environment.Length -eq 3 -and $environment[0] -ieq $folders.profile -and
                $environment[1] -ieq $folders.localAppData -and $environment[2] -ieq $folders.roamingAppData) 'The processes disagree on the SID profile folders'
            $verifiedFolders[$client.sid] = $folders
            $result.profileVerified = $true
            $result.ready = !$result.Contains('commandFailure')
        } catch {
            $result.windowFailure = Preflight-Failure $checkpoint $_
            if (!$result.Contains('window')) { $result.windowStage = Read-WindowStage $receipt }
            if ($result.Contains('launch') -and $result.launch.mode -ceq 'temporary-system-task' -and !$result.launch.taskRemoved) {
                $cleanup.Add("system-task-$($client.label)")
            }
        }
        $summary.probes += $result
    }
    Require ($summary.probes.Count -eq 2 -and $desktopAccess.VerifiedDesktopGrants -eq 2 -and $desktopAccess.RemovedDesktopGrants -eq 2 -and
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
    $summary.environment = 'OBSERVED_ENVIRONMENT'

    $summary.stage = 'stock-prepare'
    foreach ($file in @('stock-worker.ps1', 'stock-matrix-uia.ps1', 'stock-matrix-observer.py', 'stock-personal-observer.py', 'observe_recovery.py')) {
        $source = LocalPath (Join-Path $PSScriptRoot ('stock\' + $file))
        [IO.File]::WriteAllBytes((Join-Path $inputDir $file), [IO.File]::ReadAllBytes($source))
    }
    foreach ($file in @('native.cs', 'setup.exe')) {
        $basePath = if ($file -ceq 'native.cs') { $PSScriptRoot } else { $download }
        [IO.File]::WriteAllBytes((Join-Path $inputDir $file), [IO.File]::ReadAllBytes((LocalPath (Join-Path $basePath $file))))
    }
    . (LocalPath (Join-Path $inputDir 'stock-matrix-uia.ps1'))
    . (LocalPath (Join-Path $PSScriptRoot 'stock\stock-matrix-controller.ps1'))
    Invoke-MatrixController $StockScope $expectedStockResult
    Require ($summary.matrix.status -ceq $expectedStockResult) 'Pinned stock installer matrix did not finish'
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
        $summary.desktopAcl.verifiedDesktopGrants = $desktopAccess.VerifiedDesktopGrants
        $summary.desktopAcl.removedDesktopGrants = $desktopAccess.RemovedDesktopGrants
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
    if ($complete -and $cleanup.Count -eq 0) { $summary.status = $expectedStockResult }
    if ($proofPath) {
        try {
            Require (!(Test-Path -LiteralPath $proofPath)) 'Proof path already exists'
            $summary | ConvertTo-Json -Depth 10 | Set-Content -LiteralPath $proofPath -Encoding UTF8
        } catch {
            if (!$summary.Contains('failure')) { $summary.failure = Preflight-Failure 'proof-write' $_ }
            $summary.status = 'BLOCKED'
            $summary.stage = 'proof-write'
        }
    }
    $summary | ConvertTo-Json -Depth 10 -Compress | Write-Output
}
if ($summary.status -ceq $expectedStockResult) { exit 0 }
exit 42
