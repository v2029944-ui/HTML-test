# Standalone smoke for a fresh GitHub-hosted Windows job. See RUN.md.
param(
    [Parameter(Mandatory=$true)][string]$Candidate,
    [Parameter(Mandatory=$true)][ValidatePattern('^[a-fA-F0-9]{64}$')][string]$CandidateSha256,
    [Parameter(Mandatory=$true)][ValidatePattern('^[a-fA-F0-9]{40}$')][string]$CandidateSourceHead,
    [Parameter(Mandatory=$true)][string]$StableInstaller,
    [Parameter(Mandatory=$true)][string]$StableSignature
)
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
if ($env:GITHUB_ACTIONS -ne 'true' -or $env:RUNNER_ENVIRONMENT -ne 'github-hosted' -or
    $env:RUNNER_OS -ne 'Windows' -or !$env:RUNNER_TEMP -or !$env:GITHUB_WORKSPACE) {
    throw 'Run in a fresh GitHub-hosted Windows job.'
}
foreach ($name in @('ANALIZ_SMOKE_DATA_ROOT','ANALIZ_SMOKE_CDP_PORT',
                     'ANALIZ_SMOKE_PERSONAL_V2','WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS',
                     'WEBVIEW2_USER_DATA_FOLDER','WEBVIEW2_BROWSER_EXECUTABLE_FOLDER')) {
    if ([Environment]::GetEnvironmentVariable($name)) { throw "Unexpected browser or profile override: $name" }
}
# The source head is verified against the pinned run and ZIP by fetch-inputs.ps1.
$checkedHarness = git -C $env:GITHUB_WORKSPACE rev-parse HEAD
if ($LASTEXITCODE -ne 0 -or $checkedHarness -ne $env:HARNESS_SHA) { throw 'Unexpected harness checkout.' }

function Assert-PlainPath([string]$Path) {
    $item = Get-Item -LiteralPath $Path -Force
    while ($null -ne $item) {
        if ($item.Attributes -band [IO.FileAttributes]::ReparsePoint) { throw 'Reparse point in test path.' }
        $item = if ($item -is [IO.FileInfo]) { $item.Directory } else { $item.Parent }
    }
}
function Known-Folder([Environment+SpecialFolder]$Folder, [string]$Under) {
    $path = [Environment]::GetFolderPath($Folder)
    if (!$path -or $path -notmatch '^[A-Za-z]:\\' -or !(Test-Path -LiteralPath $path -PathType Container)) {
        throw "Unavailable local Known Folder: $Folder"
    }
    $path = [IO.Path]::GetFullPath($path).TrimEnd('\')
    if ($Under -and !$path.StartsWith($Under + '\', [StringComparison]::OrdinalIgnoreCase)) {
        throw "Redirected Known Folder: $Folder"
    }
    if ([IO.DriveInfo]::new([IO.Path]::GetPathRoot($path)).DriveType -ne [IO.DriveType]::Fixed) {
        throw "Known Folder is not on a fixed drive: $Folder"
    }
    Assert-PlainPath $path
    return $path
}
$userRoot = Known-Folder UserProfile ''
$documents = Known-Folder MyDocuments $userRoot
$localData = Known-Folder LocalApplicationData $userRoot
$roamingData = Known-Folder ApplicationData $userRoot
$programs = Known-Folder Programs $userRoot
$desktop = Known-Folder DesktopDirectory $userRoot
$product = 'Анализ работ'
$identifier = 'local.analiz.rabot.tauri'
$profile = Join-Path $documents $product
$locations = @($profile, (Join-Path $localData $identifier), (Join-Path $roamingData $identifier),
               (Join-Path $localData $product), (Join-Path $programs ($product + '.lnk')),
               (Join-Path $desktop ($product + '.lnk')))
foreach ($location in $locations) {
    if (Test-Path -LiteralPath $location) { throw 'An existing product profile, installation or shortcut prevents the test.' }
}
foreach ($hive in @('HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall',
                     'HKLM:\Software\Microsoft\Windows\CurrentVersion\Uninstall',
                     'HKLM:\Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall')) {
    if (!(Test-Path -LiteralPath $hive)) { continue }
    $previous = Get-ChildItem -LiteralPath $hive | ForEach-Object {
        (Get-ItemProperty -LiteralPath $_.PSPath).DisplayName
    } | Where-Object { $_ -eq $product -or $_ -match 'Анализ\s+(выполненных\s+)?работ|Analiz[- ]rabot' }
    if ($previous) { throw 'An existing product uninstall registration prevents the test.' }
}
Assert-PlainPath $env:RUNNER_TEMP
$root = (New-Item -ItemType Directory -Path (Join-Path $env:RUNNER_TEMP ('analiz-f32-upgrade-' + [guid]::NewGuid().ToString('N')))).FullName
$install = Join-Path $root 'app'
$seedEvidence = Join-Path $root 'seed.json'
$proofFile = Join-Path $root 'f32-stock-upgrade-proof.json'
$proof = [ordered]@{ completed=$false; stage='artifacts'; candidateArtifactSourceHead=$CandidateSourceHead; harnessSha=$checkedHarness }
$exe = $null

function Sha256([string]$Path) {
    return (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash.ToLowerInvariant()
}
function Install-Setup([string]$Setup, [string]$Hash, [switch]$Upgrade) {
    if ((Sha256 $Setup) -ne $Hash) { throw 'Installer bytes changed before launch.' }
    $mode = if ($Upgrade) { '/P /UPDATE' } else { '/S' }
    $process = Start-Process -FilePath $Setup -ArgumentList ($mode + ' /D=' + $install) -PassThru
    if (!$process.WaitForExit(180000)) { throw 'Installer timed out.' }
    if ($process.ExitCode -ne 0) { throw "Installer exit code $($process.ExitCode)" }
    $apps = @(Get-ChildItem -LiteralPath $install -File -Filter '*.exe' | Where-Object { $_.Name -notmatch '^uninstall' })
    if ($apps.Count -ne 1) { throw 'Expected exactly one installed executable.' }
    Assert-PlainPath $apps[0].FullName
    return $apps[0].FullName
}
function Owned-Application([string]$Path) {
    Get-Process -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $Path }
}
function Open-Application([string]$Path) {
    $running = @(Owned-Application $Path)
    if ($running.Count -gt 1) { throw 'Multiple installed processes.' }
    $process = if ($running.Count) { $running[0] } else { Start-Process -FilePath $Path -PassThru }
    $condition = [System.Windows.Automation.PropertyCondition]::new(
        [System.Windows.Automation.AutomationElement]::ControlTypeProperty,
        [System.Windows.Automation.ControlType]::Document)
    $summary = [System.Windows.Automation.PropertyCondition]::new(
        [System.Windows.Automation.AutomationElement]::NameProperty, 'Сводка')
    $deadline = [DateTime]::UtcNow.AddSeconds(90)
    do {
        Start-Sleep -Milliseconds 250
        $process.Refresh()
        if ($process.HasExited) { throw 'Installed app exited before opening WebView2.' }
        $windowHandle = $process.MainWindowHandle
        if ($windowHandle -eq [IntPtr]::Zero -or [F32StockWindow]::ClassName($windowHandle) -ne 'Tauri Window') { continue }
        $window = [System.Windows.Automation.AutomationElement]::FromHandle($windowHandle)
        $document = $window.FindFirst([System.Windows.Automation.TreeScope]::Descendants, $condition)
        if ($document -and $document.FindFirst([System.Windows.Automation.TreeScope]::Descendants, $summary) -and
            (Test-Path -LiteralPath (Join-Path $profile 'reports.sqlite3') -PathType Leaf)) {
            Assert-PlainPath $profile
            return $process
        }
    } while ([DateTime]::UtcNow -lt $deadline)
    throw 'Installed app did not expose a WebView2 document and the real profile SQLite.'
}
function Close-Application([Diagnostics.Process]$Process) {
    if (!$Process.HasExited) {
        if (!$Process.CloseMainWindow() -or !$Process.WaitForExit(15000)) { throw 'Cannot safely close the owned application.' }
    }
    if ($Process.ExitCode -ne 0) { throw "Application exit code $($Process.ExitCode)" }
}

try {
    $old = Join-Path $root 'published-1.13.17.exe'
    $signature = Join-Path $root 'published-1.13.17.exe.sig'
    $next = Join-Path $root 'candidate.exe'
    Copy-Item -LiteralPath $StableInstaller -Destination $old
    Copy-Item -LiteralPath $StableSignature -Destination $signature
    Copy-Item -LiteralPath $Candidate -Destination $next
    $verified = node (Join-Path $PSScriptRoot 'verify-release.cjs') $old $signature
    $verifiedExit = $LASTEXITCODE
    Remove-Item Env:ANALIZ_UPDATER_PUBLIC_KEY -ErrorAction SilentlyContinue
    if ($verifiedExit -ne 0) { throw 'Published installer verification failed.' }
    $proof.published = $verified | ConvertFrom-Json
    if ((Sha256 $next) -ne $CandidateSha256 -or $CandidateSha256 -eq $proof.published.exeSha256) {
        throw 'Expected distinct ordinary candidate bytes from the recorded build.'
    }
    $proof.candidateInstallerSha256 = $CandidateSha256.ToLowerInvariant()
    Add-Type -AssemblyName @('UIAutomationClient','UIAutomationTypes','WindowsBase')
    Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
using System.Text;
public static class F32StockWindow {
    [DllImport("user32.dll", CharSet=CharSet.Unicode)]
    private static extern int GetClassName(IntPtr hwnd, StringBuilder text, int size);
    public static string ClassName(IntPtr hwnd) {
        var text = new StringBuilder(256);
        GetClassName(hwnd, text, text.Capacity);
        return text.ToString();
    }
}
'@
    $proof.stage = 'published-install-and-launch'
    $exe = Install-Setup $old $proof.published.exeSha256
    $oldAppHash = Sha256 $exe
    $proof.publishedInstalledSha256 = $oldAppHash
    $oldVersion = [Diagnostics.FileVersionInfo]::GetVersionInfo($exe)
    $proof.publishedInstalledProductVersion = $oldVersion.ProductVersion
    $proof.publishedInstalledFileVersion = $oldVersion.FileVersion
    if ($oldVersion.ProductVersion -notmatch '^1\.13\.17(?:\.0)?$' -and
        $oldVersion.FileVersion -notmatch '^1\.13\.17(?:\.0)?$') {
        throw 'Installed product version differs from published 1.13.17.'
    }
    $process = Open-Application $exe
    $proof.publishedWebView2Opened = $true
    Close-Application $process
    if (Owned-Application $exe) { throw 'Old app must be closed before fixture creation.' }

    $proof.stage = 'seed-native-v4-wal'
    python (Join-Path $PSScriptRoot 'v4-fixture.py') seed $profile $seedEvidence
    if ($LASTEXITCODE -ne 0 -or !(Test-Path -LiteralPath $seedEvidence -PathType Leaf)) { throw 'Could not seed the temporary v4 fixture.' }
    $proof.fixture = Get-Content -LiteralPath $seedEvidence -Raw -Encoding UTF8 | ConvertFrom-Json
    $db = Join-Path $profile 'reports.sqlite3'
    if ((Sha256 $db) -ne $proof.fixture.mainSha256BeforeFixture -or
        (Get-Item -LiteralPath ($db + '-wal')).Length -ne $proof.fixture.committedWalBytes) {
        throw 'Committed fixture is not present as expected in WAL before the upgrade.'
    }

    $proof.stage = 'candidate-in-place-upgrade'
    $upgraded = Install-Setup $next $CandidateSha256 -Upgrade
    $proof.candidateInstalledSha256 = Sha256 $upgraded
    if ($upgraded -ne $exe -or $proof.candidateInstalledSha256 -eq $oldAppHash) { throw 'Expected the same installed path with a replaced binary.' }
    $upgradedVersion = [Diagnostics.FileVersionInfo]::GetVersionInfo($upgraded)
    $proof.candidateInstalledProductVersion = $upgradedVersion.ProductVersion
    if ($upgradedVersion.ProductVersion -notmatch '^1\.13\.18(?:\.0)?$' -and
        $upgradedVersion.FileVersion -notmatch '^1\.13\.18(?:\.0)?$') {
        throw 'Installed product version differs from signed 1.13.18.'
    }
    $process = Open-Application $upgraded
    $proof.candidateWebView2Opened = $true
    $proof.stage = 'verify-stock-v4'
    $state = python (Join-Path $PSScriptRoot 'v4-fixture.py') verify $profile $seedEvidence
    if ($LASTEXITCODE -ne 0) { throw 'The candidate did not preserve the synthetic v4 fixture.' }
    $proof.preserved = $state | ConvertFrom-Json
    Close-Application $process
    $closedState = python (Join-Path $PSScriptRoot 'v4-fixture.py') verify $profile $seedEvidence
    if ($LASTEXITCODE -ne 0 -or $closedState -ne $state) { throw 'Fixture changed on candidate shutdown.' }
    $proof.preservedAfterClose = $true
    $proof.stage = 'complete'
    $proof.completed = $true
} catch {
    $proof.error = $_.Exception.Message
    throw
} finally {
    # The entire hosted VM is disposable. Keep evidence, never clean Known Folders.
    $proof | ConvertTo-Json -Depth 16 | Set-Content -LiteralPath $proofFile -Encoding UTF8
    Write-Host "F-32 proof: $proofFile"
    $proof | ConvertTo-Json -Depth 16 -Compress | Write-Host
}
